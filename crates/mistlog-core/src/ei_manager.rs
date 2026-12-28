use std::fmt::Write as _;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::Duration;

use serde::Deserialize;
use sha2::{Digest, Sha256};
use tokio::io::AsyncWriteExt;
use tokio::process::Command;
use tokio_util::sync::CancellationToken;
use zip::ZipArchive;

use crate::config::AppConfig;
use crate::constants::{EI_ASSET_NAME, EI_REPO, EI_VERSION_FILE, GITHUB_API_BASE_URL, USER_AGENT};
use crate::error::{MistLogError, Result};

const DOTNET_INSTALL_HINT: &str = "Install the .NET 10.0 runtime (https://dotnet.microsoft.com/en-us/download/dotnet/10.0). \
On Steam Proton/Wine, install the Windows .NET 10.0 runtime into Guild Wars 2's prefix (for example via protontricks or running the Windows installer inside the prefix).";

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum EiRuntimeStatus {
    Ready {
        executable: PathBuf,
        version: Option<String>,
    },
    NotInstalled,
    DotNetMissing {
        details: String,
        install_hint: String,
    },
    LaunchFailed {
        details: String,
    },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EiReleaseInfo {
    pub tag_name: String,
    pub asset_url: String,
    pub asset_size: u64,
    pub sha256_digest: Option<String>,
}

#[derive(Debug, Deserialize)]
struct GitHubRelease {
    tag_name: String,
    #[serde(default)]
    assets: Vec<GitHubAsset>,
}

#[derive(Debug, Deserialize)]
struct GitHubAsset {
    name: String,
    browser_download_url: String,
    #[serde(default)]
    size: u64,
    #[serde(default)]
    digest: Option<String>,
}

pub struct EiManager {
    ei_dir: PathBuf,
    http: reqwest::Client,
    api_base_url: String,
}

impl EiManager {
    /// Creates a manager targeting the official GitHub Releases API.
    ///
    /// # Errors
    ///
    /// Returns [`MistLogError::Http`] if building the underlying HTTP client fails.
    pub fn new(ei_dir: PathBuf) -> Result<Self> {
        Self::with_api_base_url(ei_dir, GITHUB_API_BASE_URL)
    }

    /// Creates a manager targeting a custom GitHub API base URL (for example a mock server).
    ///
    /// # Errors
    ///
    /// Returns [`MistLogError::Http`] if building the underlying HTTP client fails.
    pub fn with_api_base_url(ei_dir: PathBuf, api_base_url: &str) -> Result<Self> {
        let http = reqwest::Client::builder()
            .user_agent(USER_AGENT)
            .connect_timeout(Duration::from_secs(15))
            .read_timeout(Duration::from_secs(30))
            .build()?;

        Ok(Self::with_client(ei_dir, api_base_url, http))
    }

    pub fn with_client(ei_dir: PathBuf, api_base_url: &str, http: reqwest::Client) -> Self {
        Self {
            ei_dir,
            http,
            api_base_url: api_base_url.trim_end_matches('/').to_owned(),
        }
    }

    pub fn ei_dir(&self) -> &Path {
        &self.ei_dir
    }

    pub fn resolve_executable(&self, config: &AppConfig) -> Option<PathBuf> {
        if let Some(custom) = &config.custom_ei_path
            && custom.is_file()
        {
            return Some(custom.clone());
        }

        let candidate = default_executable_path(&self.ei_dir);
        candidate.is_file().then_some(candidate)
    }

    pub fn installed_version(&self) -> Option<String> {
        let content = fs::read_to_string(self.ei_dir.join(EI_VERSION_FILE)).ok()?;
        let trimmed = content.trim();
        (!trimmed.is_empty()).then(|| trimmed.to_owned())
    }

    /// Queries GitHub Releases for the latest `GW2EICLI.zip` metadata.
    ///
    /// # Errors
    ///
    /// Returns [`MistLogError::Cancelled`] if cancelled, [`MistLogError::Http`] on network or
    /// HTTP status failures, or [`MistLogError::EiReleaseAssetMissing`] if `GW2EICLI.zip` is
    /// absent from the release.
    pub async fn check_latest_release(&self, cancel: CancellationToken) -> Result<EiReleaseInfo> {
        let url = format!("{}/repos/{EI_REPO}/releases/latest", self.api_base_url);
        let response = tokio::select! {
            () = cancel.cancelled() => return Err(MistLogError::Cancelled),
            res = self.http.get(&url).send() => res?.error_for_status()?,
        };

        let release: GitHubRelease = tokio::select! {
            () = cancel.cancelled() => return Err(MistLogError::Cancelled),
            res = response.json() => res?,
        };

        let asset = release
            .assets
            .into_iter()
            .find(|a| a.name.eq_ignore_ascii_case(EI_ASSET_NAME))
            .ok_or_else(|| MistLogError::EiReleaseAssetMissing(EI_ASSET_NAME.to_owned()))?;

        let sha256_digest = asset.digest.and_then(|d| {
            d.strip_prefix("sha256:")
                .or_else(|| d.strip_prefix("SHA256:"))
                .map(str::to_ascii_lowercase)
                .filter(|hex| !hex.is_empty())
        });

        Ok(EiReleaseInfo {
            tag_name: release.tag_name,
            asset_url: asset.browser_download_url,
            asset_size: asset.size,
            sha256_digest,
        })
    }

    /// Downloads, verifies (when a SHA-256 digest is provided), and atomically installs `release`.
    ///
    /// # Errors
    ///
    /// Returns [`MistLogError::Cancelled`] if cancelled, [`MistLogError::Http`] on download
    /// errors, [`MistLogError::DigestMismatch`] on checksum mismatch, [`MistLogError::Zip`] on
    /// corrupt or unsafe archives, [`MistLogError::IoPath`] on filesystem errors, or
    /// [`MistLogError::TaskJoin`] if the blocking install worker panics.
    pub async fn install_or_update(
        &self,
        release: &EiReleaseInfo,
        cancel: CancellationToken,
    ) -> Result<PathBuf> {
        let parent = self
            .ei_dir
            .parent()
            .filter(|p| !p.as_os_str().is_empty())
            .unwrap_or_else(|| Path::new("."));
        fs::create_dir_all(parent).map_err(|err| MistLogError::io_path(parent, err))?;

        let dir_name = self
            .ei_dir
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("ei");
        let download_path = parent.join(format!("{dir_name}.download.zip"));
        let staging_dir = parent.join(format!("{dir_name}.staging"));
        let backup_dir = parent.join(format!("{dir_name}.backup"));

        let download_result = self
            .download_with_digest(&release.asset_url, &download_path, &cancel)
            .await;
        let actual_digest = match download_result {
            Ok(digest) => digest,
            Err(err) => {
                let _ = fs::remove_file(&download_path);
                return Err(err);
            }
        };

        if let Some(expected) = &release.sha256_digest
            && !expected.eq_ignore_ascii_case(&actual_digest)
        {
            let _ = fs::remove_file(&download_path);
            return Err(MistLogError::DigestMismatch {
                expected: expected.clone(),
                actual: actual_digest,
            });
        }

        let ei_dir = self.ei_dir.clone();
        let tag_for_task = release.tag_name.clone();
        tokio::task::spawn_blocking(move || -> Result<()> {
            if staging_dir.exists() {
                fs::remove_dir_all(&staging_dir)
                    .map_err(|err| MistLogError::io_path(&staging_dir, err))?;
            }

            let install_res = (|| -> Result<()> {
                extract_zip_safely(&download_path, &staging_dir)?;
                let version_path = staging_dir.join(EI_VERSION_FILE);
                fs::write(&version_path, format!("{tag_for_task}\n"))
                    .map_err(|err| MistLogError::io_path(&version_path, err))?;
                swap_directories(&staging_dir, &ei_dir, &backup_dir)?;
                Ok(())
            })();

            let _ = fs::remove_file(&download_path);
            if install_res.is_err() {
                let _ = fs::remove_dir_all(&staging_dir);
            }
            install_res
        })
        .await
        .map_err(|err| MistLogError::TaskJoin(err.to_string()))??;

        Ok(default_executable_path(&self.ei_dir))
    }

    pub async fn probe_health(&self, config: &AppConfig) -> EiRuntimeStatus {
        let Some(executable) = self.resolve_executable(config) else {
            return EiRuntimeStatus::NotInstalled;
        };

        let mut cmd = build_invocation_command(&executable);
        cmd.arg("-v")
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true);

        let output = match cmd.output().await {
            Ok(output) => output,
            Err(err) => return classify_spawn_error(&executable, &err),
        };

        let stdout = String::from_utf8_lossy(&output.stdout);
        let stderr = String::from_utf8_lossy(&output.stderr);

        if output.status.success() {
            let detected = stdout
                .lines()
                .map(str::trim)
                .find(|line| line.starts_with('v') && line.len() > 1)
                .map(ToOwned::to_owned);
            let version = detected.or_else(|| self.installed_version());
            return EiRuntimeStatus::Ready {
                executable,
                version,
            };
        }

        let combined = format!("{stdout}\n{stderr}");
        let trimmed = combined.trim();
        if looks_like_missing_dotnet(trimmed) {
            EiRuntimeStatus::DotNetMissing {
                details: trimmed.to_owned(),
                install_hint: DOTNET_INSTALL_HINT.to_owned(),
            }
        } else {
            EiRuntimeStatus::LaunchFailed {
                details: format!(
                    "GW2EICLI exited with status {:?}: {trimmed}",
                    output.status.code()
                ),
            }
        }
    }

    async fn download_with_digest(
        &self,
        url: &str,
        dest: &Path,
        cancel: &CancellationToken,
    ) -> Result<String> {
        let mut response = tokio::select! {
            () = cancel.cancelled() => return Err(MistLogError::Cancelled),
            res = self.http.get(url).send() => res?.error_for_status()?,
        };

        let mut file = tokio::fs::File::create(dest)
            .await
            .map_err(|err| MistLogError::io_path(dest, err))?;
        let mut hasher = Sha256::new();

        loop {
            let chunk = tokio::select! {
                () = cancel.cancelled() => return Err(MistLogError::Cancelled),
                res = response.chunk() => res?,
            };
            let Some(bytes) = chunk else {
                break;
            };
            hasher.update(&bytes);
            file.write_all(&bytes)
                .await
                .map_err(|err| MistLogError::io_path(dest, err))?;
        }

        file.flush()
            .await
            .map_err(|err| MistLogError::io_path(dest, err))?;
        Ok(bytes_to_lower_hex(&hasher.finalize()))
    }
}

fn classify_spawn_error(executable: &Path, err: &io::Error) -> EiRuntimeStatus {
    let is_missing_dotnet_host = !cfg!(windows)
        && err.kind() == io::ErrorKind::NotFound
        && executable
            .extension()
            .is_some_and(|ext| ext.eq_ignore_ascii_case("dll"));

    if is_missing_dotnet_host {
        EiRuntimeStatus::DotNetMissing {
            details: format!("dotnet host not found for {}: {err}", executable.display()),
            install_hint: DOTNET_INSTALL_HINT.to_owned(),
        }
    } else {
        EiRuntimeStatus::LaunchFailed {
            details: format!("failed to execute {}: {err}", executable.display()),
        }
    }
}

fn looks_like_missing_dotnet(text: &str) -> bool {
    let lower = text.to_ascii_lowercase();
    lower.contains(".net")
        || lower.contains("hostfxr")
        || lower.contains("microsoft.netcore.app")
        || lower.contains("dotnet")
}

pub(crate) fn default_executable_path(ei_dir: &Path) -> PathBuf {
    #[cfg(windows)]
    {
        ei_dir.join(crate::constants::EI_WINDOWS_EXE)
    }
    #[cfg(not(windows))]
    {
        ei_dir.join(crate::constants::EI_DOTNET_DLL)
    }
}

pub(crate) fn build_invocation_command(executable: &Path) -> Command {
    #[cfg(windows)]
    {
        let mut cmd = Command::new(executable);
        cmd.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
        cmd
    }
    #[cfg(not(windows))]
    {
        let is_dll = executable
            .extension()
            .is_some_and(|ext| ext.eq_ignore_ascii_case("dll"));
        if is_dll {
            let mut cmd = Command::new("dotnet");
            cmd.arg(executable);
            cmd
        } else {
            Command::new(executable)
        }
    }
}

fn bytes_to_lower_hex(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len() * 2);
    for byte in bytes {
        let _ = write!(out, "{byte:02x}");
    }
    out
}

fn extract_zip_safely(zip_path: &Path, dest_dir: &Path) -> Result<()> {
    fs::create_dir_all(dest_dir).map_err(|err| MistLogError::io_path(dest_dir, err))?;
    let file = fs::File::open(zip_path).map_err(|err| MistLogError::io_path(zip_path, err))?;
    let mut archive = ZipArchive::new(file)
        .map_err(|err| MistLogError::Zip(format!("failed to open archive: {err}")))?;

    for idx in 0..archive.len() {
        let mut entry = archive
            .by_index(idx)
            .map_err(|err| MistLogError::Zip(format!("failed to read zip entry {idx}: {err}")))?;

        let Some(relative) = entry.enclosed_name() else {
            let name = entry.name();
            let display_name = name.as_deref().unwrap_or("<non-utf8>");
            return Err(MistLogError::Zip(format!(
                "unsafe archive entry path: {display_name}"
            )));
        };

        let out_path = dest_dir.join(relative);
        if entry.is_dir() {
            fs::create_dir_all(&out_path).map_err(|err| MistLogError::io_path(&out_path, err))?;
            continue;
        }

        if let Some(parent) = out_path.parent() {
            fs::create_dir_all(parent).map_err(|err| MistLogError::io_path(parent, err))?;
        }

        let mut out_file =
            fs::File::create(&out_path).map_err(|err| MistLogError::io_path(&out_path, err))?;
        io::copy(&mut entry, &mut out_file).map_err(|err| MistLogError::io_path(&out_path, err))?;
    }

    Ok(())
}

fn swap_directories(staging: &Path, target: &Path, backup: &Path) -> Result<()> {
    if backup.exists() {
        fs::remove_dir_all(backup).map_err(|err| MistLogError::io_path(backup, err))?;
    }

    let had_existing = target.exists();
    if had_existing {
        fs::rename(target, backup).map_err(|err| MistLogError::io_path(target, err))?;
    }

    if let Err(err) = fs::rename(staging, target) {
        if had_existing {
            let _ = fs::rename(backup, target);
        }
        return Err(MistLogError::io_path(target, err));
    }

    if had_existing {
        let _ = fs::remove_dir_all(backup);
    }

    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn formats_sha256_digest_as_lowercase_hex() {
        let mut hasher = Sha256::new();
        hasher.update(b"mistlog");
        let hex = bytes_to_lower_hex(&hasher.finalize());
        assert_eq!(hex.len(), 64);
        assert!(
            hex.chars()
                .all(|c| c.is_ascii_hexdigit() && !c.is_ascii_uppercase())
        );
    }

    #[test]
    fn resolve_executable_prefers_custom_override_when_present() {
        let dir = tempfile::tempdir().unwrap();
        let custom = dir.path().join("custom-ei");
        fs::write(&custom, b"bin").unwrap();

        let mgr = EiManager::new(dir.path().join("ei")).unwrap();
        let cfg = AppConfig {
            custom_ei_path: Some(custom.clone()),
            ..AppConfig::default()
        };

        assert_eq!(mgr.resolve_executable(&cfg), Some(custom));
    }

    #[test]
    fn default_binary_name_matches_target_os() {
        let base = PathBuf::from("/tmp/ei");
        let resolved = default_executable_path(&base);
        #[cfg(windows)]
        assert_eq!(resolved, base.join(crate::constants::EI_WINDOWS_EXE));
        #[cfg(not(windows))]
        assert_eq!(resolved, base.join(crate::constants::EI_DOTNET_DLL));
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn probe_health_covers_not_installed_ready_dotnet_missing_and_launch_failed() {
        use std::os::unix::fs::PermissionsExt;

        let dir = tempfile::tempdir().unwrap();
        let ei_dir = dir.path().join("ei");
        fs::create_dir_all(&ei_dir).unwrap();
        let mgr = EiManager::new(ei_dir.clone()).unwrap();

        assert_eq!(
            mgr.probe_health(&AppConfig::default()).await,
            EiRuntimeStatus::NotInstalled
        );

        // Ready via stdout `v*` line
        let v_bin = dir.path().join("v-ei");
        fs::write(&v_bin, "#!/bin/sh\necho 'v3.35.0.0'\n").unwrap();
        fs::set_permissions(&v_bin, fs::Permissions::from_mode(0o755)).unwrap();
        let v_cfg = AppConfig {
            custom_ei_path: Some(v_bin.clone()),
            ..AppConfig::default()
        };
        assert_eq!(
            mgr.probe_health(&v_cfg).await,
            EiRuntimeStatus::Ready {
                executable: v_bin,
                version: Some("v3.35.0.0".to_owned())
            }
        );

        // Ready via version.txt fallback when stdout has no `v*` line
        fs::write(ei_dir.join(EI_VERSION_FILE), "v3.34.1.0\n").unwrap();
        let ok_bin = dir.path().join("ok-ei");
        fs::write(&ok_bin, "#!/bin/sh\necho 'GW2EICLI ready'\n").unwrap();
        fs::set_permissions(&ok_bin, fs::Permissions::from_mode(0o755)).unwrap();
        let ok_cfg = AppConfig {
            custom_ei_path: Some(ok_bin.clone()),
            ..AppConfig::default()
        };
        assert_eq!(
            mgr.probe_health(&ok_cfg).await,
            EiRuntimeStatus::Ready {
                executable: ok_bin,
                version: Some("v3.34.1.0".to_owned())
            }
        );

        // Non-zero hostfxr error -> DotNetMissing
        let dotnet_bin = dir.path().join("missing-dotnet");
        fs::write(
            &dotnet_bin,
            "#!/bin/sh\necho 'Failed to load hostfxr for .NET 10.0' >&2\nexit 150\n",
        )
        .unwrap();
        fs::set_permissions(&dotnet_bin, fs::Permissions::from_mode(0o755)).unwrap();
        let dotnet_cfg = AppConfig {
            custom_ei_path: Some(dotnet_bin),
            ..AppConfig::default()
        };
        assert!(matches!(
            mgr.probe_health(&dotnet_cfg).await,
            EiRuntimeStatus::DotNetMissing { details, .. } if details.contains("hostfxr")
        ));

        // Non-.NET failure -> LaunchFailed
        let crash_bin = dir.path().join("crash-ei");
        fs::write(
            &crash_bin,
            "#!/bin/sh\necho 'corrupt binary' >&2\nexit 42\n",
        )
        .unwrap();
        fs::set_permissions(&crash_bin, fs::Permissions::from_mode(0o755)).unwrap();
        let crash_cfg = AppConfig {
            custom_ei_path: Some(crash_bin),
            ..AppConfig::default()
        };
        assert!(matches!(
            mgr.probe_health(&crash_cfg).await,
            EiRuntimeStatus::LaunchFailed { details } if details.contains("corrupt binary")
        ));
    }

    #[test]
    fn looks_like_missing_dotnet_does_not_match_bare_version_numbers() {
        assert!(!looks_like_missing_dotnet(
            "Windows NT 10.0.22631 access denied"
        ));
        assert!(looks_like_missing_dotnet(
            "You must install .NET to run this application"
        ));
        assert!(looks_like_missing_dotnet("Failed to load hostfxr.dll"));
        assert!(looks_like_missing_dotnet("Microsoft.NETCore.App not found"));
        assert!(looks_like_missing_dotnet("dotnet runtime unavailable"));
    }
}
