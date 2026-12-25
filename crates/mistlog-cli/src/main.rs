#![allow(clippy::print_stdout, clippy::print_stderr)]

use std::env;
use std::path::PathBuf;

use anyhow::Result;
use mistlog_core::constants::ADDON_NAME;
use mistlog_core::{
    AppConfig, EiManager, EiRunner, EiRuntimeStatus, LogParser, resolve_logs_dir, scan_logs_dir,
};
use tokio_util::sync::CancellationToken;
use tracing_subscriber::EnvFilter;

#[tokio::main]
async fn main() -> Result<()> {
    tracing_subscriber::fmt()
        .with_env_filter(EnvFilter::from_default_env())
        .init();

    let mut args = env::args().skip(1);
    match args.next().as_deref() {
        Some("scan") => run_scan(args.next().map(PathBuf::from))?,
        Some("ei-status") => {
            let ei_dir = args
                .next()
                .map_or_else(|| PathBuf::from("./ei"), PathBuf::from);
            run_ei_status(ei_dir).await?;
        }
        Some("raw-parse") => {
            let ei_dir = PathBuf::from(
                args.next()
                    .ok_or_else(|| anyhow::anyhow!("usage: raw-parse <ei_dir> <log_path>"))?,
            );
            let log_path = PathBuf::from(
                args.next()
                    .ok_or_else(|| anyhow::anyhow!("usage: raw-parse <ei_dir> <log_path>"))?,
            );
            run_raw_parse(ei_dir, log_path).await?;
        }
        Some(other) => {
            anyhow::bail!(
                "unknown command '{other}'. Supported commands: scan [logs_dir], ei-status [ei_dir], raw-parse <ei_dir> <log_path>"
            );
        }
        None => {
            println!("{ADDON_NAME} CLI v{}", env!("CARGO_PKG_VERSION"));
            println!(
                "Commands: scan [logs_dir] | ei-status [ei_dir] | raw-parse <ei_dir> <log_path>"
            );
        }
    }

    Ok(())
}

fn run_scan(custom_dir: Option<PathBuf>) -> Result<()> {
    let config = AppConfig {
        custom_logs_dir: custom_dir,
        ..AppConfig::default()
    };
    let resolved = resolve_logs_dir(&config, None)?;
    println!(
        "Logs directory ({:?}): {}",
        resolved.source,
        resolved.path.display()
    );

    let entries = scan_logs_dir(&resolved.path)?;
    println!("Found {} combat log(s):", entries.len());
    for entry in entries.iter().take(20) {
        let ts = entry
            .timestamp
            .map_or_else(|| "unknown-time".to_owned(), |t| t.to_string());
        let boss = entry.boss_folder.as_deref().unwrap_or("<root>");
        let auto = if entry.eligible_for_auto_parse(config.max_auto_parse_mb) {
            "auto"
        } else {
            "manual-only"
        };
        println!(
            "  [{ts}] {boss} | {} bytes | {auto} | {}",
            entry.size_bytes,
            entry.path.display()
        );
    }
    Ok(())
}

async fn run_ei_status(ei_dir: PathBuf) -> Result<()> {
    let mgr = EiManager::new(ei_dir)?;
    match mgr.probe_health(&AppConfig::default()).await {
        EiRuntimeStatus::Ready {
            executable,
            version,
        } => {
            println!(
                "GW2EICLI Ready: {} (version: {})",
                executable.display(),
                version.as_deref().unwrap_or("unknown")
            );
        }
        EiRuntimeStatus::NotInstalled => {
            println!("GW2EICLI NotInstalled at {}", mgr.ei_dir().display());
        }
        EiRuntimeStatus::DotNetMissing {
            details,
            install_hint,
        } => {
            println!("GW2EICLI DotNetMissing: {details}\nHint: {install_hint}");
        }
    }
    Ok(())
}

async fn run_raw_parse(ei_dir: PathBuf, log_path: PathBuf) -> Result<()> {
    let mgr = EiManager::new(ei_dir)?;
    let cfg = AppConfig::default();
    let executable = mgr
        .resolve_executable(&cfg)
        .ok_or_else(|| anyhow::anyhow!("GW2EICLI not installed at {}", mgr.ei_dir().display()))?;

    let runner = EiRunner::new(
        executable,
        std::env::temp_dir().join("mistlog-cli"),
        cfg.ei_memory_limit_mb,
    );
    let raw = runner
        .parse_to_raw_json(&log_path, CancellationToken::new())
        .await?;
    let size = std::fs::metadata(&raw.json_path)?.len();
    println!(
        "Parsed in {} ms (status: {}, raw JSON: {} bytes, temp file will be removed on exit)",
        raw.elapsed_ms, raw.status, size
    );
    Ok(())
}
