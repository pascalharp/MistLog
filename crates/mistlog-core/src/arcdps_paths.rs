use std::fs;
use std::path::{Path, PathBuf};

use crate::config::AppConfig;
use crate::error::{MistLogError, Result};

const ARCDPS_CBTLOGS_DIR: &str = "arcdps.cbtlogs";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LogDirSource {
    CustomConfig,
    ArcDpsIni,
    DefaultDocuments,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResolvedLogDir {
    pub path: PathBuf,
    pub source: LogDirSource,
}

/// Resolves the `ArcDPS` combat logs directory in priority order:
/// 1. `config.custom_logs_dir`
/// 2. `<gw2_dir>/addons/arcdps/arcdps.ini` (`[main]` -> `boss_encounter_path`)
/// 3. `<Documents>/Guild Wars 2/addons/arcdps/arcdps.cbtlogs`
///
/// # Errors
///
/// Returns [`MistLogError::LogsDirNotFound`] if no override is configured and the system
/// Documents directory cannot be determined.
pub fn resolve_logs_dir(config: &AppConfig, gw2_dir: Option<&Path>) -> Result<ResolvedLogDir> {
    resolve_logs_dir_with_documents(config, gw2_dir, default_documents_dir())
}

pub fn resolve_logs_dir_with_documents(
    config: &AppConfig,
    gw2_dir: Option<&Path>,
    documents_dir: Option<PathBuf>,
) -> Result<ResolvedLogDir> {
    if let Some(custom) = &config.custom_logs_dir
        && !custom.as_os_str().is_empty()
    {
        return Ok(ResolvedLogDir {
            path: resolve_arcdps_subdir(custom.clone()),
            source: LogDirSource::CustomConfig,
        });
    }

    if let Some(gw2_root) = gw2_dir {
        let ini_path = gw2_root.join("addons").join("arcdps").join("arcdps.ini");
        match fs::read_to_string(&ini_path) {
            Ok(content) => {
                if let Some(ini_dir) = parse_arcdps_ini_boss_path(&content) {
                    let resolved = if ini_dir.is_relative() {
                        gw2_root.join(ini_dir)
                    } else {
                        ini_dir
                    };
                    return Ok(ResolvedLogDir {
                        path: resolve_arcdps_subdir(resolved),
                        source: LogDirSource::ArcDpsIni,
                    });
                }
            }
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => {}
            Err(err) => {
                tracing::warn!(
                    path = %ini_path.display(),
                    error = %err,
                    "failed to read arcdps.ini, falling back to default Documents path"
                );
            }
        }
    }

    let docs = documents_dir.ok_or_else(|| {
        MistLogError::LogsDirNotFound(
            "system Documents directory could not be determined".to_owned(),
        )
    })?;

    Ok(ResolvedLogDir {
        path: docs
            .join("Guild Wars 2")
            .join("addons")
            .join("arcdps")
            .join(ARCDPS_CBTLOGS_DIR),
        source: LogDirSource::DefaultDocuments,
    })
}

/// Parses `boss_encounter_path` from the `[main]` section of `arcdps.ini`.
pub fn parse_arcdps_ini_boss_path(ini_content: &str) -> Option<PathBuf> {
    let mut in_main_section = false;

    for raw_line in ini_content.lines() {
        let line = raw_line.trim().trim_start_matches('\u{feff}');
        if line.is_empty() || line.starts_with(';') || line.starts_with('#') {
            continue;
        }

        if let Some(section) = line.strip_prefix('[').and_then(|s| s.strip_suffix(']')) {
            in_main_section = section.trim().eq_ignore_ascii_case("main");
            continue;
        }

        if !in_main_section {
            continue;
        }

        if let Some((key, value)) = line.split_once('=')
            && key.trim().eq_ignore_ascii_case("boss_encounter_path")
        {
            let cleaned = strip_matching_quotes(value.trim());
            if !cleaned.is_empty() {
                return Some(PathBuf::from(cleaned));
            }
        }
    }

    None
}

fn strip_matching_quotes(value: &str) -> &str {
    if value.len() >= 2
        && ((value.starts_with('"') && value.ends_with('"'))
            || (value.starts_with('\'') && value.ends_with('\'')))
    {
        &value[1..value.len() - 1]
    } else {
        value
    }
}

fn resolve_arcdps_subdir(base: PathBuf) -> PathBuf {
    let nested = base.join(ARCDPS_CBTLOGS_DIR);
    if nested.is_dir() { nested } else { base }
}

#[cfg(windows)]
fn default_documents_dir() -> Option<PathBuf> {
    use std::ffi::OsString;
    use std::os::windows::ffi::OsStringExt;
    use std::ptr;

    use windows_sys::Win32::Foundation::S_OK;
    use windows_sys::Win32::System::Com::CoTaskMemFree;
    use windows_sys::Win32::UI::Shell::{FOLDERID_Documents, SHGetKnownFolderPath};

    struct CoTaskMemGuard(*mut u16);

    impl Drop for CoTaskMemGuard {
        fn drop(&mut self) {
            if !self.0.is_null() {
                // SAFETY: `self.0` was allocated by `SHGetKnownFolderPath` via COM task allocator.
                unsafe { CoTaskMemFree(self.0.cast()) };
            }
        }
    }

    let folder_id = FOLDERID_Documents;
    let mut raw_ptr: *mut u16 = ptr::null_mut();
    // SAFETY: `folder_id` is a valid GUID on the stack and `raw_ptr` is a valid out-pointer.
    let hr =
        unsafe { SHGetKnownFolderPath(&raw const folder_id, 0, ptr::null_mut(), &raw mut raw_ptr) };
    let guard = CoTaskMemGuard(raw_ptr);

    if hr != S_OK || guard.0.is_null() {
        return None;
    }

    let mut len = 0usize;
    // SAFETY: `SHGetKnownFolderPath` guarantees a null-terminated UTF-16 string on `S_OK`.
    unsafe {
        while *guard.0.add(len) != 0 {
            len += 1;
        }
        let slice = std::slice::from_raw_parts(guard.0, len);
        Some(PathBuf::from(OsString::from_wide(slice)))
    }
}

#[cfg(not(windows))]
fn default_documents_dir() -> Option<PathBuf> {
    std::env::var_os("HOME").map(|home| PathBuf::from(home).join("Documents"))
}

#[cfg(test)]
mod tests {
    use tempfile::tempdir;

    use super::*;

    #[test]
    fn parses_uncommented_boss_encounter_path_in_main_section() {
        let ini = "\u{feff}; header comment\n[main]\n; boss_encounter_path=C:\\ignored\nboss_encounter_path = \"D:\\GW2\\logs\"\n[other]\nboss_encounter_path=E:\\wrong\n";
        assert_eq!(
            parse_arcdps_ini_boss_path(ini),
            Some(PathBuf::from(r"D:\GW2\logs"))
        );
    }

    #[test]
    fn ignores_commented_or_non_main_boss_encounter_path() {
        let ini = "[session]\nboss_encounter_path=/tmp/wrong\n[main]\n;boss_encounter_path=/tmp/commented\n#boss_encounter_path=/tmp/hash\nboss_encounter_path=   \n";
        assert_eq!(parse_arcdps_ini_boss_path(ini), None);
    }

    #[test]
    fn custom_config_takes_highest_priority() {
        let dir = tempdir().unwrap();
        let custom = dir.path().join("my_logs");
        fs::create_dir_all(&custom).unwrap();

        let cfg = AppConfig {
            custom_logs_dir: Some(custom.clone()),
            ..AppConfig::default()
        };

        let resolved = resolve_logs_dir_with_documents(&cfg, Some(dir.path()), None).unwrap();
        assert_eq!(resolved.source, LogDirSource::CustomConfig);
        assert_eq!(resolved.path, custom);
    }

    #[test]
    fn arcdps_ini_overrides_default_and_resolves_cbtlogs_subdir() {
        let dir = tempdir().unwrap();
        let arcdps_dir = dir.path().join("addons").join("arcdps");
        fs::create_dir_all(&arcdps_dir).unwrap();

        let custom_base = dir.path().join("custom_base");
        let nested_cbtlogs = custom_base.join("arcdps.cbtlogs");
        fs::create_dir_all(&nested_cbtlogs).unwrap();

        let ini = format!("[main]\nboss_encounter_path={}\n", custom_base.display());
        fs::write(arcdps_dir.join("arcdps.ini"), ini).unwrap();

        let resolved = resolve_logs_dir_with_documents(
            &AppConfig::default(),
            Some(dir.path()),
            Some(dir.path().join("Documents")),
        )
        .unwrap();
        assert_eq!(resolved.source, LogDirSource::ArcDpsIni);
        assert_eq!(resolved.path, nested_cbtlogs);
    }

    #[test]
    fn arcdps_ini_uses_direct_path_when_no_cbtlogs_subdir_exists() {
        let dir = tempdir().unwrap();
        let arcdps_dir = dir.path().join("addons").join("arcdps");
        fs::create_dir_all(&arcdps_dir).unwrap();

        let direct_logs = dir.path().join("direct_logs");
        fs::create_dir_all(&direct_logs).unwrap();

        let ini = format!("[main]\nboss_encounter_path={}\n", direct_logs.display());
        fs::write(arcdps_dir.join("arcdps.ini"), ini).unwrap();

        let resolved =
            resolve_logs_dir_with_documents(&AppConfig::default(), Some(dir.path()), None).unwrap();
        assert_eq!(resolved.source, LogDirSource::ArcDpsIni);
        assert_eq!(resolved.path, direct_logs);
    }

    #[test]
    fn falls_back_to_default_documents_path() {
        let dir = tempdir().unwrap();
        let docs = dir.path().join("Documents");

        let resolved = resolve_logs_dir_with_documents(
            &AppConfig::default(),
            Some(dir.path()),
            Some(docs.clone()),
        )
        .unwrap();
        assert_eq!(resolved.source, LogDirSource::DefaultDocuments);
        assert_eq!(
            resolved.path,
            docs.join("Guild Wars 2")
                .join("addons")
                .join("arcdps")
                .join("arcdps.cbtlogs")
        );
    }

    #[test]
    fn errors_when_no_override_and_no_documents_dir() {
        let err = resolve_logs_dir_with_documents(&AppConfig::default(), None, None).unwrap_err();
        assert!(matches!(err, MistLogError::LogsDirNotFound(_)));
    }
}
