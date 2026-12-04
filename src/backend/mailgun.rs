#[cfg(not(target_arch = "wasm32"))]
pub mod mailgun_webhook {
    use crate::backend::ai_client::parse_chat_turn;
    use crate::backend::auth::auth_service::{is_local_dev, send_mailgun_text_email};
    use crate::backend::database::server_db::{ItineraryDb, DEFAULT_TRIP_ID};
    use crate::backend::merge::{apply_incoming_events_with_policy, detect_policy_conflicts};
    use crate::backend::publish::publish_encrypted_snapshot;
    use axum::{
        extract::{Form, FromRequest, Multipart, Request, State},
        http::{header, StatusCode},
        response::IntoResponse,
    };
    use hmac::{Hmac, Mac};
    use sha2::Sha256;
    use std::path::PathBuf;
    use std::sync::Arc;

    type HmacSha256 = Hmac<Sha256>;

    /// Constant-time Mailgun webhook HMAC-SHA256 verification (`Mac::verify_slice`).
    pub fn verify_mailgun_signature(
        token: &str,
        timestamp: &str,
        signature_hex: &str,
        signing_key: &str,
    ) -> bool {
        let Ok(sig_bytes) = hex::decode(signature_hex.trim()) else {
            return false;
        };
        let Ok(mut mac) = HmacSha256::new_from_slice(signing_key.as_bytes()) else {
            return false;
        };
        mac.update(timestamp.as_bytes());
        mac.update(token.as_bytes());
        mac.verify_slice(&sig_bytes).is_ok()
    }

    /// Reject inbound mail that explicitly failed DMARC authentication (anti-spoofing).
    #[must_use]
    pub fn dmarc_explicitly_failed(auth_headers: &str) -> bool {
        let lower = auth_headers.to_ascii_lowercase();
        lower.contains("dmarc=fail") || lower.contains("dmarc=temperror")
    }

    /// Extract key/value form fields from EITHER `multipart/form-data` (emails
    /// with attachments) OR `application/x-www-form-urlencoded` (Mailgun's
    /// default for emails without attachments).
    async fn extract_mailgun_fields(
        req: Request,
        content_type: &str,
    ) -> Result<Vec<(String, String)>, String> {
        let lower_ct = content_type.to_ascii_lowercase();
        if lower_ct.starts_with("multipart/form-data") {
            let mut multipart = Multipart::from_request(req, &())
                .await
                .map_err(|e| format!("multipart extraction failed: {e}"))?;
            let mut fields = Vec::new();
            while let Ok(Some(field)) = multipart.next_field().await {
                let name = field.name().unwrap_or("").to_owned();
                if name.is_empty() {
                    continue;
                }
                if let Ok(text) = field.text().await {
                    fields.push((name, text));
                }
            }
            Ok(fields)
        } else {
            let Form(fields) = Form::<Vec<(String, String)>>::from_request(req, &())
                .await
                .map_err(|e| format!("form extraction failed: {e}"))?;
            Ok(fields)
        }
    }

    /// Convert HTML-only airline/hotel emails to readable plain text when
    /// `body-plain` and `stripped-text` are empty.
    #[must_use]
    pub fn strip_html_to_text(html: &str) -> String {
        let mut out = String::with_capacity(html.len().min(16_384));
        let mut chars = html.chars().peekable();
        let mut skip_tag: Option<&'static str> = None;

        while let Some(c) = chars.next() {
            if c == '<' {
                let mut tag = String::new();
                for tc in chars.by_ref() {
                    if tc == '>' {
                        break;
                    }
                    tag.push(tc);
                }
                let lower = tag.trim().to_ascii_lowercase();
                if let Some(closing) = skip_tag {
                    if lower.starts_with(closing) {
                        skip_tag = None;
                    }
                    continue;
                }
                if lower.starts_with("style") && !lower.ends_with('/') {
                    skip_tag = Some("/style");
                    continue;
                }
                if lower.starts_with("script") && !lower.ends_with('/') {
                    skip_tag = Some("/script");
                    continue;
                }
                let tag_name = lower
                    .trim_start_matches('/')
                    .split_whitespace()
                    .next()
                    .unwrap_or("");
                if matches!(
                    tag_name,
                    "br" | "br/" | "p" | "div" | "tr" | "li" | "h1" | "h2" | "h3" | "h4" | "td"
                ) {
                    out.push('\n');
                }
            } else if skip_tag.is_none() {
                out.push(c);
            }
        }

        let decoded = out
            .replace("&nbsp;", " ")
            .replace("&amp;", "&")
            .replace("&lt;", "<")
            .replace("&gt;", ">")
            .replace("&quot;", "\"")
            .replace("&#39;", "'")
            .replace("&#x27;", "'");

        let mut cleaned_lines = Vec::new();
        for line in decoded.lines() {
            let trimmed = line.split_whitespace().collect::<Vec<_>>().join(" ");
            if !trimmed.is_empty() {
                cleaned_lines.push(trimmed);
            }
        }
        cleaned_lines.join("\n")
    }

    /// Pick the best non-empty body from Mailgun's parsed fields.
    #[must_use]
    pub fn select_email_body(
        body_plain: &str,
        stripped_text: &str,
        body_html: &str,
        stripped_html: &str,
    ) -> String {
        if !body_plain.trim().is_empty() {
            return body_plain.to_owned();
        }
        if !stripped_text.trim().is_empty() {
            return stripped_text.to_owned();
        }
        let html_text = strip_html_to_text(body_html);
        if !html_text.trim().is_empty() {
            return html_text;
        }
        strip_html_to_text(stripped_html)
    }

    pub async fn handle_inbound_email(
        State(db): State<Arc<dyn ItineraryDb>>,
        req: Request,
    ) -> impl IntoResponse {
        let content_type = req
            .headers()
            .get(header::CONTENT_TYPE)
            .and_then(|v| v.to_str().ok())
            .unwrap_or("")
            .to_owned();

        tracing::info!(content_type = %content_type, "Received /api/ingest Mailgun webhook");

        let fields = match extract_mailgun_fields(req, &content_type).await {
            Ok(f) => f,
            Err(err) => {
                tracing::warn!(content_type = %content_type, error = %err, "Failed to parse Mailgun webhook payload");
                return (StatusCode::BAD_REQUEST, "Malformed webhook payload").into_response();
            }
        };

        let mut body_plain = String::new();
        let mut stripped_text = String::new();
        let mut body_html = String::new();
        let mut stripped_html = String::new();
        let mut subject = String::new();
        let mut sender = String::new();
        let mut token = String::new();
        let mut timestamp = String::new();
        let mut signature = String::new();
        let mut auth_headers = String::new();

        for (name, text) in fields {
            match name.as_str() {
                "body-plain" => body_plain = text,
                "stripped-text" => stripped_text = text,
                "body-html" => body_html = text,
                "stripped-html" => stripped_html = text,
                "subject" => subject = text,
                "sender" | "from" | "From" if sender.is_empty() || name == "sender" => {
                    sender = text;
                }
                "token" => token = text,
                "timestamp" => timestamp = text,
                "signature" => signature = text,
                "Authentication-Results" | "X-Mailgun-Dmarc" | "message-headers" => {
                    auth_headers.push('\n');
                    auth_headers.push_str(&text);
                }
                _ => {}
            }
        }

        // 1. Verify Mailgun webhook HMAC signature FIRST (before touching DB).
        let signing_key = std::env::var("MAILGUN_WEBHOOK_SIGNING_KEY")
            .ok()
            .map(|s| s.trim().to_owned())
            .filter(|s| !s.is_empty())
            .or_else(|| {
                std::env::var("MAILGUN_API_KEY")
                    .ok()
                    .map(|s| s.trim().to_owned())
                    .filter(|s| !s.is_empty())
            });

        match signing_key {
            Some(key) => {
                if !verify_mailgun_signature(&token, &timestamp, &signature, &key) {
                    tracing::warn!("Mailgun signature verification failed");
                    return (StatusCode::BAD_REQUEST, "Invalid signature").into_response();
                }
            }
            None if !is_local_dev() => {
                tracing::error!(
                    "MAILGUN_WEBHOOK_SIGNING_KEY unset in production; rejecting webhook"
                );
                return (
                    StatusCode::SERVICE_UNAVAILABLE,
                    "Mailgun webhook verification not configured",
                )
                    .into_response();
            }
            None => {
                tracing::warn!("LOCAL_DEV=true and signing key unset; skipping HMAC check");
            }
        }

        // 2. Reject spoofed mail failing DMARC.
        if dmarc_explicitly_failed(&auth_headers) {
            tracing::warn!("Rejected inbound email failing DMARC check");
            return (StatusCode::FORBIDDEN, "DMARC check failed").into_response();
        }

        // 3. Verify sender is whitelisted as admin (verified traveler address only).
        let clean_sender = extract_sender_email(&sender);
        match db.is_whitelisted(&clean_sender).await {
            Ok(Some(role)) if role == "admin" => {}
            _ => {
                tracing::warn!("Unauthorized email ingest attempt from: {clean_sender}");
                return (
                    StatusCode::UNAUTHORIZED,
                    "Sender is not a whitelisted administrator",
                )
                    .into_response();
            }
        }

        // 4. Parse with Gemini (strictly additive / fill-blanks-only; never alters permissions).
        let email_body = select_email_body(&body_plain, &stripped_text, &body_html, &stripped_html);
        if email_body.trim().is_empty() {
            tracing::warn!(sender = %clean_sender, "Rejected inbound email with empty body");
            return (StatusCode::BAD_REQUEST, "Empty email body").into_response();
        }

        let combined_input = if subject.trim().is_empty() {
            email_body.clone()
        } else {
            format!("Subject: {}\n\n{}", subject.trim(), email_body)
        };

        let existing = db.get_events().await.unwrap_or_default();
        let trips = db.get_trips().await.unwrap_or_default();
        let target_trip_id = trips
            .first()
            .map_or_else(|| DEFAULT_TRIP_ID.to_owned(), |t| t.id.clone());
        let target_trip_name = trips
            .first()
            .map_or_else(|| "Upcoming Trip".to_owned(), |t| t.name.clone());
        let other_trips: Vec<_> = trips.iter().skip(1).cloned().collect();

        let admin_url = std::env::var("PUBLIC_APP_URL")
            .ok()
            .map(|s| s.trim().trim_end_matches('/').to_owned())
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| "https://itinerary.zachary-ernst.dev".to_owned());

        match parse_chat_turn(
            &combined_input,
            &[],
            &[],
            &existing,
            &target_trip_name,
            &other_trips,
            false,
            "email",
        )
        .await
        {
            Ok(outcome) => {
                let conflicts = detect_policy_conflicts(&existing, &outcome.items);
                if outcome.confidence != "high"
                    || !outcome.questions.is_empty()
                    || !conflicts.is_empty()
                {
                    let mut notes = outcome.questions;
                    notes.extend(conflicts);
                    let reply_body = format!(
                        "Needs review before publishing ({} confidence):\n- {}\n\nOpen Admin to review or paste directly: {admin_url}/admin",
                        outcome.confidence,
                        if notes.is_empty() {
                            "Ambiguous details detected".to_owned()
                        } else {
                            notes.join("\n- ")
                        }
                    );
                    let _ = send_mailgun_text_email(
                        &clean_sender,
                        &format!("Itinerary Needs Review: {}", subject.trim()),
                        &reply_body,
                    )
                    .await;
                    tracing::info!(
                        confidence = %outcome.confidence,
                        "Flagged inbound email for review and emailed sender"
                    );
                    return (StatusCode::OK, "Flagged for review; notified sender").into_response();
                }

                let report = apply_incoming_events_with_policy(
                    &existing,
                    outcome.items,
                    &target_trip_id,
                    false,
                );
                for event in &report.saved_events {
                    if let Err(e) = db.save_event(event.clone()).await {
                        tracing::error!("Failed to save parsed event: {e:?}");
                        return (StatusCode::INTERNAL_SERVER_ERROR, "Database save error")
                            .into_response();
                    }
                }

                // Auto-refresh encrypted snapshot so family page updates immediately.
                if let Ok(passphrase) = std::env::var("ITINERARY_VIEWER_PASSPHRASE") {
                    if passphrase.trim().len() >= 6 {
                        let events_now = db.get_events().await.unwrap_or_default();
                        let notes_now = db.get_notes().await.unwrap_or_default();
                        let traveler = std::env::var("ITINERARY_TRAVELER_NAME")
                            .unwrap_or_else(|_| "Zach".to_owned());
                        let out_path = PathBuf::from(
                            std::env::var("ITINERARY_PUBLISH_PATH")
                                .unwrap_or_else(|_| "docs/itinerary.enc.json".to_owned()),
                        );
                        let _ = publish_encrypted_snapshot(
                            &events_now,
                            &trips,
                            &notes_now,
                            &out_path,
                            passphrase.trim(),
                            &traveler,
                            None,
                            None,
                        );
                    }
                }

                let summary = format!(
                    "Successfully added {} event(s) and updated {} event(s).{}",
                    report.added,
                    report.updated,
                    if report.flagged_critical.is_empty() {
                        String::new()
                    } else {
                        format!(
                            "\n\nNeeds manual fill-in: {}",
                            report.flagged_critical.join("; ")
                        )
                    }
                );
                let _ = send_mailgun_text_email(
                    &clean_sender,
                    &format!("Itinerary Updated: {}", subject.trim()),
                    &format!("{summary}\n\nView Admin: {admin_url}/admin"),
                )
                .await;

                tracing::info!(
                    added = report.added,
                    updated = report.updated,
                    "Processed inbound email and published snapshot"
                );

                (
                    StatusCode::OK,
                    format!(
                        "Processed: {} added, {} updated",
                        report.added, report.updated
                    ),
                )
                    .into_response()
            }
            Err(e) => {
                tracing::error!("AI parsing failed: {e:?}");
                let _ = send_mailgun_text_email(
                    &clean_sender,
                    &format!("Itinerary Needs Review: {}", subject.trim()),
                    &format!(
                        "Could not parse the forwarded email automatically ({e}).\nPaste it directly in Admin: {admin_url}/admin"
                    ),
                )
                .await;
                (
                    StatusCode::INTERNAL_SERVER_ERROR,
                    format!("AI Parsing Error: {e}"),
                )
                    .into_response()
            }
        }
    }

    fn extract_sender_email(raw: &str) -> String {
        if let (Some(start), Some(end)) = (raw.find('<'), raw.find('>')) {
            if start < end {
                return raw[start + 1..end].trim().to_lowercase();
            }
        }
        raw.trim().to_lowercase()
    }

    #[cfg(test)]
    mod tests {
        #![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

        use super::*;

        #[test]
        fn verifies_valid_hmac_and_rejects_tampered_signature() {
            let key = "test-signing-key";
            let ts = "1700000000";
            let tok = "abc123token";

            let mut mac = HmacSha256::new_from_slice(key.as_bytes()).unwrap();
            mac.update(ts.as_bytes());
            mac.update(tok.as_bytes());
            let valid_hex = hex::encode(mac.finalize().into_bytes());

            assert!(verify_mailgun_signature(tok, ts, &valid_hex, key));
            assert!(!verify_mailgun_signature(tok, ts, "deadbeef", key));
            assert!(!verify_mailgun_signature(tok, ts, &valid_hex, "wrong-key"));
        }

        #[test]
        fn dmarc_guard_blocks_explicit_failures_and_allows_passes() {
            assert!(dmarc_explicitly_failed(
                "mx.mailgun.org; spf=fail; dmarc=fail header.from=gmail.com"
            ));
            assert!(!dmarc_explicitly_failed(
                "mx.mailgun.org; dkim=pass; spf=pass; dmarc=pass"
            ));
        }

        /// Regression test (`PROC-REGRESSION-TEST-1`): Mailgun sends
        /// `application/x-www-form-urlencoded` whenever a forwarded email has
        /// no attachments. `/api/ingest` MUST accept urlencoded form payloads
        /// (not reject them with 400 from a Multipart-only extractor).
        #[tokio::test]
        async fn ingest_accepts_urlencoded_mailgun_payloads() {
            use crate::backend::database::server_db::LocalJsonDb;
            use crate::server::build_api_router;
            use axum::body::Body;
            use axum::http::{header, Request};
            use tower::ServiceExt;

            let tmp = std::env::temp_dir().join(format!(
                "itinerary_mailgun_urlencoded_{}.json",
                uuid::Uuid::new_v4()
            ));
            let db: Arc<dyn ItineraryDb> = Arc::new(LocalJsonDb::new(&tmp));
            // Do not rely on env vars that might conflict with other tests:
            // with an unwhitelisted sender and LOCAL_DEV=true (or unset signing key),
            // a working handler reaches auth/signature validation (401/503), whereas
            // the Multipart-only extractor immediately fails with 400 Invalid boundary.
            let app = build_api_router(db);

            let form_body = "sender=unknown%40example.com&subject=Flight+Confirmation&body-plain=Flight+DL42+to+Lisbon&token=tok1&timestamp=1700000000&signature=00";
            let req = Request::builder()
                .method("POST")
                .uri("/api/ingest")
                .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded")
                .body(Body::from(form_body))
                .unwrap();

            let resp = app.oneshot(req).await.unwrap();
            let status = resp.status();
            let body_bytes = axum::body::to_bytes(resp.into_body(), 1024 * 64)
                .await
                .unwrap();
            let body_text = String::from_utf8_lossy(&body_bytes);

            let _ = std::fs::remove_file(tmp);

            assert!(
                !body_text.contains("Invalid `boundary`")
                    && !body_text.contains("multipart/form-data"),
                "Expected /api/ingest to parse application/x-www-form-urlencoded, got {status}: {body_text}"
            );
        }

        #[tokio::test]
        async fn ingest_accepts_multipart_mailgun_payloads() {
            use crate::backend::database::server_db::LocalJsonDb;
            use crate::server::build_api_router;
            use axum::body::Body;
            use axum::http::{header, Request};
            use tower::ServiceExt;

            let tmp = std::env::temp_dir().join(format!(
                "itinerary_mailgun_multipart_{}.json",
                uuid::Uuid::new_v4()
            ));
            let db: Arc<dyn ItineraryDb> = Arc::new(LocalJsonDb::new(&tmp));
            let app = build_api_router(db);

            let boundary = "----MailgunTestBoundary";
            let multipart_body = format!(
                "--{boundary}\r\nContent-Disposition: form-data; name=\"sender\"\r\n\r\nunknown@example.com\r\n\
                 --{boundary}\r\nContent-Disposition: form-data; name=\"subject\"\r\n\r\nHotel Booking\r\n\
                 --{boundary}\r\nContent-Disposition: form-data; name=\"body-plain\"\r\n\r\nCheck-in June 15\r\n\
                 --{boundary}\r\nContent-Disposition: form-data; name=\"token\"\r\n\r\ntok1\r\n\
                 --{boundary}\r\nContent-Disposition: form-data; name=\"timestamp\"\r\n\r\n1700000000\r\n\
                 --{boundary}\r\nContent-Disposition: form-data; name=\"signature\"\r\n\r\n00\r\n\
                 --{boundary}--\r\n"
            );

            let req = Request::builder()
                .method("POST")
                .uri("/api/ingest")
                .header(
                    header::CONTENT_TYPE,
                    format!("multipart/form-data; boundary={boundary}"),
                )
                .body(Body::from(multipart_body))
                .unwrap();

            let resp = app.oneshot(req).await.unwrap();
            let status = resp.status();
            let body_bytes = axum::body::to_bytes(resp.into_body(), 1024 * 64)
                .await
                .unwrap();
            let body_text = String::from_utf8_lossy(&body_bytes);

            let _ = std::fs::remove_file(tmp);

            assert!(
                !body_text.contains("Malformed webhook payload"),
                "Expected /api/ingest to parse multipart/form-data, got {status}: {body_text}"
            );
        }

        #[test]
        fn select_email_body_falls_back_to_stripped_html() {
            let html = "<html><head><style>body{color:red}</style></head><body><h1>Delta Flight DL42</h1><p>JFK &rarr; LIS &amp; Return</p><div>Departs 9:15 PM</div></body></html>";
            let selected = select_email_body("   ", "", html, "");
            assert!(selected.contains("Delta Flight DL42"));
            assert!(selected.contains("JFK"));
            assert!(selected.contains("& Return"));
            assert!(selected.contains("Departs 9:15 PM"));
            assert!(!selected.contains("color:red"));
            assert!(!selected.contains("<h1>"));
        }
    }
}
