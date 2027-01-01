#![allow(clippy::print_stdout, clippy::print_stderr)]

use std::ffi::OsString;
use std::fs;
use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::time::{Duration, Instant};

use mistlog_core::constants::{DOTNET_WINDOWS_EXE, EI_VERSION_FILE};
use mistlog_core::{
    AppConfig, BatchItemOutput, DotNetActiveSource, DotNetInstallMode, DotNetManager,
    DotNetRuntimeStatus, EiInstallMode, EiManager, EiRunner, EiRuntimeStatus, LogParser,
    MistLogError, WingmanEiOutcome,
};
use serde::{Deserialize, Serialize};
use serde_json::json;
use tempfile::tempdir;
use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;

type TestResult = std::result::Result<(), Box<dyn std::error::Error>>;

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
enum FakeMode {
    Version {
        stdout: String,
        stderr: String,
        exit_code: u8,
    },
    FastJsonSuccess,
    ProcessedLine {
        file_name: String,
        parsed: bool,
        reason: String,
        status: String,
        elapsed: u64,
    },
    Hang {
        ready_file: Option<PathBuf>,
        sleep_secs: u64,
    },
    LocalHtmlSuccess,
    WingmanUpload {
        tentative: bool,
        failed: bool,
        refused: bool,
        status: String,
    },
    BatchStream {
        hang_after_first: bool,
    },
    CheckDotNetEnv {
        expect_set: bool,
    },
}

fn mode_file_for_exe(exe_path: &Path) -> PathBuf {
    let mut raw: OsString = exe_path.as_os_str().to_os_string();
    raw.push(".mode.json");
    PathBuf::from(raw)
}

fn stage_fake_cli(
    dir: &Path,
    file_name: &str,
    mode: &FakeMode,
) -> std::result::Result<PathBuf, Box<dyn std::error::Error>> {
    let current = std::env::current_exe()?;
    let dest = dir.join(file_name);
    fs::copy(&current, &dest)?;
    let mode_path = mode_file_for_exe(&dest);
    let payload = serde_json::to_vec(mode)?;
    fs::write(&mode_path, payload)?;
    Ok(dest)
}

fn ensure(condition: bool, message: impl Into<String>) -> TestResult {
    if condition {
        Ok(())
    } else {
        Err(message.into().into())
    }
}

fn ensure_eq<T: PartialEq + std::fmt::Debug>(left: &T, right: &T, label: &str) -> TestResult {
    if left == right {
        Ok(())
    } else {
        Err(format!("{label}: left={left:?} != right={right:?}").into())
    }
}

fn conf_value(conf_text: &str, key: &str) -> Option<String> {
    let prefix = format!("{key}=");
    conf_text
        .lines()
        .map(|line| line.trim_end_matches('\r'))
        .find_map(|line| line.strip_prefix(&prefix).map(ToOwned::to_owned))
}

fn read_conf_from_args(args: &[String]) -> std::result::Result<String, String> {
    let mut idx = 0usize;
    while let Some(arg) = args.get(idx) {
        if arg == "-c" {
            let Some(path) = args.get(idx + 1) else {
                return Err("missing config path after -c".to_owned());
            };
            return fs::read_to_string(path).map_err(|err| format!("read {path}: {err}"));
        }
        idx += 1;
    }
    Err("missing -c flag".to_owned())
}

fn emit_processed(
    file_name: &str,
    parsed: bool,
    reason: &str,
    status: &str,
    generated_files: &[PathBuf],
    elapsed: u64,
) -> std::result::Result<(), String> {
    let files: Vec<String> = generated_files
        .iter()
        .map(|p| p.display().to_string())
        .collect();
    let payload = json!({
        "fileName": file_name,
        "parsed": parsed,
        "reason": reason,
        "status": status,
        "generatedFiles": files,
        "elapsed": elapsed,
    });
    println!("Processed - {payload}");
    std::io::stdout()
        .flush()
        .map_err(|err| format!("stdout flush failed: {err}"))
}

fn read_out_dir_from_args(args: &[String]) -> std::result::Result<(String, PathBuf), ExitCode> {
    let conf = match read_conf_from_args(args) {
        Ok(text) => text,
        Err(msg) => {
            eprintln!("{msg}");
            return Err(ExitCode::from(2));
        }
    };
    let Some(out_dir) = conf_value(&conf, "OutLocation") else {
        eprintln!("missing OutLocation");
        return Err(ExitCode::from(3));
    };
    Ok((conf, PathBuf::from(out_dir)))
}

fn fake_fast_json(args: &[String]) -> ExitCode {
    let (_, out_root) = match read_out_dir_from_args(args) {
        Ok(val) => val,
        Err(code) => return code,
    };
    let out_file = out_root.join("report.json");
    if let Err(err) = fs::write(&out_file, r#"{"fightName":"Dhuum"}"#) {
        eprintln!("write report.json: {err}");
        return ExitCode::from(4);
    }
    let file_arg = args.last().map_or("sample.zevtc", String::as_str);
    if let Err(msg) = emit_processed(file_arg, true, "NotApplicable", "OK", &[out_file], 42) {
        eprintln!("{msg}");
        return ExitCode::from(5);
    }
    ExitCode::SUCCESS
}

fn fake_local_html(args: &[String]) -> ExitCode {
    let (conf, out_root) = match read_out_dir_from_args(args) {
        Ok(val) => val,
        Err(code) => return code,
    };
    let scripts = conf_value(&conf, "HtmlExternalScriptsPath").unwrap_or_default();
    if scripts.is_empty() {
        return ExitCode::from(11);
    }
    let out_file = out_root.join("fresh.html");
    if let Err(err) = fs::write(&out_file, b"<html>fresh</html>") {
        eprintln!("write fresh.html: {err}");
        return ExitCode::from(12);
    }
    if let Err(msg) = emit_processed("sample.zevtc", true, "NotApplicable", "OK", &[], 12) {
        eprintln!("{msg}");
        return ExitCode::from(5);
    }
    ExitCode::SUCCESS
}

fn fake_batch_stream(args: &[String], hang_after_first: bool) -> ExitCode {
    let (_, out_root) = match read_out_dir_from_args(args) {
        Ok(val) => val,
        Err(code) => return code,
    };
    let a_file = out_root.join("a.json");
    if let Err(err) = fs::write(&a_file, r#"{"ok":"a"}"#) {
        eprintln!("write a.json: {err}");
        return ExitCode::from(4);
    }
    if let Err(msg) = emit_processed("a.zevtc", true, "NotApplicable", "OK", &[a_file], 10) {
        eprintln!("{msg}");
        return ExitCode::from(5);
    }
    if hang_after_first {
        std::thread::sleep(Duration::from_secs(30));
        return ExitCode::SUCCESS;
    }
    if let Err(msg) = emit_processed("b.zevtc", false, "FileContent", "Too short", &[], 5) {
        eprintln!("{msg}");
        return ExitCode::from(5);
    }
    let c_file = out_root.join("c.json");
    if let Err(err) = fs::write(&c_file, r#"{"ok":"c"}"#) {
        eprintln!("write c.json: {err}");
        return ExitCode::from(4);
    }
    if let Err(msg) = emit_processed("c.zevtc", true, "NotApplicable", "OK", &[c_file], 15) {
        eprintln!("{msg}");
        return ExitCode::from(5);
    }
    ExitCode::SUCCESS
}

fn run_fake_cli(mode: FakeMode) -> ExitCode {
    let args: Vec<String> = std::env::args().collect();
    match mode {
        FakeMode::Version {
            stdout,
            stderr,
            exit_code,
        } => {
            if !stdout.is_empty() {
                print!("{stdout}");
                let _ = std::io::stdout().flush();
            }
            if !stderr.is_empty() {
                eprint!("{stderr}");
                let _ = std::io::stderr().flush();
            }
            ExitCode::from(exit_code)
        }
        FakeMode::FastJsonSuccess => fake_fast_json(&args),
        FakeMode::ProcessedLine {
            file_name,
            parsed,
            reason,
            status,
            elapsed,
        } => {
            if let Err(msg) = emit_processed(&file_name, parsed, &reason, &status, &[], elapsed) {
                eprintln!("{msg}");
                return ExitCode::from(5);
            }
            ExitCode::SUCCESS
        }
        FakeMode::Hang {
            ready_file,
            sleep_secs,
        } => {
            if let Some(path) = ready_file
                && let Err(err) = fs::write(&path, b"ready")
            {
                eprintln!("write ready file: {err}");
                return ExitCode::from(6);
            }
            std::thread::sleep(Duration::from_secs(sleep_secs));
            ExitCode::SUCCESS
        }
        FakeMode::LocalHtmlSuccess => fake_local_html(&args),
        FakeMode::WingmanUpload {
            tentative,
            failed,
            refused,
            status,
        } => fake_wingman_upload(&args, tentative, failed, refused, &status),
        FakeMode::BatchStream { hang_after_first } => fake_batch_stream(&args, hang_after_first),
        FakeMode::CheckDotNetEnv { expect_set } => {
            let root = std::env::var("DOTNET_ROOT").ok();
            let root_x64 = std::env::var("DOTNET_ROOT_X64").ok();
            let lookup = std::env::var("DOTNET_MULTILEVEL_LOOKUP").ok();
            if expect_set {
                if root.as_deref().is_none_or(str::is_empty)
                    || root_x64.as_deref() != root.as_deref()
                    || lookup.as_deref() != Some("0")
                {
                    eprintln!(
                        "missing expected DOTNET_ROOT={root:?} DOTNET_ROOT_X64={root_x64:?} lookup={lookup:?}"
                    );
                    return ExitCode::from(21);
                }
            } else if root.is_some() || root_x64.is_some() || lookup.is_some() {
                eprintln!(
                    "unexpected DOTNET_ROOT={root:?} DOTNET_ROOT_X64={root_x64:?} lookup={lookup:?}"
                );
                return ExitCode::from(22);
            }
            fake_fast_json(&args)
        }
    }
}

fn fake_wingman_upload(
    args: &[String],
    tentative: bool,
    failed: bool,
    refused: bool,
    status: &str,
) -> ExitCode {
    let (conf, _out_root) = match read_out_dir_from_args(args) {
        Ok(val) => val,
        Err(code) => return code,
    };
    if conf_value(&conf, "UploadToWingman").as_deref() != Some("true")
        || conf_value(&conf, "UploadToDPSReports").as_deref() != Some("false")
        || conf_value(&conf, "SaveOutHTML").as_deref() != Some("false")
        || conf_value(&conf, "SaveOutJSON").as_deref() != Some("false")
        || conf_value(&conf, "ParseCombatReplay").as_deref() != Some("true")
        || conf_value(&conf, "ComputeDamageModifiers").as_deref() != Some("true")
        || conf_value(&conf, "Anonymous").as_deref() != Some("false")
    {
        eprintln!("unexpected wingman.conf flags");
        return ExitCode::from(14);
    }
    let payload = json!({
        "fileName": "sample.zevtc",
        "parsed": true,
        "reason": "NotApplicable",
        "status": status,
        "generatedFiles": [],
        "wingmanUploadTentative": tentative,
        "wingmanUploadFailed": failed,
        "wingmanUploadRefused": refused,
        "elapsed": 120,
    });
    println!("Processed - {payload}");
    if let Err(err) = std::io::stdout().flush() {
        eprintln!("stdout flush failed: {err}");
        return ExitCode::from(5);
    }
    ExitCode::SUCCESS
}

async fn test_wingman_upload_outcomes() -> TestResult {
    let dir = tempdir()?;
    let log_path = dir.path().join("sample.zevtc");
    fs::write(&log_path, b"EVTC")?;
    let work_root = dir.path().join("work");

    let cases = [
        (
            "wm-ok.exe",
            true,
            false,
            false,
            "OK",
            WingmanEiOutcome::Uploaded,
        ),
        (
            "wm-refused.exe",
            true,
            false,
            true,
            "Refused",
            WingmanEiOutcome::Refused,
        ),
        (
            "wm-failed.exe",
            true,
            true,
            false,
            "Server 500",
            WingmanEiOutcome::Failed("Server 500".to_owned()),
        ),
    ];

    for (exe_name, tentative, failed, refused, status, expected) in cases {
        let bin = stage_fake_cli(
            dir.path(),
            exe_name,
            &FakeMode::WingmanUpload {
                tentative,
                failed,
                refused,
                status: status.to_owned(),
            },
        )?;
        let runner = EiRunner::new(bin, work_root.clone(), 512)
            .with_timeouts(Duration::from_secs(5), Duration::from_secs(5));
        let outcome = runner
            .upload_to_wingman(&log_path, CancellationToken::new())
            .await?;
        ensure_eq(&outcome, &expected, exe_name)?;
    }

    let no_attempt_bin = stage_fake_cli(
        dir.path(),
        "wm-untentative.exe",
        &FakeMode::WingmanUpload {
            tentative: false,
            failed: false,
            refused: false,
            status: "OK".to_owned(),
        },
    )?;
    let no_attempt_runner = EiRunner::new(no_attempt_bin, work_root.clone(), 512)
        .with_timeouts(Duration::from_secs(5), Duration::from_secs(5));
    let untentative = no_attempt_runner
        .upload_to_wingman(&log_path, CancellationToken::new())
        .await?;
    ensure(
        matches!(untentative, WingmanEiOutcome::Failed(_)),
        "untentative Wingman run must not report Uploaded",
    )?;

    let unparsed_bin = stage_fake_cli(
        dir.path(),
        "wm-unparsed.exe",
        &FakeMode::ProcessedLine {
            file_name: "sample.zevtc".to_owned(),
            parsed: false,
            reason: "TooShort".to_owned(),
            status: "Fight too short".to_owned(),
            elapsed: 4,
        },
    )?;
    let unparsed_runner = EiRunner::new(unparsed_bin, work_root.clone(), 512)
        .with_timeouts(Duration::from_secs(5), Duration::from_secs(5));
    let err = unparsed_runner
        .upload_to_wingman(&log_path, CancellationToken::new())
        .await;
    ensure(
        matches!(err, Err(MistLogError::EiProcessFailed { ref reason, .. }) if reason == "TooShort"),
        "parsed=false must surface EiProcessFailed",
    )?;

    ensure(
        !work_root.exists() || fs::read_dir(&work_root)?.next().is_none(),
        "wingman temp work dir should be cleaned up",
    )?;
    Ok(())
}

#[allow(clippy::too_many_lines)]
async fn test_probe_health() -> TestResult {
    let dir = tempdir()?;
    let ei_dir = dir.path().join("ei");
    fs::create_dir_all(&ei_dir)?;
    let mgr = EiManager::new(ei_dir.clone())?;

    ensure_eq(
        &mgr.probe_health(&AppConfig::default(), None).await,
        &EiRuntimeStatus::NotInstalled,
        "not installed",
    )?;

    // Ready via stdout `v*` line.
    let v_bin = stage_fake_cli(
        dir.path(),
        "v-ei.exe",
        &FakeMode::Version {
            stdout: "v3.35.0.0\n".to_owned(),
            stderr: String::new(),
            exit_code: 0,
        },
    )?;
    let v_cfg = AppConfig {
        ei_mode: EiInstallMode::Manual,
        custom_ei_path: Some(v_bin.clone()),
        ..AppConfig::default()
    };
    ensure_eq(
        &mgr.probe_health(&v_cfg, None).await,
        &EiRuntimeStatus::Ready {
            executable: v_bin,
            version: Some("v3.35.0.0".to_owned()),
            source: EiInstallMode::Manual,
        },
        "ready stdout version",
    )?;

    // Ready via managed version.txt fallback when stdout has no `v*` line.
    fs::write(ei_dir.join(EI_VERSION_FILE), "v3.34.1.0\n")?;
    let managed_bin = stage_fake_cli(
        &ei_dir,
        mistlog_core::constants::EI_WINDOWS_EXE,
        &FakeMode::Version {
            stdout: "GW2EICLI ready\n".to_owned(),
            stderr: String::new(),
            exit_code: 0,
        },
    )?;
    let ok_cfg = AppConfig {
        ei_mode: EiInstallMode::Managed,
        ..AppConfig::default()
    };
    ensure_eq(
        &mgr.probe_health(&ok_cfg, None).await,
        &EiRuntimeStatus::Ready {
            executable: managed_bin,
            version: Some("v3.34.1.0".to_owned()),
            source: EiInstallMode::Managed,
        },
        "ready version.txt fallback",
    )?;

    // Non-zero hostfxr error -> DotNetMissing.
    let dotnet_bin = stage_fake_cli(
        dir.path(),
        "missing-dotnet.exe",
        &FakeMode::Version {
            stdout: String::new(),
            stderr: "Failed to load hostfxr for .NET 10.0\n".to_owned(),
            exit_code: 150,
        },
    )?;
    let dotnet_cfg = AppConfig {
        ei_mode: EiInstallMode::Manual,
        custom_ei_path: Some(dotnet_bin),
        ..AppConfig::default()
    };
    let dotnet_status = mgr.probe_health(&dotnet_cfg, None).await;
    ensure(
        matches!(
            dotnet_status,
            EiRuntimeStatus::DotNetMissing { ref details, .. } if details.contains("hostfxr")
        ),
        format!("expected DotNetMissing with hostfxr, got {dotnet_status:?}"),
    )?;

    // Non-.NET failure -> LaunchFailed.
    let crash_bin = stage_fake_cli(
        dir.path(),
        "crash-ei.exe",
        &FakeMode::Version {
            stdout: String::new(),
            stderr: "corrupt binary\n".to_owned(),
            exit_code: 42,
        },
    )?;
    let crash_cfg = AppConfig {
        ei_mode: EiInstallMode::Manual,
        custom_ei_path: Some(crash_bin),
        ..AppConfig::default()
    };
    let crash_status = mgr.probe_health(&crash_cfg, None).await;
    ensure(
        matches!(
            crash_status,
            EiRuntimeStatus::LaunchFailed { ref details } if details.contains("corrupt binary")
        ),
        format!("expected LaunchFailed with corrupt binary, got {crash_status:?}"),
    )?;

    Ok(())
}

async fn test_runner_executes_fake_cli_and_cleans_temp_json() -> TestResult {
    let dir = tempdir()?;
    let fake_cli = stage_fake_cli(dir.path(), "fake-ei.exe", &FakeMode::FastJsonSuccess)?;
    let log_file = dir.path().join("sample.zevtc");
    fs::write(&log_file, b"stub")?;

    let runner = EiRunner::new(fake_cli, dir.path().join("work"), 2048);
    let raw = runner
        .parse_to_raw_json(&log_file, CancellationToken::new())
        .await?;

    ensure_eq(&raw.elapsed_ms, &42, "elapsed_ms")?;
    ensure_eq(&raw.status, &"OK".to_owned(), "status")?;
    let json = fs::read_to_string(&raw.json_path)?;
    ensure(
        json.contains("Dhuum"),
        format!("expected Dhuum in json: {json}"),
    )?;
    let json_path = raw.json_path.clone();
    drop(raw);
    ensure(!json_path.exists(), "temp json should be deleted on drop")?;
    Ok(())
}

async fn test_runner_maps_parsed_false_and_missing_output() -> TestResult {
    let dir = tempdir()?;
    let work_dir = dir.path().join("work");
    let log_file = dir.path().join("bad.zevtc");
    fs::write(&log_file, b"stub")?;

    let fail_cli = stage_fake_cli(
        dir.path(),
        "fail-ei.exe",
        &FakeMode::ProcessedLine {
            file_name: "bad.zevtc".to_owned(),
            parsed: false,
            reason: "FileContent".to_owned(),
            status: "Too short".to_owned(),
            elapsed: 5,
        },
    )?;
    let runner = EiRunner::new(fail_cli, work_dir.clone(), 2048);
    let Err(err) = runner
        .parse_to_raw_json(&log_file, CancellationToken::new())
        .await
    else {
        return Err("expected EiProcessFailed".into());
    };
    ensure(
        matches!(
            err,
            MistLogError::EiProcessFailed {
                ref reason,
                ref stderr,
                ..
            } if reason == "FileContent" && stderr == "Too short"
        ),
        format!("unexpected error for parsed=false: {err:?}"),
    )?;
    ensure_eq(&fs::read_dir(&work_dir)?.count(), &0, "work_dir after fail")?;

    let empty_cli = stage_fake_cli(
        dir.path(),
        "empty-ei.exe",
        &FakeMode::ProcessedLine {
            file_name: "bad.zevtc".to_owned(),
            parsed: true,
            reason: "NotApplicable".to_owned(),
            status: "OK".to_owned(),
            elapsed: 5,
        },
    )?;
    let runner2 = EiRunner::new(empty_cli, work_dir.clone(), 2048);
    let Err(err2) = runner2
        .parse_to_raw_json(&log_file, CancellationToken::new())
        .await
    else {
        return Err("expected EiOutputMissing".into());
    };
    ensure(
        matches!(err2, MistLogError::EiOutputMissing(_)),
        format!("unexpected error for missing output: {err2:?}"),
    )?;
    ensure_eq(
        &fs::read_dir(&work_dir)?.count(),
        &0,
        "work_dir after empty",
    )?;
    Ok(())
}

async fn test_runner_cancels_in_flight_subprocess() -> TestResult {
    let dir = tempdir()?;
    let ready_file = dir.path().join("ready");
    let slow_cli = stage_fake_cli(
        dir.path(),
        "slow-ei.exe",
        &FakeMode::Hang {
            ready_file: Some(ready_file.clone()),
            sleep_secs: 30,
        },
    )?;
    let log_file = dir.path().join("sample.zevtc");
    fs::write(&log_file, b"stub")?;

    let work_dir = dir.path().join("work");
    let runner = EiRunner::new(slow_cli, work_dir.clone(), 2048);
    let token = CancellationToken::new();
    let cancel_clone = token.clone();
    tokio::spawn(async move {
        let deadline = Instant::now() + Duration::from_secs(10);
        while !ready_file.exists() && Instant::now() < deadline {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        cancel_clone.cancel();
    });

    let Err(err) = runner.parse_to_raw_json(&log_file, token).await else {
        return Err("expected Cancelled".into());
    };
    ensure(
        matches!(err, MistLogError::Cancelled),
        format!("unexpected cancel error: {err:?}"),
    )?;
    ensure_eq(
        &fs::read_dir(&work_dir)?.count(),
        &0,
        "work_dir after cancel",
    )?;
    Ok(())
}

async fn test_generate_local_html_isolates_output_and_cleans_up() -> TestResult {
    let dir = tempdir()?;
    let out_dir = dir.path().join("html_out");
    let scripts_dir = dir.path().join("html_scripts");
    let work_dir = dir.path().join("work");
    let log_file = dir.path().join("sample.zevtc");
    fs::create_dir_all(&out_dir)?;
    fs::write(&log_file, b"stub")?;
    fs::write(out_dir.join("stale.html"), b"<html>stale</html>")?;

    let fake_cli = stage_fake_cli(dir.path(), "fake-html-ei.exe", &FakeMode::LocalHtmlSuccess)?;
    let runner = EiRunner::new(fake_cli, work_dir.clone(), 2048);
    let generated = runner
        .generate_local_html(
            &log_file,
            &out_dir,
            true,
            Some(&scripts_dir),
            CancellationToken::new(),
        )
        .await?;

    ensure_eq(&generated, &out_dir.join("fresh.html"), "generated path")?;
    ensure_eq(
        &fs::read_to_string(&generated)?,
        &"<html>fresh</html>".to_owned(),
        "generated html body",
    )?;
    ensure(scripts_dir.is_dir(), "scripts_dir should be created")?;
    ensure_eq(&fs::read_dir(&work_dir)?.count(), &0, "work_dir after html")?;

    let fail_cli = stage_fake_cli(
        dir.path(),
        "fail-html-ei.exe",
        &FakeMode::Version {
            stdout: String::new(),
            stderr: "boom\n".to_owned(),
            exit_code: 7,
        },
    )?;
    let fail_runner = EiRunner::new(fail_cli, work_dir.clone(), 2048);
    let Err(err) = fail_runner
        .generate_local_html(&log_file, &out_dir, false, None, CancellationToken::new())
        .await
    else {
        return Err("expected EiProcessFailed for html failure".into());
    };
    ensure(
        matches!(err, MistLogError::EiProcessFailed { .. }),
        format!("unexpected html failure error: {err:?}"),
    )?;
    ensure_eq(
        &fs::read_dir(&work_dir)?.count(),
        &0,
        "work_dir after html fail",
    )?;
    Ok(())
}

async fn test_runner_times_out_stalled_subprocess() -> TestResult {
    let dir = tempdir()?;
    let work_dir = dir.path().join("work");
    let log_file = dir.path().join("stalled.zevtc");
    fs::write(&log_file, b"stub")?;

    let stalled_cli = stage_fake_cli(
        dir.path(),
        "stalled-ei.exe",
        &FakeMode::Hang {
            ready_file: None,
            sleep_secs: 30,
        },
    )?;
    let runner = EiRunner::new(stalled_cli, work_dir.clone(), 2048)
        .with_timeouts(Duration::from_millis(500), Duration::from_millis(500));
    let Err(err) = runner
        .parse_to_raw_json(&log_file, CancellationToken::new())
        .await
    else {
        return Err("expected Timeout".into());
    };
    ensure(
        matches!(
            err,
            MistLogError::EiProcessFailed { ref reason, .. } if reason == "Timeout"
        ),
        format!("unexpected timeout error: {err:?}"),
    )?;
    ensure_eq(
        &fs::read_dir(&work_dir)?.count(),
        &0,
        "work_dir after timeout",
    )?;
    Ok(())
}

async fn test_runner_batch_streams_multiple_logs() -> TestResult {
    let dir = tempdir()?;
    let work_dir = dir.path().join("work");
    let log_a = dir.path().join("a.zevtc");
    let log_b = dir.path().join("b.zevtc");
    let log_c = dir.path().join("c.zevtc");
    fs::write(&log_a, b"a")?;
    fs::write(&log_b, b"b")?;
    fs::write(&log_c, b"c")?;

    let fake_cli = stage_fake_cli(
        dir.path(),
        "batch-ei.exe",
        &FakeMode::BatchStream {
            hang_after_first: false,
        },
    )?;
    let runner = EiRunner::new(fake_cli, work_dir.clone(), 2048);
    let (tx, mut rx) = mpsc::unbounded_channel();
    let paths = vec![log_a, log_b, log_c];
    runner
        .parse_batch_to_raw_json(&paths, tx, CancellationToken::new())
        .await?;

    let mut received = Vec::new();
    while let Ok(item) = rx.try_recv() {
        received.push(item);
    }
    ensure_eq(&received.len(), &3, "batch item count")?;

    let Some(first) = received.first() else {
        return Err("missing batch item 0".into());
    };
    ensure_eq(&first.log_index, &0, "batch item 0 index")?;
    let a_file = first
        .result
        .as_ref()
        .map_err(|err| format!("batch item 0 failed: {err}"))?;
    ensure_eq(
        &fs::read_to_string(&a_file.json_path)?,
        &r#"{"ok":"a"}"#.to_owned(),
        "batch item 0 json",
    )?;

    let Some(second) = received.get(1) else {
        return Err("missing batch item 1".into());
    };
    ensure_eq(&second.log_index, &1, "batch item 1 index")?;
    ensure(
        matches!(
            second.result,
            Err(MistLogError::EiProcessFailed { ref reason, .. }) if reason == "FileContent"
        ),
        format!("unexpected batch item 1 result: {:?}", second.result),
    )?;

    let Some(third) = received.get(2) else {
        return Err("missing batch item 2".into());
    };
    ensure_eq(&third.log_index, &2, "batch item 2 index")?;
    let c_file = third
        .result
        .as_ref()
        .map_err(|err| format!("batch item 2 failed: {err}"))?;
    ensure_eq(
        &fs::read_to_string(&c_file.json_path)?,
        &r#"{"ok":"c"}"#.to_owned(),
        "batch item 2 json",
    )?;

    drop(received);
    ensure_eq(
        &fs::read_dir(&work_dir)?.count(),
        &0,
        "work_dir after batch drop",
    )?;
    Ok(())
}

async fn test_runner_batch_respects_cancellation_mid_stream() -> TestResult {
    let dir = tempdir()?;
    let work_dir = dir.path().join("work");
    let log_a = dir.path().join("a.zevtc");
    let log_b = dir.path().join("b.zevtc");
    fs::write(&log_a, b"a")?;
    fs::write(&log_b, b"b")?;

    let fake_cli = stage_fake_cli(
        dir.path(),
        "batch-hang-ei.exe",
        &FakeMode::BatchStream {
            hang_after_first: true,
        },
    )?;
    let runner = EiRunner::new(fake_cli, work_dir.clone(), 2048);
    let token = CancellationToken::new();
    let cancel_clone = token.clone();
    let (tx, mut rx) = mpsc::unbounded_channel::<BatchItemOutput>();
    tokio::spawn(async move {
        if let Some(first) = rx.recv().await
            && first.log_index == 0
        {
            drop(first);
            cancel_clone.cancel();
        }
    });

    let Err(err) = runner
        .parse_batch_to_raw_json(&[log_a, log_b], tx, token)
        .await
    else {
        return Err("expected Cancelled".into());
    };
    ensure(
        matches!(err, MistLogError::Cancelled),
        format!("unexpected batch cancel error: {err:?}"),
    )?;
    ensure_eq(
        &fs::read_dir(&work_dir)?.count(),
        &0,
        "work_dir after batch cancel",
    )?;
    Ok(())
}

async fn test_runner_forwards_dotnet_root_env_only_when_set() -> TestResult {
    let dir = tempdir()?;
    let log_file = dir.path().join("sample.zevtc");
    fs::write(&log_file, b"EVTC")?;
    let work_dir = dir.path().join("work");
    let fake_root = dir.path().join("dotnet");

    let set_cli = stage_fake_cli(
        dir.path(),
        "env-set.exe",
        &FakeMode::CheckDotNetEnv { expect_set: true },
    )?;
    let set_runner =
        EiRunner::new(set_cli, work_dir.clone(), 512).with_dotnet_root(Some(fake_root));
    let raw = set_runner
        .parse_to_raw_json(&log_file, CancellationToken::new())
        .await?;
    drop(raw);

    // Clear ambient DOTNET_ROOT only if absent; if present on host, skip negative assertion.
    if std::env::var_os("DOTNET_ROOT").is_none()
        && std::env::var_os("DOTNET_ROOT_X64").is_none()
        && std::env::var_os("DOTNET_MULTILEVEL_LOOKUP").is_none()
    {
        let unset_cli = stage_fake_cli(
            dir.path(),
            "env-unset.exe",
            &FakeMode::CheckDotNetEnv { expect_set: false },
        )?;
        let unset_runner = EiRunner::new(unset_cli, work_dir, 512);
        let raw2 = unset_runner
            .parse_to_raw_json(&log_file, CancellationToken::new())
            .await?;
        drop(raw2);
    }

    Ok(())
}

fn stage_fake_dotnet(
    parent: &Path,
    name: &str,
    stdout: &str,
    stderr: &str,
    exit_code: u8,
) -> std::result::Result<PathBuf, Box<dyn std::error::Error>> {
    let dir = parent.join(name);
    fs::create_dir_all(&dir)?;
    let _ = stage_fake_cli(
        &dir,
        DOTNET_WINDOWS_EXE,
        &FakeMode::Version {
            stdout: stdout.to_owned(),
            stderr: stderr.to_owned(),
            exit_code,
        },
    )?;
    Ok(dir)
}

async fn test_dotnet_probe_runtime_managed_and_custom_modes() -> TestResult {
    let dir = tempdir()?;
    let managed_dir = stage_fake_dotnet(
        dir.path(),
        "dotnet",
        "Microsoft.NETCore.App 10.0.16 [C:\\dotnet\\shared\\Microsoft.NETCore.App]\n",
        "",
        0,
    )?;

    let mgr = DotNetManager::new(managed_dir.clone())?;
    let managed_cfg = AppConfig {
        dotnet_mode: DotNetInstallMode::Managed,
        ..AppConfig::default()
    };
    ensure_eq(
        &mgr.probe_runtime(&managed_cfg).await,
        &DotNetRuntimeStatus::Ready {
            source: DotNetActiveSource::Managed,
            version: Some("10.0.16".to_owned()),
            dotnet_root: Some(managed_dir),
        },
        "managed ready probe",
    )?;

    let old_dir = stage_fake_dotnet(
        dir.path(),
        "dotnet-old",
        "Microsoft.NETCore.App 8.0.14 [C:\\old\\shared\\Microsoft.NETCore.App]\n",
        "",
        0,
    )?;
    let old_mgr = DotNetManager::new(old_dir)?;
    ensure(
        matches!(
            old_mgr.probe_runtime(&managed_cfg).await,
            DotNetRuntimeStatus::Missing {
                source: DotNetActiveSource::Managed,
                ..
            }
        ),
        "expected Missing when managed folder lacks .NET 10",
    )?;

    let custom_dir = stage_fake_dotnet(
        dir.path(),
        "custom-dotnet",
        "Microsoft.NETCore.App 10.0.12 [C:\\custom\\shared\\Microsoft.NETCore.App]\n",
        "",
        0,
    )?;
    let custom_cfg = AppConfig {
        dotnet_mode: DotNetInstallMode::Manual,
        custom_dotnet_root: Some(custom_dir.clone()),
        ..AppConfig::default()
    };
    ensure_eq(
        &mgr.probe_runtime(&custom_cfg).await,
        &DotNetRuntimeStatus::Ready {
            source: DotNetActiveSource::ManualCustom,
            version: Some("10.0.12".to_owned()),
            dotnet_root: Some(custom_dir),
        },
        "manual custom ready probe",
    )?;

    let fail_dir = stage_fake_dotnet(dir.path(), "custom-fail", "", "host crashed", 1)?;
    let fail_cfg = AppConfig {
        dotnet_mode: DotNetInstallMode::Manual,
        custom_dotnet_root: Some(fail_dir),
        ..AppConfig::default()
    };
    ensure(
        matches!(
            mgr.probe_runtime(&fail_cfg).await,
            DotNetRuntimeStatus::Missing {
                source: DotNetActiveSource::ManualCustom,
                ..
            }
        ),
        "expected Missing when custom dotnet exits non-zero",
    )?;

    Ok(())
}

async fn run_all_tests() -> bool {
    let cases: [(&str, TestResult); 11] = [
        (
            "probe_health_covers_not_installed_ready_dotnet_missing_and_launch_failed",
            test_probe_health().await,
        ),
        (
            "runner_executes_fake_cli_and_cleans_temp_json",
            test_runner_executes_fake_cli_and_cleans_temp_json().await,
        ),
        (
            "runner_maps_parsed_false_and_missing_output_and_cleans_work_dir",
            test_runner_maps_parsed_false_and_missing_output().await,
        ),
        (
            "runner_cancels_in_flight_subprocess",
            test_runner_cancels_in_flight_subprocess().await,
        ),
        (
            "generate_local_html_isolates_output_creates_scripts_dir_and_cleans_up",
            test_generate_local_html_isolates_output_and_cleans_up().await,
        ),
        (
            "runner_times_out_stalled_subprocess_and_cleans_work_dir",
            test_runner_times_out_stalled_subprocess().await,
        ),
        (
            "runner_batch_streams_multiple_logs_and_cleans_work_dir",
            test_runner_batch_streams_multiple_logs().await,
        ),
        (
            "runner_batch_respects_cancellation_mid_stream_and_cleans_work_dir",
            test_runner_batch_respects_cancellation_mid_stream().await,
        ),
        (
            "wingman_upload_reports_uploaded_refused_and_failed_and_cleans_up",
            test_wingman_upload_outcomes().await,
        ),
        (
            "runner_forwards_dotnet_root_env_only_when_set",
            test_runner_forwards_dotnet_root_env_only_when_set().await,
        ),
        (
            "dotnet_probe_runtime_managed_and_custom_modes",
            test_dotnet_probe_runtime_managed_and_custom_modes().await,
        ),
    ];

    let mut passed = 0usize;
    let mut failed = 0usize;
    for (name, result) in cases {
        match result {
            Ok(()) => {
                println!("test {name} ... ok");
                passed += 1;
            }
            Err(err) => {
                eprintln!("test {name} ... FAILED: {err}");
                failed += 1;
            }
        }
    }
    println!("\nei_subprocess_tests result: {passed} passed; {failed} failed");
    failed == 0
}

fn main() -> ExitCode {
    let exe_path = match std::env::current_exe() {
        Ok(path) => path,
        Err(err) => {
            eprintln!("failed to resolve current_exe: {err}");
            return ExitCode::FAILURE;
        }
    };
    let mode_path = mode_file_for_exe(&exe_path);
    if mode_path.is_file() {
        let bytes = match fs::read(&mode_path) {
            Ok(data) => data,
            Err(err) => {
                eprintln!("failed to read {}: {err}", mode_path.display());
                return ExitCode::FAILURE;
            }
        };
        let mode: FakeMode = match serde_json::from_slice(&bytes) {
            Ok(parsed) => parsed,
            Err(err) => {
                eprintln!("failed to parse {}: {err}", mode_path.display());
                return ExitCode::FAILURE;
            }
        };
        return run_fake_cli(mode);
    }

    let rt = match tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
    {
        Ok(rt) => rt,
        Err(err) => {
            eprintln!("failed to build tokio runtime: {err}");
            return ExitCode::FAILURE;
        }
    };
    if rt.block_on(run_all_tests()) {
        ExitCode::SUCCESS
    } else {
        ExitCode::FAILURE
    }
}
