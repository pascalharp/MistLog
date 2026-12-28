set shell := ["bash", "-euo", "pipefail", "-c"]

# List available recipes
default:
  @just --list

# Format all Rust crates
fmt:
  cargo fmt --all

# Check formatting without modifying files
fmt-check:
  cargo fmt --all -- --check

# Run strict Clippy lints across the workspace
lint:
  cargo clippy --workspace --all-targets -- -D warnings

# Run unit, integration, and doc tests across the workspace
test:
  cargo test --workspace

# Full local verification gate (run before committing)
check: fmt-check lint test

# Cross-check mistlog-addon against Windows MSVC with strict Clippy lints
check-win:
  cargo xwin clippy --target x86_64-pc-windows-msvc -p mistlog-addon -- -D warnings

# Build release mistlog.dll for Windows MSVC from Linux
build-win:
  cargo xwin build --release --target x86_64-pc-windows-msvc -p mistlog-addon

# Build release mistlog.dll and copy it to GW2_ADDONS_DIR (from env or .env)
deploy:
  ./scripts/deploy_proton.sh

# Audit advisories, licenses, bans, and sources with cargo-deny
deny:
  cargo deny check
