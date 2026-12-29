use std::collections::{HashMap, HashSet, VecDeque};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, PoisonError, RwLock};
use std::time::Duration;

use mistlog_core::{
    AppConfig, ArchiveEntry, ArchiveIndex, CacheKey, CompactReport, EiManager, EiReleaseInfo,
    EiRunner, EiRuntimeStatus, HtmlCache, LogEntry, LogParser, LogWatcher, LogWatcherConfig,
    MistLogError, ReportCache, ResolvedLogDir, WatcherEvent, open_in_shell,
    parse_and_normalize_file, resolve_logs_dir,
};
use tokio::runtime::{Builder, Runtime};
use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;
use windows::Win32::Foundation::{HWND, LPARAM, WPARAM};

pub const WINDOW_MAIN_TITLE: &str = "MistLog";
pub const WINDOW_SUMMARY_TITLE: &str = "MistLog - Encounter Summary";

const WM_KEYDOWN: u32 = 0x0100;
const VK_ESCAPE: usize = 0x1B;

static MAIN_OPEN: AtomicBool = AtomicBool::new(false);
static SUMMARY_UNDOCKED: AtomicBool = AtomicBool::new(false);
static UNDOCKED_OPEN: AtomicBool = AtomicBool::new(false);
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
        result: Box<mistlog_core::Result<CompactReport>>,
    },
    HtmlFinished {
        open_after: bool,
        result: mistlog_core::Result<PathBuf>,
    },
    EiReleaseChecked(mistlog_core::Result<EiReleaseInfo>),
    EiInstallFinished {
        result: mistlog_core::Result<(String, EiRuntimeStatus)>,
    },
}

struct ActiveJob {
    key: CacheKey,
    priority: JobPriority,
    cancel: CancellationToken,
}

struct EngineContext {
    addon_dir: PathBuf,
    game_dir: Option<PathBuf>,
    config: AppConfig,
    resolved_logs_dir: Option<ResolvedLogDir>,
    archive: Arc<Mutex<ArchiveIndex>>,
    report_cache: Arc<Mutex<Option<ReportCache>>>,
    html_cache: Arc<Mutex<Option<HtmlCache>>>,
    ei_manager: Option<Arc<EiManager>>,
    ei_status: Option<EiRuntimeStatus>,
    ei_latest_release: Option<EiReleaseInfo>,
    ei_install_in_progress: bool,
    watcher: Option<LogWatcher>,
    watcher_rx: Option<mpsc::UnboundedReceiver<WatcherEvent>>,
    high_queue: VecDeque<WorkItem>,
    low_queue: VecDeque<WorkItem>,
    active_job: Option<ActiveJob>,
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

fn archive_stats(entries: &[ArchiveEntry]) -> u64 {
    entries.iter().map(|entry| entry.size_bytes).sum()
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
    fn publish_archive_and_caches(&self) {
        let (entries, total_bytes) = {
            let archive = lock_unpoisoned(&self.archive);
            let vec = archive.entries().to_vec();
            let bytes = archive_stats(&vec);
            (Arc::new(vec), bytes)
        };
        let report_count = lock_unpoisoned(&self.report_cache)
            .as_ref()
            .map_or(0, |c| c.list_entries().len());
        let (html_count, html_bytes, html_paths) = lock_unpoisoned(&self.html_cache)
            .as_ref()
            .map_or((0, 0, HashMap::new()), |c| {
                (c.len(), c.total_bytes(), c.cached_paths())
            });
        let html_paths = Arc::new(html_paths);

        update_snapshot(&self.snapshot, |snap| {
            snap.archive_entries = entries;
            snap.total_archive_bytes = total_bytes;
            snap.report_cache_count = report_count;
            snap.html_cache_count = html_count;
            snap.html_cache_bytes = html_bytes;
            snap.html_cached_paths = html_paths;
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
        let archive = Arc::clone(&self.archive);
        let report_cache = Arc::clone(&self.report_cache);

        let res = tokio::task::spawn_blocking(move || {
            let mut archive = lock_unpoisoned(&archive);
            let known_keys: HashSet<CacheKey> =
                archive.entries().iter().map(|e| e.key.clone()).collect();
            let stats = archive.rescan(&logs_dir)?;
            let newest_new = if auto_parse_new && stats.indexed_new > 0 {
                archive
                    .entries()
                    .iter()
                    .find(|entry| !known_keys.contains(&entry.key))
                    .cloned()
            } else {
                None
            };
            if let Some(cache) = lock_unpoisoned(&report_cache).as_ref() {
                let _ = archive.sync_from_report_cache(cache);
            }
            if let Err(err) = archive.save() {
                tracing::warn!(error = %err, "failed to persist archive_index.bin");
            }
            Ok::<_, MistLogError>((stats, newest_new))
        })
        .await;

        match res {
            Ok(Ok((stats, newest_new))) => {
                tracing::info!(
                    total = stats.total_entries,
                    new = stats.indexed_new,
                    reused = stats.reused_cached,
                    pruned = stats.pruned_missing,
                    "archive rescan completed"
                );
                update_snapshot(&self.snapshot, |snap| snap.logs_error = None);
                self.publish_archive_and_caches();
                if let Some(entry) = newest_new {
                    self.maybe_auto_enqueue(&entry);
                }
                self.maybe_enqueue_idle_backlog();
            }
            Ok(Err(err)) => {
                tracing::warn!(error = %err, "archive rescan failed");
                update_snapshot(&self.snapshot, |snap| {
                    snap.logs_error = Some(err.to_string());
                });
            }
            Err(err) => {
                tracing::error!(error = %err, "archive rescan worker panicked");
            }
        }
    }

    async fn handle_new_log(&mut self, path: PathBuf) {
        let Some(logs_dir) = self.resolved_logs_dir.as_ref().map(|r| r.path.clone()) else {
            return;
        };
        let archive = Arc::clone(&self.archive);
        let res = tokio::task::spawn_blocking(move || {
            let mut archive = lock_unpoisoned(&archive);
            let indexed = archive.index_single_file(&logs_dir, &path)?;
            if indexed.is_some()
                && let Err(err) = archive.save()
            {
                tracing::warn!(error = %err, "failed to persist archive_index.bin");
            }
            Ok::<_, MistLogError>(indexed)
        })
        .await;

        match res {
            Ok(Ok(Some(entry))) => {
                tracing::info!(
                    boss = %entry.boss_name,
                    category = %entry.category,
                    size_bytes = entry.size_bytes,
                    "indexed new ArcDPS log"
                );
                self.publish_archive_and_caches();
                self.maybe_auto_enqueue(&entry);
            }
            Ok(Ok(None)) => {}
            Ok(Err(err)) => {
                tracing::warn!(error = %err, "failed to index arriving combat log");
            }
            Err(err) => {
                tracing::error!(error = %err, "single-file index worker panicked");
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

    fn is_key_queued_or_active(&self, key: &CacheKey, is_html: bool) -> bool {
        let active_match = !is_html && self.active_job.as_ref().is_some_and(|job| &job.key == key);
        active_match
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

        let candidates: Vec<CacheKey> = lock_unpoisoned(&self.archive)
            .entries()
            .iter()
            .filter(|entry| {
                entry.outcome.is_none()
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
        if self.is_key_queued_or_active(item.key(), item.is_html()) {
            return;
        }

        match item.priority() {
            JobPriority::High => self.high_queue.push_front(item),
            JobPriority::Low => self.low_queue.push_back(item),
        }
    }

    fn cancel_low_priority_job(&mut self) {
        if let Some(job) = self.active_job.as_ref()
            && job.priority == JobPriority::Low
        {
            job.cancel.cancel();
        }
    }

    fn maybe_spawn_next_job(&mut self) {
        if self.active_job.is_some() {
            return;
        }
        let Some(item) = self
            .high_queue
            .pop_front()
            .or_else(|| self.low_queue.pop_front())
        else {
            self.publish_batch_progress();
            return;
        };

        let Some(executable) = ei_executable_from_status(self.ei_status.as_ref()) else {
            let msg = "GW2EICLI is not ready. Configure or install it in Nexus Options.";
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
            priority,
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
        let report_cache = Arc::clone(&self.report_cache);
        let archive = Arc::clone(&self.archive);
        let log_path = entry.path.clone();

        tokio::spawn(async move {
            let runner = EiRunner::new(executable, work_dir, memory_limit_mb);
            let raw_res = runner.parse_to_raw_json(&log_path, task_cancel).await;
            let result = match raw_res {
                Ok(raw) => {
                    let parse_key = key.clone();
                    let parse_res = tokio::task::spawn_blocking(move || {
                        let report = parse_and_normalize_file(&raw.json_path)?;
                        drop(raw);
                        if let Some(cache) = lock_unpoisoned(&report_cache).as_mut()
                            && let Err(err) = cache.put(&parse_key, &entry, &report)
                        {
                            tracing::warn!(error = %err, "failed to write report cache");
                        }
                        {
                            let mut arch = lock_unpoisoned(&archive);
                            let _ = arch.record_outcome(&parse_key, &report);
                            if let Err(err) = arch.save() {
                                tracing::warn!(error = %err, "failed to save archive index");
                            }
                        }
                        Ok::<_, MistLogError>((parse_key, report))
                    })
                    .await;
                    match parse_res {
                        Ok(Ok((k, r))) => {
                            let _ = tx.send(InternalEvent::ParseFinished {
                                key: k,
                                priority,
                                auto_select,
                                auto_html,
                                log_path,
                                result: Box::new(Ok(r)),
                            });
                            return;
                        }
                        Ok(Err(err)) => Err(err),
                        Err(err) => Err(MistLogError::TaskJoin(err.to_string())),
                    }
                }
                Err(err) => Err(err),
            };

            let _ = tx.send(InternalEvent::ParseFinished {
                key,
                priority,
                auto_select,
                auto_html,
                log_path,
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
        let html_cache = Arc::clone(&self.html_cache);
        let parse_combat_replay = self.config.parse_combat_replay_html;
        let use_external_scripts = self.config.html_external_scripts;
        let cache_root = self.addon_dir.join("cache");
        let html_out_dir = cache_root.join("html_tmp");
        let scripts_dir = use_external_scripts.then(|| {
            lock_unpoisoned(&html_cache).as_ref().map_or_else(
                || cache_root.join("html").join("scripts"),
                |cache| cache.scripts_dir().to_path_buf(),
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
            let result = match gen_res {
                Ok(generated_path) => {
                    let store_res = tokio::task::spawn_blocking(move || {
                        let stored = if let Some(cache) = lock_unpoisoned(&html_cache).as_mut() {
                            cache.put_file(&key, &generated_path)?
                        } else {
                            generated_path
                        };
                        Ok::<_, MistLogError>(stored)
                    })
                    .await;
                    match store_res {
                        Ok(inner) => inner,
                        Err(err) => Err(MistLogError::TaskJoin(err.to_string())),
                    }
                }
                Err(err) => Err(err),
            };
            let _ = tx.send(InternalEvent::HtmlFinished { open_after, result });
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
                self.handle_parse_request(key, priority, false, false);
            }
            EngineCommand::GenerateHtml { key, open_after } => {
                self.handle_generate_html(key, open_after).await;
            }
            EngineCommand::DeleteSingleLog(key) => {
                self.handle_delete_single_log(key).await;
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
                self.cancel_low_priority_job();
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
                let rc = Arc::clone(&self.report_cache);
                let _ = tokio::task::spawn_blocking(move || {
                    if let Some(cache) = lock_unpoisoned(&rc).as_mut()
                        && let Err(err) = cache.clear()
                    {
                        tracing::warn!(error = %err, "failed to clear report cache");
                    }
                })
                .await;
                self.publish_archive_and_caches();
            }
            EngineCommand::ClearHtmlCache => {
                let hc = Arc::clone(&self.html_cache);
                let _ = tokio::task::spawn_blocking(move || {
                    if let Some(cache) = lock_unpoisoned(&hc).as_mut()
                        && let Err(err) = cache.clear()
                    {
                        tracing::warn!(error = %err, "failed to clear HTML cache");
                    }
                })
                .await;
                self.publish_archive_and_caches();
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

        let rc = Arc::clone(&self.report_cache);
        let lookup_key = key.clone();
        let cached = tokio::task::spawn_blocking(move || {
            lock_unpoisoned(&rc)
                .as_mut()
                .and_then(|cache| cache.get(&lookup_key).ok().flatten())
        })
        .await
        .ok()
        .flatten();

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

        if self.config.parse_on_select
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

        let archive = Arc::clone(&self.archive);
        let rc = Arc::clone(&self.report_cache);
        let hc = Arc::clone(&self.html_cache);
        let del_key = key.clone();

        let res = tokio::task::spawn_blocking(move || {
            let mut arch = lock_unpoisoned(&archive);
            let mut report_guard = lock_unpoisoned(&rc);
            let mut html_guard = lock_unpoisoned(&hc);
            arch.delete_single_entry(
                &logs_dir,
                &del_key,
                report_guard.as_mut(),
                html_guard.as_mut(),
            )
        })
        .await;

        match res {
            Ok(Ok(report)) => {
                if report.deleted_count > 0 {
                    update_snapshot(&self.snapshot, |snap| {
                        if snap.active_key.as_ref() == Some(&key) {
                            snap.active_key = None;
                            snap.active_report = None;
                        }
                        snap.delete_error = report.failed.first().map(|f| f.reason.clone());
                    });
                    self.publish_archive_and_caches();
                } else if let Some(first_err) = report.failed.first() {
                    update_snapshot(&self.snapshot, |snap| {
                        snap.delete_error = Some(first_err.reason.clone());
                    });
                }
            }
            Ok(Err(err)) => {
                tracing::warn!(error = %err, "single log delete failed");
                update_snapshot(&self.snapshot, |snap| {
                    snap.delete_error = Some(err.to_string());
                });
            }
            Err(err) => {
                tracing::error!(error = %err, "single log delete worker panicked");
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
        let entry_opt = lock_unpoisoned(&self.archive).get(&key).cloned();
        let Some(entry) = entry_opt else {
            return;
        };

        if !matches!(self.ei_status, Some(EiRuntimeStatus::Ready { .. })) {
            if auto_select {
                update_snapshot(&self.snapshot, |snap| {
                    snap.parse_error = Some(
                        "GW2EICLI is not ready. Install or configure it in Nexus Options."
                            .to_owned(),
                    );
                });
            }
            return;
        }

        if priority == JobPriority::High {
            self.cancel_low_priority_job();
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
        let hc = Arc::clone(&self.html_cache);
        let lookup_key = key.clone();
        let cached_path = tokio::task::spawn_blocking(move || {
            lock_unpoisoned(&hc)
                .as_mut()
                .and_then(|cache| cache.get(&lookup_key).ok().flatten())
        })
        .await
        .ok()
        .flatten();

        if let Some(path) = cached_path {
            if open_after && let Err(err) = open_in_shell(&path.to_string_lossy()) {
                tracing::warn!(error = %err, path = %path.display(), "failed to open cached HTML");
                update_snapshot(&self.snapshot, |snap| {
                    snap.parse_error = Some(format!("Failed to open HTML: {err}"));
                });
            }
            return;
        }

        let entry_opt = lock_unpoisoned(&self.archive).get(&key).cloned();
        let Some(entry) = entry_opt else {
            return;
        };

        self.cancel_low_priority_job();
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
            let entry_opt = lock_unpoisoned(&self.archive).get(&key).cloned();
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
        if let Ok(Err(err)) = save_res {
            tracing::warn!(error = %err, "failed to save config.json");
        }

        self.config = new_cfg.clone();
        update_snapshot(&self.snapshot, |snap| {
            snap.config = new_cfg;
            snap.config_revision = snap.config_revision.saturating_add(1);
        });

        if report_cache_changed {
            let cache_dir = self.addon_dir.join("cache");
            let max_entries = self.config.cache_max_entries;
            let max_mb = self.config.cache_max_mb;
            let rc = Arc::clone(&self.report_cache);
            let _ = tokio::task::spawn_blocking(move || {
                match ReportCache::open(cache_dir, max_entries, max_mb) {
                    Ok(cache) => *lock_unpoisoned(&rc) = Some(cache),
                    Err(err) => tracing::warn!(error = %err, "failed to reopen report cache"),
                }
            })
            .await;
            self.publish_archive_and_caches();
        }

        if html_cache_changed {
            let cache_dir = self.addon_dir.join("cache");
            let max_mb = self.config.html_cache_max_mb;
            let hc = Arc::clone(&self.html_cache);
            let _ =
                tokio::task::spawn_blocking(move || match HtmlCache::open(&cache_dir, max_mb) {
                    Ok(cache) => *lock_unpoisoned(&hc) = Some(cache),
                    Err(err) => tracing::warn!(error = %err, "failed to reopen HTML cache"),
                })
                .await;
            self.publish_archive_and_caches();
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
            self.cancel_low_priority_job();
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
                result,
            } => {
                self.handle_parse_finished(
                    key,
                    priority,
                    auto_select,
                    auto_html,
                    log_path,
                    *result,
                );
            }
            InternalEvent::HtmlFinished { open_after, result } => {
                self.handle_html_finished(open_after, result);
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
        }
    }

    fn handle_parse_finished(
        &mut self,
        key: CacheKey,
        priority: JobPriority,
        auto_select: bool,
        auto_html: bool,
        log_path: PathBuf,
        result: mistlog_core::Result<CompactReport>,
    ) {
        self.active_job = None;
        if priority == JobPriority::Low && self.batch_total > 0 {
            self.batch_done = self.batch_done.saturating_add(1);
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
                self.publish_archive_and_caches();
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
            }
        }
        self.maybe_spawn_next_job();
    }

    fn handle_html_finished(&mut self, open_after: bool, result: mistlog_core::Result<PathBuf>) {
        self.active_job = None;
        update_snapshot(&self.snapshot, |snap| {
            snap.html_generating = false;
            snap.html_generating_key = None;
        });
        match result {
            Ok(path) => {
                self.publish_archive_and_caches();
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

struct InitBundle {
    config: AppConfig,
    resolved_logs_dir: Option<ResolvedLogDir>,
    scan_error: Option<String>,
    archive: ArchiveIndex,
    report_cache: Option<ReportCache>,
    html_cache: Option<HtmlCache>,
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

    let index_path = addon_dir.join("archive_index.bin");
    let mut archive = ArchiveIndex::open(index_path.clone()).unwrap_or_else(|err| {
        tracing::warn!(error = %err, "failed to open archive_index.bin, starting empty");
        ArchiveIndex::empty(index_path)
    });

    let cache_dir = addon_dir.join("cache");
    let report_cache = ReportCache::open(
        cache_dir.clone(),
        config.cache_max_entries,
        config.cache_max_mb,
    )
    .map_err(|err| tracing::warn!(error = %err, "failed to open report cache"))
    .ok();
    let html_cache = HtmlCache::open(&cache_dir, config.html_cache_max_mb)
        .map_err(|err| tracing::warn!(error = %err, "failed to open HTML cache"))
        .ok();

    let mut scan_error = logs_error;
    if let Some(dir) = resolved_logs_dir.as_ref() {
        match archive.rescan(&dir.path) {
            Ok(stats) => {
                tracing::info!(
                    logs_dir = %dir.path.display(),
                    total = stats.total_entries,
                    new = stats.indexed_new,
                    reused = stats.reused_cached,
                    "initial archive scan complete"
                );
            }
            Err(err) => {
                tracing::warn!(error = %err, "initial archive scan failed");
                scan_error = Some(err.to_string());
            }
        }
    }
    if let Some(cache) = report_cache.as_ref() {
        let _ = archive.sync_from_report_cache(cache);
    }
    if let Err(err) = archive.save() {
        tracing::warn!(error = %err, "failed to save initial archive_index.bin");
    }

    InitBundle {
        config,
        resolved_logs_dir,
        scan_error,
        archive,
        report_cache,
        html_cache,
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

    let bundle = match init {
        Ok(values) => values,
        Err(err) => {
            tracing::error!(error = %err, "startup engine initialization panicked");
            return;
        }
    };

    if cancel.is_cancelled() {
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
        archive: Arc::new(Mutex::new(bundle.archive)),
        report_cache: Arc::new(Mutex::new(bundle.report_cache)),
        html_cache: Arc::new(Mutex::new(bundle.html_cache)),
        ei_manager,
        ei_status: None,
        ei_latest_release: None,
        ei_install_in_progress: false,
        watcher: None,
        watcher_rx: None,
        high_queue: VecDeque::new(),
        low_queue: VecDeque::new(),
        active_job: None,
        batch_total: 0,
        batch_done: 0,
        snapshot,
        internal_tx,
        root_cancel: cancel.clone(),
    };

    let cfg_for_snap = ctx.config.clone();
    let logs_for_snap = ctx.resolved_logs_dir.clone();
    let scan_error = bundle.scan_error;
    update_snapshot(&ctx.snapshot, |snap| {
        snap.config = cfg_for_snap;
        snap.config_revision = 1;
        snap.resolved_logs_dir = logs_for_snap;
        snap.logs_error = scan_error;
        snap.startup_complete = true;
    });
    ctx.publish_archive_and_caches();

    if let Some(manager) = ctx.ei_manager.clone() {
        let status = manager.probe_health(&ctx.config).await;
        tracing::info!(?status, "probed GW2EICLI runtime health");
        let is_ready = matches!(status, EiRuntimeStatus::Ready { .. });
        ctx.ei_status = Some(status.clone());
        update_snapshot(&ctx.snapshot, |snap| snap.ei_status = Some(status));
        if is_ready {
            ctx.maybe_enqueue_idle_backlog();
        }
        ctx.spawn_ei_update_check();
    }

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

/// Closes open `MistLog` windows on Escape without aliasing `AtomicBool` as `&mut bool`.
pub extern "C-unwind" fn on_wnd_proc(
    _h_wnd: HWND,
    u_msg: u32,
    w_param: WPARAM,
    _l_param: LPARAM,
) -> u32 {
    if u_msg == WM_KEYDOWN
        && w_param.0 == VK_ESCAPE
        && (UNDOCKED_OPEN.swap(false, Ordering::AcqRel) || MAIN_OPEN.swap(false, Ordering::AcqRel))
    {
        return 0;
    }
    1
}
