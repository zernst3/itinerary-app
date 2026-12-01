#[cfg(not(target_arch = "wasm32"))]
pub mod mailgun_webhook {
    use crate::backend::ai_client::parse_text_to_events;
    use crate::backend::auth::auth_service::is_local_dev;
    use crate::backend::database::server_db::ItineraryDb;
    use crate::backend::merge::apply_incoming_events;
    use axum::{
        extract::{Multipart, State},
        http::StatusCode,
        response::IntoResponse,
    };
    use hmac::{Hmac, Mac};
    use sha2::Sha256;
    use std::sync::Arc;

    type HmacSha256 = Hmac<Sha256>;

    /// Constant-time Mailgun webhook HMAC-SHA256 verification (`Mac::verify_slice`).
    pub fn verify_mailgun_signature(
        token: &str,
        timestamp: &str,
        signature_hex: &str,
        api_key: &str,
    ) -> bool {
        let Ok(sig_bytes) = hex::decode(signature_hex.trim()) else {
            return false;
        };
        let Ok(mut mac) = HmacSha256::new_from_slice(api_key.as_bytes()) else {
            return false;
        };
        mac.update(timestamp.as_bytes());
        mac.update(token.as_bytes());
        mac.verify_slice(&sig_bytes).is_ok()
    }

    pub async fn handle_inbound_email(
        State(db): State<Arc<dyn ItineraryDb>>,
        mut multipart: Multipart,
    ) -> impl IntoResponse {
        let mut email_body = String::new();
        let mut sender = String::new();
        let mut token = String::new();
        let mut timestamp = String::new();
        let mut signature = String::new();

        while let Ok(Some(field)) = multipart.next_field().await {
            let name = field.name().unwrap_or("").to_owned();
            if let Ok(text) = field.text().await {
                match name.as_str() {
                    "body-plain" => email_body = text,
                    "sender" | "from" => sender = text,
                    "token" => token = text,
                    "timestamp" => timestamp = text,
                    "signature" => signature = text,
                    _ => {}
                }
            }
        }

        // 1. Verify Mailgun HMAC signature FIRST (before touching DB).
        match std::env::var("MAILGUN_API_KEY") {
            Ok(api_key) if !api_key.trim().is_empty() => {
                if !verify_mailgun_signature(&token, &timestamp, &signature, api_key.trim()) {
                    tracing::warn!("Mailgun signature verification failed");
                    return (StatusCode::BAD_REQUEST, "Invalid signature").into_response();
                }
            }
            _ if !is_local_dev() => {
                tracing::error!("MAILGUN_API_KEY unset in production; rejecting webhook");
                return (
                    StatusCode::SERVICE_UNAVAILABLE,
                    "Mailgun webhook verification not configured",
                )
                    .into_response();
            }
            _ => {
                tracing::warn!("LOCAL_DEV=true and MAILGUN_API_KEY unset; skipping HMAC check");
            }
        }

        // 2. Verify sender is whitelisted as admin.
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

        // 3. Parse with Gemini + smart merge into existing itinerary.
        if email_body.trim().is_empty() {
            return (StatusCode::BAD_REQUEST, "Empty email body").into_response();
        }

        let existing = db.get_events().await.unwrap_or_default();
        match parse_text_to_events(&email_body, &existing, "email").await {
            Ok(incoming) => {
                let report = apply_incoming_events(&existing, incoming);
                for event in report.saved_events {
                    if let Err(e) = db.save_event(event).await {
                        tracing::error!("Failed to save parsed event: {e:?}");
                        return (StatusCode::INTERNAL_SERVER_ERROR, "Database save error")
                            .into_response();
                    }
                }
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
    }
}
