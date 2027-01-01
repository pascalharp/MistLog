set shell := ["bash", "-euo", "pipefail", "-c"]
set windows-shell := ["powershell.exe", "-NoLogo", "-NoProfile", "-Command"]
set dotenv-load := true

cargo := if os_family() == "windows" { "cargo" } else { "cargo xwin" }
locked := if env("CI", "") != "" { "--locked" } else { "" }
release_dll := "target/x86_64-pc-windows-msvc/release/mistlog.dll"

# List available recipes
default:
  @just --list

# Format all Rust crates
fmt:
  cargo fmt --all

# Check formatting without modifying files
fmt-check:
  cargo fmt --all --check

# Run strict Clippy lints across the workspace
lint:
  {{cargo}} clippy --workspace --all-targets {{locked}} '--' -D warnings

# Run unit, integration, and doc tests natively on Windows
[windows]
test:
  cargo test --workspace {{locked}}

# Run unit, binary, integration, and doc tests via Wine on Unix
[unix]
test:
  #!/usr/bin/env bash
  set -euo pipefail
  wine_bin="${MISTLOG_WINE_BIN:-$(command -v wine64 || command -v wine || true)}"
  if [[ -z "${wine_bin}" ]]; then
    echo "error: wine or wine64 is required to run Windows tests on Linux (install wine or set MISTLOG_WINE_BIN)" >&2
    exit 1
  fi
  export WINEPREFIX="${MISTLOG_WINEPREFIX:-${XDG_DATA_HOME:-$HOME/.local/share}/mistlog-wine}"
  mkdir -p "${WINEPREFIX}"
  export WINEDEBUG="${WINEDEBUG:--all}"
  export WINEDLLOVERRIDES="${WINEDLLOVERRIDES:-mscoree,mshtml=}"
  cargo xwin test --workspace {{locked}} --config "target.x86_64-pc-windows-msvc.runner=['${wine_bin}']"

# Build release mistlog.dll
build:
  {{cargo}} build --release {{locked}} -p mistlog-addon

# Run mistlog-cli natively on Windows
[windows]
cli *ARGS:
  cargo run {{locked}} -p mistlog-cli '--' {{ARGS}}

# Run mistlog-cli via Wine on Unix
[unix]
[positional-arguments]
cli *ARGS:
  #!/usr/bin/env bash
  set -euo pipefail
  wine_bin="${MISTLOG_WINE_BIN:-$(command -v wine64 || command -v wine || true)}"
  if [[ -z "${wine_bin}" ]]; then
    echo "error: wine or wine64 is required to run mistlog-cli on Linux (install wine or set MISTLOG_WINE_BIN)" >&2
    exit 1
  fi
  export WINEPREFIX="${MISTLOG_WINEPREFIX:-${XDG_DATA_HOME:-$HOME/.local/share}/mistlog-wine}"
  mkdir -p "${WINEPREFIX}"
  export WINEDEBUG="${WINEDEBUG:--all}"
  export WINEDLLOVERRIDES="${WINEDLLOVERRIDES:-mshtml=}"
  cargo xwin run {{locked}} --config "target.x86_64-pc-windows-msvc.runner=['${wine_bin}']" -p mistlog-cli -- "$@"

# Build release mistlog.dll and copy it to GW2_ADDONS_DIR (Windows)
[windows]
deploy: build
  $ErrorActionPreference = 'Stop'; \
  if ([string]::IsNullOrWhiteSpace($env:GW2_ADDONS_DIR)) { Write-Error 'GW2_ADDONS_DIR is not set (export it or define it in .env; see .env.example)'; exit 1 }; \
  if (-not (Test-Path -LiteralPath $env:GW2_ADDONS_DIR -PathType Container)) { Write-Error "GW2_ADDONS_DIR does not exist: $($env:GW2_ADDONS_DIR)"; exit 1 }; \
  $dest = Join-Path $env:GW2_ADDONS_DIR 'mistlog.dll'; \
  Copy-Item -LiteralPath '{{release_dll}}' -Destination $dest -Force; \
  Write-Output "Deployed $dest"

# Build release mistlog.dll and copy it to GW2_ADDONS_DIR (Unix)
[unix]
deploy: build
  #!/usr/bin/env bash
  set -euo pipefail
  if [[ -z "${GW2_ADDONS_DIR:-}" ]]; then
    echo "error: GW2_ADDONS_DIR is not set (export it or define it in .env; see .env.example)" >&2
    exit 1
  fi
  if [[ ! -d "${GW2_ADDONS_DIR}" ]]; then
    echo "error: GW2_ADDONS_DIR does not exist: ${GW2_ADDONS_DIR}" >&2
    exit 1
  fi
  dest="${GW2_ADDONS_DIR}/mistlog.dll"
  cp -f "{{release_dll}}" "${dest}"
  echo "Deployed ${dest}"

# Build release mistlog.dll and stage mistlog.dll.update for Nexus hot-reload (Windows)
[windows]
reload: build
  $ErrorActionPreference = 'Stop'; \
  if ([string]::IsNullOrWhiteSpace($env:GW2_ADDONS_DIR)) { Write-Error 'GW2_ADDONS_DIR is not set (export it or define it in .env; see .env.example)'; exit 1 }; \
  if (-not (Test-Path -LiteralPath $env:GW2_ADDONS_DIR -PathType Container)) { Write-Error "GW2_ADDONS_DIR does not exist: $($env:GW2_ADDONS_DIR)"; exit 1 }; \
  $dest = Join-Path $env:GW2_ADDONS_DIR 'mistlog.dll.update'; \
  Copy-Item -LiteralPath '{{release_dll}}' -Destination $dest -Force; \
  Write-Output "Staged hot-reload $dest"

# Build release mistlog.dll and stage mistlog.dll.update for Nexus hot-reload (Unix)
[unix]
reload: build
  #!/usr/bin/env bash
  set -euo pipefail
  if [[ -z "${GW2_ADDONS_DIR:-}" ]]; then
    echo "error: GW2_ADDONS_DIR is not set (export it or define it in .env; see .env.example)" >&2
    exit 1
  fi
  if [[ ! -d "${GW2_ADDONS_DIR}" ]]; then
    echo "error: GW2_ADDONS_DIR does not exist: ${GW2_ADDONS_DIR}" >&2
    exit 1
  fi
  dest="${GW2_ADDONS_DIR}/mistlog.dll.update"
  cp -f "{{release_dll}}" "${dest}"
  echo "Staged hot-reload ${dest}"

# Stage release mistlog.dll and SHA-256 checksum into dist/ (Windows)
[windows]
dist: build
  $ErrorActionPreference = 'Stop'; \
  New-Item -ItemType Directory -Path 'dist' -Force | Out-Null; \
  $dll = Join-Path (Get-Location) 'dist\mistlog.dll'; \
  Copy-Item -LiteralPath '{{release_dll}}' -Destination $dll -Force; \
  $sha = [System.Security.Cryptography.SHA256]::Create(); \
  $bytes = [System.IO.File]::ReadAllBytes($dll); \
  try { $hash = [System.BitConverter]::ToString($sha.ComputeHash($bytes)).Replace('-', '').ToLowerInvariant() } finally { $sha.Dispose() }; \
  $out = Join-Path (Get-Location) 'dist\mistlog.dll.sha256'; \
  [System.IO.File]::WriteAllText($out, "$hash  mistlog.dll`n"); \
  Write-Output 'Staged dist/mistlog.dll and dist/mistlog.dll.sha256'

# Stage release mistlog.dll and SHA-256 checksum into dist/ (Unix)
[unix]
dist: build
  #!/usr/bin/env bash
  set -euo pipefail
  mkdir -p dist
  cp -f "{{release_dll}}" dist/mistlog.dll
  (cd dist && sha256sum mistlog.dll > mistlog.dll.sha256)
  echo "Staged dist/mistlog.dll and dist/mistlog.dll.sha256"

# Audit advisories, licenses, bans, and sources with cargo-deny
deny:
  cargo deny check

# Full local verification gate (run before committing)
check: fmt-check lint test

# Single CI verification gate
ci: fmt-check lint test deny build
