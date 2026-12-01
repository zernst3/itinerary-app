//! Local JSON persistence for `itinerary-app` (simple, zero cloud DB cost).
//!
//! Stores events and whitelist entries in a single human-readable JSON file
//! (`local_db.json`, gitignored). When `local_db.json` does not yet exist,
//! seeds anonymized demo events so the timeline works out of the box on first
//! launch without leaking personal travel history into git.

#[cfg(not(target_arch = "wasm32"))]
pub mod server_db {
    use crate::models::{EventType, ItineraryEvent, WhitelistEmail};
    use chrono::{TimeZone, Utc};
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
                        if let Ok(data) = serde_json::from_str::<LocalData>(&content) {
                            initial_data = data;
                        }
                    }
                }
            } else {
                // Anonymized sample trip seeded only into local_db.json (gitignored).
                initial_data.whitelist = vec![
                    WhitelistEmail {
                        email: "admin@example.com".to_owned(),
                        role: "admin".to_owned(),
                    },
                    WhitelistEmail {
                        email: "family@example.com".to_owned(),
                        role: "viewer".to_owned(),
                    },
                ];

                initial_data.events = demo_seed_events();

                if let Ok(content) = serde_json::to_string_pretty(&initial_data) {
                    if let Ok(mut file) = File::create(&file_path) {
                        let _ = file.write_all(content.as_bytes());
                    }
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
            let mut file = File::create(&self.file_path)?;
            file.write_all(content.as_bytes())?;
            Ok(())
        }
    }

    fn demo_seed_events() -> Vec<ItineraryEvent> {
        vec![
            ItineraryEvent {
                id: "demo-flight-1".to_owned(),
                title: "Outbound Flight (JFK -> LIS)".to_owned(),
                start_time: Utc.with_ymd_and_hms(2026, 10, 10, 22, 30, 0).single(),
                end_time: Utc.with_ymd_and_hms(2026, 10, 11, 5, 45, 0).single(),
                timezone: "America/New_York".to_owned(),
                location_name: "JFK Terminal 5".to_owned(),
                address: "JFK Access Rd, Queens, NY 11430".to_owned(),
                city: "New York, NY".to_owned(),
                who: "Sample Air SA101".to_owned(),
                booking_ref: "DEMO01".to_owned(),
                details: "Sample demo flight. Delete or replace with your real confirmations."
                    .to_owned(),
                event_type: EventType::Flight,
                source: "demo".to_owned(),
            },
            ItineraryEvent {
                id: "demo-stay-1".to_owned(),
                title: "Stay at Sample Guesthouse".to_owned(),
                start_time: Utc.with_ymd_and_hms(2026, 10, 11, 14, 0, 0).single(),
                end_time: Utc.with_ymd_and_hms(2026, 10, 15, 10, 0, 0).single(),
                timezone: "Europe/Lisbon".to_owned(),
                location_name: "Sample Guesthouse".to_owned(),
                address: "Rua Exemplo 10, 1100-001 Lisboa".to_owned(),
                city: "Lisbon, Portugal".to_owned(),
                who: "Host: Demo Host".to_owned(),
                booking_ref: "STAYDEMO".to_owned(),
                details: "Check-in after 3:00 PM local time.".to_owned(),
                event_type: EventType::Accommodation,
                source: "demo".to_owned(),
            },
        ]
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
