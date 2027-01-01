use std::fmt;
use std::fs;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::constants::DEFAULT_EI_MEMORY_LIMIT_MB;
use crate::error::{MistLogError, Result};
use crate::evtc_header::EncounterCategory;

/// Per-category toggles controlling which newly arrived logs are auto-parsed by `GW2EICLI`.
/// All categories remain indexed in `ArchiveIndex` regardless of these flags.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
#[allow(clippy::struct_excessive_bools)]
pub struct AutoParseCategories {
    pub raids: bool,
    pub strikes: bool,
    pub fractals: bool,
    pub convergences: bool,
    pub golems: bool,
    pub wvw: bool,
    pub other: bool,
}

impl Default for AutoParseCategories {
    fn default() -> Self {
        Self {
            raids: true,
            strikes: true,
            fractals: true,
            convergences: true,
            golems: true,
            wvw: false,
            other: true,
        }
    }
}

impl AutoParseCategories {
    pub fn includes(&self, category: EncounterCategory) -> bool {
        match category {
            EncounterCategory::Raid => self.raids,
            EncounterCategory::Strike => self.strikes,
            EncounterCategory::Fractal => self.fractals,
            EncounterCategory::Convergence => self.convergences,
            EncounterCategory::Golem => self.golems,
            EncounterCategory::WvW => self.wvw,
            EncounterCategory::Other => self.other,
        }
    }
}

/// Controls whether `MistLog` uses a managed addon-scoped `.NET 10` runtime or a manual
/// system / custom `DOTNET_ROOT` installation.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DotNetInstallMode {
    Managed,
    #[default]
    Manual,
}

/// Controls whether `MistLog` uses its managed `GW2EICLI` download or a user-supplied executable.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EiInstallMode {
    #[default]
    Managed,
    Manual,
}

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
    pub dotnet_mode: DotNetInstallMode,
    pub custom_dotnet_root: Option<PathBuf>,
    pub ei_mode: EiInstallMode,
    pub custom_ei_path: Option<PathBuf>,
    pub max_auto_parse_mb: u64,
    pub auto_parse_new_logs: bool,
    pub auto_generate_html: bool,
    pub open_after_generate: bool,
    pub parse_on_select: bool,
    pub auto_parse_backlog: bool,
    pub max_backlog_parse_count: usize,
    pub auto_parse_categories: AutoParseCategories,
    pub ei_memory_limit_mb: u64,
    pub cache_max_entries: usize,
    pub cache_max_mb: u64,
    pub parse_combat_replay_html: bool,
    pub html_cache_max_mb: u64,
    pub html_external_scripts: bool,
    pub dps_report_user_token: Option<String>,
    pub auto_upload_dps_report: bool,
    pub auto_upload_wingman: bool,
    pub dps_report_anonymous: bool,
    pub dps_report_detailed_wvw: bool,
    pub show_account_names: bool,
    pub show_dps_bars: bool,
}

impl fmt::Debug for AppConfig {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let token = self.dps_report_user_token.as_ref().map(|_| "<redacted>");
        f.debug_struct("AppConfig")
            .field("custom_logs_dir", &self.custom_logs_dir)
            .field("dotnet_mode", &self.dotnet_mode)
            .field("custom_dotnet_root", &self.custom_dotnet_root)
            .field("ei_mode", &self.ei_mode)
            .field("custom_ei_path", &self.custom_ei_path)
            .field("max_auto_parse_mb", &self.max_auto_parse_mb)
            .field("auto_parse_new_logs", &self.auto_parse_new_logs)
            .field("auto_generate_html", &self.auto_generate_html)
            .field("open_after_generate", &self.open_after_generate)
            .field("parse_on_select", &self.parse_on_select)
            .field("auto_parse_backlog", &self.auto_parse_backlog)
            .field("max_backlog_parse_count", &self.max_backlog_parse_count)
            .field("auto_parse_categories", &self.auto_parse_categories)
            .field("ei_memory_limit_mb", &self.ei_memory_limit_mb)
            .field("cache_max_entries", &self.cache_max_entries)
            .field("cache_max_mb", &self.cache_max_mb)
            .field("parse_combat_replay_html", &self.parse_combat_replay_html)
            .field("html_cache_max_mb", &self.html_cache_max_mb)
            .field("html_external_scripts", &self.html_external_scripts)
            .field("dps_report_user_token", &token)
            .field("auto_upload_dps_report", &self.auto_upload_dps_report)
            .field("auto_upload_wingman", &self.auto_upload_wingman)
            .field("dps_report_anonymous", &self.dps_report_anonymous)
            .field("dps_report_detailed_wvw", &self.dps_report_detailed_wvw)
            .field("show_account_names", &self.show_account_names)
            .field("show_dps_bars", &self.show_dps_bars)
            .finish()
    }
}

impl Default for AppConfig {
    fn default() -> Self {
        Self {
            custom_logs_dir: None,
            dotnet_mode: DotNetInstallMode::default(),
            custom_dotnet_root: None,
            ei_mode: EiInstallMode::default(),
            custom_ei_path: None,
            max_auto_parse_mb: 25,
            auto_parse_new_logs: true,
            auto_generate_html: false,
            open_after_generate: true,
            parse_on_select: true,
            auto_parse_backlog: true,
            max_backlog_parse_count: 50,
            auto_parse_categories: AutoParseCategories::default(),
            ei_memory_limit_mb: DEFAULT_EI_MEMORY_LIMIT_MB,
            cache_max_entries: 200,
            cache_max_mb: 100,
            parse_combat_replay_html: true,
            html_cache_max_mb: 500,
            html_external_scripts: true,
            dps_report_user_token: None,
            auto_upload_dps_report: false,
            auto_upload_wingman: false,
            dps_report_anonymous: false,
            dps_report_detailed_wvw: false,
            show_account_names: false,
            show_dps_bars: false,
        }
    }
}

impl AppConfig {
    /// Returns `true` if a newly discovered log of `category` and `size_bytes` should be
    /// automatically parsed by `GW2EICLI` under the current settings.
    ///
    /// ```
    /// use mistlog_core::{AppConfig, EncounterCategory};
    ///
    /// let cfg = AppConfig::default();
    /// assert!(cfg.should_auto_parse(EncounterCategory::Raid, 2 * 1024 * 1024));
    /// assert!(!cfg.should_auto_parse(EncounterCategory::WvW, 2 * 1024 * 1024));
    /// ```
    pub fn should_auto_parse(&self, category: EncounterCategory, size_bytes: u64) -> bool {
        if !self.auto_parse_new_logs || !self.auto_parse_categories.includes(category) {
            return false;
        }
        if self.max_auto_parse_mb == 0 {
            return true;
        }
        size_bytes <= self.max_auto_parse_mb.saturating_mul(1024 * 1024)
    }

    /// Returns `true` if an existing unparsed log of `category` and `size_bytes` is eligible for
    /// idle background backfilling under the current settings.
    pub fn eligible_for_backlog_parse(&self, category: EncounterCategory, size_bytes: u64) -> bool {
        if !self.auto_parse_backlog || !self.auto_parse_categories.includes(category) {
            return false;
        }
        if self.max_auto_parse_mb == 0 {
            return true;
        }
        size_bytes <= self.max_auto_parse_mb.saturating_mul(1024 * 1024)
    }

    /// Returns `true` if a newly arrived live log of `category` and `size_bytes` should be
    /// automatically uploaded to `dps.report` under the current settings.
    ///
    /// This check is independent of `auto_parse_new_logs` so users without local Elite Insights
    /// can still auto-upload live pulls.
    pub fn should_auto_upload(&self, category: EncounterCategory, size_bytes: u64) -> bool {
        if !self.auto_upload_dps_report
            || !self.auto_parse_categories.includes(category)
            || size_bytes == 0
            || size_bytes > crate::constants::DPS_REPORT_MAX_FILE_BYTES
        {
            return false;
        }
        if self.max_auto_parse_mb == 0 {
            return true;
        }
        size_bytes <= self.max_auto_parse_mb.saturating_mul(1024 * 1024)
    }

    /// Returns `true` if a newly arrived live log of `category` and `size_bytes` should be
    /// automatically uploaded directly to GW2 Wingman under the current settings.
    ///
    /// Restricted to Raids, Strikes, and Fractals, and independent of `auto_parse_new_logs`.
    pub fn should_auto_upload_wingman(&self, category: EncounterCategory, size_bytes: u64) -> bool {
        if !self.auto_upload_wingman
            || !matches!(
                category,
                EncounterCategory::Raid | EncounterCategory::Strike | EncounterCategory::Fractal
            )
            || !self.auto_parse_categories.includes(category)
            || size_bytes == 0
        {
            return false;
        }
        if self.max_auto_parse_mb == 0 {
            return true;
        }
        size_bytes <= self.max_auto_parse_mb.saturating_mul(1024 * 1024)
    }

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

        let raw: serde_json::Value = serde_json::from_str(&content)?;
        let has_ei_mode = raw
            .as_object()
            .is_some_and(|obj| obj.contains_key("ei_mode"));
        let mut config: Self = serde_json::from_value(raw)?;
        if !has_ei_mode && config.custom_ei_path.is_some() {
            config.ei_mode = EiInstallMode::Manual;
        }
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
        let tmp_path = path.with_extension("json.tmp");
        if let Err(err) = (|| -> std::io::Result<()> {
            let mut file = fs::File::create(&tmp_path)?;
            std::io::Write::write_all(&mut file, json.as_bytes())?;
            file.sync_all()?;
            drop(file);
            fs::rename(&tmp_path, path)
        })() {
            let _ = fs::remove_file(&tmp_path);
            return Err(MistLogError::io_path(path, err));
        }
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
        assert_eq!(cfg.dotnet_mode, DotNetInstallMode::Manual);
        assert_eq!(cfg.custom_dotnet_root, None);
        assert_eq!(cfg.ei_mode, EiInstallMode::Managed);
        assert_eq!(cfg.custom_ei_path, None);
        assert_eq!(cfg.max_auto_parse_mb, 25);
        assert!(cfg.auto_parse_new_logs);
        assert!(!cfg.auto_generate_html);
        assert!(cfg.open_after_generate);
        assert!(cfg.parse_on_select);
        assert!(cfg.auto_parse_backlog);
        assert_eq!(cfg.max_backlog_parse_count, 50);
        assert!(cfg.auto_parse_categories.raids);
        assert!(cfg.auto_parse_categories.strikes);
        assert!(cfg.auto_parse_categories.fractals);
        assert!(cfg.auto_parse_categories.convergences);
        assert!(cfg.auto_parse_categories.golems);
        assert!(!cfg.auto_parse_categories.wvw);
        assert!(cfg.auto_parse_categories.other);
        assert_eq!(cfg.ei_memory_limit_mb, DEFAULT_EI_MEMORY_LIMIT_MB);
        assert_eq!(cfg.cache_max_entries, 200);
        assert_eq!(cfg.cache_max_mb, 100);
        assert!(cfg.parse_combat_replay_html);
        assert_eq!(cfg.html_cache_max_mb, 500);
        assert!(cfg.html_external_scripts);
        assert_eq!(cfg.dps_report_user_token, None);
        assert!(!cfg.auto_upload_dps_report);
        assert!(!cfg.auto_upload_wingman);
        assert!(!cfg.dps_report_anonymous);
        assert!(!cfg.dps_report_detailed_wvw);
        assert!(!cfg.show_account_names);
        assert!(!cfg.show_dps_bars);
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

    #[test]
    fn should_auto_parse_respects_toggles_categories_and_size_limit() {
        let mut cfg = AppConfig::default();
        let one_mb = 1024 * 1024;
        assert!(cfg.should_auto_parse(EncounterCategory::Strike, 25 * one_mb));
        assert!(!cfg.should_auto_parse(EncounterCategory::Strike, 25 * one_mb + 1));
        assert!(!cfg.should_auto_parse(EncounterCategory::WvW, one_mb));

        cfg.auto_parse_categories.wvw = true;
        assert!(cfg.should_auto_parse(EncounterCategory::WvW, one_mb));

        cfg.max_auto_parse_mb = 0;
        assert!(cfg.should_auto_parse(EncounterCategory::Raid, 500 * one_mb));

        cfg.auto_parse_new_logs = false;
        assert!(!cfg.should_auto_parse(EncounterCategory::Raid, one_mb));
    }

    #[test]
    fn legacy_json_without_auto_parse_fields_defaults_safely() {
        let legacy = r#"{ "cache_max_mb": 200 }"#;
        let cfg: AppConfig = serde_json::from_str(legacy).unwrap();
        assert_eq!(cfg.cache_max_mb, 200);
        assert!(cfg.auto_parse_new_logs);
        assert!(!cfg.auto_generate_html);
        assert!(cfg.open_after_generate);
        assert!(cfg.parse_on_select);
        assert!(cfg.auto_parse_backlog);
        assert_eq!(cfg.max_backlog_parse_count, 50);
        assert!(!cfg.auto_parse_categories.wvw);
        assert!(cfg.auto_parse_categories.raids);
        assert!(!cfg.auto_upload_dps_report);
        assert!(!cfg.auto_upload_wingman);
        assert!(!cfg.dps_report_anonymous);
        assert!(!cfg.dps_report_detailed_wvw);
        assert!(!cfg.show_dps_bars);
    }

    #[test]
    fn should_auto_upload_respects_toggle_categories_limits_and_independence() {
        let one_mb = 1024 * 1024;
        let mut cfg = AppConfig {
            auto_parse_new_logs: false,
            ..AppConfig::default()
        };
        assert!(!cfg.should_auto_upload(EncounterCategory::Raid, one_mb));

        cfg.auto_upload_dps_report = true;
        assert!(cfg.should_auto_upload(EncounterCategory::Raid, 25 * one_mb));
        assert!(!cfg.should_auto_upload(EncounterCategory::Raid, 25 * one_mb + 1));
        assert!(!cfg.should_auto_upload(EncounterCategory::Raid, 0));
        assert!(!cfg.should_auto_upload(EncounterCategory::WvW, one_mb));

        cfg.auto_parse_categories.wvw = true;
        assert!(cfg.should_auto_upload(EncounterCategory::WvW, one_mb));

        cfg.max_auto_parse_mb = 0;
        assert!(cfg.should_auto_upload(EncounterCategory::Raid, 100 * one_mb));
        assert!(!cfg.should_auto_upload(EncounterCategory::Raid, 100 * one_mb + 1));
    }

    #[test]
    fn should_auto_upload_wingman_restricts_categories_and_size() {
        let one_mb = 1024 * 1024;
        let mut cfg = AppConfig {
            auto_parse_new_logs: false,
            ..AppConfig::default()
        };
        assert!(!cfg.should_auto_upload_wingman(EncounterCategory::Raid, one_mb));

        cfg.auto_upload_wingman = true;
        assert!(cfg.should_auto_upload_wingman(EncounterCategory::Raid, 25 * one_mb));
        assert!(cfg.should_auto_upload_wingman(EncounterCategory::Strike, one_mb));
        assert!(cfg.should_auto_upload_wingman(EncounterCategory::Fractal, one_mb));
        assert!(!cfg.should_auto_upload_wingman(EncounterCategory::Raid, 25 * one_mb + 1));
        assert!(!cfg.should_auto_upload_wingman(EncounterCategory::Raid, 0));
        assert!(!cfg.should_auto_upload_wingman(EncounterCategory::WvW, one_mb));
        assert!(!cfg.should_auto_upload_wingman(EncounterCategory::Golem, one_mb));
        assert!(!cfg.should_auto_upload_wingman(EncounterCategory::Convergence, one_mb));
        assert!(!cfg.should_auto_upload_wingman(EncounterCategory::Other, one_mb));

        cfg.auto_parse_categories.fractals = false;
        assert!(!cfg.should_auto_upload_wingman(EncounterCategory::Fractal, one_mb));

        cfg.max_auto_parse_mb = 0;
        assert!(cfg.should_auto_upload_wingman(EncounterCategory::Raid, 120 * one_mb));
    }

    #[test]
    fn eligible_for_backlog_parse_respects_toggle_categories_and_size_cap() {
        let mut cfg = AppConfig {
            auto_parse_new_logs: false,
            ..AppConfig::default()
        };
        let one_mb = 1024 * 1024;
        assert!(cfg.eligible_for_backlog_parse(EncounterCategory::Strike, 10 * one_mb));
        assert!(!cfg.eligible_for_backlog_parse(EncounterCategory::Strike, 26 * one_mb));
        assert!(!cfg.eligible_for_backlog_parse(EncounterCategory::WvW, one_mb));

        cfg.auto_parse_backlog = false;
        assert!(!cfg.eligible_for_backlog_parse(EncounterCategory::Strike, one_mb));

        cfg.auto_parse_backlog = true;
        cfg.max_auto_parse_mb = 0;
        assert!(cfg.eligible_for_backlog_parse(EncounterCategory::Raid, 200 * one_mb));
    }

    #[test]
    fn save_to_path_overwrites_existing_config_without_leaving_temp_files() {
        let dir = tempdir().unwrap();
        let path = dir.path().join("config.json");

        let first = AppConfig {
            max_auto_parse_mb: 15,
            ..AppConfig::default()
        };
        first.save_to_path(&path).unwrap();

        let second = AppConfig {
            max_auto_parse_mb: 75,
            show_dps_bars: true,
            ..AppConfig::default()
        };
        second.save_to_path(&path).unwrap();

        assert_eq!(AppConfig::load_from_path(&path).unwrap(), second);
        let entries: Vec<_> = fs::read_dir(dir.path())
            .unwrap()
            .map(|e| e.unwrap().file_name())
            .collect();
        assert_eq!(entries, vec![std::ffi::OsString::from("config.json")]);
    }

    #[test]
    fn legacy_custom_ei_path_without_ei_mode_migrates_to_manual() {
        let dir = tempdir().unwrap();
        let path = dir.path().join("config.json");
        fs::write(
            &path,
            r#"{"custom_ei_path": "C:\\Tools\\GuildWars2EliteInsights-CLI.exe"}"#,
        )
        .unwrap();

        let cfg = AppConfig::load_from_path(&path).unwrap();
        assert_eq!(cfg.ei_mode, EiInstallMode::Manual);
        assert_eq!(cfg.dotnet_mode, DotNetInstallMode::Manual);
        assert_eq!(
            cfg.custom_ei_path,
            Some(PathBuf::from(r"C:\Tools\GuildWars2EliteInsights-CLI.exe"))
        );

        fs::write(
            &path,
            r#"{"ei_mode": "managed", "custom_ei_path": "C:\\Tools\\GuildWars2EliteInsights-CLI.exe"}"#,
        )
        .unwrap();
        let explicit = AppConfig::load_from_path(&path).unwrap();
        assert_eq!(explicit.ei_mode, EiInstallMode::Managed);
    }
}
