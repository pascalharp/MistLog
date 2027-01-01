#![allow(clippy::print_stdout, clippy::print_stderr)]

use std::collections::BTreeMap;
use std::env;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use anyhow::Result;
use mistlog_core::constants::{ADDON_NAME, DOTNET_WINDOWS_EXE};
use mistlog_core::{
    AppConfig, ArchiveFilter, CacheKey, DEFAULT_MECHANIC_WINDOW_MS, DEFAULT_WIPE_TRIAGE_INCIDENTS,
    DotNetActiveSource, DotNetInstallMode, DotNetManager, DotNetRuntimeStatus, DpsReportClient,
    DpsReportUploadOptions, EiInstallMode, EiManager, EiRunner, EiRuntimeStatus, EncounterCategory,
    LogEntry, LogFormat, LogParser, MistLogStore, StoreLimits, TriageIncidentKind, WingmanClient,
    WingmanEiOutcome, detect_log_format, parse_and_normalize_file, phase_mechanic_counts,
    phase_subgroup_boons, phase_wipe_triage, read_evtc_header, resolve_encounter_display,
    resolve_logs_dir, scan_logs_dir,
};
use tokio_util::sync::CancellationToken;
use tracing_subscriber::EnvFilter;

#[tokio::main]
#[allow(clippy::too_many_lines)]
async fn main() -> Result<()> {
    tracing_subscriber::fmt()
        .with_env_filter(EnvFilter::from_default_env())
        .init();

    let mut args = env::args().skip(1);
    match args.next().as_deref() {
        Some("scan") => run_scan(args.next().map(PathBuf::from))?,
        Some("dotnet-status") => {
            let rest: Vec<String> = args.collect();
            run_dotnet_status(&rest).await?;
        }
        Some("dotnet-install") => {
            let dotnet_dir = PathBuf::from(
                args.next()
                    .ok_or_else(|| anyhow::anyhow!("usage: dotnet-install <dotnet_dir>"))?,
            );
            run_dotnet_install(dotnet_dir).await?;
        }
        Some("ei-install") => {
            let ei_dir = PathBuf::from(
                args.next()
                    .ok_or_else(|| anyhow::anyhow!("usage: ei-install <ei_dir>"))?,
            );
            run_ei_install(ei_dir).await?;
        }
        Some("ei-status") => {
            let rest: Vec<String> = args.collect();
            run_ei_status(&rest).await?;
        }
        Some("raw-parse") => {
            let rest: Vec<String> = args.collect();
            run_raw_parse(&rest).await?;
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
            run_inspect(&cache_dir, &key)?;
        }
        Some("cache-list") => {
            let cache_dir = PathBuf::from(
                args.next()
                    .ok_or_else(|| anyhow::anyhow!("usage: cache-list <cache_dir>"))?,
            );
            run_cache_list(&cache_dir)?;
        }
        Some("archive-scan") => {
            let logs_dir =
                PathBuf::from(args.next().ok_or_else(|| {
                    anyhow::anyhow!("usage: archive-scan <logs_dir> [index_path]")
                })?);
            let index_path = args.next().map(PathBuf::from);
            run_archive_scan(&logs_dir, index_path.as_deref())?;
        }
        Some("archive-dry-run") => {
            let rest: Vec<String> = args.collect();
            run_archive_dry_run(&rest)?;
        }
        Some("triage") => {
            let json_path = PathBuf::from(
                args.next()
                    .ok_or_else(|| anyhow::anyhow!("usage: triage <ei_json_path> [phase_idx]"))?,
            );
            let phase_idx = match args.next() {
                Some(raw) => raw.parse()?,
                None => 0,
            };
            run_triage(&json_path, phase_idx)?;
        }
        Some("upload") => {
            let rest: Vec<String> = args.collect();
            run_upload(&rest).await?;
        }
        Some("dps-token") => {
            let client = DpsReportClient::new()?;
            let token = client.get_user_token(CancellationToken::new()).await?;
            println!("{token}");
        }
        Some("wingman-upload") => {
            let rest: Vec<String> = args.collect();
            run_wingman_upload(&rest).await?;
        }
        Some(other) => {
            anyhow::bail!(
                "unknown command '{other}'. Supported commands: scan, dotnet-status, dotnet-install, ei-status, ei-install, raw-parse, normalize, inspect, cache-list, archive-scan, archive-dry-run, triage, upload, dps-token, wingman-upload"
            );
        }
        None => {
            println!("{ADDON_NAME} CLI v{}", env!("CARGO_PKG_VERSION"));
            println!(
                "Commands: scan [logs_dir] | dotnet-status [dotnet_dir] [--custom-root <dir>] | dotnet-install <dotnet_dir> | ei-status [ei_dir] [--dotnet-root <dir>] | ei-install <ei_dir> | raw-parse <ei_dir> <log_path> [--dotnet-root <dir>] | normalize <ei_json> [cache_dir] | inspect <cache_dir> <key> | cache-list <cache_dir> | archive-scan <logs_dir> [index_path] | archive-dry-run <logs_dir> [flags] | triage <ei_json> [phase_idx] | upload <log_path> [--token <tok>] [--anonymous] [--detailed-wvw] | dps-token | wingman-upload <ei_dir> <log_path> [--account <Account.1234>] [--dotnet-root <dir>]"
            );
        }
    }

    Ok(())
}

fn open_cli_store(cache_dir: &Path) -> Result<MistLogStore> {
    let cfg = AppConfig::default();
    let db_path = cache_dir.join("mistlog.db");
    Ok(MistLogStore::open(
        db_path,
        cache_dir,
        StoreLimits::from_config(&cfg),
    )?)
}

fn open_ephemeral_store() -> Result<MistLogStore> {
    let cfg = AppConfig::default();
    let cache_root = std::env::temp_dir().join("mistlog-cli-cache");
    Ok(MistLogStore::open_in_memory(
        &cache_root,
        StoreLimits::from_config(&cfg),
    )?)
}

fn run_archive_scan(logs_dir: &Path, db_path: Option<&Path>) -> Result<()> {
    let cfg = AppConfig::default();
    let mut store = match db_path {
        Some(path) => {
            let cache_root = path
                .parent()
                .unwrap_or_else(|| Path::new("."))
                .join("cache");
            MistLogStore::open(
                path.to_path_buf(),
                &cache_root,
                StoreLimits::from_config(&cfg),
            )?
        }
        None => open_ephemeral_store()?,
    };

    let started = Instant::now();
    let stats = store.rescan(logs_dir)?;
    let elapsed_ms = started.elapsed().as_millis();
    let entries = store.entries(Some(logs_dir))?;

    println!(
        "Archive scan complete in {elapsed_ms} ms: total={}, new={}, reused={}, pruned={}, unreadable={}",
        stats.total_entries,
        stats.indexed_new,
        stats.reused_cached,
        stats.pruned_missing,
        stats.unreadable_headers
    );

    let mut by_category: BTreeMap<String, usize> = BTreeMap::new();
    for entry in &entries {
        *by_category.entry(entry.category.to_string()).or_insert(0) += 1;
    }
    if !by_category.is_empty() {
        println!("By category:");
        for (cat, count) in by_category {
            println!("  {cat}: {count}");
        }
    }

    println!("Newest entries (up to 20):");
    for entry in entries.iter().take(20) {
        let ts = entry
            .timestamp
            .map_or_else(|| "unknown-time".to_owned(), |t| t.to_string());
        let species = entry
            .species_id
            .map_or_else(|| "none".to_owned(), |id| id.to_string());
        let evtc_date = entry.evtc_date.as_deref().unwrap_or("-");
        let size_kb = entry.size_bytes / 1024;
        println!(
            "  [{ts}] {} ({}) | id={species} | evtc={evtc_date} | {size_kb} KB",
            entry.boss_name, entry.category
        );
    }

    Ok(())
}

fn run_archive_dry_run(args: &[String]) -> Result<()> {
    let logs_dir = PathBuf::from(args.first().ok_or_else(|| {
        anyhow::anyhow!(
            "usage: archive-dry-run <logs_dir> [--older-days N] [--smaller-kb N] [--larger-mb N] [--boss SUBSTR] [--category CAT]"
        )
    })?);

    let mut filter = ArchiveFilter::default();
    let mut i = 1usize;
    while let Some(flag) = args.get(i).map(String::as_str) {
        let val = args
            .get(i + 1)
            .ok_or_else(|| anyhow::anyhow!("missing value for {flag}"))?;
        match flag {
            "--older-days" => filter.older_than_days = Some(val.parse()?),
            "--smaller-kb" => filter.smaller_than_kb = Some(val.parse()?),
            "--larger-mb" => filter.larger_than_mb = Some(val.parse()?),
            "--boss" => filter.search = Some(val.clone()),
            "--category" => filter.category = Some(parse_category(val)?),
            other => anyhow::bail!("unknown flag '{other}'"),
        }
        i += 2;
    }

    let mut store = open_ephemeral_store()?;
    let _ = store.rescan(&logs_dir)?;
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs());

    let plan = store.build_cleanup_plan(&logs_dir, &filter, now)?;
    let total_mb = plan.total_bytes as f64 / (1024.0 * 1024.0);
    println!(
        "Dry-run cleanup: matched={} ({total_mb:.2} MB), skipped_pinned={}, skipped_outside_root={}",
        plan.targets.len(),
        plan.skipped_pinned_count,
        plan.skipped_outside_root_count
    );
    for target in plan.targets.iter().take(20) {
        let size_kb = target.size_bytes / 1024;
        println!(
            "  [WOULD DELETE] {} | {size_kb} KB | {}",
            target.boss_name,
            target.path.display()
        );
    }

    Ok(())
}

fn parse_category(raw: &str) -> Result<EncounterCategory> {
    match raw.to_ascii_lowercase().as_str() {
        "raid" => Ok(EncounterCategory::Raid),
        "strike" => Ok(EncounterCategory::Strike),
        "fractal" => Ok(EncounterCategory::Fractal),
        "convergence" => Ok(EncounterCategory::Convergence),
        "golem" => Ok(EncounterCategory::Golem),
        "wvw" => Ok(EncounterCategory::WvW),
        "other" => Ok(EncounterCategory::Other),
        _ => anyhow::bail!(
            "unknown category '{raw}'. Expected: raid, strike, fractal, convergence, golem, wvw, other"
        ),
    }
}

fn run_triage(json_path: &Path, phase_idx: usize) -> Result<()> {
    let report = parse_and_normalize_file(json_path)?;
    let phase = report
        .phases
        .get(phase_idx)
        .ok_or_else(|| anyhow::anyhow!("phase index {phase_idx} out of range"))?;

    let outcome = if report.encounter.success {
        "KILL".to_owned()
    } else {
        report.encounter.wipe_hp_percent.map_or_else(
            || "WIPE".to_owned(),
            |hp| format!("WIPE ({hp:.1}% HP left)"),
        )
    };
    println!(
        "{} | {:?} | {} | Phase [{phase_idx}] '{}' ({}..{} ms)",
        report.encounter.name,
        report.encounter.mode,
        outcome,
        phase.name,
        phase.start_ms,
        phase.end_ms
    );

    println!("Tab 1 - Phase DPS & CC:");
    for st in &phase.players {
        let (group, name, profession) = report.players.get(st.player_index).map_or_else(
            || {
                (
                    0,
                    format!("<unknown player #{}>", st.player_index),
                    "Unknown".to_owned(),
                )
            },
            |p| (p.group, p.name.clone(), p.profession.to_string()),
        );
        println!(
            "  Sub {group} | {name} ({profession}) | Tgt={} All={} | CC={:.1} | D/X={}/{} | Res={} ({:.2}s)",
            st.target_dps,
            st.all_dps,
            st.target_breakbar,
            st.downs,
            st.deaths,
            st.resurrects,
            st.resurrect_time_ms as f64 / 1000.0
        );
    }

    let boons = phase_subgroup_boons(&report, phase_idx, false);
    println!("Tab 2 - Subgroup Boons (total):");
    for sg in &boons.subgroups {
        let b = sg.average;
        println!(
            "  Sub {} | Q={:.1}% A={:.1}% M={:.1} F={:.1}% P={:.1}% St={:.1} Ae={:.1}%",
            sg.group, b.quickness, b.alacrity, b.might, b.fury, b.protection, b.stability, b.aegis
        );
    }
    let sq = boons.squad_average;
    println!(
        "  Squad | Q={:.1}% A={:.1}% M={:.1} F={:.1}% P={:.1}% St={:.1} Ae={:.1}%",
        sq.quickness, sq.alacrity, sq.might, sq.fury, sq.protection, sq.stability, sq.aegis
    );

    let incidents = phase_wipe_triage(
        &report,
        phase_idx,
        DEFAULT_WIPE_TRIAGE_INCIDENTS,
        DEFAULT_MECHANIC_WINDOW_MS,
    );
    println!("Tab 3 - Wipe Triage (first {}):", incidents.len());
    for inc in &incidents {
        let player_name = report.players.get(inc.player_index).map_or_else(
            || format!("<unknown player #{}>", inc.player_index),
            |p| p.name.clone(),
        );
        let kind = match inc.kind {
            TriageIncidentKind::Downed => "Downed",
            TriageIncidentKind::DownToDeath => "Down->Dead",
            TriageIncidentKind::InstantDeath => "InstantDeath",
        };
        println!(
            "  t={}ms | {player_name} | {kind} (down={:?}, death={:?})",
            inc.anchor_time_ms, inc.down_time_ms, inc.death_time_ms
        );
        for m in &inc.nearby_mechanics {
            println!("    mech: {} ({:+}ms)", m.name, m.delta_ms);
        }
    }

    let mech_rows = phase_mechanic_counts(&report, phase_idx);
    println!("Phase Mechanics ({} active):", mech_rows.len());
    for row in &mech_rows {
        println!("  {} (total={})", row.name, row.total_hits);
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

async fn run_dotnet_status(args: &[String]) -> Result<()> {
    let mut dotnet_dir = PathBuf::from("./dotnet");
    let mut custom_root: Option<PathBuf> = None;
    let mut idx = 0usize;
    if let Some(first) = args.first()
        && !first.starts_with("--")
    {
        dotnet_dir = PathBuf::from(first);
        idx = 1;
    }
    while let Some(flag) = args.get(idx) {
        if flag == "--custom-root" {
            let val = args
                .get(idx + 1)
                .ok_or_else(|| anyhow::anyhow!("--custom-root requires a directory"))?;
            custom_root = Some(PathBuf::from(val));
            idx += 2;
        } else {
            anyhow::bail!("unknown dotnet-status flag '{flag}'");
        }
    }

    let mgr = DotNetManager::new(dotnet_dir)?;
    let cfg = if let Some(root) = custom_root {
        AppConfig {
            dotnet_mode: DotNetInstallMode::Manual,
            custom_dotnet_root: Some(root),
            ..AppConfig::default()
        }
    } else if mgr.has_managed_install() {
        AppConfig {
            dotnet_mode: DotNetInstallMode::Managed,
            ..AppConfig::default()
        }
    } else {
        AppConfig::default()
    };

    match mgr.probe_runtime(&cfg).await {
        DotNetRuntimeStatus::Ready {
            source,
            version,
            dotnet_root,
        } => {
            let src = match source {
                DotNetActiveSource::Managed => "managed",
                DotNetActiveSource::ManualSystem => "manual-system",
                DotNetActiveSource::ManualCustom => "manual-custom",
            };
            println!(
                ".NET 10 Ready ({src}): version={} root={}",
                version.as_deref().unwrap_or("unknown"),
                dotnet_root
                    .as_deref()
                    .map_or("<system>", |p| p.to_str().unwrap_or("<non-utf8>"))
            );
        }
        DotNetRuntimeStatus::Missing { source, details } => {
            println!(".NET 10 Missing ({source:?}): {details}");
        }
    }
    Ok(())
}

async fn run_dotnet_install(dotnet_dir: PathBuf) -> Result<()> {
    let mgr = DotNetManager::new(dotnet_dir)?;
    let cancel = CancellationToken::new();
    let release = mgr.check_latest_release(cancel.clone()).await?;
    println!(
        "Installing .NET {} from {}",
        release.version, release.asset_url
    );
    let installed_dir = mgr.install_or_update(&release, cancel).await?;
    println!(
        "Installed managed .NET {} to {}",
        release.version,
        installed_dir.display()
    );
    Ok(())
}

async fn run_ei_install(ei_dir: PathBuf) -> Result<()> {
    let mgr = EiManager::new(ei_dir)?;
    let cancel = CancellationToken::new();
    let release = mgr.check_latest_release(cancel.clone()).await?;
    println!(
        "Installing GW2EICLI {} from {}",
        release.tag_name, release.asset_url
    );
    let exe = mgr.install_or_update(&release, cancel).await?;
    println!(
        "Installed managed GW2EICLI {} to {}",
        release.tag_name,
        exe.display()
    );
    Ok(())
}

fn resolve_cli_dotnet_root(explicit: Option<PathBuf>, ei_dir: &Path) -> Option<PathBuf> {
    if explicit.is_some() {
        return explicit;
    }
    let candidates = [
        ei_dir.parent().map(|p| p.join("dotnet")),
        Some(PathBuf::from("./dotnet")),
    ];
    candidates
        .into_iter()
        .flatten()
        .find(|dir| dir.join(DOTNET_WINDOWS_EXE).is_file())
}

async fn run_ei_status(args: &[String]) -> Result<()> {
    let mut ei_dir = PathBuf::from("./ei");
    let mut dotnet_root: Option<PathBuf> = None;
    let mut idx = 0usize;
    if let Some(first) = args.first()
        && !first.starts_with("--")
    {
        ei_dir = PathBuf::from(first);
        idx = 1;
    }
    while let Some(flag) = args.get(idx) {
        if flag == "--dotnet-root" {
            let val = args
                .get(idx + 1)
                .ok_or_else(|| anyhow::anyhow!("--dotnet-root requires a directory"))?;
            dotnet_root = Some(PathBuf::from(val));
            idx += 2;
        } else {
            anyhow::bail!("unknown ei-status flag '{flag}'");
        }
    }

    let dotnet_root = resolve_cli_dotnet_root(dotnet_root, &ei_dir);
    let mgr = EiManager::new(ei_dir)?;
    match mgr
        .probe_health(&AppConfig::default(), dotnet_root.as_deref())
        .await
    {
        EiRuntimeStatus::Ready {
            executable,
            version,
            source,
        } => {
            let src = match source {
                EiInstallMode::Managed => "managed",
                EiInstallMode::Manual => "manual",
            };
            println!(
                "GW2EICLI Ready ({src}): {} (version: {})",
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

async fn run_raw_parse(args: &[String]) -> Result<()> {
    let (Some(ei_dir), Some(log_path)) = (args.first(), args.get(1)) else {
        anyhow::bail!("usage: raw-parse <ei_dir> <log_path> [--dotnet-root <dir>]");
    };
    let ei_dir = PathBuf::from(ei_dir);
    let log_path = PathBuf::from(log_path);
    let mut dotnet_root: Option<PathBuf> = None;
    let mut idx = 2usize;
    while let Some(flag) = args.get(idx) {
        if flag == "--dotnet-root" {
            let val = args
                .get(idx + 1)
                .ok_or_else(|| anyhow::anyhow!("--dotnet-root requires a directory"))?;
            dotnet_root = Some(PathBuf::from(val));
            idx += 2;
        } else {
            anyhow::bail!("unknown raw-parse flag '{flag}'");
        }
    }

    let dotnet_root = resolve_cli_dotnet_root(dotnet_root, &ei_dir);
    let mgr = EiManager::new(ei_dir)?;
    let cfg = AppConfig::default();
    let executable = mgr
        .resolve_executable(&cfg)
        .ok_or_else(|| anyhow::anyhow!("GW2EICLI not installed at {}", mgr.ei_dir().display()))?;

    let runner = EiRunner::new(
        executable,
        std::env::temp_dir().join("mistlog-cli"),
        cfg.ei_memory_limit_mb,
    )
    .with_dotnet_root(dotnet_root);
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
        let rel_path = json_path
            .file_name()
            .map_or_else(String::new, |n| n.to_string_lossy().into_owned());
        let entry = LogEntry {
            path: json_path,
            rel_path,
            boss_folder: None,
            timestamp: None,
            modified_unix_secs: modified,
            size_bytes: meta.len(),
            format: LogFormat::Evtc,
        };
        let mut store = open_cli_store(&dir)?;
        let key = store.put_report(&entry, &report)?;
        println!("Cached as key: {}", key.as_str());
    }

    Ok(())
}

fn run_inspect(cache_dir: &Path, raw_key: &str) -> Result<()> {
    let mut store = open_cli_store(cache_dir)?;
    let key: CacheKey = raw_key.parse()?;
    let report = store
        .get_report(&key)?
        .ok_or_else(|| anyhow::anyhow!("cache entry not found: {key}"))?;
    println!("{}", serde_json::to_string_pretty(&report)?);
    Ok(())
}

fn run_cache_list(cache_dir: &Path) -> Result<()> {
    let store = open_cli_store(cache_dir)?;
    let stats = store.stats()?;
    let entries = store.entries(None)?;
    println!(
        "Indexed log(s): {} | Cached report(s): {} ({} B) | HTML: {} ({} B)",
        stats.total_logs,
        stats.report_cache_count,
        stats.report_cache_bytes,
        stats.html_cache_count,
        stats.html_cache_bytes
    );
    for entry in entries {
        let outcome = entry.outcome.as_ref().map_or_else(
            || "UNPARSED".to_owned(),
            |o| {
                if o.success {
                    format!("KILL [{:?}]", o.mode)
                } else {
                    o.wipe_hp_percent.map_or_else(
                        || format!("WIPE [{:?}]", o.mode),
                        |hp| format!("WIPE {hp:.1}% [{:?}]", o.mode),
                    )
                }
            },
        );
        let url = entry.dps_report_url.as_deref().unwrap_or("-");
        let wingman = entry
            .wingman_url
            .as_deref()
            .unwrap_or(if entry.wingman_imported {
                "true"
            } else {
                "false"
            });
        println!(
            "  {} | {} | {outcome} | dps.report={url} | wingman={wingman}",
            entry.key, entry.boss_name
        );
    }
    Ok(())
}

async fn run_upload(args: &[String]) -> Result<()> {
    let Some(first) = args.first() else {
        anyhow::bail!("usage: upload <log_path> [--token <token>] [--anonymous] [--detailed-wvw]");
    };
    let log_path = PathBuf::from(first);
    let mut options = DpsReportUploadOptions {
        user_token: env::var("DPS_REPORT_USER_TOKEN")
            .ok()
            .map(|s| s.trim().to_owned())
            .filter(|s| !s.is_empty()),
        ..DpsReportUploadOptions::default()
    };

    let mut idx = 1usize;
    while let Some(flag) = args.get(idx) {
        match flag.as_str() {
            "--token" => {
                let value = args
                    .get(idx + 1)
                    .ok_or_else(|| anyhow::anyhow!("--token requires a value"))?;
                options.user_token = Some(value.clone());
                idx += 2;
            }
            "--anonymous" => {
                options.anonymous = true;
                idx += 1;
            }
            "--detailed-wvw" => {
                options.detailed_wvw = true;
                idx += 1;
            }
            other => anyhow::bail!("unknown upload flag '{other}'"),
        }
    }

    let format = log_path
        .file_name()
        .and_then(|n| n.to_str())
        .and_then(detect_log_format)
        .unwrap_or(LogFormat::Evtc);
    let category = match read_evtc_header(&log_path, format) {
        Ok(Some(header)) => resolve_encounter_display(None, Some(header.species_id), None).1,
        _ => EncounterCategory::Other,
    };

    let client = DpsReportClient::new()?;
    let res = client
        .upload_log(&log_path, category, &options, CancellationToken::new())
        .await?;
    println!("{}", res.permalink);
    if let Some(boss) = res.boss_name {
        let status = match res.success {
            Some(true) => "KILL",
            Some(false) => "WIPE",
            None => "UNKNOWN",
        };
        println!("Encounter: {boss} ({status})");
    }
    Ok(())
}

async fn run_wingman_upload(args: &[String]) -> Result<()> {
    let (Some(ei_dir), Some(log_path)) = (args.first(), args.get(1)) else {
        anyhow::bail!(
            "usage: wingman-upload <ei_dir> <log_path> [--account <Account.1234>] [--dotnet-root <dir>]"
        );
    };
    let ei_dir = PathBuf::from(ei_dir);
    let log_path = PathBuf::from(log_path);
    let mut account = "-".to_owned();
    let mut dotnet_root: Option<PathBuf> = None;

    let mut idx = 2usize;
    while let Some(flag) = args.get(idx) {
        if flag == "--account" {
            let value = args
                .get(idx + 1)
                .ok_or_else(|| anyhow::anyhow!("--account requires a value"))?;
            account.clone_from(value);
            idx += 2;
        } else if flag == "--dotnet-root" {
            let value = args
                .get(idx + 1)
                .ok_or_else(|| anyhow::anyhow!("--dotnet-root requires a directory"))?;
            dotnet_root = Some(PathBuf::from(value));
            idx += 2;
        } else {
            anyhow::bail!("unknown wingman-upload flag '{flag}'");
        }
    }

    let dotnet_root = resolve_cli_dotnet_root(dotnet_root, &ei_dir);
    let mgr = EiManager::new(ei_dir)?;
    let cfg = AppConfig::default();
    let executable = mgr
        .resolve_executable(&cfg)
        .ok_or_else(|| anyhow::anyhow!("GW2EICLI executable not found"))?;
    let work_root = std::env::temp_dir().join("mistlog-cli-wingman");
    let runner =
        EiRunner::new(executable, work_root, cfg.ei_memory_limit_mb).with_dotnet_root(dotnet_root);

    let outcome = runner
        .upload_to_wingman(&log_path, CancellationToken::new())
        .await?;
    println!("GW2EICLI Wingman outcome: {outcome:?}");

    let format = log_path
        .file_name()
        .and_then(|n| n.to_str())
        .and_then(detect_log_format)
        .unwrap_or(LogFormat::Evtc);
    let boss_id = read_evtc_header(&log_path, format)
        .ok()
        .flatten()
        .map_or(0, |h| h.species_id);
    let file_size = std::fs::metadata(&log_path)?.len();
    let file_name = log_path
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("log.zevtc");

    let attempts = if matches!(outcome, WingmanEiOutcome::Uploaded) {
        3
    } else {
        1
    };
    let client = WingmanClient::new()?;
    if let Some(url) = client
        .poll_upload_permalink(
            file_name,
            file_size,
            boss_id,
            &account,
            attempts,
            Duration::from_secs(3),
            CancellationToken::new(),
        )
        .await?
    {
        println!("Wingman permalink: {url}");
    } else {
        println!("Wingman permalink not resolved yet.");
    }
    Ok(())
}
