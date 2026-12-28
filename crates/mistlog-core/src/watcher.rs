use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

use notify::{Event, EventKind, RecommendedWatcher, RecursiveMode, Watcher};
use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;

use crate::error::{MistLogError, Result};
use crate::log_index::detect_log_format;

/// Tuning parameters for [`LogWatcher`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LogWatcherConfig {
    /// Interval between write-stability checks for pending files.
    pub poll_interval_ms: u64,
    /// Number of consecutive unchanged `(size, mtime)` checks required before emitting
    /// [`WatcherEvent::NewLog`]. With `poll_interval_ms = 250` and `stable_checks = 2`, a file
    /// must remain unchanged for ~500 ms.
    pub stable_checks: u8,
    /// Periodic fallback rescan interval in seconds (`0` disables fallback ticks).
    pub fallback_rescan_secs: u64,
}

impl Default for LogWatcherConfig {
    fn default() -> Self {
        Self {
            poll_interval_ms: 250,
            stable_checks: 2,
            fallback_rescan_secs: 30,
        }
    }
}

/// Events emitted by [`LogWatcher`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WatcherEvent {
    /// A supported combat log file finished writing and passed stability checks.
    NewLog(PathBuf),
    /// Periodic safety-net signal prompting an incremental directory rescan.
    FallbackRescan,
}

/// Recursive `ArcDPS` combat log watcher backed by `notify` (`ReadDirectoryChangesW` on Windows,
/// `inotify` on Linux) with write-stability debouncing and a fallback rescan timer.
///
/// Cancelling the parent token or dropping this handle stops the watcher cleanly.
pub struct LogWatcher {
    stop: CancellationToken,
}

struct PendingFile {
    last_size: u64,
    last_mtime: Option<SystemTime>,
    stable_count: u8,
}

impl LogWatcher {
    /// Starts watching `logs_dir` recursively for new `.evtc`, `.zevtc`, and `.evtc.zip` files.
    ///
    /// # Errors
    ///
    /// Returns [`MistLogError::LogsDirNotFound`] if `logs_dir` does not exist or is not a
    /// directory, or [`MistLogError::Config`] if the OS watcher cannot be initialized.
    pub fn start(
        logs_dir: &Path,
        config: LogWatcherConfig,
        parent_cancel: &CancellationToken,
    ) -> Result<(Self, mpsc::UnboundedReceiver<WatcherEvent>)> {
        if !logs_dir.is_dir() {
            return Err(MistLogError::LogsDirNotFound(format!(
                "path is not a directory: {}",
                logs_dir.display()
            )));
        }

        let (raw_tx, raw_rx) = mpsc::unbounded_channel::<PathBuf>();
        let mut watcher =
            notify::recommended_watcher(move |res: notify::Result<Event>| match res {
                Ok(event) => {
                    if should_inspect_event(event.kind) {
                        for path in event.paths {
                            if is_supported_log_path(&path) {
                                let _ = raw_tx.send(path);
                            }
                        }
                    }
                }
                Err(err) => {
                    tracing::warn!(error = %err, "notify watcher reported filesystem error");
                }
            })
            .map_err(|err| MistLogError::Config(format!("failed to create log watcher: {err}")))?;

        watcher
            .watch(logs_dir, RecursiveMode::Recursive)
            .map_err(|err| {
                MistLogError::Config(format!(
                    "failed to watch logs directory {}: {err}",
                    logs_dir.display()
                ))
            })?;

        let stop = parent_cancel.child_token();
        let task_cancel = stop.clone();
        let (event_tx, event_rx) = mpsc::unbounded_channel();

        tokio::spawn(run_debounce_loop(
            watcher,
            raw_rx,
            event_tx,
            config,
            task_cancel,
        ));

        Ok((Self { stop }, event_rx))
    }

    /// Explicitly stops the background watcher task.
    pub fn stop(&self) {
        self.stop.cancel();
    }
}

impl Drop for LogWatcher {
    fn drop(&mut self) {
        self.stop.cancel();
    }
}

fn should_inspect_event(kind: EventKind) -> bool {
    matches!(
        kind,
        EventKind::Create(_) | EventKind::Modify(_) | EventKind::Any
    )
}

fn is_supported_log_path(path: &Path) -> bool {
    path.file_name()
        .and_then(|name| name.to_str())
        .is_some_and(|name| detect_log_format(name).is_some())
}

async fn run_debounce_loop(
    _watcher: RecommendedWatcher,
    mut raw_rx: mpsc::UnboundedReceiver<PathBuf>,
    event_tx: mpsc::UnboundedSender<WatcherEvent>,
    config: LogWatcherConfig,
    cancel: CancellationToken,
) {
    let poll_ms = config.poll_interval_ms.max(10);
    let required_checks = config.stable_checks.max(1);
    let mut poll_tick = tokio::time::interval(Duration::from_millis(poll_ms));
    poll_tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);

    let mut fallback_tick = if config.fallback_rescan_secs > 0 {
        let mut interval = tokio::time::interval(Duration::from_secs(config.fallback_rescan_secs));
        interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        // Consume the immediate first tick so we do not duplicate startup rescan.
        interval.tick().await;
        Some(interval)
    } else {
        None
    };

    let mut pending: HashMap<PathBuf, PendingFile> = HashMap::new();

    loop {
        tokio::select! {
            () = cancel.cancelled() => break,
            maybe_path = raw_rx.recv() => {
                let Some(path) = maybe_path else {
                    break;
                };
                pending
                    .entry(path)
                    .and_modify(|entry| entry.stable_count = 0)
                    .or_insert(PendingFile {
                        last_size: 0,
                        last_mtime: None,
                        stable_count: 0,
                    });
            }
            _ = poll_tick.tick(), if !pending.is_empty() => {
                let ready = poll_pending_files(&mut pending, required_checks).await;
                for path in ready {
                    if event_tx.send(WatcherEvent::NewLog(path)).is_err() {
                        return;
                    }
                }
            }
            () = async {
                if let Some(interval) = fallback_tick.as_mut() {
                    let _ = interval.tick().await;
                } else {
                    std::future::pending::<()>().await;
                }
            } => {
                if event_tx.send(WatcherEvent::FallbackRescan).is_err() {
                    return;
                }
            }
        }
    }
}

async fn poll_pending_files(
    pending: &mut HashMap<PathBuf, PendingFile>,
    required_checks: u8,
) -> Vec<PathBuf> {
    let paths: Vec<PathBuf> = pending.keys().cloned().collect();
    let mut ready = Vec::new();

    for path in paths {
        let meta = match tokio::fs::metadata(&path).await {
            Ok(meta) => meta,
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
                pending.remove(&path);
                continue;
            }
            Err(_) => continue,
        };

        if !meta.is_file() {
            pending.remove(&path);
            continue;
        }

        let size = meta.len();
        let mtime = meta.modified().ok();
        let Some(state) = pending.get_mut(&path) else {
            continue;
        };

        if size > 0 && size == state.last_size && mtime == state.last_mtime {
            state.stable_count = state.stable_count.saturating_add(1);
            if state.stable_count >= required_checks {
                pending.remove(&path);
                ready.push(path);
            }
        } else {
            state.last_size = size;
            state.last_mtime = mtime;
            state.stable_count = 0;
        }
    }

    ready
}

#[cfg(test)]
mod tests {
    use std::fs;

    use tempfile::tempdir;

    use super::*;

    #[tokio::test]
    async fn ignores_tmp_until_renamed_to_zevtc() {
        let dir = tempdir().unwrap();
        let cancel = CancellationToken::new();
        let (watcher, mut rx) = LogWatcher::start(
            dir.path(),
            LogWatcherConfig {
                poll_interval_ms: 30,
                stable_checks: 2,
                fallback_rescan_secs: 0,
            },
            &cancel,
        )
        .unwrap();

        let boss_dir = dir.path().join("Cerus");
        fs::create_dir_all(&boss_dir).unwrap();
        let tmp = boss_dir.join("20261228-020000.zevtc.tmp");
        let final_path = boss_dir.join("20261228-020000.zevtc");

        fs::write(&tmp, b"in-progress").unwrap();
        let early = tokio::time::timeout(Duration::from_millis(120), rx.recv()).await;
        assert!(early.is_err(), ".tmp file must not emit NewLog");

        fs::rename(&tmp, &final_path).unwrap();
        let event = tokio::time::timeout(Duration::from_secs(2), rx.recv())
            .await
            .unwrap()
            .unwrap();
        assert_eq!(event, WatcherEvent::NewLog(final_path));

        watcher.stop();
        cancel.cancel();
    }

    #[tokio::test]
    async fn coalesces_multi_chunk_writes_into_single_new_log_event() {
        let dir = tempdir().unwrap();
        let cancel = CancellationToken::new();
        let (_watcher, mut rx) = LogWatcher::start(
            dir.path(),
            LogWatcherConfig {
                poll_interval_ms: 40,
                stable_checks: 2,
                fallback_rescan_secs: 0,
            },
            &cancel,
        )
        .unwrap();

        let target = dir.path().join("20261228-021000.zevtc");
        fs::write(&target, b"chunk-1").unwrap();
        tokio::time::sleep(Duration::from_millis(20)).await;
        fs::write(&target, b"chunk-1-chunk-2").unwrap();
        tokio::time::sleep(Duration::from_millis(20)).await;
        fs::write(&target, b"chunk-1-chunk-2-chunk-3").unwrap();

        let event = tokio::time::timeout(Duration::from_secs(2), rx.recv())
            .await
            .unwrap()
            .unwrap();
        assert_eq!(event, WatcherEvent::NewLog(target));

        let duplicate = tokio::time::timeout(Duration::from_millis(180), rx.recv()).await;
        assert!(duplicate.is_err(), "expected single coalesced event");

        cancel.cancel();
    }

    #[tokio::test]
    async fn emits_fallback_rescan_and_stops_on_cancel() {
        let dir = tempdir().unwrap();
        let cancel = CancellationToken::new();
        let (watcher, mut rx) = LogWatcher::start(
            dir.path(),
            LogWatcherConfig {
                poll_interval_ms: 30,
                stable_checks: 2,
                fallback_rescan_secs: 1,
            },
            &cancel,
        )
        .unwrap();

        let event = tokio::time::timeout(Duration::from_secs(3), rx.recv())
            .await
            .unwrap()
            .unwrap();
        assert_eq!(event, WatcherEvent::FallbackRescan);

        watcher.stop();
        drop(watcher);
        let closed = tokio::time::timeout(Duration::from_secs(1), rx.recv())
            .await
            .unwrap();
        assert!(closed.is_none());
    }
}
