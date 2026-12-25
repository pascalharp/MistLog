#![allow(clippy::print_stdout, clippy::print_stderr)]

use std::env;
use std::path::PathBuf;

use anyhow::Result;
use mistlog_core::constants::ADDON_NAME;
use mistlog_core::{AppConfig, resolve_logs_dir, scan_logs_dir};
use tracing_subscriber::EnvFilter;

fn main() -> Result<()> {
    tracing_subscriber::fmt()
        .with_env_filter(EnvFilter::from_default_env())
        .init();

    let mut args = env::args().skip(1);
    match args.next().as_deref() {
        Some("scan") => {
            let custom_dir = args.next().map(PathBuf::from);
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
        }
        Some(other) => {
            anyhow::bail!("unknown command '{other}'. Supported commands: scan [logs_dir]");
        }
        None => {
            println!("{ADDON_NAME} CLI v{}", env!("CARGO_PKG_VERSION"));
            println!("Commands: scan [logs_dir]");
        }
    }

    Ok(())
}
