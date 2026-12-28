use std::collections::{HashMap, HashSet};
use std::fmt::{self, Write as _};
use std::fs;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};
use std::str::FromStr;
use std::time::{SystemTime, UNIX_EPOCH};

use serde::de::{self, Deserializer};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::error::{MistLogError, Result};
use crate::log_index::LogEntry;
use crate::model::{CACHE_SCHEMA_VERSION, CompactReport, EncounterMode};

const INDEX_FILE_NAME: &str = "index.json";
const REPORTS_DIR_NAME: &str = "reports";
const CACHE_KEY_HEX_LEN: usize = 64;

/// Validated 64-character lowercase SHA-256 hex digest identifying a cached report.
/// Validated 64-character lowercase SHA-256 hex digest identifying a cached report.
///
/// ```
/// use mistlog_core::CacheKey;
///
/// let key = CacheKey::from_parts("boss/20261225-200000.zevtc", 1024, 1_700_000_000);
/// assert_eq!(key.as_str().len(), 64);
/// assert_eq!(key.as_str().parse::<CacheKey>().unwrap(), key);
/// ```
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize)]
#[serde(transparent)]
pub struct CacheKey(String);

impl CacheKey {
    /// Computes a deterministic SHA-256 hex key from source path, file size, and mtime.
    pub fn from_parts(source_id: &str, size_bytes: u64, modified_unix_secs: u64) -> Self {
        let mut hasher = Sha256::new();
        hasher.update(source_id.as_bytes());
        hasher.update([0]);
        hasher.update(size_bytes.to_le_bytes());
        hasher.update(modified_unix_secs.to_le_bytes());

        let mut hex = String::with_capacity(CACHE_KEY_HEX_LEN);
        for byte in hasher.finalize() {
            let _ = write!(hex, "{byte:02x}");
        }
        Self(hex)
    }

    pub fn from_log_entry(entry: &LogEntry) -> Self {
        let source_id = entry.path.to_string_lossy();
        Self::from_parts(&source_id, entry.size_bytes, entry.modified_unix_secs)
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Display for CacheKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl FromStr for CacheKey {
    type Err = MistLogError;

    fn from_str(raw: &str) -> Result<Self> {
        let valid = raw.len() == CACHE_KEY_HEX_LEN
            && raw.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'));
        if !valid {
            return Err(MistLogError::CacheCodec(format!(
                "invalid cache key '{raw}': expected {CACHE_KEY_HEX_LEN} lowercase hex characters"
            )));
        }
        Ok(Self(raw.to_owned()))
    }
}

impl TryFrom<String> for CacheKey {
    type Error = MistLogError;

    fn try_from(value: String) -> Result<Self> {
        Self::from_str(&value)
    }
}

impl<'de> Deserialize<'de> for CacheKey {
    fn deserialize<D>(deserializer: D) -> std::result::Result<Self, D::Error>
    where
        D: Deserializer<'de>,
    {
        let raw = String::deserialize(deserializer)?;
        Self::from_str(&raw).map_err(de::Error::custom)
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CacheIndexEntry {
    pub key: CacheKey,
    pub source_path: String,
    pub source_size_bytes: u64,
    pub source_modified_secs: u64,
    pub payload_bytes: u64,
    pub access_seq: u64,
    pub last_accessed_unix_secs: u64,
    pub encounter_name: String,
    pub mode: EncounterMode,
    pub success: bool,
    pub duration_ms: u64,
    pub wipe_hp_percent: Option<f32>,
    pub dps_report_url: Option<String>,
    pub wingman_imported: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct CacheIndex {
    schema_version: u32,
    #[serde(default)]
    next_seq: u64,
    #[serde(default)]
    entries: HashMap<CacheKey, CacheIndexEntry>,
}

impl Default for CacheIndex {
    fn default() -> Self {
        Self {
            schema_version: CACHE_SCHEMA_VERSION,
            next_seq: 1,
            entries: HashMap::new(),
        }
    }
}

pub struct ReportCache {
    cache_dir: PathBuf,
    reports_dir: PathBuf,
    index_path: PathBuf,
    max_entries: usize,
    max_bytes: u64,
    index: CacheIndex,
}

impl ReportCache {
    /// Opens or initializes a capped LRU disk cache storing `postcard` report payloads.
    /// Automatically wipes stale entries if `index.json` has a mismatched schema version
    /// or cannot be parsed.
    ///
    /// # Errors
    ///
    /// Returns [`MistLogError::IoPath`] if the cache directory or an existing `index.json`
    /// cannot be accessed (other than `NotFound`), or if resetting the cache fails.
    pub fn open(cache_dir: PathBuf, max_entries: usize, max_mb: u64) -> Result<Self> {
        let reports_dir = cache_dir.join(REPORTS_DIR_NAME);
        let index_path = cache_dir.join(INDEX_FILE_NAME);
        fs::create_dir_all(&reports_dir).map_err(|err| MistLogError::io_path(&reports_dir, err))?;

        let mut cache = Self {
            cache_dir,
            reports_dir,
            index_path,
            max_entries,
            max_bytes: max_mb.saturating_mul(1024 * 1024),
            index: CacheIndex::default(),
        };

        match fs::read_to_string(&cache.index_path) {
            Ok(content) => match serde_json::from_str::<CacheIndex>(&content) {
                Ok(parsed) if parsed.schema_version == CACHE_SCHEMA_VERSION => {
                    cache.index = parsed;
                }
                Ok(stale) => {
                    tracing::info!(
                        found = stale.schema_version,
                        expected = CACHE_SCHEMA_VERSION,
                        "cache schema version changed, resetting cache"
                    );
                    cache.clear()?;
                }
                Err(err) => {
                    tracing::warn!(error = %err, "cache index corrupted, resetting cache");
                    cache.clear()?;
                }
            },
            Err(err) if err.kind() == ErrorKind::NotFound => {}
            Err(err) => return Err(MistLogError::io_path(&cache.index_path, err)),
        }

        Ok(cache)
    }

    pub fn cache_dir(&self) -> &Path {
        &self.cache_dir
    }

    /// Fetches a cached report by `key` and refreshes its LRU sequence number.
    ///
    /// # Errors
    ///
    /// Returns [`MistLogError::IoPath`] on unexpected I/O errors reading the payload or updating
    /// `index.json`, or [`MistLogError::Json`] if persisting `index.json` fails.
    pub fn get(&mut self, key: &CacheKey) -> Result<Option<CompactReport>> {
        self.get_at(key, now_unix_secs())
    }

    /// Inserts or updates a cached report, evicting least-recently-used entries if over caps.
    ///
    /// # Errors
    ///
    /// Returns [`MistLogError::CacheCodec`] if `postcard` encoding fails, or
    /// [`MistLogError::IoPath`] / [`MistLogError::Json`] if writing the payload or index fails.
    pub fn put(&mut self, key: &CacheKey, entry: &LogEntry, report: &CompactReport) -> Result<()> {
        self.put_at(key, entry, report, now_unix_secs())
    }

    /// Updates persisted `dps.report` / Wingman export metadata for an existing cache entry.
    ///
    /// # Errors
    ///
    /// Returns [`MistLogError::IoPath`] or [`MistLogError::Json`] if persisting `index.json` fails.
    pub fn set_export_links(
        &mut self,
        key: &CacheKey,
        dps_report_url: Option<String>,
        wingman_imported: Option<bool>,
    ) -> Result<()> {
        let Some(meta) = self.index.entries.get_mut(key) else {
            return Ok(());
        };

        if dps_report_url.is_some() {
            meta.dps_report_url = dps_report_url;
        }
        if let Some(imported) = wingman_imported {
            meta.wingman_imported = imported;
        }
        self.save_index()
    }

    pub fn list_entries(&self) -> Vec<&CacheIndexEntry> {
        let mut items: Vec<&CacheIndexEntry> = self.index.entries.values().collect();
        items.sort_by(|a, b| {
            b.access_seq
                .cmp(&a.access_seq)
                .then_with(|| a.key.as_str().cmp(b.key.as_str()))
        });
        items
    }

    pub(crate) fn index_path(&self) -> &Path {
        &self.index_path
    }

    /// Removes multiple cached report entries and flushes `index.json` once.
    ///
    /// Returns the number of indexed entries removed. If any payload deletion or the index flush
    /// fails, the first error is returned after attempting to delete the remaining payloads and
    /// flushing the updated index when possible.
    ///
    /// # Errors
    ///
    /// Returns [`MistLogError::IoPath`] if deleting any payload fails with an error other than
    /// `NotFound`, or [`MistLogError::IoPath`] / [`MistLogError::Json`] if persisting `index.json`
    /// fails.
    pub fn remove_many(&mut self, keys: &HashSet<CacheKey>) -> Result<usize> {
        let mut removed = 0usize;
        let mut first_err: Option<MistLogError> = None;

        for key in keys {
            if self.index.entries.remove(key).is_none() {
                continue;
            }
            removed = removed.saturating_add(1);

            let bin_path = self.report_path(key);
            match fs::remove_file(&bin_path) {
                Ok(()) => {}
                Err(err) if err.kind() == ErrorKind::NotFound => {}
                Err(err) => {
                    if first_err.is_none() {
                        first_err = Some(MistLogError::io_path(&bin_path, err));
                    }
                }
            }
        }

        if removed > 0
            && let Err(err) = self.save_index()
            && first_err.is_none()
        {
            first_err = Some(err);
        }

        if let Some(err) = first_err {
            return Err(err);
        }
        Ok(removed)
    }

    /// Removes a single cached report entry and deletes its `.bin` payload if present.
    /// Returns `Ok(true)` if an index entry existed and was removed.
    ///
    /// # Errors
    ///
    /// Returns [`MistLogError::IoPath`] if deleting the payload fails with an error other than
    /// `NotFound`, or [`MistLogError::IoPath`] / [`MistLogError::Json`] if persisting `index.json`
    /// fails.
    pub fn remove(&mut self, key: &CacheKey) -> Result<bool> {
        if self.index.entries.remove(key).is_none() {
            return Ok(false);
        }

        let bin_path = self.report_path(key);
        match fs::remove_file(&bin_path) {
            Ok(()) => {}
            Err(err) if err.kind() == ErrorKind::NotFound => {}
            Err(err) => return Err(MistLogError::io_path(&bin_path, err)),
        }

        self.save_index()?;
        Ok(true)
    }

    /// Deletes all cached report payloads and resets `index.json` to an empty state.
    ///
    /// # Errors
    ///
    /// Returns [`MistLogError::IoPath`] if removing or recreating the cache directory fails, or
    /// [`MistLogError::Json`] if writing the empty index fails.
    pub fn clear(&mut self) -> Result<()> {
        if self.reports_dir.exists() {
            fs::remove_dir_all(&self.reports_dir)
                .map_err(|err| MistLogError::io_path(&self.reports_dir, err))?;
        }
        fs::create_dir_all(&self.reports_dir)
            .map_err(|err| MistLogError::io_path(&self.reports_dir, err))?;
        self.index = CacheIndex::default();
        self.save_index()
    }

    fn next_access_seq(&mut self) -> u64 {
        let seq = self.index.next_seq;
        self.index.next_seq = self.index.next_seq.saturating_add(1);
        seq
    }

    fn get_at(&mut self, key: &CacheKey, now_secs: u64) -> Result<Option<CompactReport>> {
        if !self.index.entries.contains_key(key) {
            return Ok(None);
        }

        let bin_path = self.report_path(key);
        let bytes = match fs::read(&bin_path) {
            Ok(bytes) => bytes,
            Err(err) if err.kind() == ErrorKind::NotFound => {
                self.index.entries.remove(key);
                self.save_index()?;
                return Ok(None);
            }
            Err(err) => return Err(MistLogError::io_path(&bin_path, err)),
        };

        let report: CompactReport = match postcard::from_bytes::<CompactReport>(&bytes) {
            Ok(report) if report.schema_version == CACHE_SCHEMA_VERSION => report,
            Ok(_) | Err(_) => {
                tracing::warn!(key = %key, "corrupt or stale cached report, removing");
                let _ = fs::remove_file(&bin_path);
                self.index.entries.remove(key);
                self.save_index()?;
                return Ok(None);
            }
        };

        let seq = self.next_access_seq();
        if let Some(meta) = self.index.entries.get_mut(key) {
            meta.access_seq = seq;
            meta.last_accessed_unix_secs = now_secs;
        }
        self.save_index()?;
        Ok(Some(report))
    }

    fn put_at(
        &mut self,
        key: &CacheKey,
        entry: &LogEntry,
        report: &CompactReport,
        now_secs: u64,
    ) -> Result<()> {
        let encoded =
            postcard::to_stdvec(report).map_err(|err| MistLogError::CacheCodec(err.to_string()))?;
        let payload_bytes = u64::try_from(encoded.len()).unwrap_or(u64::MAX);

        let bin_path = self.report_path(key);
        write_atomic(&bin_path, &encoded)?;

        let seq = self.next_access_seq();
        let existing = self.index.entries.get(key);
        let index_entry = CacheIndexEntry {
            key: key.clone(),
            source_path: entry.path.to_string_lossy().into_owned(),
            source_size_bytes: entry.size_bytes,
            source_modified_secs: entry.modified_unix_secs,
            payload_bytes,
            access_seq: seq,
            last_accessed_unix_secs: now_secs,
            encounter_name: report.encounter.name.clone(),
            mode: report.encounter.mode,
            success: report.encounter.success,
            duration_ms: report.encounter.duration_ms,
            wipe_hp_percent: report.encounter.wipe_hp_percent,
            dps_report_url: existing.and_then(|e| e.dps_report_url.clone()),
            wingman_imported: existing.is_some_and(|e| e.wingman_imported),
        };

        self.index.entries.insert(key.clone(), index_entry);
        self.evict_lru();
        self.save_index()
    }

    fn evict_lru(&mut self) {
        let mut total_bytes: u64 = self.index.entries.values().map(|e| e.payload_bytes).sum();

        loop {
            let over_count = self.max_entries > 0 && self.index.entries.len() > self.max_entries;
            let over_bytes = self.max_bytes > 0 && total_bytes > self.max_bytes;
            if !over_count && !over_bytes {
                break;
            }

            let victim_key = self
                .index
                .entries
                .values()
                .min_by(|a, b| {
                    a.access_seq
                        .cmp(&b.access_seq)
                        .then_with(|| a.key.as_str().cmp(b.key.as_str()))
                })
                .map(|e| e.key.clone());

            let Some(key) = victim_key else {
                break;
            };

            if let Some(removed) = self.index.entries.remove(&key) {
                total_bytes = total_bytes.saturating_sub(removed.payload_bytes);
                let _ = fs::remove_file(self.report_path(&key));
            }
        }
    }

    fn save_index(&self) -> Result<()> {
        let json = serde_json::to_vec_pretty(&self.index)?;
        write_atomic(&self.index_path, &json)
    }

    fn report_path(&self, key: &CacheKey) -> PathBuf {
        self.reports_dir.join(format!("{key}.bin"))
    }
}

fn write_atomic(target: &Path, bytes: &[u8]) -> Result<()> {
    let tmp_name = target
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("cache_file");
    let tmp_path = target.with_file_name(format!("{tmp_name}.tmp"));
    fs::write(&tmp_path, bytes).map_err(|err| MistLogError::io_path(&tmp_path, err))?;
    fs::rename(&tmp_path, target).map_err(|err| MistLogError::io_path(target, err))?;
    Ok(())
}

fn now_unix_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs())
}

#[cfg(test)]
mod tests {
    use tempfile::tempdir;

    use super::*;
    use crate::log_index::LogFormat;
    use crate::model::{EncounterMeta, TimelineData};

    fn sample_entry(name: &str) -> LogEntry {
        LogEntry {
            path: PathBuf::from(format!("/logs/{name}.zevtc")),
            boss_folder: Some("Boss".to_owned()),
            timestamp: None,
            modified_unix_secs: 1000,
            size_bytes: 5000,
            format: LogFormat::Zevtc,
        }
    }

    fn sample_report(name: &str, pad_len: usize) -> CompactReport {
        CompactReport {
            schema_version: CACHE_SCHEMA_VERSION,
            encounter: EncounterMeta {
                name: name.to_owned(),
                trigger_id: 1,
                ei_log_id: 100,
                mode: EncounterMode::Normal,
                success: true,
                targetless: false,
                duration_ms: 120_000,
                wipe_hp_percent: None,
                primary_target_name: Some(name.to_owned()),
                time_start_std: "2026-12-25 20:00:00 +01:00".to_owned(),
                arc_version: "EVTC20261201".to_owned(),
                ei_version: "3.34.1.0".to_owned(),
                recorded_by: "Tester".to_owned(),
            },
            players: Vec::new(),
            phases: Vec::new(),
            mechanics: Vec::new(),
            deaths: Vec::new(),
            downs: Vec::new(),
            got_ups: Vec::new(),
            timeline: TimelineData {
                duration_ms: 120_000,
                squad_target_dmg_1s: vec![42; pad_len],
                player_target_dmg_1s: Vec::new(),
                boss_hp_percents: vec![(0, 100.0), (120_000, 0.0)],
            },
        }
    }

    #[test]
    fn cache_key_from_str_rejects_invalid_and_traversal_inputs() {
        let valid = "0123456789abcdef".repeat(4);
        assert_eq!(CacheKey::from_str(&valid).unwrap().as_str(), valid);
        assert!(CacheKey::try_from(valid.clone()).is_ok());

        for bad in [
            "../target",
            "../../etc/passwd",
            "",
            &"A".repeat(64),
            &"a".repeat(63),
            &"a".repeat(65),
            &format!("{}g", "a".repeat(63)),
        ] {
            assert!(
                matches!(CacheKey::from_str(bad), Err(MistLogError::CacheCodec(_))),
                "expected invalid key error for {bad:?}"
            );
        }
    }

    #[test]
    fn public_put_and_get_preserve_lru_order_within_same_second() {
        let dir = tempdir().unwrap();
        let mut cache = ReportCache::open(dir.path().to_path_buf(), 2, 10).unwrap();

        let mut candidates: Vec<(CacheKey, LogEntry)> = ["a", "b", "c"]
            .into_iter()
            .map(|name| {
                let e = sample_entry(name);
                (CacheKey::from_log_entry(&e), e)
            })
            .collect();
        // Sort descending so the 3rd inserted key has the smallest hex digest.
        candidates.sort_by(|(ka, _), (kb, _)| kb.as_str().cmp(ka.as_str()));

        let (k1, e1) = &candidates[0];
        let (k2, e2) = &candidates[1];
        let (k3, e3) = &candidates[2];

        cache.put(k1, e1, &sample_report("First", 1)).unwrap();
        cache.put(k2, e2, &sample_report("Second", 1)).unwrap();
        assert!(cache.get(k1).unwrap().is_some());
        cache.put(k3, e3, &sample_report("Third", 1)).unwrap();

        assert!(
            cache.get(k1).unwrap().is_some(),
            "recently read entry must survive"
        );
        assert!(
            cache.get(k2).unwrap().is_none(),
            "LRU entry must be evicted"
        );
        assert!(
            cache.get(k3).unwrap().is_some(),
            "newly inserted entry must not self-evict"
        );
    }

    #[test]
    fn postcard_round_trip_and_export_link_persistence() {
        let dir = tempdir().unwrap();
        let entry = sample_entry("vg");
        let key = CacheKey::from_log_entry(&entry);
        let report = sample_report("Vale Guardian", 10);

        {
            let mut cache = ReportCache::open(dir.path().to_path_buf(), 10, 10).unwrap();
            cache.put_at(&key, &entry, &report, 100).unwrap();
            cache
                .set_export_links(
                    &key,
                    Some("https://dps.report/abcd-1234".to_owned()),
                    Some(true),
                )
                .unwrap();
        }

        let mut reopened = ReportCache::open(dir.path().to_path_buf(), 10, 10).unwrap();
        let loaded = reopened.get_at(&key, 200).unwrap().unwrap();
        assert_eq!(loaded, report);

        let listed = reopened.list_entries();
        assert_eq!(listed.len(), 1);
        assert_eq!(
            listed[0].dps_report_url.as_deref(),
            Some("https://dps.report/abcd-1234")
        );
        assert!(listed[0].wingman_imported);
    }

    #[test]
    fn evicts_least_recently_used_entry_when_over_count_cap() {
        let dir = tempdir().unwrap();
        let mut cache = ReportCache::open(dir.path().to_path_buf(), 2, 10).unwrap();

        let e1 = sample_entry("a");
        let e2 = sample_entry("b");
        let e3 = sample_entry("c");
        let k1 = CacheKey::from_log_entry(&e1);
        let k2 = CacheKey::from_log_entry(&e2);
        let k3 = CacheKey::from_log_entry(&e3);

        cache.put_at(&k1, &e1, &sample_report("A", 1), 10).unwrap();
        cache.put_at(&k2, &e2, &sample_report("B", 1), 20).unwrap();
        assert!(cache.get_at(&k1, 30).unwrap().is_some());
        cache.put_at(&k3, &e3, &sample_report("C", 1), 40).unwrap();

        assert!(cache.get_at(&k1, 50).unwrap().is_some());
        assert!(cache.get_at(&k2, 50).unwrap().is_none());
        assert!(cache.get_at(&k3, 50).unwrap().is_some());
    }

    #[test]
    fn evicts_entries_when_over_byte_cap() {
        let dir = tempdir().unwrap();
        let mut cache = ReportCache::open(dir.path().to_path_buf(), 100, 1).unwrap();
        cache.max_bytes = 500;

        let e1 = sample_entry("big1");
        let e2 = sample_entry("big2");
        let k1 = CacheKey::from_log_entry(&e1);
        let k2 = CacheKey::from_log_entry(&e2);

        cache
            .put_at(&k1, &e1, &sample_report("Big1", 300), 10)
            .unwrap();
        cache
            .put_at(&k2, &e2, &sample_report("Big2", 300), 20)
            .unwrap();

        assert!(cache.get_at(&k1, 30).unwrap().is_none());
        assert!(cache.get_at(&k2, 30).unwrap().is_some());
    }

    #[test]
    fn resets_cache_on_schema_version_mismatch() {
        let dir = tempdir().unwrap();
        let reports_dir = dir.path().join(REPORTS_DIR_NAME);
        fs::create_dir_all(&reports_dir).unwrap();
        let stale_bin = reports_dir.join("stale.bin");
        fs::write(&stale_bin, b"old-bytes").unwrap();
        fs::write(
            dir.path().join(INDEX_FILE_NAME),
            r#"{ "schema_version": 999, "entries": {} }"#,
        )
        .unwrap();

        let cache = ReportCache::open(dir.path().to_path_buf(), 10, 10).unwrap();
        assert_eq!(cache.list_entries(), [] as [&CacheIndexEntry; 0]);
        assert!(!stale_bin.exists());
    }

    #[test]
    fn corrupt_bin_returns_none_and_prunes_index_entry() {
        let dir = tempdir().unwrap();
        let mut cache = ReportCache::open(dir.path().to_path_buf(), 10, 10).unwrap();
        let entry = sample_entry("corrupt");
        let key = CacheKey::from_log_entry(&entry);

        cache
            .put_at(&key, &entry, &sample_report("Corrupt", 5), 10)
            .unwrap();
        fs::write(cache.report_path(&key), b"not-valid-postcard").unwrap();

        assert!(cache.get_at(&key, 20).unwrap().is_none());
        assert_eq!(cache.list_entries(), [] as [&CacheIndexEntry; 0]);
    }

    #[test]
    fn remove_deletes_payload_and_persists_index() {
        let dir = tempdir().unwrap();
        let mut cache = ReportCache::open(dir.path().to_path_buf(), 10, 10).unwrap();
        let entry = sample_entry("removable");
        let key = CacheKey::from_log_entry(&entry);

        cache
            .put_at(&key, &entry, &sample_report("Removable", 5), 10)
            .unwrap();
        let bin_path = cache.report_path(&key);
        assert!(bin_path.exists());

        assert!(cache.remove(&key).unwrap());
        assert!(!bin_path.exists());
        assert!(!cache.remove(&key).unwrap());

        let reopened = ReportCache::open(dir.path().to_path_buf(), 10, 10).unwrap();
        assert_eq!(reopened.list_entries(), [] as [&CacheIndexEntry; 0]);
    }

    #[test]
    fn remove_many_deletes_matching_payloads_and_keeps_others() {
        let dir = tempdir().unwrap();
        let mut cache = ReportCache::open(dir.path().to_path_buf(), 10, 10).unwrap();
        let e1 = sample_entry("one");
        let e2 = sample_entry("two");
        let e3 = sample_entry("three");
        let k1 = CacheKey::from_log_entry(&e1);
        let k2 = CacheKey::from_log_entry(&e2);
        let k3 = CacheKey::from_log_entry(&e3);
        let missing = CacheKey::from_parts("missing", 1, 1);

        cache
            .put_at(&k1, &e1, &sample_report("One", 1), 10)
            .unwrap();
        cache
            .put_at(&k2, &e2, &sample_report("Two", 2), 20)
            .unwrap();
        cache
            .put_at(&k3, &e3, &sample_report("Three", 3), 30)
            .unwrap();

        let keys = HashSet::from([k1.clone(), k3.clone(), missing]);
        assert_eq!(cache.remove_many(&keys).unwrap(), 2);
        assert!(!cache.report_path(&k1).exists());
        assert!(cache.report_path(&k2).exists());
        assert!(!cache.report_path(&k3).exists());

        let reopened = ReportCache::open(dir.path().to_path_buf(), 10, 10).unwrap();
        assert_eq!(reopened.list_entries().len(), 1);
        assert_eq!(reopened.list_entries()[0].key, k2);
    }
}
