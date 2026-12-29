//! Local JSON persistence for `itinerary-app` (simple, zero cloud DB cost).
//!
//! Stores events, trip notes, and whitelist entries in a single human-readable
//! JSON file (`local_db.json`, gitignored). Starts cleanly empty on first run.

#[cfg(not(target_arch = "wasm32"))]
pub mod server_db {
    use crate::backend::config::AppConfig;
    use crate::models::{
        CheckInReplyRecord, EmailDraftThread, EventStatus, ItineraryEvent, PushNotice,
        PushSubscriptionRecord, PushSubscriptionRole, Trip, WhitelistEmail,
    };
    use std::fs::File;
    use std::io::{Read, Write};
    use std::path::{Path, PathBuf};
    use std::sync::Arc;
    use tokio::sync::RwLock;

    pub const DEFAULT_TRIP_ID: &str = "default-trip";

    #[async_trait::async_trait]
    pub trait ItineraryDb: Send + Sync {
        async fn get_events(&self) -> anyhow::Result<Vec<ItineraryEvent>>;
        async fn save_event(&self, event: ItineraryEvent) -> anyhow::Result<()>;
        async fn delete_event(&self, id: &str) -> anyhow::Result<()>;
        async fn set_event_status(
            &self,
            id: &str,
            status: EventStatus,
            status_note: Option<String>,
        ) -> anyhow::Result<Option<ItineraryEvent>>;
        async fn get_trips(&self) -> anyhow::Result<Vec<Trip>>;
        async fn save_trip(&self, trip: Trip) -> anyhow::Result<()>;
        async fn get_push_subscriptions(&self) -> anyhow::Result<Vec<PushSubscriptionRecord>>;
        async fn save_push_subscription(&self, sub: PushSubscriptionRecord) -> anyhow::Result<()>;
        async fn remove_push_subscription(&self, endpoint: &str) -> anyhow::Result<()>;
        /// Remove only the `role` registration for `endpoint`, leaving any other
        /// role on the same device (admin vs family) subscribed.
        async fn remove_push_subscription_role(
            &self,
            endpoint: &str,
            role: PushSubscriptionRole,
        ) -> anyhow::Result<()>;
        async fn get_latest_push_notice(&self) -> anyhow::Result<Option<PushNotice>>;
        async fn get_latest_admin_notice(&self) -> anyhow::Result<Option<PushNotice>>;
        async fn get_push_history(&self) -> anyhow::Result<Vec<PushNotice>>;
        async fn get_admin_push_history(&self) -> anyhow::Result<Vec<PushNotice>>;
        async fn set_latest_push_notice(&self, notice: PushNotice) -> anyhow::Result<()>;
        async fn set_latest_admin_notice(&self, notice: PushNotice) -> anyhow::Result<()>;
        async fn get_checkin_replies(&self) -> anyhow::Result<Vec<CheckInReplyRecord>>;
        async fn add_checkin_reply(&self, reply: CheckInReplyRecord) -> anyhow::Result<()>;
        async fn get_last_notified_version(&self) -> anyhow::Result<Option<String>>;
        async fn set_last_notified_version(&self, version: String) -> anyhow::Result<()>;
        async fn get_or_create_calendar_feed_token(&self) -> anyhow::Result<String>;
        async fn is_whitelisted(&self, email: &str) -> anyhow::Result<Option<String>>;
        async fn add_whitelist(&self, email: &str, role: &str) -> anyhow::Result<()>;
        async fn get_notes(&self) -> anyhow::Result<String>;
        async fn save_notes(&self, notes: String) -> anyhow::Result<()>;
        async fn find_email_thread(
            &self,
            sender_email: &str,
            ref_id: Option<&str>,
            message_ids: &[String],
        ) -> anyhow::Result<Option<EmailDraftThread>>;
        async fn save_email_thread(&self, thread: EmailDraftThread) -> anyhow::Result<()>;
        async fn delete_email_thread(&self, id: &str) -> anyhow::Result<()>;
        async fn has_processed_email(&self, message_id: &str) -> anyhow::Result<bool>;
        async fn mark_email_processed(&self, message_id: &str) -> anyhow::Result<()>;
        fn local_file_path(&self) -> Option<PathBuf> {
            None
        }
    }

    #[derive(serde::Serialize, serde::Deserialize)]
    struct LocalData {
        #[serde(default)]
        trips: Vec<Trip>,
        events: Vec<ItineraryEvent>,
        whitelist: Vec<WhitelistEmail>,
        #[serde(default)]
        notes: String,
        #[serde(default)]
        push_subscriptions: Vec<PushSubscriptionRecord>,
        #[serde(default)]
        email_threads: Vec<EmailDraftThread>,
        #[serde(default)]
        processed_email_ids: Vec<String>,
        #[serde(default)]
        latest_push_notice: Option<PushNotice>,
        #[serde(default)]
        latest_admin_notice: Option<PushNotice>,
        #[serde(default)]
        push_history: Vec<PushNotice>,
        #[serde(default)]
        admin_push_history: Vec<PushNotice>,
        #[serde(default)]
        checkin_replies: Vec<CheckInReplyRecord>,
        #[serde(default)]
        last_notified_version: Option<String>,
        #[serde(default)]
        calendar_feed_token: Option<String>,
    }

    pub struct LocalJsonDb {
        file_path: PathBuf,
        state: Arc<RwLock<LocalData>>,
    }

    impl LocalJsonDb {
        pub fn new(file_path: impl Into<PathBuf>) -> Self {
            let file_path = file_path.into();
            let mut initial_data = LocalData {
                trips: Vec::new(),
                events: Vec::new(),
                whitelist: Vec::new(),
                notes: String::new(),
                push_subscriptions: Vec::new(),
                email_threads: Vec::new(),
                processed_email_ids: Vec::new(),
                latest_push_notice: None,
                latest_admin_notice: None,
                push_history: Vec::new(),
                admin_push_history: Vec::new(),
                checkin_replies: Vec::new(),
                last_notified_version: None,
                calendar_feed_token: None,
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

            // Synthesize default trip and backfill blank trip_ids in memory without
            // mutating an existing local_db.json on disk until an explicit write occurs.
            if initial_data.trips.is_empty() {
                initial_data.trips.push(Trip {
                    id: DEFAULT_TRIP_ID.to_owned(),
                    name: "Upcoming Trip".to_owned(),
                    start_date: String::new(),
                    end_date: String::new(),
                    notes: initial_data.notes.clone(),
                    ai_context: String::new(),
                    share_token: String::new(),
                    share_hide_private_notes: true,
                    parent_trip_id: String::new(),
                });
            }
            let fallback_trip_id = initial_data
                .trips
                .first()
                .map_or_else(|| DEFAULT_TRIP_ID.to_owned(), |t| t.id.clone());
            for ev in &mut initial_data.events {
                if ev.trip_id.trim().is_empty() {
                    ev.trip_id = fallback_trip_id.clone();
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

        async fn save_event(&self, mut event: ItineraryEvent) -> anyhow::Result<()> {
            let mut data = self.state.write().await;
            if event.trip_id.trim().is_empty() {
                event.trip_id = data
                    .trips
                    .first()
                    .map_or_else(|| DEFAULT_TRIP_ID.to_owned(), |t| t.id.clone());
            }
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

        async fn set_event_status(
            &self,
            id: &str,
            status: EventStatus,
            status_note: Option<String>,
        ) -> anyhow::Result<Option<ItineraryEvent>> {
            let mut data = self.state.write().await;
            let Some(ev) = data.events.iter_mut().find(|e| e.id == id) else {
                return Ok(None);
            };
            let was_canceled = ev.status == EventStatus::Canceled;
            ev.status = status;
            if let Some(note) = status_note {
                ev.status_note = note.trim().to_owned();
            } else if was_canceled && status == EventStatus::Scheduled {
                // Restoring a canceled event clears the old cancellation note & check-in state.
                ev.status_note.clear();
                if ev.check_in_status == crate::models::CheckInStatus::Canceled {
                    ev.check_in_status = crate::models::CheckInStatus::Pending;
                }
            }
            let updated = ev.clone();
            drop(data);
            self.save().await?;
            Ok(Some(updated))
        }

        async fn get_trips(&self) -> anyhow::Result<Vec<Trip>> {
            let data = self.state.read().await;
            let mut trips = data.trips.clone();
            trips.sort_by(|a, b| {
                (a.start_date.is_empty(), &a.start_date, &a.name).cmp(&(
                    b.start_date.is_empty(),
                    &b.start_date,
                    &b.name,
                ))
            });
            Ok(trips)
        }

        async fn save_trip(&self, mut trip: Trip) -> anyhow::Result<()> {
            let mut data = self.state.write().await;
            if trip.id.trim().is_empty() {
                trip.id = format!("trip-{}", uuid::Uuid::new_v4());
            }
            if trip.id == DEFAULT_TRIP_ID {
                data.notes = trip.notes.clone();
            }
            data.trips.retain(|t| t.id != trip.id);
            data.trips.push(trip);
            drop(data);
            self.save().await?;
            Ok(())
        }

        async fn get_push_subscriptions(&self) -> anyhow::Result<Vec<PushSubscriptionRecord>> {
            let data = self.state.read().await;
            Ok(data.push_subscriptions.clone())
        }

        async fn save_push_subscription(&self, sub: PushSubscriptionRecord) -> anyhow::Result<()> {
            let mut data = self.state.write().await;
            data.push_subscriptions
                .retain(|s| !(s.endpoint == sub.endpoint && s.role == sub.role));
            data.push_subscriptions.push(sub);
            drop(data);
            self.save().await?;
            Ok(())
        }

        async fn remove_push_subscription(&self, endpoint: &str) -> anyhow::Result<()> {
            let mut data = self.state.write().await;
            let before = data.push_subscriptions.len();
            data.push_subscriptions.retain(|s| s.endpoint != endpoint);
            let changed = data.push_subscriptions.len() != before;
            drop(data);
            if changed {
                self.save().await?;
            }
            Ok(())
        }

        async fn remove_push_subscription_role(
            &self,
            endpoint: &str,
            role: PushSubscriptionRole,
        ) -> anyhow::Result<()> {
            let mut data = self.state.write().await;
            let before = data.push_subscriptions.len();
            data.push_subscriptions
                .retain(|s| !(s.endpoint == endpoint && s.role == role));
            let changed = data.push_subscriptions.len() != before;
            drop(data);
            if changed {
                self.save().await?;
            }
            Ok(())
        }

        async fn get_latest_push_notice(&self) -> anyhow::Result<Option<PushNotice>> {
            let data = self.state.read().await;
            Ok(data
                .push_history
                .first()
                .cloned()
                .or_else(|| data.latest_push_notice.clone()))
        }

        async fn get_latest_admin_notice(&self) -> anyhow::Result<Option<PushNotice>> {
            let data = self.state.read().await;
            Ok(data
                .admin_push_history
                .first()
                .cloned()
                .or_else(|| data.latest_admin_notice.clone()))
        }

        async fn get_admin_push_history(&self) -> anyhow::Result<Vec<PushNotice>> {
            let data = self.state.read().await;
            if !data.admin_push_history.is_empty() {
                return Ok(data.admin_push_history.clone());
            }
            Ok(data.latest_admin_notice.iter().cloned().collect())
        }

        async fn set_latest_admin_notice(&self, mut notice: PushNotice) -> anyhow::Result<()> {
            if notice.id.trim().is_empty() {
                notice.id = uuid::Uuid::new_v4().to_string();
            }
            let mut data = self.state.write().await;
            data.latest_admin_notice = Some(notice.clone());
            data.admin_push_history.insert(0, notice);
            data.admin_push_history.truncate(50);
            drop(data);
            self.save().await?;
            Ok(())
        }

        async fn get_push_history(&self) -> anyhow::Result<Vec<PushNotice>> {
            let data = self.state.read().await;
            if !data.push_history.is_empty() {
                return Ok(data.push_history.clone());
            }
            Ok(data.latest_push_notice.iter().cloned().collect())
        }

        async fn set_latest_push_notice(&self, mut notice: PushNotice) -> anyhow::Result<()> {
            if notice.id.trim().is_empty() {
                notice.id = uuid::Uuid::new_v4().to_string();
            }
            let mut data = self.state.write().await;
            data.latest_push_notice = Some(notice.clone());
            data.push_history.insert(0, notice);
            if data.push_history.len() > 50 {
                data.push_history.truncate(50);
            }
            drop(data);
            self.save().await
        }

        async fn get_last_notified_version(&self) -> anyhow::Result<Option<String>> {
            let data = self.state.read().await;
            Ok(data.last_notified_version.clone())
        }

        async fn set_last_notified_version(&self, version: String) -> anyhow::Result<()> {
            let mut data = self.state.write().await;
            data.last_notified_version = Some(version);
            drop(data);
            self.save().await
        }

        async fn get_or_create_calendar_feed_token(&self) -> anyhow::Result<String> {
            {
                let data = self.state.read().await;
                if let Some(ref tok) = data.calendar_feed_token {
                    if !tok.trim().is_empty() {
                        return Ok(tok.clone());
                    }
                }
            }
            let token = format!(
                "{}{}",
                uuid::Uuid::new_v4().simple(),
                uuid::Uuid::new_v4().simple()
            );
            let mut data = self.state.write().await;
            if let Some(ref tok) = data.calendar_feed_token {
                if !tok.trim().is_empty() {
                    return Ok(tok.clone());
                }
            }
            data.calendar_feed_token = Some(token.clone());
            drop(data);
            self.save().await?;
            Ok(token)
        }

        async fn is_whitelisted(&self, email: &str) -> anyhow::Result<Option<String>> {
            let normalized = email.trim().to_lowercase();
            if normalized.is_empty() {
                return Ok(None);
            }
            // Bootstrap verified admin emails from `ADMIN_EMAILS` env var
            // (comma-separated) so a fresh Azure deployment works immediately
            // without manual DB seeding.
            if let Ok(env_admins) = std::env::var("ADMIN_EMAILS") {
                if env_admins
                    .split(',')
                    .map(|s| s.trim().to_lowercase())
                    .any(|a| !a.is_empty() && a == normalized)
                {
                    return Ok(Some("admin".to_owned()));
                }
            }
            let data = self.state.read().await;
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

        async fn get_checkin_replies(&self) -> anyhow::Result<Vec<CheckInReplyRecord>> {
            let data = self.state.read().await;
            Ok(data.checkin_replies.clone())
        }

        async fn add_checkin_reply(&self, reply: CheckInReplyRecord) -> anyhow::Result<()> {
            let mut data = self.state.write().await;
            data.checkin_replies.insert(0, reply);
            data.checkin_replies.truncate(50);
            drop(data);
            self.save().await?;
            Ok(())
        }

        async fn save_notes(&self, notes: String) -> anyhow::Result<()> {
            let mut data = self.state.write().await;
            data.notes = notes.clone();
            if let Some(def) = data.trips.iter_mut().find(|t| t.id == DEFAULT_TRIP_ID) {
                def.notes = notes;
            }
            drop(data);
            self.save().await?;
            Ok(())
        }

        async fn find_email_thread(
            &self,
            sender_email: &str,
            ref_id: Option<&str>,
            message_ids: &[String],
        ) -> anyhow::Result<Option<EmailDraftThread>> {
            let cfg = AppConfig::from_env();
            let sender_norm = sender_email.trim().to_lowercase();
            let ref_norm = ref_id.map(|r| r.trim().to_lowercase());
            let cutoff = chrono::Utc::now() - chrono::Duration::hours(cfg.email_thread_ttl_hours);
            let data = self.state.read().await;

            if let Some(ref_key) = ref_norm.as_deref() {
                if let Some(found) = data.email_threads.iter().find(|t| {
                    t.updated_at >= cutoff
                        && t.sender_email.eq_ignore_ascii_case(&sender_norm)
                        && t.id.eq_ignore_ascii_case(ref_key)
                }) {
                    return Ok(Some(found.clone()));
                }
            }

            if !message_ids.is_empty() {
                if let Some(found) = data.email_threads.iter().rev().find(|t| {
                    t.updated_at >= cutoff
                        && t.sender_email.eq_ignore_ascii_case(&sender_norm)
                        && t.message_ids.iter().any(|stored| {
                            message_ids
                                .iter()
                                .any(|incoming| stored.eq_ignore_ascii_case(incoming))
                        })
                }) {
                    return Ok(Some(found.clone()));
                }
            }

            Ok(None)
        }

        async fn save_email_thread(&self, thread: EmailDraftThread) -> anyhow::Result<()> {
            let cfg = AppConfig::from_env();
            let cutoff = chrono::Utc::now() - chrono::Duration::hours(cfg.email_thread_ttl_hours);
            let mut data = self.state.write().await;
            data.email_threads
                .retain(|t| t.updated_at >= cutoff && !t.id.eq_ignore_ascii_case(&thread.id));
            data.email_threads.push(thread);
            if data.email_threads.len() > cfg.email_thread_max_active {
                let excess = data.email_threads.len() - cfg.email_thread_max_active;
                data.email_threads.drain(0..excess);
            }
            drop(data);
            self.save().await?;
            Ok(())
        }

        async fn delete_email_thread(&self, id: &str) -> anyhow::Result<()> {
            let mut data = self.state.write().await;
            let before = data.email_threads.len();
            data.email_threads
                .retain(|t| !t.id.eq_ignore_ascii_case(id));
            let changed = data.email_threads.len() != before;
            drop(data);
            if changed {
                self.save().await?;
            }
            Ok(())
        }

        async fn has_processed_email(&self, message_id: &str) -> anyhow::Result<bool> {
            let trimmed = message_id.trim();
            if trimmed.is_empty() {
                return Ok(false);
            }
            let data = self.state.read().await;
            Ok(data
                .processed_email_ids
                .iter()
                .any(|id| id.eq_ignore_ascii_case(trimmed)))
        }

        async fn mark_email_processed(&self, message_id: &str) -> anyhow::Result<()> {
            let trimmed = message_id.trim();
            if trimmed.is_empty() {
                return Ok(());
            }
            let max_ids = AppConfig::from_env().email_dedup_max_ids;
            let mut data = self.state.write().await;
            if data
                .processed_email_ids
                .iter()
                .any(|id| id.eq_ignore_ascii_case(trimmed))
            {
                return Ok(());
            }
            data.processed_email_ids.push(trimmed.to_owned());
            if data.processed_email_ids.len() > max_ids {
                let excess = data.processed_email_ids.len() - max_ids;
                data.processed_email_ids.drain(0..excess);
            }
            drop(data);
            self.save().await?;
            Ok(())
        }

        fn local_file_path(&self) -> Option<PathBuf> {
            Some(self.file_path.clone())
        }
    }

    #[cfg(test)]
    mod tests {
        #![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

        use super::*;

        #[tokio::test]
        async fn legacy_db_synthesizes_default_trip_in_memory_without_rewriting_disk() {
            let tmp = std::env::temp_dir()
                .join(format!("itinerary_legacy_db_{}.json", uuid::Uuid::new_v4()));
            let legacy_json = r#"{
  "events": [
    {
      "id": "ev-legacy",
      "title": "Flight JFK -> FCO",
      "event_type": "flight",
      "source": "ai"
    }
  ],
  "whitelist": [],
  "notes": "Call WhatsApp"
}"#;
            std::fs::write(&tmp, legacy_json).unwrap();

            let db = LocalJsonDb::new(&tmp);
            // File on disk must remain untouched until an explicit write occurs.
            assert_eq!(std::fs::read_to_string(&tmp).unwrap(), legacy_json);

            let trips = db.get_trips().await.unwrap();
            assert_eq!(trips.len(), 1);
            assert_eq!(trips[0].id, DEFAULT_TRIP_ID);
            assert_eq!(trips[0].notes, "Call WhatsApp");

            let events = db.get_events().await.unwrap();
            assert_eq!(events.len(), 1);
            assert_eq!(events[0].trip_id, DEFAULT_TRIP_ID);

            // Soft-cancel persists status and status_note cleanly.
            let updated = db
                .set_event_status(
                    "ev-legacy",
                    EventStatus::Canceled,
                    Some("Rebooked next day".to_owned()),
                )
                .await
                .unwrap()
                .unwrap();
            assert_eq!(updated.status, EventStatus::Canceled);
            assert_eq!(updated.status_note, "Rebooked next day");

            // Restoring a canceled event clears the stale cancellation note.
            let restored = db
                .set_event_status("ev-legacy", EventStatus::Scheduled, None)
                .await
                .unwrap()
                .unwrap();
            assert_eq!(restored.status, EventStatus::Scheduled);
            assert!(restored.status_note.is_empty());

            let _ = std::fs::remove_file(&tmp);
        }

        #[tokio::test]
        async fn push_subscriptions_allow_both_admin_and_family_roles_on_same_device() {
            use crate::models::PushSubscriptionRole;

            let tmp = std::env::temp_dir().join(format!(
                "itinerary_push_roles_{}.json",
                uuid::Uuid::new_v4()
            ));
            let db = LocalJsonDb::new(&tmp);
            let shared_endpoint = "https://fcm.googleapis.com/fcm/send/device-123".to_owned();

            db.save_push_subscription(PushSubscriptionRecord {
                id: "sub-admin".to_owned(),
                role: PushSubscriptionRole::Admin,
                endpoint: shared_endpoint.clone(),
                p256dh: "k1".to_owned(),
                auth: "a1".to_owned(),
                label: "Pixel Admin".to_owned(),
                created_at: chrono::Utc::now().to_rfc3339(),
                trip_id: None,
            })
            .await
            .unwrap();

            db.save_push_subscription(PushSubscriptionRecord {
                id: "sub-family".to_owned(),
                role: PushSubscriptionRole::Family,
                endpoint: shared_endpoint.clone(),
                p256dh: "k1".to_owned(),
                auth: "a1".to_owned(),
                label: "Pixel Family".to_owned(),
                created_at: chrono::Utc::now().to_rfc3339(),
                trip_id: None,
            })
            .await
            .unwrap();

            // Re-registering Admin deduplicates only Admin, leaving Family intact.
            db.save_push_subscription(PushSubscriptionRecord {
                id: "sub-admin-2".to_owned(),
                role: PushSubscriptionRole::Admin,
                endpoint: shared_endpoint,
                p256dh: "k2".to_owned(),
                auth: "a2".to_owned(),
                label: "Pixel Admin Refreshed".to_owned(),
                created_at: chrono::Utc::now().to_rfc3339(),
                trip_id: None,
            })
            .await
            .unwrap();

            let subs = db.get_push_subscriptions().await.unwrap();
            assert_eq!(subs.len(), 2);
            assert!(subs.iter().any(|s| s.role == PushSubscriptionRole::Admin));
            assert!(subs.iter().any(|s| s.role == PushSubscriptionRole::Family));

            // Unsubscribing Admin on this device must keep the Family registration.
            db.remove_push_subscription_role(
                "https://fcm.googleapis.com/fcm/send/device-123",
                PushSubscriptionRole::Admin,
            )
            .await
            .unwrap();
            let subs = db.get_push_subscriptions().await.unwrap();
            assert_eq!(subs.len(), 1);
            assert_eq!(subs[0].role, PushSubscriptionRole::Family);

            let _ = std::fs::remove_file(&tmp);
        }

        #[tokio::test]
        async fn persists_calendar_token_whitelist_processed_emails_and_push_history_across_reloads(
        ) {
            let tmp = std::env::temp_dir().join(format!(
                "itinerary_db_persist_{}.json",
                uuid::Uuid::new_v4()
            ));
            let db = LocalJsonDb::new(&tmp);

            // Calendar feed token is generated once and stays stable across restarts.
            let tok1 = db.get_or_create_calendar_feed_token().await.unwrap();
            assert_eq!(tok1.len(), 64);
            let tok2 = db.get_or_create_calendar_feed_token().await.unwrap();
            assert_eq!(tok1, tok2);

            // Whitelist lookup is case-insensitive & trims whitespace.
            db.add_whitelist("  Zach@Example.COM ", "admin")
                .await
                .unwrap();
            assert_eq!(
                db.is_whitelisted("zach@example.com")
                    .await
                    .unwrap()
                    .as_deref(),
                Some("admin")
            );
            assert!(db
                .is_whitelisted("stranger@example.com")
                .await
                .unwrap()
                .is_none());

            // Processed email IDs prevent duplicate Mailgun webhook ingestion.
            assert!(!db.has_processed_email("<msg-1@mail>").await.unwrap());
            db.mark_email_processed("<msg-1@mail>").await.unwrap();
            assert!(db.has_processed_email("<msg-1@mail>").await.unwrap());

            // Push history retains newest-first order and persists to disk.
            for i in 0..3 {
                db.set_latest_push_notice(PushNotice {
                    id: format!("n-{i}"),
                    title: format!("Notice {i}"),
                    body: format!("Body {i}"),
                    url: "/".to_owned(),
                    tag: "test".to_owned(),
                    image: None,
                    created_at: chrono::Utc::now(),
                })
                .await
                .unwrap();
            }

            // Reload from disk into a fresh LocalJsonDb instance.
            let reloaded = LocalJsonDb::new(&tmp);
            assert_eq!(
                reloaded.get_or_create_calendar_feed_token().await.unwrap(),
                tok1
            );
            assert!(reloaded.has_processed_email("<msg-1@mail>").await.unwrap());
            let history = reloaded.get_push_history().await.unwrap();
            assert_eq!(history.len(), 3);
            assert_eq!(history[0].id, "n-2");

            let _ = std::fs::remove_file(&tmp);
        }
    }
}
