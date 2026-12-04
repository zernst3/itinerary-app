//! Compact Google Drive / local backup status card with a 1-click
//! **Back up now** button, composed onto the Admin Console.

use dioxus::prelude::*;

use crate::frontend::api;
use crate::frontend::login::get_token;
use crate::models::{BackupStatusDto, ManualBackupResultDto};

#[component]
pub fn BackupPanel() -> Element {
    let mut status_data = use_signal(|| Option::<BackupStatusDto>::None);
    let mut backing_up = use_signal(|| false);
    let mut banner = use_signal(|| Option::<Result<String, String>>::None);

    let load_status = move || async move {
        let tok = get_token();
        if let Ok(dto) =
            api::get_json_authed::<BackupStatusDto>("/api/backup/status", tok.as_deref()).await
        {
            status_data.set(Some(dto));
        }
    };

    let _init = use_resource(load_status);

    let on_backup_now = move |_| async move {
        if *backing_up.read() {
            return;
        }
        backing_up.set(true);
        banner.set(None);
        let tok = get_token();
        match api::post_empty::<ManualBackupResultDto>("/api/backup/now", tok.as_deref()).await {
            Ok(res) => {
                let prune_note = if res.pruned > 0 {
                    format!(" (pruned {} older)", res.pruned)
                } else {
                    String::new()
                };
                banner.set(Some(Ok(format!(
                    "Saved {} ({}){prune_note}.",
                    res.filename,
                    format_bytes(res.size_bytes)
                ))));
                load_status().await;
            }
            Err(e) => banner.set(Some(Err(format!("Backup failed: {e}")))),
        }
        backing_up.set(false);
    };

    rsx! {
        div { class: "admin-panel", style: "margin-top: 1.5rem;",
            h2 { style: "margin-bottom: 0.4rem;", "Automatic Backups (Google Drive)" }
            p { class: "muted-line", style: "margin-bottom: 0.75rem;",
                "Checks local_db.json periodically while open and writes a dated snapshot only when your itinerary has changed."
            }

            if let Some(snap) = status_data.read().clone() {
                {
                    let sched = if snap.interval_secs == 0 {
                        "Auto-backup paused (BACKUP_INTERVAL_SECS=0)".to_owned()
                    } else if snap.interval_secs % 60 == 0 {
                        format!("Auto-backup every {} min when changed", snap.interval_secs / 60)
                    } else {
                        format!("Auto-backup every {}s when changed", snap.interval_secs)
                    };
                    let latest = match (&snap.last_filename, snap.last_size_bytes) {
                        (Some(name), Some(sz)) => format!("{name} ({})", format_bytes(sz)),
                        _ => "No backups saved yet".to_owned(),
                    };
                    rsx! {
                        div { class: "muted-line", style: "margin-bottom: 0.35rem;",
                            strong { "Folder: " }
                            span { class: "mono", "{snap.backup_dir}" }
                        }
                        div { class: "muted-line", style: "margin-bottom: 0.35rem;",
                            strong { "Schedule: " }
                            "{sched} · Keeps latest {snap.keep_count} snapshots"
                        }
                        div { class: "muted-line", style: "margin-bottom: 0.75rem;",
                            strong { "Latest: " }
                            "{latest} — {snap.last_outcome}"
                        }
                        if let Some(err) = &snap.last_error {
                            div { class: "alert-box alert-error", "Last auto-backup error: {err}" }
                        }
                        div { class: "action-bar", style: "margin-bottom: 0.75rem;",
                            button {
                                class: "btn btn-secondary",
                                disabled: *backing_up.read(),
                                onclick: on_backup_now,
                                if *backing_up.read() { "Backing up..." } else { "Back up now" }
                            }
                        }
                        if let Some(res) = banner.read().clone() {
                            match res {
                                Ok(msg) => rsx! { div { class: "alert-box alert-ok", "{msg}" } },
                                Err(msg) => rsx! { div { class: "alert-box alert-error", "{msg}" } },
                            }
                        }
                        if !snap.recent_files.is_empty() {
                            div { class: "muted-line", style: "margin-top: 0.5rem;",
                                strong { "Recent snapshots: " }
                                for (i, f) in snap.recent_files.iter().take(5).enumerate() {
                                    span { key: "{f.filename}", class: "mono",
                                        if i > 0 { " · " }
                                        "{f.filename} ({format_bytes(f.size_bytes)})"
                                    }
                                }
                            }
                        }
                    }
                }
            } else {
                p { class: "muted-line", "Loading backup status..." }
            }
        }
    }
}

fn format_bytes(bytes: u64) -> String {
    const KIB: u64 = 1024;
    const MIB: u64 = 1024 * 1024;
    if bytes >= MIB {
        let tenths = (bytes * 10) / MIB;
        format!("{}.{} MB", tenths / 10, tenths % 10)
    } else if bytes >= KIB {
        let tenths = (bytes * 10) / KIB;
        format!("{}.{} KB", tenths / 10, tenths % 10)
    } else {
        format!("{bytes} B")
    }
}
