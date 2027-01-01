use std::future::Future;
use std::path::{Path, PathBuf};
use std::pin::Pin;
use std::process::Stdio;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use serde::Deserialize;
use tokio::fs;
use tokio::io::{AsyncBufReadExt, AsyncReadExt, BufReader};
use tokio::sync::{Semaphore, mpsc};
use tokio_util::sync::CancellationToken;

use crate::ei_manager::build_invocation_command;
use crate::error::{MistLogError, Result};
use crate::parser::{LogParser, RawJsonOutput};

static NEXT_INVOCATION_ID: AtomicU64 = AtomicU64::new(1);

const PROCESSED_PREFIX: &str = "Processed - ";
const DEFAULT_SPAWN_TIMEOUT: Duration = Duration::from_secs(10);
const DEFAULT_FAST_JSON_TIMEOUT: Duration = Duration::from_secs(90);
const DEFAULT_LOCAL_HTML_TIMEOUT: Duration = Duration::from_secs(180);

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum EiConfMode {
    FastJson {
        out_dir: PathBuf,
        memory_limit_mb: u64,
    },
    LocalHtml {
        out_dir: PathBuf,
        parse_combat_replay: bool,
        external_scripts_dir: Option<PathBuf>,
        memory_limit_mb: u64,
    },
    WingmanUpload {
        out_dir: PathBuf,
        memory_limit_mb: u64,
    },
}

/// Renders an upstream `GW2EICLI` `Key=Value` `.conf` file.
pub fn render_conf(mode: &EiConfMode) -> String {
    match mode {
        EiConfMode::FastJson {
            out_dir,
            memory_limit_mb,
        } => {
            format!(
                "SaveOutHTML=false\n\
SaveOutJSON=true\n\
IndentJSON=false\n\
CompressRaw=false\n\
RawTimelineArrays=true\n\
ParsePhases=true\n\
ParseCombatReplay=false\n\
ComputeDamageModifiers=false\n\
DetailledWvW=false\n\
SkipFailedTries=false\n\
SaveAtOut=false\n\
OutLocation={}\n\
UploadToDPSReports=false\n\
UploadToWingman=false\n\
SingleThreaded=false\n\
ParseMultipleLogs=false\n\
MemoryLimit={memory_limit_mb}\n",
                out_dir.display()
            )
        }
        EiConfMode::LocalHtml {
            out_dir,
            parse_combat_replay,
            external_scripts_dir,
            memory_limit_mb,
        } => {
            let scripts_section = external_scripts_dir.as_ref().map_or_else(
                || "HtmlExternalScripts=false\n".to_owned(),
                |dir| {
                    format!(
                        "HtmlExternalScripts=true\nHtmlExternalScriptsPath={}\nHtmlExternalScriptsCdn=./scripts\n",
                        dir.display()
                    )
                },
            );
            format!(
                "SaveOutHTML=true\n\
SaveOutJSON=false\n\
ParsePhases=true\n\
ParseCombatReplay={parse_combat_replay}\n\
DetailledWvW=false\n\
SaveAtOut=false\n\
OutLocation={}\n\
{scripts_section}\
UploadToDPSReports=false\n\
UploadToWingman=false\n\
MemoryLimit={memory_limit_mb}\n",
                out_dir.display()
            )
        }
        EiConfMode::WingmanUpload {
            out_dir,
            memory_limit_mb,
        } => {
            format!(
                "SaveOutHTML=false\n\
SaveOutJSON=false\n\
ParsePhases=true\n\
ParseCombatReplay=true\n\
ComputeDamageModifiers=true\n\
Anonymous=false\n\
DetailledWvW=false\n\
SkipFailedTries=false\n\
SaveAtOut=false\n\
OutLocation={}\n\
UploadToDPSReports=false\n\
UploadToWingman=true\n\
SingleThreaded=false\n\
ParseMultipleLogs=false\n\
MemoryLimit={memory_limit_mb}\n",
                out_dir.display()
            )
        }
    }
}

/// Subset of upstream `GW2EIParserCLI`'s `ConsoleResultObject` printed after `"Processed - "`.
#[derive(Debug, Clone, PartialEq, Eq, Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
#[allow(clippy::struct_excessive_bools)]
pub struct ConsoleResultObject {
    pub file_name: String,
    pub parsed: bool,
    pub reason: String,
    pub status: String,
    pub generated_files: Vec<String>,
    pub wingman_upload_tentative: bool,
    pub wingman_upload_failed: bool,
    pub wingman_upload_refused: bool,
    pub elapsed: u64,
}

/// Outcome of a direct `GW2EICLI` `UploadToWingman=true` run.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WingmanEiOutcome {
    Uploaded,
    Refused,
    Failed(String),
}

/// Parses the last `"Processed - {...}"` JSON line emitted by `GW2EICLI` on stdout.
pub fn parse_processed_line(stdout: &str) -> Option<ConsoleResultObject> {
    stdout.lines().rev().find_map(|line| {
        let trimmed = line.trim();
        let payload = trimmed.strip_prefix(PROCESSED_PREFIX)?;
        serde_json::from_str::<ConsoleResultObject>(payload).ok()
    })
}

#[derive(Debug, Clone)]
pub struct EiRunner {
    executable: PathBuf,
    dotnet_root: Option<PathBuf>,
    work_root: PathBuf,
    memory_limit_mb: u64,
    spawn_timeout: Duration,
    fast_json_timeout: Duration,
    local_html_timeout: Duration,
    semaphore: Arc<Semaphore>,
}

struct RunArtifacts {
    output_path: PathBuf,
    elapsed_ms: u64,
    status: String,
}

#[derive(Debug)]
struct BatchTempDirGuard(PathBuf);

impl Drop for BatchTempDirGuard {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// Generated JSON report emitted by [`EiRunner::parse_batch_to_raw_json`].
/// Dropping the last clone (and finishing the batch runner) removes the temporary work directory.
#[derive(Debug, Clone)]
pub struct BatchJsonFile {
    pub json_path: PathBuf,
    pub elapsed_ms: u64,
    pub status: String,
    _temp_guard: Arc<BatchTempDirGuard>,
}

/// Streaming per-log outcome emitted by [`EiRunner::parse_batch_to_raw_json`].
#[derive(Debug)]
pub struct BatchItemOutput {
    pub log_index: usize,
    pub result: Result<BatchJsonFile>,
}

impl EiRunner {
    pub fn new(executable: PathBuf, work_root: PathBuf, memory_limit_mb: u64) -> Self {
        Self {
            executable,
            dotnet_root: None,
            work_root,
            memory_limit_mb,
            spawn_timeout: DEFAULT_SPAWN_TIMEOUT,
            fast_json_timeout: DEFAULT_FAST_JSON_TIMEOUT,
            local_html_timeout: DEFAULT_LOCAL_HTML_TIMEOUT,
            semaphore: Arc::new(Semaphore::new(1)),
        }
    }

    /// Sets an explicit `DOTNET_ROOT` (and `DOTNET_MULTILEVEL_LOOKUP=0`) for child `GW2EICLI`
    /// invocations. Passing `None` uses the system `.NET` runtime.
    #[must_use]
    pub fn with_dotnet_root(mut self, dotnet_root: Option<PathBuf>) -> Self {
        self.dotnet_root = dotnet_root;
        self
    }

    /// Overrides the per-invocation timeouts for fast JSON and offline HTML runs.
    #[must_use]
    pub fn with_timeouts(mut self, fast_json: Duration, local_html: Duration) -> Self {
        self.spawn_timeout = fast_json.min(DEFAULT_SPAWN_TIMEOUT);
        self.fast_json_timeout = fast_json;
        self.local_html_timeout = local_html;
        self
    }

    /// Generates a local Elite Insights HTML report for `log_path` inside `out_dir`.
    ///
    /// # Errors
    ///
    /// Returns [`MistLogError::Cancelled`] if cancelled, [`MistLogError::IoPath`] on filesystem
    /// errors, [`MistLogError::EiProcessFailed`] if `GW2EICLI` reports a failure or exits
    /// non-zero, or [`MistLogError::EiOutputMissing`] if no `.html` file is emitted.
    pub async fn generate_local_html(
        &self,
        log_path: &Path,
        out_dir: &Path,
        parse_combat_replay: bool,
        external_scripts_dir: Option<&Path>,
        cancel: CancellationToken,
    ) -> Result<PathBuf> {
        fs::create_dir_all(out_dir)
            .await
            .map_err(|err| MistLogError::io_path(out_dir, err))?;
        if let Some(scripts_dir) = external_scripts_dir {
            fs::create_dir_all(scripts_dir)
                .await
                .map_err(|err| MistLogError::io_path(scripts_dir, err))?;
        }
        let conf_dir = self.create_temp_dir().await?;
        let conf_path = conf_dir.join("local_html.conf");
        let conf_text = render_conf(&EiConfMode::LocalHtml {
            out_dir: conf_dir.clone(),
            parse_combat_replay,
            external_scripts_dir: external_scripts_dir.map(Path::to_path_buf),
            memory_limit_mb: self.memory_limit_mb,
        });
        if let Err(err) = fs::write(&conf_path, conf_text).await {
            let _ = fs::remove_dir_all(&conf_dir).await;
            return Err(MistLogError::io_path(&conf_path, err));
        }

        let result = match self
            .run_once(
                log_path,
                &conf_path,
                &conf_dir,
                "html",
                self.local_html_timeout,
                cancel,
            )
            .await
        {
            Ok(artifacts) => match artifacts.output_path.file_name() {
                Some(file_name) => {
                    let final_path = out_dir.join(file_name);
                    move_file_async(&artifacts.output_path, &final_path)
                        .await
                        .map(|()| final_path)
                }
                None => Err(MistLogError::EiOutputMissing(conf_dir.clone())),
            },
            Err(err) => Err(err),
        };
        let _ = fs::remove_dir_all(&conf_dir).await;
        result
    }

    /// Parses `log_path` with Wingman's required settings and uploads directly via `GW2EICLI`'s
    /// built-in `UploadToWingman=true` pipeline (independent of `dps.report`).
    ///
    /// # Errors
    ///
    /// Returns [`MistLogError::Cancelled`] if cancelled, [`MistLogError::IoPath`] on temp dir
    /// errors, or [`MistLogError::EiProcessFailed`] if `GW2EICLI` fails to parse or exits
    /// non-zero without a `"Processed - "` payload.
    pub async fn upload_to_wingman(
        &self,
        log_path: &Path,
        cancel: CancellationToken,
    ) -> Result<WingmanEiOutcome> {
        let conf_dir = self.create_temp_dir().await?;
        let conf_path = conf_dir.join("wingman.conf");
        let conf_text = render_conf(&EiConfMode::WingmanUpload {
            out_dir: conf_dir.clone(),
            memory_limit_mb: self.memory_limit_mb,
        });
        if let Err(err) = fs::write(&conf_path, conf_text).await {
            let _ = fs::remove_dir_all(&conf_dir).await;
            return Err(MistLogError::io_path(&conf_path, err));
        }

        let output = self
            .spawn_and_collect_output(log_path, &conf_path, self.local_html_timeout, cancel)
            .await;
        let _ = fs::remove_dir_all(&conf_dir).await;
        let (exit_status, stdout, stderr) = output?;

        let Some(res) = parse_processed_line(&stdout) else {
            if !exit_status.success() {
                return Err(MistLogError::EiProcessFailed {
                    exit_code: exit_status.code(),
                    reason: "NonZeroExit".to_owned(),
                    stderr: stderr.trim().to_owned(),
                });
            }
            return Ok(WingmanEiOutcome::Failed(
                "GW2EICLI did not emit a processed result".to_owned(),
            ));
        };

        if !res.parsed {
            return Err(MistLogError::EiProcessFailed {
                exit_code: exit_status.code(),
                reason: res.reason,
                stderr: if stderr.trim().is_empty() {
                    res.status
                } else {
                    stderr.trim().to_owned()
                },
            });
        }

        if res.wingman_upload_refused {
            return Ok(WingmanEiOutcome::Refused);
        }
        if res.wingman_upload_failed {
            let msg = if res.status.trim().is_empty() {
                "Wingman upload failed".to_owned()
            } else {
                res.status.trim().to_owned()
            };
            return Ok(WingmanEiOutcome::Failed(msg));
        }
        if res.wingman_upload_tentative {
            return Ok(WingmanEiOutcome::Uploaded);
        }
        Ok(WingmanEiOutcome::Failed(
            "GW2EICLI did not attempt Wingman upload".to_owned(),
        ))
    }

    async fn spawn_and_collect_output(
        &self,
        log_path: &Path,
        conf_path: &Path,
        timeout: Duration,
        cancel: CancellationToken,
    ) -> Result<(std::process::ExitStatus, String, String)> {
        let _permit = tokio::select! {
            () = cancel.cancelled() => return Err(MistLogError::Cancelled),
            res = self.semaphore.acquire() => {
                res.map_err(|_| MistLogError::Cancelled)?
            }
        };

        let mut cmd = build_invocation_command(&self.executable, self.dotnet_root.as_deref());
        cmd.arg("-c")
            .arg(conf_path)
            .arg(log_path)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true);

        let spawn_timeout = self.spawn_timeout.min(timeout);
        let spawn_deadline = tokio::time::Instant::now() + spawn_timeout;
        let deadline = tokio::time::Instant::now() + timeout;
        let child =
            spawn_command_with_deadline(cmd, spawn_deadline, spawn_timeout.as_secs(), &cancel)
                .await?;
        let output = tokio::select! {
            () = cancel.cancelled() => return Err(MistLogError::Cancelled),
            () = tokio::time::sleep_until(deadline) => {
                return Err(MistLogError::EiProcessFailed {
                    exit_code: None,
                    reason: "Timeout".to_owned(),
                    stderr: format!("GW2EICLI timed out after {}s", timeout.as_secs()),
                });
            }
            res = child.wait_with_output() => res?,
        };

        let stdout = String::from_utf8_lossy(&output.stdout).into_owned();
        let stderr = String::from_utf8_lossy(&output.stderr).into_owned();
        Ok((output.status, stdout, stderr))
    }

    async fn create_temp_dir(&self) -> Result<PathBuf> {
        let id = NEXT_INVOCATION_ID.fetch_add(1, Ordering::Relaxed);
        let dir = self
            .work_root
            .join(format!("run-{}-{id}", std::process::id()));
        fs::create_dir_all(&dir)
            .await
            .map_err(|err| MistLogError::io_path(&dir, err))?;
        Ok(dir)
    }

    async fn run_once(
        &self,
        log_path: &Path,
        conf_path: &Path,
        out_dir: &Path,
        expected_ext: &str,
        timeout: Duration,
        cancel: CancellationToken,
    ) -> Result<RunArtifacts> {
        let (exit_status, stdout, stderr) = self
            .spawn_and_collect_output(log_path, conf_path, timeout, cancel)
            .await?;
        let processed = parse_processed_line(&stdout);

        if let Some(ref res) = processed
            && !res.parsed
        {
            return Err(MistLogError::EiProcessFailed {
                exit_code: exit_status.code(),
                reason: res.reason.clone(),
                stderr: if stderr.trim().is_empty() {
                    res.status.clone()
                } else {
                    stderr.trim().to_owned()
                },
            });
        }

        if !exit_status.success() {
            return Err(MistLogError::EiProcessFailed {
                exit_code: exit_status.code(),
                reason: processed
                    .as_ref()
                    .map_or_else(|| "NonZeroExit".to_owned(), |r| r.reason.clone()),
                stderr: stderr.trim().to_owned(),
            });
        }

        let output_path = if let Some(res) = processed.as_ref() {
            pick_generated_file(&res.generated_files, expected_ext).await
        } else {
            None
        };
        let output_path = match output_path {
            Some(path) => path,
            None => find_output_by_extension(out_dir, expected_ext)
                .await
                .ok_or_else(|| MistLogError::EiOutputMissing(out_dir.to_path_buf()))?,
        };

        let (elapsed_ms, status) =
            processed.map_or_else(|| (0, "ok".to_owned()), |res| (res.elapsed, res.status));

        Ok(RunArtifacts {
            output_path,
            elapsed_ms,
            status,
        })
    }

    /// Parses multiple logs inside a single `GW2EICLI` process, streaming each `"Processed - "`
    /// outcome over `item_tx` as soon as it finishes.
    ///
    /// Running a batch in one process amortizes `.NET` cold start and drastically reduces
    /// `CreateProcessW` spawns inside live Wine/Proton sessions.
    ///
    /// # Errors
    ///
    /// Returns [`MistLogError::Cancelled`] if cancelled, [`MistLogError::IoPath`] on temp file
    /// errors, or [`MistLogError::EiProcessFailed`] on spawn failure or inactivity timeout.
    pub async fn parse_batch_to_raw_json(
        &self,
        log_paths: &[PathBuf],
        item_tx: mpsc::UnboundedSender<BatchItemOutput>,
        cancel: CancellationToken,
    ) -> Result<()> {
        if log_paths.is_empty() {
            return Ok(());
        }

        let _permit = tokio::select! {
            () = cancel.cancelled() => return Err(MistLogError::Cancelled),
            res = self.semaphore.acquire() => {
                res.map_err(|_| MistLogError::Cancelled)?
            }
        };

        let temp_dir = self.create_temp_dir().await?;
        let temp_guard = Arc::new(BatchTempDirGuard(temp_dir.clone()));
        let conf_path = temp_dir.join("fast_json.conf");
        let conf_text = render_conf(&EiConfMode::FastJson {
            out_dir: temp_dir.clone(),
            memory_limit_mb: self.memory_limit_mb,
        });
        fs::write(&conf_path, conf_text)
            .await
            .map_err(|err| MistLogError::io_path(&conf_path, err))?;

        let mut cmd = build_invocation_command(&self.executable, self.dotnet_root.as_deref());
        cmd.arg("-c").arg(&conf_path);
        for path in log_paths {
            cmd.arg(path);
        }
        cmd.stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true);

        let spawn_timeout = self.spawn_timeout.min(self.fast_json_timeout);
        let spawn_deadline = tokio::time::Instant::now() + spawn_timeout;
        let mut child =
            spawn_command_with_deadline(cmd, spawn_deadline, spawn_timeout.as_secs(), &cancel)
                .await?;

        let stdout = child.stdout.take();
        let stderr_task = child.stderr.take().map(|mut err_pipe| {
            tokio::spawn(async move {
                let mut buf = Vec::new();
                let _ = err_pipe.read_to_end(&mut buf).await;
                String::from_utf8_lossy(&buf).into_owned()
            })
        });

        let mut emitted = vec![false; log_paths.len()];
        let stream_err = if let Some(out_pipe) = stdout {
            stream_batch_stdout(
                out_pipe,
                log_paths,
                &temp_dir,
                &temp_guard,
                self.fast_json_timeout,
                &mut emitted,
                &item_tx,
                &cancel,
            )
            .await
        } else {
            None
        };

        if let Some(err) = stream_err {
            drop(child);
            if let Some(task) = stderr_task {
                task.abort();
            }
            return Err(err);
        }

        let wait_deadline = tokio::time::Instant::now() + Duration::from_secs(15);
        let status = tokio::select! {
            () = cancel.cancelled() => return Err(MistLogError::Cancelled),
            () = tokio::time::sleep_until(wait_deadline) => {
                return Err(MistLogError::EiProcessFailed {
                    exit_code: None,
                    reason: "Timeout".to_owned(),
                    stderr: "GW2EICLI batch did not exit after closing stdout".to_owned(),
                });
            }
            res = child.wait() => res?,
        };

        let stderr_text = match stderr_task {
            Some(task) => task.await.unwrap_or_default(),
            None => String::new(),
        };

        if !status.success() && emitted.iter().all(|&done| !done) {
            return Err(MistLogError::EiProcessFailed {
                exit_code: status.code(),
                reason: "NonZeroExit".to_owned(),
                stderr: stderr_text.trim().to_owned(),
            });
        }

        Ok(())
    }
}

#[allow(clippy::too_many_arguments)]
async fn stream_batch_stdout(
    out_pipe: tokio::process::ChildStdout,
    log_paths: &[PathBuf],
    temp_dir: &Path,
    temp_guard: &Arc<BatchTempDirGuard>,
    inactivity_timeout: Duration,
    emitted: &mut [bool],
    item_tx: &mpsc::UnboundedSender<BatchItemOutput>,
    cancel: &CancellationToken,
) -> Option<MistLogError> {
    let mut lines = BufReader::new(out_pipe).lines();
    let mut deadline = tokio::time::Instant::now() + inactivity_timeout;
    loop {
        let next_line = tokio::select! {
            () = cancel.cancelled() => return Some(MistLogError::Cancelled),
            () = tokio::time::sleep_until(deadline) => {
                return Some(MistLogError::EiProcessFailed {
                    exit_code: None,
                    reason: "Timeout".to_owned(),
                    stderr: format!(
                        "GW2EICLI batch timed out after {}s without progress",
                        inactivity_timeout.as_secs()
                    ),
                });
            }
            res = lines.next_line() => res,
        };

        let line = match next_line {
            Ok(Some(line)) => line,
            Ok(None) => return None,
            Err(err) => return Some(MistLogError::Io(err)),
        };

        let Some(processed) = parse_processed_line(&line) else {
            continue;
        };
        deadline = tokio::time::Instant::now() + inactivity_timeout;

        let Some(log_index) = match_batch_log_index(log_paths, emitted, &processed) else {
            continue;
        };
        if let Some(flag) = emitted.get_mut(log_index) {
            *flag = true;
        }

        let item_res = if processed.parsed {
            match pick_generated_file(&processed.generated_files, "json").await {
                Some(json_path) => Ok(BatchJsonFile {
                    json_path,
                    elapsed_ms: processed.elapsed,
                    status: processed.status,
                    _temp_guard: Arc::clone(temp_guard),
                }),
                None => Err(MistLogError::EiOutputMissing(temp_dir.to_path_buf())),
            }
        } else {
            Err(MistLogError::EiProcessFailed {
                exit_code: None,
                reason: processed.reason,
                stderr: processed.status,
            })
        };

        let _ = item_tx.send(BatchItemOutput {
            log_index,
            result: item_res,
        });
    }
}

async fn spawn_command_with_deadline(
    mut cmd: tokio::process::Command,
    deadline: tokio::time::Instant,
    timeout_secs: u64,
    cancel: &CancellationToken,
) -> Result<tokio::process::Child> {
    let rt_handle = tokio::runtime::Handle::current();
    let spawn_task = tokio::task::spawn_blocking(move || {
        let _guard = rt_handle.enter();
        cmd.spawn()
    });

    tokio::select! {
        () = cancel.cancelled() => Err(MistLogError::Cancelled),
        () = tokio::time::sleep_until(deadline) => Err(MistLogError::EiProcessFailed {
            exit_code: None,
            reason: "Timeout".to_owned(),
            stderr: format!("GW2EICLI process spawn timed out after {timeout_secs}s"),
        }),
        res = spawn_task => match res {
            Ok(Ok(child)) => Ok(child),
            Ok(Err(err)) => Err(MistLogError::Io(err)),
            Err(err) => Err(MistLogError::TaskJoin(err.to_string())),
        },
    }
}

fn file_name_from_any_path(raw: &str) -> &str {
    raw.rsplit(['/', '\\']).next().unwrap_or(raw)
}

fn match_batch_log_index(
    log_paths: &[PathBuf],
    emitted: &[bool],
    processed: &ConsoleResultObject,
) -> Option<usize> {
    let reported_name = file_name_from_any_path(processed.file_name.trim());
    if !reported_name.is_empty() {
        for (idx, path) in log_paths.iter().enumerate() {
            if emitted.get(idx).copied().unwrap_or(true) {
                continue;
            }
            if path
                .file_name()
                .and_then(|name| name.to_str())
                .is_some_and(|name| name.eq_ignore_ascii_case(reported_name))
            {
                return Some(idx);
            }
        }
    }
    emitted.iter().position(|&done| !done)
}

impl LogParser for EiRunner {
    fn parse_to_raw_json<'a>(
        &'a self,
        log_path: &'a Path,
        cancel: CancellationToken,
    ) -> Pin<Box<dyn Future<Output = Result<RawJsonOutput>> + Send + 'a>> {
        Box::pin(async move {
            let temp_dir = self.create_temp_dir().await?;
            let conf_path = temp_dir.join("fast_json.conf");
            let conf_text = render_conf(&EiConfMode::FastJson {
                out_dir: temp_dir.clone(),
                memory_limit_mb: self.memory_limit_mb,
            });

            if let Err(err) = fs::write(&conf_path, conf_text).await {
                let _ = fs::remove_dir_all(&temp_dir).await;
                return Err(MistLogError::io_path(&conf_path, err));
            }

            let artifacts = match self
                .run_once(
                    log_path,
                    &conf_path,
                    &temp_dir,
                    "json",
                    self.fast_json_timeout,
                    cancel,
                )
                .await
            {
                Ok(artifacts) => artifacts,
                Err(err) => {
                    let _ = fs::remove_dir_all(&temp_dir).await;
                    return Err(err);
                }
            };

            Ok(RawJsonOutput::from_temp_dir(
                artifacts.output_path,
                artifacts.elapsed_ms,
                artifacts.status,
                temp_dir,
            ))
        })
    }
}

async fn move_file_async(from: &Path, to: &Path) -> Result<()> {
    if from == to {
        return Ok(());
    }
    if fs::rename(from, to).await.is_err() {
        fs::copy(from, to)
            .await
            .map_err(|err| MistLogError::io_path(to, err))?;
        let _ = fs::remove_file(from).await;
    }
    Ok(())
}

async fn pick_generated_file(generated: &[String], expected_ext: &str) -> Option<PathBuf> {
    for raw in generated {
        let path = PathBuf::from(raw);
        let matches = path
            .extension()
            .is_some_and(|ext| ext.eq_ignore_ascii_case(expected_ext));
        if matches && fs::metadata(&path).await.is_ok_and(|meta| meta.is_file()) {
            return Some(path);
        }
    }
    None
}

async fn find_output_by_extension(out_dir: &Path, expected_ext: &str) -> Option<PathBuf> {
    let mut entries = fs::read_dir(out_dir).await.ok()?;
    while let Ok(Some(entry)) = entries.next_entry().await {
        let path = entry.path();
        if path
            .extension()
            .is_some_and(|ext| ext.eq_ignore_ascii_case(expected_ext))
            && entry.file_type().await.is_ok_and(|ft| ft.is_file())
        {
            return Some(path);
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use std::fs;

    use tempfile::tempdir;

    use super::*;

    #[test]
    fn renders_fast_json_conf_with_timeline_arrays_and_memory_limit() {
        let conf = render_conf(&EiConfMode::FastJson {
            out_dir: PathBuf::from("/tmp/ei_out"),
            memory_limit_mb: 2048,
        });

        assert!(conf.contains("SaveOutHTML=false\n"));
        assert!(conf.contains("SaveOutJSON=true\n"));
        assert!(conf.contains("RawTimelineArrays=true\n"));
        assert!(conf.contains("ParsePhases=true\n"));
        assert!(conf.contains("ParseCombatReplay=false\n"));
        assert!(conf.contains("ComputeDamageModifiers=false\n"));
        assert!(conf.contains("UploadToDPSReports=false\n"));
        assert!(conf.contains("UploadToWingman=false\n"));
        assert!(conf.contains("OutLocation=/tmp/ei_out\n"));
        assert!(conf.contains("MemoryLimit=2048\n"));
    }

    #[test]
    fn renders_local_html_conf_respecting_combat_replay_and_external_scripts() {
        let conf_ext = render_conf(&EiConfMode::LocalHtml {
            out_dir: PathBuf::from("/tmp/ei_html"),
            parse_combat_replay: true,
            external_scripts_dir: Some(PathBuf::from("/tmp/ei_scripts")),
            memory_limit_mb: 1024,
        });

        assert!(conf_ext.contains("SaveOutHTML=true\n"));
        assert!(conf_ext.contains("SaveOutJSON=false\n"));
        assert!(conf_ext.contains("ParseCombatReplay=true\n"));
        assert!(conf_ext.contains("OutLocation=/tmp/ei_html\n"));
        assert!(conf_ext.contains("HtmlExternalScripts=true\n"));
        assert!(conf_ext.contains("HtmlExternalScriptsPath=/tmp/ei_scripts\n"));
        assert!(conf_ext.contains("HtmlExternalScriptsCdn=./scripts\n"));
        assert!(conf_ext.contains("MemoryLimit=1024\n"));

        let conf_embedded = render_conf(&EiConfMode::LocalHtml {
            out_dir: PathBuf::from("/tmp/ei_html"),
            parse_combat_replay: false,
            external_scripts_dir: None,
            memory_limit_mb: 1024,
        });
        assert!(conf_embedded.contains("ParseCombatReplay=false\n"));
        assert!(conf_embedded.contains("HtmlExternalScripts=false\n"));
        assert!(!conf_embedded.contains("HtmlExternalScriptsPath="));
        assert!(!conf_embedded.contains("HtmlExternalScriptsCdn="));
    }

    #[test]
    fn parses_processed_stdout_json_for_success_and_failure() {
        let ok_stdout = concat!(
            "GW2EICLI 3.34.1.0\n",
            "Processed - {\"fileName\":\"a.zevtc\",\"parsed\":true,\"reason\":\"NotApplicable\",",
            "\"status\":\"OK\",\"generatedFiles\":[\"/tmp/out/a.json\"],\"elapsed\":1420}\n"
        );
        let ok = parse_processed_line(ok_stdout).unwrap();
        assert!(ok.parsed);
        assert_eq!(ok.elapsed, 1420);
        assert_eq!(ok.generated_files, vec!["/tmp/out/a.json"]);

        let err_stdout = "Processed - {\"fileName\":\"bad.zevtc\",\"parsed\":false,\"reason\":\"FileContent\",\"status\":\"Too short\",\"generatedFiles\":[],\"elapsed\":15}\n";
        let err = parse_processed_line(err_stdout).unwrap();
        assert!(!err.parsed);
        assert_eq!(err.reason, "FileContent");
        assert_eq!(err.status, "Too short");

        let wm_stdout = concat!(
            "Processed - {\"fileName\":\"wm.zevtc\",\"parsed\":true,\"reason\":\"NotApplicable\",",
            "\"status\":\"OK\",\"generatedFiles\":[],\"wingmanUploadTentative\":true,",
            "\"wingmanUploadFailed\":false,\"wingmanUploadRefused\":true,\"elapsed\":3210}\n"
        );
        let wm = parse_processed_line(wm_stdout).unwrap();
        assert!(wm.parsed);
        assert!(wm.wingman_upload_tentative);
        assert!(!wm.wingman_upload_failed);
        assert!(wm.wingman_upload_refused);
    }

    #[test]
    fn renders_wingman_upload_conf_with_required_flags() {
        let conf = render_conf(&EiConfMode::WingmanUpload {
            out_dir: PathBuf::from("/tmp/ei_wm"),
            memory_limit_mb: 2048,
        });
        assert!(conf.contains("SaveOutHTML=false\n"));
        assert!(conf.contains("SaveOutJSON=false\n"));
        assert!(conf.contains("ParsePhases=true\n"));
        assert!(conf.contains("ParseCombatReplay=true\n"));
        assert!(conf.contains("ComputeDamageModifiers=true\n"));
        assert!(conf.contains("Anonymous=false\n"));
        assert!(conf.contains("DetailledWvW=false\n"));
        assert!(conf.contains("UploadToDPSReports=false\n"));
        assert!(conf.contains("UploadToWingman=true\n"));
        assert!(conf.contains("MemoryLimit=2048\n"));
        assert!(conf.contains("OutLocation=/tmp/ei_wm\n"));
    }

    #[test]
    fn raw_json_output_cleans_up_temp_dir_on_drop() {
        let dir = tempdir().unwrap();
        let temp_sub = dir.path().join("run-temp");
        fs::create_dir_all(&temp_sub).unwrap();
        let json_path = temp_sub.join("report.json");
        fs::write(&json_path, b"{}").unwrap();

        {
            let _out = RawJsonOutput::from_temp_dir(
                json_path.clone(),
                100,
                "OK".to_owned(),
                temp_sub.clone(),
            );
            assert!(temp_sub.exists());
        }

        assert!(!temp_sub.exists());
    }
}
