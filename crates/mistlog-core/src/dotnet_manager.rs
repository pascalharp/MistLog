use std::collections::HashSet;
use std::env;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::Duration;

use serde::Deserialize;
use sha2::{Digest, Sha512};
use tokio::io::AsyncWriteExt;
use tokio_util::sync::CancellationToken;

use crate::config::{AppConfig, DotNetInstallMode};
use crate::constants::{
    DOTNET_CHANNEL_VERSION, DOTNET_RELEASES_URL, DOTNET_VERSION_FILE, DOTNET_WIN_X64_RID,
    DOTNET_WIN_X64_ZIP_NAME, DOTNET_WINDOWS_EXE, USER_AGENT,
};
use crate::ei_manager::{
    build_invocation_command, bytes_to_lower_hex, extract_zip_safely, swap_directories,
};
use crate::error::{MistLogError, Result};

const RUNTIME_PRODUCT_NAME: &str = "Microsoft.NETCore.App";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DotNetReleaseInfo {
    pub version: String,
    pub asset_url: String,
    pub sha512_hash: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DotNetActiveSource {
    Managed,
    ManualSystem,
    ManualCustom,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DotNetRuntimeStatus {
    Ready {
        source: DotNetActiveSource,
        version: Option<String>,
        dotnet_root: Option<PathBuf>,
    },
    Missing {
        source: DotNetActiveSource,
        details: String,
    },
}

#[derive(Debug, Deserialize)]
struct DotNetChannelReleases {
    #[serde(rename = "latest-runtime", default)]
    latest_runtime: Option<String>,
    #[serde(default)]
    releases: Vec<DotNetReleaseEntry>,
}

#[derive(Debug, Deserialize)]
struct DotNetReleaseEntry {
    runtime: Option<DotNetRuntimeBlock>,
}

#[derive(Debug, Deserialize)]
struct DotNetRuntimeBlock {
    version: String,
    #[serde(default)]
    files: Vec<DotNetReleaseFile>,
}

#[derive(Debug, Deserialize)]
struct DotNetReleaseFile {
    #[serde(default)]
    name: String,
    #[serde(default)]
    rid: String,
    #[serde(default)]
    url: String,
    #[serde(default)]
    hash: String,
}

/// Manages optional addon-scoped portable `.NET 10` runtime installs and runtime probing.
pub struct DotNetManager {
    dotnet_dir: PathBuf,
    http: reqwest::Client,
    releases_url: String,
}

impl DotNetManager {
    /// Creates a manager targeting Microsoft's official `.NET 10.0` release metadata JSON.
    ///
    /// # Errors
    ///
    /// Returns [`MistLogError::Http`] if building the underlying HTTP client fails.
    pub fn new(dotnet_dir: PathBuf) -> Result<Self> {
        Self::with_releases_url(dotnet_dir, DOTNET_RELEASES_URL)
    }

    /// Creates a manager targeting a custom release metadata URL (for example a mock server).
    ///
    /// # Errors
    ///
    /// Returns [`MistLogError::Http`] if building the underlying HTTP client fails.
    pub fn with_releases_url(dotnet_dir: PathBuf, releases_url: &str) -> Result<Self> {
        let http = reqwest::Client::builder()
            .user_agent(USER_AGENT)
            .connect_timeout(Duration::from_secs(15))
            .read_timeout(Duration::from_secs(30))
            .build()?;
        Ok(Self::with_client(dotnet_dir, releases_url, http))
    }

    pub fn with_client(dotnet_dir: PathBuf, releases_url: &str, http: reqwest::Client) -> Self {
        Self {
            dotnet_dir,
            http,
            releases_url: releases_url.to_owned(),
        }
    }

    pub fn dotnet_dir(&self) -> &Path {
        &self.dotnet_dir
    }

    pub fn has_managed_install(&self) -> bool {
        self.dotnet_dir.join(DOTNET_WINDOWS_EXE).is_file()
    }

    pub fn managed_version(&self) -> Option<String> {
        if let Ok(content) = fs::read_to_string(self.dotnet_dir.join(DOTNET_VERSION_FILE)) {
            let trimmed = content.trim();
            if !trimmed.is_empty() {
                return Some(trimmed.to_owned());
            }
        }
        highest_runtime_dir_version(&self.dotnet_dir.join("shared").join(RUNTIME_PRODUCT_NAME))
    }

    /// Fetches Microsoft's `.NET 10.0` release metadata and resolves the latest `win-x64`
    /// runtime `.zip` URL and SHA-512 hash.
    ///
    /// # Errors
    ///
    /// Returns [`MistLogError::Cancelled`] if cancelled, [`MistLogError::Http`] on transport or
    /// HTTP errors, or [`MistLogError::DotNetReleaseAssetMissing`] if the expected asset is
    /// absent or has an invalid SHA-512 digest.
    pub async fn check_latest_release(
        &self,
        cancel: CancellationToken,
    ) -> Result<DotNetReleaseInfo> {
        let response = tokio::select! {
            () = cancel.cancelled() => return Err(MistLogError::Cancelled),
            res = self.http.get(&self.releases_url).send() => res?.error_for_status()?,
        };

        let metadata: DotNetChannelReleases = tokio::select! {
            () = cancel.cancelled() => return Err(MistLogError::Cancelled),
            res = response.json() => res?,
        };

        let latest_target = metadata
            .latest_runtime
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty());

        let runtime = metadata
            .releases
            .into_iter()
            .filter_map(|entry| entry.runtime)
            .find(|rt| match latest_target {
                Some(target) => rt.version.trim() == target,
                None => true,
            })
            .ok_or_else(|| {
                MistLogError::DotNetReleaseAssetMissing(format!(
                    "no runtime entry found for channel {DOTNET_CHANNEL_VERSION}"
                ))
            })?;

        let file = runtime
            .files
            .into_iter()
            .find(|f| {
                f.rid.eq_ignore_ascii_case(DOTNET_WIN_X64_RID)
                    && f.name.eq_ignore_ascii_case(DOTNET_WIN_X64_ZIP_NAME)
            })
            .ok_or_else(|| {
                MistLogError::DotNetReleaseAssetMissing(DOTNET_WIN_X64_ZIP_NAME.to_owned())
            })?;

        let asset_url = file.url.trim().to_owned();
        let sha512_hash = file.hash.trim().to_ascii_lowercase();
        if asset_url.is_empty()
            || sha512_hash.len() != 128
            || !sha512_hash.bytes().all(|b| b.is_ascii_hexdigit())
        {
            return Err(MistLogError::DotNetReleaseAssetMissing(format!(
                "invalid URL or SHA-512 hash for {DOTNET_WIN_X64_ZIP_NAME}"
            )));
        }

        Ok(DotNetReleaseInfo {
            version: runtime.version.trim().to_owned(),
            asset_url,
            sha512_hash,
        })
    }

    /// Downloads, SHA-512 verifies, and atomically installs `release` into `dotnet_dir`.
    ///
    /// # Errors
    ///
    /// Returns [`MistLogError::Cancelled`] if cancelled, [`MistLogError::Http`] on download
    /// errors, [`MistLogError::DigestMismatch`] on checksum mismatch, [`MistLogError::Zip`] on
    /// corrupt or unsafe archives, [`MistLogError::IoPath`] on filesystem errors, or
    /// [`MistLogError::TaskJoin`] if the blocking install worker panics.
    pub async fn install_or_update(
        &self,
        release: &DotNetReleaseInfo,
        cancel: CancellationToken,
    ) -> Result<PathBuf> {
        let parent = self
            .dotnet_dir
            .parent()
            .filter(|p| !p.as_os_str().is_empty())
            .unwrap_or_else(|| Path::new("."));
        fs::create_dir_all(parent).map_err(|err| MistLogError::io_path(parent, err))?;

        let (download_path, staging_dir, backup_dir) = sibling_paths(&self.dotnet_dir, "dotnet");

        let actual_digest = match self
            .download_with_sha512(&release.asset_url, &download_path, &cancel)
            .await
        {
            Ok(digest) => digest,
            Err(err) => {
                let _ = fs::remove_file(&download_path);
                return Err(err);
            }
        };

        if !release.sha512_hash.eq_ignore_ascii_case(&actual_digest) {
            let _ = fs::remove_file(&download_path);
            return Err(MistLogError::DigestMismatch {
                expected: release.sha512_hash.to_ascii_lowercase(),
                actual: actual_digest,
            });
        }

        let dotnet_dir = self.dotnet_dir.clone();
        let version_for_task = release.version.clone();
        tokio::task::spawn_blocking(move || -> Result<()> {
            if staging_dir.exists() {
                fs::remove_dir_all(&staging_dir)
                    .map_err(|err| MistLogError::io_path(&staging_dir, err))?;
            }

            let install_res = (|| -> Result<()> {
                extract_zip_safely(&download_path, &staging_dir)?;
                let version_path = staging_dir.join(DOTNET_VERSION_FILE);
                fs::write(&version_path, format!("{version_for_task}\n"))
                    .map_err(|err| MistLogError::io_path(&version_path, err))?;
                swap_directories(&staging_dir, &dotnet_dir, &backup_dir)?;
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

        Ok(self.dotnet_dir.clone())
    }

    /// Probes the active `.NET 10` runtime according to `config.dotnet_mode`.
    pub async fn probe_runtime(&self, config: &AppConfig) -> DotNetRuntimeStatus {
        match config.dotnet_mode {
            DotNetInstallMode::Managed => {
                let exe = self.dotnet_dir.join(DOTNET_WINDOWS_EXE);
                if !exe.is_file() {
                    return DotNetRuntimeStatus::Missing {
                        source: DotNetActiveSource::Managed,
                        details: "Managed .NET 10 runtime is not installed.".to_owned(),
                    };
                }
                match probe_dotnet_exe(&exe, Some(&self.dotnet_dir)).await {
                    Ok(Some((version, _))) => DotNetRuntimeStatus::Ready {
                        source: DotNetActiveSource::Managed,
                        version: Some(version),
                        dotnet_root: Some(self.dotnet_dir.clone()),
                    },
                    Ok(None) => DotNetRuntimeStatus::Missing {
                        source: DotNetActiveSource::Managed,
                        details: format!(
                            "Managed .NET folder does not contain {RUNTIME_PRODUCT_NAME} 10.x."
                        ),
                    },
                    Err(details) => DotNetRuntimeStatus::Missing {
                        source: DotNetActiveSource::Managed,
                        details,
                    },
                }
            }
            DotNetInstallMode::Manual => {
                if let Some(custom_root) = &config.custom_dotnet_root {
                    let exe = custom_root.join(DOTNET_WINDOWS_EXE);
                    if !exe.is_file() {
                        return DotNetRuntimeStatus::Missing {
                            source: DotNetActiveSource::ManualCustom,
                            details: format!(
                                "{DOTNET_WINDOWS_EXE} not found in {}",
                                custom_root.display()
                            ),
                        };
                    }
                    return match probe_dotnet_exe(&exe, Some(custom_root)).await {
                        Ok(Some((version, _))) => DotNetRuntimeStatus::Ready {
                            source: DotNetActiveSource::ManualCustom,
                            version: Some(version),
                            dotnet_root: Some(custom_root.clone()),
                        },
                        Ok(None) => DotNetRuntimeStatus::Missing {
                            source: DotNetActiveSource::ManualCustom,
                            details: format!(
                                "Custom .NET folder does not contain {RUNTIME_PRODUCT_NAME} 10.x."
                            ),
                        },
                        Err(details) => DotNetRuntimeStatus::Missing {
                            source: DotNetActiveSource::ManualCustom,
                            details,
                        },
                    };
                }

                for candidate in system_dotnet_candidates() {
                    if let Ok(Some((version, detected_root))) =
                        probe_dotnet_exe(&candidate, None).await
                    {
                        return DotNetRuntimeStatus::Ready {
                            source: DotNetActiveSource::ManualSystem,
                            version: Some(version),
                            dotnet_root: detected_root,
                        };
                    }
                }

                DotNetRuntimeStatus::Missing {
                    source: DotNetActiveSource::ManualSystem,
                    details: format!(
                        "System .NET 10 runtime ({RUNTIME_PRODUCT_NAME} 10.x) was not detected."
                    ),
                }
            }
        }
    }

    async fn download_with_sha512(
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
        let mut hasher = Sha512::new();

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

/// Parses `dotnet --list-runtimes` output and returns the highest installed
/// `Microsoft.NETCore.App` version in the `10.x` channel along with its inferred `DOTNET_ROOT`.
pub fn parse_dotnet10_runtime_entry(stdout: &str) -> Option<(String, Option<PathBuf>)> {
    struct BestEntry {
        parsed: (u64, u64, u64),
        version: String,
        root: Option<PathBuf>,
    }

    let mut best: Option<BestEntry> = None;
    for line in stdout.lines() {
        let mut parts = line.split_whitespace();
        let Some(product) = parts.next() else {
            continue;
        };
        let Some(version) = parts.next() else {
            continue;
        };
        if !product.eq_ignore_ascii_case(RUNTIME_PRODUCT_NAME) {
            continue;
        }
        let Some(parsed) = parse_dotnet10_triplet(version) else {
            continue;
        };
        let replace = best.as_ref().is_none_or(|b| parsed > b.parsed);
        if replace {
            let root = extract_dotnet_root_from_runtime_line(line);
            best = Some(BestEntry {
                parsed,
                version: version.to_owned(),
                root,
            });
        }
    }
    best.map(|b| (b.version, b.root))
}

/// Parses `dotnet --list-runtimes` output and returns the highest installed
/// `Microsoft.NETCore.App` version in the `10.x` channel.
pub fn parse_dotnet10_runtime_version(stdout: &str) -> Option<String> {
    parse_dotnet10_runtime_entry(stdout).map(|(ver, _)| ver)
}

fn extract_dotnet_root_from_runtime_line(line: &str) -> Option<PathBuf> {
    let start = line.find('[')?;
    let rest = &line[start + 1..];
    let end = rest.find(']')?;
    let shared_dir = Path::new(rest[..end].trim());
    let root = shared_dir.parent()?.parent()?;
    (!root.as_os_str().is_empty()).then(|| root.to_path_buf())
}

fn parse_dotnet10_triplet(version: &str) -> Option<(u64, u64, u64)> {
    let core = version.split(['-', '+']).next()?;
    let mut segs = core.split('.');
    let major: u64 = segs.next()?.parse().ok()?;
    if major != 10 {
        return None;
    }
    let minor: u64 = segs.next().and_then(|s| s.parse().ok()).unwrap_or(0);
    let patch: u64 = segs.next().and_then(|s| s.parse().ok()).unwrap_or(0);
    Some((major, minor, patch))
}

fn highest_runtime_dir_version(shared_dir: &Path) -> Option<String> {
    let entries = fs::read_dir(shared_dir).ok()?;
    let mut best: Option<((u64, u64, u64), String)> = None;
    for entry in entries.flatten() {
        let name = entry.file_name().to_string_lossy().into_owned();
        if let Some(parsed) = parse_dotnet10_triplet(&name) {
            let replace = best.as_ref().is_none_or(|(best_ver, _)| parsed > *best_ver);
            if replace {
                best = Some((parsed, name));
            }
        }
    }
    best.map(|(_, ver)| ver)
}

fn system_dotnet_candidates() -> Vec<PathBuf> {
    let mut out = vec![PathBuf::from("dotnet")];
    let mut seen = HashSet::new();
    seen.insert(PathBuf::from("dotnet"));

    let mut roots = Vec::new();
    if let Some(env_root) = env::var_os("DOTNET_ROOT").filter(|v| !v.is_empty()) {
        roots.push(PathBuf::from(env_root));
    }
    if let Some(program_files) = env::var_os("ProgramFiles").filter(|v| !v.is_empty()) {
        roots.push(PathBuf::from(program_files).join("dotnet"));
    }
    roots.push(PathBuf::from(r"C:\Program Files\dotnet"));

    for root in roots {
        let exe = root.join(DOTNET_WINDOWS_EXE);
        if exe.is_file() && seen.insert(exe.clone()) {
            out.push(exe);
        }
    }
    out
}

async fn probe_dotnet_exe(
    executable: &Path,
    dotnet_root: Option<&Path>,
) -> std::result::Result<Option<(String, Option<PathBuf>)>, String> {
    let mut cmd = build_invocation_command(executable, dotnet_root);
    cmd.arg("--list-runtimes")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);

    let output = cmd
        .output()
        .await
        .map_err(|err| format!("failed to execute {}: {err}", executable.display()))?;
    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        let trimmed = stderr.trim();
        return Err(if trimmed.is_empty() {
            format!(
                "{} exited with status {:?}",
                executable.display(),
                output.status.code()
            )
        } else {
            trimmed.to_owned()
        });
    }

    let stdout = String::from_utf8_lossy(&output.stdout);
    Ok(parse_dotnet10_runtime_entry(&stdout))
}

fn sibling_paths(target_dir: &Path, fallback_name: &str) -> (PathBuf, PathBuf, PathBuf) {
    let parent = target_dir
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    let dir_name = target_dir
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or(fallback_name);
    (
        parent.join(format!("{dir_name}.download.zip")),
        parent.join(format!("{dir_name}.staging")),
        parent.join(format!("{dir_name}.backup")),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_highest_dotnet_10_runtime_and_ignores_other_channels() {
        let sample = "\
Microsoft.NETCore.App 8.0.14 [C:\\Program Files\\dotnet\\shared\\Microsoft.NETCore.App]
Microsoft.NETCore.App 9.0.2 [C:\\Program Files\\dotnet\\shared\\Microsoft.NETCore.App]
Microsoft.NETCore.App 10.0.2 [C:\\Program Files\\dotnet\\shared\\Microsoft.NETCore.App]
Microsoft.WindowsDesktop.App 10.0.16 [C:\\Program Files\\dotnet\\shared\\Microsoft.WindowsDesktop.App]
Microsoft.NETCore.App 10.0.16 [C:\\Program Files\\dotnet\\shared\\Microsoft.NETCore.App]
Microsoft.NETCore.App 10.0.9 [C:\\Program Files\\dotnet\\shared\\Microsoft.NETCore.App]
";
        assert_eq!(
            parse_dotnet10_runtime_version(sample).as_deref(),
            Some("10.0.16")
        );
        assert_eq!(
            parse_dotnet10_runtime_version(
                "Microsoft.NETCore.App 8.0.14 [C:\\dotnet]\nMicrosoft.WindowsDesktop.App 10.0.16 [C:\\dotnet]\n"
            ),
            None
        );
        assert_eq!(parse_dotnet10_runtime_version(""), None);
    }

    #[test]
    fn extracts_dotnet_root_from_runtime_line_and_entry() {
        let line = r"Microsoft.NETCore.App 10.0.16 [C:\Users\dev\scoop\apps\dotnet-sdk\current\shared\Microsoft.NETCore.App]";
        assert_eq!(
            extract_dotnet_root_from_runtime_line(line),
            Some(PathBuf::from(r"C:\Users\dev\scoop\apps\dotnet-sdk\current"))
        );
        assert_eq!(
            extract_dotnet_root_from_runtime_line("Microsoft.NETCore.App 10.0.16"),
            None
        );
        assert_eq!(
            extract_dotnet_root_from_runtime_line(r"Microsoft.NETCore.App 10.0.16 [C:\dotnet]"),
            None
        );

        let sample = "\
Microsoft.NETCore.App 10.0.2 [C:\\Old\\dotnet\\shared\\Microsoft.NETCore.App]
Microsoft.NETCore.App 10.0.16 [C:\\Scoop\\dotnet\\shared\\Microsoft.NETCore.App]
Microsoft.WindowsDesktop.App 10.0.20 [C:\\Other\\dotnet\\shared\\Microsoft.WindowsDesktop.App]
";
        assert_eq!(
            parse_dotnet10_runtime_entry(sample),
            Some((
                "10.0.16".to_owned(),
                Some(PathBuf::from(r"C:\Scoop\dotnet"))
            ))
        );
    }

    #[tokio::test]
    async fn probe_runtime_reports_missing_for_absent_managed_and_custom_dirs() {
        let dir = tempfile::tempdir().unwrap();
        let mgr = DotNetManager::new(dir.path().join("dotnet")).unwrap();

        let managed_cfg = AppConfig {
            dotnet_mode: DotNetInstallMode::Managed,
            ..AppConfig::default()
        };
        assert!(matches!(
            mgr.probe_runtime(&managed_cfg).await,
            DotNetRuntimeStatus::Missing {
                source: DotNetActiveSource::Managed,
                ..
            }
        ));

        let custom_cfg = AppConfig {
            dotnet_mode: DotNetInstallMode::Manual,
            custom_dotnet_root: Some(dir.path().join("custom-dotnet")),
            ..AppConfig::default()
        };
        assert!(matches!(
            mgr.probe_runtime(&custom_cfg).await,
            DotNetRuntimeStatus::Missing {
                source: DotNetActiveSource::ManualCustom,
                ..
            }
        ));
    }
}
