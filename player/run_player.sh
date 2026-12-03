#!/usr/bin/env bash
set -euo pipefail
ROOT="$(cd "$(dirname "$0")" && pwd)"

if [[ ! -f "${ROOT}/calf_core/target/release/libcalf_core.so" ]]; then
  echo "Building calf_core (Rust release)..."
  (cd "${ROOT}/calf_core" && cargo build --release)
fi

BUNDLE_DIR="${ROOT}/app/build/linux/x64/release/bundle"
if [[ ! -x "${BUNDLE_DIR}/calf_player" ]]; then
  echo "Building Flutter Linux desktop app..."
  (cd "${ROOT}/app" && flutter build linux --release)
fi

mkdir -p "${BUNDLE_DIR}/lib"
cp -u "${ROOT}/calf_core/target/release/libcalf_core.so" "${BUNDLE_DIR}/lib/libcalf_core.so"

export CALF_PROJECT_ROOT="$(cd "${ROOT}/.." && pwd)"
export CALF_CORE_LIB="${BUNDLE_DIR}/lib/libcalf_core.so"
exec "${BUNDLE_DIR}/calf_player" "$@"
