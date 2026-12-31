use std::collections::{HashMap, HashSet, VecDeque};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, PoisonError, RwLock};
use std::time::{Duration, Instant};

use mistlog_core::{
    AppConfig, ArchiveEntry, BatchItemOutput, CacheKey, CompactReport, EiManager, EiReleaseInfo,
    EiRunner, EiRuntimeStatus, LogEntry, LogParser, LogWatcher, LogWatcherConfig, MistLogError,
    ResolvedLogDir, StoreHandle, StoreLimits, StoreSnapshot, StoreWorker, WatcherEvent,
    open_in_shell, parse_and_normalize_file, resolve_logs_dir,
};
use tokio::runtime::{Builder, Runtime};
use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;
use windows::Win32::Foundation::{HWND, LPARAM, WPARAM};

pub const WINDOW_MAIN_TITLE: &str = "MistLog";
pub const WINDOW_SUMMARY_TITLE: &str = "MistLog - Encounter Summary";
pub const WINDOW_SETTINGS_TITLE: &str = "MistLog - Settings";

const WM_KEYDOWN: u32 = 0x0100;
const VK_ESCAPE: usize = 0x1B;
const BACKLOG_STARTUP_DELAY: Duration = Duration::from_secs(6);
const BACKLOG_PACE_DELAY: Duration = Duration::from_millis(750);
const MAX_BATCH_CHUNK_SIZE: usize = 25;

static MAIN_OPEN: AtomicBool = AtomicBool::new(false);
static SUMMARY_UNDOCKED: AtomicBool = AtomicBool::new(false);
static UNDOCKED_OPEN: AtomicBool = AtomicBool::new(false);
static SETTINGS_OPEN: AtomicBool = AtomicBool::new(false);
static RUNTIME: Mutex<Option<AddonRuntime>> = Mutex::new(None);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum JobPriority {
    High,
    Low,
}

#[derive(Debug, Clone)]
#[allow(dead_code)]
pub enum EngineCommand {
    RescanArchive,
    SelectLog(CacheKey),
    ParseLog {
        key: CacheKey,
        priority: JobPriority,
    },
    GenerateHtml {
        key: CacheKey,
        open_after: bool,
    },
    DeleteSingleLog(CacheKey),
    TogglePin(CacheKey),
    ProbeEiHealth,
    StartBatchParse {
        keys: Vec<CacheKey>,
    },
    CancelBatchParse,
    CheckEiUpdates,
    InstallOrUpdateEi,
    ApplyConfig(AppConfig),
    ClearReportCache,
    ClearHtmlCache,
}

#[derive(Debug)]
#[allow(clippy::struct_excessive_bools)]
pub struct UiSnapshot {
    pub config: AppConfig,
    pub config_revision: u64,
    pub resolved_logs_dir: Option<ResolvedLogDir>,
    pub logs_error: Option<String>,
    pub archive_entries: Arc<Vec<ArchiveEntry>>,
    pub total_archive_bytes: u64,
    pub report_cache_count: usize,
    pub html_cache_count: usize,
    pub html_cache_bytes: u64,
    pub html_cached_paths: Arc<HashMap<CacheKey, PathBuf>>,
    pub ei_status: Option<EiRuntimeStatus>,
    pub ei_latest_release: Option<EiReleaseInfo>,
    pub ei_update_available: bool,
    pub ei_install_in_progress: bool,
    pub ei_action_message: Option<String>,
    pub active_key: Option<CacheKey>,
    pub active_report: Option<Arc<CompactReport>>,
    pub parsing_key: Option<CacheKey>,
    pub parse_in_progress: Option<String>,
    pub parse_error: Option<String>,
    pub delete_error: Option<String>,
    pub config_error: Option<String>,
    pub html_generating: bool,
    pub html_generating_key: Option<CacheKey>,
    pub batch_progress: Option<(usize, usize)>,
    pub watcher_active: bool,
    pub startup_complete: bool,
}

impl UiSnapshot {
    fn initial() -> Self {
        Self {
            config: AppConfig::default(),
            config_revision: 0,
            resolved_logs_dir: None,
            logs_error: None,
            archive_entries: Arc::new(Vec::new()),
            total_archive_bytes: 0,
            report_cache_count: 0,
            html_cache_count: 0,
            html_cache_bytes: 0,
            html_cached_paths: Arc::new(HashMap::new()),
            ei_status: None,
            ei_latest_release: None,
            ei_update_available: false,
            ei_install_in_progress: false,
            ei_action_message: None,
            active_key: None,
            active_report: None,
            parsing_key: None,
            parse_in_progress: None,
            parse_error: None,
            delete_error: None,
            config_error: None,
            html_generating: false,
            html_generating_key: None,
            batch_progress: None,
            watcher_active: false,
            startup_complete: false,
        }
    }
}

pub struct AddonRuntime {
    tokio_rt: Option<Runtime>,
    cancel: CancellationToken,
    snapshot: Arc<RwLock<UiSnapshot>>,
    cmd_tx: mpsc::UnboundedSender<EngineCommand>,
    reverts: Vec<Box<dyn FnOnce() + Send>>,
}

impl AddonRuntime {
    pub fn start(addon_dir: PathBuf, game_dir: Option<PathBuf>) -> Result<Self, std::io::Error> {
        let tokio_rt = Builder::new_multi_thread()
            .worker_threads(2)
            .thread_name("mistlog-worker")
            .enable_all()
            .build()?;

        let cancel = CancellationToken::new();
        let snapshot = Arc::new(RwLock::new(UiSnapshot::initial()));
        let (cmd_tx, cmd_rx) = mpsc::unbounded_channel();

        let engine_snapshot = Arc::clone(&snapshot);
        let engine_cancel = cancel.clone();
        tokio_rt.spawn(run_engine(
            addon_dir,
            game_dir,
            engine_snapshot,
            cmd_rx,
            engine_cancel,
        ));

        Ok(Self {
            tokio_rt: Some(tokio_rt),
            cancel,
            snapshot,
            cmd_tx,
            reverts: Vec::new(),
        })
    }

    pub fn push_revert(&mut self, revert: impl FnOnce() + Send + 'static) {
        self.reverts.push(Box::new(revert));
    }
}

impl Drop for AddonRuntime {
    fn drop(&mut self) {
        for revert in self.reverts.drain(..).rev() {
            revert();
        }
        MAIN_OPEN.store(false, Ordering::Release);
        UNDOCKED_OPEN.store(false, Ordering::Release);
        SETTINGS_OPEN.store(false, Ordering::Release);
        self.cancel.cancel();
        if let Some(rt) = self.tokio_rt.take() {
            rt.shutdown_timeout(Duration::from_secs(2));
        }
    }
}

enum WorkItem {
    Parse {
        key: CacheKey,
        entry: LogEntry,
        label: String,
        priority: JobPriority,
        auto_select: bool,
        auto_html: bool,
    },
    Html {
        key: CacheKey,
        path: PathBuf,
        open_after: bool,
    },
}

impl WorkItem {
    fn key(&self) -> &CacheKey {
        match self {
            Self::Parse { key, .. } | Self::Html { key, .. } => key,
        }
    }

    fn is_html(&self) -> bool {
        matches!(self, Self::Html { .. })
    }

    fn priority(&self) -> JobPriority {
        match self {
            Self::Parse { priority, .. } => *priority,
            Self::Html { .. } => JobPriority::High,
        }
    }
}

enum InternalEvent {
    ParseFinished {
        key: CacheKey,
        priority: JobPriority,
        auto_select: bool,
        auto_html: bool,
        log_path: PathBuf,
        snapshot: Option<StoreSnapshot>,
        result: Box<mistlog_core::Result<CompactReport>>,
    },
    HtmlFinished {
        open_after: bool,
        snapshot: Option<StoreSnapshot>,
        result: mistlog_core::Result<PathBuf>,
    },
    EiReleaseChecked(mistlog_core::Result<EiReleaseInfo>),
    EiInstallFinished {
        result: mistlog_core::Result<(String, EiRuntimeStatus)>,
    },
    BatchItemFinished {
        key: CacheKey,
        snapshot: Option<StoreSnapshot>,
        result: Box<mistlog_core::Result<CompactReport>>,
    },
    BatchFinished {
        cancelled: bool,
        remaining: Vec<WorkItem>,
        error: Option<String>,
    },
    WakeScheduler,
}

struct ActiveJob {
    key: CacheKey,
    batch_keys: VecDeque<CacheKey>,
    is_html: bool,
    priority: JobPriority,
    preempted: bool,
    cancel: CancellationToken,
}

struct EngineContext {
    addon_dir: PathBuf,
    game_dir: Option<PathBuf>,
    config: AppConfig,
    resolved_logs_dir: Option<ResolvedLogDir>,
    store: Option<StoreWorker>,
    entries: Vec<ArchiveEntry>,
    ei_manager: Option<Arc<EiManager>>,
    ei_status: Option<EiRuntimeStatus>,
    ei_latest_release: Option<EiReleaseInfo>,
    ei_install_in_progress: bool,
    watcher: Option<LogWatcher>,
    watcher_rx: Option<mpsc::UnboundedReceiver<WatcherEvent>>,
    high_queue: VecDeque<WorkItem>,
    low_queue: VecDeque<WorkItem>,
    active_job: Option<ActiveJob>,
    backlog_ready_at: Option<Instant>,
    backlog_wake_scheduled: bool,
    batch_total: usize,
    batch_done: usize,
    snapshot: Arc<RwLock<UiSnapshot>>,
    internal_tx: mpsc::UnboundedSender<InternalEvent>,
    root_cancel: CancellationToken,
}

fn lock_unpoisoned<T>(mutex: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

fn update_snapshot(snapshot: &RwLock<UiSnapshot>, f: impl FnOnce(&mut UiSnapshot)) {
    if let Ok(mut guard) = snapshot.write() {
        f(&mut guard);
    }
}

fn is_newer_tag(installed: Option<&str>, latest_tag: &str) -> bool {
    let Some(inst) = installed else {
        return true;
    };
    let clean_inst = inst.trim().trim_start_matches('v');
    let clean_latest = latest_tag.trim().trim_start_matches('v');
    !clean_latest.is_empty() && clean_inst != clean_latest
}

fn log_entry_from_archive(entry: &ArchiveEntry) -> LogEntry {
    LogEntry {
        path: entry.path.clone(),
        rel_path: entry.rel_path.clone(),
        boss_folder: entry.boss_folder.clone(),
        timestamp: entry.timestamp,
        modified_unix_secs: entry.modified_unix_secs,
        size_bytes: entry.size_bytes,
        format: entry.format,
    }
}

fn format_archive_label(entry: &ArchiveEntry) -> String {
    if let Some(ts) = entry.timestamp {
        format!("{} ({ts})", entry.boss_name)
    } else {
        entry.boss_name.clone()
    }
}

fn ei_executable_from_status(status: Option<&EiRuntimeStatus>) -> Option<PathBuf> {
    match status {
        Some(EiRuntimeStatus::Ready { executable, .. }) => Some(executable.clone()),
        _ => None,
    }
}

fn ei_installed_version(
    status: Option<&EiRuntimeStatus>,
    mgr: Option<&EiManager>,
) -> Option<String> {
    match status {
        Some(EiRuntimeStatus::Ready {
            version: Some(ver), ..
        }) => Some(ver.clone()),
        _ => mgr.and_then(EiManager::installed_version),
    }
}

impl EngineContext {
    fn store_handle(&self) -> Option<StoreHandle> {
        self.store.as_ref().map(StoreWorker::handle)
    }

    async fn run_initial_rescan(&mut self, initial_error: Option<String>) -> Option<String> {
        let mut scan_error = initial_error;
        if let Some(handle) = self.store_handle() {
            let logs_dir = self.resolved_logs_dir.as_ref().map(|r| r.path.clone());
            match handle
                .call(move |store| {
                    if let Some(dir) = logs_dir.as_deref() {
                        let stats = store.rescan(dir)?;
                        tracing::info!(
                            logs_dir = %dir.display(),
                            total = stats.total_entries,
                            new = stats.indexed_new,
                            reused = stats.reused_cached,
                            pruned = stats.pruned_missing,
                            "initial archive scan complete"
                        );
                    }
                    store.snapshot(logs_dir.as_deref())
                })
                .await
            {
                Ok(snap) => self.apply_store_snapshot(snap),
                Err(err) => {
                    tracing::warn!(error = %err, "initial archive scan failed");
                    scan_error = Some(err.to_string());
                }
            }
        }
        scan_error
    }

    async fn probe_startup_ei(&mut self) {
        let Some(manager) = self.ei_manager.clone() else {
            return;
        };
        let status = manager.probe_health(&self.config).await;
        tracing::info!(?status, "probed GW2EICLI runtime health");
        let is_ready = matches!(status, EiRuntimeStatus::Ready { .. });
        self.ei_status = Some(status.clone());
        update_snapshot(&self.snapshot, |snap| snap.ei_status = Some(status));
        if is_ready {
            self.maybe_enqueue_idle_backlog();
        }
        self.spawn_ei_update_check();
    }

    fn apply_store_snapshot(&mut self, snap: StoreSnapshot) {
        self.entries = snap.entries;
        let entries = Arc::new(self.entries.clone());
        let html_paths = Arc::new(snap.html_cached_paths);
        let stats = snap.stats;

        update_snapshot(&self.snapshot, |ui| {
            ui.archive_entries = entries;
            ui.total_archive_bytes = stats.total_archive_bytes;
            ui.report_cache_count = stats.report_cache_count;
            ui.html_cache_count = stats.html_cache_count;
            ui.html_cache_bytes = stats.html_cache_bytes;
            ui.html_cached_paths = html_paths;
        });
    }

    fn publish_batch_progress(&self) {
        let progress = if self.batch_total > 0
            && (self.low_queue.iter().any(|item| !item.is_html())
                || self
                    .active_job
                    .as_ref()
                    .is_some_and(|job| job.priority == JobPriority::Low))
        {
            Some((self.batch_done, self.batch_total))
        } else {
            None
        };
        update_snapshot(&self.snapshot, |snap| {
            snap.batch_progress = progress;
        });
    }

    fn restart_watcher(&mut self) {
        self.watcher = None;
        self.watcher_rx = None;

        let Some(resolved) = self.resolved_logs_dir.as_ref() else {
            update_snapshot(&self.snapshot, |snap| snap.watcher_active = false);
            return;
        };

        match LogWatcher::start(
            &resolved.path,
            LogWatcherConfig::default(),
            &self.root_cancel,
        ) {
            Ok((watcher, rx)) => {
                tracing::info!(logs_dir = %resolved.path.display(), "started ArcDPS log watcher");
                self.watcher = Some(watcher);
                self.watcher_rx = Some(rx);
                update_snapshot(&self.snapshot, |snap| snap.watcher_active = true);
            }
            Err(err) => {
                tracing::warn!(error = %err, "failed to start ArcDPS log watcher");
                update_snapshot(&self.snapshot, |snap| {
                    snap.watcher_active = false;
                    snap.logs_error = Some(err.to_string());
                });
            }
        }
    }

    async fn rescan_archive(&mut self, auto_parse_new: bool) {
        let Some(logs_dir) = self.resolved_logs_dir.as_ref().map(|r| r.path.clone()) else {
            return;
        };
        let Some(handle) = self.store_handle() else {
            return;
        };
        let known_keys: HashSet<CacheKey> = self.entries.iter().map(|e| e.key.clone()).collect();

        let res = handle
            .call(move |store| {
                let stats = store.rescan(&logs_dir)?;
                let snap = store.snapshot(Some(&logs_dir))?;
                Ok((stats, snap))
            })
            .await;

        match res {
            Ok((stats, snap)) => {
                let newest_new = if auto_parse_new && stats.indexed_new > 0 {
                    snap.entries
                        .iter()
                        .find(|entry| !known_keys.contains(&entry.key))
                        .cloned()
                } else {
                    None
                };
                tracing::info!(
                    total = stats.total_entries,
                    new = stats.indexed_new,
                    reused = stats.reused_cached,
                    pruned = stats.pruned_missing,
                    "archive rescan completed"
                );
                update_snapshot(&self.snapshot, |ui| ui.logs_error = None);
                self.apply_store_snapshot(snap);
                if let Some(entry) = newest_new {
                    self.maybe_auto_enqueue(&entry);
                }
                self.maybe_enqueue_idle_backlog();
            }
            Err(err) => {
                tracing::warn!(error = %err, "archive rescan failed");
                update_snapshot(&self.snapshot, |ui| {
                    ui.logs_error = Some(err.to_string());
                });
            }
        }
    }

    async fn handle_new_log(&mut self, path: PathBuf) {
        let Some(logs_dir) = self.resolved_logs_dir.as_ref().map(|r| r.path.clone()) else {
            return;
        };
        let Some(handle) = self.store_handle() else {
            return;
        };
        let res = handle
            .call(move |store| {
                let indexed = store.index_single_file(&logs_dir, &path)?;
                let snap = if indexed.is_some() {
                    Some(store.snapshot(Some(&logs_dir))?)
                } else {
                    None
                };
                Ok((indexed, snap))
            })
            .await;

        match res {
            Ok((Some(entry), Some(snap))) => {
                tracing::info!(
                    boss = %entry.boss_name,
                    category = %entry.category,
                    size_bytes = entry.size_bytes,
                    "indexed new ArcDPS log"
                );
                self.apply_store_snapshot(snap);
                self.maybe_auto_enqueue(&entry);
            }
            Ok((Some(_), None) | (None, _)) => {}
            Err(err) => {
                tracing::warn!(error = %err, "failed to index arriving combat log");
            }
        }
    }

    fn maybe_auto_enqueue(&mut self, entry: &ArchiveEntry) {
        if !self
            .config
            .should_auto_parse(entry.category, entry.size_bytes)
        {
            return;
        }
        if !matches!(self.ei_status, Some(EiRuntimeStatus::Ready { .. })) {
            return;
        }
        self.cancel_low_priority_job_except(Some(&entry.key), true);
        self.enqueue(WorkItem::Parse {
            key: entry.key.clone(),
            entry: log_entry_from_archive(entry),
            label: format_archive_label(entry),
            priority: JobPriority::High,
            auto_select: true,
            auto_html: self.config.auto_generate_html,
        });
        self.maybe_spawn_next_job();
    }

    fn is_active(&self, key: &CacheKey, is_html: bool) -> bool {
        self.active_job.as_ref().is_some_and(|job| {
            job.is_html == is_html
                && (&job.key == key || (!is_html && job.batch_keys.contains(key)))
        })
    }

    fn is_key_queued_or_active(&self, key: &CacheKey, is_html: bool) -> bool {
        self.is_active(key, is_html)
            || self
                .high_queue
                .iter()
                .chain(self.low_queue.iter())
                .any(|existing| existing.is_html() == is_html && existing.key() == key)
    }

    fn maybe_enqueue_idle_backlog(&mut self) {
        if !self.config.auto_parse_backlog
            || !matches!(self.ei_status, Some(EiRuntimeStatus::Ready { .. }))
        {
            return;
        }
        let limit = if self.config.max_backlog_parse_count == 0 {
            usize::MAX
        } else {
            self.config.max_backlog_parse_count
        };

        let candidates: Vec<CacheKey> = self
            .entries
            .iter()
            .filter(|entry| {
                entry.outcome.is_none()
                    && entry.parse_error.is_none()
                    && self
                        .config
                        .eligible_for_backlog_parse(entry.category, entry.size_bytes)
            })
            .take(limit)
            .map(|entry| entry.key.clone())
            .collect();

        let keys: Vec<CacheKey> = candidates
            .into_iter()
            .filter(|key| !self.is_key_queued_or_active(key, false))
            .collect();

        if !keys.is_empty() {
            tracing::info!(count = keys.len(), "enqueuing idle backlog logs");
            self.handle_start_batch(keys);
        }
    }

    fn enqueue(&mut self, item: WorkItem) {
        if self.is_active(item.key(), item.is_html()) {
            return;
        }

        match item.priority() {
            JobPriority::High => {
                if self.high_queue.iter().any(|existing| {
                    existing.is_html() == item.is_html() && existing.key() == item.key()
                }) {
                    return;
                }
                let before = self.low_queue.len();
                self.low_queue.retain(|existing| {
                    !(existing.is_html() == item.is_html() && existing.key() == item.key())
                });
                let promoted = before.saturating_sub(self.low_queue.len());
                if promoted > 0 {
                    self.batch_total = self.batch_total.saturating_sub(promoted);
                }
                self.high_queue.push_front(item);
            }
            JobPriority::Low => {
                if self
                    .high_queue
                    .iter()
                    .chain(self.low_queue.iter())
                    .any(|existing| {
                        existing.is_html() == item.is_html() && existing.key() == item.key()
                    })
                {
                    return;
                }
                self.low_queue.push_back(item);
            }
        }
    }

    fn cancel_low_priority_job_except(&mut self, keep_key: Option<&CacheKey>, preempt: bool) {
        if let Some(job) = self.active_job.as_mut()
            && job.priority == JobPriority::Low
            && keep_key != Some(&job.key)
        {
            if preempt {
                job.preempted = true;
            }
            job.cancel.cancel();
        }
    }

    fn schedule_backlog_wakeup(&mut self, delay: Duration) {
        if self.backlog_wake_scheduled {
            return;
        }
        self.backlog_wake_scheduled = true;
        let tx = self.internal_tx.clone();
        let cancel = self.root_cancel.clone();
        tokio::spawn(async move {
            tokio::select! {
                () = cancel.cancelled() => {}
                () = tokio::time::sleep(delay) => {
                    let _ = tx.send(InternalEvent::WakeScheduler);
                }
            }
        });
    }

    fn maybe_spawn_next_job(&mut self) {
        if self.active_job.is_some() {
            return;
        }
        if let Some(high) = self.high_queue.pop_front() {
            self.dispatch_single_item(high);
            return;
        }
        if self.low_queue.is_empty() {
            self.publish_batch_progress();
            return;
        }
        if let Some(ready_at) = self.backlog_ready_at {
            let now = Instant::now();
            if now < ready_at {
                self.schedule_backlog_wakeup(ready_at.saturating_duration_since(now));
                self.publish_batch_progress();
                return;
            }
        }

        if self.low_queue.len() >= 2 && self.low_queue.iter().take(2).all(|item| !item.is_html()) {
            let mut batch_items =
                Vec::with_capacity(self.low_queue.len().min(MAX_BATCH_CHUNK_SIZE));
            while batch_items.len() < MAX_BATCH_CHUNK_SIZE {
                if self.low_queue.front().is_some_and(|item| !item.is_html()) {
                    if let Some(item) = self.low_queue.pop_front() {
                        batch_items.push(item);
                    }
                } else {
                    break;
                }
            }
            self.dispatch_batch_items(batch_items);
            return;
        }

        if let Some(low) = self.low_queue.pop_front() {
            self.dispatch_single_item(low);
        } else {
            self.publish_batch_progress();
        }
    }

    fn dispatch_batch_items(&mut self, batch_items: Vec<WorkItem>) {
        let Some(executable) = ei_executable_from_status(self.ei_status.as_ref()) else {
            update_snapshot(&self.snapshot, |snap| {
                snap.parsing_key = None;
                snap.parse_in_progress = None;
                snap.parse_error = Some(
                    "Elite Insights is not ready. Install or verify it in MistLog Settings."
                        .to_owned(),
                );
            });
            return;
        };

        let mut entries = Vec::with_capacity(batch_items.len());
        let mut batch_keys = VecDeque::with_capacity(batch_items.len());
        let mut first_label = String::new();
        for item in batch_items {
            if let WorkItem::Parse {
                key, entry, label, ..
            } = item
            {
                if first_label.is_empty() {
                    first_label = label;
                }
                batch_keys.push_back(key.clone());
                entries.push((key, entry));
            }
        }
        let Some(active_key) = batch_keys.front().cloned() else {
            return;
        };

        let job_cancel = self.root_cancel.child_token();
        let task_cancel = job_cancel.clone();
        let tx = self.internal_tx.clone();
        let work_dir = self.addon_dir.join("work");
        let memory_limit_mb = self.config.ei_memory_limit_mb;
        let store_handle = self.store_handle();
        let logs_dir = self.resolved_logs_dir.as_ref().map(|r| r.path.clone());

        let parsing_key = active_key.clone();
        update_snapshot(&self.snapshot, |snap| {
            snap.parsing_key = Some(parsing_key);
            snap.parse_in_progress = Some(first_label);
            snap.parse_error = None;
        });

        tokio::spawn(async move {
            let paths: Vec<PathBuf> = entries
                .iter()
                .map(|(_, entry)| entry.path.clone())
                .collect();
            let (item_tx, item_rx) = mpsc::unbounded_channel::<BatchItemOutput>();
            let consumer = tokio::spawn(run_batch_consumer(
                item_rx,
                entries.clone(),
                store_handle,
                logs_dir,
                tx.clone(),
            ));

            let runner = EiRunner::new(executable, work_dir, memory_limit_mb);
            let run_res = runner
                .parse_batch_to_raw_json(&paths, item_tx, task_cancel)
                .await;
            let completed = consumer.await.unwrap_or_default();

            let remaining: Vec<WorkItem> = entries
                .into_iter()
                .enumerate()
                .filter(|(idx, _)| !completed.contains(idx))
                .map(|(_, (key, entry))| WorkItem::Parse {
                    label: entry
                        .timestamp
                        .map_or_else(|| entry.rel_path.clone(), |t| t.to_string()),
                    key,
                    entry,
                    priority: JobPriority::Low,
                    auto_select: false,
                    auto_html: false,
                })
                .collect();

            let (cancelled, error) = match run_res {
                Ok(()) => (false, None),
                Err(MistLogError::Cancelled) => (true, None),
                Err(err) => (false, Some(err.to_string())),
            };

            let _ = tx.send(InternalEvent::BatchFinished {
                cancelled,
                remaining,
                error,
            });
        });

        self.active_job = Some(ActiveJob {
            key: active_key,
            batch_keys,
            is_html: false,
            priority: JobPriority::Low,
            preempted: false,
            cancel: job_cancel,
        });
        self.publish_batch_progress();
    }

    fn dispatch_single_item(&mut self, item: WorkItem) {
        let Some(executable) = ei_executable_from_status(self.ei_status.as_ref()) else {
            let msg = "Elite Insights is not ready. Install or verify it in MistLog Settings.";
            if item.is_html() {
                update_snapshot(&self.snapshot, |snap| {
                    snap.html_generating = false;
                    snap.html_generating_key = None;
                    snap.parse_error = Some(msg.to_owned());
                });
            } else {
                update_snapshot(&self.snapshot, |snap| {
                    snap.parsing_key = None;
                    snap.parse_in_progress = None;
                    snap.parse_error = Some(msg.to_owned());
                });
            }
            return;
        };

        let active_key = item.key().clone();
        let active_is_html = item.is_html();
        let priority = item.priority();
        let job_cancel = self.root_cancel.child_token();
        let task_cancel = job_cancel.clone();
        let tx = self.internal_tx.clone();
        let work_dir = self.addon_dir.join("work");
        let memory_limit_mb = self.config.ei_memory_limit_mb;

        match item {
            WorkItem::Parse {
                key,
                entry,
                label,
                priority,
                auto_select,
                auto_html,
            } => {
                self.spawn_parse_job(
                    executable,
                    work_dir,
                    memory_limit_mb,
                    task_cancel,
                    tx,
                    key,
                    entry,
                    label,
                    priority,
                    auto_select,
                    auto_html,
                );
            }
            WorkItem::Html {
                key,
                path,
                open_after,
            } => {
                self.spawn_html_job(
                    executable,
                    work_dir,
                    memory_limit_mb,
                    task_cancel,
                    tx,
                    key,
                    path,
                    open_after,
                );
            }
        }

        self.active_job = Some(ActiveJob {
            key: active_key,
            batch_keys: VecDeque::new(),
            is_html: active_is_html,
            priority,
            preempted: false,
            cancel: job_cancel,
        });
        self.publish_batch_progress();
    }

    #[allow(clippy::too_many_arguments)]
    fn spawn_parse_job(
        &self,
        executable: PathBuf,
        work_dir: PathBuf,
        memory_limit_mb: u64,
        task_cancel: CancellationToken,
        tx: mpsc::UnboundedSender<InternalEvent>,
        key: CacheKey,
        entry: LogEntry,
        label: String,
        priority: JobPriority,
        auto_select: bool,
        auto_html: bool,
    ) {
        let parsing_key = key.clone();
        update_snapshot(&self.snapshot, |snap| {
            snap.parsing_key = Some(parsing_key);
            snap.parse_in_progress = Some(label);
            snap.parse_error = None;
        });
        let store_handle = self.store_handle();
        let logs_dir = self.resolved_logs_dir.as_ref().map(|r| r.path.clone());
        let log_path = entry.path.clone();

        tokio::spawn(async move {
            let runner = EiRunner::new(executable, work_dir, memory_limit_mb);
            let raw_res = runner.parse_to_raw_json(&log_path, task_cancel).await;
            let mut snapshot = None;
            let result = match raw_res {
                Ok(raw) => {
                    let parse_res = tokio::task::spawn_blocking(move || {
                        let report = parse_and_normalize_file(&raw.json_path)?;
                        drop(raw);
                        Ok::<_, MistLogError>(report)
                    })
                    .await;
                    match parse_res {
                        Ok(Ok(report)) => {
                            if let Some(handle) = store_handle {
                                let report_for_db = report.clone();
                                let entry_for_db = entry;
                                match handle
                                    .call(move |store| {
                                        let _ = store.put_report(&entry_for_db, &report_for_db)?;
                                        store.snapshot(logs_dir.as_deref())
                                    })
                                    .await
                                {
                                    Ok(snap) => snapshot = Some(snap),
                                    Err(err) => {
                                        tracing::warn!(error = %err, "failed to persist report in mistlog.db");
                                    }
                                }
                            }
                            Ok(report)
                        }
                        Ok(Err(err)) => Err(err),
                        Err(err) => Err(MistLogError::TaskJoin(err.to_string())),
                    }
                }
                Err(err) => {
                    if let Some(summary) = err.permanent_error_summary()
                        && let Some(handle) = store_handle
                    {
                        let err_key = key.clone();
                        match handle
                            .call(move |store| {
                                let _ = store.set_parse_error(&err_key, Some(&summary))?;
                                store.snapshot(logs_dir.as_deref())
                            })
                            .await
                        {
                            Ok(snap) => snapshot = Some(snap),
                            Err(db_err) => {
                                tracing::warn!(error = %db_err, "failed to persist parse_error in mistlog.db");
                            }
                        }
                    }
                    Err(err)
                }
            };

            let _ = tx.send(InternalEvent::ParseFinished {
                key,
                priority,
                auto_select,
                auto_html,
                log_path,
                snapshot,
                result: Box::new(result),
            });
        });
    }

    #[allow(clippy::too_many_arguments)]
    fn spawn_html_job(
        &self,
        executable: PathBuf,
        work_dir: PathBuf,
        memory_limit_mb: u64,
        task_cancel: CancellationToken,
        tx: mpsc::UnboundedSender<InternalEvent>,
        key: CacheKey,
        path: PathBuf,
        open_after: bool,
    ) {
        let html_key = key.clone();
        update_snapshot(&self.snapshot, |snap| {
            snap.html_generating = true;
            snap.html_generating_key = Some(html_key);
        });
        let store_handle = self.store_handle();
        let logs_dir = self.resolved_logs_dir.as_ref().map(|r| r.path.clone());
        let parse_combat_replay = self.config.parse_combat_replay_html;
        let use_external_scripts = self.config.html_external_scripts;
        let cache_root = self.addon_dir.join("cache");
        let html_out_dir = cache_root.join("html_tmp");
        let scripts_dir = use_external_scripts.then(|| {
            store_handle.as_ref().map_or_else(
                || cache_root.join("html").join("scripts"),
                |handle| handle.scripts_dir().to_path_buf(),
            )
        });

        tokio::spawn(async move {
            let runner = EiRunner::new(executable, work_dir, memory_limit_mb);
            let gen_res = runner
                .generate_local_html(
                    &path,
                    &html_out_dir,
                    parse_combat_replay,
                    scripts_dir.as_deref(),
                    task_cancel,
                )
                .await;
            let mut snapshot = None;
            let result = match gen_res {
                Ok(generated_path) => {
                    if let Some(handle) = store_handle {
                        match handle
                            .call(move |store| {
                                let stored = store.put_html_file(&key, &generated_path)?;
                                let snap = store.snapshot(logs_dir.as_deref())?;
                                Ok((stored, snap))
                            })
                            .await
                        {
                            Ok((stored, snap)) => {
                                snapshot = Some(snap);
                                Ok(stored)
                            }
                            Err(err) => Err(err),
                        }
                    } else {
                        Ok(generated_path)
                    }
                }
                Err(err) => Err(err),
            };
            let _ = tx.send(InternalEvent::HtmlFinished {
                open_after,
                snapshot,
                result,
            });
        });
    }

    async fn handle_command(&mut self, cmd: EngineCommand) {
        match cmd {
            EngineCommand::RescanArchive => {
                self.rescan_archive(false).await;
            }
            EngineCommand::SelectLog(key) => {
                self.handle_select_log(key).await;
            }
            EngineCommand::ParseLog { key, priority } => {
                self.handle_parse_request(key, priority, true, false);
            }
            EngineCommand::GenerateHtml { key, open_after } => {
                self.handle_generate_html(key, open_after).await;
            }
            EngineCommand::DeleteSingleLog(key) => {
                self.handle_delete_single_log(key).await;
            }
            EngineCommand::TogglePin(key) => {
                if let Some(handle) = self.store_handle() {
                    let next_pinned = self
                        .entries
                        .iter()
                        .find(|e| e.key == key)
                        .is_some_and(|e| !e.pinned);
                    let logs_dir = self.resolved_logs_dir.as_ref().map(|r| r.path.clone());
                    match handle
                        .call(move |store| {
                            store.set_pinned(&key, next_pinned)?;
                            store.snapshot(logs_dir.as_deref())
                        })
                        .await
                    {
                        Ok(snap) => self.apply_store_snapshot(snap),
                        Err(err) => {
                            tracing::warn!(error = %err, "failed to toggle log pin state");
                        }
                    }
                }
            }
            EngineCommand::ProbeEiHealth => {
                self.handle_probe_ei_health().await;
            }
            EngineCommand::StartBatchParse { keys } => {
                self.handle_start_batch(keys);
            }
            EngineCommand::CancelBatchParse => {
                self.low_queue.clear();
                self.batch_total = 0;
                self.batch_done = 0;
                self.cancel_low_priority_job_except(None, false);
                self.publish_batch_progress();
            }
            EngineCommand::CheckEiUpdates => {
                self.spawn_ei_update_check();
            }
            EngineCommand::InstallOrUpdateEi => {
                self.spawn_ei_install_or_update();
            }
            EngineCommand::ApplyConfig(new_cfg) => {
                self.handle_apply_config(new_cfg).await;
            }
            EngineCommand::ClearReportCache => {
                if let Some(handle) = self.store_handle() {
                    let logs_dir = self.resolved_logs_dir.as_ref().map(|r| r.path.clone());
                    match handle
                        .call(move |store| {
                            store.clear_reports()?;
                            store.snapshot(logs_dir.as_deref())
                        })
                        .await
                    {
                        Ok(snap) => self.apply_store_snapshot(snap),
                        Err(err) => {
                            tracing::warn!(error = %err, "failed to clear report cache");
                        }
                    }
                }
            }
            EngineCommand::ClearHtmlCache => {
                if let Some(handle) = self.store_handle() {
                    let logs_dir = self.resolved_logs_dir.as_ref().map(|r| r.path.clone());
                    match handle
                        .call(move |store| {
                            store.clear_html()?;
                            store.snapshot(logs_dir.as_deref())
                        })
                        .await
                    {
                        Ok(snap) => self.apply_store_snapshot(snap),
                        Err(err) => {
                            tracing::warn!(error = %err, "failed to clear HTML cache");
                        }
                    }
                }
            }
        }
    }

    async fn handle_select_log(&mut self, key: CacheKey) {
        if is_summary_undocked() {
            set_undocked_open(true);
        }

        update_snapshot(&self.snapshot, |snap| {
            snap.active_key = Some(key.clone());
            snap.parse_error = None;
            snap.delete_error = None;
        });

        let cached = if let Some(handle) = self.store_handle() {
            let lookup_key = key.clone();
            handle
                .call(move |store| store.get_report(&lookup_key))
                .await
                .ok()
                .flatten()
        } else {
            None
        };

        if let Some(report) = cached {
            update_snapshot(&self.snapshot, |snap| {
                snap.active_report = Some(Arc::new(report));
                snap.parse_error = None;
            });
            return;
        }

        update_snapshot(&self.snapshot, |snap| {
            snap.active_report = None;
        });

        let has_parse_error = self
            .entries
            .iter()
            .any(|entry| entry.key == key && entry.parse_error.is_some());
        if self.config.parse_on_select
            && !has_parse_error
            && matches!(self.ei_status, Some(EiRuntimeStatus::Ready { .. }))
        {
            self.handle_parse_request(key, JobPriority::High, true, false);
        }
    }

    async fn handle_delete_single_log(&mut self, key: CacheKey) {
        let Some(logs_dir) = self.resolved_logs_dir.as_ref().map(|r| r.path.clone()) else {
            update_snapshot(&self.snapshot, |snap| {
                snap.delete_error = Some("Logs directory is not resolved.".to_owned());
            });
            return;
        };

        let Some(handle) = self.store_handle() else {
            update_snapshot(&self.snapshot, |snap| {
                snap.delete_error = Some("Database worker is unavailable.".to_owned());
            });
            return;
        };
        let del_key = key.clone();
        let res = handle
            .call(move |store| {
                let report = store.delete_single_entry(&logs_dir, &del_key)?;
                let snap = if report.deleted_count > 0 {
                    Some(store.snapshot(Some(&logs_dir))?)
                } else {
                    None
                };
                Ok((report, snap))
            })
            .await;

        match res {
            Ok((report, maybe_snap)) => {
                if report.deleted_count > 0 {
                    update_snapshot(&self.snapshot, |snap| {
                        if snap.active_key.as_ref() == Some(&key) {
                            snap.active_key = None;
                            snap.active_report = None;
                        }
                        snap.delete_error = report.failed.first().map(|f| f.reason.clone());
                    });
                    if let Some(snap) = maybe_snap {
                        self.apply_store_snapshot(snap);
                    }
                } else if let Some(first_err) = report.failed.first() {
                    update_snapshot(&self.snapshot, |snap| {
                        snap.delete_error = Some(first_err.reason.clone());
                    });
                }
            }
            Err(err) => {
                tracing::warn!(error = %err, "single log delete failed");
                update_snapshot(&self.snapshot, |snap| {
                    snap.delete_error = Some(err.to_string());
                });
            }
        }
    }

    async fn handle_probe_ei_health(&mut self) {
        let Some(manager) = self.ei_manager.clone() else {
            return;
        };
        let status = manager.probe_health(&self.config).await;
        tracing::info!(?status, "re-probed GW2EICLI runtime health");
        let is_ready = matches!(status, EiRuntimeStatus::Ready { .. });
        self.ei_status = Some(status.clone());
        let installed = ei_installed_version(Some(&status), Some(&manager));
        let update_avail = self
            .ei_latest_release
            .as_ref()
            .is_some_and(|rel| is_newer_tag(installed.as_deref(), &rel.tag_name));
        update_snapshot(&self.snapshot, |snap| {
            snap.ei_status = Some(status);
            snap.ei_update_available = update_avail;
            if is_ready {
                snap.parse_error = None;
            }
        });
        if is_ready {
            self.maybe_enqueue_idle_backlog();
        }
    }

    fn handle_parse_request(
        &mut self,
        key: CacheKey,
        priority: JobPriority,
        auto_select: bool,
        auto_html: bool,
    ) {
        let Some(entry) = self.entries.iter().find(|entry| entry.key == key).cloned() else {
            return;
        };

        if !matches!(self.ei_status, Some(EiRuntimeStatus::Ready { .. })) {
            if auto_select {
                update_snapshot(&self.snapshot, |snap| {
                    snap.parse_error = Some(
                        "Elite Insights is not ready. Install or verify it in MistLog Settings."
                            .to_owned(),
                    );
                });
            }
            return;
        }

        let is_current_active = self
            .active_job
            .as_ref()
            .is_some_and(|job| !job.is_html && job.key == key);
        if is_current_active {
            return;
        }
        if priority == JobPriority::High {
            self.cancel_low_priority_job_except(Some(&key), true);
        }
        // If the requested key is sitting later in an active batch, remove it from batch_keys
        // only after preempting so enqueue places it onto high_queue cleanly.
        if let Some(job) = self.active_job.as_mut()
            && job.priority == JobPriority::Low
            && job.key != key
        {
            promote_from_batch_queue(&mut job.batch_keys, &mut self.batch_total, &key);
        }
        self.enqueue(WorkItem::Parse {
            key,
            entry: log_entry_from_archive(&entry),
            label: format_archive_label(&entry),
            priority,
            auto_select,
            auto_html,
        });
        self.maybe_spawn_next_job();
    }

    async fn handle_generate_html(&mut self, key: CacheKey, open_after: bool) {
        let cached_path = if let Some(handle) = self.store_handle() {
            let lookup_key = key.clone();
            handle
                .call(move |store| store.get_html_path(&lookup_key))
                .await
                .ok()
                .flatten()
        } else {
            None
        };

        if let Some(path) = cached_path {
            if open_after && let Err(err) = open_in_shell(&path.to_string_lossy()) {
                tracing::warn!(error = %err, path = %path.display(), "failed to open cached HTML");
                update_snapshot(&self.snapshot, |snap| {
                    snap.parse_error = Some(format!("Failed to open HTML: {err}"));
                });
            }
            return;
        }

        let Some(entry) = self.entries.iter().find(|entry| entry.key == key).cloned() else {
            return;
        };

        self.cancel_low_priority_job_except(None, true);
        self.enqueue(WorkItem::Html {
            key,
            path: entry.path.clone(),
            open_after,
        });
        self.maybe_spawn_next_job();
    }

    fn handle_start_batch(&mut self, keys: Vec<CacheKey>) {
        if !matches!(self.ei_status, Some(EiRuntimeStatus::Ready { .. })) {
            return;
        }
        let batch_active = self.low_queue.iter().any(|item| !item.is_html())
            || self
                .active_job
                .as_ref()
                .is_some_and(|job| job.priority == JobPriority::Low);
        let mut added = 0usize;
        for key in keys {
            if self.is_key_queued_or_active(&key, false) {
                continue;
            }
            let entry_opt = self.entries.iter().find(|entry| entry.key == key).cloned();
            if let Some(entry) = entry_opt {
                self.enqueue(WorkItem::Parse {
                    key,
                    entry: log_entry_from_archive(&entry),
                    label: format_archive_label(&entry),
                    priority: JobPriority::Low,
                    auto_select: false,
                    auto_html: false,
                });
                added = added.saturating_add(1);
            }
        }
        if added > 0 {
            if batch_active {
                self.batch_total = self.batch_total.saturating_add(added);
            } else {
                self.batch_done = 0;
                self.batch_total = added;
            }
            self.maybe_spawn_next_job();
        }
    }

    fn spawn_ei_update_check(&self) {
        let Some(manager) = self.ei_manager.clone() else {
            return;
        };
        let tx = self.internal_tx.clone();
        let cancel = self.root_cancel.clone();
        tokio::spawn(async move {
            let res = manager.check_latest_release(cancel).await;
            let _ = tx.send(InternalEvent::EiReleaseChecked(res));
        });
    }

    fn spawn_ei_install_or_update(&mut self) {
        if self.ei_install_in_progress {
            return;
        }
        let Some(manager) = self.ei_manager.clone() else {
            update_snapshot(&self.snapshot, |snap| {
                snap.ei_action_message = Some("EiManager unavailable.".to_owned());
            });
            return;
        };

        self.ei_install_in_progress = true;
        update_snapshot(&self.snapshot, |snap| {
            snap.ei_install_in_progress = true;
            snap.ei_action_message = Some("Downloading and installing GW2EICLI...".to_owned());
        });

        let cached_release = self.ei_latest_release.clone();
        let config = self.config.clone();
        let tx = self.internal_tx.clone();
        let cancel = self.root_cancel.clone();

        tokio::spawn(async move {
            let result = async {
                let release = match cached_release {
                    Some(rel) => rel,
                    None => manager.check_latest_release(cancel.clone()).await?,
                };
                manager.install_or_update(&release, cancel).await?;
                let status = manager.probe_health(&config).await;
                Ok::<_, MistLogError>((release.tag_name, status))
            }
            .await;

            let _ = tx.send(InternalEvent::EiInstallFinished { result });
        });
    }

    async fn handle_apply_config(&mut self, new_cfg: AppConfig) {
        let logs_dir_changed = new_cfg.custom_logs_dir != self.config.custom_logs_dir;
        let ei_path_changed = new_cfg.custom_ei_path != self.config.custom_ei_path;
        let report_cache_changed = new_cfg.cache_max_entries != self.config.cache_max_entries
            || new_cfg.cache_max_mb != self.config.cache_max_mb;
        let html_cache_changed = new_cfg.html_cache_max_mb != self.config.html_cache_max_mb;
        let prev_backlog = self.config.auto_parse_backlog;
        let backlog_settings_changed = new_cfg.auto_parse_backlog != prev_backlog
            || new_cfg.max_backlog_parse_count != self.config.max_backlog_parse_count
            || new_cfg.max_auto_parse_mb != self.config.max_auto_parse_mb
            || new_cfg.auto_parse_categories != self.config.auto_parse_categories;

        let config_path = self.addon_dir.join("config.json");
        let cfg_to_save = new_cfg.clone();
        let save_res =
            tokio::task::spawn_blocking(move || cfg_to_save.save_to_path(&config_path)).await;
        let config_error = match save_res {
            Ok(Ok(())) => None,
            Ok(Err(err)) => {
                tracing::warn!(error = %err, "failed to save config.json");
                Some(format!("Failed to save settings: {err}"))
            }
            Err(err) => {
                tracing::warn!(error = %err, "config save task panicked");
                Some(format!("Failed to save settings: {err}"))
            }
        };

        self.config = new_cfg.clone();
        update_snapshot(&self.snapshot, |snap| {
            snap.config = new_cfg;
            snap.config_revision = snap.config_revision.saturating_add(1);
            snap.config_error = config_error;
        });

        if (report_cache_changed || html_cache_changed)
            && let Some(handle) = self.store_handle()
        {
            let limits = StoreLimits::from_config(&self.config);
            let logs_dir = self.resolved_logs_dir.as_ref().map(|r| r.path.clone());
            match handle
                .call(move |store| {
                    store.update_limits(limits)?;
                    store.snapshot(logs_dir.as_deref())
                })
                .await
            {
                Ok(snap) => self.apply_store_snapshot(snap),
                Err(err) => tracing::warn!(error = %err, "failed to apply store cache limits"),
            }
        }

        if logs_dir_changed {
            let cfg_clone = self.config.clone();
            let game_dir = self.game_dir.clone();
            let resolved = tokio::task::spawn_blocking(move || {
                resolve_logs_dir(&cfg_clone, game_dir.as_deref())
            })
            .await;
            match resolved {
                Ok(Ok(dir)) => {
                    self.resolved_logs_dir = Some(dir.clone());
                    update_snapshot(&self.snapshot, |snap| {
                        snap.resolved_logs_dir = Some(dir);
                        snap.logs_error = None;
                    });
                }
                Ok(Err(err)) => {
                    self.resolved_logs_dir = None;
                    update_snapshot(&self.snapshot, |snap| {
                        snap.resolved_logs_dir = None;
                        snap.logs_error = Some(err.to_string());
                    });
                }
                Err(err) => {
                    tracing::error!(error = %err, "resolve_logs_dir worker panicked");
                }
            }
            self.restart_watcher();
            self.rescan_archive(false).await;
        }

        if ei_path_changed && let Some(manager) = self.ei_manager.clone() {
            let status = manager.probe_health(&self.config).await;
            self.ei_status = Some(status.clone());
            let installed = ei_installed_version(Some(&status), Some(&manager));
            let update_avail = self
                .ei_latest_release
                .as_ref()
                .is_some_and(|rel| is_newer_tag(installed.as_deref(), &rel.tag_name));
            update_snapshot(&self.snapshot, |snap| {
                snap.ei_status = Some(status);
                snap.ei_update_available = update_avail;
            });
        }

        if backlog_settings_changed {
            self.sync_backlog_after_config();
        }
    }

    fn sync_backlog_after_config(&mut self) {
        if self.config.auto_parse_backlog {
            self.maybe_enqueue_idle_backlog();
        } else {
            self.low_queue.clear();
            self.batch_total = 0;
            self.batch_done = 0;
            self.cancel_low_priority_job_except(None, false);
            self.publish_batch_progress();
        }
    }

    fn handle_internal_event(&mut self, event: InternalEvent) {
        match event {
            InternalEvent::ParseFinished {
                key,
                priority,
                auto_select,
                auto_html,
                log_path,
                snapshot,
                result,
            } => {
                self.handle_parse_finished(
                    key,
                    priority,
                    auto_select,
                    auto_html,
                    log_path,
                    snapshot,
                    *result,
                );
            }
            InternalEvent::HtmlFinished {
                open_after,
                snapshot,
                result,
            } => {
                self.handle_html_finished(open_after, snapshot, result);
            }
            InternalEvent::EiReleaseChecked(res) => match res {
                Ok(release) => {
                    let installed =
                        ei_installed_version(self.ei_status.as_ref(), self.ei_manager.as_deref());
                    let update_avail = is_newer_tag(installed.as_deref(), &release.tag_name);
                    tracing::info!(
                        latest = %release.tag_name,
                        update_available = update_avail,
                        "checked latest GW2EICLI release"
                    );
                    self.ei_latest_release = Some(release.clone());
                    update_snapshot(&self.snapshot, |snap| {
                        snap.ei_latest_release = Some(release);
                        snap.ei_update_available = update_avail;
                    });
                }
                Err(MistLogError::Cancelled) => {}
                Err(err) => {
                    tracing::debug!(error = %err, "failed to check latest GW2EICLI release");
                    update_snapshot(&self.snapshot, |snap| {
                        if snap.ei_action_message.is_none() {
                            snap.ei_action_message = Some(format!("Update check failed: {err}"));
                        }
                    });
                }
            },
            InternalEvent::EiInstallFinished { result } => {
                self.ei_install_in_progress = false;
                match result {
                    Ok((tag, status)) => {
                        tracing::info!(version = %tag, ?status, "GW2EICLI install/update finished");
                        let is_ready = matches!(status, EiRuntimeStatus::Ready { .. });
                        self.ei_status = Some(status.clone());
                        update_snapshot(&self.snapshot, |snap| {
                            snap.ei_install_in_progress = false;
                            snap.ei_status = Some(status);
                            snap.ei_update_available = false;
                            snap.ei_action_message = Some(format!("Installed GW2EICLI {tag}."));
                            snap.parse_error = None;
                        });
                        if is_ready {
                            self.maybe_enqueue_idle_backlog();
                        }
                    }
                    Err(err) => {
                        tracing::warn!(error = %err, "GW2EICLI install/update failed");
                        update_snapshot(&self.snapshot, |snap| {
                            snap.ei_install_in_progress = false;
                            snap.ei_action_message = Some(format!("Install failed: {err}"));
                        });
                    }
                }
            }
            InternalEvent::BatchItemFinished {
                key,
                snapshot,
                result,
            } => {
                self.handle_batch_item_finished(&key, snapshot, *result);
            }
            InternalEvent::BatchFinished {
                cancelled,
                remaining,
                error,
            } => {
                self.handle_batch_finished(cancelled, remaining, error);
            }
            InternalEvent::WakeScheduler => {
                self.backlog_wake_scheduled = false;
                self.maybe_spawn_next_job();
            }
        }
    }

    fn handle_batch_item_finished(
        &mut self,
        key: &CacheKey,
        snapshot: Option<StoreSnapshot>,
        result: mistlog_core::Result<CompactReport>,
    ) {
        if self.batch_total > 0 {
            self.batch_done = self.batch_done.saturating_add(1);
        }
        let next_key = if let Some(job) = self.active_job.as_mut() {
            job.batch_keys.retain(|k| k != key);
            if let Some(front) = job.batch_keys.front().cloned() {
                job.key = front.clone();
                Some(front)
            } else {
                None
            }
        } else {
            None
        };

        match result {
            Ok(report) => {
                let report_arc = Arc::new(report);
                update_snapshot(&self.snapshot, |snap| {
                    snap.parsing_key = next_key;
                    if snap.active_key.as_ref() == Some(key) {
                        snap.active_report = Some(Arc::clone(&report_arc));
                        snap.parse_error = None;
                    }
                });
                if let Some(snap) = snapshot {
                    self.apply_store_snapshot(snap);
                }
            }
            Err(err) => {
                tracing::warn!(key = %key, error = %err, "batch parse item failed");
                update_snapshot(&self.snapshot, |snap| {
                    snap.parsing_key = next_key;
                    if snap.active_key.as_ref() == Some(key) {
                        snap.parse_error = Some(err.to_string());
                    }
                });
                if let Some(snap) = snapshot {
                    self.apply_store_snapshot(snap);
                }
            }
        }
        self.publish_batch_progress();
    }

    fn handle_batch_finished(
        &mut self,
        cancelled: bool,
        remaining: Vec<WorkItem>,
        error: Option<String>,
    ) {
        let preempted = self.active_job.as_ref().is_some_and(|job| job.preempted);
        self.active_job = None;
        self.backlog_ready_at = Some(Instant::now() + BACKLOG_PACE_DELAY);
        update_snapshot(&self.snapshot, |snap| {
            snap.parsing_key = None;
            snap.parse_in_progress = None;
            if let Some(ref err_msg) = error
                && snap.parse_error.is_none()
            {
                snap.parse_error = Some(err_msg.clone());
            }
        });

        if let Some(err_msg) = error {
            tracing::warn!(error = %err_msg, "batch parse exited with error");
        }

        if cancelled && preempted {
            for item in remaining {
                let already_queued = self
                    .high_queue
                    .iter()
                    .chain(self.low_queue.iter())
                    .any(|existing| !existing.is_html() && existing.key() == item.key());
                if !already_queued {
                    self.low_queue.push_back(item);
                }
            }
        }
        self.maybe_spawn_next_job();
    }

    #[allow(clippy::too_many_arguments)]
    fn handle_parse_finished(
        &mut self,
        key: CacheKey,
        priority: JobPriority,
        auto_select: bool,
        auto_html: bool,
        log_path: PathBuf,
        snapshot: Option<StoreSnapshot>,
        result: mistlog_core::Result<CompactReport>,
    ) {
        self.active_job = None;
        if priority == JobPriority::Low {
            if self.batch_total > 0 && !matches!(result, Err(MistLogError::Cancelled)) {
                self.batch_done = self.batch_done.saturating_add(1);
            }
            self.backlog_ready_at = Some(Instant::now() + BACKLOG_PACE_DELAY);
        }

        match result {
            Ok(report) => {
                let report_arc = Arc::new(report);
                update_snapshot(&self.snapshot, |snap| {
                    snap.parsing_key = None;
                    snap.parse_in_progress = None;
                    snap.parse_error = None;
                    if auto_select || snap.active_key.as_ref() == Some(&key) {
                        snap.active_key = Some(key.clone());
                        snap.active_report = Some(Arc::clone(&report_arc));
                    }
                });
                if let Some(snap) = snapshot {
                    self.apply_store_snapshot(snap);
                }
                if auto_html {
                    self.enqueue(WorkItem::Html {
                        key,
                        path: log_path,
                        open_after: false,
                    });
                }
            }
            Err(MistLogError::Cancelled) => {
                update_snapshot(&self.snapshot, |snap| {
                    snap.parsing_key = None;
                    snap.parse_in_progress = None;
                });
            }
            Err(err) => {
                tracing::warn!(error = %err, "GW2EICLI parse failed");
                update_snapshot(&self.snapshot, |snap| {
                    snap.parsing_key = None;
                    snap.parse_in_progress = None;
                    if auto_select || snap.active_key.as_ref() == Some(&key) {
                        snap.parse_error = Some(err.to_string());
                    }
                });
                if let Some(snap) = snapshot {
                    self.apply_store_snapshot(snap);
                }
            }
        }
        self.maybe_spawn_next_job();
    }

    fn handle_html_finished(
        &mut self,
        open_after: bool,
        snapshot: Option<StoreSnapshot>,
        result: mistlog_core::Result<PathBuf>,
    ) {
        self.active_job = None;
        update_snapshot(&self.snapshot, |snap| {
            snap.html_generating = false;
            snap.html_generating_key = None;
        });
        match result {
            Ok(path) => {
                if let Some(snap) = snapshot {
                    self.apply_store_snapshot(snap);
                }
                if open_after && let Err(err) = open_in_shell(&path.to_string_lossy()) {
                    tracing::warn!(error = %err, "failed to open generated HTML");
                    update_snapshot(&self.snapshot, |snap| {
                        snap.parse_error = Some(format!("Failed to open HTML: {err}"));
                    });
                }
            }
            Err(MistLogError::Cancelled) => {}
            Err(err) => {
                tracing::warn!(error = %err, "HTML generation failed");
                update_snapshot(&self.snapshot, |snap| {
                    snap.parse_error = Some(format!("HTML generation failed: {err}"));
                });
            }
        }
        self.maybe_spawn_next_job();
    }
}

async fn run_batch_consumer(
    mut item_rx: mpsc::UnboundedReceiver<BatchItemOutput>,
    consumer_entries: Vec<(CacheKey, LogEntry)>,
    store_handle: Option<StoreHandle>,
    logs_dir: Option<PathBuf>,
    consumer_tx: mpsc::UnboundedSender<InternalEvent>,
) -> HashSet<usize> {
    let mut completed = HashSet::new();
    while let Some(item) = item_rx.recv().await {
        let Some((key, entry)) = consumer_entries.get(item.log_index).cloned() else {
            continue;
        };
        completed.insert(item.log_index);
        let mut snapshot = None;
        let result = match item.result {
            Ok(json_file) => {
                let parse_res = tokio::task::spawn_blocking(move || {
                    let report = parse_and_normalize_file(&json_file.json_path)?;
                    drop(json_file);
                    Ok::<_, MistLogError>(report)
                })
                .await;
                match parse_res {
                    Ok(Ok(report)) => {
                        if let Some(ref handle) = store_handle {
                            let report_for_db = report.clone();
                            let entry_for_db = entry;
                            let logs_dir_clone = logs_dir.clone();
                            match handle
                                .call(move |store| {
                                    let _ = store.put_report(&entry_for_db, &report_for_db)?;
                                    store.snapshot(logs_dir_clone.as_deref())
                                })
                                .await
                            {
                                Ok(snap) => snapshot = Some(snap),
                                Err(err) => {
                                    tracing::warn!(
                                        error = %err,
                                        "failed to persist batch report in mistlog.db"
                                    );
                                }
                            }
                        }
                        Ok(report)
                    }
                    Ok(Err(err)) => Err(err),
                    Err(err) => Err(MistLogError::TaskJoin(err.to_string())),
                }
            }
            Err(err) => {
                if let Some(summary) = err.permanent_error_summary()
                    && let Some(ref handle) = store_handle
                {
                    let err_key = key.clone();
                    let logs_dir_clone = logs_dir.clone();
                    match handle
                        .call(move |store| {
                            let _ = store.set_parse_error(&err_key, Some(&summary))?;
                            store.snapshot(logs_dir_clone.as_deref())
                        })
                        .await
                    {
                        Ok(snap) => snapshot = Some(snap),
                        Err(db_err) => {
                            tracing::warn!(error = %db_err, "failed to persist batch parse_error in mistlog.db");
                        }
                    }
                }
                Err(err)
            }
        };
        let _ = consumer_tx.send(InternalEvent::BatchItemFinished {
            key,
            snapshot,
            result: Box::new(result),
        });
    }
    completed
}

struct InitBundle {
    config: AppConfig,
    resolved_logs_dir: Option<ResolvedLogDir>,
    scan_error: Option<String>,
    store: Option<StoreWorker>,
}

fn initialize_engine_state(
    addon_dir: &std::path::Path,
    game_dir: Option<&std::path::Path>,
) -> InitBundle {
    let config = match AppConfig::load_from_path(&addon_dir.join("config.json")) {
        Ok(cfg) => cfg,
        Err(err) => {
            tracing::warn!(error = %err, "failed to load config.json, using defaults");
            AppConfig::default()
        }
    };

    let (resolved_logs_dir, logs_error) = match resolve_logs_dir(&config, game_dir) {
        Ok(dir) => (Some(dir), None),
        Err(err) => {
            tracing::warn!(error = %err, "could not resolve ArcDPS logs directory");
            (None, Some(err.to_string()))
        }
    };

    let db_path = addon_dir.join("mistlog.db");
    let cache_dir = addon_dir.join("cache");
    let limits = StoreLimits::from_config(&config);
    let store = match StoreWorker::open(db_path, cache_dir, limits) {
        Ok(worker) => Some(worker),
        Err(err) => {
            tracing::error!(error = %err, "failed to open SQLite MistLogStore");
            None
        }
    };

    InitBundle {
        config,
        resolved_logs_dir,
        scan_error: logs_error,
        store,
    }
}

async fn run_engine(
    addon_dir: PathBuf,
    game_dir: Option<PathBuf>,
    snapshot: Arc<RwLock<UiSnapshot>>,
    mut cmd_rx: mpsc::UnboundedReceiver<EngineCommand>,
    cancel: CancellationToken,
) {
    let init_addon_dir = addon_dir.clone();
    let init_game_dir = game_dir.clone();
    let init = tokio::task::spawn_blocking(move || {
        initialize_engine_state(&init_addon_dir, init_game_dir.as_deref())
    })
    .await;

    let mut bundle = match init {
        Ok(values) => values,
        Err(err) => {
            tracing::error!(error = %err, "startup engine initialization panicked");
            return;
        }
    };

    if cancel.is_cancelled() {
        if let Some(mut worker) = bundle.store.take() {
            let _ = tokio::task::spawn_blocking(move || worker.shutdown()).await;
        }
        return;
    }

    let ei_manager = match EiManager::new(addon_dir.join("ei")) {
        Ok(mgr) => Some(Arc::new(mgr)),
        Err(err) => {
            tracing::warn!(error = %err, "failed to initialize EiManager");
            None
        }
    };

    let (internal_tx, mut internal_rx) = mpsc::unbounded_channel();
    let mut ctx = EngineContext {
        addon_dir,
        game_dir,
        config: bundle.config,
        resolved_logs_dir: bundle.resolved_logs_dir,
        store: bundle.store,
        entries: Vec::new(),
        ei_manager,
        ei_status: None,
        ei_latest_release: None,
        ei_install_in_progress: false,
        watcher: None,
        watcher_rx: None,
        high_queue: VecDeque::new(),
        low_queue: VecDeque::new(),
        active_job: None,
        backlog_ready_at: Some(Instant::now() + BACKLOG_STARTUP_DELAY),
        backlog_wake_scheduled: false,
        batch_total: 0,
        batch_done: 0,
        snapshot,
        internal_tx,
        root_cancel: cancel.clone(),
    };

    let scan_error = ctx.run_initial_rescan(bundle.scan_error).await;

    let cfg_for_snap = ctx.config.clone();
    let logs_for_snap = ctx.resolved_logs_dir.clone();
    update_snapshot(&ctx.snapshot, |snap| {
        snap.config = cfg_for_snap;
        snap.config_revision = 1;
        snap.resolved_logs_dir = logs_for_snap;
        snap.logs_error = scan_error;
        snap.startup_complete = true;
    });

    ctx.probe_startup_ei().await;
    ctx.restart_watcher();

    loop {
        tokio::select! {
            () = cancel.cancelled() => break,
            Some(cmd) = cmd_rx.recv() => {
                ctx.handle_command(cmd).await;
            }
            Some(ev) = internal_rx.recv() => {
                ctx.handle_internal_event(ev);
            }
            maybe_watch = async {
                if let Some(rx) = ctx.watcher_rx.as_mut() {
                    rx.recv().await
                } else {
                    std::future::pending::<Option<WatcherEvent>>().await
                }
            } => {
                match maybe_watch {
                    Some(WatcherEvent::NewLog(path)) => ctx.handle_new_log(path).await,
                    Some(WatcherEvent::FallbackRescan) => ctx.rescan_archive(true).await,
                    None => {
                        ctx.watcher_rx = None;
                        update_snapshot(&ctx.snapshot, |snap| snap.watcher_active = false);
                    }
                }
            }
        }
    }

    if let Some(mut worker) = ctx.store.take() {
        let _ = tokio::task::spawn_blocking(move || worker.shutdown()).await;
    }
}

pub fn install_runtime(runtime: AddonRuntime) {
    let mut guard = lock_unpoisoned(&RUNTIME);
    drop(guard.replace(runtime));
}

pub fn shutdown_runtime() {
    let taken = lock_unpoisoned(&RUNTIME).take();
    drop(taken);
}

pub fn send_command(cmd: EngineCommand) {
    let tx = lock_unpoisoned(&RUNTIME)
        .as_ref()
        .map(|rt| rt.cmd_tx.clone());
    if let Some(tx) = tx {
        let _ = tx.send(cmd);
    }
}

/// Reads the current UI snapshot without blocking the DX11 render thread.
pub fn with_snapshot_try_read<R>(f: impl FnOnce(&UiSnapshot) -> R) -> Option<R> {
    let snapshot = lock_unpoisoned(&RUNTIME)
        .as_ref()
        .map(|rt| Arc::clone(&rt.snapshot))?;
    let read_guard = snapshot.try_read().ok()?;
    Some(f(&read_guard))
}

pub fn is_main_open() -> bool {
    MAIN_OPEN.load(Ordering::Acquire)
}

pub fn set_main_open(open: bool) {
    MAIN_OPEN.store(open, Ordering::Release);
}

pub fn toggle_main() {
    let _ = MAIN_OPEN.fetch_xor(true, Ordering::AcqRel);
}

pub fn is_summary_undocked() -> bool {
    SUMMARY_UNDOCKED.load(Ordering::Acquire)
}

pub fn is_undocked_open() -> bool {
    UNDOCKED_OPEN.load(Ordering::Acquire)
}

pub fn set_undocked_open(open: bool) {
    UNDOCKED_OPEN.store(open, Ordering::Release);
}

pub fn undock_summary() {
    SUMMARY_UNDOCKED.store(true, Ordering::Release);
    UNDOCKED_OPEN.store(true, Ordering::Release);
}

pub fn dock_summary() {
    SUMMARY_UNDOCKED.store(false, Ordering::Release);
    UNDOCKED_OPEN.store(false, Ordering::Release);
    MAIN_OPEN.store(true, Ordering::Release);
}

pub fn is_settings_open() -> bool {
    SETTINGS_OPEN.load(Ordering::Acquire)
}

pub fn set_settings_open(open: bool) {
    SETTINGS_OPEN.store(open, Ordering::Release);
}

pub fn toggle_settings() {
    let _ = SETTINGS_OPEN.fetch_xor(true, Ordering::AcqRel);
}

/// Closes open `MistLog` windows on Escape without aliasing `AtomicBool` as `&mut bool`.
pub extern "C-unwind" fn on_wnd_proc(
    _h_wnd: HWND,
    u_msg: u32,
    w_param: WPARAM,
    _l_param: LPARAM,
) -> u32 {
    if u_msg == WM_KEYDOWN
        && w_param.0 == VK_ESCAPE
        && (SETTINGS_OPEN.swap(false, Ordering::AcqRel)
            || UNDOCKED_OPEN.swap(false, Ordering::AcqRel)
            || MAIN_OPEN.swap(false, Ordering::AcqRel))
    {
        return 0;
    }
    1
}

fn promote_from_batch_queue(
    batch_keys: &mut VecDeque<CacheKey>,
    batch_total: &mut usize,
    promoted_key: &CacheKey,
) {
    let before = batch_keys.len();
    batch_keys.retain(|k| k != promoted_key);
    let removed = before.saturating_sub(batch_keys.len());
    *batch_total = batch_total.saturating_sub(removed);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn promoting_in_flight_batch_member_keeps_batch_total_consistent() {
        let k1 = CacheKey::from_parts("a.zevtc", 100, 1);
        let k2 = CacheKey::from_parts("b.zevtc", 100, 2);
        let mut batch_keys = VecDeque::from([k1, k2.clone()]);
        let mut batch_total = 2usize;

        promote_from_batch_queue(&mut batch_keys, &mut batch_total, &k2);
        assert_eq!(batch_keys.len(), 1);
        assert_eq!(batch_total, 1);

        // Promoting a non-member is a no-op.
        let missing = CacheKey::from_parts("c.zevtc", 100, 3);
        promote_from_batch_queue(&mut batch_keys, &mut batch_total, &missing);
        assert_eq!(batch_keys.len(), 1);
        assert_eq!(batch_total, 1);
    }
}
