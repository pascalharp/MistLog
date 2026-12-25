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
    pub fn new(ei_dir: PathBuf) -> Result<Self> {
        Self::with_api_base_url(ei_dir, GITHUB_API_BASE_URL)
    }

    pub fn with_api_base_url(ei_dir: PathBuf, api_base_url: &str) -> Result<Self> {
        let http = reqwest::Client::builder()
            .user_agent(USER_AGENT)
            .connect_timeout(Duration::from_secs(15))
            .build()?;

        Ok(Self {
            ei_dir,
            http,
            api_base_url: api_base_url.trim_end_matches('/').to_owned(),
        })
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
        fs::create_dir_all(parent)?;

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

        if staging_dir.exists() {
            let _ = fs::remove_dir_all(&staging_dir);
        }

        let zip_path_for_task = download_path.clone();
        let staging_for_task = staging_dir.clone();
        let tag_for_task = release.tag_name.clone();
        let extract_res = tokio::task::spawn_blocking(move || {
            extract_zip_safely(&zip_path_for_task, &staging_for_task)?;
            fs::write(
                staging_for_task.join(EI_VERSION_FILE),
                format!("{tag_for_task}\n"),
            )?;
            Ok::<(), MistLogError>(())
        })
        .await;

        let _ = fs::remove_file(&download_path);

        match extract_res {
            Ok(Ok(())) => {}
            Ok(Err(err)) => {
                let _ = fs::remove_dir_all(&staging_dir);
                return Err(err);
            }
            Err(join_err) => {
                let _ = fs::remove_dir_all(&staging_dir);
                return Err(MistLogError::Zip(format!(
                    "extraction task failed: {join_err}"
                )));
            }
        }

        if let Err(err) = swap_directories(&staging_dir, &self.ei_dir, &backup_dir) {
            let _ = fs::remove_dir_all(&staging_dir);
            return Err(err);
        }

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
            Err(err) if err.kind() == io::ErrorKind::NotFound => {
                return EiRuntimeStatus::DotNetMissing {
                    details: format!(
                        "failed to launch runtime for {}: {err}",
                        executable.display()
                    ),
                    install_hint: DOTNET_INSTALL_HINT.to_owned(),
                };
            }
            Err(err) => {
                return EiRuntimeStatus::DotNetMissing {
                    details: format!("failed to execute {}: {err}", executable.display()),
                    install_hint: DOTNET_INSTALL_HINT.to_owned(),
                };
            }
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
        let lower = combined.to_ascii_lowercase();
        let details = if lower.contains(".net")
            || lower.contains("hostfxr")
            || lower.contains("microsoft.netcore.app")
            || lower.contains("10.0")
        {
            combined.trim().to_owned()
        } else {
            format!(
                "GW2EICLI exited with status {:?}: {}",
                output.status.code(),
                combined.trim()
            )
        };

        EiRuntimeStatus::DotNetMissing {
            details,
            install_hint: DOTNET_INSTALL_HINT.to_owned(),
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

        let mut file = tokio::fs::File::create(dest).await?;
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
            file.write_all(&bytes).await?;
        }

        file.flush().await?;
        Ok(bytes_to_lower_hex(&hasher.finalize()))
    }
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
    fs::create_dir_all(dest_dir)?;
    let file = fs::File::open(zip_path)?;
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
            fs::create_dir_all(&out_path)?;
            continue;
        }

        if let Some(parent) = out_path.parent() {
            fs::create_dir_all(parent)?;
        }

        let mut out_file = fs::File::create(&out_path)?;
        io::copy(&mut entry, &mut out_file)?;
    }

    Ok(())
}

fn swap_directories(staging: &Path, target: &Path, backup: &Path) -> Result<()> {
    if backup.exists() {
        fs::remove_dir_all(backup)?;
    }

    let had_existing = target.exists();
    if had_existing {
        fs::rename(target, backup)?;
    }

    if let Err(err) = fs::rename(staging, target) {
        if had_existing {
            let _ = fs::rename(backup, target);
        }
        return Err(err.into());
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
}
