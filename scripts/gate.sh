#!/usr/bin/env bash
# Single pre-merge mechanical gate for itinerary-app.
# Throttled to CARGO_BUILD_JOBS=2 to protect the machine alongside other work.
set -euo pipefail

export CARGO_BUILD_JOBS="${CARGO_BUILD_JOBS:-2}"
OFFLINE_FLAG=""
if [[ "${CARGO_OFFLINE:-0}" == "1" ]]; then
  OFFLINE_FLAG="--offline"
fi

echo "==> [1/4] cargo fmt --all -- --check"
cargo fmt --all -- --check

echo "==> [2/4] cargo clippy (all-targets, -D warnings)"
cargo clippy --all-targets ${OFFLINE_FLAG} -q -- -D warnings

echo "==> [3/4] cargo test (quiet)"
cargo test ${OFFLINE_FLAG} -q

echo "==> [4/4] wasm32 client check (--no-default-features --features web)"
cargo check --target wasm32-unknown-unknown --no-default-features --features web ${OFFLINE_FLAG} -q

echo "==> GATE PASSED"
