use std::collections::{HashMap, HashSet, VecDeque};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, PoisonError, RwLock};
use std::time::{Duration, Instant};

use mistlog_core::constants::WINGMAN_BASE_URL;
use mistlog_core::{
    AppConfig, ArchiveEntry, BatchItemOutput, CacheKey, CompactReport, DotNetInstallMode,
    DotNetManager, DotNetReleaseInfo, DotNetRuntimeStatus, DpsReportClient, DpsReportUploadOptions,
    DpsReportUploadResult, EiInstallMode, EiManager, EiReleaseInfo, EiRunner, EiRuntimeStatus,
    EncounterCategory, LogEntry, LogParser, LogWatcher, LogWatcherConfig, MistLogError,
    ResolvedLogDir, StoreHandle, StoreLimits, StoreSnapshot, StoreWorker, WatcherEvent,
    WingmanClient, WingmanEiOutcome, is_trusted_dps_report_url, is_trusted_wingman_url,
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
pub enum ClipboardTarget {
    DpsReport,
    Wingman,
}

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
    UploadDpsReport {
        key: CacheKey,
        open_after: bool,
        copy_after: bool,
    },
    DismissUploadError,
    UploadWingman {
        key: CacheKey,
        open_after: bool,
        copy_after: bool,
    },
    DismissWingmanError,
    GenerateDpsReportToken,
    DeleteSingleLog(CacheKey),
    TogglePin(CacheKey),
    ProbeEiHealth,
    StartBatchParse {
        keys: Vec<CacheKey>,
    },
    CancelBatchParse,
    CheckEiUpdates,
    InstallOrUpdateEi,
    VerifyEi,
    CheckDotNetUpdates,
    InstallOrUpdateDotNet,
    VerifyDotNet,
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
    pub dotnet_status: Option<DotNetRuntimeStatus>,
    pub dotnet_managed_installed: bool,
    pub dotnet_latest_release: Option<DotNetReleaseInfo>,
    pub dotnet_update_available: bool,
    pub dotnet_install_in_progress: bool,
    pub dotnet_verifying: bool,
    pub dotnet_action_message: Option<String>,
    pub ei_status: Option<EiRuntimeStatus>,
    pub ei_managed_installed: bool,
    pub ei_latest_release: Option<EiReleaseInfo>,
    pub ei_update_available: bool,
    pub ei_install_in_progress: bool,
    pub ei_verifying: bool,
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
    pub dps_uploading_key: Option<CacheKey>,
    pub dps_queued_keys: HashSet<CacheKey>,
    pub dps_copy_armed_keys: HashSet<CacheKey>,
    pub dps_upload_error: Option<(CacheKey, String)>,
    pub wingman_uploading_key: Option<CacheKey>,
    pub wingman_polling_keys: HashSet<CacheKey>,
    pub wingman_queued_keys: HashSet<CacheKey>,
    pub wingman_copy_armed_keys: HashSet<CacheKey>,
    pub wingman_error: Option<(CacheKey, String)>,
    pub pending_clipboard_copy: Option<(u64, ClipboardTarget, String)>,
    pub dps_token_generating: bool,
    pub dps_token_status: Option<std::result::Result<String, String>>,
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
            dotnet_status: None,
            dotnet_managed_installed: false,
            dotnet_latest_release: None,
            dotnet_update_available: false,
            dotnet_install_in_progress: false,
            dotnet_verifying: false,
            dotnet_action_message: None,
            ei_status: None,
            ei_managed_installed: false,
            ei_latest_release: None,
            ei_update_available: false,
            ei_install_in_progress: false,
            ei_verifying: false,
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
            dps_uploading_key: None,
            dps_queued_keys: HashSet::new(),
            dps_copy_armed_keys: HashSet::new(),
            dps_upload_error: None,
            wingman_uploading_key: None,
            wingman_polling_keys: HashSet::new(),
            wingman_queued_keys: HashSet::new(),
            wingman_copy_armed_keys: HashSet::new(),
            wingman_error: None,
            pending_clipboard_copy: None,
            dps_token_generating: false,
            dps_token_status: None,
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

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ActiveJobKind {
    Parse,
    Html,
    WingmanUpload,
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
    WingmanUpload {
        key: CacheKey,
        path: PathBuf,
        species_id: Option<u16>,
        size_bytes: u64,
        priority: JobPriority,
        open_after: bool,
        copy_after: bool,
    },
}

impl WorkItem {
    fn key(&self) -> &CacheKey {
        match self {
            Self::Parse { key, .. } | Self::Html { key, .. } | Self::WingmanUpload { key, .. } => {
                key
            }
        }
    }

    fn kind(&self) -> ActiveJobKind {
        match self {
            Self::Parse { .. } => ActiveJobKind::Parse,
            Self::Html { .. } => ActiveJobKind::Html,
            Self::WingmanUpload { .. } => ActiveJobKind::WingmanUpload,
        }
    }

    fn priority(&self) -> JobPriority {
        match self {
            Self::Parse { priority, .. } | Self::WingmanUpload { priority, .. } => *priority,
            Self::Html { .. } => JobPriority::High,
        }
    }

    fn wingman_copy_after(&self) -> bool {
        matches!(
            self,
            Self::WingmanUpload {
                copy_after: true,
                ..
            }
        )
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
    EiReleaseChecked {
        result: mistlog_core::Result<EiReleaseInfo>,
        user_initiated: bool,
    },
    EiInstallFinished {
        result: mistlog_core::Result<String>,
    },
    DotNetReleaseChecked {
        result: mistlog_core::Result<DotNetReleaseInfo>,
        user_initiated: bool,
    },
    DotNetInstallFinished {
        result: mistlog_core::Result<String>,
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
    DpsUploadFinished {
        key: CacheKey,
        snapshot: Option<StoreSnapshot>,
        result: mistlog_core::Result<DpsReportUploadResult>,
    },
    DpsTokenFinished {
        result: mistlog_core::Result<String>,
    },
    WingmanEiFinished {
        key: CacheKey,
        file_name: String,
        file_size: u64,
        species_id: Option<u16>,
        recorded_account: Option<String>,
        snapshot: Option<StoreSnapshot>,
        result: mistlog_core::Result<WingmanEiOutcome>,
    },
    WingmanPermalinkFinished {
        key: CacheKey,
        was_refused: bool,
        snapshot: Option<StoreSnapshot>,
        result: mistlog_core::Result<Option<String>>,
    },
    WakeScheduler,
}

struct DpsUploadItem {
    key: CacheKey,
    path: PathBuf,
    category: EncounterCategory,
    open_after: bool,
    copy_after: bool,
}

struct DpsUploadActive {
    key: CacheKey,
    open_after: bool,
    copy_after: bool,
    cancel: CancellationToken,
}

#[derive(Default)]
struct DpsUploadQueue {
    active: Option<DpsUploadActive>,
    high: VecDeque<DpsUploadItem>,
    low: VecDeque<DpsUploadItem>,
}

impl DpsUploadQueue {
    /// Enqueues a `dps.report` upload, deduplicating against active/queued items.
    /// Manual (`high_priority = true`) requests promote waiting auto-uploads to `high`
    /// and upgrade completion flags on an already-running auto-upload.
    fn enqueue(&mut self, item: DpsUploadItem, high_priority: bool) {
        if let Some(active) = self.active.as_mut()
            && active.key == item.key
        {
            if high_priority {
                active.open_after |= item.open_after;
                active.copy_after |= item.copy_after;
            }
            return;
        }

        if let Some(existing) = self.high.iter_mut().find(|q| q.key == item.key) {
            if high_priority {
                existing.open_after |= item.open_after;
                existing.copy_after |= item.copy_after;
            }
            return;
        }

        if let Some(pos) = self.low.iter().position(|q| q.key == item.key) {
            if high_priority && let Some(mut promoted) = self.low.remove(pos) {
                promoted.open_after |= item.open_after;
                promoted.copy_after |= item.copy_after;
                self.high.push_back(promoted);
            }
            return;
        }

        if high_priority {
            self.high.push_back(item);
        } else {
            self.low.push_back(item);
        }
    }

    fn pop_next(&mut self) -> Option<DpsUploadItem> {
        self.high.pop_front().or_else(|| self.low.pop_front())
    }

    fn remove_and_cancel(&mut self, key: &CacheKey) {
        self.high.retain(|item| &item.key != key);
        self.low.retain(|item| &item.key != key);
        if let Some(active) = self.active.take_if(|active| &active.key == key) {
            active.cancel.cancel();
        }
    }

    fn queued_keys(&self) -> HashSet<CacheKey> {
        self.high
            .iter()
            .chain(self.low.iter())
            .map(|item| item.key.clone())
            .collect()
    }

    fn copy_armed_keys(&self) -> HashSet<CacheKey> {
        let mut keys: HashSet<CacheKey> = self
            .high
            .iter()
            .chain(self.low.iter())
            .filter(|item| item.copy_after)
            .map(|item| item.key.clone())
            .collect();
        if let Some(active) = self.active.as_ref()
            && active.copy_after
        {
            keys.insert(active.key.clone());
        }
        keys
    }
}

struct ActiveJob {
    key: CacheKey,
    batch_keys: VecDeque<CacheKey>,
    kind: ActiveJobKind,
    priority: JobPriority,
    preempted: bool,
    open_after: bool,
    copy_after: bool,
    cancel: CancellationToken,
}

struct WingmanPollActive {
    open_after: bool,
    copy_after: bool,
    cancel: CancellationToken,
}

struct EngineContext {
    addon_dir: PathBuf,
    game_dir: Option<PathBuf>,
    config: AppConfig,
    resolved_logs_dir: Option<ResolvedLogDir>,
    store: Option<StoreWorker>,
    entries: Vec<ArchiveEntry>,
    dotnet_manager: Option<Arc<DotNetManager>>,
    dotnet_status: Option<DotNetRuntimeStatus>,
    dotnet_latest_release: Option<DotNetReleaseInfo>,
    dotnet_install_in_progress: bool,
    ei_manager: Option<Arc<EiManager>>,
    ei_status: Option<EiRuntimeStatus>,
    ei_latest_release: Option<EiReleaseInfo>,
    ei_install_in_progress: bool,
    watcher: Option<LogWatcher>,
    watcher_rx: Option<mpsc::UnboundedReceiver<WatcherEvent>>,
    high_queue: VecDeque<WorkItem>,
    low_queue: VecDeque<WorkItem>,
    active_job: Option<ActiveJob>,
    dps_client: Option<DpsReportClient>,
    wingman_client: Option<WingmanClient>,
    wingman_polling: HashMap<CacheKey, WingmanPollActive>,
    dps_uploads: DpsUploadQueue,
    dps_token_cancel: Option<CancellationToken>,
    next_clipboard_seq: u64,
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

fn parse_numeric_version_segments(raw: &str) -> Option<Vec<u64>> {
    let trimmed = raw.trim();
    let stripped = trimmed
        .strip_prefix('v')
        .or_else(|| trimmed.strip_prefix('V'))
        .unwrap_or(trimmed);
    let core = stripped.split(['-', '+']).next()?;
    if core.is_empty() {
        return None;
    }
    core.split('.').map(|seg| seg.parse::<u64>().ok()).collect()
}

fn is_newer_tag(installed: Option<&str>, latest_tag: &str) -> bool {
    let Some(inst) = installed else {
        return true;
    };
    let latest_trimmed = latest_tag.trim();
    if latest_trimmed.is_empty() {
        return false;
    }
    if let (Some(inst_segs), Some(latest_segs)) = (
        parse_numeric_version_segments(inst),
        parse_numeric_version_segments(latest_trimmed),
    ) {
        let max_len = inst_segs.len().max(latest_segs.len());
        for i in 0..max_len {
            let a = inst_segs.get(i).copied().unwrap_or(0);
            let b = latest_segs.get(i).copied().unwrap_or(0);
            if b != a {
                return b > a;
            }
        }
        return false;
    }
    let clean_inst = inst
        .trim()
        .strip_prefix('v')
        .or_else(|| inst.trim().strip_prefix('V'))
        .unwrap_or(inst.trim());
    let clean_latest = latest_trimmed
        .strip_prefix('v')
        .or_else(|| latest_trimmed.strip_prefix('V'))
        .unwrap_or(latest_trimmed);
    clean_inst != clean_latest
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

enum ResolvedDotNet {
    SystemDefault,
    ExplicitRoot(PathBuf),
    Unavailable(String),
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

    fn resolve_active_dotnet(&self) -> ResolvedDotNet {
        match &self.dotnet_status {
            Some(DotNetRuntimeStatus::Ready {
                dotnet_root: Some(root),
                ..
            }) => ResolvedDotNet::ExplicitRoot(root.clone()),
            Some(DotNetRuntimeStatus::Ready {
                source: mistlog_core::DotNetActiveSource::ManualSystem,
                dotnet_root: None,
                ..
            }) => ResolvedDotNet::SystemDefault,
            Some(DotNetRuntimeStatus::Ready {
                dotnet_root: None, ..
            }) => ResolvedDotNet::Unavailable(
                "Active .NET 10 runtime path could not be resolved.".to_owned(),
            ),
            Some(DotNetRuntimeStatus::Missing { details, .. }) => {
                ResolvedDotNet::Unavailable(details.clone())
            }
            None => {
                ResolvedDotNet::Unavailable(".NET 10 runtime has not been probed yet.".to_owned())
            }
        }
    }

    fn resolve_ready_runtime(&self) -> Result<(PathBuf, Option<PathBuf>), &'static str> {
        let Some(executable) = ei_executable_from_status(self.ei_status.as_ref()) else {
            return Err("Elite Insights is not ready. Install or verify it in MistLog Settings.");
        };
        let dotnet_root = match self.resolve_active_dotnet() {
            ResolvedDotNet::SystemDefault => None,
            ResolvedDotNet::ExplicitRoot(root) => Some(root),
            ResolvedDotNet::Unavailable(_) => {
                return Err(
                    "Active .NET 10 runtime is not ready. Configure it in MistLog Settings.",
                );
            }
        };
        Ok((executable, dotnet_root))
    }

    async fn probe_runtimes(&mut self) {
        if let Some(dotnet_mgr) = self.dotnet_manager.clone() {
            let dotnet_status = dotnet_mgr.probe_runtime(&self.config).await;
            tracing::info!(?dotnet_status, "probed .NET 10 runtime health");
            let managed_installed = dotnet_mgr.has_managed_install();
            let managed_version = dotnet_mgr.managed_version();
            let update_avail = managed_installed
                && self
                    .dotnet_latest_release
                    .as_ref()
                    .is_some_and(|rel| is_newer_tag(managed_version.as_deref(), &rel.version));
            self.dotnet_status = Some(dotnet_status.clone());
            update_snapshot(&self.snapshot, |snap| {
                snap.dotnet_status = Some(dotnet_status);
                snap.dotnet_managed_installed = managed_installed;
                snap.dotnet_update_available = update_avail;
            });
        }

        let Some(ei_mgr) = self.ei_manager.clone() else {
            return;
        };
        let status = match self.resolve_active_dotnet() {
            ResolvedDotNet::Unavailable(details) => {
                if ei_mgr.resolve_executable(&self.config).is_some() {
                    EiRuntimeStatus::DotNetMissing {
                        details,
                        install_hint: "Install or configure a .NET 10 runtime in MistLog Settings."
                            .to_owned(),
                    }
                } else {
                    EiRuntimeStatus::NotInstalled
                }
            }
            ResolvedDotNet::SystemDefault => ei_mgr.probe_health(&self.config, None).await,
            ResolvedDotNet::ExplicitRoot(root) => {
                ei_mgr.probe_health(&self.config, Some(&root)).await
            }
        };
        tracing::info!(?status, "probed GW2EICLI runtime health");
        let is_ready = matches!(status, EiRuntimeStatus::Ready { .. });
        let managed_installed = ei_mgr.has_managed_install();
        let managed_version = ei_mgr.installed_version();
        let ei_update_avail = managed_installed
            && self
                .ei_latest_release
                .as_ref()
                .is_some_and(|rel| is_newer_tag(managed_version.as_deref(), &rel.tag_name));
        self.ei_status = Some(status.clone());
        update_snapshot(&self.snapshot, |snap| {
            snap.ei_status = Some(status);
            snap.ei_managed_installed = managed_installed;
            snap.ei_update_available = ei_update_avail;
            if is_ready {
                snap.parse_error = None;
            }
        });
        if is_ready {
            self.maybe_enqueue_idle_backlog();
        }
    }

    async fn probe_startup_runtimes(&mut self) {
        self.probe_runtimes().await;
        let check_ei = self.config.ei_mode == EiInstallMode::Managed
            || self
                .ei_manager
                .as_ref()
                .is_some_and(|m| m.has_managed_install());
        if check_ei {
            self.spawn_ei_update_check(false);
        }
        let check_dotnet = self.config.dotnet_mode == DotNetInstallMode::Managed
            || self
                .dotnet_manager
                .as_ref()
                .is_some_and(|m| m.has_managed_install());
        if check_dotnet {
            self.spawn_dotnet_update_check(false);
        }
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
            && (self
                .low_queue
                .iter()
                .any(|item| item.kind() == ActiveJobKind::Parse)
                || self.active_job.as_ref().is_some_and(|job| {
                    job.kind == ActiveJobKind::Parse && job.priority == JobPriority::Low
                })) {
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
                let new_entries: Vec<ArchiveEntry> = if auto_parse_new && stats.indexed_new > 0 {
                    snap.entries
                        .iter()
                        .filter(|entry| !known_keys.contains(&entry.key))
                        .cloned()
                        .collect()
                } else {
                    Vec::new()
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
                for entry in &new_entries {
                    self.maybe_auto_upload(entry);
                }
                if let Some(newest) = new_entries.first() {
                    self.maybe_auto_enqueue(newest);
                }
                for entry in &new_entries {
                    self.maybe_auto_upload_wingman(entry);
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
                self.maybe_auto_upload(&entry);
                self.maybe_auto_upload_wingman(&entry);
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

    fn is_active(&self, key: &CacheKey, kind: ActiveJobKind) -> bool {
        self.active_job.as_ref().is_some_and(|job| {
            job.kind == kind
                && (&job.key == key
                    || (kind == ActiveJobKind::Parse && job.batch_keys.contains(key)))
        })
    }

    fn is_key_queued_or_active(&self, key: &CacheKey, kind: ActiveJobKind) -> bool {
        self.is_active(key, kind)
            || self
                .high_queue
                .iter()
                .chain(self.low_queue.iter())
                .any(|existing| existing.kind() == kind && existing.key() == key)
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
            .filter(|key| !self.is_key_queued_or_active(key, ActiveJobKind::Parse))
            .collect();

        if !keys.is_empty() {
            tracing::info!(count = keys.len(), "enqueuing idle backlog logs");
            self.handle_start_batch(keys);
        }
    }

    fn enqueue(&mut self, item: WorkItem) {
        let kind = item.kind();
        if self.is_active(item.key(), kind) {
            return;
        }

        match item.priority() {
            JobPriority::High => {
                if self
                    .high_queue
                    .iter()
                    .any(|existing| existing.kind() == kind && existing.key() == item.key())
                {
                    return;
                }
                let before = self.low_queue.len();
                self.low_queue
                    .retain(|existing| !(existing.kind() == kind && existing.key() == item.key()));
                let promoted = before.saturating_sub(self.low_queue.len());
                if kind == ActiveJobKind::Parse && promoted > 0 {
                    self.batch_total = self.batch_total.saturating_sub(promoted);
                }
                self.high_queue.push_front(item);
            }
            JobPriority::Low => {
                if self
                    .high_queue
                    .iter()
                    .chain(self.low_queue.iter())
                    .any(|existing| existing.kind() == kind && existing.key() == item.key())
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
        if self.active_job.is_some()
            || self.ei_install_in_progress
            || self.dotnet_install_in_progress
        {
            self.publish_batch_progress();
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

        if self.low_queue.len() >= 2
            && self
                .low_queue
                .iter()
                .take(2)
                .all(|item| item.kind() == ActiveJobKind::Parse)
        {
            let mut batch_items =
                Vec::with_capacity(self.low_queue.len().min(MAX_BATCH_CHUNK_SIZE));
            while batch_items.len() < MAX_BATCH_CHUNK_SIZE {
                if self
                    .low_queue
                    .front()
                    .is_some_and(|item| item.kind() == ActiveJobKind::Parse)
                {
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
        let (executable, dotnet_root) = match self.resolve_ready_runtime() {
            Ok(pair) => pair,
            Err(msg) => {
                update_snapshot(&self.snapshot, |snap| {
                    snap.parsing_key = None;
                    snap.parse_in_progress = None;
                    snap.parse_error = Some(msg.to_owned());
                });
                return;
            }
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

            let runner =
                EiRunner::new(executable, work_dir, memory_limit_mb).with_dotnet_root(dotnet_root);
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
            kind: ActiveJobKind::Parse,
            priority: JobPriority::Low,
            preempted: false,
            open_after: false,
            copy_after: false,
            cancel: job_cancel,
        });
        self.publish_batch_progress();
    }

    fn handle_dispatch_without_runtime(&mut self, item: &WorkItem, msg: &str) {
        match item.kind() {
            ActiveJobKind::Html => {
                update_snapshot(&self.snapshot, |snap| {
                    snap.html_generating = false;
                    snap.html_generating_key = None;
                    snap.parse_error = Some(msg.to_owned());
                });
            }
            ActiveJobKind::WingmanUpload => {
                let key = item.key().clone();
                update_snapshot(&self.snapshot, |snap| {
                    snap.wingman_error = Some((key, msg.to_owned()));
                });
                self.publish_wingman_state();
            }
            ActiveJobKind::Parse => {
                update_snapshot(&self.snapshot, |snap| {
                    snap.parsing_key = None;
                    snap.parse_in_progress = None;
                    snap.parse_error = Some(msg.to_owned());
                });
            }
        }
    }

    fn dispatch_single_item(&mut self, item: WorkItem) {
        let (executable, dotnet_root) = match self.resolve_ready_runtime() {
            Ok(pair) => pair,
            Err(msg) => {
                self.handle_dispatch_without_runtime(&item, msg);
                return;
            }
        };

        let active_key = item.key().clone();
        let active_kind = item.kind();
        let priority = item.priority();
        let (active_open_after, active_copy_after) = match &item {
            WorkItem::WingmanUpload {
                open_after,
                copy_after,
                ..
            } => (*open_after, *copy_after),
            _ => (false, false),
        };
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
                    dotnet_root,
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
                    dotnet_root,
                    work_dir,
                    memory_limit_mb,
                    task_cancel,
                    tx,
                    key,
                    path,
                    open_after,
                );
            }
            WorkItem::WingmanUpload {
                key,
                path,
                species_id,
                size_bytes,
                ..
            } => {
                self.spawn_wingman_ei_job(
                    executable,
                    dotnet_root,
                    work_dir,
                    memory_limit_mb,
                    task_cancel,
                    tx,
                    key,
                    path,
                    species_id,
                    size_bytes,
                );
            }
        }

        self.active_job = Some(ActiveJob {
            key: active_key,
            batch_keys: VecDeque::new(),
            kind: active_kind,
            priority,
            preempted: false,
            open_after: active_open_after,
            copy_after: active_copy_after,
            cancel: job_cancel,
        });
        self.publish_batch_progress();
        self.publish_wingman_state();
    }

    #[allow(clippy::too_many_arguments)]
    fn spawn_parse_job(
        &self,
        executable: PathBuf,
        dotnet_root: Option<PathBuf>,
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
            let runner =
                EiRunner::new(executable, work_dir, memory_limit_mb).with_dotnet_root(dotnet_root);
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
        dotnet_root: Option<PathBuf>,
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
            let runner =
                EiRunner::new(executable, work_dir, memory_limit_mb).with_dotnet_root(dotnet_root);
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
            EngineCommand::UploadDpsReport {
                key,
                open_after,
                copy_after,
            } => {
                self.handle_upload_dps_report(key, open_after, copy_after);
            }
            EngineCommand::DismissUploadError => {
                update_snapshot(&self.snapshot, |snap| {
                    snap.dps_upload_error = None;
                });
            }
            EngineCommand::UploadWingman {
                key,
                open_after,
                copy_after,
            } => {
                self.handle_upload_wingman(key, open_after, copy_after);
            }
            EngineCommand::DismissWingmanError => {
                update_snapshot(&self.snapshot, |snap| {
                    snap.wingman_error = None;
                });
            }
            EngineCommand::GenerateDpsReportToken => {
                self.handle_generate_dps_token();
            }
            EngineCommand::DeleteSingleLog(key) => {
                self.handle_delete_single_log(key).await;
            }
            EngineCommand::TogglePin(key) => {
                self.handle_toggle_pin(key).await;
            }
            EngineCommand::ProbeEiHealth => {
                self.handle_probe_ei_health().await;
            }
            EngineCommand::StartBatchParse { keys } => {
                self.handle_start_batch(keys);
            }
            EngineCommand::CancelBatchParse => {
                self.low_queue
                    .retain(|item| item.kind() != ActiveJobKind::Parse);
                self.batch_total = 0;
                self.batch_done = 0;
                if self.active_job.as_ref().is_some_and(|j| {
                    j.kind == ActiveJobKind::Parse && j.priority == JobPriority::Low
                }) {
                    self.cancel_low_priority_job_except(None, false);
                }
                self.publish_batch_progress();
                self.publish_wingman_state();
            }
            EngineCommand::CheckEiUpdates => {
                self.spawn_ei_update_check(true);
            }
            EngineCommand::InstallOrUpdateEi => {
                self.spawn_ei_install_or_update();
            }
            EngineCommand::VerifyEi => {
                self.handle_verify_ei().await;
            }
            EngineCommand::CheckDotNetUpdates => {
                self.spawn_dotnet_update_check(true);
            }
            EngineCommand::InstallOrUpdateDotNet => {
                self.spawn_dotnet_install_or_update();
            }
            EngineCommand::VerifyDotNet => {
                self.handle_verify_dotnet().await;
            }
            EngineCommand::ApplyConfig(new_cfg) => {
                self.handle_apply_config(new_cfg).await;
            }
            EngineCommand::ClearReportCache => {
                self.handle_clear_reports().await;
            }
            EngineCommand::ClearHtmlCache => {
                self.handle_clear_html().await;
            }
        }
    }

    async fn handle_toggle_pin(&mut self, key: CacheKey) {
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

    async fn handle_clear_reports(&mut self) {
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

    async fn handle_clear_html(&mut self) {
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

    async fn handle_select_log(&mut self, key: CacheKey) {
        if is_summary_undocked() {
            set_undocked_open(true);
        }

        update_snapshot(&self.snapshot, |snap| {
            snap.active_key = Some(key.clone());
            snap.parse_error = None;
            snap.delete_error = None;
            if snap
                .dps_upload_error
                .as_ref()
                .is_some_and(|(err_key, _)| err_key != &key)
            {
                snap.dps_upload_error = None;
            }
            if snap
                .wingman_error
                .as_ref()
                .is_some_and(|(err_key, _)| err_key != &key)
            {
                snap.wingman_error = None;
            }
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

        let is_pinned = self.entries.iter().any(|e| e.key == key && e.pinned);
        if !is_pinned {
            if let Some(poll) = self.wingman_polling.remove(&key) {
                poll.cancel.cancel();
            }
            if let Some(job) = self.active_job.as_ref()
                && job.key == key
            {
                job.cancel.cancel();
            }
            self.dps_uploads.remove_and_cancel(&key);
            self.high_queue.retain(|item| item.key() != &key);
            self.low_queue.retain(|item| item.key() != &key);
            self.publish_dps_upload_state();
            self.publish_wingman_state();
        }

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
                    self.dps_uploads.remove_and_cancel(&key);
                    self.high_queue.retain(|item| item.key() != &key);
                    self.low_queue.retain(|item| item.key() != &key);
                    if let Some(poll) = self.wingman_polling.remove(&key) {
                        poll.cancel.cancel();
                    }
                    self.publish_dps_upload_state();
                    self.publish_wingman_state();
                    update_snapshot(&self.snapshot, |snap| {
                        if snap.active_key.as_ref() == Some(&key) {
                            snap.active_key = None;
                            snap.active_report = None;
                        }
                        if snap
                            .dps_upload_error
                            .as_ref()
                            .is_some_and(|(err_key, _)| err_key == &key)
                        {
                            snap.dps_upload_error = None;
                        }
                        if snap
                            .wingman_error
                            .as_ref()
                            .is_some_and(|(err_key, _)| err_key == &key)
                        {
                            snap.wingman_error = None;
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
        self.probe_runtimes().await;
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
            .is_some_and(|job| job.kind == ActiveJobKind::Parse && job.key == key);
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
        let batch_active = self
            .low_queue
            .iter()
            .any(|item| item.kind() == ActiveJobKind::Parse)
            || self.active_job.as_ref().is_some_and(|job| {
                job.kind == ActiveJobKind::Parse && job.priority == JobPriority::Low
            });
        let mut added = 0usize;
        for key in keys {
            if self.is_key_queued_or_active(&key, ActiveJobKind::Parse) {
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

    fn spawn_ei_update_check(&self, user_initiated: bool) {
        let Some(manager) = self.ei_manager.clone() else {
            return;
        };
        if user_initiated {
            update_snapshot(&self.snapshot, |snap| {
                snap.ei_action_message = Some("Checking for updates...".to_owned());
            });
        }
        let tx = self.internal_tx.clone();
        let cancel = self.root_cancel.clone();
        tokio::spawn(async move {
            let result = manager.check_latest_release(cancel).await;
            let _ = tx.send(InternalEvent::EiReleaseChecked {
                result,
                user_initiated,
            });
        });
    }

    fn spawn_ei_install_or_update(&mut self) {
        if self.ei_install_in_progress {
            return;
        }
        if self
            .active_job
            .as_ref()
            .is_some_and(|job| job.priority == JobPriority::High)
        {
            update_snapshot(&self.snapshot, |snap| {
                snap.ei_action_message = Some(
                    "Wait for the active Elite Insights task to finish before installing or updating."
                        .to_owned(),
                );
            });
            return;
        }
        if self
            .active_job
            .as_ref()
            .is_some_and(|job| job.priority == JobPriority::Low)
        {
            self.cancel_low_priority_job_except(None, true);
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
        let tx = self.internal_tx.clone();
        let cancel = self.root_cancel.clone();

        tokio::spawn(async move {
            let result = async {
                let release = match cached_release {
                    Some(rel) => rel,
                    None => manager.check_latest_release(cancel.clone()).await?,
                };
                manager.install_or_update(&release, cancel).await?;
                Ok::<_, MistLogError>(release.tag_name)
            }
            .await;

            let _ = tx.send(InternalEvent::EiInstallFinished { result });
        });
    }

    fn spawn_dotnet_update_check(&self, user_initiated: bool) {
        let Some(manager) = self.dotnet_manager.clone() else {
            return;
        };
        if user_initiated {
            update_snapshot(&self.snapshot, |snap| {
                snap.dotnet_action_message = Some("Checking for updates...".to_owned());
            });
        }
        let tx = self.internal_tx.clone();
        let cancel = self.root_cancel.clone();
        tokio::spawn(async move {
            let result = manager.check_latest_release(cancel).await;
            let _ = tx.send(InternalEvent::DotNetReleaseChecked {
                result,
                user_initiated,
            });
        });
    }

    fn spawn_dotnet_install_or_update(&mut self) {
        if self.dotnet_install_in_progress {
            return;
        }
        if self
            .active_job
            .as_ref()
            .is_some_and(|job| job.priority == JobPriority::High)
        {
            update_snapshot(&self.snapshot, |snap| {
                snap.dotnet_action_message = Some(
                    "Wait for the active Elite Insights task to finish before installing or updating."
                        .to_owned(),
                );
            });
            return;
        }
        if self
            .active_job
            .as_ref()
            .is_some_and(|job| job.priority == JobPriority::Low)
        {
            self.cancel_low_priority_job_except(None, true);
        }
        let Some(manager) = self.dotnet_manager.clone() else {
            update_snapshot(&self.snapshot, |snap| {
                snap.dotnet_action_message = Some("DotNetManager unavailable.".to_owned());
            });
            return;
        };

        self.dotnet_install_in_progress = true;
        update_snapshot(&self.snapshot, |snap| {
            snap.dotnet_install_in_progress = true;
            snap.dotnet_action_message =
                Some("Downloading and installing .NET 10 runtime...".to_owned());
        });

        let cached_release = self.dotnet_latest_release.clone();
        let tx = self.internal_tx.clone();
        let cancel = self.root_cancel.clone();

        tokio::spawn(async move {
            let result = async {
                let release = match cached_release {
                    Some(rel) => rel,
                    None => manager.check_latest_release(cancel.clone()).await?,
                };
                manager.install_or_update(&release, cancel).await?;
                Ok::<_, MistLogError>(release.version)
            }
            .await;

            let _ = tx.send(InternalEvent::DotNetInstallFinished { result });
        });
    }

    async fn handle_verify_dotnet(&mut self) {
        update_snapshot(&self.snapshot, |snap| {
            snap.dotnet_verifying = true;
            snap.dotnet_action_message = Some("Verifying .NET 10 runtime...".to_owned());
        });
        self.probe_runtimes().await;
        let msg = match &self.dotnet_status {
            Some(mistlog_core::DotNetRuntimeStatus::Ready {
                source, version, ..
            }) => {
                let ver = version.as_deref().unwrap_or("10.x");
                let mode = match source {
                    mistlog_core::DotNetActiveSource::Managed => "Managed",
                    mistlog_core::DotNetActiveSource::ManualSystem => "Manual (System)",
                    mistlog_core::DotNetActiveSource::ManualCustom => "Manual (Custom)",
                };
                format!("Verified: {mode} v{ver}.")
            }
            Some(mistlog_core::DotNetRuntimeStatus::Missing { details, .. }) => {
                format!("Not ready: {details}")
            }
            None => "Not ready: .NET manager unavailable.".to_owned(),
        };
        update_snapshot(&self.snapshot, |snap| {
            snap.dotnet_verifying = false;
            snap.dotnet_action_message = Some(msg);
        });
    }

    async fn handle_verify_ei(&mut self) {
        update_snapshot(&self.snapshot, |snap| {
            snap.ei_verifying = true;
            snap.ei_action_message = Some("Verifying Elite Insights...".to_owned());
        });
        self.probe_runtimes().await;
        let msg = match &self.ei_status {
            Some(EiRuntimeStatus::Ready {
                version, source, ..
            }) => {
                let ver = version.as_deref().unwrap_or("unknown");
                let mode = match source {
                    EiInstallMode::Managed => "Managed",
                    EiInstallMode::Manual => "Manual",
                };
                format!("Verified: {mode} ({ver}).")
            }
            Some(EiRuntimeStatus::NotInstalled) => {
                "Not ready: Elite Insights is not installed.".to_owned()
            }
            Some(EiRuntimeStatus::DotNetMissing { .. }) => {
                "Not ready: .NET 10 runtime missing.".to_owned()
            }
            Some(EiRuntimeStatus::LaunchFailed { details }) => {
                let short = details.lines().next().unwrap_or(details);
                format!("Launch failed: {short}")
            }
            None => "Not ready: Elite Insights manager unavailable.".to_owned(),
        };
        update_snapshot(&self.snapshot, |snap| {
            snap.ei_verifying = false;
            snap.ei_action_message = Some(msg);
        });
    }

    async fn save_config_async(&self, cfg: &AppConfig) -> Option<String> {
        let config_path = self.addon_dir.join("config.json");
        let cfg_to_save = cfg.clone();
        let save_res =
            tokio::task::spawn_blocking(move || cfg_to_save.save_to_path(&config_path)).await;
        match save_res {
            Ok(Ok(())) => None,
            Ok(Err(err)) => {
                tracing::warn!(error = %err, "failed to save config.json");
                Some(format!("Failed to save settings: {err}"))
            }
            Err(err) => {
                tracing::warn!(error = %err, "config save task panicked");
                Some(format!("Failed to save settings: {err}"))
            }
        }
    }

    async fn handle_apply_config(&mut self, new_cfg: AppConfig) {
        let logs_dir_changed = new_cfg.custom_logs_dir != self.config.custom_logs_dir;
        let runtime_changed = new_cfg.dotnet_mode != self.config.dotnet_mode
            || new_cfg.custom_dotnet_root != self.config.custom_dotnet_root
            || new_cfg.ei_mode != self.config.ei_mode
            || new_cfg.custom_ei_path != self.config.custom_ei_path;
        let report_cache_changed = new_cfg.cache_max_entries != self.config.cache_max_entries
            || new_cfg.cache_max_mb != self.config.cache_max_mb;
        let html_cache_changed = new_cfg.html_cache_max_mb != self.config.html_cache_max_mb;
        let token_changed = new_cfg.dps_report_user_token != self.config.dps_report_user_token;
        if token_changed && let Some(cancel) = self.dps_token_cancel.take() {
            cancel.cancel();
        }
        let prev_backlog = self.config.auto_parse_backlog;
        let backlog_settings_changed = new_cfg.auto_parse_backlog != prev_backlog
            || new_cfg.max_backlog_parse_count != self.config.max_backlog_parse_count
            || new_cfg.max_auto_parse_mb != self.config.max_auto_parse_mb
            || new_cfg.auto_parse_categories != self.config.auto_parse_categories;

        let config_error = self.save_config_async(&new_cfg).await;

        self.config = new_cfg.clone();
        update_snapshot(&self.snapshot, |snap| {
            snap.config = new_cfg;
            snap.config_revision = snap.config_revision.saturating_add(1);
            snap.config_error = config_error;
            if token_changed {
                snap.dps_token_generating = false;
                snap.dps_token_status = None;
            }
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

        if runtime_changed {
            self.probe_runtimes().await;
            self.publish_runtime_config_messages();
        }

        if backlog_settings_changed {
            self.sync_backlog_after_config();
        }
    }

    fn publish_runtime_config_messages(&self) {
        let dotnet_msg_update = match &self.dotnet_status {
            Some(DotNetRuntimeStatus::Missing {
                source: mistlog_core::DotNetActiveSource::ManualCustom,
                details,
            }) => Some(Some(format!("Not ready: {details}"))),
            Some(DotNetRuntimeStatus::Ready { .. }) => Some(None),
            _ => None,
        };
        let ei_msg_update = match &self.ei_status {
            Some(EiRuntimeStatus::LaunchFailed { details }) => {
                let short = details.lines().next().unwrap_or(details);
                Some(Some(format!("Not ready: {short}")))
            }
            Some(EiRuntimeStatus::NotInstalled)
                if self.config.ei_mode == EiInstallMode::Manual
                    && self.config.custom_ei_path.is_some() =>
            {
                Some(Some(
                    "Not ready: GW2EICLI executable was not found at the specified path."
                        .to_owned(),
                ))
            }
            Some(EiRuntimeStatus::Ready { .. }) => Some(None),
            _ => None,
        };
        update_snapshot(&self.snapshot, |snap| {
            match dotnet_msg_update {
                Some(Some(msg)) => snap.dotnet_action_message = Some(msg),
                Some(None)
                    if snap
                        .dotnet_action_message
                        .as_deref()
                        .is_some_and(|m| m.starts_with("Not ready:")) =>
                {
                    snap.dotnet_action_message = None;
                }
                _ => {}
            }
            match ei_msg_update {
                Some(Some(msg)) => snap.ei_action_message = Some(msg),
                Some(None)
                    if snap
                        .ei_action_message
                        .as_deref()
                        .is_some_and(|m| m.starts_with("Not ready:")) =>
                {
                    snap.ei_action_message = None;
                }
                _ => {}
            }
        });
    }

    fn sync_backlog_after_config(&mut self) {
        if self.config.auto_parse_backlog {
            self.maybe_enqueue_idle_backlog();
        } else {
            self.low_queue
                .retain(|item| item.kind() != ActiveJobKind::Parse);
            self.batch_total = 0;
            self.batch_done = 0;
            if self
                .active_job
                .as_ref()
                .is_some_and(|j| j.kind == ActiveJobKind::Parse && j.priority == JobPriority::Low)
            {
                self.cancel_low_priority_job_except(None, false);
            }
            self.publish_batch_progress();
            self.publish_wingman_state();
        }
    }

    async fn handle_internal_event(&mut self, event: InternalEvent) {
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
            InternalEvent::EiReleaseChecked {
                result,
                user_initiated,
            } => self.handle_ei_release_checked(result, user_initiated),
            InternalEvent::EiInstallFinished { result } => {
                self.handle_ei_install_finished(result).await;
            }
            InternalEvent::DotNetReleaseChecked {
                result,
                user_initiated,
            } => self.handle_dotnet_release_checked(result, user_initiated),
            InternalEvent::DotNetInstallFinished { result } => {
                self.handle_dotnet_install_finished(result).await;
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
            InternalEvent::DpsUploadFinished {
                key,
                snapshot,
                result,
            } => {
                self.handle_dps_upload_finished(key, snapshot, result);
            }
            InternalEvent::DpsTokenFinished { result } => {
                self.handle_dps_token_finished(result).await;
            }
            InternalEvent::WingmanEiFinished {
                key,
                file_name,
                file_size,
                species_id,
                recorded_account,
                snapshot,
                result,
            } => {
                self.handle_wingman_ei_finished(
                    key,
                    file_name,
                    file_size,
                    species_id,
                    recorded_account,
                    snapshot,
                    result,
                );
            }
            InternalEvent::WingmanPermalinkFinished {
                key,
                was_refused,
                snapshot,
                result,
            } => {
                self.handle_wingman_permalink_finished(key, was_refused, snapshot, result);
            }
            InternalEvent::WakeScheduler => {
                self.backlog_wake_scheduled = false;
                self.maybe_spawn_next_job();
            }
        }
    }

    fn handle_ei_release_checked(
        &mut self,
        res: mistlog_core::Result<EiReleaseInfo>,
        user_initiated: bool,
    ) {
        match res {
            Ok(release) => {
                let installed = self.ei_manager.as_ref().and_then(|m| m.installed_version());
                let managed_installed = self
                    .ei_manager
                    .as_ref()
                    .is_some_and(|m| m.has_managed_install());
                let update_avail =
                    managed_installed && is_newer_tag(installed.as_deref(), &release.tag_name);
                tracing::info!(
                    latest = %release.tag_name,
                    update_available = update_avail,
                    "checked latest GW2EICLI release"
                );
                let msg = if user_initiated {
                    if update_avail {
                        Some(format!("Update available: {}.", release.tag_name))
                    } else if managed_installed {
                        Some(format!("Up to date ({}).", release.tag_name))
                    } else {
                        Some(format!("Latest release: {}.", release.tag_name))
                    }
                } else {
                    None
                };
                self.ei_latest_release = Some(release.clone());
                update_snapshot(&self.snapshot, |snap| {
                    snap.ei_latest_release = Some(release);
                    snap.ei_update_available = update_avail;
                    if let Some(m) = msg {
                        snap.ei_action_message = Some(m);
                    }
                });
            }
            Err(MistLogError::Cancelled) => {}
            Err(err) => {
                tracing::debug!(error = %err, "failed to check latest GW2EICLI release");
                update_snapshot(&self.snapshot, |snap| {
                    if user_initiated || snap.ei_action_message.is_none() {
                        snap.ei_action_message = Some(format!("Update check failed: {err}"));
                    }
                });
            }
        }
    }

    async fn handle_ei_install_finished(&mut self, result: mistlog_core::Result<String>) {
        self.ei_install_in_progress = false;
        match result {
            Ok(tag) => {
                tracing::info!(version = %tag, "GW2EICLI install/update finished");
                if self.config.ei_mode != EiInstallMode::Managed {
                    self.config.ei_mode = EiInstallMode::Managed;
                    let cfg_err = self.save_config_async(&self.config).await;
                    let cfg_copy = self.config.clone();
                    update_snapshot(&self.snapshot, |snap| {
                        snap.config = cfg_copy;
                        snap.config_revision = snap.config_revision.saturating_add(1);
                        snap.config_error = cfg_err;
                    });
                }
                self.probe_runtimes().await;
                let display_tag = if tag.starts_with('v') || tag.starts_with('V') {
                    tag
                } else {
                    format!("v{tag}")
                };
                update_snapshot(&self.snapshot, |snap| {
                    snap.ei_install_in_progress = false;
                    snap.ei_update_available = false;
                    snap.ei_action_message =
                        Some(format!("Installed Elite Insights ({display_tag})."));
                });
                self.maybe_spawn_next_job();
            }
            Err(err) => {
                tracing::warn!(error = %err, "GW2EICLI install/update failed");
                update_snapshot(&self.snapshot, |snap| {
                    snap.ei_install_in_progress = false;
                    snap.ei_action_message = Some(format!("Install failed: {err}"));
                });
                self.maybe_spawn_next_job();
            }
        }
    }

    fn handle_dotnet_release_checked(
        &mut self,
        res: mistlog_core::Result<DotNetReleaseInfo>,
        user_initiated: bool,
    ) {
        match res {
            Ok(release) => {
                let managed_installed = self
                    .dotnet_manager
                    .as_ref()
                    .is_some_and(|m| m.has_managed_install());
                let managed_version = self
                    .dotnet_manager
                    .as_ref()
                    .and_then(|m| m.managed_version());
                let update_avail =
                    managed_installed && is_newer_tag(managed_version.as_deref(), &release.version);
                tracing::info!(
                    latest = %release.version,
                    update_available = update_avail,
                    "checked latest .NET 10 runtime release"
                );
                let msg = if user_initiated {
                    if update_avail {
                        Some(format!("Update available: {}.", release.version))
                    } else if managed_installed {
                        Some(format!("Up to date (v{}).", release.version))
                    } else {
                        Some(format!("Latest release: v{}.", release.version))
                    }
                } else {
                    None
                };
                self.dotnet_latest_release = Some(release.clone());
                update_snapshot(&self.snapshot, |snap| {
                    snap.dotnet_latest_release = Some(release);
                    snap.dotnet_update_available = update_avail;
                    if let Some(m) = msg {
                        snap.dotnet_action_message = Some(m);
                    }
                });
            }
            Err(MistLogError::Cancelled) => {}
            Err(err) => {
                tracing::debug!(error = %err, "failed to check latest .NET 10 release");
                update_snapshot(&self.snapshot, |snap| {
                    if user_initiated || snap.dotnet_action_message.is_none() {
                        snap.dotnet_action_message = Some(format!("Update check failed: {err}"));
                    }
                });
            }
        }
    }

    async fn handle_dotnet_install_finished(&mut self, result: mistlog_core::Result<String>) {
        self.dotnet_install_in_progress = false;
        match result {
            Ok(version) => {
                tracing::info!(version = %version, ".NET 10 runtime install/update finished");
                if self.config.dotnet_mode != DotNetInstallMode::Managed {
                    self.config.dotnet_mode = DotNetInstallMode::Managed;
                    let cfg_err = self.save_config_async(&self.config).await;
                    let cfg_copy = self.config.clone();
                    update_snapshot(&self.snapshot, |snap| {
                        snap.config = cfg_copy;
                        snap.config_revision = snap.config_revision.saturating_add(1);
                        snap.config_error = cfg_err;
                    });
                }
                self.probe_runtimes().await;
                update_snapshot(&self.snapshot, |snap| {
                    snap.dotnet_install_in_progress = false;
                    snap.dotnet_update_available = false;
                    snap.dotnet_action_message = Some(format!("Installed .NET 10 (v{version})."));
                });
                self.maybe_spawn_next_job();
            }
            Err(err) => {
                tracing::warn!(error = %err, ".NET 10 runtime install/update failed");
                update_snapshot(&self.snapshot, |snap| {
                    snap.dotnet_install_in_progress = false;
                    snap.dotnet_action_message = Some(format!("Install failed: {err}"));
                });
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
                let already_queued =
                    self.high_queue
                        .iter()
                        .chain(self.low_queue.iter())
                        .any(|existing| {
                            existing.kind() == ActiveJobKind::Parse && existing.key() == item.key()
                        });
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

    fn publish_dps_upload_state(&self) {
        let active_key = self.dps_uploads.active.as_ref().map(|a| a.key.clone());
        let queued = self.dps_uploads.queued_keys();
        let copy_armed = self.dps_uploads.copy_armed_keys();
        update_snapshot(&self.snapshot, |snap| {
            snap.dps_uploading_key = active_key;
            snap.dps_queued_keys = queued;
            snap.dps_copy_armed_keys = copy_armed;
        });
    }

    fn maybe_auto_upload(&mut self, entry: &ArchiveEntry) {
        if entry.dps_report_url.is_some()
            || !self
                .config
                .should_auto_upload(entry.category, entry.size_bytes)
        {
            return;
        }
        self.dps_uploads.enqueue(
            DpsUploadItem {
                key: entry.key.clone(),
                path: entry.path.clone(),
                category: entry.category,
                open_after: false,
                copy_after: false,
            },
            false,
        );
        self.publish_dps_upload_state();
        self.maybe_spawn_next_dps_upload();
    }

    fn handle_upload_dps_report(&mut self, key: CacheKey, open_after: bool, copy_after: bool) {
        update_snapshot(&self.snapshot, |snap| {
            if snap
                .dps_upload_error
                .as_ref()
                .is_some_and(|(err_key, _)| err_key == &key)
            {
                snap.dps_upload_error = None;
            }
        });

        let Some(entry) = self.entries.iter().find(|e| e.key == key) else {
            return;
        };
        if let Some(url) = entry.dps_report_url.as_deref() {
            if open_after {
                if !is_trusted_dps_report_url(url) {
                    tracing::warn!("refused to open untrusted stored dps.report URL");
                    update_snapshot(&self.snapshot, |snap| {
                        snap.dps_upload_error =
                            Some((key, "Refused to open untrusted dps.report URL.".to_owned()));
                    });
                } else if let Err(err) = open_in_shell(url) {
                    tracing::warn!(error = %err, "failed to open dps.report permalink");
                    update_snapshot(&self.snapshot, |snap| {
                        snap.dps_upload_error =
                            Some((key, format!("Failed to open dps.report link: {err}")));
                    });
                }
            }
            return;
        }

        let item = DpsUploadItem {
            key,
            path: entry.path.clone(),
            category: entry.category,
            open_after,
            copy_after,
        };
        self.dps_uploads.enqueue(item, true);
        self.publish_dps_upload_state();
        self.maybe_spawn_next_dps_upload();
    }

    fn maybe_spawn_next_dps_upload(&mut self) {
        if self.dps_uploads.active.is_some() {
            return;
        }
        let Some(item) = self.dps_uploads.pop_next() else {
            self.publish_dps_upload_state();
            return;
        };

        let Some(client) = self.dps_client.clone() else {
            update_snapshot(&self.snapshot, |snap| {
                snap.dps_upload_error = Some((
                    item.key,
                    "dps.report HTTP client failed to initialize.".to_owned(),
                ));
            });
            self.publish_dps_upload_state();
            return;
        };

        let cancel = self.root_cancel.child_token();
        let key = item.key.clone();
        self.dps_uploads.active = Some(DpsUploadActive {
            key: item.key,
            open_after: item.open_after,
            copy_after: item.copy_after,
            cancel: cancel.clone(),
        });
        self.publish_dps_upload_state();

        let options = DpsReportUploadOptions {
            user_token: self.config.dps_report_user_token.clone(),
            anonymous: self.config.dps_report_anonymous,
            detailed_wvw: self.config.dps_report_detailed_wvw,
        };
        let store_handle = self.store_handle();
        let logs_dir = self.resolved_logs_dir.as_ref().map(|r| r.path.clone());
        let tx = self.internal_tx.clone();

        tokio::spawn(async move {
            let upload_res = client
                .upload_log(&item.path, item.category, &options, cancel)
                .await;
            let mut snapshot = None;
            let result = match upload_res {
                Ok(res) => {
                    if let Some(handle) = store_handle {
                        let store_key = key.clone();
                        let url = res.permalink.clone();
                        match handle
                            .call(move |store| {
                                let _ = store.set_dps_report_url(&store_key, Some(&url))?;
                                store.snapshot(logs_dir.as_deref())
                            })
                            .await
                        {
                            Ok(snap) => snapshot = Some(snap),
                            Err(err) => {
                                tracing::warn!(error = %err, "failed to persist dps.report permalink");
                            }
                        }
                    }
                    Ok(res)
                }
                Err(err) => Err(err),
            };
            let _ = tx.send(InternalEvent::DpsUploadFinished {
                key,
                snapshot,
                result,
            });
        });
    }

    fn handle_dps_upload_finished(
        &mut self,
        key: CacheKey,
        snapshot: Option<StoreSnapshot>,
        result: mistlog_core::Result<DpsReportUploadResult>,
    ) {
        let (open_after, copy_after) = self
            .dps_uploads
            .active
            .take()
            .filter(|active| active.key == key)
            .map_or((false, false), |active| {
                (active.open_after, active.copy_after)
            });

        match result {
            Ok(res) => {
                if let Some(snap) = snapshot {
                    self.apply_store_snapshot(snap);
                } else if let Some(entry) = self.entries.iter_mut().find(|e| e.key == key) {
                    entry.dps_report_url = Some(res.permalink.clone());
                    let updated_entries = Arc::new(self.entries.clone());
                    update_snapshot(&self.snapshot, |snap| {
                        snap.archive_entries = updated_entries;
                    });
                }
                let copy_payload = if copy_after {
                    self.next_clipboard_seq = self.next_clipboard_seq.saturating_add(1);
                    Some((
                        self.next_clipboard_seq,
                        ClipboardTarget::DpsReport,
                        res.permalink.clone(),
                    ))
                } else {
                    None
                };
                let open_err = if open_after {
                    if is_trusted_dps_report_url(&res.permalink) {
                        open_in_shell(&res.permalink)
                            .err()
                            .map(|err| format!("Failed to open dps.report link: {err}"))
                    } else {
                        Some("Refused to open untrusted dps.report URL.".to_owned())
                    }
                } else {
                    None
                };
                if let Some(ref msg) = open_err {
                    tracing::warn!(error = %msg, "failed to open dps.report permalink");
                }
                update_snapshot(&self.snapshot, |snap| {
                    if let Some(payload) = copy_payload {
                        snap.pending_clipboard_copy = Some(payload);
                    }
                    if let Some(msg) = open_err {
                        snap.dps_upload_error = Some((key.clone(), msg));
                    } else if snap
                        .dps_upload_error
                        .as_ref()
                        .is_some_and(|(err_key, _)| err_key == &key)
                    {
                        snap.dps_upload_error = None;
                    }
                });
            }
            Err(MistLogError::Cancelled) => {}
            Err(err) => {
                tracing::warn!(error = %err, "dps.report upload failed");
                update_snapshot(&self.snapshot, |snap| {
                    snap.dps_upload_error = Some((key, err.to_string()));
                });
            }
        }
        self.publish_dps_upload_state();
        self.maybe_spawn_next_dps_upload();
    }

    fn handle_generate_dps_token(&mut self) {
        if self.dps_token_cancel.is_some() {
            return;
        }
        let Some(client) = self.dps_client.clone() else {
            update_snapshot(&self.snapshot, |snap| {
                snap.dps_token_status = Some(Err(
                    "dps.report HTTP client failed to initialize.".to_owned()
                ));
            });
            return;
        };

        let cancel = self.root_cancel.child_token();
        self.dps_token_cancel = Some(cancel.clone());
        update_snapshot(&self.snapshot, |snap| {
            snap.dps_token_generating = true;
            snap.dps_token_status = None;
        });

        let tx = self.internal_tx.clone();
        tokio::spawn(async move {
            let result = client.get_user_token(cancel).await;
            let _ = tx.send(InternalEvent::DpsTokenFinished { result });
        });
    }

    fn publish_wingman_state(&self) {
        let uploading_key = self
            .active_job
            .as_ref()
            .filter(|job| job.kind == ActiveJobKind::WingmanUpload)
            .map(|job| job.key.clone());

        let polling_keys: HashSet<CacheKey> = self.wingman_polling.keys().cloned().collect();

        let queued_keys: HashSet<CacheKey> = self
            .high_queue
            .iter()
            .chain(self.low_queue.iter())
            .filter(|item| item.kind() == ActiveJobKind::WingmanUpload)
            .map(|item| item.key().clone())
            .collect();

        let mut copy_armed: HashSet<CacheKey> = self
            .high_queue
            .iter()
            .chain(self.low_queue.iter())
            .filter(|item| item.wingman_copy_after())
            .map(|item| item.key().clone())
            .collect();
        if let Some(job) = self.active_job.as_ref()
            && job.kind == ActiveJobKind::WingmanUpload
            && job.copy_after
        {
            copy_armed.insert(job.key.clone());
        }
        for (key, poll) in &self.wingman_polling {
            if poll.copy_after {
                copy_armed.insert(key.clone());
            }
        }

        update_snapshot(&self.snapshot, |snap| {
            snap.wingman_uploading_key = uploading_key;
            snap.wingman_polling_keys = polling_keys;
            snap.wingman_queued_keys = queued_keys;
            snap.wingman_copy_armed_keys = copy_armed;
        });
    }

    fn upgrade_or_enqueue_wingman(&mut self, item: WorkItem) {
        let key = item.key().clone();
        let high = item.priority() == JobPriority::High;
        let (open_after, copy_after) = match &item {
            WorkItem::WingmanUpload {
                open_after,
                copy_after,
                ..
            } => (*open_after, *copy_after),
            _ => (false, false),
        };

        if let Some(job) = self.active_job.as_mut()
            && job.kind == ActiveJobKind::WingmanUpload
            && job.key == key
        {
            if high {
                job.open_after |= open_after;
                job.copy_after |= copy_after;
            }
            return;
        }
        if let Some(poll) = self.wingman_polling.get_mut(&key) {
            if high {
                poll.open_after |= open_after;
                poll.copy_after |= copy_after;
                self.publish_wingman_state();
            }
            return;
        }
        if let Some(WorkItem::WingmanUpload {
            open_after: ex_open,
            copy_after: ex_copy,
            ..
        }) = self.high_queue.iter_mut().find(|existing| {
            existing.kind() == ActiveJobKind::WingmanUpload && existing.key() == &key
        }) {
            if high {
                *ex_open |= open_after;
                *ex_copy |= copy_after;
            }
            return;
        }
        if let Some(pos) = self.low_queue.iter().position(|existing| {
            existing.kind() == ActiveJobKind::WingmanUpload && existing.key() == &key
        }) {
            if high && let Some(mut promoted) = self.low_queue.remove(pos) {
                if let WorkItem::WingmanUpload {
                    priority,
                    open_after: ex_open,
                    copy_after: ex_copy,
                    ..
                } = &mut promoted
                {
                    *priority = JobPriority::High;
                    *ex_open |= open_after;
                    *ex_copy |= copy_after;
                }
                self.high_queue.push_front(promoted);
            }
            return;
        }

        if high {
            self.cancel_low_priority_job_except(Some(&key), true);
        }
        self.enqueue(item);
    }

    fn maybe_auto_upload_wingman(&mut self, entry: &ArchiveEntry) {
        if entry.wingman_imported
            || entry.wingman_url.is_some()
            || !self
                .config
                .should_auto_upload_wingman(entry.category, entry.size_bytes)
            || !matches!(self.ei_status, Some(EiRuntimeStatus::Ready { .. }))
        {
            return;
        }
        self.upgrade_or_enqueue_wingman(WorkItem::WingmanUpload {
            key: entry.key.clone(),
            path: entry.path.clone(),
            species_id: entry.species_id,
            size_bytes: entry.size_bytes,
            priority: JobPriority::Low,
            open_after: false,
            copy_after: false,
        });
        self.publish_wingman_state();
        self.maybe_spawn_next_job();
    }

    fn handle_upload_wingman(&mut self, key: CacheKey, open_after: bool, copy_after: bool) {
        update_snapshot(&self.snapshot, |snap| {
            if snap
                .wingman_error
                .as_ref()
                .is_some_and(|(err_key, _)| err_key == &key)
            {
                snap.wingman_error = None;
            }
        });

        let Some(entry) = self.entries.iter().find(|e| e.key == key).cloned() else {
            return;
        };

        if let Some(url) = entry.wingman_url.as_deref() {
            if open_after {
                if is_trusted_wingman_url(url) {
                    if let Err(err) = open_in_shell(url) {
                        tracing::warn!(error = %err, "failed to open Wingman permalink");
                        update_snapshot(&self.snapshot, |snap| {
                            snap.wingman_error =
                                Some((key, format!("Failed to open Wingman link: {err}")));
                        });
                    }
                } else {
                    tracing::warn!("refused to open untrusted stored Wingman URL");
                    update_snapshot(&self.snapshot, |snap| {
                        snap.wingman_error =
                            Some((key, "Refused to open untrusted Wingman URL.".to_owned()));
                    });
                }
            }
            return;
        }

        if entry.wingman_imported {
            if let Some(poll) = self.wingman_polling.get_mut(&key) {
                poll.open_after |= open_after;
                poll.copy_after |= copy_after;
                self.publish_wingman_state();
                return;
            }
            let file_name = entry
                .path
                .file_name()
                .and_then(|n| n.to_str())
                .unwrap_or("log.zevtc")
                .to_owned();
            self.spawn_wingman_permalink_check(
                key,
                file_name,
                entry.size_bytes,
                entry.species_id,
                None,
                false,
                open_after,
                copy_after,
                1,
            );
            return;
        }

        if matches!(
            entry.category,
            EncounterCategory::WvW | EncounterCategory::Golem
        ) {
            update_snapshot(&self.snapshot, |snap| {
                snap.wingman_error = Some((
                    key,
                    "GW2 Wingman does not support WvW or Golem logs.".to_owned(),
                ));
            });
            return;
        }

        if !matches!(self.ei_status, Some(EiRuntimeStatus::Ready { .. })) {
            update_snapshot(&self.snapshot, |snap| {
                snap.wingman_error = Some((
                    key,
                    "Elite Insights is not ready. Install or verify it in MistLog Settings."
                        .to_owned(),
                ));
            });
            return;
        }

        self.upgrade_or_enqueue_wingman(WorkItem::WingmanUpload {
            key,
            path: entry.path,
            species_id: entry.species_id,
            size_bytes: entry.size_bytes,
            priority: JobPriority::High,
            open_after,
            copy_after,
        });
        self.publish_wingman_state();
        self.maybe_spawn_next_job();
    }

    #[allow(clippy::too_many_arguments)]
    fn spawn_wingman_ei_job(
        &self,
        executable: PathBuf,
        dotnet_root: Option<PathBuf>,
        work_dir: PathBuf,
        memory_limit_mb: u64,
        task_cancel: CancellationToken,
        tx: mpsc::UnboundedSender<InternalEvent>,
        key: CacheKey,
        path: PathBuf,
        species_id: Option<u16>,
        file_size: u64,
    ) {
        let store_handle = self.store_handle();
        let logs_dir = self.resolved_logs_dir.as_ref().map(|r| r.path.clone());
        let file_name = path
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("log.zevtc")
            .to_owned();

        tokio::spawn(async move {
            let recorded_account = if let Some(ref handle) = store_handle {
                let lookup_key = key.clone();
                handle
                    .call(move |store| store.get_recorded_account(&lookup_key))
                    .await
                    .ok()
                    .flatten()
            } else {
                None
            };
            let runner =
                EiRunner::new(executable, work_dir, memory_limit_mb).with_dotnet_root(dotnet_root);
            let result = runner.upload_to_wingman(&path, task_cancel).await;
            let mut snapshot = None;
            if matches!(result, Ok(WingmanEiOutcome::Uploaded))
                && let Some(handle) = store_handle
            {
                let store_key = key.clone();
                match handle
                    .call(move |store| {
                        let _ = store.set_wingman_result(&store_key, true, None)?;
                        store.snapshot(logs_dir.as_deref())
                    })
                    .await
                {
                    Ok(snap) => snapshot = Some(snap),
                    Err(err) => {
                        tracing::warn!(error = %err, "failed to persist wingman_imported");
                    }
                }
            }
            let _ = tx.send(InternalEvent::WingmanEiFinished {
                key,
                file_name,
                file_size,
                species_id,
                recorded_account,
                snapshot,
                result,
            });
        });
    }

    #[allow(clippy::too_many_arguments)]
    fn spawn_wingman_permalink_check(
        &mut self,
        key: CacheKey,
        file_name: String,
        file_size: u64,
        species_id: Option<u16>,
        recorded_account: Option<String>,
        was_refused: bool,
        open_after: bool,
        copy_after: bool,
        attempts: usize,
    ) {
        let Some(client) = self.wingman_client.clone() else {
            if was_refused {
                update_snapshot(&self.snapshot, |snap| {
                    snap.wingman_error = Some((
                        key,
                        "Wingman refused this log (unsupported encounter, duplicate, or Wingman unavailable)."
                            .to_owned(),
                    ));
                });
            } else if open_after {
                let _ = open_in_shell(WINGMAN_BASE_URL);
            }
            return;
        };

        let poll_cancel = self.root_cancel.child_token();
        self.wingman_polling.insert(
            key.clone(),
            WingmanPollActive {
                open_after,
                copy_after,
                cancel: poll_cancel.clone(),
            },
        );
        self.publish_wingman_state();

        let store_handle = self.store_handle();
        let logs_dir = self.resolved_logs_dir.as_ref().map(|r| r.path.clone());
        let tx = self.internal_tx.clone();
        let boss_id = species_id.unwrap_or(0);

        tokio::spawn(async move {
            let account = match recorded_account {
                Some(acc) => acc,
                None => {
                    if let Some(ref handle) = store_handle {
                        let lookup_key = key.clone();
                        handle
                            .call(move |store| store.get_recorded_account(&lookup_key))
                            .await
                            .ok()
                            .flatten()
                            .unwrap_or_else(|| "-".to_owned())
                    } else {
                        "-".to_owned()
                    }
                }
            };
            let result = client
                .poll_upload_permalink(
                    &file_name,
                    file_size,
                    boss_id,
                    &account,
                    attempts,
                    Duration::from_secs(3),
                    poll_cancel,
                )
                .await;

            let mut snapshot = None;
            if let Ok(Some(ref url)) = result
                && let Some(handle) = store_handle
            {
                let store_key = key.clone();
                let url_for_db = url.clone();
                match handle
                    .call(move |store| {
                        let _ = store.set_wingman_result(&store_key, true, Some(&url_for_db))?;
                        store.snapshot(logs_dir.as_deref())
                    })
                    .await
                {
                    Ok(snap) => snapshot = Some(snap),
                    Err(err) => {
                        tracing::warn!(error = %err, "failed to persist Wingman permalink");
                    }
                }
            }

            let _ = tx.send(InternalEvent::WingmanPermalinkFinished {
                key,
                was_refused,
                snapshot,
                result,
            });
        });
    }

    #[allow(clippy::too_many_arguments)]
    fn handle_wingman_ei_finished(
        &mut self,
        key: CacheKey,
        file_name: String,
        file_size: u64,
        species_id: Option<u16>,
        recorded_account: Option<String>,
        snapshot: Option<StoreSnapshot>,
        result: mistlog_core::Result<WingmanEiOutcome>,
    ) {
        let taken = self
            .active_job
            .take()
            .filter(|job| job.kind == ActiveJobKind::WingmanUpload && job.key == key);
        let (open_after, copy_after, preempted) = taken.map_or((false, false, false), |job| {
            (job.open_after, job.copy_after, job.preempted)
        });

        match result {
            Ok(WingmanEiOutcome::Uploaded) => {
                if let Some(snap) = snapshot {
                    self.apply_store_snapshot(snap);
                    update_snapshot(&self.snapshot, |snap| {
                        if snap
                            .wingman_error
                            .as_ref()
                            .is_some_and(|(err_key, _)| err_key == &key)
                        {
                            snap.wingman_error = None;
                        }
                    });
                } else if let Some(entry) = self.entries.iter_mut().find(|e| e.key == key) {
                    entry.wingman_imported = true;
                    let entries_arc = Arc::new(self.entries.clone());
                    update_snapshot(&self.snapshot, |snap| {
                        snap.archive_entries = entries_arc;
                        if snap
                            .wingman_error
                            .as_ref()
                            .is_some_and(|(err_key, _)| err_key == &key)
                        {
                            snap.wingman_error = None;
                        }
                    });
                }
                let attempts = if open_after || copy_after { 6 } else { 3 };
                self.spawn_wingman_permalink_check(
                    key,
                    file_name,
                    file_size,
                    species_id,
                    recorded_account,
                    false,
                    open_after,
                    copy_after,
                    attempts,
                );
            }
            Ok(WingmanEiOutcome::Refused) => {
                self.spawn_wingman_permalink_check(
                    key,
                    file_name,
                    file_size,
                    species_id,
                    recorded_account,
                    true,
                    open_after,
                    copy_after,
                    1,
                );
            }
            Ok(WingmanEiOutcome::Failed(msg)) => {
                tracing::warn!(error = %msg, "Wingman upload failed");
                update_snapshot(&self.snapshot, |snap| {
                    snap.wingman_error = Some((key, msg));
                });
            }
            Err(MistLogError::Cancelled) => {
                if preempted
                    && let Some(entry) = self.entries.iter().find(|e| e.key == key).cloned()
                {
                    self.upgrade_or_enqueue_wingman(WorkItem::WingmanUpload {
                        key,
                        path: entry.path,
                        species_id: entry.species_id,
                        size_bytes: entry.size_bytes,
                        priority: JobPriority::Low,
                        open_after,
                        copy_after,
                    });
                }
            }
            Err(err) => {
                tracing::warn!(error = %err, "GW2EICLI Wingman upload failed");
                update_snapshot(&self.snapshot, |snap| {
                    snap.wingman_error = Some((key, err.to_string()));
                });
            }
        }
        self.publish_wingman_state();
        self.maybe_spawn_next_job();
    }

    #[allow(clippy::too_many_lines)]
    fn handle_wingman_permalink_finished(
        &mut self,
        key: CacheKey,
        was_refused: bool,
        snapshot: Option<StoreSnapshot>,
        result: mistlog_core::Result<Option<String>>,
    ) {
        let Some(poll) = self.wingman_polling.remove(&key) else {
            self.publish_wingman_state();
            return;
        };
        let (open_after, copy_after) = (poll.open_after, poll.copy_after);

        match result {
            Ok(Some(url)) => {
                if let Some(snap) = snapshot {
                    self.apply_store_snapshot(snap);
                } else if let Some(entry) = self.entries.iter_mut().find(|e| e.key == key) {
                    entry.wingman_imported = true;
                    entry.wingman_url = Some(url.clone());
                    let entries_arc = Arc::new(self.entries.clone());
                    update_snapshot(&self.snapshot, |snap| {
                        snap.archive_entries = entries_arc;
                    });
                }
                let copy_payload = if copy_after {
                    self.next_clipboard_seq = self.next_clipboard_seq.saturating_add(1);
                    Some((
                        self.next_clipboard_seq,
                        ClipboardTarget::Wingman,
                        url.clone(),
                    ))
                } else {
                    None
                };
                let open_err = if open_after {
                    if is_trusted_wingman_url(&url) {
                        open_in_shell(&url)
                            .err()
                            .map(|err| format!("Failed to open Wingman link: {err}"))
                    } else {
                        Some("Refused to open untrusted Wingman URL.".to_owned())
                    }
                } else {
                    None
                };
                update_snapshot(&self.snapshot, |snap| {
                    if let Some(payload) = copy_payload {
                        snap.pending_clipboard_copy = Some(payload);
                    }
                    if let Some(msg) = open_err {
                        snap.wingman_error = Some((key.clone(), msg));
                    } else if snap
                        .wingman_error
                        .as_ref()
                        .is_some_and(|(err_key, _)| err_key == &key)
                    {
                        snap.wingman_error = None;
                    }
                });
            }
            Ok(None) => {
                if was_refused {
                    update_snapshot(&self.snapshot, |snap| {
                        snap.wingman_error = Some((
                            key,
                            "Wingman refused this log (unsupported encounter, duplicate, or Wingman unavailable)."
                                .to_owned(),
                        ));
                    });
                } else if open_after {
                    if let Err(err) = open_in_shell(WINGMAN_BASE_URL) {
                        update_snapshot(&self.snapshot, |snap| {
                            snap.wingman_error =
                                Some((key, format!("Failed to open Wingman: {err}")));
                        });
                    }
                } else if copy_after {
                    update_snapshot(&self.snapshot, |snap| {
                        snap.wingman_error = Some((
                            key,
                            "Uploaded to Wingman (still indexing; click Wingman again shortly to copy link)."
                                .to_owned(),
                        ));
                    });
                }
            }
            Err(MistLogError::Cancelled) => {}
            Err(err) => {
                if was_refused {
                    update_snapshot(&self.snapshot, |snap| {
                        snap.wingman_error = Some((
                            key,
                            "Wingman refused this log (unsupported encounter, duplicate, or Wingman unavailable)."
                                .to_owned(),
                        ));
                    });
                } else {
                    tracing::warn!(error = %err, "Wingman permalink lookup failed");
                    if open_after {
                        let _ = open_in_shell(WINGMAN_BASE_URL);
                    } else if copy_after {
                        update_snapshot(&self.snapshot, |snap| {
                            snap.wingman_error = Some((
                                key,
                                "Uploaded to Wingman (could not resolve link yet; click Wingman again shortly to copy link)."
                                    .to_owned(),
                            ));
                        });
                    }
                }
            }
        }
        self.publish_wingman_state();
    }

    async fn handle_dps_token_finished(&mut self, result: mistlog_core::Result<String>) {
        if self.dps_token_cancel.take().is_none() {
            return;
        }
        match result {
            Ok(token) => {
                let mut next_cfg = self.config.clone();
                next_cfg.dps_report_user_token = Some(token);
                let config_path = self.addon_dir.join("config.json");
                let cfg_to_save = next_cfg.clone();
                let save_res =
                    tokio::task::spawn_blocking(move || cfg_to_save.save_to_path(&config_path))
                        .await;
                let (config_error, token_status) = match save_res {
                    Ok(Ok(())) => (None, Ok("Generated and saved new user token".to_owned())),
                    Ok(Err(err)) => {
                        tracing::warn!(error = %err, "failed to save generated dps.report token");
                        let msg = format!("Failed to save settings: {err}");
                        (Some(msg.clone()), Err(msg))
                    }
                    Err(err) => {
                        tracing::warn!(error = %err, "dps.report token save task panicked");
                        let msg = format!("Failed to save settings: {err}");
                        (Some(msg.clone()), Err(msg))
                    }
                };
                self.config = next_cfg.clone();
                update_snapshot(&self.snapshot, |snap| {
                    snap.config = next_cfg;
                    snap.config_revision = snap.config_revision.saturating_add(1);
                    snap.config_error = config_error;
                    snap.dps_token_generating = false;
                    snap.dps_token_status = Some(token_status);
                });
            }
            Err(MistLogError::Cancelled) => {
                update_snapshot(&self.snapshot, |snap| {
                    snap.dps_token_generating = false;
                });
            }
            Err(err) => {
                tracing::warn!(error = %err, "failed to generate dps.report user token");
                update_snapshot(&self.snapshot, |snap| {
                    snap.dps_token_generating = false;
                    snap.dps_token_status = Some(Err(err.to_string()));
                });
            }
        }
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

    let dotnet_manager = match DotNetManager::new(addon_dir.join("dotnet")) {
        Ok(mgr) => Some(Arc::new(mgr)),
        Err(err) => {
            tracing::warn!(error = %err, "failed to initialize DotNetManager");
            None
        }
    };
    let ei_manager = match EiManager::new(addon_dir.join("ei")) {
        Ok(mgr) => Some(Arc::new(mgr)),
        Err(err) => {
            tracing::warn!(error = %err, "failed to initialize EiManager");
            None
        }
    };

    let (internal_tx, mut internal_rx) = mpsc::unbounded_channel();
    let mut ctx = build_engine_context(
        addon_dir,
        game_dir,
        bundle.config,
        bundle.resolved_logs_dir,
        bundle.store,
        dotnet_manager,
        ei_manager,
        snapshot,
        internal_tx,
        cancel.clone(),
    );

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

    ctx.probe_startup_runtimes().await;
    ctx.restart_watcher();

    loop {
        tokio::select! {
            () = cancel.cancelled() => break,
            Some(cmd) = cmd_rx.recv() => {
                ctx.handle_command(cmd).await;
            }
            Some(ev) = internal_rx.recv() => {
                ctx.handle_internal_event(ev).await;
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

#[allow(clippy::too_many_arguments)]
fn build_engine_context(
    addon_dir: PathBuf,
    game_dir: Option<PathBuf>,
    config: AppConfig,
    resolved_logs_dir: Option<ResolvedLogDir>,
    store: Option<StoreWorker>,
    dotnet_manager: Option<Arc<DotNetManager>>,
    ei_manager: Option<Arc<EiManager>>,
    snapshot: Arc<RwLock<UiSnapshot>>,
    internal_tx: mpsc::UnboundedSender<InternalEvent>,
    root_cancel: CancellationToken,
) -> EngineContext {
    let dps_client = DpsReportClient::new()
        .map_err(|err| {
            tracing::warn!(error = %err, "failed to initialize dps.report HTTP client");
        })
        .ok();
    let wingman_client = WingmanClient::new()
        .map_err(|err| {
            tracing::warn!(error = %err, "failed to initialize Wingman HTTP client");
        })
        .ok();
    EngineContext {
        addon_dir,
        game_dir,
        config,
        resolved_logs_dir,
        store,
        entries: Vec::new(),
        dotnet_manager,
        dotnet_status: None,
        dotnet_latest_release: None,
        dotnet_install_in_progress: false,
        ei_manager,
        ei_status: None,
        ei_latest_release: None,
        ei_install_in_progress: false,
        watcher: None,
        watcher_rx: None,
        high_queue: VecDeque::new(),
        low_queue: VecDeque::new(),
        active_job: None,
        dps_client,
        wingman_client,
        wingman_polling: HashMap::new(),
        dps_uploads: DpsUploadQueue::default(),
        dps_token_cancel: None,
        next_clipboard_seq: 0,
        backlog_ready_at: Some(Instant::now() + BACKLOG_STARTUP_DELAY),
        backlog_wake_scheduled: false,
        batch_total: 0,
        batch_done: 0,
        snapshot,
        internal_tx,
        root_cancel,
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

    fn upload_item(name: &str, open_after: bool, copy_after: bool) -> DpsUploadItem {
        DpsUploadItem {
            key: CacheKey::from_parts(name, 100, 1),
            path: PathBuf::from(name),
            category: EncounterCategory::Raid,
            open_after,
            copy_after,
        }
    }

    #[test]
    fn dps_upload_queue_deduplicates_and_promotes_low_to_high() {
        let mut queue = DpsUploadQueue::default();
        queue.enqueue(upload_item("a.zevtc", false, false), false);
        queue.enqueue(upload_item("b.zevtc", false, false), false);
        assert_eq!(queue.low.len(), 2);
        assert_eq!(queue.high.len(), 0);

        // Duplicate low-priority enqueue is a no-op.
        queue.enqueue(upload_item("b.zevtc", false, false), false);
        assert_eq!(queue.low.len(), 2);

        // Manual click promotes waiting low-priority item to high with upgraded flags.
        queue.enqueue(upload_item("b.zevtc", true, true), true);
        assert_eq!(queue.low.len(), 1);
        assert_eq!(queue.high.len(), 1);

        let next = queue.pop_next().unwrap();
        assert_eq!(next.path, PathBuf::from("b.zevtc"));
        assert!(next.open_after);
        assert!(next.copy_after);

        let second = queue.pop_next().unwrap();
        assert_eq!(second.path, PathBuf::from("a.zevtc"));
        assert!(!second.open_after);
        assert!(!second.copy_after);
    }

    #[test]
    fn dps_upload_queue_upgrades_active_auto_upload_flags_on_manual_click() {
        let mut queue = DpsUploadQueue::default();
        let key = CacheKey::from_parts("live.zevtc", 100, 1);
        queue.active = Some(DpsUploadActive {
            key: key.clone(),
            open_after: false,
            copy_after: false,
            cancel: CancellationToken::new(),
        });

        queue.enqueue(upload_item("live.zevtc", true, true), true);
        assert!(queue.high.is_empty());
        assert!(queue.low.is_empty());
        let active = queue.active.as_ref().unwrap();
        assert_eq!(active.key, key);
        assert!(active.open_after);
        assert!(active.copy_after);
    }

    #[test]
    fn dps_upload_queue_remove_and_cancel_aborts_active_and_purges_queues() {
        let mut queue = DpsUploadQueue::default();
        let cancel = CancellationToken::new();
        let active_key = CacheKey::from_parts("active.zevtc", 100, 1);
        let queued_key = CacheKey::from_parts("queued.zevtc", 100, 2);

        queue.active = Some(DpsUploadActive {
            key: active_key.clone(),
            open_after: true,
            copy_after: true,
            cancel: cancel.clone(),
        });
        queue.enqueue(
            DpsUploadItem {
                key: queued_key.clone(),
                path: PathBuf::from("queued.zevtc"),
                category: EncounterCategory::Raid,
                open_after: false,
                copy_after: false,
            },
            false,
        );

        assert!(queue.copy_armed_keys().contains(&active_key));
        assert!(!queue.copy_armed_keys().contains(&queued_key));

        queue.remove_and_cancel(&active_key);
        assert!(cancel.is_cancelled());
        assert!(queue.active.is_none());

        queue.remove_and_cancel(&queued_key);
        assert!(queue.queued_keys().is_empty());
    }

    fn test_engine_context() -> EngineContext {
        let (internal_tx, _internal_rx) = mpsc::unbounded_channel();
        build_engine_context(
            PathBuf::from("addon"),
            None,
            AppConfig::default(),
            None,
            None,
            None,
            None,
            Arc::new(RwLock::new(UiSnapshot::initial())),
            internal_tx,
            CancellationToken::new(),
        )
    }

    fn wingman_work_item(
        name: &str,
        priority: JobPriority,
        open_after: bool,
        copy_after: bool,
    ) -> WorkItem {
        WorkItem::WingmanUpload {
            key: CacheKey::from_parts(name, 100, 1),
            path: PathBuf::from(name),
            species_id: Some(43488),
            size_bytes: 100,
            priority,
            open_after,
            copy_after,
        }
    }

    #[test]
    fn wingman_queue_deduplicates_promotes_and_upgrades_active_flags() {
        let mut ctx = test_engine_context();

        ctx.upgrade_or_enqueue_wingman(wingman_work_item(
            "a.zevtc",
            JobPriority::Low,
            false,
            false,
        ));
        ctx.upgrade_or_enqueue_wingman(wingman_work_item(
            "a.zevtc",
            JobPriority::Low,
            false,
            false,
        ));
        assert_eq!(ctx.low_queue.len(), 1);
        assert!(ctx.high_queue.is_empty());

        // Manual click promotes low -> high and upgrades open/copy flags.
        ctx.upgrade_or_enqueue_wingman(wingman_work_item("a.zevtc", JobPriority::High, true, true));
        assert!(ctx.low_queue.is_empty());
        assert_eq!(ctx.high_queue.len(), 1);
        assert!(ctx.high_queue[0].wingman_copy_after());

        // Duplicate high click is deduplicated without adding a second entry.
        ctx.upgrade_or_enqueue_wingman(wingman_work_item(
            "a.zevtc",
            JobPriority::High,
            false,
            false,
        ));
        assert_eq!(ctx.high_queue.len(), 1);

        // Active auto-upload upgrades flags on manual click.
        let active_key = CacheKey::from_parts("live.zevtc", 100, 1);
        ctx.active_job = Some(ActiveJob {
            key: active_key.clone(),
            batch_keys: VecDeque::new(),
            kind: ActiveJobKind::WingmanUpload,
            priority: JobPriority::Low,
            preempted: false,
            open_after: false,
            copy_after: false,
            cancel: CancellationToken::new(),
        });
        ctx.upgrade_or_enqueue_wingman(wingman_work_item(
            "live.zevtc",
            JobPriority::High,
            true,
            true,
        ));
        let active = ctx.active_job.as_ref().unwrap();
        assert_eq!(active.key, active_key);
        assert!(active.open_after);
        assert!(active.copy_after);
        assert_eq!(ctx.high_queue.len(), 1);
    }

    #[test]
    fn wingman_manual_click_during_permalink_polling_copies_link_when_poll_finishes() {
        let mut ctx = test_engine_context();
        let key = CacheKey::from_parts("live.zevtc", 100, 1);

        ctx.wingman_polling.insert(
            key.clone(),
            WingmanPollActive {
                open_after: false,
                copy_after: false,
                cancel: CancellationToken::new(),
            },
        );

        ctx.upgrade_or_enqueue_wingman(wingman_work_item(
            "live.zevtc",
            JobPriority::High,
            false,
            true,
        ));

        let url = "https://gw2wingman.nevermindcreations.de/log/20261231-ht_cm";
        ctx.handle_wingman_permalink_finished(key, false, None, Ok(Some(url.to_owned())));

        let snap = ctx.snapshot.read().unwrap();
        assert_eq!(
            snap.pending_clipboard_copy
                .as_ref()
                .map(|(_, target, u)| (*target, u.as_str())),
            Some((ClipboardTarget::Wingman, url))
        );
    }

    #[tokio::test]
    async fn disabling_backlog_or_preempting_preserves_wingman_auto_uploads() {
        let mut ctx = test_engine_context();
        ctx.config.auto_parse_backlog = false;
        let wm_key = CacheKey::from_parts("pull1.zevtc", 100, 1);
        let parse_key = CacheKey::from_parts("pull2.zevtc", 100, 2);

        ctx.entries.push(ArchiveEntry {
            key: wm_key.clone(),
            path: PathBuf::from("pull1.zevtc"),
            rel_path: "pull1.zevtc".to_owned(),
            boss_folder: None,
            timestamp: None,
            modified_unix_secs: 1,
            size_bytes: 100,
            format: mistlog_core::LogFormat::Zevtc,
            evtc_date: None,
            revision: None,
            species_id: Some(43488),
            boss_name: "Harvest Temple".to_owned(),
            category: EncounterCategory::Raid,
            approx_duration_secs: Some(60),
            pinned: false,
            dps_report_url: None,
            wingman_imported: false,
            wingman_url: None,
            parse_error: None,
            outcome: None,
        });

        ctx.upgrade_or_enqueue_wingman(wingman_work_item(
            "pull1.zevtc",
            JobPriority::Low,
            false,
            false,
        ));
        ctx.low_queue.push_back(WorkItem::Parse {
            key: parse_key,
            entry: LogEntry {
                path: PathBuf::from("pull2.zevtc"),
                rel_path: "pull2.zevtc".to_owned(),
                boss_folder: None,
                timestamp: None,
                modified_unix_secs: 2,
                size_bytes: 100,
                format: mistlog_core::LogFormat::Zevtc,
            },
            label: "Pull 2".to_owned(),
            priority: JobPriority::Low,
            auto_select: false,
            auto_html: false,
        });

        // Editing shared filters when auto_parse_backlog is false must preserve Wingman items.
        ctx.sync_backlog_after_config();
        assert_eq!(ctx.low_queue.len(), 1);
        assert_eq!(ctx.low_queue[0].kind(), ActiveJobKind::WingmanUpload);

        // Preempting an in-flight low-priority Wingman upload re-queues it with its flags.
        ctx.low_queue.clear();
        ctx.active_job = Some(ActiveJob {
            key: wm_key.clone(),
            batch_keys: VecDeque::new(),
            kind: ActiveJobKind::WingmanUpload,
            priority: JobPriority::Low,
            preempted: true,
            open_after: false,
            copy_after: true,
            cancel: CancellationToken::new(),
        });
        ctx.handle_wingman_ei_finished(
            wm_key.clone(),
            "pull1.zevtc".to_owned(),
            100,
            Some(43488),
            None,
            None,
            Err(MistLogError::Cancelled),
        );
        assert_eq!(ctx.low_queue.len(), 1);
        assert_eq!(ctx.low_queue[0].key(), &wm_key);
        assert!(ctx.low_queue[0].wingman_copy_after());
    }

    #[test]
    fn is_newer_tag_compares_numeric_versions_monotonically() {
        assert!(is_newer_tag(None, "v3.34.1"));
        assert!(!is_newer_tag(Some("v3.34.1.0"), "v3.34.1"));
        assert!(!is_newer_tag(Some("v3.34.1"), "v3.34.1.0"));
        assert!(!is_newer_tag(Some("10.0.17"), "10.0.16"));
        assert!(is_newer_tag(Some("10.0.16"), "10.0.17"));
        assert!(is_newer_tag(Some("3.9.0"), "v3.10.0"));
        assert!(!is_newer_tag(Some("10.0.16"), "v10.0.16"));
        assert!(!is_newer_tag(Some("10.0.16"), ""));
    }

    #[test]
    fn manual_ei_version_does_not_mark_up_to_date_managed_ei_as_outdated() {
        let base = std::env::temp_dir().join(format!("mistlog-ei-ver-test-{}", std::process::id()));
        let ei_dir = base.join("ei");
        let _ = std::fs::remove_dir_all(&base);
        std::fs::create_dir_all(&ei_dir).unwrap();
        std::fs::write(
            ei_dir.join(mistlog_core::constants::EI_WINDOWS_EXE),
            b"fake-exe",
        )
        .unwrap();
        std::fs::write(
            ei_dir.join(mistlog_core::constants::EI_VERSION_FILE),
            "v3.34.1\n",
        )
        .unwrap();

        let mut ctx = test_engine_context();
        ctx.ei_manager = Some(Arc::new(EiManager::new(ei_dir).unwrap()));
        ctx.config.ei_mode = EiInstallMode::Manual;
        ctx.ei_status = Some(EiRuntimeStatus::Ready {
            executable: PathBuf::from(r"C:\Tools\GuildWars2EliteInsights-CLI.exe"),
            version: Some("v3.30.0".to_owned()),
            source: EiInstallMode::Manual,
        });

        let release = EiReleaseInfo {
            tag_name: "v3.34.1".to_owned(),
            asset_url: "https://example.invalid/GW2EICLI.zip".to_owned(),
            asset_size: 1,
            sha256_digest: None,
        };
        ctx.handle_ei_release_checked(Ok(release), false);

        let snap = ctx.snapshot.read().unwrap();
        assert!(!snap.ei_update_available);
        drop(snap);
        let _ = std::fs::remove_dir_all(&base);
    }
}
