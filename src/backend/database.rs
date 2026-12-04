//! Local JSON persistence for `itinerary-app` (simple, zero cloud DB cost).
//!
//! Stores events, trip notes, and whitelist entries in a single human-readable
//! JSON file (`local_db.json`, gitignored). Starts cleanly empty on first run.

#[cfg(not(target_arch = "wasm32"))]
pub mod server_db {
    use crate::models::{ItineraryEvent, WhitelistEmail};
    use std::fs::File;
    use std::io::{Read, Write};
    use std::path::{Path, PathBuf};
    use std::sync::Arc;
    use tokio::sync::RwLock;

    #[async_trait::async_trait]
    pub trait ItineraryDb: Send + Sync {
        async fn get_events(&self) -> anyhow::Result<Vec<ItineraryEvent>>;
        async fn save_event(&self, event: ItineraryEvent) -> anyhow::Result<()>;
        async fn delete_event(&self, id: &str) -> anyhow::Result<()>;
        async fn is_whitelisted(&self, email: &str) -> anyhow::Result<Option<String>>;
        async fn add_whitelist(&self, email: &str, role: &str) -> anyhow::Result<()>;
        async fn get_notes(&self) -> anyhow::Result<String>;
        async fn save_notes(&self, notes: String) -> anyhow::Result<()>;
        fn local_file_path(&self) -> Option<PathBuf> {
            None
        }
    }

    #[derive(serde::Serialize, serde::Deserialize)]
    struct LocalData {
        events: Vec<ItineraryEvent>,
        whitelist: Vec<WhitelistEmail>,
        #[serde(default)]
        notes: String,
    }

    pub struct LocalJsonDb {
        file_path: PathBuf,
        state: Arc<RwLock<LocalData>>,
    }

    impl LocalJsonDb {
        pub fn new(file_path: impl Into<PathBuf>) -> Self {
            let file_path = file_path.into();
            let mut initial_data = LocalData {
                events: Vec::new(),
                whitelist: Vec::new(),
                notes: String::new(),
            };

            if file_path.exists() {
                if let Ok(mut file) = File::open(&file_path) {
                    let mut content = String::new();
                    if file.read_to_string(&mut content).is_ok() {
                        match serde_json::from_str::<LocalData>(&content) {
                            Ok(data) => initial_data = data,
                            Err(err) => {
                                // Corrupt-JSON safety guard: preserve the unparseable file
                                // under a timestamped `.corrupt-*` copy and log loudly so
                                // real travel data is never silently lost.
                                let ts = chrono::Utc::now().format("%Y%m%dT%H%M%SZ");
                                let corrupt_copy =
                                    file_path.with_extension(format!("corrupt-{ts}.json"));
                                let _ = std::fs::copy(&file_path, &corrupt_copy);
                                tracing::error!(
                                    error = %err,
                                    backup = %corrupt_copy.display(),
                                    "Failed to parse local_db.json; preserved corrupt copy instead of silently losing it"
                                );
                            }
                        }
                    }
                }
            } else if let Ok(content) = serde_json::to_string_pretty(&initial_data) {
                if let Ok(mut file) = File::create(&file_path) {
                    let _ = file.write_all(content.as_bytes());
                }
            }

            Self {
                file_path,
                state: Arc::new(RwLock::new(initial_data)),
            }
        }

        async fn save(&self) -> anyhow::Result<()> {
            let data = self.state.read().await;
            let content = serde_json::to_string_pretty(&*data)?;
            if let Some(parent) = Path::new(&self.file_path).parent() {
                if !parent.as_os_str().is_empty() {
                    std::fs::create_dir_all(parent)?;
                }
            }
            // Atomic write (.tmp -> rename) so an interrupted save or cloud sync
            // never leaves a half-written JSON file.
            let tmp_path = self.file_path.with_extension("json.tmp");
            {
                let mut file = File::create(&tmp_path)?;
                file.write_all(content.as_bytes())?;
                file.sync_all()?;
            }
            std::fs::rename(&tmp_path, &self.file_path)?;
            Ok(())
        }
    }

    #[async_trait::async_trait]
    impl ItineraryDb for LocalJsonDb {
        async fn get_events(&self) -> anyhow::Result<Vec<ItineraryEvent>> {
            let data = self.state.read().await;
            let mut events = data.events.clone();
            // Undated drafts bubble to top for admin attention, dated events in chronological order.
            events.sort_by_key(|e| (e.start_time.is_some(), e.start_time));
            Ok(events)
        }

        async fn save_event(&self, event: ItineraryEvent) -> anyhow::Result<()> {
            let mut data = self.state.write().await;
            data.events.retain(|e| e.id != event.id);
            data.events.push(event);
            data.events
                .sort_by_key(|e| (e.start_time.is_some(), e.start_time));
            drop(data);
            self.save().await?;
            Ok(())
        }

        async fn delete_event(&self, id: &str) -> anyhow::Result<()> {
            let mut data = self.state.write().await;
            data.events.retain(|e| e.id != id);
            drop(data);
            self.save().await?;
            Ok(())
        }

        async fn is_whitelisted(&self, email: &str) -> anyhow::Result<Option<String>> {
            let data = self.state.read().await;
            let normalized = email.trim().to_lowercase();
            let role = data
                .whitelist
                .iter()
                .find(|w| w.email.trim().to_lowercase() == normalized)
                .map(|w| w.role.clone());
            Ok(role)
        }

        async fn add_whitelist(&self, email: &str, role: &str) -> anyhow::Result<()> {
            let mut data = self.state.write().await;
            data.whitelist.retain(|w| w.email != email);
            data.whitelist.push(WhitelistEmail {
                email: email.to_owned(),
                role: role.to_owned(),
            });
            drop(data);
            self.save().await?;
            Ok(())
        }

        async fn get_notes(&self) -> anyhow::Result<String> {
            let data = self.state.read().await;
            Ok(data.notes.clone())
        }

        async fn save_notes(&self, notes: String) -> anyhow::Result<()> {
            let mut data = self.state.write().await;
            data.notes = notes;
            drop(data);
            self.save().await?;
            Ok(())
        }

        fn local_file_path(&self) -> Option<PathBuf> {
            Some(self.file_path.clone())
        }
    }
}
