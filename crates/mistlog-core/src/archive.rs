use std::fs;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::evtc_header::EncounterCategory;
use crate::key::CacheKey;
use crate::log_index::{LogFormat, LogTimestamp, detect_log_format};
use crate::model::EncounterMode;

const SECONDS_PER_DAY: u64 = 86_400;
const MAX_APPROX_DURATION_SECS: u64 = 14_400;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CachedOutcome {
    pub encounter_name: String,
    pub mode: EncounterMode,
    pub success: bool,
    pub duration_ms: u64,
    pub wipe_hp_percent: Option<f32>,
    pub wipe_phase_name: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ArchiveEntry {
    pub key: CacheKey,
    pub path: PathBuf,
    pub rel_path: String,
    pub boss_folder: Option<String>,
    pub timestamp: Option<LogTimestamp>,
    pub modified_unix_secs: u64,
    pub size_bytes: u64,
    pub format: LogFormat,
    pub evtc_date: Option<String>,
    pub revision: Option<u8>,
    pub species_id: Option<u16>,
    pub boss_name: String,
    pub category: EncounterCategory,
    pub approx_duration_secs: Option<u32>,
    pub pinned: bool,
    pub dps_report_url: Option<String>,
    pub wingman_imported: bool,
    pub wingman_url: Option<String>,
    pub parse_error: Option<String>,
    pub outcome: Option<CachedOutcome>,
}

impl ArchiveEntry {
    /// Returns `(duration_ms, is_exact_parsed)` preferring parsed EI duration and falling back to
    /// approximate EVTC `CBTS_LOGSTART` duration.
    pub fn display_duration_ms(&self) -> Option<(u64, bool)> {
        if let Some(outcome) = &self.outcome {
            return Some((outcome.duration_ms, true));
        }
        self.approx_duration_secs
            .map(|secs| (u64::from(secs).saturating_mul(1000), false))
    }
}

pub(crate) fn compute_approx_duration_secs(
    modified_unix_secs: u64,
    start_unix_secs: Option<u32>,
) -> Option<u32> {
    let start = u64::from(start_unix_secs?);
    let diff = modified_unix_secs.checked_sub(start)?;
    if diff == 0 || diff > MAX_APPROX_DURATION_SECS {
        return None;
    }
    u32::try_from(diff).ok()
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct RescanStats {
    pub total_entries: usize,
    pub indexed_new: usize,
    pub reused_cached: usize,
    pub pruned_missing: usize,
    pub unreadable_headers: usize,
}

#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub enum OutcomeFilter {
    #[default]
    All,
    UnparsedOnly,
    KillsOnly,
    WipesOnly,
    WipeHpAtLeast(f32),
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct ArchiveFilter {
    pub search: Option<String>,
    pub category: Option<EncounterCategory>,
    pub species_id: Option<u16>,
    pub older_than_days: Option<u32>,
    pub smaller_than_kb: Option<u64>,
    pub larger_than_mb: Option<u64>,
    pub outcome: OutcomeFilter,
    pub only_pinned: bool,
}

impl ArchiveFilter {
    pub fn matches(&self, entry: &ArchiveEntry, now_unix_secs: u64) -> bool {
        if self.only_pinned && !entry.pinned {
            return false;
        }

        if let Some(category) = self.category
            && entry.category != category
        {
            return false;
        }

        if let Some(species_id) = self.species_id
            && entry.species_id != Some(species_id)
        {
            return false;
        }

        if let Some(days) = self.older_than_days {
            let max_age_secs = u64::from(days).saturating_mul(SECONDS_PER_DAY);
            let age_secs = now_unix_secs.saturating_sub(entry.modified_unix_secs);
            if age_secs < max_age_secs {
                return false;
            }
        }

        if let Some(max_kb) = self.smaller_than_kb {
            let max_bytes = max_kb.saturating_mul(1024);
            if entry.size_bytes > max_bytes {
                return false;
            }
        }

        if let Some(min_mb) = self.larger_than_mb {
            let min_bytes = min_mb.saturating_mul(1024 * 1024);
            if entry.size_bytes < min_bytes {
                return false;
            }
        }

        if !matches_outcome(self.outcome, entry.outcome.as_ref()) {
            return false;
        }

        if let Some(query) = self
            .search
            .as_deref()
            .map(str::trim)
            .filter(|q| !q.is_empty())
        {
            let in_boss = contains_ascii_case_insensitive(&entry.boss_name, query);
            let in_folder = entry
                .boss_folder
                .as_deref()
                .is_some_and(|f| contains_ascii_case_insensitive(f, query));
            let path_lossy = entry.path.to_string_lossy();
            let in_path = contains_ascii_case_insensitive(&path_lossy, query);
            if !in_boss && !in_folder && !in_path {
                return false;
            }
        }

        true
    }
}

fn contains_ascii_case_insensitive(haystack: &str, needle: &str) -> bool {
    let needle_bytes = needle.as_bytes();
    if needle_bytes.is_empty() {
        return true;
    }
    if needle_bytes.len() > haystack.len() {
        return false;
    }
    haystack
        .as_bytes()
        .windows(needle_bytes.len())
        .any(|window| window.eq_ignore_ascii_case(needle_bytes))
}

fn matches_outcome(filter: OutcomeFilter, outcome: Option<&CachedOutcome>) -> bool {
    match filter {
        OutcomeFilter::All => true,
        OutcomeFilter::UnparsedOnly => outcome.is_none(),
        OutcomeFilter::KillsOnly => outcome.is_some_and(|o| o.success),
        OutcomeFilter::WipesOnly => outcome.is_some_and(|o| !o.success),
        OutcomeFilter::WipeHpAtLeast(min_hp) => {
            outcome.is_some_and(|o| !o.success && o.wipe_hp_percent.is_some_and(|hp| hp >= min_hp))
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CleanupTarget {
    pub key: CacheKey,
    pub path: PathBuf,
    pub size_bytes: u64,
    pub boss_name: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CleanupPlan {
    pub logs_root: PathBuf,
    pub targets: Vec<CleanupTarget>,
    pub total_bytes: u64,
    pub skipped_pinned_count: usize,
    pub skipped_outside_root_count: usize,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CleanupFailure {
    pub path: PathBuf,
    pub reason: String,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct CleanupReport {
    pub deleted_count: usize,
    pub freed_bytes: u64,
    pub cache_entries_removed: usize,
    pub html_entries_removed: usize,
    pub failed: Vec<CleanupFailure>,
}

pub(crate) fn validate_cleanup_target(
    canonical_root: &Path,
    candidate: &Path,
) -> std::result::Result<PathBuf, String> {
    let Some(file_name) = candidate.file_name().and_then(|n| n.to_str()) else {
        return Err("invalid file name".to_owned());
    };
    if detect_log_format(file_name).is_none() {
        return Err("unsupported file extension".to_owned());
    }

    let symlink_meta =
        fs::symlink_metadata(candidate).map_err(|err| format!("metadata failed: {err}"))?;
    if symlink_meta.file_type().is_symlink() {
        return Err("refusing to delete symlink".to_owned());
    }
    if !symlink_meta.file_type().is_file() {
        return Err("target is not a regular file".to_owned());
    }

    let canonical_target =
        fs::canonicalize(candidate).map_err(|err| format!("canonicalize failed: {err}"))?;
    if canonical_target == canonical_root || !canonical_target.starts_with(canonical_root) {
        return Err("target escapes logs directory".to_owned());
    }

    Ok(canonical_target)
}

pub(crate) fn sort_entries_newest_first(entries: &mut [ArchiveEntry]) {
    entries.sort_by(|a, b| {
        b.timestamp
            .cmp(&a.timestamp)
            .then_with(|| b.modified_unix_secs.cmp(&a.modified_unix_secs))
            .then_with(|| a.path.cmp(&b.path))
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn filter_matches_age_size_search_and_pin_predicates() {
        let now = 20 * SECONDS_PER_DAY;
        let entry = ArchiveEntry {
            key: CacheKey::from_parts("filter", 2048, now - 10 * SECONDS_PER_DAY),
            path: PathBuf::from("cbtlogs/Cerus_Folder/20261201-200000.zevtc"),
            rel_path: "Cerus_Folder/20261201-200000.zevtc".to_owned(),
            boss_folder: Some("TempleOfFebe".to_owned()),
            timestamp: None,
            modified_unix_secs: now - 10 * SECONDS_PER_DAY,
            size_bytes: 2 * 1024 * 1024,
            format: LogFormat::Zevtc,
            evtc_date: Some("20261201".to_owned()),
            revision: Some(1),
            species_id: Some(25989),
            boss_name: "Temple of Febe".to_owned(),
            category: EncounterCategory::Strike,
            approx_duration_secs: None,
            pinned: true,
            dps_report_url: None,
            wingman_imported: false,
            wingman_url: None,
            parse_error: None,
            outcome: None,
        };

        let age_match = ArchiveFilter {
            older_than_days: Some(10),
            ..ArchiveFilter::default()
        };
        assert!(age_match.matches(&entry, now));
        let age_miss = ArchiveFilter {
            older_than_days: Some(11),
            ..ArchiveFilter::default()
        };
        assert!(!age_miss.matches(&entry, now));

        let size_match = ArchiveFilter {
            larger_than_mb: Some(2),
            smaller_than_kb: Some(2048),
            ..ArchiveFilter::default()
        };
        assert!(size_match.matches(&entry, now));
        let size_too_small = ArchiveFilter {
            smaller_than_kb: Some(2047),
            ..ArchiveFilter::default()
        };
        assert!(!size_too_small.matches(&entry, now));
        let size_too_large = ArchiveFilter {
            larger_than_mb: Some(3),
            ..ArchiveFilter::default()
        };
        assert!(!size_too_large.matches(&entry, now));

        for needle in ["TEMPLE", "offebe", "cerus_folder"] {
            let f = ArchiveFilter {
                search: Some(format!("  {needle}  ")),
                ..ArchiveFilter::default()
            };
            assert!(f.matches(&entry, now), "expected match for '{needle}'");
        }
        let search_miss = ArchiveFilter {
            search: Some("dhuum".to_owned()),
            ..ArchiveFilter::default()
        };
        assert!(!search_miss.matches(&entry, now));

        let pin_filter = ArchiveFilter {
            only_pinned: true,
            ..ArchiveFilter::default()
        };
        assert!(pin_filter.matches(&entry, now));
        let mut unpinned = entry;
        unpinned.pinned = false;
        assert!(!pin_filter.matches(&unpinned, now));
    }

    #[test]
    fn approx_duration_respects_bounds_and_parsed_outcome_wins() {
        assert_eq!(compute_approx_duration_secs(1_179, Some(1_000)), Some(179));
        assert_eq!(compute_approx_duration_secs(1_000, Some(1_000)), None);
        assert_eq!(compute_approx_duration_secs(999, Some(1_000)), None);
        assert_eq!(
            compute_approx_duration_secs(1_000 + MAX_APPROX_DURATION_SECS, Some(1_000)),
            Some(14_400)
        );
        assert_eq!(
            compute_approx_duration_secs(1_000 + MAX_APPROX_DURATION_SECS + 1, Some(1_000)),
            None
        );

        let mut entry = ArchiveEntry {
            key: CacheKey::from_parts("dur", 128, 1_179),
            path: PathBuf::from("cbtlogs/HT/20261202-230138.zevtc"),
            rel_path: "HT/20261202-230138.zevtc".to_owned(),
            boss_folder: None,
            timestamp: None,
            modified_unix_secs: 1_179,
            size_bytes: 128,
            format: LogFormat::Zevtc,
            evtc_date: None,
            revision: None,
            species_id: Some(43488),
            boss_name: "Harvest Temple".to_owned(),
            category: EncounterCategory::Strike,
            approx_duration_secs: Some(179),
            pinned: false,
            dps_report_url: None,
            wingman_imported: false,
            wingman_url: None,
            parse_error: None,
            outcome: None,
        };
        assert_eq!(entry.display_duration_ms(), Some((179_000, false)));

        entry.outcome = Some(CachedOutcome {
            encounter_name: "Harvest Temple".to_owned(),
            mode: EncounterMode::Challenge,
            success: false,
            duration_ms: 179_234,
            wipe_hp_percent: Some(44.2),
            wipe_phase_name: None,
        });
        assert_eq!(entry.display_duration_ms(), Some((179_234, true)));
    }
}
