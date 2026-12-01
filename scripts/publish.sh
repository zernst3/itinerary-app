#!/usr/bin/env bash
# Publish the encrypted itinerary snapshot (`docs/itinerary.enc.json`) to GitHub Pages.
# Assumes you already clicked "Publish Encrypted Snapshot" in the local Admin UI
# (or calls POST http://localhost:8080/api/publish if the local server is running).
set -euo pipefail

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
REPO_ROOT="$(cd "${SCRIPT_DIR}/.." && pwd)"
cd "${REPO_ROOT}"

if curl -sf -X POST "http://127.0.0.1:${PORT:-8080}/api/publish" >/dev/null 2>&1; then
  echo "==> Triggered fresh encrypted snapshot from running local server"
fi

if [[ ! -f "docs/itinerary.enc.json" ]]; then
  echo "Error: docs/itinerary.enc.json not found. Run the local app and click 'Publish Encrypted Snapshot' first."
  exit 1
fi

git add docs/itinerary.enc.json docs/index.html docs/robots.txt
if git diff --cached --quiet; then
  echo "==> No changes to publish."
  exit 0
fi

git commit -m "chore(publish): update encrypted live itinerary snapshot"
git push
echo "==> Pushed encrypted snapshot to GitHub Pages."
