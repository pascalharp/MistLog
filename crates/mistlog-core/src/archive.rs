use std::collections::{HashMap, HashSet};
use std::fs;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::cache::{CacheKey, ReportCache};
use crate::error::{MistLogError, Result};
use crate::evtc_header::{EncounterCategory, read_evtc_header, resolve_encounter_display};
use crate::html_cache::HtmlCache;
use crate::log_index::{
    LogFormat, LogTimestamp, build_log_entry, detect_log_format, scan_logs_dir,
};
use crate::model::{CompactReport, EncounterMode};

pub const ARCHIVE_SCHEMA_VERSION: u32 = 3;

const SECONDS_PER_DAY: u64 = 86_400;
const MAX_APPROX_DURATION_SECS: u64 = 14_400;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CachedOutcome {
    pub encounter_name: String,
    pub mode: EncounterMode,
    pub success: bool,
    pub duration_ms: u64,
    pub wipe_hp_percent: Option<f32>,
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

#[derive(Debug, Serialize, Deserialize)]
struct ArchiveStore {
    schema_version: u32,
    entries: Vec<ArchiveEntry>,
}

#[derive(Serialize)]
struct ArchiveStoreRef<'a> {
    schema_version: u32,
    entries: &'a [ArchiveEntry],
}

impl Default for ArchiveStore {
    fn default() -> Self {
        Self {
            schema_version: ARCHIVE_SCHEMA_VERSION,
            entries: Vec::new(),
        }
    }
}

/// Persistent pure-Rust `postcard` index of discovered `ArcDPS` combat logs.
///
/// # Examples
///
/// ```
/// use mistlog_core::{ArchiveFilter, ArchiveIndex};
///
/// let dir = tempfile::tempdir()?;
/// let index = ArchiveIndex::open(dir.path().join("archive_index.bin"))?;
/// let matches: Vec<_> = index
///     .entries()
///     .iter()
///     .filter(|e| ArchiveFilter::default().matches(e, 0))
///     .collect();
/// assert!(matches.is_empty());
/// # Ok::<(), Box<dyn std::error::Error>>(())
/// ```
pub struct ArchiveIndex {
    index_path: PathBuf,
    entries: Vec<ArchiveEntry>,
}

impl ArchiveIndex {
    /// Opens or initializes a persistent pure-Rust `postcard` archive index at `index_path`.
    /// Resets cleanly if the file has a mismatched schema version or cannot be decoded.
    ///
    /// # Errors
    ///
    /// Returns [`MistLogError::IoPath`] if reading an existing index file fails with an error
    /// other than `NotFound`.
    pub fn open(index_path: PathBuf) -> Result<Self> {
        let bytes = match fs::read(&index_path) {
            Ok(bytes) => bytes,
            Err(err) if err.kind() == ErrorKind::NotFound => {
                return Ok(Self {
                    index_path,
                    entries: Vec::new(),
                });
            }
            Err(err) => return Err(MistLogError::io_path(&index_path, err)),
        };

        let entries = match postcard::from_bytes::<ArchiveStore>(&bytes) {
            Ok(store) if store.schema_version == ARCHIVE_SCHEMA_VERSION => store.entries,
            Ok(stale) => {
                tracing::info!(
                    found = stale.schema_version,
                    expected = ARCHIVE_SCHEMA_VERSION,
                    "archive index schema version changed, starting fresh"
                );
                Vec::new()
            }
            Err(err) => {
                tracing::warn!(
                    path = %index_path.display(),
                    error = %err,
                    "archive index corrupted, starting fresh"
                );
                Vec::new()
            }
        };

        Ok(Self {
            index_path,
            entries,
        })
    }

    /// Creates an empty in-memory index associated with `index_path`.
    pub fn empty(index_path: PathBuf) -> Self {
        Self {
            index_path,
            entries: Vec::new(),
        }
    }

    pub fn index_path(&self) -> &Path {
        &self.index_path
    }

    pub fn entries(&self) -> &[ArchiveEntry] {
        &self.entries
    }

    pub fn get(&self, key: &CacheKey) -> Option<&ArchiveEntry> {
        self.entries.iter().find(|entry| &entry.key == key)
    }

    pub fn total_bytes(&self) -> u64 {
        self.entries.iter().map(|entry| entry.size_bytes).sum()
    }

    /// Atomically persists the archive index to disk using a sibling `.tmp` file and rename.
    ///
    /// # Errors
    ///
    /// Returns [`MistLogError::CacheCodec`] if `postcard` encoding fails, or
    /// [`MistLogError::IoPath`] if creating directories, writing the temp file, or renaming fails.
    pub fn save(&self) -> Result<()> {
        if let Some(parent) = self.index_path.parent()
            && !parent.as_os_str().is_empty()
        {
            fs::create_dir_all(parent).map_err(|err| MistLogError::io_path(parent, err))?;
        }

        let encoded = postcard::to_stdvec(&ArchiveStoreRef {
            schema_version: ARCHIVE_SCHEMA_VERSION,
            entries: &self.entries,
        })
        .map_err(|err| MistLogError::CacheCodec(format!("archive encode failed: {err}")))?;

        let tmp_path = temp_index_path(&self.index_path);
        fs::write(&tmp_path, encoded).map_err(|err| MistLogError::io_path(&tmp_path, err))?;
        if let Err(err) = replace_file(&tmp_path, &self.index_path) {
            let _ = fs::remove_file(&tmp_path);
            return Err(MistLogError::io_path(&self.index_path, err));
        }

        Ok(())
    }

    /// Incrementally scans `logs_dir`, reusing unchanged entries (preserving `pinned` and
    /// `outcome`) and reading only the 16-byte EVTC header for new or modified logs.
    ///
    /// # Errors
    ///
    /// Returns [`MistLogError::LogsDirNotFound`] if `logs_dir` does not exist without modifying
    /// the current index entries.
    pub fn rescan(&mut self, logs_dir: &Path) -> Result<RescanStats> {
        let scanned = scan_logs_dir(logs_dir)?;

        let mut existing: HashMap<CacheKey, ArchiveEntry> = self
            .entries
            .drain(..)
            .map(|entry| (entry.key.clone(), entry))
            .collect();

        let mut next_entries = Vec::with_capacity(scanned.len());
        let mut stats = RescanStats::default();

        for log in scanned {
            let key = CacheKey::from_log_entry(&log);
            if let Some(mut prev) = existing.remove(&key) {
                prev.path = log.path;
                prev.rel_path = log.rel_path;
                prev.boss_folder = log.boss_folder;
                prev.timestamp = log.timestamp;
                prev.modified_unix_secs = log.modified_unix_secs;
                prev.size_bytes = log.size_bytes;
                prev.format = log.format;
                next_entries.push(prev);
                stats.reused_cached = stats.reused_cached.saturating_add(1);
                continue;
            }

            let header = match read_evtc_header(&log.path, log.format) {
                Ok(Some(hdr)) => Some(hdr),
                Ok(None) => {
                    stats.unreadable_headers = stats.unreadable_headers.saturating_add(1);
                    None
                }
                Err(err) => {
                    tracing::warn!(
                        path = %log.path.display(),
                        error = %err,
                        "failed to read EVTC header during archive scan"
                    );
                    stats.unreadable_headers = stats.unreadable_headers.saturating_add(1);
                    None
                }
            };

            let species_id = header.as_ref().map(|h| h.species_id);
            let approx_duration_secs = compute_approx_duration_secs(
                log.modified_unix_secs,
                header.as_ref().and_then(|h| h.start_unix_secs),
            );
            let (boss_name, category) =
                resolve_encounter_display(None, species_id, log.boss_folder.as_deref());

            next_entries.push(ArchiveEntry {
                key,
                path: log.path,
                rel_path: log.rel_path,
                boss_folder: log.boss_folder,
                timestamp: log.timestamp,
                modified_unix_secs: log.modified_unix_secs,
                size_bytes: log.size_bytes,
                format: log.format,
                evtc_date: header.as_ref().map(|h| h.evtc_date.clone()),
                revision: header.as_ref().map(|h| h.revision),
                species_id,
                boss_name,
                category,
                approx_duration_secs,
                pinned: false,
                dps_report_url: None,
                wingman_imported: false,
                outcome: None,
            });
            stats.indexed_new = stats.indexed_new.saturating_add(1);
        }

        stats.pruned_missing = existing.len();
        sort_entries_newest_first(&mut next_entries);
        stats.total_entries = next_entries.len();
        self.entries = next_entries;

        Ok(stats)
    }

    /// Indexes or refreshes a single combat log file under `logs_dir` without walking the full
    /// directory tree.
    ///
    /// Preserves `pinned` and `outcome` if the `(path, size, mtime)` key is unchanged, and
    /// preserves `pinned` if the same file path is updated in place. Returns `Ok(None)` if `path`
    /// is not a supported log file or vanished before metadata could be read.
    ///
    /// # Errors
    ///
    /// Returns [`MistLogError::IoPath`] on unexpected filesystem metadata errors.
    pub fn index_single_file(
        &mut self,
        logs_dir: &Path,
        path: &Path,
    ) -> Result<Option<ArchiveEntry>> {
        let Some(log) = build_log_entry(logs_dir, path)? else {
            return Ok(None);
        };

        let key = CacheKey::from_log_entry(&log);
        if let Some(existing) = self.entries.iter_mut().find(|entry| entry.key == key) {
            existing.path = log.path;
            existing.boss_folder = log.boss_folder;
            existing.timestamp = log.timestamp;
            existing.modified_unix_secs = log.modified_unix_secs;
            existing.size_bytes = log.size_bytes;
            existing.format = log.format;
            return Ok(Some(existing.clone()));
        }

        let mut preserved_pin = false;
        self.entries.retain(|entry| {
            if entry.path == log.path {
                preserved_pin |= entry.pinned;
                false
            } else {
                true
            }
        });

        let header = match read_evtc_header(&log.path, log.format) {
            Ok(hdr) => hdr,
            Err(err) => {
                tracing::warn!(
                    path = %log.path.display(),
                    error = %err,
                    "failed to read EVTC header during single-file index"
                );
                None
            }
        };

        let species_id = header.as_ref().map(|h| h.species_id);
        let approx_duration_secs = compute_approx_duration_secs(
            log.modified_unix_secs,
            header.as_ref().and_then(|h| h.start_unix_secs),
        );
        let (boss_name, category) =
            resolve_encounter_display(None, species_id, log.boss_folder.as_deref());

        let new_entry = ArchiveEntry {
            key,
            path: log.path,
            rel_path: log.rel_path,
            boss_folder: log.boss_folder,
            timestamp: log.timestamp,
            modified_unix_secs: log.modified_unix_secs,
            size_bytes: log.size_bytes,
            format: log.format,
            evtc_date: header.as_ref().map(|h| h.evtc_date.clone()),
            revision: header.as_ref().map(|h| h.revision),
            species_id,
            boss_name,
            category,
            approx_duration_secs,
            pinned: preserved_pin,
            dps_report_url: None,
            wingman_imported: false,
            outcome: None,
        };

        self.entries.push(new_entry.clone());
        sort_entries_newest_first(&mut self.entries);
        Ok(Some(new_entry))
    }

    /// Merges lightweight encounter outcomes from `cache` into matching archive entries without
    /// erasing previously persisted outcomes for reports that `ReportCache` has already evicted.
    pub fn sync_from_report_cache(&mut self, cache: &ReportCache) -> usize {
        let by_key: HashMap<&CacheKey, &crate::cache::CacheIndexEntry> = cache
            .list_entries()
            .into_iter()
            .map(|entry| (&entry.key, entry))
            .collect();

        let mut updated = 0usize;
        for entry in &mut self.entries {
            let Some(cached) = by_key.get(&entry.key) else {
                continue;
            };
            let outcome = CachedOutcome {
                encounter_name: cached.encounter_name.clone(),
                mode: cached.mode,
                success: cached.success,
                duration_ms: cached.duration_ms,
                wipe_hp_percent: cached.wipe_hp_percent,
            };
            if entry.outcome.as_ref() != Some(&outcome) {
                let (boss_name, category) = resolve_encounter_display(
                    Some(&outcome.encounter_name),
                    entry.species_id,
                    entry.boss_folder.as_deref(),
                );
                entry.boss_name = boss_name;
                entry.category = category;
                entry.outcome = Some(outcome);
                updated = updated.saturating_add(1);
            }
        }
        updated
    }

    /// Records a parsed [`CompactReport`] outcome on `key` and refreshes its display name.
    pub fn record_outcome(&mut self, key: &CacheKey, report: &CompactReport) -> bool {
        let Some(entry) = self.entries.iter_mut().find(|e| &e.key == key) else {
            return false;
        };

        let meta = &report.encounter;
        let (boss_name, category) = resolve_encounter_display(
            Some(&meta.name),
            entry.species_id,
            entry.boss_folder.as_deref(),
        );
        entry.boss_name = boss_name;
        entry.category = category;
        entry.outcome = Some(CachedOutcome {
            encounter_name: meta.name.clone(),
            mode: meta.mode,
            success: meta.success,
            duration_ms: meta.duration_ms,
            wipe_hp_percent: meta.wipe_hp_percent,
        });
        true
    }

    /// Sets or clears the pin protection flag on `key`.
    pub fn set_pinned(&mut self, key: &CacheKey, pinned: bool) -> bool {
        let Some(entry) = self.entries.iter_mut().find(|e| &e.key == key) else {
            return false;
        };
        entry.pinned = pinned;
        true
    }

    pub fn filtered_entries<'a>(
        &'a self,
        filter: &ArchiveFilter,
        now_unix_secs: u64,
    ) -> Vec<&'a ArchiveEntry> {
        self.entries
            .iter()
            .filter(|entry| filter.matches(entry, now_unix_secs))
            .collect()
    }

    /// Builds a mandatory dry-run cleanup plan for `filter` inside `logs_dir`.
    /// Pinned logs and any symlink or path escaping canonical `logs_dir` are always skipped.
    ///
    /// # Errors
    ///
    /// Returns [`MistLogError::IoPath`] if `logs_dir` cannot be canonicalized.
    pub fn build_cleanup_plan(
        &self,
        logs_dir: &Path,
        filter: &ArchiveFilter,
        now_unix_secs: u64,
    ) -> Result<CleanupPlan> {
        let canonical_root =
            fs::canonicalize(logs_dir).map_err(|err| MistLogError::io_path(logs_dir, err))?;

        let mut targets = Vec::new();
        let mut total_bytes = 0u64;
        let mut skipped_pinned_count = 0usize;
        let mut skipped_outside_root_count = 0usize;

        for entry in self.filtered_entries(filter, now_unix_secs) {
            if entry.pinned {
                skipped_pinned_count = skipped_pinned_count.saturating_add(1);
                continue;
            }

            if validate_cleanup_target(&canonical_root, &entry.path).is_err() {
                skipped_outside_root_count = skipped_outside_root_count.saturating_add(1);
                continue;
            }

            total_bytes = total_bytes.saturating_add(entry.size_bytes);
            targets.push(CleanupTarget {
                key: entry.key.clone(),
                path: entry.path.clone(),
                size_bytes: entry.size_bytes,
                boss_name: entry.boss_name.clone(),
            });
        }

        Ok(CleanupPlan {
            logs_root: canonical_root,
            targets,
            total_bytes,
            skipped_pinned_count,
            skipped_outside_root_count,
        })
    }

    /// Permanently deletes all validated targets in `plan`, leaving empty boss subfolders
    /// untouched, and immediately purges deleted entries from this index, `report_cache`, and
    /// `html_cache`.
    ///
    /// # Errors
    ///
    /// Returns [`MistLogError::IoPath`] if `plan.logs_root` cannot be canonicalized or if
    /// persisting the updated archive index fails. Secondary report/HTML cache purge errors are
    /// logged and recorded in [`CleanupReport::failed`] without discarding the cleanup report.
    pub fn execute_cleanup(
        &mut self,
        plan: &CleanupPlan,
        report_cache: Option<&mut ReportCache>,
        html_cache: Option<&mut HtmlCache>,
    ) -> Result<CleanupReport> {
        let canonical_root = fs::canonicalize(&plan.logs_root)
            .map_err(|err| MistLogError::io_path(&plan.logs_root, err))?;

        let mut report = CleanupReport::default();
        let mut deleted_keys = HashSet::new();

        for target in &plan.targets {
            if self.get(&target.key).is_some_and(|entry| entry.pinned) {
                report.failed.push(CleanupFailure {
                    path: target.path.clone(),
                    reason: "entry is pinned".to_owned(),
                });
                continue;
            }

            let canonical_target = match validate_cleanup_target(&canonical_root, &target.path) {
                Ok(path) => path,
                Err(reason) => {
                    report.failed.push(CleanupFailure {
                        path: target.path.clone(),
                        reason,
                    });
                    continue;
                }
            };

            match fs::remove_file(&canonical_target) {
                Ok(()) => {
                    report.deleted_count = report.deleted_count.saturating_add(1);
                    report.freed_bytes = report.freed_bytes.saturating_add(target.size_bytes);
                    deleted_keys.insert(target.key.clone());
                }
                Err(err) => {
                    report.failed.push(CleanupFailure {
                        path: target.path.clone(),
                        reason: err.to_string(),
                    });
                }
            }
        }

        if !deleted_keys.is_empty() {
            self.entries
                .retain(|entry| !deleted_keys.contains(&entry.key));
            let save_res = self.save();
            if let Some(cache) = report_cache {
                match cache.remove_many(&deleted_keys) {
                    Ok(removed) => report.cache_entries_removed = removed,
                    Err(err) => {
                        tracing::warn!(
                            error = %err,
                            "failed to purge report cache entries during archive cleanup"
                        );
                        report.failed.push(CleanupFailure {
                            path: cache.index_path().to_path_buf(),
                            reason: format!("report cache purge failed: {err}"),
                        });
                    }
                }
            }
            if let Some(cache) = html_cache {
                match cache.remove_many(&deleted_keys) {
                    Ok(removed) => report.html_entries_removed = removed,
                    Err(err) => {
                        tracing::warn!(
                            error = %err,
                            "failed to purge HTML cache entries during archive cleanup"
                        );
                        report.failed.push(CleanupFailure {
                            path: cache.index_path().to_path_buf(),
                            reason: format!("HTML cache purge failed: {err}"),
                        });
                    }
                }
            }
            save_res?;
        }

        Ok(report)
    }

    /// Permanently deletes a single validated archive entry under `logs_dir` and purges any
    /// associated report and HTML cache entries. Rejects pinned entries, symlinks, and paths
    /// escaping `logs_dir`.
    ///
    /// # Errors
    ///
    /// Returns [`MistLogError::IoPath`] if `logs_dir` cannot be canonicalized or if persisting
    /// the updated archive index fails.
    pub fn delete_single_entry(
        &mut self,
        logs_dir: &Path,
        key: &CacheKey,
        report_cache: Option<&mut ReportCache>,
        html_cache: Option<&mut HtmlCache>,
    ) -> Result<CleanupReport> {
        let Some(entry) = self.get(key).cloned() else {
            return Ok(CleanupReport::default());
        };

        let canonical_root =
            fs::canonicalize(logs_dir).map_err(|err| MistLogError::io_path(logs_dir, err))?;

        if entry.pinned {
            return Ok(CleanupReport {
                failed: vec![CleanupFailure {
                    path: entry.path,
                    reason: "entry is pinned".to_owned(),
                }],
                ..CleanupReport::default()
            });
        }

        if let Err(reason) = validate_cleanup_target(&canonical_root, &entry.path) {
            return Ok(CleanupReport {
                failed: vec![CleanupFailure {
                    path: entry.path,
                    reason,
                }],
                ..CleanupReport::default()
            });
        }

        let plan = CleanupPlan {
            logs_root: canonical_root,
            targets: vec![CleanupTarget {
                key: entry.key,
                path: entry.path,
                size_bytes: entry.size_bytes,
                boss_name: entry.boss_name,
            }],
            total_bytes: entry.size_bytes,
            skipped_pinned_count: 0,
            skipped_outside_root_count: 0,
        };

        self.execute_cleanup(&plan, report_cache, html_cache)
    }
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

fn temp_index_path(index_path: &Path) -> PathBuf {
    let mut name = index_path.file_name().map_or_else(
        || "archive_index.bin".to_owned(),
        |n| n.to_string_lossy().into_owned(),
    );
    name.push_str(".tmp");
    index_path.with_file_name(name)
}

fn replace_file(from: &Path, to: &Path) -> std::io::Result<()> {
    fs::rename(from, to)
}

#[cfg(test)]
mod tests {
    use std::fs::File;
    use std::io::Write;

    use tempfile::tempdir;
    use zip::ZipWriter;
    use zip::write::SimpleFileOptions;

    use super::*;
    use crate::log_index::LogEntry;
    use crate::model::{CACHE_SCHEMA_VERSION, EncounterMeta, TimelineData};

    fn write_zevtc(path: &Path, species_id: u16, extra_bytes: usize) {
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent).unwrap();
        }
        let mut hdr = [0u8; 16];
        hdr[0..4].copy_from_slice(b"EVTC");
        hdr[4..12].copy_from_slice(b"20261201");
        hdr[12] = 1;
        let id = species_id.to_le_bytes();
        hdr[13] = id[0];
        hdr[14] = id[1];

        let mut writer = ZipWriter::new(File::create(path).unwrap());
        writer
            .start_file("log.evtc", SimpleFileOptions::default())
            .unwrap();
        writer.write_all(&hdr).unwrap();
        writer.write_all(&vec![0x11; extra_bytes]).unwrap();
        writer.finish().unwrap();
    }

    fn sample_report(name: &str, success: bool, wipe_hp: Option<f32>) -> CompactReport {
        CompactReport {
            schema_version: CACHE_SCHEMA_VERSION,
            encounter: EncounterMeta {
                name: name.to_owned(),
                trigger_id: 43488,
                ei_log_id: 1,
                mode: EncounterMode::Normal,
                success,
                targetless: false,
                duration_ms: 120_000,
                wipe_hp_percent: wipe_hp,
                primary_target_name: Some(name.to_owned()),
                time_start_std: "2026-12-01 20:00:00 +01:00".to_owned(),
                arc_version: "EVTC20261201".to_owned(),
                ei_version: "3.34".to_owned(),
                recorded_by: "Tester".to_owned(),
            },
            players: Vec::new(),
            phases: Vec::new(),
            mechanics: Vec::new(),
            deaths: Vec::new(),
            downs: Vec::new(),
            got_ups: Vec::new(),
            timeline: TimelineData::default(),
        }
    }

    #[test]
    fn rescan_save_reload_and_preserves_pins_and_outcomes_after_cache_eviction() {
        let dir = tempdir().unwrap();
        let logs_dir = dir.path().join("cbtlogs");
        let index_path = dir.path().join("archive_index.bin");
        let cache_dir = dir.path().join("cache");

        let ht_path = logs_dir
            .join("The Dragonvoid (43488)")
            .join("20261201-200000.zevtc");
        let vg_path = logs_dir.join("Vale Guardian").join("20261202-200000.zevtc");
        write_zevtc(&ht_path, 43488, 512);
        write_zevtc(&vg_path, 15438, 512);

        let mut index = ArchiveIndex::open(index_path.clone()).unwrap();
        let stats1 = index.rescan(&logs_dir).unwrap();
        assert_eq!(stats1.total_entries, 2);
        assert_eq!(stats1.indexed_new, 2);
        assert_eq!(stats1.reused_cached, 0);

        let ht_key = index
            .entries()
            .iter()
            .find(|e| e.species_id == Some(43488))
            .unwrap()
            .key
            .clone();
        assert_eq!(index.get(&ht_key).unwrap().boss_name, "Harvest Temple");
        assert_eq!(
            index.get(&ht_key).unwrap().category,
            EncounterCategory::Strike
        );

        // Record outcome via ReportCache with max_entries=1, then evict it by adding another entry
        let mut cache = ReportCache::open(cache_dir, 1, 10).unwrap();
        let ht_log = scan_logs_dir(&logs_dir)
            .unwrap()
            .into_iter()
            .find(|l| l.path == ht_path)
            .unwrap();
        let vg_log: LogEntry = scan_logs_dir(&logs_dir)
            .unwrap()
            .into_iter()
            .find(|l| l.path == vg_path)
            .unwrap();
        let vg_key = CacheKey::from_log_entry(&vg_log);

        cache
            .put(
                &ht_key,
                &ht_log,
                &sample_report("Harvest Temple CM", false, Some(82.5)),
            )
            .unwrap();
        assert_eq!(index.sync_from_report_cache(&cache), 1);
        assert!(index.set_pinned(&ht_key, true));

        // Evict ht_key from ReportCache
        cache
            .put(
                &vg_key,
                &vg_log,
                &sample_report("Vale Guardian", true, None),
            )
            .unwrap();
        assert!(cache.get(&ht_key).unwrap().is_none());

        // Save, reopen, rescan -> pinned and outcome MUST survive ReportCache eviction
        index.save().unwrap();
        let mut reloaded = ArchiveIndex::open(index_path).unwrap();
        let stats2 = reloaded.rescan(&logs_dir).unwrap();
        assert_eq!(stats2.reused_cached, 2);
        assert_eq!(stats2.indexed_new, 0);
        assert_eq!(reloaded.sync_from_report_cache(&cache), 1);

        let ht = reloaded.get(&ht_key).unwrap();
        assert!(ht.pinned);
        assert_eq!(ht.boss_name, "Harvest Temple CM");
        assert_eq!(ht.outcome.as_ref().unwrap().wipe_hp_percent, Some(82.5));
        assert!(
            reloaded
                .get(&vg_key)
                .unwrap()
                .outcome
                .as_ref()
                .unwrap()
                .success
        );
    }

    #[test]
    fn missing_logs_dir_preserves_existing_archive_entries() {
        let dir = tempdir().unwrap();
        let logs_dir = dir.path().join("cbtlogs");
        let index_path = dir.path().join("archive_index.bin");
        write_zevtc(
            &logs_dir.join("VG").join("20261201-200000.zevtc"),
            15438,
            128,
        );

        let mut index = ArchiveIndex::open(index_path).unwrap();
        assert_eq!(index.rescan(&logs_dir).unwrap().total_entries, 1);

        let missing = dir.path().join("does_not_exist");
        assert!(matches!(
            index.rescan(&missing),
            Err(MistLogError::LogsDirNotFound(_))
        ));
        assert_eq!(index.entries().len(), 1);
    }

    #[test]
    fn filters_entries_and_executes_guarded_cleanup_preserving_pins_and_subfolders() {
        let dir = tempdir().unwrap();
        let logs_dir = dir.path().join("cbtlogs");
        let index_path = dir.path().join("archive_index.bin");
        let cache_dir = dir.path().join("cache");

        let boss_dir = logs_dir.join("Cerus");
        let pinned_path = boss_dir.join("20261201-190000.zevtc");
        let wipe_path = boss_dir.join("20261201-200000.zevtc");
        let kill_path = boss_dir.join("20261201-210000.zevtc");
        write_zevtc(&pinned_path, 25989, 256);
        write_zevtc(&wipe_path, 25989, 256);
        write_zevtc(&kill_path, 25989, 256);

        let mut index = ArchiveIndex::open(index_path).unwrap();
        index.rescan(&logs_dir).unwrap();

        let scanned = scan_logs_dir(&logs_dir).unwrap();
        let mut cache = ReportCache::open(cache_dir, 10, 10).unwrap();
        let mut html_cache = HtmlCache::open(&dir.path().join("html_cache"), 50).unwrap();

        for log in &scanned {
            let key = CacheKey::from_log_entry(log);
            if log.path == pinned_path {
                let r = sample_report("Temple of Febe", false, Some(90.0));
                cache.put(&key, log, &r).unwrap();
                index.record_outcome(&key, &r);
                index.set_pinned(&key, true);
            } else if log.path == wipe_path {
                let r = sample_report("Temple of Febe", false, Some(80.0));
                cache.put(&key, log, &r).unwrap();
                index.record_outcome(&key, &r);
                let html_src = dir.path().join("wipe.html");
                fs::write(&html_src, b"<html>wipe</html>").unwrap();
                html_cache.put_file(&key, &html_src).unwrap();
            } else {
                let r = sample_report("Temple of Febe", true, None);
                cache.put(&key, log, &r).unwrap();
                index.record_outcome(&key, &r);
            }
        }

        let filter = ArchiveFilter {
            category: Some(EncounterCategory::Strike),
            outcome: OutcomeFilter::WipeHpAtLeast(75.0),
            ..ArchiveFilter::default()
        };
        let plan = index
            .build_cleanup_plan(&logs_dir, &filter, u64::MAX)
            .unwrap();
        assert_eq!(plan.targets.len(), 1);
        assert_eq!(plan.targets[0].path, wipe_path);
        assert_eq!(plan.skipped_pinned_count, 1);
        assert_eq!(plan.skipped_outside_root_count, 0);

        let report = index
            .execute_cleanup(&plan, Some(&mut cache), Some(&mut html_cache))
            .unwrap();
        assert_eq!(report.deleted_count, 1);
        assert_eq!(report.cache_entries_removed, 1);
        assert_eq!(report.html_entries_removed, 1);
        assert_eq!(report.failed, [] as [CleanupFailure; 0]);

        assert!(!wipe_path.exists());
        assert!(pinned_path.exists());
        assert!(kill_path.exists());
        assert!(boss_dir.exists(), "empty/parent boss subfolder must remain");
        assert_eq!(index.entries().len(), 2);
        assert_eq!(cache.list_entries().len(), 2);
        assert!(html_cache.is_empty());
    }

    #[test]
    fn cleanup_plan_and_execute_reject_paths_escaping_logs_root() {
        let dir = tempdir().unwrap();
        let logs_dir = dir.path().join("cbtlogs");
        fs::create_dir_all(&logs_dir).unwrap();
        let outside_file = dir.path().join("secret.zevtc");
        write_zevtc(&outside_file, 15438, 128);

        let mut index = ArchiveIndex::empty(dir.path().join("archive_index.bin"));
        let key = CacheKey::from_parts("outside", 128, 100);
        index.entries.push(ArchiveEntry {
            key: key.clone(),
            path: outside_file.clone(),
            rel_path: "secret.zevtc".to_owned(),
            boss_folder: None,
            timestamp: None,
            modified_unix_secs: 100,
            size_bytes: 128,
            format: LogFormat::Zevtc,
            evtc_date: Some("20261201".to_owned()),
            revision: Some(1),
            species_id: Some(15438),
            boss_name: "Vale Guardian".to_owned(),
            category: EncounterCategory::Raid,
            approx_duration_secs: None,
            pinned: false,
            dps_report_url: None,
            wingman_imported: false,
            outcome: None,
        });

        let plan = index
            .build_cleanup_plan(&logs_dir, &ArchiveFilter::default(), 200)
            .unwrap();
        assert_eq!(plan.targets, [] as [CleanupTarget; 0]);
        assert_eq!(plan.skipped_outside_root_count, 1);

        // Even if a caller hand-crafts a malicious CleanupPlan, execute_cleanup still refuses.
        let forged = CleanupPlan {
            logs_root: fs::canonicalize(&logs_dir).unwrap(),
            targets: vec![CleanupTarget {
                key,
                path: outside_file.clone(),
                size_bytes: 128,
                boss_name: "Vale Guardian".to_owned(),
            }],
            total_bytes: 128,
            skipped_pinned_count: 0,
            skipped_outside_root_count: 0,
        };
        let report = index.execute_cleanup(&forged, None, None).unwrap();
        assert_eq!(report.deleted_count, 0);
        assert_eq!(report.failed.len(), 1);
        assert!(outside_file.exists());
    }

    #[cfg(unix)]
    #[test]
    fn cleanup_plan_rejects_symlinks_pointing_outside_root() {
        let dir = tempdir().unwrap();
        let logs_dir = dir.path().join("cbtlogs");
        fs::create_dir_all(&logs_dir).unwrap();
        let outside_file = dir.path().join("outside.zevtc");
        write_zevtc(&outside_file, 15438, 128);
        let link_path = logs_dir.join("link.zevtc");
        std::os::unix::fs::symlink(&outside_file, &link_path).unwrap();

        let mut index = ArchiveIndex::empty(dir.path().join("archive_index.bin"));
        index.entries.push(ArchiveEntry {
            key: CacheKey::from_parts("link", 128, 100),
            path: link_path.clone(),
            rel_path: "link.zevtc".to_owned(),
            boss_folder: None,
            timestamp: None,
            modified_unix_secs: 100,
            size_bytes: 128,
            format: LogFormat::Zevtc,
            evtc_date: None,
            revision: None,
            species_id: None,
            boss_name: "Link".to_owned(),
            category: EncounterCategory::Other,
            approx_duration_secs: None,
            pinned: false,
            dps_report_url: None,
            wingman_imported: false,
            outcome: None,
        });

        let plan = index
            .build_cleanup_plan(&logs_dir, &ArchiveFilter::default(), 200)
            .unwrap();
        assert_eq!(plan.targets, [] as [CleanupTarget; 0]);
        assert_eq!(plan.skipped_outside_root_count, 1);
        assert!(outside_file.exists());
        assert!(link_path.exists());
    }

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
    fn execute_cleanup_saves_index_even_when_cache_purge_fails() {
        let dir = tempdir().unwrap();
        let logs_dir = dir.path().join("cbtlogs");
        let index_path = dir.path().join("archive_index.bin");
        let cache_dir = dir.path().join("cache");
        let log_path = logs_dir.join("VG").join("20261201-200000.zevtc");
        write_zevtc(&log_path, 15438, 256);

        let mut index = ArchiveIndex::open(index_path.clone()).unwrap();
        index.rescan(&logs_dir).unwrap();
        let log_entry = scan_logs_dir(&logs_dir).unwrap().remove(0);
        let key = CacheKey::from_log_entry(&log_entry);

        let mut cache = ReportCache::open(cache_dir, 10, 10).unwrap();
        cache
            .put(
                &key,
                &log_entry,
                &sample_report("Vale Guardian", false, Some(50.0)),
            )
            .unwrap();

        // Force cache.save_index() to fail by turning index.json.tmp into a directory.
        let tmp_blocker = cache.index_path().with_file_name("index.json.tmp");
        fs::create_dir_all(&tmp_blocker).unwrap();

        let plan = index
            .build_cleanup_plan(&logs_dir, &ArchiveFilter::default(), u64::MAX)
            .unwrap();
        let report = index
            .execute_cleanup(&plan, Some(&mut cache), None)
            .unwrap();

        assert_eq!(report.deleted_count, 1);
        assert_eq!(report.cache_entries_removed, 0);
        assert_eq!(report.failed.len(), 1);
        assert!(!log_path.exists());

        let reloaded = ArchiveIndex::open(index_path).unwrap();
        assert_eq!(reloaded.entries(), [] as [ArchiveEntry; 0]);
    }

    #[test]
    fn index_single_file_adds_new_ignores_tmp_and_preserves_pin() {
        let dir = tempdir().unwrap();
        let logs_dir = dir.path().join("cbtlogs");
        let boss_dir = logs_dir.join("VG");
        fs::create_dir_all(&boss_dir).unwrap();

        let mut index = ArchiveIndex::empty(dir.path().join("archive_index.bin"));

        let tmp_file = boss_dir.join("20261201-200000.zevtc.tmp");
        fs::write(&tmp_file, b"partial").unwrap();
        assert!(
            index
                .index_single_file(&logs_dir, &tmp_file)
                .unwrap()
                .is_none()
        );

        let older = boss_dir.join("20261201-200000.zevtc");
        write_zevtc(&older, 15438, 128);
        let added = index
            .index_single_file(&logs_dir, &older)
            .unwrap()
            .expect("should index new log");
        assert_eq!(added.boss_name, "Vale Guardian");
        assert_eq!(added.category, EncounterCategory::Raid);
        assert!(index.set_pinned(&added.key, true));

        // Same key re-index preserves pin.
        let same = index
            .index_single_file(&logs_dir, &older)
            .unwrap()
            .expect("should return existing entry");
        assert!(same.pinned);

        // Newer file sorts first.
        let newer = boss_dir.join("20261202-210000.zevtc");
        write_zevtc(&newer, 43488, 256);
        index.index_single_file(&logs_dir, &newer).unwrap();
        assert_eq!(index.entries().len(), 2);
        assert_eq!(index.entries()[0].path, newer);
        assert_eq!(index.entries()[1].path, older);
        assert!(index.entries()[1].pinned);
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
            outcome: None,
        };
        assert_eq!(entry.display_duration_ms(), Some((179_000, false)));

        entry.outcome = Some(CachedOutcome {
            encounter_name: "Harvest Temple".to_owned(),
            mode: EncounterMode::Challenge,
            success: false,
            duration_ms: 179_234,
            wipe_hp_percent: Some(44.2),
        });
        assert_eq!(entry.display_duration_ms(), Some((179_234, true)));
    }

    #[test]
    fn delete_single_entry_deletes_unpinned_purges_caches_and_rejects_pinned() {
        let dir = tempdir().unwrap();
        let logs_dir = dir.path().join("cbtlogs");
        let index_path = dir.path().join("archive_index.bin");
        let cache_dir = dir.path().join("cache");

        let keep_path = logs_dir.join("VG").join("20261201-200000.zevtc");
        let del_path = logs_dir.join("VG").join("20261202-200000.zevtc");
        write_zevtc(&keep_path, 15438, 128);
        write_zevtc(&del_path, 15438, 256);

        let mut index = ArchiveIndex::open(index_path.clone()).unwrap();
        index.rescan(&logs_dir).unwrap();
        let scanned = scan_logs_dir(&logs_dir).unwrap();
        let del_log = scanned.iter().find(|e| e.path == del_path).unwrap().clone();
        let keep_log = scanned
            .iter()
            .find(|e| e.path == keep_path)
            .unwrap()
            .clone();
        let del_key = CacheKey::from_log_entry(&del_log);
        let keep_key = CacheKey::from_log_entry(&keep_log);

        assert!(index.set_pinned(&keep_key, true));

        let mut report_cache = ReportCache::open(cache_dir.clone(), 10, 10).unwrap();
        report_cache
            .put(
                &del_key,
                &del_log,
                &sample_report("Vale Guardian", true, None),
            )
            .unwrap();
        let mut html_cache = HtmlCache::open(&cache_dir, 50).unwrap();
        let fake_html = dir.path().join("fake.html");
        fs::write(&fake_html, b"<html></html>").unwrap();
        html_cache.put_file(&del_key, &fake_html).unwrap();

        let pinned_res = index
            .delete_single_entry(
                &logs_dir,
                &keep_key,
                Some(&mut report_cache),
                Some(&mut html_cache),
            )
            .unwrap();
        assert_eq!(pinned_res.deleted_count, 0);
        assert_eq!(pinned_res.failed.len(), 1);
        assert!(keep_path.exists());

        let del_res = index
            .delete_single_entry(
                &logs_dir,
                &del_key,
                Some(&mut report_cache),
                Some(&mut html_cache),
            )
            .unwrap();
        assert_eq!(del_res.deleted_count, 1);
        assert_eq!(del_res.cache_entries_removed, 1);
        assert_eq!(del_res.html_entries_removed, 1);
        assert_eq!(del_res.failed, [] as [CleanupFailure; 0]);
        assert!(!del_path.exists());
        assert!(keep_path.exists());
        assert_eq!(report_cache.list_entries().len(), 0);
        assert!(html_cache.is_empty());

        let reloaded = ArchiveIndex::open(index_path).unwrap();
        assert_eq!(reloaded.entries().len(), 1);
        assert_eq!(reloaded.entries()[0].key, keep_key);
    }
}
