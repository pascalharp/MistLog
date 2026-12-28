use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, RwLock};
use std::time::Duration;

use mistlog_core::{
    AppConfig, EiManager, EiRuntimeStatus, LogEntry, ReportCache, ResolvedLogDir, resolve_logs_dir,
    scan_logs_dir,
};
use tokio::runtime::{Builder, Runtime};
use tokio_util::sync::CancellationToken;
use windows::Win32::Foundation::{HWND, LPARAM, WPARAM};

pub const WINDOW_INSPECTOR_TITLE: &str = "MistLog";
pub const WINDOW_ARCHIVE_TITLE: &str = "MistLog Archive";

const WM_KEYDOWN: u32 = 0x0100;
const VK_ESCAPE: usize = 0x1B;

static INSPECTOR_OPEN: AtomicBool = AtomicBool::new(false);
static ARCHIVE_OPEN: AtomicBool = AtomicBool::new(false);

static RUNTIME: Mutex<Option<AddonRuntime>> = Mutex::new(None);

#[derive(Debug)]
pub struct UiSnapshot {
    pub addon_dir: PathBuf,
    pub game_dir: Option<PathBuf>,
    pub config: AppConfig,
    pub resolved_logs_dir: Option<ResolvedLogDir>,
    pub logs_error: Option<String>,
    pub log_entries: Vec<LogEntry>,
    pub cache_entry_count: usize,
    pub ei_status: Option<EiRuntimeStatus>,
    pub startup_complete: bool,
}

impl UiSnapshot {
    fn initial(addon_dir: PathBuf, game_dir: Option<PathBuf>) -> Self {
        Self {
            addon_dir,
            game_dir,
            config: AppConfig::default(),
            resolved_logs_dir: None,
            logs_error: None,
            log_entries: Vec::new(),
            cache_entry_count: 0,
            ei_status: None,
            startup_complete: false,
        }
    }
}

pub struct AddonRuntime {
    tokio_rt: Option<Runtime>,
    cancel: CancellationToken,
    snapshot: Arc<RwLock<UiSnapshot>>,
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
        let snapshot = Arc::new(RwLock::new(UiSnapshot::initial(
            addon_dir.clone(),
            game_dir.clone(),
        )));

        let startup_snapshot = Arc::clone(&snapshot);
        let startup_cancel = cancel.clone();
        tokio_rt.spawn(run_startup_discovery(
            addon_dir,
            game_dir,
            startup_snapshot,
            startup_cancel,
        ));

        Ok(Self {
            tokio_rt: Some(tokio_rt),
            cancel,
            snapshot,
            reverts: Vec::new(),
        })
    }

    pub fn push_revert(&mut self, revert: impl FnOnce() + Send + 'static) {
        self.reverts.push(Box::new(revert));
    }
}

impl Drop for AddonRuntime {
    fn drop(&mut self) {
        // 1. Revert Nexus UI, keybind, wnd_proc, and quick access registrations in LIFO order
        //    BEFORE shutting down background tasks (`nexus_codegen` runs user `unload()` before
        //    `deinit()`), and guarantee cleanup on early return in `load()`.
        for revert in self.reverts.drain(..).rev() {
            revert();
        }

        // 2. Reset window visibility flags.
        INSPECTOR_OPEN.store(false, Ordering::Release);
        ARCHIVE_OPEN.store(false, Ordering::Release);

        // 3. Cancel in-flight background tasks and wait briefly for clean teardown.
        self.cancel.cancel();
        if let Some(rt) = self.tokio_rt.take() {
            rt.shutdown_timeout(Duration::from_secs(2));
        }
    }
}

async fn run_startup_discovery(
    addon_dir: PathBuf,
    game_dir: Option<PathBuf>,
    snapshot: Arc<RwLock<UiSnapshot>>,
    cancel: CancellationToken,
) {
    let discovery_addon_dir = addon_dir.clone();
    let discovery = tokio::task::spawn_blocking(move || {
        let config_path = discovery_addon_dir.join("config.json");
        let config = match AppConfig::load_from_path(&config_path) {
            Ok(cfg) => cfg,
            Err(err) => {
                tracing::warn!(error = %err, "failed to load config.json, using defaults");
                AppConfig::default()
            }
        };

        let (resolved_logs_dir, log_entries, logs_error) =
            match resolve_logs_dir(&config, game_dir.as_deref()) {
                Ok(dir) => match scan_logs_dir(&dir.path) {
                    Ok(entries) => {
                        tracing::info!(
                            logs_dir = %dir.path.display(),
                            count = entries.len(),
                            "discovered ArcDPS logs"
                        );
                        (Some(dir), entries, None)
                    }
                    Err(err) => {
                        tracing::warn!(error = %err, "failed to scan ArcDPS logs directory");
                        (Some(dir), Vec::new(), Some(err.to_string()))
                    }
                },
                Err(err) => {
                    tracing::warn!(error = %err, "could not resolve ArcDPS logs directory");
                    (None, Vec::new(), Some(err.to_string()))
                }
            };

        (config, resolved_logs_dir, log_entries, logs_error)
    })
    .await;

    let (config, resolved_logs_dir, log_entries, logs_error) = match discovery {
        Ok(result) => result,
        Err(err) => {
            tracing::error!(error = %err, "startup discovery worker panicked");
            (
                AppConfig::default(),
                None,
                Vec::new(),
                Some(err.to_string()),
            )
        }
    };

    if cancel.is_cancelled() {
        return;
    }

    let cache_dir = addon_dir.join("cache");
    let max_entries = config.cache_max_entries;
    let max_mb = config.cache_max_mb;
    let cache_entry_count = tokio::task::spawn_blocking(move || {
        match ReportCache::open(cache_dir, max_entries, max_mb) {
            Ok(cache) => cache.list_entries().len(),
            Err(err) => {
                tracing::warn!(error = %err, "failed to open report cache");
                0
            }
        }
    })
    .await
    .unwrap_or(0);

    if cancel.is_cancelled() {
        return;
    }

    let ei_status = match EiManager::new(addon_dir.join("ei")) {
        Ok(manager) => {
            let status = manager.probe_health(&config).await;
            tracing::info!(?status, "probed GW2EICLI runtime health");
            Some(status)
        }
        Err(err) => {
            tracing::warn!(error = %err, "failed to initialize EiManager");
            Some(EiRuntimeStatus::LaunchFailed {
                details: err.to_string(),
            })
        }
    };

    if cancel.is_cancelled() {
        return;
    }

    if let Ok(mut guard) = snapshot.write() {
        guard.config = config;
        guard.resolved_logs_dir = resolved_logs_dir;
        guard.logs_error = logs_error;
        guard.log_entries = log_entries;
        guard.cache_entry_count = cache_entry_count;
        guard.ei_status = ei_status;
        guard.startup_complete = true;
    }
}

pub fn install_runtime(runtime: AddonRuntime) {
    let mut guard = RUNTIME
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    drop(guard.replace(runtime));
}

pub fn shutdown_runtime() {
    let taken = RUNTIME
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .take();
    drop(taken);
}

/// Reads the current UI snapshot without blocking the DX11 render thread.
pub fn with_snapshot_try_read<R>(f: impl FnOnce(&UiSnapshot) -> R) -> Option<R> {
    let snapshot = {
        let guard = RUNTIME
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        guard.as_ref().map(|rt| Arc::clone(&rt.snapshot))
    }?;
    let read_guard = snapshot.try_read().ok()?;
    Some(f(&read_guard))
}

pub fn is_inspector_open() -> bool {
    INSPECTOR_OPEN.load(Ordering::Acquire)
}

pub fn set_inspector_open(open: bool) {
    INSPECTOR_OPEN.store(open, Ordering::Release);
}

pub fn toggle_inspector() {
    let _ = INSPECTOR_OPEN.fetch_xor(true, Ordering::AcqRel);
}

pub fn is_archive_open() -> bool {
    ARCHIVE_OPEN.load(Ordering::Acquire)
}

pub fn set_archive_open(open: bool) {
    ARCHIVE_OPEN.store(open, Ordering::Release);
}

pub fn toggle_archive() {
    let _ = ARCHIVE_OPEN.fetch_xor(true, Ordering::AcqRel);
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
        && (ARCHIVE_OPEN.swap(false, Ordering::AcqRel)
            || INSPECTOR_OPEN.swap(false, Ordering::AcqRel))
    {
        return 0;
    }
    1
}
