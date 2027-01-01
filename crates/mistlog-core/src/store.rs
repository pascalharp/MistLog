use std::collections::{HashMap, HashSet};
use std::fs;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};
use std::sync::mpsc;
use std::thread::{self, JoinHandle};

use rusqlite::ffi::ErrorCode;
use rusqlite::{Connection, OpenFlags, OptionalExtension, Transaction, params};
use tokio::sync::oneshot;

use crate::archive::{
    ArchiveEntry, ArchiveFilter, CachedOutcome, CleanupFailure, CleanupPlan, CleanupReport,
    CleanupTarget, RescanStats, compute_approx_duration_secs, sort_entries_newest_first,
    validate_cleanup_target,
};
use crate::config::AppConfig;
use crate::error::{MistLogError, Result};
use crate::evtc_header::{EncounterCategory, read_evtc_header, resolve_encounter_display};
use crate::key::CacheKey;
use crate::log_index::{
    LogEntry, LogFormat, LogTimestamp, build_log_entry, resolve_rel_path, scan_logs_dir,
};
use crate::model::{CACHE_SCHEMA_VERSION, CompactReport, EncounterMode};

const DB_SCHEMA_VERSION: i64 = 5;
const HTML_DIR_NAME: &str = "html";
const HTML_SCRIPTS_DIR_NAME: &str = "scripts";
const META_NEXT_ACCESS_SEQ: &str = "next_access_seq";

const SCHEMA_SQL: &str = "
CREATE TABLE IF NOT EXISTS meta (
    key TEXT PRIMARY KEY,
    int_val INTEGER NOT NULL
);

INSERT OR IGNORE INTO meta (key, int_val) VALUES ('next_access_seq', 1);

CREATE TABLE IF NOT EXISTS logs (
    key TEXT PRIMARY KEY,
    rel_path TEXT NOT NULL UNIQUE,
    boss_folder TEXT,
    ts_year INTEGER,
    ts_month INTEGER,
    ts_day INTEGER,
    ts_hour INTEGER,
    ts_minute INTEGER,
    ts_second INTEGER,
    modified_unix_secs INTEGER NOT NULL,
    size_bytes INTEGER NOT NULL,
    format TEXT NOT NULL,
    evtc_date TEXT,
    revision INTEGER,
    species_id INTEGER,
    boss_name TEXT NOT NULL,
    category TEXT NOT NULL,
    approx_duration_secs INTEGER,
    pinned INTEGER NOT NULL DEFAULT 0,
    dps_report_url TEXT,
    wingman_imported INTEGER NOT NULL DEFAULT 0,
    wingman_url TEXT,
    parse_error TEXT,
    outcome_name TEXT,
    outcome_mode TEXT,
    outcome_success INTEGER,
    outcome_duration_ms INTEGER,
    outcome_wipe_hp REAL,
    outcome_wipe_phase TEXT,
    recorded_by TEXT,
    recorded_account TEXT,
    report_schema_version INTEGER,
    report_blob BLOB,
    report_bytes INTEGER NOT NULL DEFAULT 0,
    report_access_seq INTEGER NOT NULL DEFAULT 0,
    html_cached INTEGER NOT NULL DEFAULT 0,
    html_bytes INTEGER NOT NULL DEFAULT 0,
    html_access_seq INTEGER NOT NULL DEFAULT 0
);

CREATE TABLE IF NOT EXISTS log_players (
    log_key TEXT NOT NULL REFERENCES logs(key) ON DELETE CASCADE,
    player_index INTEGER NOT NULL,
    account TEXT NOT NULL,
    character_name TEXT NOT NULL,
    profession TEXT NOT NULL,
    subgroup INTEGER NOT NULL,
    target_dps INTEGER NOT NULL,
    all_dps INTEGER NOT NULL,
    target_breakbar REAL NOT NULL,
    PRIMARY KEY (log_key, player_index)
);

CREATE INDEX IF NOT EXISTS idx_logs_report_lru
    ON logs (report_access_seq)
    WHERE report_blob IS NOT NULL;

CREATE INDEX IF NOT EXISTS idx_logs_html_lru
    ON logs (html_access_seq)
    WHERE html_cached = 1;

CREATE INDEX IF NOT EXISTS idx_log_players_account
    ON log_players (account COLLATE NOCASE);

CREATE INDEX IF NOT EXISTS idx_log_players_character
    ON log_players (character_name COLLATE NOCASE);

CREATE INDEX IF NOT EXISTS idx_log_players_profession
    ON log_players (profession COLLATE NOCASE);
";

/// Retention limits for cached `CompactReport` blobs and offline HTML reports.
/// Setting a cap to `0` disables eviction for that dimension.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct StoreLimits {
    pub report_max_entries: usize,
    pub report_max_bytes: u64,
    pub html_max_bytes: u64,
}

impl StoreLimits {
    pub fn from_config(config: &AppConfig) -> Self {
        Self {
            report_max_entries: config.cache_max_entries,
            report_max_bytes: config.cache_max_mb.saturating_mul(1024 * 1024),
            html_max_bytes: config.html_cache_max_mb.saturating_mul(1024 * 1024),
        }
    }
}

/// Summary counters returned by [`MistLogStore::stats`] and [`MistLogStore::snapshot`].
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct StoreStats {
    pub total_logs: usize,
    pub total_archive_bytes: u64,
    pub report_cache_count: usize,
    pub report_cache_bytes: u64,
    pub html_cache_count: usize,
    pub html_cache_bytes: u64,
}

/// Point-in-time read model published from the dedicated DB worker into `UiSnapshot`.
#[derive(Debug, Clone, Default)]
pub struct StoreSnapshot {
    pub entries: Vec<ArchiveEntry>,
    pub stats: StoreStats,
    pub html_cached_paths: HashMap<CacheKey, PathBuf>,
}

/// Hybrid embedded SQLite store (`mistlog.db` in WAL mode) paired with on-disk `cache/html/`.
///
/// ```
/// use mistlog_core::{MistLogStore, StoreLimits};
///
/// let dir = tempfile::tempdir()?;
/// let limits = StoreLimits {
///     report_max_entries: 50,
///     report_max_bytes: 32 * 1024 * 1024,
///     html_max_bytes: 100 * 1024 * 1024,
/// };
/// let store = MistLogStore::open(dir.path().join("mistlog.db"), &dir.path().join("cache"), limits)?;
/// assert_eq!(store.stats()?.total_logs, 0);
/// # Ok::<(), Box<dyn std::error::Error>>(())
/// ```
pub struct MistLogStore {
    conn: Connection,
    db_path: Option<PathBuf>,
    html_dir: PathBuf,
    scripts_dir: PathBuf,
    limits: StoreLimits,
}

impl MistLogStore {
    /// Opens or creates a WAL-mode SQLite database at `db_path` with offline HTML storage under
    /// `cache_root/html/`. If the existing database is corrupt, it is quarantined to
    /// `<db_path>.corrupt` and a fresh database is initialized.
    ///
    /// # Errors
    ///
    /// Returns [`MistLogError::IoPath`] if required directories cannot be created, or
    /// [`MistLogError::Sqlite`] if opening or initializing the fresh database fails.
    pub fn open(db_path: PathBuf, cache_root: &Path, limits: StoreLimits) -> Result<Self> {
        if let Some(parent) = db_path.parent()
            && !parent.as_os_str().is_empty()
        {
            fs::create_dir_all(parent).map_err(|err| MistLogError::io_path(parent, err))?;
        }
        let (html_dir, scripts_dir) = ensure_html_dirs(cache_root)?;

        let conn = match open_and_init_file(&db_path) {
            Ok(conn) => conn,
            Err(err) if is_corruption_error(&err) => {
                tracing::warn!(
                    path = %db_path.display(),
                    error = %err,
                    "SQLite database is corrupt; quarantining and initializing fresh store"
                );
                quarantine_corrupt_db(&db_path);
                open_and_init_file(&db_path)?
            }
            Err(err) => return Err(err),
        };

        let mut store = Self {
            conn,
            db_path: Some(db_path),
            html_dir,
            scripts_dir,
            limits,
        };
        store.invalidate_stale_report_blobs()?;
        Ok(store)
    }

    /// Opens an ephemeral in-memory database backed by `cache_root/html/`.
    ///
    /// # Errors
    ///
    /// Returns [`MistLogError::IoPath`] if HTML cache directories cannot be created, or
    /// [`MistLogError::Sqlite`] if schema initialization fails.
    pub fn open_in_memory(cache_root: &Path, limits: StoreLimits) -> Result<Self> {
        let (html_dir, scripts_dir) = ensure_html_dirs(cache_root)?;
        let conn = Connection::open_in_memory()?;
        conn.execute_batch("PRAGMA foreign_keys = ON;")?;
        apply_migrations(&conn)?;
        Ok(Self {
            conn,
            db_path: None,
            html_dir,
            scripts_dir,
            limits,
        })
    }

    pub fn db_path(&self) -> Option<&Path> {
        self.db_path.as_deref()
    }

    pub fn html_dir(&self) -> &Path {
        &self.html_dir
    }

    pub fn scripts_dir(&self) -> &Path {
        &self.scripts_dir
    }

    pub fn limits(&self) -> StoreLimits {
        self.limits
    }

    /// Runs SQLite's lightweight planner optimization before shutdown.
    ///
    /// # Errors
    ///
    /// Returns [`MistLogError::Sqlite`] if `PRAGMA optimize` fails.
    pub fn optimize(&self) -> Result<()> {
        self.conn.execute_batch("PRAGMA optimize;")?;
        Ok(())
    }

    /// Updates cache retention limits and immediately trims excess report blobs and HTML files.
    ///
    /// # Errors
    ///
    /// Returns [`MistLogError::Sqlite`] if eviction queries fail.
    pub fn update_limits(&mut self, limits: StoreLimits) -> Result<()> {
        self.limits = limits;
        let tx = self.conn.transaction()?;
        evict_reports_tx(&tx, self.limits, None)?;
        let evicted_html = evict_html_tx(&tx, self.limits.html_max_bytes, None)?;
        tx.commit()?;
        remove_html_files(&self.html_dir, &evicted_html);
        Ok(())
    }

    /// Incrementally scans `logs_dir`, reusing unchanged `key` rows without reopening files,
    /// preserving `pinned` / `dps_report_url` / `wingman_imported` on same-`rel_path` updates,
    /// and pruning rows whose source files are no longer on disk.
    ///
    /// # Errors
    ///
    /// Returns [`MistLogError::LogsDirNotFound`] if `logs_dir` does not exist, or
    /// [`MistLogError::Sqlite`] if database updates fail.
    pub fn rescan(&mut self, logs_dir: &Path) -> Result<RescanStats> {
        let scanned = scan_logs_dir(logs_dir)?;

        let mut existing_by_key: HashMap<String, String> = HashMap::new();
        let mut existing_by_rel: HashMap<String, CarryOverMeta> = HashMap::new();
        {
            let mut stmt = self.conn.prepare_cached(
                "SELECT key, rel_path, pinned, dps_report_url, wingman_imported, wingman_url FROM logs",
            )?;
            let rows = stmt.query_map([], |row| {
                let key: String = row.get(0)?;
                let rel_path: String = row.get(1)?;
                let pinned = row.get::<_, i64>(2)? != 0;
                let dps_report_url: Option<String> = row.get(3)?;
                let wingman_imported = row.get::<_, i64>(4)? != 0;
                let wingman_url: Option<String> = row.get(5)?;
                Ok((
                    key,
                    rel_path,
                    CarryOverMeta {
                        pinned,
                        dps_report_url,
                        wingman_imported,
                        wingman_url,
                    },
                ))
            })?;
            for row in rows {
                let (key, rel_path, carry) = row?;
                existing_by_key.insert(key, rel_path.clone());
                existing_by_rel.insert(rel_path, carry);
            }
        }

        let mut stats = RescanStats::default();
        let mut seen_keys = HashSet::with_capacity(scanned.len());
        let mut orphaned_html_keys = Vec::new();
        let tx = self.conn.transaction()?;

        for log in scanned {
            let key = CacheKey::from_log_entry(&log);
            let key_str = key.as_str().to_owned();
            seen_keys.insert(key_str.clone());

            if existing_by_key.contains_key(&key_str) {
                stats.reused_cached = stats.reused_cached.saturating_add(1);
                continue;
            }

            let carry = existing_by_rel.remove(&log.rel_path).unwrap_or_default();
            // Remove any stale row at the same rel_path with a different key.
            let stale_keys = collect_keys_for_rel_path(&tx, &log.rel_path, &key_str)?;
            for stale in stale_keys {
                orphaned_html_keys.push(stale.clone());
                tx.execute("DELETE FROM logs WHERE key = ?1", params![stale])?;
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

            insert_indexed_log_tx(&tx, &key, &log, header.as_ref(), &carry)?;
            stats.indexed_new = stats.indexed_new.saturating_add(1);
        }

        for old_key in existing_by_key.keys() {
            if !seen_keys.contains(old_key) {
                let html_cached: i64 = tx
                    .query_row(
                        "SELECT html_cached FROM logs WHERE key = ?1",
                        params![old_key],
                        |row| row.get(0),
                    )
                    .optional()?
                    .unwrap_or(0);
                if html_cached != 0 {
                    orphaned_html_keys.push(old_key.clone());
                }
                tx.execute("DELETE FROM logs WHERE key = ?1", params![old_key])?;
                stats.pruned_missing = stats.pruned_missing.saturating_add(1);
            }
        }

        stats.total_entries = seen_keys.len();
        tx.commit()?;
        remove_html_files(&self.html_dir, &orphaned_html_keys);
        Ok(stats)
    }

    /// Indexes or refreshes a single combat log beneath `logs_dir`.
    /// Preserves `pinned`, `dps_report_url`, and `wingman_imported` if the same `rel_path` is
    /// updated in place.
    ///
    /// # Errors
    ///
    /// Returns [`MistLogError::IoPath`] on unexpected filesystem errors or
    /// [`MistLogError::Sqlite`] if database updates fail.
    pub fn index_single_file(
        &mut self,
        logs_dir: &Path,
        path: &Path,
    ) -> Result<Option<ArchiveEntry>> {
        let Some(log) = build_log_entry(logs_dir, path)? else {
            return Ok(None);
        };

        let key = CacheKey::from_log_entry(&log);
        if let Some(existing) = self.get_entry(logs_dir, &key)? {
            return Ok(Some(existing));
        }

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

        let mut orphaned_html_keys = Vec::new();
        let tx = self.conn.transaction()?;
        let carry = read_carry_over_by_rel_path(&tx, &log.rel_path)?;
        let stale_keys = collect_keys_for_rel_path(&tx, &log.rel_path, key.as_str())?;
        for stale in stale_keys {
            orphaned_html_keys.push(stale.clone());
            tx.execute("DELETE FROM logs WHERE key = ?1", params![stale])?;
        }
        insert_indexed_log_tx(&tx, &key, &log, header.as_ref(), &carry)?;
        tx.commit()?;
        remove_html_files(&self.html_dir, &orphaned_html_keys);

        self.get_entry(logs_dir, &key)
    }

    /// Returns all indexed logs sorted newest-first, resolving each stored `rel_path` against
    /// `logs_dir` (or leaving `rel_path` as-is when `logs_dir` is `None`).
    ///
    /// # Errors
    ///
    /// Returns [`MistLogError::Sqlite`] if querying `logs` fails.
    pub fn entries(&self, logs_dir: Option<&Path>) -> Result<Vec<ArchiveEntry>> {
        let mut stmt = self.conn.prepare_cached(
            "SELECT
                key, rel_path, boss_folder,
                ts_year, ts_month, ts_day, ts_hour, ts_minute, ts_second,
                modified_unix_secs, size_bytes, format,
                evtc_date, revision, species_id, boss_name, category, approx_duration_secs,
                pinned, dps_report_url, wingman_imported, wingman_url,
                outcome_name, outcome_mode, outcome_success, outcome_duration_ms, outcome_wipe_hp,
                outcome_wipe_phase, parse_error
             FROM logs",
        )?;

        let rows = stmt.query_map([], |row| row_to_archive_entry(row, logs_dir))?;
        let mut out = Vec::new();
        for row in rows {
            out.push(row?);
        }
        sort_entries_newest_first(&mut out);
        Ok(out)
    }

    /// Looks up a single indexed log by `key`, resolving its `rel_path` against `logs_dir`.
    ///
    /// # Errors
    ///
    /// Returns [`MistLogError::Sqlite`] if querying `logs` fails.
    pub fn get_entry(&self, logs_dir: &Path, key: &CacheKey) -> Result<Option<ArchiveEntry>> {
        let mut stmt = self.conn.prepare_cached(
            "SELECT
                key, rel_path, boss_folder,
                ts_year, ts_month, ts_day, ts_hour, ts_minute, ts_second,
                modified_unix_secs, size_bytes, format,
                evtc_date, revision, species_id, boss_name, category, approx_duration_secs,
                pinned, dps_report_url, wingman_imported, wingman_url,
                outcome_name, outcome_mode, outcome_success, outcome_duration_ms, outcome_wipe_hp,
                outcome_wipe_phase, parse_error
             FROM logs
             WHERE key = ?1",
        )?;

        stmt.query_row(params![key.as_str()], |row| {
            row_to_archive_entry(row, Some(logs_dir))
        })
        .optional()
        .map_err(MistLogError::from)
    }

    /// Returns aggregate counts and byte totals for logs, cached reports, and cached HTML files.
    ///
    /// # Errors
    ///
    /// Returns [`MistLogError::Sqlite`] if the aggregation query fails.
    pub fn stats(&self) -> Result<StoreStats> {
        let mut stmt = self.conn.prepare_cached(
            "SELECT
                COUNT(*),
                COALESCE(SUM(size_bytes), 0),
                COALESCE(SUM(CASE WHEN report_blob IS NOT NULL THEN 1 ELSE 0 END), 0),
                COALESCE(SUM(CASE WHEN report_blob IS NOT NULL THEN report_bytes ELSE 0 END), 0),
                COALESCE(SUM(CASE WHEN html_cached = 1 THEN 1 ELSE 0 END), 0),
                COALESCE(SUM(CASE WHEN html_cached = 1 THEN html_bytes ELSE 0 END), 0)
             FROM logs",
        )?;

        stmt.query_row([], |row| {
            Ok(StoreStats {
                total_logs: i64_to_usize(row.get(0)?),
                total_archive_bytes: i64_to_u64(row.get(1)?),
                report_cache_count: i64_to_usize(row.get(2)?),
                report_cache_bytes: i64_to_u64(row.get(3)?),
                html_cache_count: i64_to_usize(row.get(4)?),
                html_cache_bytes: i64_to_u64(row.get(5)?),
            })
        })
        .map_err(MistLogError::from)
    }

    /// Builds a full [`StoreSnapshot`] for publishing into `mistlog-addon`'s `UiSnapshot`.
    ///
    /// # Errors
    ///
    /// Returns [`MistLogError::Sqlite`] if reading entries, stats, or HTML paths fails.
    pub fn snapshot(&self, logs_dir: Option<&Path>) -> Result<StoreSnapshot> {
        Ok(StoreSnapshot {
            entries: self.entries(logs_dir)?,
            stats: self.stats()?,
            html_cached_paths: self.cached_html_paths()?,
        })
    }

    /// Sets or clears the pin protection flag on `key`.
    ///
    /// # Errors
    ///
    /// Returns [`MistLogError::Sqlite`] if the update fails.
    pub fn set_pinned(&mut self, key: &CacheKey, pinned: bool) -> Result<bool> {
        let changed = self.conn.execute(
            "UPDATE logs SET pinned = ?1 WHERE key = ?2",
            params![i64::from(pinned), key.as_str()],
        )?;
        Ok(changed > 0)
    }

    /// Persists or clears the `dps.report` permalink for `key`.
    ///
    /// # Errors
    ///
    /// Returns [`MistLogError::Sqlite`] if the update fails.
    pub fn set_dps_report_url(&mut self, key: &CacheKey, url: Option<&str>) -> Result<bool> {
        let changed = self.conn.execute(
            "UPDATE logs SET dps_report_url = ?1 WHERE key = ?2",
            params![url, key.as_str()],
        )?;
        Ok(changed > 0)
    }

    /// Persists whether `key` has been queued/imported to `gw2wingman`.
    ///
    /// # Errors
    ///
    /// Returns [`MistLogError::Sqlite`] if the update fails.
    pub fn set_wingman_imported(&mut self, key: &CacheKey, imported: bool) -> Result<bool> {
        let changed = self.conn.execute(
            "UPDATE logs SET wingman_imported = ?1 WHERE key = ?2",
            params![i64::from(imported), key.as_str()],
        )?;
        Ok(changed > 0)
    }

    /// Persists the GW2 Wingman upload flag and optional permalink for `key`.
    /// When `url` is `None`, any previously stored `wingman_url` is preserved.
    ///
    /// # Errors
    ///
    /// Returns [`MistLogError::Sqlite`] if the update fails.
    pub fn set_wingman_result(
        &mut self,
        key: &CacheKey,
        imported: bool,
        url: Option<&str>,
    ) -> Result<bool> {
        let changed = self.conn.execute(
            "UPDATE logs
             SET wingman_imported = ?1,
                 wingman_url = COALESCE(?2, wingman_url)
             WHERE key = ?3",
            params![i64::from(imported), url, key.as_str()],
        )?;
        Ok(changed > 0)
    }

    /// Resolves the recorder's GW2 account name (`Account.1234`), preferring the stored
    /// `logs.recorded_account` value for `key`, then joining `logs.recorded_by` with
    /// `log_players.character_name`, and finally falling back to the most recent non-empty
    /// recorder account in the database when `key` itself is unparsed or filtered.
    ///
    /// # Errors
    ///
    /// Returns [`MistLogError::Sqlite`] if querying SQLite fails.
    pub fn get_recorded_account(&self, key: &CacheKey) -> Result<Option<String>> {
        let mut stmt = self.conn.prepare_cached(
            "SELECT COALESCE(NULLIF(l.recorded_account, ''), NULLIF(lp.account, '')) AS acc
             FROM logs l
             LEFT JOIN log_players lp
               ON lp.log_key = l.key
              AND lp.character_name = l.recorded_by
             WHERE COALESCE(NULLIF(l.recorded_account, ''), NULLIF(lp.account, '')) IS NOT NULL
             ORDER BY (l.key = ?1) DESC, l.modified_unix_secs DESC
             LIMIT 1",
        )?;
        stmt.query_row(params![key.as_str()], |row| row.get::<_, String>(0))
            .optional()
            .map_err(MistLogError::from)
    }

    /// Persists or clears a permanent `GW2EICLI` content failure message for `key` so automatic
    /// backlog and click-to-parse flows stop retrying invalid logs.
    ///
    /// # Errors
    ///
    /// Returns [`MistLogError::Sqlite`] if the update fails.
    pub fn set_parse_error(&mut self, key: &CacheKey, error: Option<&str>) -> Result<bool> {
        let changed = self.conn.execute(
            "UPDATE logs SET parse_error = ?1 WHERE key = ?2",
            params![error, key.as_str()],
        )?;
        Ok(changed > 0)
    }

    /// Stores a normalized [`CompactReport`] in SQLite, updates the log's permanent outcome and
    /// `log_players` rows, and trims excess `report_blob` payloads via non-destructive LRU
    /// eviction (never evicting `entry`'s key or erasing metadata/pins/upload links).
    ///
    /// # Errors
    ///
    /// Returns [`MistLogError::CacheCodec`] if `postcard` encoding fails, or
    /// [`MistLogError::Sqlite`] if writing to SQLite fails.
    pub fn put_report(&mut self, entry: &LogEntry, report: &CompactReport) -> Result<CacheKey> {
        let key = CacheKey::from_log_entry(entry);
        let blob = postcard::to_stdvec(report)
            .map_err(|err| MistLogError::CacheCodec(format!("report encode failed: {err}")))?;
        let blob_bytes = u64::try_from(blob.len()).unwrap_or(u64::MAX);
        let blob_bytes_i64 = u64_to_i64(blob_bytes);

        let tx = self.conn.transaction()?;
        let seq = next_access_seq_tx(&tx)?;
        let carry = read_carry_over_by_rel_path(&tx, &entry.rel_path)?;
        let stale_keys = collect_keys_for_rel_path(&tx, &entry.rel_path, key.as_str())?;
        let mut orphaned_html_keys = Vec::new();
        for stale in stale_keys {
            orphaned_html_keys.push(stale.clone());
            tx.execute("DELETE FROM logs WHERE key = ?1", params![stale])?;
        }

        let existing_species = read_existing_species_tx(&tx, key.as_str())?;

        let meta = &report.encounter;
        let (boss_name, category) = resolve_encounter_display(
            Some(&meta.name),
            existing_species,
            entry.boss_folder.as_deref(),
        );

        let ts = entry.timestamp;
        tx.execute(
            "INSERT INTO logs (
                key, rel_path, boss_folder,
                ts_year, ts_month, ts_day, ts_hour, ts_minute, ts_second,
                modified_unix_secs, size_bytes, format,
                boss_name, category,
                pinned, dps_report_url, wingman_imported, wingman_url,
                outcome_name, outcome_mode, outcome_success, outcome_duration_ms, outcome_wipe_hp,
                outcome_wipe_phase, recorded_by, recorded_account,
                report_schema_version, report_blob, report_bytes, report_access_seq
             ) VALUES (
                ?1, ?2, ?3,
                ?4, ?5, ?6, ?7, ?8, ?9,
                ?10, ?11, ?12,
                ?13, ?14,
                ?15, ?16, ?17, ?18,
                ?19, ?20, ?21, ?22, ?23,
                ?24, ?25, ?26,
                ?27, ?28, ?29, ?30
             )
             ON CONFLICT(key) DO UPDATE SET
                boss_name = excluded.boss_name,
                category = excluded.category,
                parse_error = NULL,
                outcome_name = excluded.outcome_name,
                outcome_mode = excluded.outcome_mode,
                outcome_success = excluded.outcome_success,
                outcome_duration_ms = excluded.outcome_duration_ms,
                outcome_wipe_hp = excluded.outcome_wipe_hp,
                outcome_wipe_phase = excluded.outcome_wipe_phase,
                recorded_by = excluded.recorded_by,
                recorded_account = excluded.recorded_account,
                report_schema_version = excluded.report_schema_version,
                report_blob = excluded.report_blob,
                report_bytes = excluded.report_bytes,
                report_access_seq = excluded.report_access_seq",
            params![
                key.as_str(),
                entry.rel_path,
                entry.boss_folder,
                ts.map(|t| i64::from(t.year)),
                ts.map(|t| i64::from(t.month)),
                ts.map(|t| i64::from(t.day)),
                ts.map(|t| i64::from(t.hour)),
                ts.map(|t| i64::from(t.minute)),
                ts.map(|t| i64::from(t.second)),
                u64_to_i64(entry.modified_unix_secs),
                u64_to_i64(entry.size_bytes),
                format_to_db(entry.format),
                boss_name,
                category_to_db(category),
                i64::from(carry.pinned),
                carry.dps_report_url,
                i64::from(carry.wingman_imported),
                carry.wingman_url,
                meta.name,
                mode_to_db(meta.mode),
                i64::from(meta.success),
                u64_to_i64(meta.duration_ms),
                meta.wipe_hp_percent.map(f64::from),
                meta.wipe_phase_name.as_deref(),
                meta.recorded_by,
                (!meta.recorded_account.is_empty()).then_some(meta.recorded_account.as_str()),
                i64::from(CACHE_SCHEMA_VERSION),
                blob,
                blob_bytes_i64,
                u64_to_i64(seq),
            ],
        )?;

        replace_log_players_tx(&tx, key.as_str(), report)?;
        evict_reports_tx(&tx, self.limits, Some(key.as_str()))?;
        tx.commit()?;
        remove_html_files(&self.html_dir, &orphaned_html_keys);
        Ok(key)
    }

    /// Reads and decodes the cached [`CompactReport`] for `key`, bumping its LRU sequence.
    /// If the stored BLOB is corrupt or has a mismatched schema version, it is cleared cleanly and
    /// `Ok(None)` is returned.
    ///
    /// # Errors
    ///
    /// Returns [`MistLogError::Sqlite`] if querying or updating SQLite fails.
    pub fn get_report(&mut self, key: &CacheKey) -> Result<Option<CompactReport>> {
        let row: Option<(Option<i64>, Option<Vec<u8>>)> = self
            .conn
            .query_row(
                "SELECT report_schema_version, report_blob FROM logs WHERE key = ?1",
                params![key.as_str()],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .optional()?;

        let Some((schema_ver, Some(blob))) = row else {
            return Ok(None);
        };

        if schema_ver != Some(i64::from(CACHE_SCHEMA_VERSION)) {
            self.clear_single_report_blob(key)?;
            return Ok(None);
        }

        let report = match postcard::from_bytes::<CompactReport>(&blob) {
            Ok(report) if report.schema_version == CACHE_SCHEMA_VERSION => report,
            Ok(_) => {
                self.clear_single_report_blob(key)?;
                return Ok(None);
            }
            Err(err) => {
                tracing::warn!(
                    key = %key,
                    error = %err,
                    "cached report blob corrupted, clearing blob only"
                );
                self.clear_single_report_blob(key)?;
                return Ok(None);
            }
        };

        let tx = self.conn.transaction()?;
        let seq = next_access_seq_tx(&tx)?;
        tx.execute(
            "UPDATE logs SET report_access_seq = ?1 WHERE key = ?2",
            params![u64_to_i64(seq), key.as_str()],
        )?;
        tx.commit()?;
        Ok(Some(report))
    }

    /// Clears all cached `report_blob` payloads while preserving pins, parsed outcomes,
    /// `log_players`, and upload links, then runs `VACUUM` to reclaim disk space immediately.
    ///
    /// # Errors
    ///
    /// Returns [`MistLogError::Sqlite`] if clearing blobs or running `VACUUM` fails.
    pub fn clear_reports(&mut self) -> Result<()> {
        self.conn.execute(
            "UPDATE logs
             SET report_blob = NULL,
                 report_schema_version = NULL,
                 report_bytes = 0,
                 report_access_seq = 0
             WHERE report_blob IS NOT NULL",
            [],
        )?;
        self.conn.execute_batch("VACUUM;")?;
        Ok(())
    }

    /// Stores a generated offline HTML report at `cache/html/<key>.html`, records its size and
    /// LRU sequence in SQLite, and evicts oldest HTML files when exceeding `html_max_bytes`.
    /// Never removes `cache/html/scripts/`.
    ///
    /// # Errors
    ///
    /// Returns [`MistLogError::IoPath`] if moving/inspecting `generated_html` fails,
    /// [`MistLogError::CacheCodec`] if `key` does not exist in `logs`, or
    /// [`MistLogError::Sqlite`] if updating SQLite fails.
    pub fn put_html_file(&mut self, key: &CacheKey, generated_html: &Path) -> Result<PathBuf> {
        let dest = self.html_path_for(key);
        fs::create_dir_all(&self.html_dir)
            .map_err(|err| MistLogError::io_path(&self.html_dir, err))?;

        let meta = fs::metadata(generated_html)
            .map_err(|err| MistLogError::io_path(generated_html, err))?;
        let size_bytes = meta.len();

        let exists: Option<i64> = self
            .conn
            .query_row(
                "SELECT 1 FROM logs WHERE key = ?1",
                params![key.as_str()],
                |row| row.get(0),
            )
            .optional()?;
        if exists.is_none() {
            return Err(MistLogError::CacheCodec(format!(
                "cannot attach HTML cache entry for unknown log key: {key}"
            )));
        }

        if generated_html != dest {
            move_file_replacing(generated_html, &dest)?;
        }

        let tx = self.conn.transaction()?;
        let seq = next_access_seq_tx(&tx)?;
        tx.execute(
            "UPDATE logs
             SET html_cached = 1, html_bytes = ?1, html_access_seq = ?2
             WHERE key = ?3",
            params![u64_to_i64(size_bytes), u64_to_i64(seq), key.as_str()],
        )?;
        let evicted = evict_html_tx(&tx, self.limits.html_max_bytes, Some(key.as_str()))?;
        tx.commit()?;
        remove_html_files(&self.html_dir, &evicted);
        Ok(dest)
    }

    /// Returns the cached HTML report path for `key` if present on disk, bumping its LRU
    /// sequence. Resets `html_cached = 0` automatically if the file was deleted externally.
    ///
    /// # Errors
    ///
    /// Returns [`MistLogError::Sqlite`] if querying or updating SQLite fails.
    pub fn get_html_path(&mut self, key: &CacheKey) -> Result<Option<PathBuf>> {
        let cached: Option<i64> = self
            .conn
            .query_row(
                "SELECT html_cached FROM logs WHERE key = ?1",
                params![key.as_str()],
                |row| row.get(0),
            )
            .optional()?;
        if cached != Some(1) {
            return Ok(None);
        }

        let path = self.html_path_for(key);
        if !path.is_file() {
            self.conn.execute(
                "UPDATE logs SET html_cached = 0, html_bytes = 0, html_access_seq = 0 WHERE key = ?1",
                params![key.as_str()],
            )?;
            return Ok(None);
        }

        let tx = self.conn.transaction()?;
        let seq = next_access_seq_tx(&tx)?;
        tx.execute(
            "UPDATE logs SET html_access_seq = ?1 WHERE key = ?2",
            params![u64_to_i64(seq), key.as_str()],
        )?;
        tx.commit()?;
        Ok(Some(path))
    }

    /// Returns all currently cached HTML file paths keyed by `CacheKey`.
    ///
    /// # Errors
    ///
    /// Returns [`MistLogError::Sqlite`] if querying `logs` fails.
    pub fn cached_html_paths(&self) -> Result<HashMap<CacheKey, PathBuf>> {
        let mut stmt = self
            .conn
            .prepare_cached("SELECT key FROM logs WHERE html_cached = 1")?;
        let rows = stmt.query_map([], |row| row.get::<_, String>(0))?;
        let mut map = HashMap::new();
        for row in rows {
            let raw = row?;
            if let Ok(key) = raw.parse::<CacheKey>() {
                let path = self.html_path_for(&key);
                if path.is_file() {
                    map.insert(key, path);
                }
            }
        }
        Ok(map)
    }

    /// Deletes all cached `.html` files while preserving `cache/html/scripts/` and resets HTML
    /// tracking flags in SQLite.
    ///
    /// # Errors
    ///
    /// Returns [`MistLogError::Sqlite`] if resetting HTML columns fails.
    pub fn clear_html(&mut self) -> Result<()> {
        let mut stmt = self
            .conn
            .prepare_cached("SELECT key FROM logs WHERE html_cached = 1")?;
        let rows = stmt.query_map([], |row| row.get::<_, String>(0))?;
        let mut keys = Vec::new();
        for row in rows {
            keys.push(row?);
        }
        drop(stmt);

        self.conn.execute(
            "UPDATE logs SET html_cached = 0, html_bytes = 0, html_access_seq = 0 WHERE html_cached = 1",
            [],
        )?;
        remove_html_files(&self.html_dir, &keys);
        Ok(())
    }

    /// Builds a mandatory dry-run cleanup plan for `filter` beneath `logs_dir`.
    /// Pinned logs and any symlink or path escaping canonical `logs_dir` are always skipped.
    ///
    /// # Errors
    ///
    /// Returns [`MistLogError::IoPath`] if `logs_dir` cannot be canonicalized, or
    /// [`MistLogError::Sqlite`] if reading entries fails.
    pub fn build_cleanup_plan(
        &self,
        logs_dir: &Path,
        filter: &ArchiveFilter,
        now_unix_secs: u64,
    ) -> Result<CleanupPlan> {
        let canonical_root =
            fs::canonicalize(logs_dir).map_err(|err| MistLogError::io_path(logs_dir, err))?;

        let entries = self.entries(Some(logs_dir))?;
        let mut targets = Vec::new();
        let mut total_bytes = 0u64;
        let mut skipped_pinned_count = 0usize;
        let mut skipped_outside_root_count = 0usize;

        for entry in entries
            .into_iter()
            .filter(|entry| filter.matches(entry, now_unix_secs))
        {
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
                key: entry.key,
                path: entry.path,
                size_bytes: entry.size_bytes,
                boss_name: entry.boss_name,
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

    /// Permanently deletes all validated targets in `plan`, leaving empty boss subfolders intact,
    /// deletes their SQLite rows (`ON DELETE CASCADE` clears `log_players`), and unlinks any
    /// cached `.html` files.
    ///
    /// # Errors
    ///
    /// Returns [`MistLogError::IoPath`] if `plan.logs_root` cannot be canonicalized, or
    /// [`MistLogError::Sqlite`] if removing deleted rows fails.
    pub fn execute_cleanup(&mut self, plan: &CleanupPlan) -> Result<CleanupReport> {
        let canonical_root = fs::canonicalize(&plan.logs_root)
            .map_err(|err| MistLogError::io_path(&plan.logs_root, err))?;

        let mut report = CleanupReport::default();

        for target in &plan.targets {
            let is_pinned: bool = self
                .conn
                .query_row(
                    "SELECT pinned FROM logs WHERE key = ?1",
                    params![target.key.as_str()],
                    |row| row.get::<_, i64>(0),
                )
                .optional()?
                .is_some_and(|v| v != 0);
            if is_pinned {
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
                    if let Err(err) = self.purge_deleted_key_row(target.key.as_str(), &mut report) {
                        tracing::warn!(
                            key = %target.key,
                            error = %err,
                            "log file deleted but DB row cleanup failed"
                        );
                        report.failed.push(CleanupFailure {
                            path: target.path.clone(),
                            reason: format!("deleted file, but index update failed: {err}"),
                        });
                    }
                }
                Err(err) => {
                    report.failed.push(CleanupFailure {
                        path: target.path.clone(),
                        reason: err.to_string(),
                    });
                }
            }
        }

        Ok(report)
    }

    fn purge_deleted_key_row(&mut self, key: &str, report: &mut CleanupReport) -> Result<()> {
        let tx = self.conn.transaction()?;
        let row: Option<(i64, i64)> = tx
            .query_row(
                "SELECT CASE WHEN report_blob IS NOT NULL THEN 1 ELSE 0 END, html_cached
                 FROM logs WHERE key = ?1",
                params![key],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .optional()?;
        let mut unlink_html = false;
        if let Some((has_report, has_html)) = row {
            if has_report != 0 {
                report.cache_entries_removed = report.cache_entries_removed.saturating_add(1);
            }
            if has_html != 0 {
                report.html_entries_removed = report.html_entries_removed.saturating_add(1);
                unlink_html = true;
            }
        }
        tx.execute("DELETE FROM logs WHERE key = ?1", params![key])?;
        tx.commit()?;
        if unlink_html {
            remove_html_files(&self.html_dir, &[key.to_owned()]);
        }
        Ok(())
    }

    /// Permanently deletes a single validated archive entry beneath `logs_dir` and cascades to
    /// `log_players` and cached `.html` files.
    ///
    /// # Errors
    ///
    /// Returns [`MistLogError::IoPath`] if `logs_dir` cannot be canonicalized, or
    /// [`MistLogError::Sqlite`] if database updates fail.
    pub fn delete_single_entry(
        &mut self,
        logs_dir: &Path,
        key: &CacheKey,
    ) -> Result<CleanupReport> {
        let Some(entry) = self.get_entry(logs_dir, key)? else {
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

        self.execute_cleanup(&plan)
    }

    fn html_path_for(&self, key: &CacheKey) -> PathBuf {
        self.html_dir.join(format!("{key}.html"))
    }

    fn clear_single_report_blob(&self, key: &CacheKey) -> Result<()> {
        self.conn.execute(
            "UPDATE logs
             SET report_blob = NULL,
                 report_schema_version = NULL,
                 report_bytes = 0,
                 report_access_seq = 0
             WHERE key = ?1",
            params![key.as_str()],
        )?;
        Ok(())
    }

    fn invalidate_stale_report_blobs(&mut self) -> Result<()> {
        let cleared = self.conn.execute(
            "UPDATE logs
             SET report_blob = NULL,
                 report_schema_version = NULL,
                 report_bytes = 0,
                 report_access_seq = 0
             WHERE report_blob IS NOT NULL
               AND (report_schema_version IS NULL OR report_schema_version != ?1)",
            params![i64::from(CACHE_SCHEMA_VERSION)],
        )?;
        if cleared > 0 {
            tracing::info!(
                cleared,
                expected_version = CACHE_SCHEMA_VERSION,
                "cleared stale report blobs while preserving metadata, pins, outcomes, and upload links"
            );
        }
        Ok(())
    }
}

enum DbRequest {
    Call(Box<dyn FnOnce(&mut MistLogStore) + Send>),
    Shutdown,
}

/// Cloneable async handle to the dedicated `"mistlog-db"` OS thread owning [`MistLogStore`].
#[derive(Clone)]
pub struct StoreHandle {
    tx: mpsc::Sender<DbRequest>,
    scripts_dir: PathBuf,
}

impl StoreHandle {
    /// Returns the shared offline HTML external scripts directory path.
    pub fn scripts_dir(&self) -> &Path {
        &self.scripts_dir
    }

    /// Executes `f` on the dedicated `"mistlog-db"` thread and awaits its result.
    ///
    /// # Errors
    ///
    /// Returns [`MistLogError::StoreClosed`] if the worker thread has stopped, or propagates the
    /// error returned by `f`.
    pub async fn call<T, F>(&self, f: F) -> Result<T>
    where
        T: Send + 'static,
        F: FnOnce(&mut MistLogStore) -> Result<T> + Send + 'static,
    {
        let (reply_tx, reply_rx) = oneshot::channel();
        let req = DbRequest::Call(Box::new(move |store| {
            let _ = reply_tx.send(f(store));
        }));
        self.tx.send(req).map_err(|_| MistLogError::StoreClosed)?;
        reply_rx.await.map_err(|_| MistLogError::StoreClosed)?
    }
}

/// Owns the dedicated `"mistlog-db"` worker thread and runs `PRAGMA optimize;` on shutdown/drop.
pub struct StoreWorker {
    handle: StoreHandle,
    tx: Option<mpsc::Sender<DbRequest>>,
    join: Option<JoinHandle<()>>,
}

impl StoreWorker {
    /// Spawns a dedicated `"mistlog-db"` OS thread that opens and owns `MistLogStore`.
    ///
    /// # Errors
    ///
    /// Returns [`MistLogError::IoPath`] if thread creation or directory setup fails, or
    /// [`MistLogError::Sqlite`] if opening/initializing the database fails.
    pub fn open(db_path: PathBuf, cache_root: PathBuf, limits: StoreLimits) -> Result<Self> {
        let scripts_dir = cache_root.join(HTML_DIR_NAME).join(HTML_SCRIPTS_DIR_NAME);
        let (req_tx, req_rx) = mpsc::channel::<DbRequest>();
        let (ready_tx, ready_rx) = mpsc::sync_channel::<Result<()>>(1);

        let join = thread::Builder::new()
            .name("mistlog-db".to_owned())
            .spawn(move || {
                let mut store = match MistLogStore::open(db_path, &cache_root, limits) {
                    Ok(store) => {
                        let _ = ready_tx.send(Ok(()));
                        store
                    }
                    Err(err) => {
                        let _ = ready_tx.send(Err(err));
                        return;
                    }
                };

                while let Ok(req) = req_rx.recv() {
                    match req {
                        DbRequest::Call(job) => job(&mut store),
                        DbRequest::Shutdown => break,
                    }
                }
                if let Err(err) = store.optimize() {
                    tracing::debug!(error = %err, "PRAGMA optimize failed during DB shutdown");
                }
            })
            .map_err(|err| MistLogError::io_path("mistlog-db", err))?;

        match ready_rx.recv() {
            Ok(Ok(())) => Ok(Self {
                handle: StoreHandle {
                    tx: req_tx.clone(),
                    scripts_dir,
                },
                tx: Some(req_tx),
                join: Some(join),
            }),
            Ok(Err(err)) => {
                let _ = join.join();
                Err(err)
            }
            Err(_) => {
                let _ = join.join();
                Err(MistLogError::StoreClosed)
            }
        }
    }

    pub fn handle(&self) -> StoreHandle {
        self.handle.clone()
    }

    /// Gracefully stops the DB worker thread after running `PRAGMA optimize;`.
    pub fn shutdown(&mut self) {
        if let Some(tx) = self.tx.take() {
            let _ = tx.send(DbRequest::Shutdown);
        }
        if let Some(join) = self.join.take() {
            let _ = join.join();
        }
    }
}

impl Drop for StoreWorker {
    fn drop(&mut self) {
        self.shutdown();
    }
}

#[derive(Debug, Default)]
struct CarryOverMeta {
    pinned: bool,
    dps_report_url: Option<String>,
    wingman_imported: bool,
    wingman_url: Option<String>,
}

fn ensure_html_dirs(cache_root: &Path) -> Result<(PathBuf, PathBuf)> {
    let html_dir = cache_root.join(HTML_DIR_NAME);
    let scripts_dir = html_dir.join(HTML_SCRIPTS_DIR_NAME);
    fs::create_dir_all(&html_dir).map_err(|err| MistLogError::io_path(&html_dir, err))?;
    fs::create_dir_all(&scripts_dir).map_err(|err| MistLogError::io_path(&scripts_dir, err))?;
    Ok((html_dir, scripts_dir))
}

fn open_and_init_file(db_path: &Path) -> Result<Connection> {
    let flags = OpenFlags::SQLITE_OPEN_READ_WRITE
        | OpenFlags::SQLITE_OPEN_CREATE
        | OpenFlags::SQLITE_OPEN_NO_MUTEX;
    let conn = Connection::open_with_flags(db_path, flags)?;
    conn.execute_batch(
        "PRAGMA journal_mode = WAL;
         PRAGMA synchronous = NORMAL;
         PRAGMA foreign_keys = ON;
         PRAGMA busy_timeout = 5000;",
    )?;

    let check: String = conn.query_row("PRAGMA quick_check(1);", [], |row| row.get(0))?;
    if !check.eq_ignore_ascii_case("ok") {
        return Err(MistLogError::CacheCodec(format!(
            "SQLite quick_check failed: {check}"
        )));
    }

    apply_migrations(&conn)?;
    Ok(conn)
}

fn apply_migrations(conn: &Connection) -> Result<()> {
    let mut version: i64 = conn.query_row("PRAGMA user_version;", [], |row| row.get(0))?;
    if version == 0 {
        conn.execute_batch(SCHEMA_SQL)?;
        conn.execute_batch(&format!("PRAGMA user_version = {DB_SCHEMA_VERSION};"))?;
        return Ok(());
    }
    if version < 2 {
        conn.execute_batch(
            "ALTER TABLE logs ADD COLUMN parse_error TEXT;
             PRAGMA user_version = 2;",
        )?;
        version = 2;
    }
    if version < 3 {
        conn.execute_batch(
            "ALTER TABLE logs ADD COLUMN outcome_wipe_phase TEXT;
             PRAGMA user_version = 3;",
        )?;
        version = 3;
    }
    if version < 4 {
        conn.execute_batch(
            "ALTER TABLE logs ADD COLUMN wingman_url TEXT;
             PRAGMA user_version = 4;",
        )?;
        version = 4;
    }
    if version < 5 {
        conn.execute_batch(
            "ALTER TABLE logs ADD COLUMN recorded_account TEXT;
             PRAGMA user_version = 5;",
        )?;
    }
    Ok(())
}

fn read_existing_species_tx(tx: &Transaction<'_>, key: &str) -> Result<Option<u16>> {
    tx.query_row(
        "SELECT species_id FROM logs WHERE key = ?1",
        params![key],
        |row| row.get::<_, Option<i64>>(0),
    )
    .optional()
    .map(|opt| opt.flatten().and_then(|v| u16::try_from(v).ok()))
    .map_err(MistLogError::from)
}

fn is_corruption_error(err: &MistLogError) -> bool {
    match err {
        MistLogError::Sqlite(sql_err) => matches!(
            sql_err.sqlite_error_code(),
            Some(ErrorCode::DatabaseCorrupt | ErrorCode::NotADatabase)
        ),
        MistLogError::CacheCodec(msg) => msg.starts_with("SQLite quick_check failed"),
        _ => false,
    }
}

fn quarantine_corrupt_db(db_path: &Path) {
    let corrupt_path = sibling_with_suffix(db_path, ".corrupt");
    let wal_path = sibling_with_suffix(db_path, "-wal");
    let shm_path = sibling_with_suffix(db_path, "-shm");

    let _ = fs::remove_file(&corrupt_path);
    let _ = fs::remove_file(&wal_path);
    let _ = fs::remove_file(&shm_path);

    if fs::rename(db_path, &corrupt_path).is_err() {
        let _ = fs::remove_file(db_path);
    }
}

fn sibling_with_suffix(path: &Path, suffix: &str) -> PathBuf {
    let mut name = path.file_name().map_or_else(
        || "mistlog.db".to_owned(),
        |n| n.to_string_lossy().into_owned(),
    );
    name.push_str(suffix);
    path.with_file_name(name)
}

fn read_carry_over_by_rel_path(tx: &Transaction<'_>, rel_path: &str) -> Result<CarryOverMeta> {
    let row: Option<(i64, Option<String>, i64, Option<String>)> = tx
        .query_row(
            "SELECT pinned, dps_report_url, wingman_imported, wingman_url FROM logs WHERE rel_path = ?1",
            params![rel_path],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?)),
        )
        .optional()?;
    Ok(match row {
        Some((pinned, dps_report_url, wingman_imported, wingman_url)) => CarryOverMeta {
            pinned: pinned != 0,
            dps_report_url,
            wingman_imported: wingman_imported != 0,
            wingman_url,
        },
        None => CarryOverMeta::default(),
    })
}

fn collect_keys_for_rel_path(
    tx: &Transaction<'_>,
    rel_path: &str,
    keep_key: &str,
) -> Result<Vec<String>> {
    let mut stmt = tx.prepare_cached("SELECT key FROM logs WHERE rel_path = ?1 AND key != ?2")?;
    let rows = stmt.query_map(params![rel_path, keep_key], |row| row.get::<_, String>(0))?;
    let mut out = Vec::new();
    for row in rows {
        out.push(row?);
    }
    Ok(out)
}

fn insert_indexed_log_tx(
    tx: &Transaction<'_>,
    key: &CacheKey,
    log: &LogEntry,
    header: Option<&crate::evtc_header::EvtcHeader>,
    carry: &CarryOverMeta,
) -> Result<()> {
    let species_id = header.map(|h| h.species_id);
    let approx_duration_secs = compute_approx_duration_secs(
        log.modified_unix_secs,
        header.and_then(|h| h.start_unix_secs),
    );
    let (boss_name, category) =
        resolve_encounter_display(None, species_id, log.boss_folder.as_deref());
    let ts = log.timestamp;

    tx.execute(
        "INSERT INTO logs (
            key, rel_path, boss_folder,
            ts_year, ts_month, ts_day, ts_hour, ts_minute, ts_second,
            modified_unix_secs, size_bytes, format,
            evtc_date, revision, species_id, boss_name, category, approx_duration_secs,
            pinned, dps_report_url, wingman_imported, wingman_url
         ) VALUES (
            ?1, ?2, ?3,
            ?4, ?5, ?6, ?7, ?8, ?9,
            ?10, ?11, ?12,
            ?13, ?14, ?15, ?16, ?17, ?18,
            ?19, ?20, ?21, ?22
         )",
        params![
            key.as_str(),
            log.rel_path,
            log.boss_folder,
            ts.map(|t| i64::from(t.year)),
            ts.map(|t| i64::from(t.month)),
            ts.map(|t| i64::from(t.day)),
            ts.map(|t| i64::from(t.hour)),
            ts.map(|t| i64::from(t.minute)),
            ts.map(|t| i64::from(t.second)),
            u64_to_i64(log.modified_unix_secs),
            u64_to_i64(log.size_bytes),
            format_to_db(log.format),
            header.map(|h| h.evtc_date.as_str()),
            header.map(|h| i64::from(h.revision)),
            species_id.map(i64::from),
            boss_name,
            category_to_db(category),
            approx_duration_secs.map(i64::from),
            i64::from(carry.pinned),
            carry.dps_report_url,
            i64::from(carry.wingman_imported),
            carry.wingman_url,
        ],
    )?;
    Ok(())
}

fn replace_log_players_tx(
    tx: &Transaction<'_>,
    log_key: &str,
    report: &CompactReport,
) -> Result<()> {
    tx.execute(
        "DELETE FROM log_players WHERE log_key = ?1",
        params![log_key],
    )?;

    let phase0_stats: HashMap<usize, (u32, u32, f32)> =
        report.phases.first().map_or_default(|phase| {
            phase
                .players
                .iter()
                .map(|p| (p.player_index, (p.target_dps, p.all_dps, p.target_breakbar)))
                .collect()
        });

    let mut stmt = tx.prepare_cached(
        "INSERT INTO log_players (
            log_key, player_index, account, character_name,
            profession, subgroup, target_dps, all_dps, target_breakbar
         ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)",
    )?;

    for (idx, player) in report.players.iter().enumerate() {
        let (target_dps, all_dps, target_breakbar) =
            phase0_stats.get(&idx).copied().unwrap_or((0, 0, 0.0));
        stmt.execute(params![
            log_key,
            i64::try_from(idx).unwrap_or(i64::MAX),
            player.account,
            player.name,
            player.profession.as_str(),
            i64::from(player.group),
            i64::from(target_dps),
            i64::from(all_dps),
            f64::from(target_breakbar),
        ])?;
    }
    Ok(())
}

fn next_access_seq_tx(tx: &Transaction<'_>) -> Result<u64> {
    let seq: i64 = tx.query_row(
        "SELECT int_val FROM meta WHERE key = ?1",
        params![META_NEXT_ACCESS_SEQ],
        |row| row.get(0),
    )?;
    let current = i64_to_u64(seq);
    let next = current.saturating_add(1);
    tx.execute(
        "UPDATE meta SET int_val = ?1 WHERE key = ?2",
        params![u64_to_i64(next), META_NEXT_ACCESS_SEQ],
    )?;
    Ok(current)
}

fn evict_reports_tx(
    tx: &Transaction<'_>,
    limits: StoreLimits,
    keep_key: Option<&str>,
) -> Result<usize> {
    let (mut count, mut bytes): (usize, u64) = tx.query_row(
        "SELECT
            COALESCE(SUM(CASE WHEN report_blob IS NOT NULL THEN 1 ELSE 0 END), 0),
            COALESCE(SUM(CASE WHEN report_blob IS NOT NULL THEN report_bytes ELSE 0 END), 0)
         FROM logs",
        [],
        |row| Ok((i64_to_usize(row.get(0)?), i64_to_u64(row.get(1)?))),
    )?;

    let over_entries = |c: usize| limits.report_max_entries > 0 && c > limits.report_max_entries;
    let over_bytes = |b: u64| limits.report_max_bytes > 0 && b > limits.report_max_bytes;
    if !over_entries(count) && !over_bytes(bytes) {
        return Ok(0);
    }

    let mut candidates = Vec::new();
    {
        let mut stmt = tx.prepare_cached(
            "SELECT key, report_bytes
             FROM logs
             WHERE report_blob IS NOT NULL
             ORDER BY report_access_seq ASC, key ASC",
        )?;
        let rows = stmt.query_map([], |row| {
            Ok((row.get::<_, String>(0)?, i64_to_u64(row.get(1)?)))
        })?;
        for row in rows {
            candidates.push(row?);
        }
    }

    let mut evicted = 0usize;
    for (key, size) in candidates {
        if !over_entries(count) && !over_bytes(bytes) {
            break;
        }
        if keep_key == Some(key.as_str()) {
            continue;
        }
        tx.execute(
            "UPDATE logs
             SET report_blob = NULL,
                 report_schema_version = NULL,
                 report_bytes = 0,
                 report_access_seq = 0
             WHERE key = ?1",
            params![key],
        )?;
        count = count.saturating_sub(1);
        bytes = bytes.saturating_sub(size);
        evicted = evicted.saturating_add(1);
    }
    Ok(evicted)
}

fn evict_html_tx(
    tx: &Transaction<'_>,
    max_bytes: u64,
    keep_key: Option<&str>,
) -> Result<Vec<String>> {
    if max_bytes == 0 {
        return Ok(Vec::new());
    }

    let mut total_bytes: u64 = tx.query_row(
        "SELECT COALESCE(SUM(CASE WHEN html_cached = 1 THEN html_bytes ELSE 0 END), 0) FROM logs",
        [],
        |row| Ok(i64_to_u64(row.get(0)?)),
    )?;
    if total_bytes <= max_bytes {
        return Ok(Vec::new());
    }

    let mut candidates = Vec::new();
    {
        let mut stmt = tx.prepare_cached(
            "SELECT key, html_bytes
             FROM logs
             WHERE html_cached = 1
             ORDER BY html_access_seq ASC, key ASC",
        )?;
        let rows = stmt.query_map([], |row| {
            Ok((row.get::<_, String>(0)?, i64_to_u64(row.get(1)?)))
        })?;
        for row in rows {
            candidates.push(row?);
        }
    }

    let mut evicted = Vec::new();
    for (key, size) in candidates {
        if total_bytes <= max_bytes {
            break;
        }
        if keep_key == Some(key.as_str()) {
            continue;
        }
        tx.execute(
            "UPDATE logs SET html_cached = 0, html_bytes = 0, html_access_seq = 0 WHERE key = ?1",
            params![key],
        )?;
        total_bytes = total_bytes.saturating_sub(size);
        evicted.push(key);
    }
    Ok(evicted)
}

fn remove_html_files(html_dir: &Path, keys: &[String]) {
    for key in keys {
        let path = html_dir.join(format!("{key}.html"));
        match fs::remove_file(&path) {
            Ok(()) => {}
            Err(err) if err.kind() == ErrorKind::NotFound => {}
            Err(err) => {
                tracing::warn!(
                    path = %path.display(),
                    error = %err,
                    "failed to remove cached HTML file"
                );
            }
        }
    }
}

fn move_file_replacing(src: &Path, dest: &Path) -> Result<()> {
    if fs::rename(src, dest).is_ok() {
        return Ok(());
    }
    fs::copy(src, dest).map_err(|err| MistLogError::io_path(dest, err))?;
    let _ = fs::remove_file(src);
    Ok(())
}

fn parse_timestamp_from_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<Option<LogTimestamp>> {
    let ts_year: Option<i64> = row.get(3)?;
    let ts_month: Option<i64> = row.get(4)?;
    let ts_day: Option<i64> = row.get(5)?;
    let ts_hour: Option<i64> = row.get(6)?;
    let ts_minute: Option<i64> = row.get(7)?;
    let ts_second: Option<i64> = row.get(8)?;
    let (Some(yr), Some(mo), Some(dy), Some(hr), Some(mn), Some(sc)) =
        (ts_year, ts_month, ts_day, ts_hour, ts_minute, ts_second)
    else {
        return Ok(None);
    };
    let (Ok(year), Ok(month), Ok(day), Ok(hour), Ok(minute), Ok(second)) = (
        u16::try_from(yr),
        u8::try_from(mo),
        u8::try_from(dy),
        u8::try_from(hr),
        u8::try_from(mn),
        u8::try_from(sc),
    ) else {
        return Ok(None);
    };
    Ok(Some(LogTimestamp {
        year,
        month,
        day,
        hour,
        minute,
        second,
    }))
}

fn row_to_archive_entry(
    row: &rusqlite::Row<'_>,
    logs_dir: Option<&Path>,
) -> rusqlite::Result<ArchiveEntry> {
    let raw_key: String = row.get(0)?;
    let key = raw_key.parse::<CacheKey>().map_err(|err| {
        rusqlite::Error::FromSqlConversionFailure(0, rusqlite::types::Type::Text, Box::new(err))
    })?;
    let rel_path: String = row.get(1)?;
    let path = match logs_dir {
        Some(dir) => resolve_rel_path(dir, &rel_path),
        None => PathBuf::from(&rel_path),
    };
    let boss_folder: Option<String> = row.get(2)?;
    let timestamp = parse_timestamp_from_row(row)?;

    let modified_unix_secs = i64_to_u64(row.get(9)?);
    let size_bytes = i64_to_u64(row.get(10)?);
    let format = format_from_db(&row.get::<_, String>(11)?);
    let evtc_date: Option<String> = row.get(12)?;
    let revision = row
        .get::<_, Option<i64>>(13)?
        .and_then(|v| u8::try_from(v).ok());
    let species_id = row
        .get::<_, Option<i64>>(14)?
        .and_then(|v| u16::try_from(v).ok());
    let boss_name: String = row.get(15)?;
    let category = category_from_db(&row.get::<_, String>(16)?);
    let approx_duration_secs = row
        .get::<_, Option<i64>>(17)?
        .and_then(|v| u32::try_from(v).ok());
    let pinned = row.get::<_, i64>(18)? != 0;
    let dps_report_url: Option<String> = row.get(19)?;
    let wingman_imported = row.get::<_, i64>(20)? != 0;
    let wingman_url: Option<String> = row.get(21)?;

    let outcome_name: Option<String> = row.get(22)?;
    let outcome_mode: Option<String> = row.get(23)?;
    let outcome_success: Option<i64> = row.get(24)?;
    let outcome_duration_ms: Option<i64> = row.get(25)?;
    let outcome_wipe_hp: Option<f64> = row.get(26)?;
    let outcome_wipe_phase: Option<String> = row.get(27)?;
    let parse_error: Option<String> = row.get(28)?;

    #[allow(clippy::cast_possible_truncation)]
    let outcome = match (
        outcome_name,
        outcome_mode,
        outcome_success,
        outcome_duration_ms,
    ) {
        (Some(encounter_name), Some(mode_raw), Some(success), Some(duration_ms)) => {
            Some(CachedOutcome {
                encounter_name,
                mode: mode_from_db(&mode_raw),
                success: success != 0,
                duration_ms: i64_to_u64(duration_ms),
                wipe_hp_percent: outcome_wipe_hp.map(|v| v as f32),
                wipe_phase_name: outcome_wipe_phase,
            })
        }
        _ => None,
    };

    Ok(ArchiveEntry {
        key,
        path,
        rel_path,
        boss_folder,
        timestamp,
        modified_unix_secs,
        size_bytes,
        format,
        evtc_date,
        revision,
        species_id,
        boss_name,
        category,
        approx_duration_secs,
        pinned,
        dps_report_url,
        wingman_imported,
        wingman_url,
        parse_error,
        outcome,
    })
}

fn format_to_db(format: LogFormat) -> &'static str {
    match format {
        LogFormat::Zevtc => "zevtc",
        LogFormat::Evtc => "evtc",
        LogFormat::EvtcZip => "evtc_zip",
    }
}

fn format_from_db(raw: &str) -> LogFormat {
    match raw {
        "evtc" => LogFormat::Evtc,
        "evtc_zip" => LogFormat::EvtcZip,
        _ => LogFormat::Zevtc,
    }
}

fn category_to_db(category: EncounterCategory) -> &'static str {
    match category {
        EncounterCategory::Raid => "raid",
        EncounterCategory::Strike => "strike",
        EncounterCategory::Fractal => "fractal",
        EncounterCategory::Convergence => "convergence",
        EncounterCategory::Golem => "golem",
        EncounterCategory::WvW => "wvw",
        EncounterCategory::Other => "other",
    }
}

fn category_from_db(raw: &str) -> EncounterCategory {
    match raw {
        "raid" => EncounterCategory::Raid,
        "strike" => EncounterCategory::Strike,
        "fractal" => EncounterCategory::Fractal,
        "convergence" => EncounterCategory::Convergence,
        "golem" => EncounterCategory::Golem,
        "wvw" => EncounterCategory::WvW,
        _ => EncounterCategory::Other,
    }
}

fn mode_to_db(mode: EncounterMode) -> &'static str {
    match mode {
        EncounterMode::Normal => "normal",
        EncounterMode::Challenge => "challenge",
        EncounterMode::LegendaryChallenge => "legendary",
    }
}

fn mode_from_db(raw: &str) -> EncounterMode {
    match raw {
        "challenge" => EncounterMode::Challenge,
        "legendary" => EncounterMode::LegendaryChallenge,
        _ => EncounterMode::Normal,
    }
}

fn u64_to_i64(value: u64) -> i64 {
    i64::try_from(value).unwrap_or(i64::MAX)
}

fn i64_to_u64(value: i64) -> u64 {
    u64::try_from(value).unwrap_or(0)
}

fn i64_to_usize(value: i64) -> usize {
    usize::try_from(value).unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use std::fs::File;
    use std::io::Write;

    use tempfile::tempdir;
    use zip::ZipWriter;
    use zip::write::SimpleFileOptions;

    use super::*;
    use crate::model::{
        CoreBoons, EncounterMeta, PhaseSummary, PlayerInfo, PlayerPhaseStats, Profession,
        TimelineData,
    };

    fn default_limits() -> StoreLimits {
        StoreLimits {
            report_max_entries: 100,
            report_max_bytes: 50 * 1024 * 1024,
            html_max_bytes: 50 * 1024 * 1024,
        }
    }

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

    fn sample_report(
        name: &str,
        mode: EncounterMode,
        success: bool,
        wipe_hp: Option<f32>,
    ) -> CompactReport {
        CompactReport {
            schema_version: CACHE_SCHEMA_VERSION,
            encounter: EncounterMeta {
                name: name.to_owned(),
                trigger_id: 43488,
                ei_log_id: 1,
                mode,
                success,
                targetless: false,
                duration_ms: 123_456,
                wipe_hp_percent: wipe_hp,
                wipe_phase_name: None,
                primary_target_name: Some(name.to_owned()),
                time_start_std: "2026-12-01 20:00:00 +01:00".to_owned(),
                arc_version: "EVTC20261201".to_owned(),
                ei_version: "3.34".to_owned(),
                recorded_by: "Tester".to_owned(),
                recorded_account: String::new(),
            },
            players: vec![PlayerInfo {
                name: "Gazoleene".to_owned(),
                account: "Alice.1234".to_owned(),
                group: 1,
                profession: Profession::Virtuoso,
            }],
            phases: vec![PhaseSummary {
                name: "Full Fight".to_owned(),
                start_ms: 0,
                end_ms: 123_456,
                breakbar_phase: false,
                target_indices: vec![0],
                sub_phases: Vec::new(),
                players: vec![PlayerPhaseStats {
                    player_index: 0,
                    target_dps: 22_802,
                    target_damage: 2_800_000,
                    target_power_dps: 20_000,
                    target_condi_dps: 2_802,
                    target_breakbar: 350.0,
                    all_dps: 24_716,
                    all_damage: 3_000_000,
                    all_breakbar: 400.0,
                    downs: 0,
                    deaths: 0,
                    resurrects: 1,
                    resurrect_time_ms: 1200,
                    damage_taken: 5000,
                    active_time_ms: 120_000,
                    boons_total: CoreBoons::default(),
                    boons_active: CoreBoons::default(),
                }],
            }],
            mechanics: Vec::new(),
            deaths: Vec::new(),
            downs: Vec::new(),
            got_ups: Vec::new(),
            timeline: TimelineData::default(),
        }
    }

    #[test]
    fn portable_rel_path_key_survives_moving_logs_dir() {
        let dir = tempdir().unwrap();
        let logs_a = dir.path().join("prefix_a/cbtlogs");
        let logs_b = dir.path().join("prefix_b/cbtlogs");
        let rel = "The Dragonvoid/20261202-230138.zevtc";
        write_zevtc(&logs_a.join(rel), 43488, 256);

        let mut store = MistLogStore::open(
            dir.path().join("mistlog.db"),
            &dir.path().join("cache"),
            default_limits(),
        )
        .unwrap();
        assert_eq!(store.rescan(&logs_a).unwrap().indexed_new, 1);
        let original = store.entries(Some(&logs_a)).unwrap().remove(0);
        assert_eq!(original.rel_path, rel);
        assert!(store.set_pinned(&original.key, true).unwrap());
        assert!(
            store
                .set_dps_report_url(&original.key, Some("https://dps.report/abc"))
                .unwrap()
        );

        fs::create_dir_all(logs_b.parent().unwrap()).unwrap();
        fs::rename(&logs_a, &logs_b).unwrap();
        let stats = store.rescan(&logs_b).unwrap();
        assert_eq!(stats.reused_cached, 1);
        assert_eq!(stats.indexed_new, 0);
        assert_eq!(stats.pruned_missing, 0);

        let moved = store.get_entry(&logs_b, &original.key).unwrap().unwrap();
        assert_eq!(moved.path, logs_b.join(rel));
        assert!(moved.pinned);
        assert_eq!(
            moved.dps_report_url.as_deref(),
            Some("https://dps.report/abc")
        );
    }

    #[test]
    fn corrupt_db_is_quarantined_and_reinitialized_cleanly() {
        let dir = tempdir().unwrap();
        let db_path = dir.path().join("mistlog.db");
        fs::write(&db_path, b"this is definitely not a sqlite database").unwrap();

        let store =
            MistLogStore::open(db_path.clone(), &dir.path().join("cache"), default_limits())
                .unwrap();
        assert_eq!(store.stats().unwrap().total_logs, 0);
        assert!(dir.path().join("mistlog.db.corrupt").exists());
        assert!(db_path.exists());
    }

    #[test]
    fn report_lru_eviction_and_clear_preserve_metadata_players_and_links() {
        let dir = tempdir().unwrap();
        let logs_dir = dir.path().join("cbtlogs");
        let a_path = logs_dir.join("HT/20261201-200000.zevtc");
        let b_path = logs_dir.join("HT/20261202-200000.zevtc");
        let c_path = logs_dir.join("HT/20261203-200000.zevtc");
        write_zevtc(&a_path, 43488, 128);
        write_zevtc(&b_path, 43488, 128);
        write_zevtc(&c_path, 43488, 128);

        let limits = StoreLimits {
            report_max_entries: 2,
            report_max_bytes: 50 * 1024 * 1024,
            html_max_bytes: 50 * 1024 * 1024,
        };
        let mut store = MistLogStore::open(
            dir.path().join("mistlog.db"),
            &dir.path().join("cache"),
            limits,
        )
        .unwrap();
        store.rescan(&logs_dir).unwrap();
        let scanned = scan_logs_dir(&logs_dir).unwrap();
        let k1 = store
            .put_report(
                &scanned[2],
                &sample_report(
                    "Harvest Temple CM",
                    EncounterMode::Challenge,
                    false,
                    Some(44.2),
                ),
            )
            .unwrap();
        let k2 = store
            .put_report(
                &scanned[1],
                &sample_report(
                    "Harvest Temple CM",
                    EncounterMode::Challenge,
                    false,
                    Some(12.5),
                ),
            )
            .unwrap();

        assert!(store.set_pinned(&k1, true).unwrap());
        assert!(
            store
                .set_dps_report_url(&k1, Some("https://dps.report/k1"))
                .unwrap()
        );
        assert!(store.set_wingman_imported(&k1, true).unwrap());

        // Touch k1 so k2 becomes LRU, then insert k3.
        assert!(store.get_report(&k1).unwrap().is_some());
        let k3 = store
            .put_report(
                &scanned[0],
                &sample_report("Harvest Temple CM", EncounterMode::Challenge, true, None),
            )
            .unwrap();

        assert!(store.get_report(&k1).unwrap().is_some());
        assert!(store.get_report(&k2).unwrap().is_none());
        assert!(store.get_report(&k3).unwrap().is_some());

        // Evicted k2 keeps its outcome and permanent log_players rows.
        let k2_entry = store.get_entry(&logs_dir, &k2).unwrap().unwrap();
        assert_eq!(
            k2_entry.outcome.as_ref().unwrap().wipe_hp_percent,
            Some(12.5)
        );
        let k2_players: i64 = store
            .conn
            .query_row(
                "SELECT COUNT(*) FROM log_players WHERE log_key = ?1",
                params![k2.as_str()],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(k2_players, 1);

        // Clear reports keeps pins, outcomes, upload URLs, and log_players intact.
        store.clear_reports().unwrap();
        assert_eq!(store.stats().unwrap().report_cache_count, 0);
        let k1_after = store.get_entry(&logs_dir, &k1).unwrap().unwrap();
        assert!(k1_after.pinned);
        assert_eq!(
            k1_after.dps_report_url.as_deref(),
            Some("https://dps.report/k1")
        );
        assert!(k1_after.wingman_imported);
        assert_eq!(
            k1_after.outcome.as_ref().unwrap().wipe_hp_percent,
            Some(44.2)
        );
    }

    #[test]
    fn stale_report_schema_version_invalidates_blob_only() {
        let dir = tempdir().unwrap();
        let db_path = dir.path().join("mistlog.db");
        let cache_root = dir.path().join("cache");
        let logs_dir = dir.path().join("cbtlogs");
        write_zevtc(&logs_dir.join("VG/20261201-200000.zevtc"), 15438, 128);

        let key = {
            let mut store =
                MistLogStore::open(db_path.clone(), &cache_root, default_limits()).unwrap();
            let scanned = scan_logs_dir(&logs_dir).unwrap();
            let key = store
                .put_report(
                    &scanned[0],
                    &sample_report("Vale Guardian", EncounterMode::Normal, true, None),
                )
                .unwrap();
            store.set_pinned(&key, true).unwrap();
            store
                .set_dps_report_url(&key, Some("https://dps.report/vg"))
                .unwrap();
            store
                .conn
                .execute(
                    "UPDATE logs SET report_schema_version = 1 WHERE key = ?1",
                    params![key.as_str()],
                )
                .unwrap();
            key
        };

        let mut reopened = MistLogStore::open(db_path, &cache_root, default_limits()).unwrap();
        assert!(reopened.get_report(&key).unwrap().is_none());
        let entry = reopened.get_entry(&logs_dir, &key).unwrap().unwrap();
        assert!(entry.pinned);
        assert_eq!(
            entry.dps_report_url.as_deref(),
            Some("https://dps.report/vg")
        );
        assert!(entry.outcome.as_ref().unwrap().success);
    }

    #[test]
    fn html_cache_enforces_lru_cap_and_preserves_scripts_dir() {
        let dir = tempdir().unwrap();
        let logs_dir = dir.path().join("cbtlogs");
        write_zevtc(&logs_dir.join("VG/20261201-200000.zevtc"), 15438, 128);
        write_zevtc(&logs_dir.join("VG/20261202-200000.zevtc"), 15438, 128);

        let limits = StoreLimits {
            report_max_entries: 10,
            report_max_bytes: 1024 * 1024,
            html_max_bytes: 120,
        };
        let mut store = MistLogStore::open(
            dir.path().join("mistlog.db"),
            &dir.path().join("cache"),
            limits,
        )
        .unwrap();
        store.rescan(&logs_dir).unwrap();
        let entries = store.entries(Some(&logs_dir)).unwrap();
        let k_new = entries[0].key.clone();
        let k_old = entries[1].key.clone();

        let script_file = store.scripts_dir().join("ei.js");
        fs::write(&script_file, b"console.log('keep');").unwrap();

        let src1 = dir.path().join("r1.html");
        let src2 = dir.path().join("r2.html");
        fs::write(&src1, vec![b'a'; 80]).unwrap();
        fs::write(&src2, vec![b'b'; 80]).unwrap();

        let p1 = store.put_html_file(&k_old, &src1).unwrap();
        assert!(p1.exists());
        let p2 = store.put_html_file(&k_new, &src2).unwrap();
        assert!(!p1.exists());
        assert!(p2.exists());
        assert!(script_file.exists());
        assert_eq!(store.stats().unwrap().html_cache_count, 1);
        assert_eq!(store.cached_html_paths().unwrap().len(), 1);

        store.clear_html().unwrap();
        assert!(!p2.exists());
        assert!(script_file.exists());
        assert_eq!(store.stats().unwrap().html_cache_count, 0);
    }

    #[test]
    fn guarded_delete_and_cascade_cleanup_reject_pinned_and_escape() {
        let dir = tempdir().unwrap();
        let logs_dir = dir.path().join("cbtlogs");
        let pinned_path = logs_dir.join("VG/20261201-200000.zevtc");
        let del_path = logs_dir.join("VG/20261202-200000.zevtc");
        write_zevtc(&pinned_path, 15438, 128);
        write_zevtc(&del_path, 15438, 256);

        let mut store = MistLogStore::open(
            dir.path().join("mistlog.db"),
            &dir.path().join("cache"),
            default_limits(),
        )
        .unwrap();
        store.rescan(&logs_dir).unwrap();
        let scanned = scan_logs_dir(&logs_dir).unwrap();
        let del_key = store
            .put_report(
                &scanned[0],
                &sample_report("Vale Guardian", EncounterMode::Normal, false, Some(80.0)),
            )
            .unwrap();
        let keep_key = CacheKey::from_log_entry(&scanned[1]);
        assert!(store.set_pinned(&keep_key, true).unwrap());

        let html_src = dir.path().join("del.html");
        fs::write(&html_src, b"<html></html>").unwrap();
        let html_path = store.put_html_file(&del_key, &html_src).unwrap();

        let pin_res = store.delete_single_entry(&logs_dir, &keep_key).unwrap();
        assert_eq!(pin_res.deleted_count, 0);
        assert_eq!(pin_res.failed.len(), 1);
        assert!(pinned_path.exists());

        let del_res = store.delete_single_entry(&logs_dir, &del_key).unwrap();
        assert_eq!(del_res.deleted_count, 1);
        assert_eq!(del_res.cache_entries_removed, 1);
        assert_eq!(del_res.html_entries_removed, 1);
        assert!(!del_path.exists());
        assert!(!html_path.exists());

        let remaining_players: i64 = store
            .conn
            .query_row("SELECT COUNT(*) FROM log_players", [], |row| row.get(0))
            .unwrap();
        assert_eq!(remaining_players, 0);
    }

    #[tokio::test]
    async fn store_worker_handles_concurrent_calls_and_shuts_down_cleanly() {
        let dir = tempdir().unwrap();
        let mut worker = StoreWorker::open(
            dir.path().join("mistlog.db"),
            dir.path().join("cache"),
            default_limits(),
        )
        .unwrap();
        let h1 = worker.handle();
        let h2 = worker.handle();

        let (r1, r2) = tokio::join!(h1.call(|s| s.stats()), h2.call(|s| s.entries(None)),);
        assert_eq!(r1.unwrap().total_logs, 0);
        assert_eq!(r2.unwrap().len(), 0);

        worker.shutdown();
        assert!(matches!(
            h1.call(|s| s.stats()).await,
            Err(MistLogError::StoreClosed)
        ));
    }

    #[test]
    fn rescan_prunes_deleted_files_cascades_players_and_unlinks_html() {
        let dir = tempdir().unwrap();
        let logs_dir = dir.path().join("cbtlogs");
        let keep_path = logs_dir.join("VG/20261201-200000.zevtc");
        let gone_path = logs_dir.join("VG/20261202-200000.zevtc");
        write_zevtc(&keep_path, 15438, 128);
        write_zevtc(&gone_path, 15438, 128);

        let mut store = MistLogStore::open(
            dir.path().join("mistlog.db"),
            &dir.path().join("cache"),
            default_limits(),
        )
        .unwrap();
        store.rescan(&logs_dir).unwrap();
        let scanned = scan_logs_dir(&logs_dir).unwrap();
        let gone_key = store
            .put_report(
                &scanned[0],
                &sample_report("Vale Guardian", EncounterMode::Normal, false, Some(60.0)),
            )
            .unwrap();
        let html_src = dir.path().join("gone.html");
        fs::write(&html_src, b"<html>gone</html>").unwrap();
        let html_path = store.put_html_file(&gone_key, &html_src).unwrap();
        assert!(html_path.exists());

        fs::remove_file(&gone_path).unwrap();
        let stats = store.rescan(&logs_dir).unwrap();
        assert_eq!(stats.pruned_missing, 1);
        assert_eq!(stats.reused_cached, 1);
        assert_eq!(stats.total_entries, 1);
        assert!(!html_path.exists());

        let player_count: i64 = store
            .conn
            .query_row(
                "SELECT COUNT(*) FROM log_players WHERE log_key = ?1",
                params![gone_key.as_str()],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(player_count, 0);
    }

    #[test]
    fn index_single_file_carries_over_pin_and_upload_links_on_in_place_update() {
        let dir = tempdir().unwrap();
        let logs_dir = dir.path().join("cbtlogs");
        let log_path = logs_dir.join("HT/20261202-230138.zevtc");
        write_zevtc(&log_path, 43488, 128);

        let mut store = MistLogStore::open(
            dir.path().join("mistlog.db"),
            &dir.path().join("cache"),
            default_limits(),
        )
        .unwrap();
        let first = store
            .index_single_file(&logs_dir, &log_path)
            .unwrap()
            .unwrap();
        assert!(store.set_pinned(&first.key, true).unwrap());
        assert!(
            store
                .set_dps_report_url(&first.key, Some("https://dps.report/ht"))
                .unwrap()
        );
        assert!(store.set_wingman_imported(&first.key, true).unwrap());

        // Overwrite the same rel_path with a different size so CacheKey changes.
        write_zevtc(&log_path, 43488, 512);
        let updated = store
            .index_single_file(&logs_dir, &log_path)
            .unwrap()
            .unwrap();
        assert_ne!(updated.key, first.key);
        assert!(updated.pinned);
        assert_eq!(
            updated.dps_report_url.as_deref(),
            Some("https://dps.report/ht")
        );
        assert!(updated.wingman_imported);
        assert_eq!(store.stats().unwrap().total_logs, 1);
    }

    #[test]
    fn update_limits_immediately_trims_reports_and_html_preserving_metadata_and_scripts() {
        let dir = tempdir().unwrap();
        let logs_dir = dir.path().join("cbtlogs");
        write_zevtc(&logs_dir.join("HT/20261201-200000.zevtc"), 43488, 128);
        write_zevtc(&logs_dir.join("HT/20261202-200000.zevtc"), 43488, 128);
        write_zevtc(&logs_dir.join("HT/20261203-200000.zevtc"), 43488, 128);

        let mut store = MistLogStore::open(
            dir.path().join("mistlog.db"),
            &dir.path().join("cache"),
            default_limits(),
        )
        .unwrap();
        store.rescan(&logs_dir).unwrap();
        let scanned = scan_logs_dir(&logs_dir).unwrap();
        let k1 = store
            .put_report(
                &scanned[2],
                &sample_report("HT 1", EncounterMode::Challenge, false, Some(70.0)),
            )
            .unwrap();
        let k2 = store
            .put_report(
                &scanned[1],
                &sample_report("HT 2", EncounterMode::Challenge, false, Some(50.0)),
            )
            .unwrap();
        let k3 = store
            .put_report(
                &scanned[0],
                &sample_report("HT 3", EncounterMode::Challenge, true, None),
            )
            .unwrap();

        let script = store.scripts_dir().join("ei.css");
        fs::write(&script, b"body{}").unwrap();
        let h1_src = dir.path().join("h1.html");
        let h2_src = dir.path().join("h2.html");
        fs::write(&h1_src, vec![b'x'; 60]).unwrap();
        fs::write(&h2_src, vec![b'y'; 60]).unwrap();
        let h1 = store.put_html_file(&k1, &h1_src).unwrap();
        let h2 = store.put_html_file(&k2, &h2_src).unwrap();

        store
            .update_limits(StoreLimits {
                report_max_entries: 1,
                report_max_bytes: 50 * 1024 * 1024,
                html_max_bytes: 70,
            })
            .unwrap();

        assert!(store.get_report(&k1).unwrap().is_none());
        assert!(store.get_report(&k2).unwrap().is_none());
        assert!(store.get_report(&k3).unwrap().is_some());
        assert_eq!(store.stats().unwrap().report_cache_count, 1);
        assert_eq!(store.stats().unwrap().total_logs, 3);
        assert_eq!(
            store
                .get_entry(&logs_dir, &k1)
                .unwrap()
                .unwrap()
                .outcome
                .unwrap()
                .wipe_hp_percent,
            Some(70.0)
        );
        assert!(!h1.exists());
        assert!(h2.exists());
        assert!(script.exists());
    }

    #[test]
    fn v1_to_v2_migration_adds_parse_error_and_put_report_clears_it() {
        let dir = tempdir().unwrap();
        let db_path = dir.path().join("mistlog.db");
        let cache_root = dir.path().join("cache");
        let logs_dir = dir.path().join("cbtlogs");
        write_zevtc(&logs_dir.join("HT/20261202-221620.zevtc"), 43488, 128);
        let scanned = scan_logs_dir(&logs_dir).unwrap();
        let key = CacheKey::from_log_entry(&scanned[0]);

        // Create a v1 database without the `parse_error` column.
        {
            let conn = Connection::open(&db_path).unwrap();
            conn.execute_batch(
                "CREATE TABLE meta (key TEXT PRIMARY KEY, int_val INTEGER NOT NULL);
                 INSERT INTO meta (key, int_val) VALUES ('next_access_seq', 1);
                 CREATE TABLE logs (
                     key TEXT PRIMARY KEY, rel_path TEXT NOT NULL UNIQUE, boss_folder TEXT,
                     ts_year INTEGER, ts_month INTEGER, ts_day INTEGER,
                     ts_hour INTEGER, ts_minute INTEGER, ts_second INTEGER,
                     modified_unix_secs INTEGER NOT NULL, size_bytes INTEGER NOT NULL,
                     format TEXT NOT NULL, evtc_date TEXT, revision INTEGER,
                     species_id INTEGER, boss_name TEXT NOT NULL, category TEXT NOT NULL,
                     approx_duration_secs INTEGER, pinned INTEGER NOT NULL DEFAULT 0,
                     dps_report_url TEXT, wingman_imported INTEGER NOT NULL DEFAULT 0,
                     outcome_name TEXT, outcome_mode TEXT, outcome_success INTEGER,
                     outcome_duration_ms INTEGER, outcome_wipe_hp REAL, recorded_by TEXT,
                     report_schema_version INTEGER, report_blob BLOB,
                     report_bytes INTEGER NOT NULL DEFAULT 0,
                     report_access_seq INTEGER NOT NULL DEFAULT 0,
                     html_cached INTEGER NOT NULL DEFAULT 0,
                     html_bytes INTEGER NOT NULL DEFAULT 0,
                     html_access_seq INTEGER NOT NULL DEFAULT 0
                 );
                 CREATE TABLE log_players (
                     log_key TEXT NOT NULL REFERENCES logs(key) ON DELETE CASCADE,
                     player_index INTEGER NOT NULL,
                     account TEXT NOT NULL,
                     character_name TEXT NOT NULL,
                     profession TEXT NOT NULL,
                     subgroup INTEGER NOT NULL,
                     target_dps INTEGER NOT NULL,
                     all_dps INTEGER NOT NULL,
                     target_breakbar REAL NOT NULL,
                     PRIMARY KEY (log_key, player_index)
                 );
                 PRAGMA user_version = 1;",
            )
            .unwrap();
        }

        let mut store = MistLogStore::open(db_path, &cache_root, default_limits()).unwrap();
        let version: i64 = store
            .conn
            .query_row("PRAGMA user_version;", [], |row| row.get(0))
            .unwrap();
        assert_eq!(version, DB_SCHEMA_VERSION);

        store.rescan(&logs_dir).unwrap();
        assert!(
            store
                .set_parse_error(&key, Some("No valid targets found for full log phase"))
                .unwrap()
        );
        let flagged = store.get_entry(&logs_dir, &key).unwrap().unwrap();
        assert_eq!(
            flagged.parse_error.as_deref(),
            Some("No valid targets found for full log phase")
        );

        let mut report = sample_report("Harvest Temple", EncounterMode::Normal, false, Some(99.0));
        report.encounter.wipe_phase_name = Some("Purification 2".to_owned());
        let _ = store.put_report(&scanned[0], &report).unwrap();
        let cleared = store.get_entry(&logs_dir, &key).unwrap().unwrap();
        assert_eq!(cleared.parse_error, None);
        assert_eq!(
            cleared
                .outcome
                .as_ref()
                .and_then(|o| o.wipe_phase_name.as_deref()),
            Some("Purification 2")
        );
    }

    #[test]
    fn cleanup_rejects_symlinks_pointing_outside_root() {
        let dir = tempdir().unwrap();
        let logs_dir = dir.path().join("cbtlogs");
        let outside_file = dir.path().join("outside.zevtc");
        let link_path = logs_dir.join("VG/20261202-200000.zevtc");
        write_zevtc(&outside_file, 15438, 128);
        write_zevtc(&link_path, 15438, 128);

        let mut store = MistLogStore::open(
            dir.path().join("mistlog.db"),
            &dir.path().join("cache"),
            default_limits(),
        )
        .unwrap();
        store.rescan(&logs_dir).unwrap();
        let entry = store.entries(Some(&logs_dir)).unwrap().remove(0);

        fs::remove_file(&link_path).unwrap();
        if let Err(err) = std::os::windows::fs::symlink_file(&outside_file, &link_path) {
            if err.raw_os_error() == Some(1314) {
                // ERROR_PRIVILEGE_NOT_HELD on unprivileged Windows without Developer Mode.
                return;
            }
            panic!("failed to create test symlink: {err}");
        }

        let canonical_root = fs::canonicalize(&logs_dir).unwrap();
        assert!(validate_cleanup_target(&canonical_root, &link_path).is_err());

        let plan = store
            .build_cleanup_plan(&logs_dir, &ArchiveFilter::default(), 0)
            .unwrap();
        assert_eq!(plan.targets, []);
        assert_eq!(plan.skipped_outside_root_count, 1);

        let forged = CleanupPlan {
            logs_root: canonical_root,
            targets: vec![CleanupTarget {
                key: entry.key,
                path: link_path.clone(),
                size_bytes: entry.size_bytes,
                boss_name: entry.boss_name,
            }],
            total_bytes: entry.size_bytes,
            skipped_pinned_count: 0,
            skipped_outside_root_count: 0,
        };
        let report = store.execute_cleanup(&forged).unwrap();
        assert_eq!(report.deleted_count, 0);
        assert_eq!(report.failed.len(), 1);
        assert!(fs::symlink_metadata(&link_path).is_ok());
        assert!(outside_file.exists());
    }

    #[test]
    fn execute_cleanup_preserves_partial_success_when_one_target_fails() {
        let dir = tempdir().unwrap();
        let logs_dir = dir.path().join("logs");
        let p_ok = logs_dir.join("VG/20261201-200000.zevtc");
        let p_missing = logs_dir.join("VG/20261202-200000.zevtc");
        write_zevtc(&p_ok, 15438, 64);
        write_zevtc(&p_missing, 15438, 64);

        let mut store = MistLogStore::open(
            dir.path().join("mistlog.db"),
            &dir.path().join("cache"),
            default_limits(),
        )
        .unwrap();
        store.rescan(&logs_dir).unwrap();

        let plan = store
            .build_cleanup_plan(&logs_dir, &ArchiveFilter::default(), 0)
            .unwrap();
        assert_eq!(plan.targets.len(), 2);

        // Simulate external deletion or lock between dry-run plan and execution.
        fs::remove_file(&p_missing).unwrap();

        let report = store.execute_cleanup(&plan).unwrap();
        assert_eq!(report.deleted_count, 1);
        assert_eq!(report.failed.len(), 1);
        assert!(!p_ok.exists());
        assert_eq!(store.stats().unwrap().total_logs, 1);
    }

    #[test]
    fn set_wingman_result_persists_url_carries_over_and_resolves_recorded_account() {
        let dir = tempdir().unwrap();
        let logs_dir = dir.path().join("logs");
        let log_path = logs_dir.join("HT/20261202-230138.zevtc");
        write_zevtc(&log_path, 43488, 64);

        let mut store = MistLogStore::open(
            dir.path().join("mistlog.db"),
            &dir.path().join("cache"),
            default_limits(),
        )
        .unwrap();
        let first = store
            .index_single_file(&logs_dir, &log_path)
            .unwrap()
            .unwrap();
        let log_entry = LogEntry {
            path: log_path.clone(),
            rel_path: first.rel_path.clone(),
            boss_folder: first.boss_folder.clone(),
            timestamp: first.timestamp,
            modified_unix_secs: first.modified_unix_secs,
            size_bytes: first.size_bytes,
            format: first.format,
        };
        let mut report = sample_report(
            "Harvest Temple",
            EncounterMode::Challenge,
            false,
            Some(50.0),
        );
        report.encounter.recorded_by = "Gazoleene".to_owned();
        let key = store.put_report(&log_entry, &report).unwrap();

        let recorder_account = store.get_recorded_account(&key).unwrap();
        assert_eq!(recorder_account.as_deref(), Some("Alice.1234"));

        let wm_url = "https://gw2wingman.nevermindcreations.de/log/abc123";
        assert!(store.set_wingman_result(&key, true, Some(wm_url)).unwrap());
        // Updating with None preserves existing wingman_url.
        assert!(store.set_wingman_result(&key, true, None).unwrap());
        let saved = store.get_entry(&logs_dir, &key).unwrap().unwrap();
        assert!(saved.wingman_imported);
        assert_eq!(saved.wingman_url.as_deref(), Some(wm_url));

        // Rewrite file with new size and verify carry-over keeps wingman_url.
        write_zevtc(&log_path, 43488, 128);
        let mut raw = fs::read(&log_path).unwrap();
        raw.extend_from_slice(&[0u8; 64]);
        fs::write(&log_path, raw).unwrap();
        let updated = store
            .index_single_file(&logs_dir, &log_path)
            .unwrap()
            .unwrap();
        assert_ne!(updated.key, key);
        assert!(updated.wingman_imported);
        assert_eq!(updated.wingman_url.as_deref(), Some(wm_url));
    }

    #[test]
    fn set_wingman_result_preserves_existing_permalink_and_carries_over_on_rescan() {
        let dir = tempdir().unwrap();
        let logs_dir = dir.path().join("logs");
        let log_path = logs_dir.join("vg/20261231-200000.zevtc");
        write_zevtc(&log_path, 15438, 128);

        let mut store = MistLogStore::open(
            dir.path().join("mistlog.db"),
            &dir.path().join("cache"),
            default_limits(),
        )
        .unwrap();
        store.rescan(&logs_dir).unwrap();
        let entry = store.entries(Some(&logs_dir)).unwrap().remove(0);

        let url = "https://gw2wingman.nevermindcreations.de/log/vg_1";
        assert!(
            store
                .set_wingman_result(&entry.key, true, Some(url))
                .unwrap()
        );
        assert!(store.set_wingman_result(&entry.key, true, None).unwrap());

        let refreshed = store.get_entry(&logs_dir, &entry.key).unwrap().unwrap();
        assert!(refreshed.wingman_imported);
        assert_eq!(refreshed.wingman_url.as_deref(), Some(url));
    }

    #[test]
    #[allow(clippy::too_many_lines)]
    fn migrates_v3_database_through_v5_and_falls_back_to_recent_recorded_account() {
        let dir = tempdir().unwrap();
        let db_path = dir.path().join("mistlog.db");
        let logs_dir = dir.path().join("logs");
        let parsed_path = logs_dir.join("vg/20261231-190000.zevtc");
        let unparsed_path = logs_dir.join("vg/20261231-200000.zevtc");
        write_zevtc(&parsed_path, 15438, 128);
        write_zevtc(&unparsed_path, 15438, 192);

        // Seed a realistic v3 schema without wingman_url or recorded_account.
        {
            let conn = Connection::open(&db_path).unwrap();
            conn.execute_batch(
                "CREATE TABLE meta (key TEXT PRIMARY KEY, int_val INTEGER NOT NULL);
                 INSERT INTO meta (key, int_val) VALUES ('next_access_seq', 1);
                 CREATE TABLE logs (
                     key TEXT PRIMARY KEY,
                     rel_path TEXT NOT NULL UNIQUE,
                     boss_folder TEXT,
                     ts_year INTEGER,
                     ts_month INTEGER,
                     ts_day INTEGER,
                     ts_hour INTEGER,
                     ts_minute INTEGER,
                     ts_second INTEGER,
                     modified_unix_secs INTEGER NOT NULL,
                     size_bytes INTEGER NOT NULL,
                     format TEXT NOT NULL,
                     evtc_date TEXT,
                     revision INTEGER,
                     species_id INTEGER,
                     boss_name TEXT NOT NULL,
                     category TEXT NOT NULL,
                     approx_duration_secs INTEGER,
                     pinned INTEGER NOT NULL DEFAULT 0,
                     dps_report_url TEXT,
                     wingman_imported INTEGER NOT NULL DEFAULT 0,
                     parse_error TEXT,
                     outcome_name TEXT,
                     outcome_mode TEXT,
                     outcome_success INTEGER,
                     outcome_duration_ms INTEGER,
                     outcome_wipe_hp REAL,
                     outcome_wipe_phase TEXT,
                     recorded_by TEXT,
                     report_schema_version INTEGER,
                     report_blob BLOB,
                     report_bytes INTEGER NOT NULL DEFAULT 0,
                     report_access_seq INTEGER NOT NULL DEFAULT 0,
                     html_cached INTEGER NOT NULL DEFAULT 0,
                     html_bytes INTEGER NOT NULL DEFAULT 0,
                     html_access_seq INTEGER NOT NULL DEFAULT 0
                 );
                 CREATE TABLE log_players (
                     log_key TEXT NOT NULL REFERENCES logs(key) ON DELETE CASCADE,
                     player_index INTEGER NOT NULL,
                     account TEXT NOT NULL,
                     character_name TEXT NOT NULL,
                     profession TEXT NOT NULL,
                     subgroup INTEGER NOT NULL,
                     target_dps INTEGER NOT NULL,
                     all_dps INTEGER NOT NULL,
                     target_breakbar REAL NOT NULL,
                     PRIMARY KEY (log_key, player_index)
                 );
                 PRAGMA user_version = 3;",
            )
            .unwrap();
        }

        let mut store =
            MistLogStore::open(db_path.clone(), &dir.path().join("cache"), default_limits())
                .unwrap();
        let version: i64 = store
            .conn
            .query_row("PRAGMA user_version;", [], |row| row.get(0))
            .unwrap();
        assert_eq!(version, 5);

        let parsed_arch = store
            .index_single_file(&logs_dir, &parsed_path)
            .unwrap()
            .unwrap();
        let unparsed_arch = store
            .index_single_file(&logs_dir, &unparsed_path)
            .unwrap()
            .unwrap();

        let parsed_entry = LogEntry {
            path: parsed_path.clone(),
            rel_path: parsed_arch.rel_path,
            boss_folder: parsed_arch.boss_folder,
            timestamp: parsed_arch.timestamp,
            modified_unix_secs: parsed_arch.modified_unix_secs,
            size_bytes: parsed_arch.size_bytes,
            format: parsed_arch.format,
        };
        let mut report = sample_report("Vale Guardian", EncounterMode::Normal, true, None);
        report.encounter.recorded_by = "FilteredOutSpec".to_owned();
        report.encounter.recorded_account = "Direct.9999".to_owned();
        let parsed_key = store.put_report(&parsed_entry, &report).unwrap();

        assert_eq!(
            store.get_recorded_account(&parsed_key).unwrap().as_deref(),
            Some("Direct.9999")
        );
        // Unparsed pull falls back to the most recent known non-empty recorder account.
        assert_eq!(
            store
                .get_recorded_account(&unparsed_arch.key)
                .unwrap()
                .as_deref(),
            Some("Direct.9999")
        );
    }
}
