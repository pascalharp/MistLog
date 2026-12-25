use std::collections::HashMap;
use std::fmt::Write as _;
use std::fs;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::error::{MistLogError, Result};
use crate::log_index::LogEntry;
use crate::model::{CACHE_SCHEMA_VERSION, CompactReport, EncounterMode};

const INDEX_FILE_NAME: &str = "index.json";
const REPORTS_DIR_NAME: &str = "reports";

#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct CacheKey(String);

impl CacheKey {
    /// Computes a deterministic SHA256 hex key from source path, file size, and mtime.
    pub fn from_parts(source_id: &str, size_bytes: u64, modified_unix_secs: u64) -> Self {
        let mut hasher = Sha256::new();
        hasher.update(source_id.as_bytes());
        hasher.update([0]);
        hasher.update(size_bytes.to_le_bytes());
        hasher.update(modified_unix_secs.to_le_bytes());

        let mut hex = String::with_capacity(64);
        for byte in hasher.finalize() {
            let _ = write!(hex, "{byte:02x}");
        }
        Self(hex)
    }

    pub fn from_log_entry(entry: &LogEntry) -> Self {
        let source_id = entry.path.to_string_lossy();
        Self::from_parts(&source_id, entry.size_bytes, entry.modified_unix_secs)
    }

    pub fn from_raw(key: String) -> Self {
        Self(key)
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CacheIndexEntry {
    pub key: String,
    pub source_path: String,
    pub source_size_bytes: u64,
    pub source_modified_secs: u64,
    pub payload_bytes: u64,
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
    entries: HashMap<String, CacheIndexEntry>,
}

impl Default for CacheIndex {
    fn default() -> Self {
        Self {
            schema_version: CACHE_SCHEMA_VERSION,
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
    pub fn open(cache_dir: PathBuf, max_entries: usize, max_mb: u64) -> Result<Self> {
        let reports_dir = cache_dir.join(REPORTS_DIR_NAME);
        let index_path = cache_dir.join(INDEX_FILE_NAME);
        fs::create_dir_all(&reports_dir)?;

        let mut cache = Self {
            cache_dir,
            reports_dir,
            index_path,
            max_entries,
            max_bytes: max_mb.saturating_mul(1024 * 1024),
            index: CacheIndex::default(),
        };

        if let Ok(content) = fs::read_to_string(&cache.index_path) {
            match serde_json::from_str::<CacheIndex>(&content) {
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
            }
        }

        Ok(cache)
    }

    pub fn cache_dir(&self) -> &Path {
        &self.cache_dir
    }

    pub fn get(&mut self, key: &CacheKey) -> Result<Option<CompactReport>> {
        self.get_at(key, now_unix_secs())
    }

    pub fn put(&mut self, key: &CacheKey, entry: &LogEntry, report: &CompactReport) -> Result<()> {
        self.put_at(key, entry, report, now_unix_secs())
    }

    pub fn set_export_links(
        &mut self,
        key: &CacheKey,
        dps_report_url: Option<String>,
        wingman_imported: Option<bool>,
    ) -> Result<()> {
        let Some(meta) = self.index.entries.get_mut(key.as_str()) else {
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
            b.last_accessed_unix_secs
                .cmp(&a.last_accessed_unix_secs)
                .then_with(|| a.key.cmp(&b.key))
        });
        items
    }

    pub fn clear(&mut self) -> Result<()> {
        if self.reports_dir.exists() {
            fs::remove_dir_all(&self.reports_dir)?;
        }
        fs::create_dir_all(&self.reports_dir)?;
        self.index = CacheIndex::default();
        self.save_index()
    }

    fn get_at(&mut self, key: &CacheKey, now_secs: u64) -> Result<Option<CompactReport>> {
        if !self.index.entries.contains_key(key.as_str()) {
            return Ok(None);
        }

        let bin_path = self.report_path(key.as_str());
        let Ok(bytes) = fs::read(&bin_path) else {
            self.index.entries.remove(key.as_str());
            self.save_index()?;
            return Ok(None);
        };

        let report: CompactReport = match postcard::from_bytes::<CompactReport>(&bytes) {
            Ok(report) if report.schema_version == CACHE_SCHEMA_VERSION => report,
            Ok(_) | Err(_) => {
                tracing::warn!(
                    key = key.as_str(),
                    "corrupt or stale cached report, removing"
                );
                let _ = fs::remove_file(&bin_path);
                self.index.entries.remove(key.as_str());
                self.save_index()?;
                return Ok(None);
            }
        };

        if let Some(meta) = self.index.entries.get_mut(key.as_str()) {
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

        let bin_path = self.report_path(key.as_str());
        write_atomic(&bin_path, &encoded)?;

        let existing = self.index.entries.get(key.as_str());
        let index_entry = CacheIndexEntry {
            key: key.as_str().to_owned(),
            source_path: entry.path.to_string_lossy().into_owned(),
            source_size_bytes: entry.size_bytes,
            source_modified_secs: entry.modified_unix_secs,
            payload_bytes,
            last_accessed_unix_secs: now_secs,
            encounter_name: report.encounter.name.clone(),
            mode: report.encounter.mode,
            success: report.encounter.success,
            duration_ms: report.encounter.duration_ms,
            wipe_hp_percent: report.encounter.wipe_hp_percent,
            dps_report_url: existing.and_then(|e| e.dps_report_url.clone()),
            wingman_imported: existing.is_some_and(|e| e.wingman_imported),
        };

        self.index
            .entries
            .insert(key.as_str().to_owned(), index_entry);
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
                    a.last_accessed_unix_secs
                        .cmp(&b.last_accessed_unix_secs)
                        .then_with(|| a.key.cmp(&b.key))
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

    fn report_path(&self, key: &str) -> PathBuf {
        self.reports_dir.join(format!("{key}.bin"))
    }
}

fn write_atomic(target: &Path, bytes: &[u8]) -> Result<()> {
    let tmp_name = target
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("cache_file");
    let tmp_path = target.with_file_name(format!("{tmp_name}.tmp"));
    fs::write(&tmp_path, bytes)?;
    fs::rename(&tmp_path, target)?;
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
            timeline: TimelineData {
                duration_ms: 120_000,
                squad_target_dmg_1s: vec![42; pad_len],
                player_target_dmg_1s: Vec::new(),
                boss_hp_percents: vec![(0, 100.0), (120_000, 0.0)],
            },
        }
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
        // Touch k1 so k2 becomes the least recently used entry.
        assert!(cache.get_at(&k1, 30).unwrap().is_some());
        cache.put_at(&k3, &e3, &sample_report("C", 1), 40).unwrap();

        assert!(cache.get_at(&k1, 50).unwrap().is_some());
        assert!(cache.get_at(&k2, 50).unwrap().is_none());
        assert!(cache.get_at(&k3, 50).unwrap().is_some());
    }

    #[test]
    fn evicts_entries_when_over_byte_cap() {
        let dir = tempdir().unwrap();
        // Use a tiny explicit byte cap directly on the struct for deterministic eviction testing.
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
        fs::write(cache.report_path(key.as_str()), b"not-valid-postcard").unwrap();

        assert!(cache.get_at(&key, 20).unwrap().is_none());
        assert_eq!(cache.list_entries(), [] as [&CacheIndexEntry; 0]);
    }
}
