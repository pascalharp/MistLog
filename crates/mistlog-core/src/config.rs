use std::fmt;
use std::fs;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::constants::DEFAULT_EI_MEMORY_LIMIT_MB;
use crate::error::{MistLogError, Result};

/// User configuration persisted as JSON.
///
/// ```
/// use mistlog_core::AppConfig;
///
/// let cfg = AppConfig::default();
/// assert_eq!(cfg.max_auto_parse_mb, 25);
/// assert_eq!(cfg.ei_memory_limit_mb, 2048);
/// ```
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
#[allow(clippy::struct_excessive_bools)]
pub struct AppConfig {
    pub custom_logs_dir: Option<PathBuf>,
    pub custom_ei_path: Option<PathBuf>,
    pub max_auto_parse_mb: u64,
    pub ei_memory_limit_mb: u64,
    pub cache_max_entries: usize,
    pub cache_max_mb: u64,
    pub parse_combat_replay_html: bool,
    pub html_cache_max_mb: u64,
    pub html_external_scripts: bool,
    pub dps_report_user_token: Option<String>,
    pub show_account_names: bool,
    pub show_extended_boons: bool,
}

impl fmt::Debug for AppConfig {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let token = self.dps_report_user_token.as_ref().map(|_| "<redacted>");
        f.debug_struct("AppConfig")
            .field("custom_logs_dir", &self.custom_logs_dir)
            .field("custom_ei_path", &self.custom_ei_path)
            .field("max_auto_parse_mb", &self.max_auto_parse_mb)
            .field("ei_memory_limit_mb", &self.ei_memory_limit_mb)
            .field("cache_max_entries", &self.cache_max_entries)
            .field("cache_max_mb", &self.cache_max_mb)
            .field("parse_combat_replay_html", &self.parse_combat_replay_html)
            .field("html_cache_max_mb", &self.html_cache_max_mb)
            .field("html_external_scripts", &self.html_external_scripts)
            .field("dps_report_user_token", &token)
            .field("show_account_names", &self.show_account_names)
            .field("show_extended_boons", &self.show_extended_boons)
            .finish()
    }
}

impl Default for AppConfig {
    fn default() -> Self {
        Self {
            custom_logs_dir: None,
            custom_ei_path: None,
            max_auto_parse_mb: 25,
            ei_memory_limit_mb: DEFAULT_EI_MEMORY_LIMIT_MB,
            cache_max_entries: 200,
            cache_max_mb: 100,
            parse_combat_replay_html: true,
            html_cache_max_mb: 500,
            html_external_scripts: true,
            dps_report_user_token: None,
            show_account_names: false,
            show_extended_boons: false,
        }
    }
}

impl AppConfig {
    /// Loads configuration from `path`, returning [`Self::default()`] if the file does not exist.
    ///
    /// # Errors
    ///
    /// Returns [`MistLogError::IoPath`] if the file exists but cannot be read, or
    /// [`MistLogError::Json`] if its contents are not valid JSON.
    pub fn load_from_path(path: &Path) -> Result<Self> {
        let content = match fs::read_to_string(path) {
            Ok(content) => content,
            Err(err) if err.kind() == ErrorKind::NotFound => {
                tracing::debug!(path = %path.display(), "config file not found, using defaults");
                return Ok(Self::default());
            }
            Err(err) => return Err(MistLogError::io_path(path, err)),
        };

        let config = serde_json::from_str(&content)?;
        Ok(config)
    }

    /// Saves configuration as pretty-printed JSON to `path`, creating parent directories as needed.
    ///
    /// # Errors
    ///
    /// Returns [`MistLogError::IoPath`] if creating parent directories or writing the file fails,
    /// or [`MistLogError::Json`] if serialization fails.
    pub fn save_to_path(&self, path: &Path) -> Result<()> {
        if let Some(parent) = path.parent()
            && !parent.as_os_str().is_empty()
        {
            fs::create_dir_all(parent).map_err(|err| MistLogError::io_path(parent, err))?;
        }

        let json = serde_json::to_string_pretty(self)?;
        fs::write(path, json).map_err(|err| MistLogError::io_path(path, err))?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use tempfile::tempdir;

    use super::*;

    #[test]
    fn defaults_match_expected_values() {
        let cfg = AppConfig::default();
        assert_eq!(cfg.custom_logs_dir, None);
        assert_eq!(cfg.custom_ei_path, None);
        assert_eq!(cfg.max_auto_parse_mb, 25);
        assert_eq!(cfg.ei_memory_limit_mb, DEFAULT_EI_MEMORY_LIMIT_MB);
        assert_eq!(cfg.cache_max_entries, 200);
        assert_eq!(cfg.cache_max_mb, 100);
        assert!(cfg.parse_combat_replay_html);
        assert_eq!(cfg.html_cache_max_mb, 500);
        assert!(cfg.html_external_scripts);
        assert_eq!(cfg.dps_report_user_token, None);
        assert!(!cfg.show_account_names);
        assert!(!cfg.show_extended_boons);
    }

    #[test]
    fn partial_and_unknown_fields_are_forward_compatible() {
        let raw = r#"{ "max_auto_parse_mb": 40, "future_setting": true }"#;
        let cfg: AppConfig = serde_json::from_str(raw).unwrap();
        assert_eq!(cfg.max_auto_parse_mb, 40);
        assert_eq!(cfg.cache_max_entries, 200);
        assert!(cfg.parse_combat_replay_html);
    }

    #[test]
    fn missing_file_returns_default_config() {
        let dir = tempdir().unwrap();
        let path = dir.path().join("missing.json");
        let cfg = AppConfig::load_from_path(&path).unwrap();
        assert_eq!(cfg, AppConfig::default());
    }

    #[test]
    fn round_trip_save_and_load_creates_parent_dirs() {
        let dir = tempdir().unwrap();
        let path = dir.path().join("nested/dir/config.json");
        let expected = AppConfig {
            custom_logs_dir: Some(PathBuf::from("/tmp/cbtlogs")),
            max_auto_parse_mb: 50,
            show_account_names: true,
            ..AppConfig::default()
        };

        expected.save_to_path(&path).unwrap();
        let loaded = AppConfig::load_from_path(&path).unwrap();
        assert_eq!(loaded, expected);
    }

    #[test]
    fn debug_output_redacts_dps_report_user_token() {
        let cfg = AppConfig {
            dps_report_user_token: Some("super-secret-token-123".to_owned()),
            ..AppConfig::default()
        };
        let rendered = format!("{cfg:?}");
        assert!(!rendered.contains("super-secret-token-123"));
        assert!(rendered.contains("<redacted>"));
    }
}
