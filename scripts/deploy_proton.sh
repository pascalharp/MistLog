#!/usr/bin/env bash
set -euo pipefail

SCRIPT_DIR="$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd)"
REPO_ROOT="$(cd -- "${SCRIPT_DIR}/.." && pwd)"

if [[ -f "${REPO_ROOT}/.env" ]]; then
  set -a
  # shellcheck disable=SC1091
  source "${REPO_ROOT}/.env"
  set +a
fi

if [[ -z "${GW2_ADDONS_DIR:-}" ]]; then
  echo "error: GW2_ADDONS_DIR is not set (export it or define it in .env; see .env.example)" >&2
  exit 1
fi

if [[ ! -d "${GW2_ADDONS_DIR}" ]]; then
  echo "error: GW2_ADDONS_DIR does not exist: ${GW2_ADDONS_DIR}" >&2
  exit 1
fi

cd "${REPO_ROOT}"
cargo xwin build --release --target x86_64-pc-windows-msvc -p mistlog-addon

SRC_DLL="${REPO_ROOT}/target/x86_64-pc-windows-msvc/release/mistlog_addon.dll"
DEST_DLL="${GW2_ADDONS_DIR}/mistlog.dll"

cp -f "${SRC_DLL}" "${DEST_DLL}"
echo "Deployed ${DEST_DLL}"
