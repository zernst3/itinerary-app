#[cfg(not(target_arch = "wasm32"))]
pub mod mailgun_webhook {
    use crate::backend::ai_client::parse_chat_turn;
    use crate::backend::auth::auth_service::{is_local_dev, send_mailgun_text_email};
    use crate::backend::database::server_db::{ItineraryDb, DEFAULT_TRIP_ID};
    use crate::backend::merge::{apply_incoming_events_with_policy, detect_policy_conflicts};
    use crate::backend::publish::publish_encrypted_snapshot;
    use axum::{
        extract::{Multipart, State},
        http::StatusCode,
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

    pub async fn handle_inbound_email(
        State(db): State<Arc<dyn ItineraryDb>>,
        mut multipart: Multipart,
    ) -> impl IntoResponse {
        let mut email_body = String::new();
        let mut subject = String::new();
        let mut sender = String::new();
        let mut token = String::new();
        let mut timestamp = String::new();
        let mut signature = String::new();
        let mut auth_headers = String::new();

        while let Ok(Some(field)) = multipart.next_field().await {
            let name = field.name().unwrap_or("").to_owned();
            if let Ok(text) = field.text().await {
                match name.as_str() {
                    "body-plain" => email_body = text,
                    "subject" => subject = text,
                    "sender" | "from" if sender.is_empty() || name == "sender" => {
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
        if email_body.trim().is_empty() {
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
    }
}
