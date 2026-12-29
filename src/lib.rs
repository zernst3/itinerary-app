pub mod frontend;
pub mod models;
pub mod routes;

// Backend server modules (cfg-gated, compiled only for native server)
#[cfg(not(target_arch = "wasm32"))]
pub mod backend;

use dioxus::prelude::*;
use routes::Route;

/// FNV-1a hash of the stylesheet, computed at compile time. Appended to the
/// stylesheet URL so every CSS change gets a new URL and phones never keep
/// rendering with a stale cached copy.
const STYLESHEET_VERSION: u64 = {
    let bytes = include_str!("../assets/styles/index.css").as_bytes();
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    let mut i = 0;
    while i < bytes.len() {
        hash ^= bytes[i] as u64;
        hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
        i += 1;
    }
    hash
};

/// Root App component rendering the Dioxus Router + PWA metadata.
#[component]
pub fn App() -> Element {
    use_effect(move || {
        #[cfg(target_arch = "wasm32")]
        {
            let _ = dioxus::document::eval(
                "if ('serviceWorker' in navigator) { navigator.serviceWorker.register('/sw.js').catch(() => {}); }",
            );
        }
    });

    rsx! {
        document::Stylesheet { href: "/static/styles/index.css?v={STYLESHEET_VERSION:x}" }
        document::Link { rel: "manifest", href: "/static/manifest.json" }
        document::Link { rel: "apple-touch-icon", href: "/static/icons/apple-touch-icon.png" }
        document::Meta { name: "theme-color", content: "#003135" }
        Router::<Route> {}
    }
}

// =========================================================================
// SERVER-ONLY ROUTER & ROUTE HANDLERS
// =========================================================================
#[cfg(not(target_arch = "wasm32"))]
pub mod server {
    use std::path::PathBuf;
    use std::sync::Arc;

    use axum::{
        extract::{Path, State},
        http::{header, StatusCode},
        response::IntoResponse,
        routing::{delete, get, post},
        Json, Router,
    };
    use dioxus::server::{render_handler, DioxusRouterExt, FullstackState, ServeConfig};
    use tower_http::services::ServeDir;

    use crate::backend::ai_client::{
        filter_context_by_lookback, parse_chat_turn, parse_text_to_events,
    };
    use crate::backend::auth::auth_service::{is_local_dev, verify_jwt};
    use crate::backend::backup::{BackupConfig, BackupManager, BackupRunOutcome};
    use crate::backend::calendar_feed::{build_ical_feed, tokens_equal_ct};
    use crate::backend::checkin_push::{
        dispatch_web_pushes, evaluate_checkin_reminders, ReminderPolicy, VapidConfig,
    };
    use crate::backend::config::AppConfig;
    use crate::backend::database::server_db::{ItineraryDb, LocalJsonDb, DEFAULT_TRIP_ID};
    use crate::backend::flight_watcher::{spawn_flight_watcher, FlightStatusCache};
    use crate::backend::github_sync::{push_encrypted_snapshot_to_github, GitHubSyncConfig};
    use crate::backend::inbox::{
        archive_processed_file, list_pending_files, read_confirmation_text,
    };
    use crate::backend::merge::{
        apply_incoming_events, apply_incoming_events_with_policy, detect_policy_conflicts,
        IncomingEvent,
    };
    use crate::backend::publish::{
        publish_encrypted_snapshot, publish_encrypted_snapshot_with_calendar,
    };
    use crate::models::{
        AdminBroadcastRequest, AdminBroadcastResponse, ChatRequest, ChatResponse, CheckInAction,
        CheckInRequest, CheckInResponse, CheckInStatus, CronCheckInSummary, EventStatus,
        EventStatusUpdateRequest, InboxScanResponse, ItineraryEvent, PendingDraftItem,
        PublishResponse, PushNotice, PushSubscribeRequest, PushSubscriptionRecord,
        PushSubscriptionRole, Trip, TripNotes,
    };
    use crate::App;

    /// Enforce admin JWT unless running in local-only mode (`LOCAL_DEV=true`).
    fn authorize_admin(headers: &axum::http::HeaderMap) -> Result<String, StatusCode> {
        if is_local_dev() {
            return Ok("local-admin".to_owned());
        }

        let auth_header = headers
            .get(header::AUTHORIZATION)
            .and_then(|h| h.to_str().ok())
            .ok_or(StatusCode::UNAUTHORIZED)?;

        let token = auth_header
            .strip_prefix("Bearer ")
            .ok_or(StatusCode::UNAUTHORIZED)?;
        let session = verify_jwt(token).ok_or(StatusCode::UNAUTHORIZED)?;

        if session.role != "admin" {
            return Err(StatusCode::FORBIDDEN);
        }

        Ok(session.email)
    }

    /// Enforce viewer-or-admin JWT when `LOCAL_DEV=false`.
    fn authorize_viewer(headers: &axum::http::HeaderMap) -> Result<String, StatusCode> {
        if is_local_dev() {
            return Ok("local-viewer".to_owned());
        }
        let auth_header = headers
            .get(header::AUTHORIZATION)
            .and_then(|h| h.to_str().ok())
            .ok_or(StatusCode::UNAUTHORIZED)?;
        let token = auth_header
            .strip_prefix("Bearer ")
            .ok_or(StatusCode::UNAUTHORIZED)?;
        let session = verify_jwt(token).ok_or(StatusCode::UNAUTHORIZED)?;
        Ok(session.email)
    }

    /// Re-encrypt and publish the family viewer snapshot after an admin change,
    /// so `/itinerary.enc.json` never lags the database. No-op (returns
    /// `(false, None)`) when `ITINERARY_VIEWER_PASSPHRASE` is unset or too short.
    async fn republish_snapshot(db: &Arc<dyn ItineraryDb>) -> (bool, Option<String>) {
        let Ok(passphrase) = std::env::var("ITINERARY_VIEWER_PASSPHRASE") else {
            return (false, None);
        };
        if passphrase.trim().len() < 6 {
            return (false, None);
        }
        let events_now = db.get_events().await.unwrap_or_default();
        let trips_now = db.get_trips().await.unwrap_or_default();
        let notes_now = db.get_notes().await.unwrap_or_default();
        let traveler_name =
            std::env::var("ITINERARY_TRAVELER_NAME").unwrap_or_else(|_| "Zach".to_owned());
        let output_path = PathBuf::from(
            std::env::var("ITINERARY_PUBLISH_PATH")
                .unwrap_or_else(|_| "docs/itinerary.enc.json".to_owned()),
        );
        let calendar_token = db
            .get_or_create_calendar_feed_token()
            .await
            .unwrap_or_default();
        if let Err(e) = publish_encrypted_snapshot_with_calendar(
            &events_now,
            &trips_now,
            &notes_now,
            &output_path,
            passphrase.trim(),
            &traveler_name,
            None,
            None,
            &calendar_token,
        ) {
            tracing::error!("Auto-publish of family snapshot failed: {e:?}");
            return (false, None);
        }
        let push_message = match GitHubSyncConfig::from_env() {
            Some(gh_cfg) => match push_encrypted_snapshot_to_github(&gh_cfg, &output_path).await {
                Ok(m) => Some(m),
                Err(e) => Some(format!("GitHub sync failed: {e}")),
            },
            None => None,
        };
        (true, push_message)
    }

    async fn auth_mode_handler() -> impl IntoResponse {
        Json(serde_json::json!({ "local_dev": is_local_dev() }))
    }

    async fn get_notes_handler(
        State(db): State<Arc<dyn ItineraryDb>>,
        headers: axum::http::HeaderMap,
    ) -> impl IntoResponse {
        if let Err(status) = authorize_viewer(&headers) {
            return status.into_response();
        }
        match db.get_notes().await {
            Ok(notes) => (StatusCode::OK, Json(TripNotes { notes })).into_response(),
            Err(e) => {
                tracing::error!("Failed to read notes: {e:?}");
                (StatusCode::INTERNAL_SERVER_ERROR, "Database error").into_response()
            }
        }
    }

    async fn save_notes_handler(
        State(db): State<Arc<dyn ItineraryDb>>,
        headers: axum::http::HeaderMap,
        Json(payload): Json<TripNotes>,
    ) -> impl IntoResponse {
        if let Err(status) = authorize_admin(&headers) {
            return status.into_response();
        }
        match db.save_notes(payload.notes.clone()).await {
            Ok(()) => {
                republish_snapshot(&db).await;
                (StatusCode::OK, Json(payload)).into_response()
            }
            Err(e) => {
                tracing::error!("Failed to save notes: {e:?}");
                (StatusCode::INTERNAL_SERVER_ERROR, "Database error").into_response()
            }
        }
    }

    async fn get_events_handler(
        State(db): State<Arc<dyn ItineraryDb>>,
        headers: axum::http::HeaderMap,
    ) -> impl IntoResponse {
        if let Err(status) = authorize_viewer(&headers) {
            return status.into_response();
        }
        match db.get_events().await {
            Ok(events) => (StatusCode::OK, Json(events)).into_response(),
            Err(e) => {
                tracing::error!("Failed to get events: {e:?}");
                (StatusCode::INTERNAL_SERVER_ERROR, "Database error").into_response()
            }
        }
    }

    /// Whether a `Family` push subscription should receive a notification for
    /// `event_trip_id`:
    /// - Full-itinerary family subscribers (`sub.trip_id == None`) receive all
    ///   trip notifications and global broadcasts.
    /// - Shared-trip subscribers (`sub.trip_id == Some(root)`) receive ONLY
    ///   notifications whose `event_trip_id` falls within `root` or any of
    ///   `root`'s sub-trips (`parent_trip_id` descendants).
    #[must_use]
    pub fn should_deliver_push(
        sub: &PushSubscriptionRecord,
        event_trip_id: Option<&str>,
        trips: &[Trip],
    ) -> bool {
        if sub.role != PushSubscriptionRole::Family {
            return false;
        }
        match sub.trip_id.as_deref() {
            None => true,
            Some(sub_root_trip) => match event_trip_id {
                Some(ev_tid) if !ev_tid.trim().is_empty() => {
                    crate::models::scoped_trip_ids(sub_root_trip, trips).contains(ev_tid)
                }
                _ => false,
            },
        }
    }

    async fn notify_family_subscribers(
        db: &Arc<dyn ItineraryDb>,
        notice: PushNotice,
        reason: &str,
        event_trip_id: Option<&str>,
    ) -> (usize, usize) {
        let _ = db.set_latest_push_notice(notice).await;
        let trips = db.get_trips().await.unwrap_or_default();
        let family_subs: Vec<PushSubscriptionRecord> = db
            .get_push_subscriptions()
            .await
            .unwrap_or_default()
            .into_iter()
            .filter(|s| should_deliver_push(s, event_trip_id, &trips))
            .collect();
        let (notified, expired) = dispatch_web_pushes(&family_subs, reason).await;
        let pruned = expired.len();
        for dead in expired {
            let _ = db.remove_push_subscription(&dead).await;
        }
        (notified, pruned)
    }

    #[derive(serde::Deserialize, Default)]
    struct PushLatestQuery {
        #[serde(default)]
        endpoint: Option<String>,
    }

    async fn push_latest_handler(
        State(db): State<Arc<dyn ItineraryDb>>,
        axum::extract::Query(q): axum::extract::Query<PushLatestQuery>,
    ) -> impl IntoResponse {
        let family_notice = db.get_latest_push_notice().await.ok().flatten();
        let is_admin_device = if let Some(ep) = q.endpoint.as_deref() {
            db.get_push_subscriptions()
                .await
                .unwrap_or_default()
                .iter()
                .any(|s| s.endpoint == ep && s.role == PushSubscriptionRole::Admin)
        } else {
            false
        };
        let notice = if is_admin_device {
            let admin_notice = db.get_latest_admin_notice().await.ok().flatten();
            match (admin_notice, family_notice) {
                (Some(a), Some(f)) => {
                    if a.created_at >= f.created_at {
                        Some(a)
                    } else {
                        Some(f)
                    }
                }
                (Some(a), None) => Some(a),
                (None, f) => f,
            }
        } else {
            family_notice
        };
        ([(header::CACHE_CONTROL, "no-store")], Json(notice))
    }

    async fn push_history_handler(State(db): State<Arc<dyn ItineraryDb>>) -> impl IntoResponse {
        let history = db.get_push_history().await.unwrap_or_default();
        ([(header::CACHE_CONTROL, "no-store")], Json(history))
    }

    async fn flight_status_handler(
        axum::Extension(cache): axum::Extension<FlightStatusCache>,
        Path(id): Path<String>,
    ) -> impl IntoResponse {
        let snap = cache.get(&id).await;
        ([(header::CACHE_CONTROL, "no-store")], Json(snap))
    }

    async fn calendar_feed_handler(
        State(db): State<Arc<dyn ItineraryDb>>,
        Path(raw_token): Path<String>,
    ) -> impl IntoResponse {
        let supplied = raw_token.strip_suffix(".ics").unwrap_or(&raw_token);
        let Ok(expected) = db.get_or_create_calendar_feed_token().await else {
            return (StatusCode::INTERNAL_SERVER_ERROR, "Calendar unavailable").into_response();
        };
        if !tokens_equal_ct(&expected, supplied) {
            return (StatusCode::NOT_FOUND, "Calendar not found").into_response();
        }
        let events = db.get_events().await.unwrap_or_default();
        let traveler_name =
            std::env::var("ITINERARY_TRAVELER_NAME").unwrap_or_else(|_| "Zach".to_owned());
        let ics = build_ical_feed(&traveler_name, &events, chrono::Utc::now());
        (
            StatusCode::OK,
            [
                (header::CONTENT_TYPE, "text/calendar; charset=utf-8"),
                (header::CACHE_CONTROL, "no-cache"),
            ],
            ics,
        )
            .into_response()
    }

    async fn admin_broadcast_handler(
        State(db): State<Arc<dyn ItineraryDb>>,
        headers: axum::http::HeaderMap,
        Json(req): Json<AdminBroadcastRequest>,
    ) -> impl IntoResponse {
        if let Err(status) = authorize_admin(&headers) {
            return status.into_response();
        }
        let body = req.message.trim().to_owned();
        if body.is_empty() || body.chars().count() > 240 {
            return (
                StatusCode::BAD_REQUEST,
                "Message must be between 1 and 240 characters.",
            )
                .into_response();
        }
        let title = if req.title.trim().is_empty() {
            "Update from Zachary".to_owned()
        } else {
            req.title.trim().chars().take(80).collect()
        };
        let notice = PushNotice {
            id: uuid::Uuid::new_v4().to_string(),
            title,
            body,
            url: "/".to_owned(),
            tag: "itinerary-admin-broadcast".to_owned(),
            image: None,
            created_at: chrono::Utc::now(),
        };
        let (notified, pruned) =
            notify_family_subscribers(&db, notice, "admin:broadcast", None).await;
        (
            StatusCode::OK,
            Json(AdminBroadcastResponse { notified, pruned }),
        )
            .into_response()
    }

    async fn maybe_notify_deploy_update(db: Arc<dyn ItineraryDb>) {
        let current = std::env::var("CONTAINER_APP_REVISION")
            .ok()
            .filter(|s| !s.trim().is_empty())
            .or_else(|| {
                std::env::var("APP_BUILD_VERSION")
                    .ok()
                    .filter(|s| !s.trim().is_empty())
            });
        let Some(current) = current else {
            return;
        };
        let previous = db.get_last_notified_version().await.ok().flatten();
        if previous.as_deref() == Some(current.as_str()) {
            return;
        }
        if let Err(e) = db.set_last_notified_version(current.clone()).await {
            tracing::warn!(error = %e, "Failed to record deploy version");
            return;
        }
        // App updates no longer send OS push notifications to family; clients
        // detect the new version via /api/version and show an in-app Refresh toast.
        tracing::info!(revision = %current, "Recorded deploy version (in-app update toast only)");
    }

    async fn version_handler() -> impl IntoResponse {
        let version = std::env::var("CONTAINER_APP_REVISION")
            .ok()
            .filter(|s| !s.trim().is_empty())
            .or_else(|| {
                std::env::var("APP_BUILD_VERSION")
                    .ok()
                    .filter(|s| !s.trim().is_empty())
            })
            .unwrap_or_else(|| env!("CARGO_PKG_VERSION").to_owned());
        (
            [(header::CACHE_CONTROL, "no-store")],
            Json(serde_json::json!({ "version": version })),
        )
    }

    async fn checkin_reply_handler(
        State(db): State<Arc<dyn ItineraryDb>>,
        Path(id): Path<String>,
        Json(req): Json<crate::models::CheckInReplyRequest>,
    ) -> axum::response::Response {
        let events = db.get_events().await.unwrap_or_default();
        let event_title = events
            .iter()
            .find(|e| e.id == id)
            .map(|e| e.title.clone())
            .unwrap_or_else(|| "Itinerary Update".to_owned());

        let sender = {
            let s: String = req.sender_name.trim().chars().take(40).collect();
            if s.is_empty() {
                "Family".to_owned()
            } else {
                s
            }
        };
        let reaction = {
            let r: String = req.reaction.trim().chars().take(8).collect();
            if r.is_empty() {
                "👍".to_owned()
            } else {
                r
            }
        };
        let message: String = req.message.trim().chars().take(280).collect();

        let reply = crate::models::CheckInReplyRecord {
            id: uuid::Uuid::new_v4().to_string(),
            event_id: id.clone(),
            event_title: event_title.clone(),
            sender_name: sender.clone(),
            reaction: reaction.clone(),
            message: message.clone(),
            created_at: chrono::Utc::now(),
        };
        if let Err(e) = db.add_checkin_reply(reply.clone()).await {
            return (
                StatusCode::INTERNAL_SERVER_ERROR,
                format!("Failed to save reply: {e}"),
            )
                .into_response();
        }

        // Notify Admin (traveler) device(s) only — store an Admin-scoped PushNotice so
        // sw.js displays who replied & what they said without polluting family push_history.
        let body = if message.is_empty() {
            format!("{sender} acknowledged {event_title}")
        } else {
            format!("{event_title}: {message}")
        };
        let admin_notice = PushNotice {
            id: uuid::Uuid::new_v4().to_string(),
            title: format!("{reaction} {sender} replied"),
            body: body.clone(),
            url: "/admin".to_owned(),
            tag: format!("itinerary-admin-reply-{}", reply.id),
            image: None,
            created_at: chrono::Utc::now(),
        };
        let _ = db.set_latest_admin_notice(admin_notice).await;
        let admin_subs: Vec<PushSubscriptionRecord> = db
            .get_push_subscriptions()
            .await
            .unwrap_or_default()
            .into_iter()
            .filter(|s| s.role == PushSubscriptionRole::Admin)
            .collect();
        let (admin_notified, expired) =
            dispatch_web_pushes(&admin_subs, &format!("reply:{body}")).await;
        for dead in expired {
            let _ = db.remove_push_subscription(&dead).await;
        }

        Json(crate::models::CheckInReplyResponse {
            ok: true,
            reply,
            admin_notified,
        })
        .into_response()
    }

    async fn admin_replies_handler(
        State(db): State<Arc<dyn ItineraryDb>>,
        headers: axum::http::HeaderMap,
    ) -> axum::response::Response {
        if let Err(status) = authorize_admin(&headers) {
            return status.into_response();
        }
        let replies = db.get_checkin_replies().await.unwrap_or_default();
        ([(header::CACHE_CONTROL, "no-store")], Json(replies)).into_response()
    }

    async fn admin_notifications_handler(
        State(db): State<Arc<dyn ItineraryDb>>,
        headers: axum::http::HeaderMap,
    ) -> axum::response::Response {
        if let Err(status) = authorize_admin(&headers) {
            return status.into_response();
        }
        let history = db.get_admin_push_history().await.unwrap_or_default();
        ([(header::CACHE_CONTROL, "no-store")], Json(history)).into_response()
    }

    async fn upsert_event_handler(
        State(db): State<Arc<dyn ItineraryDb>>,
        headers: axum::http::HeaderMap,
        Json(mut event): Json<ItineraryEvent>,
    ) -> impl IntoResponse {
        if let Err(status) = authorize_admin(&headers) {
            return status.into_response();
        }
        let existing = db.get_events().await.unwrap_or_default();
        let prev = existing.iter().find(|e| e.id == event.id).cloned();
        let is_new = if event.id.trim().is_empty() {
            event.id = uuid::Uuid::new_v4().to_string();
            true
        } else {
            prev.is_none()
        };
        // Preserve any attached Live Postcard when editing other fields in /admin
        if let Some(old) = prev {
            if event.postcard_token.is_empty() && !old.postcard_token.is_empty() {
                event.postcard_token = old.postcard_token;
                if event.postcard_caption.is_empty() {
                    event.postcard_caption = old.postcard_caption.clone();
                }
                if event.postcard_taken_at.is_none() {
                    event.postcard_taken_at = old.postcard_taken_at;
                }
            }
            if event.postcard_image.is_empty() && !old.postcard_image.is_empty() {
                event.postcard_image = old.postcard_image;
                if event.postcard_caption.is_empty() {
                    event.postcard_caption = old.postcard_caption;
                }
                if event.postcard_taken_at.is_none() {
                    event.postcard_taken_at = old.postcard_taken_at;
                }
            }
            // Preserve private admin-only boarding passes / tickets when editing other fields
            if event.passes.is_empty() && !old.passes.is_empty() {
                event.passes = old.passes;
            }
        }
        if event.source.trim().is_empty() {
            event.source = "manual".to_owned();
        }
        match db.save_event(event.clone()).await {
            Ok(()) => {
                republish_snapshot(&db).await;
                if is_new && event.status != EventStatus::Canceled {
                    let notice = PushNotice {
                        id: uuid::Uuid::new_v4().to_string(),
                        title: "New Itinerary Event".to_owned(),
                        body: format!("New event added: {}", event.title),
                        url: format!("/?event={}", event.id),
                        tag: "itinerary-new-event".to_owned(),
                        image: None,
                        created_at: chrono::Utc::now(),
                    };
                    let _ = notify_family_subscribers(
                        &db,
                        notice,
                        "event:added",
                        Some(event.trip_id.as_str()),
                    )
                    .await;
                }
                (StatusCode::OK, Json(event)).into_response()
            }
            Err(e) => {
                tracing::error!("Failed to save event: {e:?}");
                (StatusCode::INTERNAL_SERVER_ERROR, "Database error").into_response()
            }
        }
    }

    async fn get_trips_handler(
        State(db): State<Arc<dyn ItineraryDb>>,
        headers: axum::http::HeaderMap,
    ) -> impl IntoResponse {
        if let Err(status) = authorize_viewer(&headers) {
            return status.into_response();
        }
        match db.get_trips().await {
            Ok(trips) => (StatusCode::OK, Json(trips)).into_response(),
            Err(e) => {
                tracing::error!("Failed to get trips: {e:?}");
                (StatusCode::INTERNAL_SERVER_ERROR, "Database error").into_response()
            }
        }
    }

    async fn upsert_trip_handler(
        State(db): State<Arc<dyn ItineraryDb>>,
        headers: axum::http::HeaderMap,
        Json(mut trip): Json<Trip>,
    ) -> impl IntoResponse {
        if let Err(status) = authorize_admin(&headers) {
            return status.into_response();
        }
        if trip.name.trim().is_empty() {
            return (StatusCode::BAD_REQUEST, "Trip name is required").into_response();
        }
        trip.name = trip.name.trim().to_owned();
        trip.parent_trip_id = trip.parent_trip_id.trim().to_owned();
        let existing_trips = db.get_trips().await.unwrap_or_default();
        if trip.id.trim().is_empty() {
            trip.id = format!("trip-{}", uuid::Uuid::new_v4());
        } else if let Some(prev) = existing_trips.iter().find(|t| t.id == trip.id) {
            if trip.share_token.is_empty() && !prev.share_token.is_empty() {
                trip.share_token = prev.share_token.clone();
                trip.share_hide_private_notes = prev.share_hide_private_notes;
            }
        }
        if !trip.parent_trip_id.is_empty() {
            let Some(parent) = existing_trips.iter().find(|t| t.id == trip.parent_trip_id) else {
                return (
                    StatusCode::BAD_REQUEST,
                    "Selected parent trip was not found",
                )
                    .into_response();
            };
            if !crate::models::can_be_parent_trip(parent, &trip, &existing_trips) {
                return (
                    StatusCode::BAD_REQUEST,
                    "Parent trip must overlap this trip's dates and cannot form a cycle",
                )
                    .into_response();
            }
        }
        match db.save_trip(trip.clone()).await {
            Ok(()) => {
                republish_snapshot(&db).await;
                (StatusCode::OK, Json(trip)).into_response()
            }
            Err(e) => {
                tracing::error!("Failed to save trip: {e:?}");
                (StatusCode::INTERNAL_SERVER_ERROR, "Database error").into_response()
            }
        }
    }

    async fn set_event_status_handler(
        State(db): State<Arc<dyn ItineraryDb>>,
        headers: axum::http::HeaderMap,
        Path(id): Path<String>,
        Json(req): Json<EventStatusUpdateRequest>,
    ) -> impl IntoResponse {
        if let Err(status) = authorize_admin(&headers) {
            return status.into_response();
        }
        match db.set_event_status(&id, req.status, req.status_note).await {
            Ok(Some(ev)) => {
                republish_snapshot(&db).await;
                (StatusCode::OK, Json(ev)).into_response()
            }
            Ok(None) => (StatusCode::NOT_FOUND, "Event not found").into_response(),
            Err(e) => {
                tracing::error!("Failed to update event status: {e:?}");
                (StatusCode::INTERNAL_SERVER_ERROR, "Database error").into_response()
            }
        }
    }

    async fn delete_event_handler(
        State(db): State<Arc<dyn ItineraryDb>>,
        headers: axum::http::HeaderMap,
        Path(id): Path<String>,
    ) -> impl IntoResponse {
        if let Err(status) = authorize_admin(&headers) {
            return status.into_response();
        }

        match db.delete_event(&id).await {
            Ok(()) => {
                republish_snapshot(&db).await;
                StatusCode::OK.into_response()
            }
            Err(e) => {
                tracing::error!("Failed to delete event: {e:?}");
                StatusCode::INTERNAL_SERVER_ERROR.into_response()
            }
        }
    }

    async fn chat_handler(
        State(db): State<Arc<dyn ItineraryDb>>,
        headers: axum::http::HeaderMap,
        Json(payload): Json<ChatRequest>,
    ) -> impl IntoResponse {
        if let Err(status) = authorize_admin(&headers) {
            return status.into_response();
        }

        let all_events = db.get_events().await.unwrap_or_default();
        let all_trips = db.get_trips().await.unwrap_or_default();
        let trip_id = if payload.trip_id.trim().is_empty() || payload.trip_id == "__all__" {
            all_trips
                .first()
                .map_or_else(|| DEFAULT_TRIP_ID.to_owned(), |t| t.id.clone())
        } else {
            payload.trip_id.trim().to_owned()
        };

        // Override button: commit held pending_drafts directly.
        if payload.force_save {
            let incoming: Vec<IncomingEvent> = payload
                .pending_drafts
                .into_iter()
                .map(IncomingEvent::from_draft)
                .collect();
            if incoming.is_empty() {
                return (
                    StatusCode::OK,
                    Json(ChatResponse {
                        reply: "No pending draft items to save.".to_owned(),
                        parsed_events: None,
                        added: 0,
                        updated: 0,
                        canceled: 0,
                        flagged_critical: Vec::new(),
                        confidence: "high".to_owned(),
                        questions: Vec::new(),
                        needs_clarification: false,
                        pending_drafts: Vec::new(),
                    }),
                )
                    .into_response();
            }
            if !payload.allow_edit_cancel {
                let conflicts = detect_policy_conflicts(&all_events, &incoming);
                if !conflicts.is_empty() {
                    let drafts: Vec<PendingDraftItem> = incoming
                        .into_iter()
                        .map(IncomingEvent::into_draft)
                        .collect();
                    return (
                        StatusCode::OK,
                        Json(ChatResponse {
                            reply: "Permission required before saving edits or cancellations. Check 'Allow AI to edit or cancel existing events', then click Save Anyway.".to_owned(),
                            parsed_events: None,
                            added: 0,
                            updated: 0,
                            canceled: 0,
                            flagged_critical: Vec::new(),
                            confidence: "medium".to_owned(),
                            questions: conflicts,
                            needs_clarification: true,
                            pending_drafts: drafts,
                        }),
                    )
                        .into_response();
                }
            }
            return commit_incoming_items(
                db,
                &all_events,
                incoming,
                &trip_id,
                payload.allow_edit_cancel,
            )
            .await;
        }

        let selected_trip_name = all_trips
            .iter()
            .find(|t| t.id == trip_id)
            .map_or_else(|| "Upcoming Trip".to_owned(), |t| t.name.clone());
        // Pass all recent events across every trip (matching email ingest) so
        // in-app chat can always see and update events regardless of which trip
        // is selected in the Admin TripBar.
        let (context_events, context_trips) =
            filter_context_by_lookback(&all_events, &all_trips, chrono::Utc::now(), 90);

        match parse_chat_turn(
            &payload.message,
            &payload.history,
            &payload.pending_drafts,
            &context_events,
            &selected_trip_name,
            &context_trips,
            payload.allow_edit_cancel,
            "ai",
        )
        .await
        {
            Ok(outcome) => {
                let conflicts = if payload.allow_edit_cancel {
                    Vec::new()
                } else {
                    detect_policy_conflicts(&all_events, &outcome.items)
                };
                let needs_clarification = outcome.confidence != "high"
                    || !outcome.questions.is_empty()
                    || !conflicts.is_empty();

                if needs_clarification {
                    let mut all_questions = outcome.questions;
                    all_questions.extend(conflicts);
                    let drafts: Vec<PendingDraftItem> = outcome
                        .items
                        .into_iter()
                        .map(|mut item| {
                            if item.event.trip_id.trim().is_empty() {
                                item.event.trip_id = trip_id.clone();
                            }
                            item.into_draft()
                        })
                        .collect();
                    let reply = if all_questions.is_empty() {
                        format!(
                            "Confidence is {}. Review the proposed draft below, reply to clarify, or click Save Anyway (Override).",
                            outcome.confidence
                        )
                    } else {
                        format!(
                            "Before saving ({} confidence): {}",
                            outcome.confidence,
                            all_questions.join(" | ")
                        )
                    };
                    return (
                        StatusCode::OK,
                        Json(ChatResponse {
                            reply,
                            parsed_events: None,
                            added: 0,
                            updated: 0,
                            canceled: 0,
                            flagged_critical: Vec::new(),
                            confidence: outcome.confidence,
                            questions: all_questions,
                            needs_clarification: true,
                            pending_drafts: drafts,
                        }),
                    )
                        .into_response();
                }

                commit_incoming_items(
                    db,
                    &all_events,
                    outcome.items,
                    &trip_id,
                    payload.allow_edit_cancel,
                )
                .await
            }
            Err(e) => {
                tracing::error!("AI extraction failed: {e:?}");
                (
                    StatusCode::INTERNAL_SERVER_ERROR,
                    Json(ChatResponse {
                        reply: format!("AI Extraction Error: {e}"),
                        parsed_events: None,
                        added: 0,
                        updated: 0,
                        canceled: 0,
                        flagged_critical: Vec::new(),
                        confidence: "low".to_owned(),
                        questions: Vec::new(),
                        needs_clarification: false,
                        pending_drafts: Vec::new(),
                    }),
                )
                    .into_response()
            }
        }
    }

    async fn commit_incoming_items(
        db: Arc<dyn ItineraryDb>,
        all_events: &[ItineraryEvent],
        incoming: Vec<IncomingEvent>,
        trip_id: &str,
        allow_edit_cancel: bool,
    ) -> axum::response::Response {
        let report =
            apply_incoming_events_with_policy(all_events, incoming, trip_id, allow_edit_cancel);
        let mut saved_ok = true;
        for event in &report.saved_events {
            if let Err(e) = db.save_event(event.clone()).await {
                tracing::error!("Failed to save event via chat: {e:?}");
                saved_ok = false;
            }
        }
        if !report.saved_events.is_empty() {
            republish_snapshot(&db).await;
        }
        if report.added > 0 {
            let body = if report.added == 1 {
                report.saved_events.first().map_or_else(
                    || "A new event was added to the itinerary.".to_owned(),
                    |ev| format!("New event added: {}", ev.title),
                )
            } else {
                format!("{} new events added to the itinerary.", report.added)
            };
            let url = if report.added == 1 {
                report
                    .saved_events
                    .first()
                    .map_or_else(|| "/".to_owned(), |ev| format!("/?event={}", ev.id))
            } else {
                "/".to_owned()
            };
            let notice = PushNotice {
                id: uuid::Uuid::new_v4().to_string(),
                title: "New Itinerary Event".to_owned(),
                body,
                url,
                tag: "itinerary-new-event".to_owned(),
                image: None,
                created_at: chrono::Utc::now(),
            };
            let first_tid = report.saved_events.first().map(|e| e.trip_id.as_str());
            let _ = notify_family_subscribers(&db, notice, "event:added_ai", first_tid).await;
        }
        for delayed_ev in &report.delayed_events {
            let mut body = format!("{} has been delayed", delayed_ev.title);
            if !delayed_ev.status_note.trim().is_empty() {
                body.push_str(&format!(" — {}", delayed_ev.status_note.trim()));
            } else if let Some(st) = delayed_ev.start_time {
                let tz = delayed_ev
                    .timezone
                    .trim()
                    .parse::<chrono_tz::Tz>()
                    .unwrap_or(chrono_tz::America::New_York);
                body.push_str(&format!(
                    " — new time {}",
                    st.with_timezone(&tz).format("%a, %b %-d, %-I:%M %p %Z")
                ));
            }
            let notice = PushNotice {
                id: uuid::Uuid::new_v4().to_string(),
                title: if delayed_ev.event_type == crate::models::EventType::Flight {
                    "Flight Delayed".to_owned()
                } else {
                    "Schedule Delayed".to_owned()
                },
                body,
                url: format!("/?event={}", delayed_ev.id),
                tag: "itinerary-delay".to_owned(),
                image: None,
                created_at: chrono::Utc::now(),
            };
            let _ = notify_family_subscribers(
                &db,
                notice,
                "event:delayed_ai",
                Some(delayed_ev.trip_id.as_str()),
            )
            .await;
        }

        let mut reply = if !saved_ok {
            "Parsed the events, but encountered a database error saving some of them.".to_owned()
        } else if report.added == 0 && report.updated == 0 && report.canceled == 0 {
            "I analyzed the text but couldn't find any travel events. Try pasting the booking confirmation or add it manually below.".to_owned()
        } else {
            let mut parts = Vec::new();
            if report.added > 0 {
                parts.push(format!("{} added", report.added));
            }
            if report.updated > 0 {
                parts.push(format!("{} updated", report.updated));
            }
            if report.canceled > 0 {
                parts.push(format!("{} marked canceled", report.canceled));
            }
            let details_list: Vec<String> = report
                .saved_events
                .iter()
                .map(|ev| {
                    let tz_raw = if ev.end_timezone.trim().is_empty() {
                        ev.timezone.as_str()
                    } else {
                        ev.end_timezone.as_str()
                    };
                    let tz = tz_raw
                        .parse::<chrono_tz::Tz>()
                        .unwrap_or(chrono_tz::America::New_York);
                    match ev.end_time {
                        Some(end) => format!(
                            "{} (ends {})",
                            ev.title,
                            end.with_timezone(&tz).format("%a %b %d, %-I:%M %p %Z")
                        ),
                        None => ev.title.clone(),
                    }
                })
                .collect();
            if details_list.is_empty() {
                format!("Done: {}.", parts.join(", "))
            } else {
                format!("Done: {} — {}.", parts.join(", "), details_list.join("; "))
            }
        };

        if !report.flagged_critical.is_empty() {
            reply.push_str(&format!(
                " Needs your attention (fill in manually): {}.",
                report.flagged_critical.join("; ")
            ));
        }

        (
            StatusCode::OK,
            Json(ChatResponse {
                reply,
                parsed_events: Some(report.saved_events),
                added: report.added,
                updated: report.updated,
                canceled: report.canceled,
                flagged_critical: report.flagged_critical,
                confidence: "high".to_owned(),
                questions: Vec::new(),
                needs_clarification: false,
                pending_drafts: Vec::new(),
            }),
        )
            .into_response()
    }

    async fn scan_inbox_handler(
        State(db): State<Arc<dyn ItineraryDb>>,
        headers: axum::http::HeaderMap,
    ) -> impl IntoResponse {
        if let Err(status) = authorize_admin(&headers) {
            return status.into_response();
        }

        let inbox_dir = PathBuf::from(
            std::env::var("ITINERARY_INBOX_DIR").unwrap_or_else(|_| "inbox".to_owned()),
        );
        let files = match list_pending_files(&inbox_dir) {
            Ok(f) => f,
            Err(e) => {
                return (
                    StatusCode::INTERNAL_SERVER_ERROR,
                    format!("Failed to read inbox directory: {e}"),
                )
                    .into_response();
            }
        };

        let mut resp = InboxScanResponse {
            files_processed: 0,
            added: 0,
            updated: 0,
            flagged_critical: Vec::new(),
            errors: Vec::new(),
        };

        for path in files {
            let text = match read_confirmation_text(&path) {
                Ok(t) if !t.trim().is_empty() => t,
                Ok(_) => continue,
                Err(e) => {
                    resp.errors
                        .push(format!("{}: read error ({e})", path.display()));
                    continue;
                }
            };

            let existing = db.get_events().await.unwrap_or_default();
            match parse_text_to_events(&text, &existing, "inbox").await {
                Ok(incoming) => {
                    let report = apply_incoming_events(&existing, incoming);
                    let mut all_saved = true;
                    for event in report.saved_events {
                        if let Err(e) = db.save_event(event).await {
                            resp.errors
                                .push(format!("{}: save failed ({e})", path.display()));
                            all_saved = false;
                        }
                    }
                    if all_saved {
                        if let Err(e) = archive_processed_file(&path) {
                            resp.errors
                                .push(format!("{}: archive failed ({e})", path.display()));
                        } else {
                            resp.files_processed += 1;
                            resp.added += report.added;
                            resp.updated += report.updated;
                            resp.flagged_critical.extend(report.flagged_critical);
                        }
                    }
                }
                Err(e) => {
                    resp.errors
                        .push(format!("{}: AI parse failed ({e})", path.display()));
                }
            }
        }

        (StatusCode::OK, Json(resp)).into_response()
    }

    async fn publish_handler(
        State(db): State<Arc<dyn ItineraryDb>>,
        headers: axum::http::HeaderMap,
    ) -> impl IntoResponse {
        publish_impl(db, headers, false).await
    }

    async fn publish_and_push_handler(
        State(db): State<Arc<dyn ItineraryDb>>,
        headers: axum::http::HeaderMap,
    ) -> impl IntoResponse {
        publish_impl(db, headers, true).await
    }

    async fn publish_impl(
        db: Arc<dyn ItineraryDb>,
        headers: axum::http::HeaderMap,
        do_push: bool,
    ) -> axum::response::Response {
        if let Err(status) = authorize_admin(&headers) {
            return status.into_response();
        }

        let passphrase = match std::env::var("ITINERARY_VIEWER_PASSPHRASE") {
            Ok(p) if p.trim().len() >= 6 => p.trim().to_owned(),
            _ => {
                return (
                    StatusCode::BAD_REQUEST,
                    "Set ITINERARY_VIEWER_PASSPHRASE (at least 6 chars) in .env before publishing.",
                )
                    .into_response();
            }
        };

        let traveler_name =
            std::env::var("ITINERARY_TRAVELER_NAME").unwrap_or_else(|_| "Zach".to_owned());
        let output_path = PathBuf::from(
            std::env::var("ITINERARY_PUBLISH_PATH")
                .unwrap_or_else(|_| "docs/itinerary.enc.json".to_owned()),
        );
        let backup_dir = std::env::var("BACKUP_DIR")
            .ok()
            .map(|s| s.trim().to_owned())
            .filter(|s| !s.is_empty())
            .map(PathBuf::from);

        let events = match db.get_events().await {
            Ok(ev) => ev,
            Err(e) => {
                return (
                    StatusCode::INTERNAL_SERVER_ERROR,
                    format!("Database error: {e}"),
                )
                    .into_response();
            }
        };

        let trips = db.get_trips().await.unwrap_or_default();
        let notes = db.get_notes().await.unwrap_or_default();
        let local_file = db.local_file_path();
        match publish_encrypted_snapshot(
            &events,
            &trips,
            &notes,
            &output_path,
            &passphrase,
            &traveler_name,
            backup_dir.as_deref(),
            local_file.as_deref(),
        ) {
            Ok(mut res) => {
                if do_push {
                    let push_result = if let Some(gh_cfg) = GitHubSyncConfig::from_env() {
                        push_encrypted_snapshot_to_github(&gh_cfg, &output_path).await
                    } else {
                        git_commit_and_push_docs().await
                    };
                    match push_result {
                        Ok(msg) => {
                            res.pushed = true;
                            res.push_message = Some(msg);
                        }
                        Err(e) => {
                            res.pushed = false;
                            res.push_message =
                                Some(format!("Snapshot saved, but remote publish failed: {e}"));
                        }
                    }
                }
                let out: PublishResponse = res;
                (StatusCode::OK, Json(out)).into_response()
            }
            Err(e) => (
                StatusCode::INTERNAL_SERVER_ERROR,
                format!("Publish failed: {e}"),
            )
                .into_response(),
        }
    }

    async fn git_commit_and_push_docs() -> anyhow::Result<String> {
        let add = tokio::process::Command::new("git")
            .args([
                "add",
                "docs/itinerary.enc.json",
                "docs/index.html",
                "docs/robots.txt",
            ])
            .output()
            .await?;
        if !add.status.success() {
            return Err(anyhow::anyhow!(
                "{}",
                String::from_utf8_lossy(&add.stderr).trim()
            ));
        }

        let diff = tokio::process::Command::new("git")
            .args(["diff", "--cached", "--quiet"])
            .status()
            .await?;
        if diff.success() {
            return Ok("No snapshot changes to commit.".to_owned());
        }

        let commit = tokio::process::Command::new("git")
            .args([
                "commit",
                "--only",
                "docs/itinerary.enc.json",
                "docs/index.html",
                "docs/robots.txt",
                "-m",
                "chore(publish): update encrypted live itinerary snapshot",
            ])
            .output()
            .await?;
        if !commit.status.success() {
            return Err(anyhow::anyhow!(
                "{}",
                String::from_utf8_lossy(&commit.stderr).trim()
            ));
        }

        let push = tokio::process::Command::new("git")
            .args(["push"])
            .output()
            .await?;
        if !push.status.success() {
            return Err(anyhow::anyhow!(
                "{}",
                String::from_utf8_lossy(&push.stderr).trim()
            ));
        }

        Ok("Committed and pushed to GitHub Pages.".to_owned())
    }

    async fn vapid_key_handler() -> impl IntoResponse {
        Json(VapidConfig::public_response())
    }

    async fn push_subscribe_handler(
        State(db): State<Arc<dyn ItineraryDb>>,
        headers: axum::http::HeaderMap,
        Json(req): Json<PushSubscribeRequest>,
    ) -> axum::response::Response {
        if req.role == PushSubscriptionRole::Admin {
            if let Err(status) = authorize_admin(&headers) {
                return status.into_response();
            }
        }
        let endpoint = req.endpoint.trim();
        if !endpoint.starts_with("https://") {
            return (StatusCode::BAD_REQUEST, "Push endpoint must be https://").into_response();
        }
        let scoped_trip_id = if let Some(raw_tok) = req
            .share_token
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            if !is_valid_share_token(raw_tok) {
                return (StatusCode::NOT_FOUND, "Invalid share token").into_response();
            }
            let trips = db.get_trips().await.unwrap_or_default();
            let Some(found) = trips
                .into_iter()
                .find(|t| !t.share_token.is_empty() && ct_eq(&t.share_token, raw_tok))
            else {
                return (StatusCode::NOT_FOUND, "Share link not found or revoked").into_response();
            };
            Some(found.id)
        } else {
            None
        };
        let record = PushSubscriptionRecord {
            id: uuid::Uuid::new_v4().to_string(),
            role: if scoped_trip_id.is_some() {
                PushSubscriptionRole::Family
            } else {
                req.role
            },
            endpoint: endpoint.to_owned(),
            p256dh: req.p256dh.trim().to_owned(),
            auth: req.auth.trim().to_owned(),
            label: req.label.trim().to_owned(),
            created_at: chrono::Utc::now().to_rfc3339(),
            trip_id: scoped_trip_id,
        };
        match db.save_push_subscription(record.clone()).await {
            Ok(()) => (StatusCode::OK, Json(record)).into_response(),
            Err(e) => (
                StatusCode::INTERNAL_SERVER_ERROR,
                format!("Failed to store push subscription: {e}"),
            )
                .into_response(),
        }
    }

    #[derive(serde::Deserialize)]
    struct PushUnsubscribeRequest {
        endpoint: String,
        /// When set, only that role's registration is removed so a device can
        /// keep family notifications while turning off admin reminders (or vice
        /// versa). Omitted by older clients, which remove every role.
        #[serde(default)]
        role: Option<PushSubscriptionRole>,
    }

    #[derive(serde::Deserialize)]
    struct PushStatusRequest {
        endpoint: String,
    }

    #[derive(serde::Serialize)]
    struct PushStatusResponse {
        admin: bool,
        family: bool,
    }

    /// Which roles this device's push endpoint is registered for. The browser
    /// holds a single push subscription per origin, shared by the admin console
    /// and the family viewer, so each page asks the server instead of treating
    /// "the browser has a subscription" as "this role is subscribed".
    async fn push_status_handler(
        State(db): State<Arc<dyn ItineraryDb>>,
        Json(req): Json<PushStatusRequest>,
    ) -> axum::response::Response {
        let endpoint = req.endpoint.trim();
        if endpoint.is_empty() {
            return (StatusCode::BAD_REQUEST, "Missing push endpoint").into_response();
        }
        match db.get_push_subscriptions().await {
            Ok(subs) => {
                let has = |role: PushSubscriptionRole| {
                    subs.iter()
                        .any(|s| s.endpoint == endpoint && s.role == role)
                };
                Json(PushStatusResponse {
                    admin: has(PushSubscriptionRole::Admin),
                    family: has(PushSubscriptionRole::Family),
                })
                .into_response()
            }
            Err(e) => (
                StatusCode::INTERNAL_SERVER_ERROR,
                format!("Failed to read push subscriptions: {e}"),
            )
                .into_response(),
        }
    }

    #[derive(serde::Deserialize)]
    struct PushClientErrorRequest {
        #[serde(default, alias = "source")]
        role: String,
        error: String,
        #[serde(default)]
        user_agent: String,
    }

    async fn push_log_error_handler(
        Json(req): Json<PushClientErrorRequest>,
    ) -> axum::response::Response {
        tracing::warn!(
            source = %req.role.chars().take(48).collect::<String>(),
            error = %req.error.chars().take(400).collect::<String>(),
            user_agent = %req.user_agent.chars().take(120).collect::<String>(),
            "Client error reported"
        );
        (StatusCode::OK, "Logged").into_response()
    }

    async fn push_unsubscribe_handler(
        State(db): State<Arc<dyn ItineraryDb>>,
        Json(req): Json<PushUnsubscribeRequest>,
    ) -> axum::response::Response {
        let endpoint = req.endpoint.trim();
        if endpoint.is_empty() {
            return (StatusCode::BAD_REQUEST, "Missing push endpoint").into_response();
        }
        let result = match req.role {
            Some(role) => db.remove_push_subscription_role(endpoint, role).await,
            None => db.remove_push_subscription(endpoint).await,
        };
        match result {
            Ok(()) => (StatusCode::OK, "Unsubscribed").into_response(),
            Err(e) => (
                StatusCode::INTERNAL_SERVER_ERROR,
                format!("Failed to remove push subscription: {e}"),
            )
                .into_response(),
        }
    }

    const MAX_POSTCARD_RAW_BYTES: usize = 4_800_000;

    fn postcards_dir_for_db(db: &Arc<dyn ItineraryDb>) -> PathBuf {
        let base = db
            .local_file_path()
            .and_then(|p| p.parent().map(PathBuf::from))
            .unwrap_or_else(|| PathBuf::from("."));
        base.join("postcards")
    }

    fn passes_dir_for_db(db: &Arc<dyn ItineraryDb>) -> PathBuf {
        let base = db
            .local_file_path()
            .and_then(|p| p.parent().map(PathBuf::from))
            .unwrap_or_else(|| PathBuf::from("."));
        base.join("passes")
    }

    /// Decode and persist an uploaded boarding pass / ticket (`.pkpass`, PNG/JPG
    /// screenshot with QR/Aztec/PDF417 barcode, PDF, or raw barcode string).
    async fn build_ticket_pass_from_request(
        db: &Arc<dyn ItineraryDb>,
        req: &crate::models::AttachPassRequest,
    ) -> Result<
        (
            crate::backend::pass_vault::vault::ExtractedPass,
            crate::models::TicketPass,
        ),
        (StatusCode, String),
    > {
        use crate::backend::pass_vault::vault::{
            decode_barcode_from_image_bytes, enrich_from_bcbp, extract_pkpass, into_ticket_pass,
            ExtractedPass,
        };
        use base64::Engine as _;

        let mut extracted = ExtractedPass {
            label: req.label.trim().to_owned(),
            barcode_format: req.barcode_format.trim().to_ascii_lowercase(),
            barcode_data: req.barcode_data.trim().to_owned(),
            seat: req.seat.trim().to_owned(),
            gate: req.gate.trim().to_owned(),
            boarding_group: req.boarding_group.trim().to_owned(),
            pnr: req.pnr.trim().to_ascii_uppercase(),
            ..Default::default()
        };

        let mut image_token = String::new();
        let mut image_ext = String::new();
        let raw_b64 = req.file_base64.trim();
        if !raw_b64.is_empty() {
            let (mime_hint, b64_payload) = if let Some((hdr, body)) = raw_b64.split_once(";base64,")
            {
                (hdr.to_ascii_lowercase(), body)
            } else {
                (String::new(), raw_b64)
            };
            let bytes = base64::engine::general_purpose::STANDARD
                .decode(b64_payload.trim())
                .map_err(|_| {
                    (
                        StatusCode::BAD_REQUEST,
                        "Invalid base64 file payload".to_owned(),
                    )
                })?;
            if bytes.len() > 6 * 1024 * 1024 {
                return Err((
                    StatusCode::PAYLOAD_TOO_LARGE,
                    "Pass file exceeds 6 MB limit".to_owned(),
                ));
            }
            let lower_name = req.filename.trim().to_ascii_lowercase();
            let is_pkpass = lower_name.ends_with(".pkpass")
                || mime_hint.contains("vnd.apple.pkpass")
                || (bytes.len() >= 4 && &bytes[0..4] == b"PK\x03\x04");
            let is_pdf = lower_name.ends_with(".pdf")
                || mime_hint.contains("application/pdf")
                || bytes.starts_with(b"%PDF");
            let is_png = lower_name.ends_with(".png")
                || mime_hint.contains("image/png")
                || bytes.starts_with(&[0x89, b'P', b'N', b'G']);

            if is_pkpass {
                let pk = extract_pkpass(&bytes).map_err(|e| (StatusCode::BAD_REQUEST, e))?;
                if extracted.barcode_data.is_empty() {
                    extracted.barcode_data = pk.barcode_data;
                }
                if extracted.barcode_format.is_empty() {
                    extracted.barcode_format = pk.barcode_format;
                }
                if extracted.label.is_empty() {
                    extracted.label = pk.label;
                }
                if extracted.carrier.is_empty() {
                    extracted.carrier = pk.carrier;
                }
                if extracted.flight_or_route.is_empty() {
                    extracted.flight_or_route = pk.flight_or_route;
                }
                if extracted.origin.is_empty() {
                    extracted.origin = pk.origin;
                }
                if extracted.destination.is_empty() {
                    extracted.destination = pk.destination;
                }
                if extracted.seat.is_empty() {
                    extracted.seat = pk.seat;
                }
                if extracted.gate.is_empty() {
                    extracted.gate = pk.gate;
                }
                if extracted.boarding_group.is_empty() {
                    extracted.boarding_group = pk.boarding_group;
                }
                if extracted.pnr.is_empty() {
                    extracted.pnr = pk.pnr;
                }
            } else {
                // Save file backup (PNG, JPG, or PDF) to admin-only /data/passes/
                let ext = if is_pdf {
                    "pdf"
                } else if is_png {
                    "png"
                } else {
                    "jpg"
                };
                if !is_pdf && extracted.barcode_data.is_empty() {
                    if let Some((fmt, text)) = decode_barcode_from_image_bytes(&bytes) {
                        extracted.barcode_format = fmt;
                        extracted.barcode_data = text;
                    }
                }
                let tok = generate_postcard_token();
                let dir = passes_dir_for_db(db);
                tokio::fs::create_dir_all(&dir)
                    .await
                    .map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, format!("Dir error: {e}")))?;
                let path = dir.join(format!("{tok}.{ext}"));
                tokio::fs::write(&path, &bytes).await.map_err(|e| {
                    (
                        StatusCode::INTERNAL_SERVER_ERROR,
                        format!("Write error: {e}"),
                    )
                })?;
                image_token = tok;
                image_ext = ext.to_owned();
            }
        }

        enrich_from_bcbp(&mut extracted);
        if extracted.barcode_data.is_empty() && image_token.is_empty() {
            return Err((
                StatusCode::BAD_REQUEST,
                "Provide a boarding pass file (screenshot, PDF, .pkpass) or barcode data"
                    .to_owned(),
            ));
        }

        let ticket = into_ticket_pass(
            extracted.clone(),
            image_token,
            image_ext,
            chrono::Utc::now(),
        );
        Ok((extracted, ticket))
    }

    async fn admin_attach_pass_handler(
        State(db): State<Arc<dyn ItineraryDb>>,
        headers: axum::http::HeaderMap,
        Path(id): Path<String>,
        Json(req): Json<crate::models::AttachPassRequest>,
    ) -> axum::response::Response {
        if let Err(status) = authorize_admin(&headers) {
            return status.into_response();
        }
        let all_events = db.get_events().await.unwrap_or_default();
        let Some(mut ev) = all_events.into_iter().find(|e| e.id == id) else {
            return (StatusCode::NOT_FOUND, "Event not found").into_response();
        };
        let (_, ticket) = match build_ticket_pass_from_request(&db, &req).await {
            Ok(res) => res,
            Err((code, msg)) => return (code, msg).into_response(),
        };
        ev.passes.push(ticket.clone());
        if let Err(e) = db.save_event(ev).await {
            return (
                StatusCode::INTERNAL_SERVER_ERROR,
                format!("Failed to save pass: {e}"),
            )
                .into_response();
        }
        // Intentionally do NOT publish passes to itinerary.enc.json (strictly admin-only).
        (StatusCode::OK, Json(ticket)).into_response()
    }

    async fn admin_auto_attach_pass_handler(
        State(db): State<Arc<dyn ItineraryDb>>,
        headers: axum::http::HeaderMap,
        Json(req): Json<crate::models::AttachPassRequest>,
    ) -> axum::response::Response {
        use crate::backend::pass_vault::vault::{match_pass_to_event, PassMatchResult};

        if let Err(status) = authorize_admin(&headers) {
            return status.into_response();
        }
        let (extracted, ticket) = match build_ticket_pass_from_request(&db, &req).await {
            Ok(res) => res,
            Err((code, msg)) => return (code, msg).into_response(),
        };
        let all_events = db.get_events().await.unwrap_or_default();
        match match_pass_to_event(&extracted, &all_events) {
            PassMatchResult::Matched(ev_id) => {
                if let Some(mut ev) = all_events.into_iter().find(|e| e.id == ev_id) {
                    let title = ev.title.clone();
                    ev.passes.push(ticket.clone());
                    if let Err(e) = db.save_event(ev).await {
                        return (
                            StatusCode::INTERNAL_SERVER_ERROR,
                            format!("Failed to save pass: {e}"),
                        )
                            .into_response();
                    }
                    return (
                        StatusCode::OK,
                        Json(crate::models::AutoAttachPassResponse {
                            attached: true,
                            ambiguous: false,
                            matched_event_id: Some(ev_id),
                            matched_event_title: Some(title.clone()),
                            pass: ticket,
                            message: format!("Auto-attached private pass to '{title}'."),
                        }),
                    )
                        .into_response();
                }
            }
            PassMatchResult::Ambiguous(_) => {
                return (
                    StatusCode::OK,
                    Json(crate::models::AutoAttachPassResponse {
                        attached: false,
                        ambiguous: true,
                        matched_event_id: None,
                        matched_event_title: None,
                        pass: ticket,
                        message:
                            "Multiple events matched this pass — pick the event to attach it to."
                                .to_owned(),
                    }),
                )
                    .into_response();
            }
            PassMatchResult::None => {}
        }
        (
            StatusCode::OK,
            Json(crate::models::AutoAttachPassResponse {
                attached: false,
                ambiguous: false,
                matched_event_id: None,
                matched_event_title: None,
                pass: ticket,
                message: "Decoded pass — pick the event in Admin to attach it to.".to_owned(),
            }),
        )
            .into_response()
    }

    async fn admin_delete_pass_handler(
        State(db): State<Arc<dyn ItineraryDb>>,
        headers: axum::http::HeaderMap,
        Path((event_id, pass_id)): Path<(String, String)>,
    ) -> axum::response::Response {
        if let Err(status) = authorize_admin(&headers) {
            return status.into_response();
        }
        let all_events = db.get_events().await.unwrap_or_default();
        let Some(mut ev) = all_events.into_iter().find(|e| e.id == event_id) else {
            return (StatusCode::NOT_FOUND, "Event not found").into_response();
        };
        let mut removed_file: Option<(String, String)> = None;
        let before = ev.passes.len();
        ev.passes.retain(|p| {
            if p.id == pass_id {
                if !p.image_token.is_empty() && !p.image_ext.is_empty() {
                    removed_file = Some((p.image_token.clone(), p.image_ext.clone()));
                }
                false
            } else {
                true
            }
        });
        if ev.passes.len() == before {
            return (StatusCode::NOT_FOUND, "Pass not found").into_response();
        }
        if let Some((tok, ext)) = removed_file {
            let _ =
                tokio::fs::remove_file(passes_dir_for_db(&db).join(format!("{tok}.{ext}"))).await;
        }
        if let Err(e) = db.save_event(ev).await {
            return (
                StatusCode::INTERNAL_SERVER_ERROR,
                format!("Failed to delete pass: {e}"),
            )
                .into_response();
        }
        StatusCode::NO_CONTENT.into_response()
    }

    async fn admin_serve_pass_file_handler(
        State(db): State<Arc<dyn ItineraryDb>>,
        headers: axum::http::HeaderMap,
        Path(filename): Path<String>,
    ) -> axum::response::Response {
        if let Err(status) = authorize_admin(&headers) {
            return status.into_response();
        }
        let Some((stem, ext)) = filename.rsplit_once('.') else {
            return (StatusCode::NOT_FOUND, "Pass file not found").into_response();
        };
        let content_type = match ext {
            "png" => "image/png",
            "jpg" => "image/jpeg",
            "pdf" => "application/pdf",
            _ => return (StatusCode::NOT_FOUND, "Pass file not found").into_response(),
        };
        if stem.len() != 48 || !stem.bytes().all(|b| b.is_ascii_hexdigit()) {
            return (StatusCode::NOT_FOUND, "Pass file not found").into_response();
        }
        let path = passes_dir_for_db(&db).join(format!("{stem}.{ext}"));
        match tokio::fs::read(&path).await {
            Ok(bytes) => (
                StatusCode::OK,
                [
                    (header::CONTENT_TYPE, content_type),
                    (header::CACHE_CONTROL, "private, no-store"),
                ],
                bytes,
            )
                .into_response(),
            Err(_) => (StatusCode::NOT_FOUND, "Pass file not found").into_response(),
        }
    }

    fn generate_postcard_token() -> String {
        use ring::rand::{SecureRandom, SystemRandom};
        let mut bytes = [0u8; 24];
        let _ = SystemRandom::new().fill(&mut bytes);
        bytes.iter().map(|b| format!("{b:02x}")).collect()
    }

    async fn serve_postcard_handler(
        State(db): State<Arc<dyn ItineraryDb>>,
        Path(filename): Path<String>,
    ) -> axum::response::Response {
        let Some(token) = filename.strip_suffix(".jpg") else {
            return StatusCode::NOT_FOUND.into_response();
        };
        if token.len() < 16 || token.len() > 64 || !token.bytes().all(|b| b.is_ascii_hexdigit()) {
            return StatusCode::NOT_FOUND.into_response();
        }
        let path = postcards_dir_for_db(&db).join(format!("{token}.jpg"));
        match tokio::fs::read(&path).await {
            Ok(bytes) => (
                StatusCode::OK,
                [
                    (header::CONTENT_TYPE, "image/jpeg"),
                    (header::CACHE_CONTROL, "public, max-age=31536000, immutable"),
                ],
                bytes,
            )
                .into_response(),
            Err(_) => StatusCode::NOT_FOUND.into_response(),
        }
    }

    async fn update_event_postcard_handler(
        State(db): State<Arc<dyn ItineraryDb>>,
        headers: axum::http::HeaderMap,
        Path(id): Path<String>,
        Json(req): Json<crate::models::PostcardUpdateRequest>,
    ) -> axum::response::Response {
        use base64::Engine as _;

        if let Err(status) = authorize_admin(&headers) {
            return status.into_response();
        }
        let all_events = match db.get_events().await {
            Ok(ev) => ev,
            Err(e) => {
                return (
                    StatusCode::INTERNAL_SERVER_ERROR,
                    format!("Database error: {e}"),
                )
                    .into_response();
            }
        };
        let Some(mut ev) = all_events.iter().find(|e| e.id == id).cloned() else {
            return (StatusCode::NOT_FOUND, "Event not found").into_response();
        };

        let dir = postcards_dir_for_db(&db);
        let old_token = ev.postcard_token.clone();
        let trimmed_img = req.image_data_url.trim();
        let removed = trimmed_img.is_empty();
        let mut new_token = String::new();

        if removed {
            ev.postcard_token.clear();
            ev.postcard_image.clear();
            ev.postcard_caption.clear();
            ev.postcard_taken_at = None;
        } else {
            let b64_payload = trimmed_img
                .strip_prefix("data:image/jpeg;base64,")
                .or_else(|| trimmed_img.strip_prefix("data:image/webp;base64,"));
            let Some(b64) = b64_payload else {
                return (
                    StatusCode::BAD_REQUEST,
                    "Postcard image must be a JPEG or WebP data URL",
                )
                    .into_response();
            };
            let decoded = match base64::engine::general_purpose::STANDARD.decode(b64) {
                Ok(bytes) => bytes,
                Err(_) => {
                    return (StatusCode::BAD_REQUEST, "Invalid base64 image data").into_response();
                }
            };
            if decoded.len() > MAX_POSTCARD_RAW_BYTES {
                return (
                    StatusCode::PAYLOAD_TOO_LARGE,
                    "Postcard image exceeds 4.8 MB limit",
                )
                    .into_response();
            }
            if let Err(e) = tokio::fs::create_dir_all(&dir).await {
                return (
                    StatusCode::INTERNAL_SERVER_ERROR,
                    format!("Failed to prepare postcards directory: {e}"),
                )
                    .into_response();
            }
            new_token = generate_postcard_token();
            let dest = dir.join(format!("{new_token}.jpg"));
            if let Err(e) = tokio::fs::write(&dest, &decoded).await {
                return (
                    StatusCode::INTERNAL_SERVER_ERROR,
                    format!("Failed to write postcard image: {e}"),
                )
                    .into_response();
            }
            ev.postcard_token = new_token.clone();
            ev.postcard_image.clear();
            ev.postcard_caption = req.caption.trim().chars().take(180).collect();
            ev.postcard_taken_at = Some(chrono::Utc::now());
        }

        if !old_token.is_empty() && old_token != new_token {
            let _ = tokio::fs::remove_file(dir.join(format!("{old_token}.jpg"))).await;
        }

        match db.save_event(ev.clone()).await {
            Ok(()) => {
                republish_snapshot(&db).await;
                let mut family_notified = 0;
                if !removed && req.notify_family {
                    let body = if ev.postcard_caption.is_empty() {
                        format!("New live postcard from {}", ev.title)
                    } else {
                        format!("{}: {}", ev.title, ev.postcard_caption)
                    };
                    let notice = PushNotice {
                        id: uuid::Uuid::new_v4().to_string(),
                        title: "📷 Live Postcard".to_owned(),
                        body,
                        url: format!("/?event={}", ev.id),
                        tag: format!("itinerary-postcard-{}", ev.id),
                        image: Some(format!("/api/postcard/{new_token}.jpg")),
                        created_at: chrono::Utc::now(),
                    };
                    let (n, _) = notify_family_subscribers(
                        &db,
                        notice,
                        "postcard:attached",
                        Some(ev.trip_id.as_str()),
                    )
                    .await;
                    family_notified = n;
                }
                Json(crate::models::PostcardUpdateResponse {
                    ok: true,
                    removed,
                    postcard_token: new_token,
                    family_notified,
                })
                .into_response()
            }
            Err(e) => (
                StatusCode::INTERNAL_SERVER_ERROR,
                format!("Failed to save postcard: {e}"),
            )
                .into_response(),
        }
    }

    async fn checkin_handler(
        State(db): State<Arc<dyn ItineraryDb>>,
        headers: axum::http::HeaderMap,
        Path(id): Path<String>,
        Json(req): Json<CheckInRequest>,
    ) -> axum::response::Response {
        if let Err(status) = authorize_admin(&headers) {
            return status.into_response();
        }
        let all_events = match db.get_events().await {
            Ok(ev) => ev,
            Err(e) => {
                return (
                    StatusCode::INTERNAL_SERVER_ERROR,
                    format!("Database error: {e}"),
                )
                    .into_response();
            }
        };
        let Some(mut ev) = all_events.iter().find(|e| e.id == id).cloned() else {
            return (StatusCode::NOT_FOUND, "Event not found").into_response();
        };

        let trimmed_note = req.note.trim().to_owned();
        let now = chrono::Utc::now();
        ev.reminder_count = 0;
        ev.last_reminded_at = Some(now);

        let fmt_local_time = |dt: chrono::DateTime<chrono::Utc>, tz_raw: &str| -> String {
            let tz = tz_raw
                .parse::<chrono_tz::Tz>()
                .unwrap_or(chrono_tz::America::New_York);
            dt.with_timezone(&tz).format("%-I:%M %p %Z").to_string()
        };

        let fmt_local_date_time = |dt: chrono::DateTime<chrono::Utc>, tz_raw: &str| -> String {
            let tz = tz_raw
                .parse::<chrono_tz::Tz>()
                .unwrap_or(chrono_tz::America::New_York);
            dt.with_timezone(&tz)
                .format("%b %d %-I:%M %p %Z")
                .to_string()
        };

        match req.action {
            CheckInAction::CheckedIn => {
                ev.check_in_status = CheckInStatus::CheckedIn;
                ev.check_in_eta = None;
                ev.status = EventStatus::Scheduled;
                ev.status_note = if trimmed_note.is_empty() {
                    format!(
                        "At terminal / boarded ({})",
                        fmt_local_time(now, &ev.timezone)
                    )
                } else {
                    trimmed_note.clone()
                };
            }
            CheckInAction::Arrived => {
                ev.check_in_status = CheckInStatus::Arrived;
                ev.check_in_eta = None;
                ev.status = EventStatus::Scheduled;
                ev.status_note = if trimmed_note.is_empty() {
                    let tz_name = if ev.end_timezone.trim().is_empty() {
                        ev.timezone.as_str()
                    } else {
                        ev.end_timezone.as_str()
                    };
                    format!("Arrived ({})", fmt_local_time(now, tz_name))
                } else {
                    trimmed_note.clone()
                };
            }
            CheckInAction::CheckedOut => {
                ev.check_in_status = CheckInStatus::CheckedOut;
                ev.check_in_eta = None;
                ev.status = EventStatus::Scheduled;
                ev.status_note = if trimmed_note.is_empty() {
                    let tz_name = if ev.end_timezone.trim().is_empty() {
                        ev.timezone.as_str()
                    } else {
                        ev.end_timezone.as_str()
                    };
                    format!("Checked out ({})", fmt_local_time(now, tz_name))
                } else {
                    trimmed_note.clone()
                };
            }
            CheckInAction::Delayed => {
                ev.check_in_status = CheckInStatus::Delayed;
                ev.check_in_eta = req.new_eta;
                ev.status = EventStatus::Scheduled;
                let tz_name = if ev.end_timezone.trim().is_empty() {
                    ev.timezone.as_str()
                } else {
                    ev.end_timezone.as_str()
                };
                ev.status_note = match (req.new_eta, trimmed_note.is_empty()) {
                    (Some(eta), true) => {
                        format!("Delayed — expected {}", fmt_local_date_time(eta, tz_name))
                    }
                    (Some(eta), false) => {
                        format!(
                            "Delayed (ETA {}): {trimmed_note}",
                            fmt_local_date_time(eta, tz_name)
                        )
                    }
                    (None, true) => "Delayed — no expected time yet".to_owned(),
                    (None, false) => format!("Delayed: {trimmed_note}"),
                };
            }
            CheckInAction::Changed => {
                ev.check_in_status = CheckInStatus::Changed;
                ev.check_in_eta = req.new_eta;
                ev.status_note = if trimmed_note.is_empty() {
                    "Plans changed — updated on itinerary".to_owned()
                } else {
                    trimmed_note.clone()
                };
            }
            CheckInAction::Canceled => {
                ev.check_in_status = CheckInStatus::Canceled;
                ev.check_in_eta = None;
                ev.status = EventStatus::Canceled;
                ev.status_note = if trimmed_note.is_empty() {
                    "Canceled by traveler".to_owned()
                } else {
                    trimmed_note.clone()
                };
            }
            CheckInAction::Undo => {
                ev.check_in_status = CheckInStatus::Pending;
                ev.check_in_eta = None;
                ev.status = EventStatus::Scheduled;
                ev.status_note.clear();
                ev.last_reminded_at = None;
            }
        }

        if let Err(e) = db.save_event(ev.clone()).await {
            return (
                StatusCode::INTERNAL_SERVER_ERROR,
                format!("Failed to save check-in: {e}"),
            )
                .into_response();
        }

        // Optional AI adjustment when `action == Changed` and `send_to_ai == true`.
        let mut ai_reply = None;
        if req.action == CheckInAction::Changed && req.send_to_ai && !trimmed_note.is_empty() {
            let refreshed = db.get_events().await.unwrap_or_default();
            let trips = db.get_trips().await.unwrap_or_default();
            let trip_name = trips
                .iter()
                .find(|t| t.id == ev.trip_id)
                .map_or_else(|| "Upcoming Trip".to_owned(), |t| t.name.clone());
            let prompt = format!(
                "Update itinerary for existing event '{}' (id={}): {}",
                ev.title, ev.id, trimmed_note
            );
            match parse_chat_turn(&prompt, &[], &[], &refreshed, &trip_name, &[], true, "ai").await
            {
                Ok(outcome) => {
                    let report = apply_incoming_events_with_policy(
                        &refreshed,
                        outcome.items,
                        &ev.trip_id,
                        true,
                    );
                    for saved in &report.saved_events {
                        let _ = db.save_event(saved.clone()).await;
                    }
                    ai_reply = Some(format!(
                        "Gemini adjusted itinerary: {} added, {} updated, {} canceled.",
                        report.added, report.updated, report.canceled
                    ));
                }
                Err(e) => {
                    ai_reply = Some(format!("Note saved, but Gemini adjustment failed: {e}"));
                }
            }
        }

        // Auto-republish encrypted snapshot (and sync via GitHub API if configured).
        let (published, push_message) = republish_snapshot(&db).await;

        // Notify subscribed family devices via Web Push (deep-linked to this event,
        // automatically carrying the event's Live Postcard image banner if attached!).
        let (notice_title, notice_body) = if req.action == CheckInAction::Undo {
            (
                "Check-In Correction".to_owned(),
                if trimmed_note.is_empty() {
                    format!(
                        "Accidental check-in on {} was undone — still scheduled as normal.",
                        ev.title
                    )
                } else {
                    format!("{}: {}", ev.title, trimmed_note)
                },
            )
        } else {
            (
                "Travel Update".to_owned(),
                if ev.status_note.trim().is_empty() {
                    format!("Update on {}", ev.title)
                } else {
                    format!("{}: {}", ev.title, ev.status_note)
                },
            )
        };
        let notice = PushNotice {
            id: uuid::Uuid::new_v4().to_string(),
            title: notice_title,
            body: notice_body,
            url: format!("/?event={}", ev.id),
            tag: "itinerary-family-update".to_owned(),
            image: if req.action != CheckInAction::Undo && !ev.postcard_token.is_empty() {
                Some(format!("/api/postcard/{}.jpg", ev.postcard_token))
            } else {
                None
            },
            created_at: chrono::Utc::now(),
        };
        let (family_notified, _) = notify_family_subscribers(
            &db,
            notice,
            &format!("checkin:{:?}", req.action),
            Some(ev.trip_id.as_str()),
        )
        .await;

        (
            StatusCode::OK,
            Json(CheckInResponse {
                event: ev,
                family_notified,
                ai_reply,
                published,
                push_message,
            }),
        )
            .into_response()
    }

    fn authorize_cron(headers: &axum::http::HeaderMap) -> Result<(), StatusCode> {
        let configured = std::env::var("CRON_SECRET")
            .ok()
            .map(|s| s.trim().to_owned())
            .filter(|s| !s.is_empty());
        let Some(secret) = configured else {
            return if is_local_dev() {
                Ok(())
            } else {
                Err(StatusCode::SERVICE_UNAVAILABLE)
            };
        };
        let header_val = headers
            .get("x-cron-secret")
            .and_then(|v| v.to_str().ok())
            .map(str::trim)
            .or_else(|| {
                headers
                    .get(header::AUTHORIZATION)
                    .and_then(|v| v.to_str().ok())
                    .and_then(|s| s.strip_prefix("Bearer "))
                    .map(str::trim)
            });
        match header_val {
            Some(v) if v == secret => Ok(()),
            _ => Err(StatusCode::UNAUTHORIZED),
        }
    }

    async fn cron_checkins_handler(
        State(db): State<Arc<dyn ItineraryDb>>,
        headers: axum::http::HeaderMap,
    ) -> axum::response::Response {
        if let Err(status) = authorize_cron(&headers) {
            return status.into_response();
        }
        let now = chrono::Utc::now();
        let events = match db.get_events().await {
            Ok(ev) => ev,
            Err(e) => {
                return (
                    StatusCode::INTERNAL_SERVER_ERROR,
                    format!("Database error: {e}"),
                )
                    .into_response();
            }
        };

        let eval = evaluate_checkin_reminders(&events, now, ReminderPolicy::from_env());
        let mut admin_pings_sent = 0usize;

        if !eval.due.is_empty() {
            let admin_subs: Vec<PushSubscriptionRecord> = db
                .get_push_subscriptions()
                .await
                .unwrap_or_default()
                .into_iter()
                .filter(|s| s.role == PushSubscriptionRole::Admin)
                .collect();

            for due in &eval.due {
                let (sent, expired) = dispatch_web_pushes(&admin_subs, &due.prompt).await;
                admin_pings_sent += sent;
                for dead in expired {
                    let _ = db.remove_push_subscription(&dead).await;
                }
                if let Some(mut ev) = events.iter().find(|e| e.id == due.event_id).cloned() {
                    ev.last_reminded_at = Some(now);
                    ev.reminder_count = ev.reminder_count.saturating_add(1);
                    let _ = db.save_event(ev).await;
                }
            }
        }

        (
            StatusCode::OK,
            Json(CronCheckInSummary {
                checked_events: eval.checked_events,
                due_reminders: eval.due.len(),
                admin_pings_sent,
                snoozed_max_reached: eval.snoozed_max_reached,
            }),
        )
            .into_response()
    }

    async fn backup_status_handler(
        axum::Extension(backup): axum::Extension<Arc<BackupManager>>,
        headers: axum::http::HeaderMap,
    ) -> axum::response::Response {
        if let Err(status) = authorize_admin(&headers) {
            return status.into_response();
        }
        Json(backup.status().await).into_response()
    }

    async fn backup_now_handler(
        axum::Extension(backup): axum::Extension<Arc<BackupManager>>,
        headers: axum::http::HeaderMap,
    ) -> axum::response::Response {
        if let Err(status) = authorize_admin(&headers) {
            return status.into_response();
        }
        match backup.run_backup(true).await {
            Ok(BackupRunOutcome::Created(res)) => Json(res).into_response(),
            Ok(BackupRunOutcome::SkippedUnchanged) => (
                StatusCode::INTERNAL_SERVER_ERROR,
                "manual backup unexpectedly skipped",
            )
                .into_response(),
            Err(err) => (StatusCode::INTERNAL_SERVER_ERROR, err).into_response(),
        }
    }

    async fn healthz_handler() -> impl IntoResponse {
        (StatusCode::OK, "ok")
    }

    fn generate_share_token() -> String {
        use ring::rand::{SecureRandom, SystemRandom};
        let mut bytes = [0u8; 32];
        let _ = SystemRandom::new().fill(&mut bytes);
        bytes.iter().map(|b| format!("{b:02x}")).collect()
    }

    fn is_valid_share_token(token: &str) -> bool {
        token.len() == 64 && token.bytes().all(|b| b.is_ascii_hexdigit())
    }

    /// Constant-time string equality for capability tokens so timing cannot
    /// leak prefix matches.
    fn ct_eq(a: &str, b: &str) -> bool {
        let ab = a.as_bytes();
        let bb = b.as_bytes();
        if ab.len() != bb.len() {
            return false;
        }
        let mut diff = 0u8;
        for (&x, &y) in ab.iter().zip(bb.iter()) {
            diff |= x ^ y;
        }
        diff == 0
    }

    /// Admin endpoint: enable, regenerate, or revoke the single-trip capability
    /// URL for trip `{id}` (`POST /api/admin/trips/{id}/share`).
    async fn admin_share_trip_handler(
        State(db): State<Arc<dyn ItineraryDb>>,
        headers: axum::http::HeaderMap,
        Path(id): Path<String>,
        Json(req): Json<crate::models::ShareTripRequest>,
    ) -> axum::response::Response {
        if let Err(status) = authorize_admin(&headers) {
            return status.into_response();
        }
        let Ok(trips) = db.get_trips().await else {
            return (StatusCode::INTERNAL_SERVER_ERROR, "Database error").into_response();
        };
        let Some(mut trip) = trips.into_iter().find(|t| t.id == id) else {
            return (StatusCode::NOT_FOUND, "Trip not found").into_response();
        };
        if let Some(hide) = req.hide_private_notes {
            trip.share_hide_private_notes = hide;
        }
        match req.action.trim().to_ascii_lowercase().as_str() {
            "enable" => {
                if trip.share_token.is_empty() {
                    trip.share_token = generate_share_token();
                }
            }
            "regenerate" => {
                trip.share_token = generate_share_token();
            }
            "revoke" => {
                trip.share_token.clear();
            }
            _ => {
                return (
                    StatusCode::BAD_REQUEST,
                    "action must be 'enable', 'regenerate', or 'revoke'",
                )
                    .into_response();
            }
        }
        if let Err(e) = db.save_trip(trip.clone()).await {
            tracing::error!("Failed to save trip share state: {e:?}");
            return (StatusCode::INTERNAL_SERVER_ERROR, "Database error").into_response();
        }
        let share_path = if trip.share_token.is_empty() {
            String::new()
        } else {
            format!("/trip/{}", trip.share_token)
        };
        Json(crate::models::ShareTripResponse {
            trip_id: trip.id,
            share_token: trip.share_token,
            share_path,
            hide_private_notes: trip.share_hide_private_notes,
        })
        .into_response()
    }

    /// Public capability-URL data endpoint (`GET /api/shared/{token}`): returns
    /// ONLY the single trip matching `token` and its non-canceled scheduled
    /// events, with zero master key required and strict privacy headers.
    async fn shared_trip_data_handler(
        State(db): State<Arc<dyn ItineraryDb>>,
        Path(token): Path<String>,
    ) -> axum::response::Response {
        let no_index = [
            (
                header::HeaderName::from_static("x-robots-tag"),
                header::HeaderValue::from_static("noindex, nofollow"),
            ),
            (
                header::REFERRER_POLICY,
                header::HeaderValue::from_static("no-referrer"),
            ),
            (
                header::CACHE_CONTROL,
                header::HeaderValue::from_static("private, no-store"),
            ),
        ];
        if !is_valid_share_token(&token) {
            return (StatusCode::NOT_FOUND, no_index, "Shared trip not found").into_response();
        }
        let Ok(trips) = db.get_trips().await else {
            return (
                StatusCode::INTERNAL_SERVER_ERROR,
                no_index,
                "Database error",
            )
                .into_response();
        };
        let Some(trip) = trips
            .iter()
            .find(|t| !t.share_token.is_empty() && ct_eq(&t.share_token, &token))
            .cloned()
        else {
            return (StatusCode::NOT_FOUND, no_index, "Shared trip not found").into_response();
        };
        let allowed_trip_ids = crate::models::scoped_trip_ids(&trip.id, &trips);
        let all_events = db.get_events().await.unwrap_or_default();
        let mut scoped_events: Vec<ItineraryEvent> = all_events
            .into_iter()
            .filter(|e| {
                allowed_trip_ids.contains(&e.trip_id)
                    && e.status != crate::models::EventStatus::Canceled
                    && e.start_time.is_some()
            })
            .map(|e| {
                let mut clean = crate::backend::publish::sanitize_event_for_publish(&e);
                // Normalize sub-trip event trip_id onto the shared root trip so the
                // single-trip viewer renders parent + sub-trip events seamlessly together.
                clean.trip_id = trip.id.clone();
                if trip.share_hide_private_notes {
                    clean.booking_ref.clear();
                    clean.details.clear();
                }
                clean
            })
            .collect();
        scoped_events.sort_by_key(|e| e.start_time);

        let public_trip = Trip {
            id: trip.id,
            name: trip.name,
            start_date: trip.start_date,
            end_date: trip.end_date,
            notes: if trip.share_hide_private_notes {
                String::new()
            } else {
                crate::backend::scrub::strip_sensitive_travel_pii(trip.notes.trim())
            },
            ai_context: String::new(),
            share_token: String::new(),
            share_hide_private_notes: trip.share_hide_private_notes,
            parent_trip_id: String::new(),
        };
        let traveler_name = std::env::var("TRAVELER_NAME")
            .ok()
            .filter(|s| !s.trim().is_empty())
            .unwrap_or_else(|| "Zach".to_owned());

        let body = serde_json::json!({
            "traveler_name": traveler_name,
            "updated_at": chrono::Utc::now().to_rfc3339(),
            "notes": "",
            "trips": [public_trip],
            "events": scoped_events,
            "shared_mode": true,
        });
        (StatusCode::OK, no_index, Json(body)).into_response()
    }

    /// Serves the viewer HTML for `/trip/{token}` with strict privacy headers
    /// and zero trip-specific metadata in the HTML `<head>` so messaging link
    /// preview bots never see trip details.
    async fn shared_trip_page_handler(Path(_token): Path<String>) -> axum::response::Response {
        match tokio::fs::read("docs/index.html").await {
            Ok(bytes) => (
                StatusCode::OK,
                [
                    (
                        header::CONTENT_TYPE,
                        header::HeaderValue::from_static("text/html; charset=utf-8"),
                    ),
                    (
                        header::CACHE_CONTROL,
                        header::HeaderValue::from_static("private, no-store"),
                    ),
                    (
                        header::HeaderName::from_static("x-robots-tag"),
                        header::HeaderValue::from_static("noindex, nofollow"),
                    ),
                    (
                        header::REFERRER_POLICY,
                        header::HeaderValue::from_static("no-referrer"),
                    ),
                ],
                bytes,
            )
                .into_response(),
            Err(_) => (StatusCode::NOT_FOUND, "Viewer page not found").into_response(),
        }
    }

    async fn family_viewer_html_handler() -> axum::response::Response {
        match tokio::fs::read("docs/index.html").await {
            Ok(bytes) => (
                StatusCode::OK,
                [
                    (header::CONTENT_TYPE, "text/html; charset=utf-8"),
                    (header::CACHE_CONTROL, "no-cache"),
                ],
                bytes,
            )
                .into_response(),
            Err(_) => (StatusCode::NOT_FOUND, "Viewer page not found").into_response(),
        }
    }

    async fn family_snapshot_json_handler() -> axum::response::Response {
        let publish_path = std::env::var("ITINERARY_PUBLISH_PATH")
            .unwrap_or_else(|_| "docs/itinerary.enc.json".to_owned());
        match tokio::fs::read(&publish_path).await {
            Ok(bytes) => (
                StatusCode::OK,
                [
                    (header::CONTENT_TYPE, "application/json; charset=utf-8"),
                    (header::CACHE_CONTROL, "no-store"),
                ],
                bytes,
            )
                .into_response(),
            Err(_) => (
                StatusCode::NOT_FOUND,
                "No published itinerary found yet (open /admin and click Publish).",
            )
                .into_response(),
        }
    }

    #[derive(Clone, Debug, serde::Serialize, serde::Deserialize)]
    struct LocationPingRequest {
        lat: f64,
        lon: f64,
        #[serde(default)]
        event_id: Option<String>,
    }

    #[derive(Clone, Debug, serde::Serialize)]
    struct StoredLiveLocation {
        lat: f64,
        lon: f64,
        event_id: Option<String>,
        updated_at_utc: String,
        #[serde(skip)]
        recorded_at: chrono::DateTime<chrono::Utc>,
    }

    #[derive(Clone, Default)]
    struct LiveLocationStore {
        latest: Arc<tokio::sync::RwLock<Option<StoredLiveLocation>>>,
    }

    const LIVE_LOCATION_TTL_SECS: i64 = 20 * 60;

    async fn viewer_config_handler() -> impl IntoResponse {
        let google_maps_api_key = std::env::var("GOOGLE_MAPS_API_KEY")
            .unwrap_or_default()
            .trim()
            .to_owned();
        let home_lat = std::env::var("HOME_CITY_LAT")
            .ok()
            .and_then(|v| v.parse::<f64>().ok())
            .unwrap_or(40.7128);
        let home_lon = std::env::var("HOME_CITY_LON")
            .ok()
            .and_then(|v| v.parse::<f64>().ok())
            .unwrap_or(-74.006);
        let home_label = std::env::var("HOME_CITY_LABEL")
            .ok()
            .filter(|v| !v.trim().is_empty())
            .unwrap_or_else(|| "NYC".to_owned());
        Json(serde_json::json!({
            "google_maps_api_key": google_maps_api_key,
            "home_city": {
                "lat": home_lat,
                "lon": home_lon,
                "label": home_label,
            }
        }))
    }

    /// Ground-transit window status returned to the admin device so Android's
    /// native `BackgroundGeolocation` watcher only runs during active
    /// Drive / Train / Bus events and shuts down completely (0% GPS battery)
    /// outside them.
    #[derive(Debug, Clone, serde::Serialize, PartialEq, Eq)]
    pub struct GroundTransitWindowStatus {
        pub active: bool,
        pub event_id: Option<String>,
        pub event_title: Option<String>,
        pub event_type: Option<String>,
        pub next_start_utc: Option<String>,
    }

    /// Evaluate whether the traveler is currently inside a ground-transit
    /// (Drive / Train / Bus) event window, with a 15-minute pre-departure and
    /// post-arrival grace buffer. Immediately becomes inactive once the event
    /// is marked `Arrived` or `Canceled`.
    #[must_use]
    pub fn evaluate_ground_transit_window(
        events: &[ItineraryEvent],
        now: chrono::DateTime<chrono::Utc>,
    ) -> GroundTransitWindowStatus {
        use crate::models::{CheckInStatus, EventStatus, EventType};
        let grace = chrono::Duration::minutes(15);
        let default_dur = chrono::Duration::hours(2);

        let mut active_match: Option<(chrono::DateTime<chrono::Utc>, &ItineraryEvent)> = None;
        let mut next_start: Option<chrono::DateTime<chrono::Utc>> = None;

        for ev in events {
            if !matches!(
                ev.event_type,
                EventType::Car | EventType::Train | EventType::Transit
            ) {
                continue;
            }
            if ev.status == EventStatus::Canceled || ev.check_in_status == CheckInStatus::Arrived {
                continue;
            }
            let Some(start) = ev.start_time else {
                continue;
            };
            let end = ev
                .check_in_eta
                .or(ev.end_time)
                .unwrap_or_else(|| start + default_dur);
            let win_start = start - grace;
            let win_end = end + grace;
            if now >= win_start && now <= win_end {
                if active_match.is_none_or(|(prev_start, _)| start < prev_start) {
                    active_match = Some((start, ev));
                }
            } else if win_start > now && next_start.is_none_or(|prev| win_start < prev) {
                next_start = Some(win_start);
            }
        }

        if let Some((_, ev)) = active_match {
            GroundTransitWindowStatus {
                active: true,
                event_id: Some(ev.id.clone()),
                event_title: Some(ev.title.clone()),
                event_type: Some(format!("{:?}", ev.event_type)),
                next_start_utc: next_start.map(|t| t.to_rfc3339()),
            }
        } else {
            GroundTransitWindowStatus {
                active: false,
                event_id: None,
                event_title: None,
                event_type: None,
                next_start_utc: next_start.map(|t| t.to_rfc3339()),
            }
        }
    }

    async fn admin_transit_window_handler(
        headers: axum::http::HeaderMap,
        State(db): State<Arc<dyn ItineraryDb>>,
    ) -> axum::response::Response {
        if let Err(status) = authorize_admin(&headers) {
            return status.into_response();
        }
        let events = db.get_events().await.unwrap_or_default();
        let status = evaluate_ground_transit_window(&events, chrono::Utc::now());
        Json(status).into_response()
    }

    async fn admin_location_ping_handler(
        headers: axum::http::HeaderMap,
        State(db): State<Arc<dyn ItineraryDb>>,
        axum::Extension(store): axum::Extension<LiveLocationStore>,
        Json(req): Json<LocationPingRequest>,
    ) -> axum::response::Response {
        if let Err(status) = authorize_admin(&headers) {
            return status.into_response();
        }
        if !req.lat.is_finite()
            || !req.lon.is_finite()
            || !(-90.0..=90.0).contains(&req.lat)
            || !(-180.0..=180.0).contains(&req.lon)
        {
            return (StatusCode::BAD_REQUEST, "Invalid lat/lon coordinates").into_response();
        }
        let now = chrono::Utc::now();
        let events = db.get_events().await.unwrap_or_default();
        let window = evaluate_ground_transit_window(&events, now);
        let entry = StoredLiveLocation {
            lat: req.lat,
            lon: req.lon,
            event_id: req.event_id.or(window.event_id.clone()),
            updated_at_utc: now.to_rfc3339(),
            recorded_at: now,
        };
        let mut guard = store.latest.write().await;
        *guard = Some(entry.clone());
        // Silent update: intentionally never sends push notifications to end users.
        Json(serde_json::json!({
            "ok": true,
            "updated_at_utc": entry.updated_at_utc,
            "transit_active": window.active,
            "event_title": window.event_title,
        }))
        .into_response()
    }

    const DEFAULT_ANDROID_APK_URL: &str =
        "https://github.com/zernst3/itinerary-app/releases/download/android-latest/itinerary-android.apk";

    async fn admin_android_apk_handler(headers: axum::http::HeaderMap) -> axum::response::Response {
        if let Err(status) = authorize_admin(&headers) {
            return status.into_response();
        }
        let download_url = std::env::var("ANDROID_APK_URL")
            .ok()
            .map(|v| v.trim().to_owned())
            .filter(|v| !v.is_empty())
            .unwrap_or_else(|| DEFAULT_ANDROID_APK_URL.to_owned());
        Json(serde_json::json!({
            "available": true,
            "download_url": download_url,
        }))
        .into_response()
    }

    async fn live_location_handler(
        axum::Extension(store): axum::Extension<LiveLocationStore>,
    ) -> impl IntoResponse {
        let guard = store.latest.read().await;
        if let Some(loc) = guard.as_ref() {
            let age_secs = (chrono::Utc::now() - loc.recorded_at).num_seconds();
            if age_secs <= LIVE_LOCATION_TTL_SECS {
                return Json(serde_json::json!({
                    "available": true,
                    "lat": loc.lat,
                    "lon": loc.lon,
                    "event_id": loc.event_id,
                    "updated_at_utc": loc.updated_at_utc,
                }));
            }
        }
        Json(serde_json::json!({ "available": false }))
    }

    async fn family_doc_asset_handler(
        path: &'static str,
        content_type: &'static str,
    ) -> axum::response::Response {
        match tokio::fs::read(path).await {
            Ok(bytes) => (
                StatusCode::OK,
                [(header::CONTENT_TYPE, content_type)],
                bytes,
            )
                .into_response(),
            Err(_) => StatusCode::NOT_FOUND.into_response(),
        }
    }

    /// Build the `/api/*` router (Axum 0.8 `{id}` syntax). Factored out so
    /// tests verify all routes without needing `dx`'s `public/` directory.
    pub fn build_api_router(db: Arc<dyn ItineraryDb>) -> Router {
        let db_path = db
            .local_file_path()
            .unwrap_or_else(|| PathBuf::from("local_db.json"));
        let backup = Arc::new(BackupManager::new(BackupConfig::from_env(db_path)));
        build_api_router_with_backup(db, backup)
    }

    fn build_api_router_with_backup(
        db: Arc<dyn ItineraryDb>,
        backup: Arc<BackupManager>,
    ) -> Router {
        Router::new()
            .route("/healthz", get(healthz_handler))
            .route("/", get(family_viewer_html_handler))
            .route("/index.html", get(family_viewer_html_handler))
            .route("/trip/{token}", get(shared_trip_page_handler))
            .route("/api/shared/{token}", get(shared_trip_data_handler))
            .route("/itinerary.enc.json", get(family_snapshot_json_handler))
            .route(
                "/manifest.json",
                get(|| family_doc_asset_handler("docs/manifest.json", "application/manifest+json")),
            )
            .route(
                "/sw.js",
                get(|| family_doc_asset_handler("docs/sw.js", "application/javascript")),
            )
            .route(
                "/calendar.js",
                get(|| family_doc_asset_handler("docs/calendar.js", "application/javascript")),
            )
            .route(
                "/viewer_helpers.js",
                get(|| {
                    family_doc_asset_handler("docs/viewer_helpers.js", "application/javascript")
                }),
            )
            .route(
                "/bg_textures.js",
                get(|| family_doc_asset_handler("docs/bg_textures.js", "application/javascript")),
            )
            .route(
                "/bg_scene.js",
                get(|| family_doc_asset_handler("docs/bg_scene.js", "application/javascript")),
            )
            .route(
                "/bg_live_engine.js",
                get(|| {
                    family_doc_asset_handler("docs/bg_live_engine.js", "application/javascript")
                }),
            )
            .route(
                "/robots.txt",
                get(|| family_doc_asset_handler("docs/robots.txt", "text/plain; charset=utf-8")),
            )
            .route(
                "/favicon.ico",
                get(|| family_doc_asset_handler("docs/icons/icon-192.png", "image/png")),
            )
            .route(
                "/apple-touch-icon.png",
                get(|| family_doc_asset_handler("docs/icons/apple-touch-icon.png", "image/png")),
            )
            .route("/api/auth/mode", get(auth_mode_handler))
            .route(
                "/api/trips",
                get(get_trips_handler).post(upsert_trip_handler),
            )
            .route(
                "/api/admin/trips/{id}/share",
                post(admin_share_trip_handler),
            )
            .route(
                "/api/notes",
                get(get_notes_handler).post(save_notes_handler),
            )
            .route(
                "/api/events",
                get(get_events_handler).post(upsert_event_handler),
            )
            .route("/api/events/{id}", delete(delete_event_handler))
            .route("/api/events/{id}/status", post(set_event_status_handler))
            .route(
                "/api/events/{id}/postcard",
                post(update_event_postcard_handler)
                    .layer(axum::extract::DefaultBodyLimit::max(6 * 1024 * 1024)),
            )
            .route("/api/postcard/{filename}", get(serve_postcard_handler))
            .route(
                "/api/admin/events/{id}/pass",
                post(admin_attach_pass_handler)
                    .layer(axum::extract::DefaultBodyLimit::max(8 * 1024 * 1024)),
            )
            .route(
                "/api/admin/events/{id}/pass/{pass_id}",
                delete(admin_delete_pass_handler),
            )
            .route(
                "/api/admin/passes/auto-attach",
                post(admin_auto_attach_pass_handler)
                    .layer(axum::extract::DefaultBodyLimit::max(8 * 1024 * 1024)),
            )
            .route(
                "/api/admin/passes/{filename}",
                get(admin_serve_pass_file_handler),
            )
            .route(
                "/api/auth/login",
                post(crate::backend::handlers::login_handler),
            )
            .route(
                "/api/auth/verify",
                post(crate::backend::handlers::verify_handler),
            )
            .route("/api/chat", post(chat_handler))
            .route("/api/inbox/scan", post(scan_inbox_handler))
            .route("/api/publish", post(publish_handler))
            .route("/api/publish/push", post(publish_and_push_handler))
            .route("/api/push/vapid-key", get(vapid_key_handler))
            .route("/api/push/subscribe", post(push_subscribe_handler))
            .route("/api/push/unsubscribe", post(push_unsubscribe_handler))
            .route("/api/push/status", post(push_status_handler))
            .route("/api/push/latest", get(push_latest_handler))
            .route("/api/push/history", get(push_history_handler))
            .route("/api/version", get(version_handler))
            .route("/api/viewer-config", get(viewer_config_handler))
            .route("/api/admin/android-apk", get(admin_android_apk_handler))
            .route("/api/admin/replies", get(admin_replies_handler))
            .route("/api/admin/notifications", get(admin_notifications_handler))
            .route(
                "/api/admin/transit-window",
                get(admin_transit_window_handler),
            )
            .route(
                "/api/admin/location-ping",
                post(admin_location_ping_handler),
            )
            .route("/api/live-location", get(live_location_handler))
            .route("/api/flight-status/{id}", get(flight_status_handler))
            .route("/api/calendar/{token}", get(calendar_feed_handler))
            .route("/api/admin/broadcast", post(admin_broadcast_handler))
            .route("/api/push/log-error", post(push_log_error_handler))
            .route("/api/client-error", post(push_log_error_handler))
            .route("/api/checkin/{id}", post(checkin_handler))
            .route("/api/checkin/{id}/reply", post(checkin_reply_handler))
            .route("/api/cron/checkins", post(cron_checkins_handler))
            .route("/api/backup/status", get(backup_status_handler))
            .route("/api/backup/now", post(backup_now_handler))
            .route(
                "/api/ingest",
                post(crate::backend::mailgun_webhook::handle_inbound_email).layer(
                    axum::extract::DefaultBodyLimit::max(
                        AppConfig::from_env().email_ingest_max_body_bytes,
                    ),
                ),
            )
            .layer(axum::Extension(backup))
            .layer(axum::Extension(FlightStatusCache::new()))
            .layer(axum::Extension(LiveLocationStore::default()))
            .with_state(db)
    }

    /// Build the main Axum Router (API + encrypted family viewer + Dioxus SSR + static assets).
    pub fn build_router() -> Router {
        let db_path =
            std::env::var("ITINERARY_DB_PATH").unwrap_or_else(|_| "local_db.json".to_owned());
        tracing::info!("Initializing LocalJsonDb at {db_path}");
        let backup = Arc::new(BackupManager::new(BackupConfig::from_env(PathBuf::from(
            &db_path,
        ))));
        Arc::clone(&backup).spawn_background_loop();
        let db: Arc<dyn ItineraryDb> = Arc::new(LocalJsonDb::new(db_path));
        let flight_cache = FlightStatusCache::new();
        if tokio::runtime::Handle::try_current().is_ok() {
            let db_boot = Arc::clone(&db);
            tokio::spawn(async move {
                let _ = republish_snapshot(&db_boot).await;
                maybe_notify_deploy_update(db_boot).await;
            });
            spawn_flight_watcher(Arc::clone(&db), flight_cache.clone());
        }

        let state = FullstackState::new(ServeConfig::new(), App);
        let api_router =
            build_api_router_with_backup(db, backup).layer(axum::Extension(flight_cache));

        let router: Router<FullstackState> = Router::new()
            // `no-cache` makes browsers revalidate (cheap 304s) instead of
            // heuristically reusing a stale stylesheet/manifest after a deploy.
            .nest_service(
                "/static",
                tower_http::set_header::SetResponseHeader::overriding(
                    ServeDir::new("assets"),
                    header::CACHE_CONTROL,
                    axum::http::HeaderValue::from_static("no-cache"),
                ),
            )
            .nest_service("/icons", ServeDir::new("docs/icons"))
            .nest_service("/textures", ServeDir::new("docs/textures"))
            .nest_service("/preview", ServeDir::new("docs"))
            .serve_static_assets()
            .register_server_functions();

        router
            .fallback(get(render_handler))
            .with_state(state)
            .merge(api_router)
    }

    #[cfg(test)]
    mod router_tests {
        #![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

        use super::*;

        /// Regression test: Axum 0.8 panics at router construction if `:id` is
        /// used instead of `{id}`. Verify `build_api_router` succeeds cleanly.
        #[test]
        fn build_api_router_succeeds_with_axum_08_route_syntax() {
            let tmp = std::env::temp_dir().join(format!(
                "itinerary_router_test_{}.json",
                uuid::Uuid::new_v4()
            ));
            let db: Arc<dyn ItineraryDb> = Arc::new(LocalJsonDb::new(&tmp));
            let _router = build_api_router(db);
            let _ = std::fs::remove_file(tmp);
        }

        /// The family viewer loads its "Add to calendar" builder from
        /// `/calendar.js` with no sign-in, like `/sw.js`.
        #[tokio::test]
        async fn serves_calendar_script_publicly() {
            use tower::ServiceExt;

            let tmp = std::env::temp_dir().join(format!(
                "itinerary_router_test_{}.json",
                uuid::Uuid::new_v4()
            ));
            let db: Arc<dyn ItineraryDb> = Arc::new(LocalJsonDb::new(&tmp));
            let router = build_api_router(db);
            let response = router
                .oneshot(
                    axum::http::Request::builder()
                        .uri("/calendar.js")
                        .body(axum::body::Body::empty())
                        .unwrap(),
                )
                .await
                .unwrap();
            let _ = std::fs::remove_file(tmp);

            assert_eq!(response.status(), StatusCode::OK);
            assert_eq!(
                response.headers().get(header::CONTENT_TYPE).unwrap(),
                "application/javascript"
            );
            let body = axum::body::to_bytes(response.into_body(), 1024 * 1024)
                .await
                .unwrap();
            let text = String::from_utf8(body.to_vec()).unwrap();
            assert!(text.contains("ItineraryCalendar"));
        }

        #[tokio::test]
        async fn serves_latest_push_notice_with_no_store_and_tracks_deploy_version() {
            use tower::ServiceExt;

            let tmp = std::env::temp_dir().join(format!(
                "itinerary_push_notice_test_{}.json",
                uuid::Uuid::new_v4()
            ));
            let db: Arc<dyn ItineraryDb> = Arc::new(LocalJsonDb::new(&tmp));
            let notice = PushNotice {
                id: "n-1".to_owned(),
                title: "Update from Zachary".to_owned(),
                body: "Landed early, grabbing coffee!".to_owned(),
                url: "/".to_owned(),
                tag: "itinerary-admin-broadcast".to_owned(),
                image: None,
                created_at: chrono::Utc::now(),
            };
            db.set_latest_push_notice(notice.clone()).await.unwrap();
            let notice2 = PushNotice {
                id: "n-2".to_owned(),
                title: "New Itinerary Event".to_owned(),
                body: "New event added: Dinner".to_owned(),
                url: "/?event=ev-9".to_owned(),
                tag: "itinerary-new-event".to_owned(),
                image: None,
                created_at: chrono::Utc::now(),
            };
            db.set_latest_push_notice(notice2.clone()).await.unwrap();
            db.set_last_notified_version("rev-001".to_owned())
                .await
                .unwrap();
            assert_eq!(
                db.get_last_notified_version().await.unwrap().as_deref(),
                Some("rev-001")
            );

            let router = build_api_router(db);
            let response = router
                .clone()
                .oneshot(
                    axum::http::Request::builder()
                        .uri("/api/push/latest")
                        .body(axum::body::Body::empty())
                        .unwrap(),
                )
                .await
                .unwrap();
            assert_eq!(response.status(), StatusCode::OK);
            assert_eq!(
                response.headers().get(header::CACHE_CONTROL).unwrap(),
                "no-store"
            );
            let body = axum::body::to_bytes(response.into_body(), 1024 * 1024)
                .await
                .unwrap();
            let parsed: Option<PushNotice> = serde_json::from_slice(&body).unwrap();
            assert_eq!(parsed.unwrap().body, notice2.body);

            let hist_resp = router
                .oneshot(
                    axum::http::Request::builder()
                        .uri("/api/push/history")
                        .body(axum::body::Body::empty())
                        .unwrap(),
                )
                .await
                .unwrap();
            let _ = std::fs::remove_file(tmp);
            assert_eq!(hist_resp.status(), StatusCode::OK);
            let hist_body = axum::body::to_bytes(hist_resp.into_body(), 1024 * 1024)
                .await
                .unwrap();
            let history: Vec<PushNotice> = serde_json::from_slice(&hist_body).unwrap();
            assert_eq!(history.len(), 2);
            assert_eq!(history[0].id, "n-2");
            assert_eq!(history[1].id, "n-1");
        }

        #[tokio::test]
        async fn serves_secret_calendar_feed_and_rejects_wrong_token() {
            use tower::ServiceExt;

            let tmp = std::env::temp_dir().join(format!(
                "itinerary_cal_feed_test_{}.json",
                uuid::Uuid::new_v4()
            ));
            let db: Arc<dyn ItineraryDb> = Arc::new(LocalJsonDb::new(&tmp));
            let token = db.get_or_create_calendar_feed_token().await.unwrap();
            let router = build_api_router(db);

            let ok_resp = router
                .clone()
                .oneshot(
                    axum::http::Request::builder()
                        .uri(format!("/api/calendar/{token}.ics"))
                        .body(axum::body::Body::empty())
                        .unwrap(),
                )
                .await
                .unwrap();
            assert_eq!(ok_resp.status(), StatusCode::OK);
            assert_eq!(
                ok_resp.headers().get(header::CONTENT_TYPE).unwrap(),
                "text/calendar; charset=utf-8"
            );
            let body = axum::body::to_bytes(ok_resp.into_body(), 1024 * 1024)
                .await
                .unwrap();
            assert!(String::from_utf8(body.to_vec())
                .unwrap()
                .starts_with("BEGIN:VCALENDAR\r\n"));

            let bad_resp = router
                .oneshot(
                    axum::http::Request::builder()
                        .uri("/api/calendar/wrong-token.ics")
                        .body(axum::body::Body::empty())
                        .unwrap(),
                )
                .await
                .unwrap();
            let _ = std::fs::remove_file(tmp);
            assert_eq!(bad_resp.status(), StatusCode::NOT_FOUND);
        }

        #[tokio::test]
        async fn serves_viewer_config_live_engine_and_default_live_location() {
            use tower::ServiceExt;

            let tmp = std::env::temp_dir().join(format!(
                "itinerary_viewer_cfg_test_{}.json",
                uuid::Uuid::new_v4()
            ));
            let db: Arc<dyn ItineraryDb> = Arc::new(LocalJsonDb::new(&tmp));
            let router = build_api_router(db);

            // 1. /api/viewer-config returns JSON with google_maps_api_key and home_city
            let cfg_resp = router
                .clone()
                .oneshot(
                    axum::http::Request::builder()
                        .uri("/api/viewer-config")
                        .body(axum::body::Body::empty())
                        .unwrap(),
                )
                .await
                .unwrap();
            assert_eq!(cfg_resp.status(), StatusCode::OK);
            let cfg_body = axum::body::to_bytes(cfg_resp.into_body(), 64 * 1024)
                .await
                .unwrap();
            let cfg_json: serde_json::Value = serde_json::from_slice(&cfg_body).unwrap();
            assert!(cfg_json.get("google_maps_api_key").is_some());
            assert!(cfg_json["home_city"]["lat"].as_f64().is_some());

            // 2. /bg_live_engine.js is served publicly as JavaScript
            let engine_resp = router
                .clone()
                .oneshot(
                    axum::http::Request::builder()
                        .uri("/bg_live_engine.js")
                        .body(axum::body::Body::empty())
                        .unwrap(),
                )
                .await
                .unwrap();
            assert_eq!(engine_resp.status(), StatusCode::OK);
            assert_eq!(
                engine_resp.headers().get(header::CONTENT_TYPE).unwrap(),
                "application/javascript"
            );

            // 3. /api/live-location defaults to available: false when no ping has been recorded
            let loc_resp = router
                .clone()
                .oneshot(
                    axum::http::Request::builder()
                        .uri("/api/live-location")
                        .body(axum::body::Body::empty())
                        .unwrap(),
                )
                .await
                .unwrap();
            assert_eq!(loc_resp.status(), StatusCode::OK);
            let loc_body = axum::body::to_bytes(loc_resp.into_body(), 64 * 1024)
                .await
                .unwrap();
            let loc_json: serde_json::Value = serde_json::from_slice(&loc_body).unwrap();
            assert_eq!(loc_json["available"], serde_json::json!(false));

            // 4. /api/admin/location-ping rejects out-of-range coordinates with 400
            let bad_ping = router
                .clone()
                .oneshot(
                    axum::http::Request::builder()
                        .method("POST")
                        .uri("/api/admin/location-ping")
                        .header(header::CONTENT_TYPE, "application/json")
                        .body(axum::body::Body::from(r#"{"lat":999.0,"lon":-74.006}"#))
                        .unwrap(),
                )
                .await
                .unwrap();
            assert_eq!(bad_ping.status(), StatusCode::BAD_REQUEST);

            // 5. Valid ping stores silent live coordinates and exposes them via /api/live-location
            let ok_ping = router
                .clone()
                .oneshot(
                    axum::http::Request::builder()
                        .method("POST")
                        .uri("/api/admin/location-ping")
                        .header(header::CONTENT_TYPE, "application/json")
                        .body(axum::body::Body::from(
                            r#"{"lat":40.7128,"lon":-74.006,"event_id":"ev-train-1"}"#,
                        ))
                        .unwrap(),
                )
                .await
                .unwrap();
            assert_eq!(ok_ping.status(), StatusCode::OK);

            let live_after = router
                .oneshot(
                    axum::http::Request::builder()
                        .uri("/api/live-location")
                        .body(axum::body::Body::empty())
                        .unwrap(),
                )
                .await
                .unwrap();
            let _ = std::fs::remove_file(tmp);
            assert_eq!(live_after.status(), StatusCode::OK);
            let live_body = axum::body::to_bytes(live_after.into_body(), 64 * 1024)
                .await
                .unwrap();
            let live_json: serde_json::Value = serde_json::from_slice(&live_body).unwrap();
            assert_eq!(live_json["available"], serde_json::json!(true));
            assert_eq!(live_json["event_id"], serde_json::json!("ev-train-1"));

            // 6. /api/admin/android-apk returns the Capacitor APK download URL
            let apk_router = build_api_router(Arc::new(LocalJsonDb::new(
                std::env::temp_dir()
                    .join(format!("itinerary_apk_test_{}.json", uuid::Uuid::new_v4())),
            )));
            let apk_resp = apk_router
                .oneshot(
                    axum::http::Request::builder()
                        .uri("/api/admin/android-apk")
                        .body(axum::body::Body::empty())
                        .unwrap(),
                )
                .await
                .unwrap();
            assert_eq!(apk_resp.status(), StatusCode::OK);
            let apk_body = axum::body::to_bytes(apk_resp.into_body(), 16 * 1024)
                .await
                .unwrap();
            let apk_json: serde_json::Value = serde_json::from_slice(&apk_body).unwrap();
            assert_eq!(apk_json["available"], serde_json::json!(true));
            assert!(apk_json["download_url"].as_str().unwrap().ends_with(".apk"));
        }

        #[tokio::test]
        async fn postcard_endpoint_validates_saves_and_removes() {
            use tower::ServiceExt;

            let tmp_dir = std::env::temp_dir()
                .join(format!("itinerary_postcard_test_{}", uuid::Uuid::new_v4()));
            let _ = std::fs::create_dir_all(&tmp_dir);
            let tmp = tmp_dir.join("local_db.json");
            let db: Arc<dyn ItineraryDb> = Arc::new(LocalJsonDb::new(&tmp));
            let ev = ItineraryEvent {
                id: "ev-pc-1".to_owned(),
                trip_id: "t-1".to_owned(),
                title: "Stay in Riga".to_owned(),
                start_time: Some(chrono::Utc::now()),
                end_time: None,
                timezone: "Europe/Riga".to_owned(),
                end_timezone: String::new(),
                location_name: "Old Town Hotel".to_owned(),
                address: String::new(),
                city: "Riga".to_owned(),
                provider: String::new(),
                who: String::new(),
                booking_ref: String::new(),
                tracking_number: String::new(),
                tracking_url: String::new(),
                details: String::new(),
                event_type: crate::models::EventType::Accommodation,
                source: "manual".to_owned(),
                status: EventStatus::Scheduled,
                status_note: String::new(),
                check_in_status: CheckInStatus::Pending,
                check_in_eta: None,
                last_reminded_at: None,
                reminder_count: 0,
                postcard_token: String::new(),
                postcard_image: String::new(),
                postcard_caption: String::new(),
                postcard_taken_at: None,
                original_start_time: None,
                original_end_time: None,
                passes: Vec::new(),
            };
            db.save_event(ev).await.unwrap();
            let router = build_api_router(Arc::clone(&db));

            // 1. Rejects non-JPEG/WebP data URLs
            let bad = router
                .clone()
                .oneshot(
                    axum::http::Request::builder()
                        .method("POST")
                        .uri("/api/events/ev-pc-1/postcard")
                        .header(header::CONTENT_TYPE, "application/json")
                        .body(axum::body::Body::from(
                            r#"{"image_data_url":"data:text/html;base64,PHNjcmlwdD4=","caption":"bad"}"#,
                        ))
                        .unwrap(),
                )
                .await
                .unwrap();
            assert_eq!(bad.status(), StatusCode::BAD_REQUEST);

            // 2. Accepts valid JPEG data URL, writes to /postcards/<token>.jpg, and serves it
            let ok = router
                .clone()
                .oneshot(
                    axum::http::Request::builder()
                        .method("POST")
                        .uri("/api/events/ev-pc-1/postcard")
                        .header(header::CONTENT_TYPE, "application/json")
                        .body(axum::body::Body::from(
                            r#"{"image_data_url":"data:image/jpeg;base64,/9j/4AAQSkZJRg==","caption":"Made it to Riga!","notify_family":true}"#,
                        ))
                        .unwrap(),
                )
                .await
                .unwrap();
            assert_eq!(ok.status(), StatusCode::OK);
            let stored = db.get_events().await.unwrap();
            let tok = stored[0].postcard_token.clone();
            assert_eq!(stored[0].postcard_caption, "Made it to Riga!");
            assert!(tok.len() >= 32);
            assert!(stored[0].postcard_image.is_empty());
            assert!(stored[0].postcard_taken_at.is_some());

            // 3. GET /api/postcard/<token>.jpg serves the JPEG bytes cleanly
            let fetch_img = router
                .clone()
                .oneshot(
                    axum::http::Request::builder()
                        .uri(format!("/api/postcard/{tok}.jpg"))
                        .body(axum::body::Body::empty())
                        .unwrap(),
                )
                .await
                .unwrap();
            assert_eq!(fetch_img.status(), StatusCode::OK);
            assert_eq!(
                fetch_img.headers().get(header::CONTENT_TYPE).unwrap(),
                "image/jpeg"
            );

            // 4. Latest push notice carries the postcard image URL banner
            let latest_notice = db.get_latest_push_notice().await.unwrap().unwrap();
            assert_eq!(
                latest_notice.image.as_deref(),
                Some(format!("/api/postcard/{tok}.jpg").as_str())
            );

            // 5. Empty image_data_url removes the postcard & deletes the file from disk
            let rm = router
                .clone()
                .oneshot(
                    axum::http::Request::builder()
                        .method("POST")
                        .uri("/api/events/ev-pc-1/postcard")
                        .header(header::CONTENT_TYPE, "application/json")
                        .body(axum::body::Body::from(
                            r#"{"image_data_url":"","caption":""}"#,
                        ))
                        .unwrap(),
                )
                .await
                .unwrap();
            assert_eq!(rm.status(), StatusCode::OK);
            let after = db.get_events().await.unwrap();
            assert!(after[0].postcard_token.is_empty());
            assert!(after[0].postcard_taken_at.is_none());

            let gone = router
                .oneshot(
                    axum::http::Request::builder()
                        .uri(format!("/api/postcard/{tok}.jpg"))
                        .body(axum::body::Body::empty())
                        .unwrap(),
                )
                .await
                .unwrap();
            let _ = std::fs::remove_dir_all(tmp_dir);
            assert_eq!(gone.status(), StatusCode::NOT_FOUND);
        }

        #[tokio::test]
        async fn version_and_checkin_reply_endpoints_work_cleanly() {
            use tower::ServiceExt;

            let tmp = std::env::temp_dir().join(format!(
                "itinerary_reply_test_{}.json",
                uuid::Uuid::new_v4()
            ));
            let db: Arc<dyn ItineraryDb> = Arc::new(LocalJsonDb::new(&tmp));
            let router = build_api_router(Arc::clone(&db));

            // 1. /api/version returns a non-empty version string with no-store
            let ver = router
                .clone()
                .oneshot(
                    axum::http::Request::builder()
                        .uri("/api/version")
                        .body(axum::body::Body::empty())
                        .unwrap(),
                )
                .await
                .unwrap();
            assert_eq!(ver.status(), StatusCode::OK);
            let ver_body = axum::body::to_bytes(ver.into_body(), 4096).await.unwrap();
            let ver_json: serde_json::Value = serde_json::from_slice(&ver_body).unwrap();
            assert!(!ver_json["version"].as_str().unwrap_or("").is_empty());

            // 2. Family posts a 👍 reply to a check-in event
            let post_reply = router
                .clone()
                .oneshot(
                    axum::http::Request::builder()
                        .method("POST")
                        .uri("/api/checkin/ev-flight-1/reply")
                        .header(header::CONTENT_TYPE, "application/json")
                        .body(axum::body::Body::from(
                            r#"{"sender_name":"Mom","reaction":"👍","message":"Glad you landed safely!"}"#,
                        ))
                        .unwrap(),
                )
                .await
                .unwrap();
            assert_eq!(post_reply.status(), StatusCode::OK);

            // 3. Admin reads recent replies from /api/admin/replies
            let list = router
                .oneshot(
                    axum::http::Request::builder()
                        .uri("/api/admin/replies")
                        .body(axum::body::Body::empty())
                        .unwrap(),
                )
                .await
                .unwrap();
            let _ = std::fs::remove_file(tmp);
            assert_eq!(list.status(), StatusCode::OK);
            let list_body = axum::body::to_bytes(list.into_body(), 16 * 1024)
                .await
                .unwrap();
            let replies: Vec<crate::models::CheckInReplyRecord> =
                serde_json::from_slice(&list_body).unwrap();
            assert_eq!(replies.len(), 1);
            assert_eq!(replies[0].sender_name, "Mom");
            assert_eq!(replies[0].reaction, "👍");
            assert_eq!(replies[0].message, "Glad you landed safely!");

            // 4. Admin-scoped latest notice & history carry sender name + message (without polluting family history)
            let admin_notice = db.get_latest_admin_notice().await.unwrap().unwrap();
            assert_eq!(admin_notice.title, "👍 Mom replied");
            assert!(admin_notice.body.contains("Glad you landed safely!"));
            assert_eq!(admin_notice.url, "/admin");
            assert!(db.get_push_history().await.unwrap().is_empty());
            assert_eq!(db.get_admin_push_history().await.unwrap().len(), 1);
        }

        #[tokio::test]
        async fn push_latest_isolates_admin_notices_from_family_devices() {
            use tower::ServiceExt;

            let tmp = std::env::temp_dir().join(format!(
                "itinerary_push_iso_test_{}.json",
                uuid::Uuid::new_v4()
            ));
            let db: Arc<dyn ItineraryDb> = Arc::new(LocalJsonDb::new(&tmp));
            let admin_ep = "https://fcm.googleapis.com/fcm/send/admin-dev".to_owned();
            let family_ep = "https://fcm.googleapis.com/fcm/send/family-dev".to_owned();

            db.save_push_subscription(PushSubscriptionRecord {
                id: "s-adm".to_owned(),
                role: PushSubscriptionRole::Admin,
                endpoint: admin_ep.clone(),
                p256dh: "k1".to_owned(),
                auth: "a1".to_owned(),
                label: "Admin Pixel".to_owned(),
                created_at: chrono::Utc::now().to_rfc3339(),
                trip_id: None,
            })
            .await
            .unwrap();
            db.save_push_subscription(PushSubscriptionRecord {
                id: "s-fam".to_owned(),
                role: PushSubscriptionRole::Family,
                endpoint: family_ep.clone(),
                p256dh: "k2".to_owned(),
                auth: "a2".to_owned(),
                label: "Mom Phone".to_owned(),
                created_at: chrono::Utc::now().to_rfc3339(),
                trip_id: None,
            })
            .await
            .unwrap();

            // Older family notice, newer admin reply notice
            let t1 = chrono::Utc::now() - chrono::Duration::seconds(30);
            let t2 = chrono::Utc::now();
            db.set_latest_push_notice(PushNotice {
                id: "fam-1".to_owned(),
                title: "Travel Update".to_owned(),
                body: "Landed in Rome!".to_owned(),
                url: "/?event=ev-1".to_owned(),
                tag: "itinerary-family-update".to_owned(),
                image: None,
                created_at: t1,
            })
            .await
            .unwrap();
            db.set_latest_admin_notice(PushNotice {
                id: "adm-1".to_owned(),
                title: "👍 Mom replied".to_owned(),
                body: "Glad you landed!".to_owned(),
                url: "/admin".to_owned(),
                tag: "itinerary-admin-reply-1".to_owned(),
                image: None,
                created_at: t2,
            })
            .await
            .unwrap();

            let router = build_api_router(Arc::clone(&db));

            // Admin device gets the newer admin notice
            let adm_resp = router
                .clone()
                .oneshot(
                    axum::http::Request::builder()
                        .uri(format!("/api/push/latest?endpoint={admin_ep}"))
                        .body(axum::body::Body::empty())
                        .unwrap(),
                )
                .await
                .unwrap();
            let adm_body = axum::body::to_bytes(adm_resp.into_body(), 8192)
                .await
                .unwrap();
            let adm_json: serde_json::Value = serde_json::from_slice(&adm_body).unwrap();
            assert_eq!(adm_json["id"], "adm-1");

            // Family device NEVER sees the admin notice
            let fam_resp = router
                .oneshot(
                    axum::http::Request::builder()
                        .uri(format!("/api/push/latest?endpoint={family_ep}"))
                        .body(axum::body::Body::empty())
                        .unwrap(),
                )
                .await
                .unwrap();
            let _ = std::fs::remove_file(tmp);
            let fam_body = axum::body::to_bytes(fam_resp.into_body(), 8192)
                .await
                .unwrap();
            let fam_json: serde_json::Value = serde_json::from_slice(&fam_body).unwrap();
            assert_eq!(fam_json["id"], "fam-1");
        }

        #[tokio::test]
        async fn checkin_attaches_postcard_image_and_upsert_preserves_postcard() {
            use tower::ServiceExt;

            let tmp_dir = std::env::temp_dir().join(format!(
                "itinerary_pc_preserve_test_{}",
                uuid::Uuid::new_v4()
            ));
            let _ = std::fs::create_dir_all(&tmp_dir);
            let tmp = tmp_dir.join("local_db.json");
            let db: Arc<dyn ItineraryDb> = Arc::new(LocalJsonDb::new(&tmp));
            let ev = ItineraryEvent {
                id: "ev-rome-1".to_owned(),
                trip_id: "t-1".to_owned(),
                title: "Stay in Rome".to_owned(),
                start_time: Some(chrono::Utc::now()),
                end_time: None,
                timezone: "Europe/Rome".to_owned(),
                end_timezone: String::new(),
                location_name: "Trastevere".to_owned(),
                address: String::new(),
                city: "Rome".to_owned(),
                provider: String::new(),
                who: String::new(),
                booking_ref: String::new(),
                tracking_number: String::new(),
                tracking_url: String::new(),
                details: String::new(),
                event_type: crate::models::EventType::Accommodation,
                source: "manual".to_owned(),
                status: EventStatus::Scheduled,
                status_note: String::new(),
                check_in_status: CheckInStatus::Pending,
                check_in_eta: None,
                last_reminded_at: None,
                reminder_count: 0,
                postcard_token: String::new(),
                postcard_image: String::new(),
                postcard_caption: String::new(),
                postcard_taken_at: None,
                original_start_time: None,
                original_end_time: None,
                passes: Vec::new(),
            };
            db.save_event(ev.clone()).await.unwrap();
            let router = build_api_router(Arc::clone(&db));

            // 1. Attach postcard #1
            let pc1 = router
                .clone()
                .oneshot(
                    axum::http::Request::builder()
                        .method("POST")
                        .uri("/api/events/ev-rome-1/postcard")
                        .header(header::CONTENT_TYPE, "application/json")
                        .body(axum::body::Body::from(
                            r#"{"image_data_url":"data:image/jpeg;base64,/9j/4AAQSkZJRg==","caption":"Balcony view","notify_family":false}"#,
                        ))
                        .unwrap(),
                )
                .await
                .unwrap();
            assert_eq!(pc1.status(), StatusCode::OK);
            let tok1 = db.get_events().await.unwrap()[0].postcard_token.clone();
            assert!(tmp_dir
                .join("postcards")
                .join(format!("{tok1}.jpg"))
                .exists());

            // 2. Replace with postcard #2 -> old file is cleaned up from disk
            let pc2 = router
                .clone()
                .oneshot(
                    axum::http::Request::builder()
                        .method("POST")
                        .uri("/api/events/ev-rome-1/postcard")
                        .header(header::CONTENT_TYPE, "application/json")
                        .body(axum::body::Body::from(
                            r#"{"image_data_url":"data:image/jpeg;base64,/9j/4AAQSkZJRgABAQ==","caption":"Sunset view","notify_family":false}"#,
                        ))
                        .unwrap(),
                )
                .await
                .unwrap();
            assert_eq!(pc2.status(), StatusCode::OK);
            let tok2 = db.get_events().await.unwrap()[0].postcard_token.clone();
            assert_ne!(tok1, tok2);
            assert!(!tmp_dir
                .join("postcards")
                .join(format!("{tok1}.jpg"))
                .exists());
            assert!(tmp_dir
                .join("postcards")
                .join(format!("{tok2}.jpg"))
                .exists());

            // 3. Editing event title via POST /api/events preserves postcard_token & caption
            let mut edited = ev;
            edited.title = "Stay in Trastevere, Rome".to_owned();
            let up = router
                .clone()
                .oneshot(
                    axum::http::Request::builder()
                        .method("POST")
                        .uri("/api/events")
                        .header(header::CONTENT_TYPE, "application/json")
                        .body(axum::body::Body::from(serde_json::to_vec(&edited).unwrap()))
                        .unwrap(),
                )
                .await
                .unwrap();
            assert_eq!(up.status(), StatusCode::OK);
            let after_edit = db.get_events().await.unwrap();
            assert_eq!(after_edit[0].postcard_token, tok2);
            assert_eq!(after_edit[0].postcard_caption, "Sunset view");

            // 4. Arrival check-in automatically carries the postcard image URL on the push notice
            let ci = router
                .oneshot(
                    axum::http::Request::builder()
                        .method("POST")
                        .uri("/api/checkin/ev-rome-1")
                        .header(header::CONTENT_TYPE, "application/json")
                        .body(axum::body::Body::from(
                            r#"{"action":"arrived","note":"Checked in!"}"#,
                        ))
                        .unwrap(),
                )
                .await
                .unwrap();
            assert_eq!(ci.status(), StatusCode::OK);
            let latest = db.get_latest_push_notice().await.unwrap().unwrap();
            assert_eq!(
                latest.image.as_deref(),
                Some(format!("/api/postcard/{tok2}.jpg").as_str())
            );
            let _ = std::fs::remove_dir_all(tmp_dir);
        }

        #[tokio::test]
        async fn ground_transit_window_activates_only_during_drive_train_bus_events() {
            use crate::models::{CheckInStatus, EventStatus, EventType};
            use tower::ServiceExt;

            let now = chrono::Utc::now();
            let make_ev = |id: &str,
                           title: &str,
                           ty: EventType,
                           start_off_min: i64,
                           end_off_min: i64,
                           ci: CheckInStatus| ItineraryEvent {
                id: id.to_owned(),
                trip_id: "t-1".to_owned(),
                title: title.to_owned(),
                start_time: Some(now + chrono::Duration::minutes(start_off_min)),
                end_time: Some(now + chrono::Duration::minutes(end_off_min)),
                timezone: "America/New_York".to_owned(),
                end_timezone: String::new(),
                location_name: String::new(),
                address: String::new(),
                city: String::new(),
                provider: String::new(),
                who: String::new(),
                booking_ref: String::new(),
                tracking_number: String::new(),
                tracking_url: String::new(),
                details: String::new(),
                event_type: ty,
                source: "manual".to_owned(),
                status: EventStatus::Scheduled,
                status_note: String::new(),
                check_in_status: ci,
                check_in_eta: None,
                last_reminded_at: None,
                reminder_count: 0,
                postcard_token: String::new(),
                postcard_image: String::new(),
                postcard_caption: String::new(),
                postcard_taken_at: None,
                original_start_time: None,
                original_end_time: None,
                passes: Vec::new(),
            };

            // 1. Flight or Accommodation active right now -> GPS stays OFF (active = false)
            let non_ground = vec![
                make_ev(
                    "f1",
                    "Flight JFK->FCO",
                    EventType::Flight,
                    -30,
                    120,
                    CheckInStatus::Pending,
                ),
                make_ev(
                    "s1",
                    "Stay in Rome",
                    EventType::Accommodation,
                    -60,
                    1440,
                    CheckInStatus::Pending,
                ),
            ];
            let st = evaluate_ground_transit_window(&non_ground, now);
            assert!(!st.active, "flights and stays must not wake ground GPS");

            // 2. Active Car / Train / Transit within window -> GPS active
            let active_drive = vec![make_ev(
                "c1",
                "Drive Charleston -> Savannah",
                EventType::Car,
                -10,
                90,
                CheckInStatus::Pending,
            )];
            let st2 = evaluate_ground_transit_window(&active_drive, now);
            assert!(st2.active);
            assert_eq!(st2.event_id.as_deref(), Some("c1"));

            // 3. Once traveler marks Arrived -> GPS shuts off immediately even if scheduled end is future
            let arrived_drive = vec![make_ev(
                "c1",
                "Drive Charleston -> Savannah",
                EventType::Car,
                -10,
                90,
                CheckInStatus::Arrived,
            )];
            assert!(!evaluate_ground_transit_window(&arrived_drive, now).active);

            // 4. HTTP /api/admin/transit-window + /api/admin/location-ping return transit_active
            let tmp = std::env::temp_dir().join(format!(
                "itinerary_transit_win_{}.json",
                uuid::Uuid::new_v4()
            ));
            let db: Arc<dyn ItineraryDb> = Arc::new(LocalJsonDb::new(&tmp));
            db.save_event(active_drive[0].clone()).await.unwrap();
            let router = build_api_router(db);

            let resp = router
                .clone()
                .oneshot(
                    axum::http::Request::builder()
                        .method("GET")
                        .uri("/api/admin/transit-window")
                        .body(axum::body::Body::empty())
                        .unwrap(),
                )
                .await
                .unwrap();
            assert_eq!(resp.status(), StatusCode::OK);
            let body = axum::body::to_bytes(resp.into_body(), 8192).await.unwrap();
            let json: serde_json::Value = serde_json::from_slice(&body).unwrap();
            assert_eq!(json["active"], true);
            assert_eq!(json["event_id"], "c1");

            let ping_resp = router
                .oneshot(
                    axum::http::Request::builder()
                        .method("POST")
                        .uri("/api/admin/location-ping")
                        .header(header::CONTENT_TYPE, "application/json")
                        .body(axum::body::Body::from(r#"{"lat":32.78,"lon":-79.93}"#))
                        .unwrap(),
                )
                .await
                .unwrap();
            assert_eq!(ping_resp.status(), StatusCode::OK);
            let ping_body = axum::body::to_bytes(ping_resp.into_body(), 8192)
                .await
                .unwrap();
            let ping_json: serde_json::Value = serde_json::from_slice(&ping_body).unwrap();
            assert_eq!(ping_json["transit_active"], true);
            let _ = std::fs::remove_file(tmp);
        }

        #[tokio::test]
        async fn share_trip_capability_url_scopes_single_trip_scrubs_notes_and_revokes() {
            use crate::models::{CheckInStatus, EventStatus, EventType};
            use tower::ServiceExt;

            let tmp = std::env::temp_dir().join(format!(
                "itinerary_share_trip_{}.json",
                uuid::Uuid::new_v4()
            ));
            let db: Arc<dyn ItineraryDb> = Arc::new(LocalJsonDb::new(&tmp));
            let now = chrono::Utc::now();

            db.save_trip(Trip {
                id: "trip-italy".to_owned(),
                name: "Italy Trip".to_owned(),
                start_date: "2026-12-28".to_owned(),
                end_date: "2027-01-05".to_owned(),
                notes: "Private trip note".to_owned(),
                ai_context: "Secret AI context".to_owned(),
                share_token: String::new(),
                share_hide_private_notes: true,
                parent_trip_id: String::new(),
            })
            .await
            .unwrap();
            db.save_trip(Trip {
                id: "trip-secret".to_owned(),
                name: "Other Trip".to_owned(),
                start_date: "2027-02-01".to_owned(),
                end_date: "2027-02-10".to_owned(),
                notes: String::new(),
                ai_context: String::new(),
                share_token: String::new(),
                share_hide_private_notes: true,
                parent_trip_id: String::new(),
            })
            .await
            .unwrap();

            let mk_ev = |id: &str, trip_id: &str, title: &str| ItineraryEvent {
                id: id.to_owned(),
                trip_id: trip_id.to_owned(),
                title: title.to_owned(),
                start_time: Some(now + chrono::Duration::hours(2)),
                end_time: Some(now + chrono::Duration::hours(5)),
                timezone: "Europe/Rome".to_owned(),
                end_timezone: String::new(),
                location_name: "Rome".to_owned(),
                address: "Via Roma 1".to_owned(),
                city: "Rome".to_owned(),
                provider: "Host".to_owned(),
                who: String::new(),
                booking_ref: "CONF-SECRET-99".to_owned(),
                tracking_number: String::new(),
                tracking_url: String::new(),
                details: "Lockbox code 4491".to_owned(),
                event_type: EventType::Accommodation,
                source: "manual".to_owned(),
                status: EventStatus::Scheduled,
                status_note: String::new(),
                check_in_status: CheckInStatus::Pending,
                check_in_eta: None,
                last_reminded_at: None,
                reminder_count: 0,
                postcard_token: String::new(),
                postcard_image: String::new(),
                postcard_caption: String::new(),
                postcard_taken_at: None,
                original_start_time: None,
                original_end_time: None,
                passes: Vec::new(),
            };
            db.save_event(mk_ev("ev-italy-1", "trip-italy", "Stay in Rome"))
                .await
                .unwrap();
            db.save_event(mk_ev(
                "ev-other-1",
                "trip-secret",
                "Secret Other Trip Event",
            ))
            .await
            .unwrap();

            let router = build_api_router(db);

            // 1. Enable share link on trip-italy (with hide_private_notes = true)
            let enable_resp = router
                .clone()
                .oneshot(
                    axum::http::Request::builder()
                        .method("POST")
                        .uri("/api/admin/trips/trip-italy/share")
                        .header(header::CONTENT_TYPE, "application/json")
                        .body(axum::body::Body::from(
                            r#"{"action":"enable","hide_private_notes":true}"#,
                        ))
                        .unwrap(),
                )
                .await
                .unwrap();
            assert_eq!(enable_resp.status(), StatusCode::OK);
            let enable_body = axum::body::to_bytes(enable_resp.into_body(), 8192)
                .await
                .unwrap();
            let enable_json: serde_json::Value = serde_json::from_slice(&enable_body).unwrap();
            let tok1 = enable_json["share_token"].as_str().unwrap().to_owned();
            assert_eq!(tok1.len(), 64);

            // 2. Fetch /api/shared/{tok1}: ONLY trip-italy returned, booking_ref/details scrubbed, privacy headers present
            let shared_resp = router
                .clone()
                .oneshot(
                    axum::http::Request::builder()
                        .method("GET")
                        .uri(format!("/api/shared/{tok1}"))
                        .body(axum::body::Body::empty())
                        .unwrap(),
                )
                .await
                .unwrap();
            assert_eq!(shared_resp.status(), StatusCode::OK);
            assert_eq!(
                shared_resp.headers().get("x-robots-tag").unwrap(),
                "noindex, nofollow"
            );
            assert_eq!(
                shared_resp.headers().get(header::REFERRER_POLICY).unwrap(),
                "no-referrer"
            );
            let shared_body = axum::body::to_bytes(shared_resp.into_body(), 16384)
                .await
                .unwrap();
            let shared_json: serde_json::Value = serde_json::from_slice(&shared_body).unwrap();
            assert_eq!(shared_json["trips"].as_array().unwrap().len(), 1);
            assert_eq!(shared_json["trips"][0]["id"], "trip-italy");
            assert_eq!(shared_json["trips"][0]["share_token"], "");
            assert_eq!(shared_json["events"].as_array().unwrap().len(), 1);
            assert_eq!(shared_json["events"][0]["id"], "ev-italy-1");
            assert_eq!(shared_json["events"][0]["booking_ref"], "");
            assert_eq!(shared_json["events"][0]["details"], "");

            // 3. Regenerate invalidates tok1 and issues tok2
            let regen_resp = router
                .clone()
                .oneshot(
                    axum::http::Request::builder()
                        .method("POST")
                        .uri("/api/admin/trips/trip-italy/share")
                        .header(header::CONTENT_TYPE, "application/json")
                        .body(axum::body::Body::from(r#"{"action":"regenerate"}"#))
                        .unwrap(),
                )
                .await
                .unwrap();
            let regen_body = axum::body::to_bytes(regen_resp.into_body(), 8192)
                .await
                .unwrap();
            let regen_json: serde_json::Value = serde_json::from_slice(&regen_body).unwrap();
            let tok2 = regen_json["share_token"].as_str().unwrap().to_owned();
            assert_ne!(tok1, tok2);

            let old_resp = router
                .clone()
                .oneshot(
                    axum::http::Request::builder()
                        .method("GET")
                        .uri(format!("/api/shared/{tok1}"))
                        .body(axum::body::Body::empty())
                        .unwrap(),
                )
                .await
                .unwrap();
            assert_eq!(old_resp.status(), StatusCode::NOT_FOUND);

            // 4. Revoke invalidates tok2 immediately
            let rev_resp = router
                .clone()
                .oneshot(
                    axum::http::Request::builder()
                        .method("POST")
                        .uri("/api/admin/trips/trip-italy/share")
                        .header(header::CONTENT_TYPE, "application/json")
                        .body(axum::body::Body::from(r#"{"action":"revoke"}"#))
                        .unwrap(),
                )
                .await
                .unwrap();
            assert_eq!(rev_resp.status(), StatusCode::OK);

            let after_rev = router
                .oneshot(
                    axum::http::Request::builder()
                        .method("GET")
                        .uri(format!("/api/shared/{tok2}"))
                        .body(axum::body::Body::empty())
                        .unwrap(),
                )
                .await
                .unwrap();
            assert_eq!(after_rev.status(), StatusCode::NOT_FOUND);
            let _ = std::fs::remove_file(tmp);
        }

        #[tokio::test]
        async fn parent_trip_overlap_subtrip_sharing_and_scoped_push_delivery() {
            use crate::models::{CheckInStatus, EventStatus, EventType};
            use tower::ServiceExt;

            let tmp = std::env::temp_dir()
                .join(format!("itinerary_subtrip_{}.json", uuid::Uuid::new_v4()));
            let db: Arc<dyn ItineraryDb> = Arc::new(LocalJsonDb::new(&tmp));
            let now = chrono::Utc::now();

            let europe = Trip {
                id: "trip-europe".to_owned(),
                name: "Europe Winter 2026".to_owned(),
                start_date: "2026-12-20".to_owned(),
                end_date: "2027-03-01".to_owned(),
                notes: String::new(),
                ai_context: String::new(),
                share_token: String::new(),
                share_hide_private_notes: true,
                parent_trip_id: String::new(),
            };
            db.save_trip(europe.clone()).await.unwrap();
            let router = build_api_router(Arc::clone(&db));

            // 1. Non-overlapping trip is rejected as a sub-trip of Europe (400)
            let bad_sub = serde_json::json!({
                "id": "trip-summer",
                "name": "Summer 2027",
                "start_date": "2027-07-01",
                "end_date": "2027-07-10",
                "parent_trip_id": "trip-europe"
            });
            let bad_resp = router
                .clone()
                .oneshot(
                    axum::http::Request::builder()
                        .method("POST")
                        .uri("/api/trips")
                        .header(header::CONTENT_TYPE, "application/json")
                        .body(axum::body::Body::from(bad_sub.to_string()))
                        .unwrap(),
                )
                .await
                .unwrap();
            assert_eq!(bad_resp.status(), StatusCode::BAD_REQUEST);

            // 2. Overlapping sub-trip succeeds (200)
            let good_sub = serde_json::json!({
                "id": "trip-riga",
                "name": "Riga Weekend",
                "start_date": "2027-01-15",
                "end_date": "2027-01-18",
                "parent_trip_id": "trip-europe"
            });
            let good_resp = router
                .clone()
                .oneshot(
                    axum::http::Request::builder()
                        .method("POST")
                        .uri("/api/trips")
                        .header(header::CONTENT_TYPE, "application/json")
                        .body(axum::body::Body::from(good_sub.to_string()))
                        .unwrap(),
                )
                .await
                .unwrap();
            assert_eq!(good_resp.status(), StatusCode::OK);

            // Seed one event in parent and one in sub-trip
            let mk_ev = |id: &str, trip_id: &str, title: &str| ItineraryEvent {
                id: id.to_owned(),
                trip_id: trip_id.to_owned(),
                title: title.to_owned(),
                start_time: Some(now + chrono::Duration::hours(2)),
                end_time: Some(now + chrono::Duration::hours(4)),
                timezone: "Europe/Riga".to_owned(),
                end_timezone: String::new(),
                location_name: "Riga".to_owned(),
                address: String::new(),
                city: "Riga".to_owned(),
                provider: String::new(),
                who: String::new(),
                booking_ref: String::new(),
                tracking_number: String::new(),
                tracking_url: String::new(),
                details: String::new(),
                event_type: EventType::Accommodation,
                source: "manual".to_owned(),
                status: EventStatus::Scheduled,
                status_note: String::new(),
                check_in_status: CheckInStatus::Pending,
                check_in_eta: None,
                last_reminded_at: None,
                reminder_count: 0,
                postcard_token: String::new(),
                postcard_image: String::new(),
                postcard_caption: String::new(),
                postcard_taken_at: None,
                original_start_time: None,
                original_end_time: None,
                passes: Vec::new(),
            };
            db.save_event(mk_ev("ev-eu", "trip-europe", "Rome Stay"))
                .await
                .unwrap();
            db.save_event(mk_ev("ev-riga", "trip-riga", "Riga Hotel"))
                .await
                .unwrap();

            // Enable share links on both parent and sub-trip
            let en_eu = router
                .clone()
                .oneshot(
                    axum::http::Request::builder()
                        .method("POST")
                        .uri("/api/admin/trips/trip-europe/share")
                        .header(header::CONTENT_TYPE, "application/json")
                        .body(axum::body::Body::from(r#"{"action":"enable"}"#))
                        .unwrap(),
                )
                .await
                .unwrap();
            let eu_tok = serde_json::from_slice::<serde_json::Value>(
                &axum::body::to_bytes(en_eu.into_body(), 8192).await.unwrap(),
            )
            .unwrap()["share_token"]
                .as_str()
                .unwrap()
                .to_owned();

            let en_riga = router
                .clone()
                .oneshot(
                    axum::http::Request::builder()
                        .method("POST")
                        .uri("/api/admin/trips/trip-riga/share")
                        .header(header::CONTENT_TYPE, "application/json")
                        .body(axum::body::Body::from(r#"{"action":"enable"}"#))
                        .unwrap(),
                )
                .await
                .unwrap();
            let riga_tok = serde_json::from_slice::<serde_json::Value>(
                &axum::body::to_bytes(en_riga.into_body(), 8192)
                    .await
                    .unwrap(),
            )
            .unwrap()["share_token"]
                .as_str()
                .unwrap()
                .to_owned();

            // 3. Parent share link includes BOTH parent + sub-trip events
            let eu_shared = router
                .clone()
                .oneshot(
                    axum::http::Request::builder()
                        .method("GET")
                        .uri(format!("/api/shared/{eu_tok}"))
                        .body(axum::body::Body::empty())
                        .unwrap(),
                )
                .await
                .unwrap();
            let eu_json: serde_json::Value = serde_json::from_slice(
                &axum::body::to_bytes(eu_shared.into_body(), 16384)
                    .await
                    .unwrap(),
            )
            .unwrap();
            assert_eq!(eu_json["events"].as_array().unwrap().len(), 2);

            // 4. Sub-trip share link includes ONLY sub-trip event
            let riga_shared = router
                .clone()
                .oneshot(
                    axum::http::Request::builder()
                        .method("GET")
                        .uri(format!("/api/shared/{riga_tok}"))
                        .body(axum::body::Body::empty())
                        .unwrap(),
                )
                .await
                .unwrap();
            let riga_json: serde_json::Value = serde_json::from_slice(
                &axum::body::to_bytes(riga_shared.into_body(), 16384)
                    .await
                    .unwrap(),
            )
            .unwrap();
            assert_eq!(riga_json["events"].as_array().unwrap().len(), 1);
            assert_eq!(riga_json["events"][0]["id"], "ev-riga");

            // 5. Subscribing to push with riga_tok scopes subscription to trip-riga
            let sub_resp = router
                .oneshot(
                    axum::http::Request::builder()
                        .method("POST")
                        .uri("/api/push/subscribe")
                        .header(header::CONTENT_TYPE, "application/json")
                        .body(axum::body::Body::from(
                            serde_json::json!({
                                "role": "family",
                                "endpoint": "https://fcm.googleapis.com/fcm/send/guest-riga",
                                "p256dh": "k",
                                "auth": "a",
                                "share_token": riga_tok
                            })
                            .to_string(),
                        ))
                        .unwrap(),
                )
                .await
                .unwrap();
            assert_eq!(sub_resp.status(), StatusCode::OK);
            let saved_sub: PushSubscriptionRecord = serde_json::from_slice(
                &axum::body::to_bytes(sub_resp.into_body(), 8192)
                    .await
                    .unwrap(),
            )
            .unwrap();
            assert_eq!(saved_sub.trip_id.as_deref(), Some("trip-riga"));

            // 6. Verify should_deliver_push routing rules
            let all_trips = db.get_trips().await.unwrap();
            let family_sub = PushSubscriptionRecord {
                trip_id: None,
                ..saved_sub.clone()
            };
            let parent_sub = PushSubscriptionRecord {
                trip_id: Some("trip-europe".to_owned()),
                ..saved_sub.clone()
            };
            // Sub-trip event -> delivered to family, parent subscriber, AND sub-trip subscriber
            assert!(should_deliver_push(
                &family_sub,
                Some("trip-riga"),
                &all_trips
            ));
            assert!(should_deliver_push(
                &parent_sub,
                Some("trip-riga"),
                &all_trips
            ));
            assert!(should_deliver_push(
                &saved_sub,
                Some("trip-riga"),
                &all_trips
            ));
            // Parent-only event -> delivered to family & parent subscriber, NOT sub-trip subscriber
            assert!(should_deliver_push(
                &family_sub,
                Some("trip-europe"),
                &all_trips
            ));
            assert!(should_deliver_push(
                &parent_sub,
                Some("trip-europe"),
                &all_trips
            ));
            assert!(!should_deliver_push(
                &saved_sub,
                Some("trip-europe"),
                &all_trips
            ));
            // Global broadcast -> family ONLY
            assert!(should_deliver_push(&family_sub, None, &all_trips));
            assert!(!should_deliver_push(&parent_sub, None, &all_trips));
            assert!(!should_deliver_push(&saved_sub, None, &all_trips));

            let _ = std::fs::remove_file(tmp);
        }

        #[tokio::test]
        async fn checkin_undo_resets_arrived_status_and_sends_correction_notification() {
            use crate::models::{CheckInStatus, EventStatus, EventType};
            use tower::ServiceExt;

            let tmp = std::env::temp_dir()
                .join(format!("itinerary_undo_ci_{}.json", uuid::Uuid::new_v4()));
            let db: Arc<dyn ItineraryDb> = Arc::new(LocalJsonDb::new(&tmp));
            let ev = ItineraryEvent {
                id: "ev-jfk-fco".to_owned(),
                trip_id: "t-eu".to_owned(),
                title: "Flight JFK -> FCO".to_owned(),
                start_time: Some(chrono::Utc::now() + chrono::Duration::hours(24)),
                end_time: Some(chrono::Utc::now() + chrono::Duration::hours(32)),
                timezone: "America/New_York".to_owned(),
                end_timezone: "Europe/Rome".to_owned(),
                location_name: "FCO".to_owned(),
                address: String::new(),
                city: "Rome".to_owned(),
                provider: "Delta".to_owned(),
                who: String::new(),
                booking_ref: String::new(),
                tracking_number: String::new(),
                tracking_url: String::new(),
                details: String::new(),
                event_type: EventType::Flight,
                source: "manual".to_owned(),
                status: EventStatus::Scheduled,
                status_note: "Arrived (12:42 AM CET)".to_owned(),
                check_in_status: CheckInStatus::Arrived,
                check_in_eta: None,
                last_reminded_at: Some(chrono::Utc::now()),
                reminder_count: 1,
                postcard_token: String::new(),
                postcard_image: String::new(),
                postcard_caption: String::new(),
                postcard_taken_at: None,
                original_start_time: None,
                original_end_time: None,
                passes: Vec::new(),
            };
            db.save_event(ev).await.unwrap();
            let router = build_api_router(Arc::clone(&db));

            let resp = router
                .oneshot(
                    axum::http::Request::builder()
                        .method("POST")
                        .uri("/api/checkin/ev-jfk-fco")
                        .header(header::CONTENT_TYPE, "application/json")
                        .body(axum::body::Body::from(r#"{"action":"undo","note":""}"#))
                        .unwrap(),
                )
                .await
                .unwrap();
            assert_eq!(resp.status(), StatusCode::OK);
            let after = db.get_events().await.unwrap();
            assert_eq!(after[0].check_in_status, CheckInStatus::Pending);
            assert!(after[0].status_note.is_empty());
            assert_eq!(after[0].status, EventStatus::Scheduled);

            let notice = db.get_latest_push_notice().await.unwrap().unwrap();
            assert_eq!(notice.title, "Check-In Correction");
            assert!(notice.body.contains("Flight JFK -> FCO"));
            let _ = std::fs::remove_file(tmp);
        }

        #[tokio::test]
        async fn boarding_pass_vault_auto_attaches_qr_png_prevents_public_leakage_and_deletes_cleanly(
        ) {
            use crate::models::{CheckInStatus, EventStatus, EventType};
            use base64::Engine as _;
            use rxing::Writer as _;
            use tower::ServiceExt;

            let tmp_dir = std::env::temp_dir().join(format!(
                "itinerary_pass_vault_test_{}",
                uuid::Uuid::new_v4()
            ));
            let _ = std::fs::create_dir_all(&tmp_dir);
            let tmp = tmp_dir.join("local_db.json");
            let db: Arc<dyn ItineraryDb> = Arc::new(LocalJsonDb::new(&tmp));

            db.save_trip(Trip {
                id: "t-eu".to_owned(),
                name: "Europe Trip".to_owned(),
                start_date: "2026-12-28".to_owned(),
                end_date: "2027-01-10".to_owned(),
                notes: String::new(),
                ai_context: String::new(),
                share_token: "b".repeat(64),
                share_hide_private_notes: false,
                parent_trip_id: String::new(),
            })
            .await
            .unwrap();

            let ev = ItineraryEvent {
                id: "ev-jfk-fco".to_owned(),
                trip_id: "t-eu".to_owned(),
                title: "Flight JFK -> FCO".to_owned(),
                start_time: Some(chrono::Utc::now() + chrono::Duration::hours(6)),
                end_time: Some(chrono::Utc::now() + chrono::Duration::hours(14)),
                timezone: "America/New_York".to_owned(),
                end_timezone: "Europe/Rome".to_owned(),
                location_name: "FCO".to_owned(),
                address: String::new(),
                city: "Rome".to_owned(),
                provider: "Delta".to_owned(),
                who: String::new(),
                booking_ref: "ABC123".to_owned(),
                tracking_number: "DL 182".to_owned(),
                tracking_url: String::new(),
                details: String::new(),
                event_type: EventType::Flight,
                source: "manual".to_owned(),
                status: EventStatus::Scheduled,
                status_note: String::new(),
                check_in_status: CheckInStatus::Pending,
                check_in_eta: None,
                last_reminded_at: None,
                reminder_count: 0,
                postcard_token: String::new(),
                postcard_image: String::new(),
                postcard_caption: String::new(),
                postcard_taken_at: None,
                original_start_time: None,
                original_end_time: None,
                passes: Vec::new(),
            };
            db.save_event(ev.clone()).await.unwrap();
            let router = build_api_router(Arc::clone(&db));

            // 1. Synthesize a real QR PNG containing a Delta JFK->FCO IATA BCBP boarding pass
            let bcbp = "M1TRAVELER/SAMPLE     EABC123 JFKFCODL 0182 362Y017C0042 100";
            let matrix = rxing::qrcode::QRCodeWriter
                .encode(bcbp, &rxing::BarcodeFormat::QR_CODE, 240, 240)
                .unwrap();
            let mut img = image::RgbImage::new(matrix.getWidth(), matrix.getHeight());
            for y in 0..matrix.getHeight() {
                for x in 0..matrix.getWidth() {
                    let v = if matrix.get(x, y) { 0u8 } else { 255u8 };
                    img.put_pixel(x, y, image::Rgb([v, v, v]));
                }
            }
            let mut png_bytes = Vec::new();
            image::DynamicImage::ImageRgb8(img)
                .write_to(
                    &mut std::io::Cursor::new(&mut png_bytes),
                    image::ImageFormat::Png,
                )
                .unwrap();
            let b64 = format!(
                "data:image/png;base64,{}",
                base64::engine::general_purpose::STANDARD.encode(&png_bytes)
            );

            // 2. POST /api/admin/passes/auto-attach decodes QR + BCBP and auto-attaches to Flight JFK -> FCO
            let attach_resp = router
                .clone()
                .oneshot(
                    axum::http::Request::builder()
                        .method("POST")
                        .uri("/api/admin/passes/auto-attach")
                        .header(header::CONTENT_TYPE, "application/json")
                        .body(axum::body::Body::from(
                            serde_json::json!({
                                "file_base64": b64,
                                "filename": "delta-pass.png"
                            })
                            .to_string(),
                        ))
                        .unwrap(),
                )
                .await
                .unwrap();
            assert_eq!(attach_resp.status(), StatusCode::OK);
            let attach_json: serde_json::Value = serde_json::from_slice(
                &axum::body::to_bytes(attach_resp.into_body(), 16384)
                    .await
                    .unwrap(),
            )
            .unwrap();
            assert_eq!(attach_json["attached"], true);
            assert_eq!(attach_json["matched_event_id"], "ev-jfk-fco");
            assert_eq!(attach_json["pass"]["seat"], "17C");
            assert_eq!(attach_json["pass"]["pnr"], "ABC123");
            assert_eq!(attach_json["pass"]["barcode_format"], "qr");
            let pass_id = attach_json["pass"]["id"].as_str().unwrap().to_owned();
            let img_tok = attach_json["pass"]["image_token"]
                .as_str()
                .unwrap()
                .to_owned();
            assert_eq!(img_tok.len(), 48);

            // 3. Admin file endpoint serves the stored PNG with private, no-store cache headers
            let file_resp = router
                .clone()
                .oneshot(
                    axum::http::Request::builder()
                        .method("GET")
                        .uri(format!("/api/admin/passes/{img_tok}.png"))
                        .body(axum::body::Body::empty())
                        .unwrap(),
                )
                .await
                .unwrap();
            assert_eq!(file_resp.status(), StatusCode::OK);
            assert_eq!(
                file_resp.headers().get(header::CACHE_CONTROL).unwrap(),
                "private, no-store"
            );

            // 4. SECURITY: Public shared trip endpoint & sanitize_event_for_publish NEVER leak passes!
            let shared_resp = router
                .clone()
                .oneshot(
                    axum::http::Request::builder()
                        .method("GET")
                        .uri(format!("/api/shared/{}", "b".repeat(64)))
                        .body(axum::body::Body::empty())
                        .unwrap(),
                )
                .await
                .unwrap();
            assert_eq!(shared_resp.status(), StatusCode::OK);
            let shared_json: serde_json::Value = serde_json::from_slice(
                &axum::body::to_bytes(shared_resp.into_body(), 16384)
                    .await
                    .unwrap(),
            )
            .unwrap();
            assert_eq!(
                shared_json["events"][0]["passes"].as_array().unwrap().len(),
                0
            );

            // 5. Editing the event via POST /api/events preserves attached passes
            let mut edited = ev;
            edited.details = "Updated terminal".to_owned();
            let edit_resp = router
                .clone()
                .oneshot(
                    axum::http::Request::builder()
                        .method("POST")
                        .uri("/api/events")
                        .header(header::CONTENT_TYPE, "application/json")
                        .body(axum::body::Body::from(
                            serde_json::to_string(&edited).unwrap(),
                        ))
                        .unwrap(),
                )
                .await
                .unwrap();
            assert_eq!(edit_resp.status(), StatusCode::OK);
            let after_edit = db.get_events().await.unwrap();
            assert_eq!(after_edit[0].passes.len(), 1);

            // 6. DELETE removes pass and deletes file from disk
            let del_resp = router
                .oneshot(
                    axum::http::Request::builder()
                        .method("DELETE")
                        .uri(format!("/api/admin/events/ev-jfk-fco/pass/{pass_id}"))
                        .body(axum::body::Body::empty())
                        .unwrap(),
                )
                .await
                .unwrap();
            assert_eq!(del_resp.status(), StatusCode::NO_CONTENT);
            assert!(db.get_events().await.unwrap()[0].passes.is_empty());
            assert!(!tmp_dir
                .join("passes")
                .join(format!("{img_tok}.png"))
                .exists());

            let _ = std::fs::remove_dir_all(tmp_dir);
        }

        #[tokio::test]
        async fn public_endpoints_enforce_404_on_bad_tokens_and_serve_live_flight_telemetry() {
            use tower::ServiceExt;

            let tmp = std::env::temp_dir()
                .join(format!("itinerary_api_edge_{}.json", uuid::Uuid::new_v4()));
            let db: Arc<dyn ItineraryDb> = Arc::new(LocalJsonDb::new(&tmp));
            let router = build_api_router(db.clone());

            // 1. Unknown / malformed share token returns 404 with noindex headers.
            let bad_share = router
                .clone()
                .oneshot(
                    axum::http::Request::builder()
                        .method("GET")
                        .uri(format!("/api/shared/{}", "f".repeat(64)))
                        .body(axum::body::Body::empty())
                        .unwrap(),
                )
                .await
                .unwrap();
            assert_eq!(bad_share.status(), StatusCode::NOT_FOUND);

            // 2. Wrong calendar feed token returns 404 (never leaks ICS).
            let bad_cal = router
                .clone()
                .oneshot(
                    axum::http::Request::builder()
                        .method("GET")
                        .uri("/api/calendar/not-the-real-token.ics")
                        .body(axum::body::Body::empty())
                        .unwrap(),
                )
                .await
                .unwrap();
            assert_eq!(bad_cal.status(), StatusCode::NOT_FOUND);

            // 3. /api/flight-status/{id} returns JSON null (200) when no live snapshot is cached,
            //    so the viewer cleanly falls back to scheduled interpolation.
            let no_flight = router
                .clone()
                .oneshot(
                    axum::http::Request::builder()
                        .method("GET")
                        .uri("/api/flight-status/nonexistent-flight")
                        .body(axum::body::Body::empty())
                        .unwrap(),
                )
                .await
                .unwrap();
            assert_eq!(no_flight.status(), StatusCode::OK);
            let body = axum::body::to_bytes(no_flight.into_body(), 4096)
                .await
                .unwrap();
            assert_eq!(std::str::from_utf8(&body).unwrap().trim(), "null");

            // 4. /api/live-location reports available:false when no recent ping exists.
            let no_loc = router
                .oneshot(
                    axum::http::Request::builder()
                        .method("GET")
                        .uri("/api/live-location")
                        .body(axum::body::Body::empty())
                        .unwrap(),
                )
                .await
                .unwrap();
            assert_eq!(no_loc.status(), StatusCode::OK);
            let loc_json: serde_json::Value = serde_json::from_slice(
                &axum::body::to_bytes(no_loc.into_body(), 4096)
                    .await
                    .unwrap(),
            )
            .unwrap();
            assert_eq!(loc_json["available"], false);

            let _ = std::fs::remove_file(&tmp);
        }
    }
}
