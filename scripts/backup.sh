#!/usr/bin/env bash
# Backup local_db.json to BACKUP_DIR (e.g. your macOS Google Drive sync folder).
# Compatible with macOS default Bash 3.2 (no mapfile).
set -euo pipefail

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
REPO_ROOT="$(cd "${SCRIPT_DIR}/.." && pwd)"

if [[ -f "${REPO_ROOT}/.env" ]]; then
  set -a
  # shellcheck disable=SC1091
  source "${REPO_ROOT}/.env"
  set +a
fi

DB_FILE="${ITINERARY_DB_PATH:-${REPO_ROOT}/local_db.json}"
BACKUP_DIR="${BACKUP_DIR:-${REPO_ROOT}/backups}"
KEEP_COUNT="${BACKUP_KEEP_COUNT:-30}"

if [[ ! -f "${DB_FILE}" ]]; then
  echo "No database file found at ${DB_FILE}; nothing to back up."
  exit 0
fi

mkdir -p "${BACKUP_DIR}"
TIMESTAMP="$(date -u +%Y%m%dT%H%M%SZ)"
OUT_FILE="${BACKUP_DIR}/itinerary-backup-${TIMESTAMP}.json"
cp "${DB_FILE}" "${OUT_FILE}"

while IFS= read -r old_file; do
  [[ -n "${old_file}" ]] || continue
  rm -f "${old_file}"
done < <(ls -1t "${BACKUP_DIR}"/itinerary-backup-*.json 2>/dev/null | tail -n +$((KEEP_COUNT + 1)))

echo "==> Backed up ${DB_FILE} -> ${OUT_FILE}"
