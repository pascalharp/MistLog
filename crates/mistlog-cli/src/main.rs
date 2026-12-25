#![allow(clippy::print_stdout, clippy::print_stderr)]

use std::env;
use std::path::PathBuf;

use anyhow::Result;
use mistlog_core::constants::ADDON_NAME;
use mistlog_core::{
    AppConfig, CacheKey, EiManager, EiRunner, EiRuntimeStatus, LogEntry, LogFormat, LogParser,
    ReportCache, parse_and_normalize_file, resolve_logs_dir, scan_logs_dir,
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
        Some("normalize") => {
            let json_path =
                PathBuf::from(args.next().ok_or_else(|| {
                    anyhow::anyhow!("usage: normalize <ei_json_path> [cache_dir]")
                })?);
            let cache_dir = args.next().map(PathBuf::from);
            run_normalize(json_path, cache_dir)?;
        }
        Some("inspect") => {
            let cache_dir = PathBuf::from(
                args.next()
                    .ok_or_else(|| anyhow::anyhow!("usage: inspect <cache_dir> <key>"))?,
            );
            let key = args
                .next()
                .ok_or_else(|| anyhow::anyhow!("usage: inspect <cache_dir> <key>"))?;
            run_inspect(cache_dir, &key)?;
        }
        Some("cache-list") => {
            let cache_dir = PathBuf::from(
                args.next()
                    .ok_or_else(|| anyhow::anyhow!("usage: cache-list <cache_dir>"))?,
            );
            run_cache_list(cache_dir)?;
        }
        Some(other) => {
            anyhow::bail!(
                "unknown command '{other}'. Supported commands: scan, ei-status, raw-parse, normalize, inspect, cache-list"
            );
        }
        None => {
            println!("{ADDON_NAME} CLI v{}", env!("CARGO_PKG_VERSION"));
            println!(
                "Commands: scan [logs_dir] | ei-status [ei_dir] | raw-parse <ei_dir> <log_path> | normalize <ei_json> [cache_dir] | inspect <cache_dir> <key> | cache-list <cache_dir>"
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
        EiRuntimeStatus::LaunchFailed { details } => {
            println!("GW2EICLI LaunchFailed: {details}");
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

fn run_normalize(json_path: PathBuf, cache_dir: Option<PathBuf>) -> Result<()> {
    let report = parse_and_normalize_file(&json_path)?;
    let outcome = if report.encounter.success {
        "KILL".to_owned()
    } else {
        match report.encounter.wipe_hp_percent {
            Some(hp) => format!("WIPE ({hp:.1}% left)"),
            None => "WIPE".to_owned(),
        }
    };

    println!(
        "{} [{:?}] | {outcome} | {} ms | {} player(s) | {} phase(s) | {} death(s)",
        report.encounter.name,
        report.encounter.mode,
        report.encounter.duration_ms,
        report.players.len(),
        report.phases.len(),
        report.deaths.len()
    );

    if let Some(phase0) = report.phases.first() {
        for stat in &phase0.players {
            let Some(player) = report.players.get(stat.player_index) else {
                continue;
            };
            println!(
                "  G{} {} ({}) | Target {} | All {} | CC {:.1} | Q {:.1}% A {:.1}% M {:.1}",
                player.group,
                player.name,
                player.profession,
                stat.target_dps,
                stat.all_dps,
                stat.target_breakbar,
                stat.boons_active.quickness,
                stat.boons_active.alacrity,
                stat.boons_active.might
            );
        }
    }

    if let Some(dir) = cache_dir {
        let meta = std::fs::metadata(&json_path)?;
        let modified = meta
            .modified()
            .ok()
            .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
            .map_or(0, |d| d.as_secs());
        let entry = LogEntry {
            path: json_path,
            boss_folder: None,
            timestamp: None,
            modified_unix_secs: modified,
            size_bytes: meta.len(),
            format: LogFormat::Evtc,
        };
        let key = CacheKey::from_log_entry(&entry);
        let cfg = AppConfig::default();
        let mut cache = ReportCache::open(dir, cfg.cache_max_entries, cfg.cache_max_mb)?;
        cache.put(&key, &entry, &report)?;
        println!("Cached as key: {}", key.as_str());
    }

    Ok(())
}

fn run_inspect(cache_dir: PathBuf, raw_key: &str) -> Result<()> {
    let cfg = AppConfig::default();
    let mut cache = ReportCache::open(cache_dir, cfg.cache_max_entries, cfg.cache_max_mb)?;
    let key: CacheKey = raw_key.parse()?;
    let report = cache
        .get(&key)?
        .ok_or_else(|| anyhow::anyhow!("cache entry not found: {key}"))?;
    println!("{}", serde_json::to_string_pretty(&report)?);
    Ok(())
}

fn run_cache_list(cache_dir: PathBuf) -> Result<()> {
    let cfg = AppConfig::default();
    let cache = ReportCache::open(cache_dir, cfg.cache_max_entries, cfg.cache_max_mb)?;
    let entries = cache.list_entries();
    println!("Cached report(s): {}", entries.len());
    for entry in entries {
        let outcome = if entry.success {
            "KILL".to_owned()
        } else {
            entry
                .wipe_hp_percent
                .map_or_else(|| "WIPE".to_owned(), |hp| format!("WIPE {hp:.1}%"))
        };
        let url = entry.dps_report_url.as_deref().unwrap_or("-");
        println!(
            "  {} | {} [{:?}] {outcome} | {} B | dps.report={url} | wingman={}",
            entry.key,
            entry.encounter_name,
            entry.mode,
            entry.payload_bytes,
            entry.wingman_imported
        );
    }
    Ok(())
}
