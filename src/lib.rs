pub mod frontend;
pub mod models;
pub mod routes;

// Backend server modules (cfg-gated, compiled only for native server)
#[cfg(not(target_arch = "wasm32"))]
pub mod backend;

use dioxus::prelude::*;
use routes::Route;

/// Root App component rendering the Dioxus Router.
#[component]
pub fn App() -> Element {
    rsx! {
        document::Stylesheet { href: "/static/styles/index.css" }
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

    use crate::backend::ai_client::parse_text_to_events;
    use crate::backend::auth::auth_service::{is_local_dev, verify_jwt};
    use crate::backend::backup::{BackupConfig, BackupManager, BackupRunOutcome};
    use crate::backend::database::server_db::{ItineraryDb, LocalJsonDb};
    use crate::backend::inbox::{
        archive_processed_file, list_pending_files, read_confirmation_text,
    };
    use crate::backend::merge::apply_incoming_events;
    use crate::backend::publish::publish_encrypted_snapshot;
    use crate::models::{
        ChatRequest, ChatResponse, InboxScanResponse, ItineraryEvent, PublishResponse, TripNotes,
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
            Ok(()) => (StatusCode::OK, Json(payload)).into_response(),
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

    async fn upsert_event_handler(
        State(db): State<Arc<dyn ItineraryDb>>,
        headers: axum::http::HeaderMap,
        Json(mut event): Json<ItineraryEvent>,
    ) -> impl IntoResponse {
        if let Err(status) = authorize_admin(&headers) {
            return status.into_response();
        }
        if event.id.trim().is_empty() {
            event.id = uuid::Uuid::new_v4().to_string();
        }
        if event.source.trim().is_empty() {
            event.source = "manual".to_owned();
        }
        match db.save_event(event.clone()).await {
            Ok(()) => (StatusCode::OK, Json(event)).into_response(),
            Err(e) => {
                tracing::error!("Failed to save event: {e:?}");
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
            Ok(()) => StatusCode::OK.into_response(),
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

        let existing = db.get_events().await.unwrap_or_default();
        match parse_text_to_events(&payload.message, &existing, "ai").await {
            Ok(incoming) => {
                let report = apply_incoming_events(&existing, incoming);
                let mut saved_ok = true;
                for event in &report.saved_events {
                    if let Err(e) = db.save_event(event.clone()).await {
                        tracing::error!("Failed to save event via chat: {e:?}");
                        saved_ok = false;
                    }
                }

                let mut reply = if !saved_ok {
                    "Parsed the events, but encountered a database error saving some of them."
                        .to_owned()
                } else if report.added == 0 && report.updated == 0 {
                    "I analyzed the text but couldn't find any travel events. Try pasting the booking confirmation or add it manually below.".to_owned()
                } else {
                    format!(
                        "Done: {} new event(s) added, {} existing event(s) updated with new details.",
                        report.added, report.updated
                    )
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
                        flagged_critical: report.flagged_critical,
                    }),
                )
                    .into_response()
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
                        flagged_critical: Vec::new(),
                    }),
                )
                    .into_response()
            }
        }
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

        let notes = db.get_notes().await.unwrap_or_default();
        let local_file = db.local_file_path();
        match publish_encrypted_snapshot(
            &events,
            &notes,
            &output_path,
            &passphrase,
            &traveler_name,
            backup_dir.as_deref(),
            local_file.as_deref(),
        ) {
            Ok(mut res) => {
                if do_push {
                    match git_commit_and_push_docs().await {
                        Ok(msg) => {
                            res.pushed = true;
                            res.push_message = Some(msg);
                        }
                        Err(e) => {
                            res.pushed = false;
                            res.push_message =
                                Some(format!("Snapshot saved, but git push failed: {e}"));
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
            .route("/api/auth/mode", get(auth_mode_handler))
            .route(
                "/api/notes",
                get(get_notes_handler).post(save_notes_handler),
            )
            .route(
                "/api/events",
                get(get_events_handler).post(upsert_event_handler),
            )
            .route("/api/events/{id}", delete(delete_event_handler))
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
            .route("/api/backup/status", get(backup_status_handler))
            .route("/api/backup/now", post(backup_now_handler))
            .route(
                "/api/ingest",
                post(crate::backend::mailgun_webhook::handle_inbound_email),
            )
            .layer(axum::Extension(backup))
            .with_state(db)
    }

    /// Build the main Axum Router (API + Dioxus SSR + static assets).
    pub fn build_router() -> Router {
        let db_path =
            std::env::var("ITINERARY_DB_PATH").unwrap_or_else(|_| "local_db.json".to_owned());
        tracing::info!("Initializing LocalJsonDb at {db_path}");
        let backup = Arc::new(BackupManager::new(BackupConfig::from_env(PathBuf::from(
            &db_path,
        ))));
        Arc::clone(&backup).spawn_background_loop();
        let db: Arc<dyn ItineraryDb> = Arc::new(LocalJsonDb::new(db_path));

        let state = FullstackState::new(ServeConfig::new(), App);
        let api_router = build_api_router_with_backup(db, backup);

        let router: Router<FullstackState> = Router::new()
            .nest_service("/static", ServeDir::new("assets"))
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
    }
}
