#!/usr/bin/env bash
# Single pre-merge mechanical gate for itinerary-app.
# Throttled to CARGO_BUILD_JOBS=2 to protect the machine alongside other work.
set -euo pipefail

export CARGO_BUILD_JOBS="${CARGO_BUILD_JOBS:-2}"
OFFLINE_FLAG=""
if [[ "${CARGO_OFFLINE:-0}" == "1" ]]; then
  OFFLINE_FLAG="--offline"
fi

echo "==> [1/5] cargo fmt --all -- --check"
cargo fmt --all -- --check

echo "==> [2/5] cargo clippy (all-targets, -D warnings)"
cargo clippy --all-targets ${OFFLINE_FLAG} -q -- -D warnings

echo "==> [3/5] cargo test (quiet)"
cargo test ${OFFLINE_FLAG} -q

echo "==> [4/5] wasm32 client check (--no-default-features --features web)"
cargo check --target wasm32-unknown-unknown --no-default-features --features web ${OFFLINE_FLAG} -q

echo "==> [5/5] family viewer JS tests (node --test)"
if ! command -v node >/dev/null 2>&1; then
  echo "node is required for the family viewer JS tests (tests/js/)." >&2
  exit 1
fi
node --test tests/js/*.test.cjs

echo "==> GATE PASSED"
