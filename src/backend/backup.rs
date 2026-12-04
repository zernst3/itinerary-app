//! Change-detected automatic and manual dated backups of `local_db.json`.
//!
//! Runs a lightweight background Tokio loop every `BACKUP_INTERVAL_SECS`
//! (default `300` = 5 minutes). Computes a SHA-256 digest of `local_db.json`
//! and compares against the last backed-up digest (persisted in
//! `${BACKUP_DIR}/.last-backup-fingerprint` so server restarts with no edits
//! never produce redundant backups).
//!
//! When data has changed—or when the user clicks **Back up now**—writes an
//! atomic `.tmp` → `itinerary-backup-YYYY-MM-DD_HH-MM-SSZ.json` snapshot into
//! `BACKUP_DIR` (e.g. a Google Drive synced folder) and prunes older snapshots
//! beyond `BACKUP_KEEP_COUNT` (default `30`).

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use chrono::{DateTime, Utc};
use sha2::{Digest, Sha256};
use tokio::sync::{Mutex, RwLock};

use crate::models::{BackupFileDto, BackupStatusDto, ManualBackupResultDto};

const FINGERPRINT_SIDECAR: &str = ".last-backup-fingerprint";
const DEFAULT_INTERVAL_SECS: u64 = 300;
const DEFAULT_KEEP_COUNT: usize = 30;

/// Runtime configuration loaded from environment variables.
#[derive(Debug, Clone)]
pub struct BackupConfig {
    pub db_path: PathBuf,
    pub backup_dir: PathBuf,
    pub interval_secs: u64,
    pub keep_count: usize,
}

impl BackupConfig {
    #[must_use]
    pub fn from_env(db_path: PathBuf) -> Self {
        let backup_dir = std::env::var("BACKUP_DIR")
            .ok()
            .map(|s| s.trim().to_owned())
            .filter(|s| !s.is_empty())
            .map_or_else(|| PathBuf::from("./backups"), PathBuf::from);
        let interval_secs = std::env::var("BACKUP_INTERVAL_SECS")
            .ok()
            .and_then(|s| s.trim().parse::<u64>().ok())
            .unwrap_or(DEFAULT_INTERVAL_SECS);
        let keep_count = std::env::var("BACKUP_KEEP_COUNT")
            .ok()
            .and_then(|s| s.trim().parse::<usize>().ok())
            .filter(|&n| n > 0)
            .unwrap_or(DEFAULT_KEEP_COUNT);

        Self {
            db_path,
            backup_dir,
            interval_secs,
            keep_count,
        }
    }
}

/// Outcome of one backup check/run.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BackupRunOutcome {
    Created(ManualBackupResultDto),
    SkippedUnchanged,
}

#[derive(Debug, Default, Clone)]
struct BackupRuntimeState {
    last_fingerprint: Option<String>,
    last_backup_at: Option<String>,
    last_filename: Option<String>,
    last_size_bytes: Option<u64>,
    last_checked_at: Option<String>,
    last_outcome: Option<String>,
    last_error: Option<String>,
}

/// Shared manager for change-detected auto-backups and manual backups.
pub struct BackupManager {
    config: BackupConfig,
    run_lock: Mutex<()>,
    state: RwLock<BackupRuntimeState>,
}

impl BackupManager {
    #[must_use]
    pub fn new(config: BackupConfig) -> Self {
        let initial_fp = read_fingerprint_sidecar(&config.backup_dir);
        Self {
            config,
            run_lock: Mutex::new(()),
            state: RwLock::new(BackupRuntimeState {
                last_fingerprint: initial_fp,
                ..BackupRuntimeState::default()
            }),
        }
    }

    /// Spawn the background change-detected auto-backup timer when enabled.
    pub fn spawn_background_loop(self: Arc<Self>) {
        if self.config.interval_secs == 0 {
            tracing::info!("Auto-backup timer disabled (BACKUP_INTERVAL_SECS=0)");
            return;
        }
        let interval_secs = self.config.interval_secs;
        tracing::info!(
            interval_secs,
            backup_dir = %self.config.backup_dir.display(),
            keep_count = self.config.keep_count,
            "Starting change-detected itinerary auto-backup background task"
        );
        tokio::spawn(async move {
            let period = Duration::from_secs(interval_secs);
            let start = tokio::time::Instant::now() + period;
            let mut ticker = tokio::time::interval_at(start, period);
            ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
            loop {
                ticker.tick().await;
                match self.run_backup(false).await {
                    Ok(BackupRunOutcome::Created(res)) => {
                        tracing::info!(
                            filename = %res.filename,
                            size_bytes = res.size_bytes,
                            pruned = res.pruned,
                            "Auto-backup completed after itinerary data change"
                        );
                    }
                    Ok(BackupRunOutcome::SkippedUnchanged) => {
                        tracing::debug!("Auto-backup skipped (no changes to local_db.json)");
                    }
                    Err(err) => {
                        tracing::warn!(error = %err, "Auto-backup attempt failed");
                    }
                }
            }
        });
    }

    /// Run a backup. When `force == false`, skips writing if `local_db.json`'s
    /// SHA-256 matches the last backed-up digest.
    pub async fn run_backup(&self, force: bool) -> Result<BackupRunOutcome, String> {
        let _guard = self.run_lock.lock().await;
        let checked_at = Utc::now().to_rfc3339();

        let bytes = match tokio::fs::read(&self.config.db_path).await {
            Ok(b) => b,
            Err(e) => {
                let msg = format!("reading {} failed: {e}", self.config.db_path.display());
                self.record_error(checked_at, msg.clone()).await;
                return Err(msg);
            }
        };

        let fingerprint = sha256_hex(&bytes);

        if !force {
            let last_fp = {
                let guard = self.state.read().await;
                guard
                    .last_fingerprint
                    .clone()
                    .or_else(|| read_fingerprint_sidecar(&self.config.backup_dir))
            };
            if last_fp.as_deref() == Some(fingerprint.as_str()) {
                let mut guard = self.state.write().await;
                guard.last_checked_at = Some(checked_at);
                guard.last_error = None;
                if guard.last_outcome.is_none() {
                    guard.last_outcome =
                        Some("Up to date (no changes since last backup)".to_owned());
                }
                return Ok(BackupRunOutcome::SkippedUnchanged);
            }
        }

        let now = Utc::now();
        let filename = format_backup_filename(now);
        if let Err(e) = tokio::fs::create_dir_all(&self.config.backup_dir).await {
            let msg = format!(
                "creating backup directory {}: {e}",
                self.config.backup_dir.display()
            );
            self.record_error(checked_at, msg.clone()).await;
            return Err(msg);
        }

        let tmp_path = self.config.backup_dir.join(format!(".{filename}.tmp"));
        let final_path = self.config.backup_dir.join(&filename);
        if let Err(e) = tokio::fs::write(&tmp_path, &bytes).await {
            let msg = format!("writing backup staging file: {e}");
            self.record_error(checked_at, msg.clone()).await;
            return Err(msg);
        }
        if let Err(e) = tokio::fs::rename(&tmp_path, &final_path).await {
            let _ = tokio::fs::remove_file(&tmp_path).await;
            let msg = format!("finalising backup file {}: {e}", final_path.display());
            self.record_error(checked_at, msg.clone()).await;
            return Err(msg);
        }

        if let Err(err) = write_fingerprint_sidecar(&self.config.backup_dir, &fingerprint) {
            tracing::warn!(error = %err, "Failed to write backup fingerprint sidecar");
        }

        let pruned = prune_old_backups(&self.config.backup_dir, self.config.keep_count);
        let size_bytes = u64::try_from(bytes.len()).unwrap_or(0);
        let created_at = now.to_rfc3339();

        let mut guard = self.state.write().await;
        guard.last_fingerprint = Some(fingerprint);
        guard.last_backup_at = Some(created_at.clone());
        guard.last_filename = Some(filename.clone());
        guard.last_size_bytes = Some(size_bytes);
        guard.last_checked_at = Some(checked_at);
        guard.last_outcome = Some(if force {
            format!("Manual backup saved ({filename})")
        } else {
            format!("Auto-backup saved ({filename})")
        });
        guard.last_error = None;

        Ok(BackupRunOutcome::Created(ManualBackupResultDto {
            filename,
            size_bytes,
            created_at,
            pruned,
        }))
    }

    pub async fn status(&self) -> BackupStatusDto {
        let guard = self.state.read().await;
        let recent_files = list_recent_backup_files(&self.config.backup_dir, 10);

        let last_backup_at = guard
            .last_backup_at
            .clone()
            .or_else(|| recent_files.first().map(|f| f.modified_utc.clone()));
        let last_filename = guard
            .last_filename
            .clone()
            .or_else(|| recent_files.first().map(|f| f.filename.clone()));
        let last_size_bytes = guard
            .last_size_bytes
            .or_else(|| recent_files.first().map(|f| f.size_bytes));
        let last_outcome = guard.last_outcome.clone().unwrap_or_else(|| {
            if recent_files.is_empty() {
                "No backups created yet".to_owned()
            } else {
                "Waiting for next change check".to_owned()
            }
        });

        BackupStatusDto {
            backup_dir: self.config.backup_dir.display().to_string(),
            interval_secs: self.config.interval_secs,
            keep_count: self.config.keep_count,
            last_backup_at,
            last_filename,
            last_size_bytes,
            last_outcome,
            last_error: guard.last_error.clone(),
            recent_files,
        }
    }

    async fn record_error(&self, checked_at: String, err: String) {
        let mut guard = self.state.write().await;
        guard.last_checked_at = Some(checked_at);
        guard.last_error = Some(err);
    }
}

#[must_use]
pub fn format_backup_filename(now: DateTime<Utc>) -> String {
    format!("itinerary-backup-{}.json", now.format("%Y-%m-%d_%H-%M-%SZ"))
}

fn sha256_hex(bytes: &[u8]) -> String {
    let mut hasher = Sha256::new();
    hasher.update(bytes);
    hex::encode(hasher.finalize())
}

fn read_fingerprint_sidecar(dir: &Path) -> Option<String> {
    let raw = std::fs::read_to_string(dir.join(FINGERPRINT_SIDECAR)).ok()?;
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        None
    } else {
        Some(trimmed.to_owned())
    }
}

fn write_fingerprint_sidecar(dir: &Path, fp: &str) -> Result<(), String> {
    std::fs::create_dir_all(dir).map_err(|e| e.to_string())?;
    std::fs::write(dir.join(FINGERPRINT_SIDECAR), format!("{fp}\n")).map_err(|e| e.to_string())
}

#[must_use]
pub fn list_recent_backup_files(dir: &Path, limit: usize) -> Vec<BackupFileDto> {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return Vec::new();
    };
    let mut files: Vec<BackupFileDto> = entries
        .filter_map(Result::ok)
        .filter_map(|entry| {
            let name = entry.file_name().to_string_lossy().into_owned();
            if !(name.starts_with("itinerary-backup-") && name.ends_with(".json")) {
                return None;
            }
            let meta = entry.metadata().ok()?;
            if !meta.is_file() {
                return None;
            }
            let modified_utc = meta
                .modified()
                .ok()
                .map(DateTime::<Utc>::from)
                .map_or_else(String::new, |dt| dt.to_rfc3339());
            Some(BackupFileDto {
                filename: name,
                size_bytes: meta.len(),
                modified_utc,
            })
        })
        .collect();

    files.sort_by(|a, b| b.filename.cmp(&a.filename));
    files.truncate(limit);
    files
}

pub fn prune_old_backups(dir: &Path, keep_count: usize) -> usize {
    if keep_count == 0 {
        return 0;
    }
    let all = list_recent_backup_files(dir, usize::MAX);
    let mut pruned = 0usize;
    for entry in all.into_iter().skip(keep_count) {
        if std::fs::remove_file(dir.join(&entry.filename)).is_ok() {
            pruned += 1;
        }
    }
    pruned
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

    use super::*;

    #[tokio::test]
    async fn auto_backup_skips_when_unchanged_and_runs_when_db_changes() {
        let root =
            std::env::temp_dir().join(format!("itinerary_backup_test_{}", uuid::Uuid::new_v4()));
        let db_path = root.join("local_db.json");
        let backup_dir = root.join("backups");
        std::fs::create_dir_all(&root).unwrap();
        std::fs::write(&db_path, r#"{"events":[],"whitelist":[],"notes":"v1"}"#).unwrap();

        let mgr = BackupManager::new(BackupConfig {
            db_path: db_path.clone(),
            backup_dir: backup_dir.clone(),
            interval_secs: 0,
            keep_count: 2,
        });

        // First auto check creates backup (no prior fingerprint).
        let first = mgr.run_backup(false).await.unwrap();
        assert!(matches!(first, BackupRunOutcome::Created(_)));

        // Second auto check with NO changes must skip silently.
        let second = mgr.run_backup(false).await.unwrap();
        assert_eq!(second, BackupRunOutcome::SkippedUnchanged);

        // New manager instance after restart STILL skips when unchanged (sidecar).
        let mgr_restarted = BackupManager::new(BackupConfig {
            db_path: db_path.clone(),
            backup_dir: backup_dir.clone(),
            interval_secs: 0,
            keep_count: 2,
        });
        assert_eq!(
            mgr_restarted.run_backup(false).await.unwrap(),
            BackupRunOutcome::SkippedUnchanged
        );

        // Mutating local_db.json triggers a new dated backup.
        std::fs::write(&db_path, r#"{"events":[],"whitelist":[],"notes":"v2"}"#).unwrap();
        let third = mgr_restarted.run_backup(false).await.unwrap();
        assert!(matches!(third, BackupRunOutcome::Created(_)));

        let _ = std::fs::remove_dir_all(&root);
    }
}
