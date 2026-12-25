#![allow(clippy::print_stdout, clippy::print_stderr)]

use mistlog_core::constants::ADDON_NAME;
use tracing_subscriber::EnvFilter;

fn main() {
    tracing_subscriber::fmt()
        .with_env_filter(EnvFilter::from_default_env())
        .init();

    println!("{ADDON_NAME} CLI v{}", env!("CARGO_PKG_VERSION"));
}
