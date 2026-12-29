//! Traveler Check-In reminder state machine + standards-compliant Web Push
//! (RFC 8292 VAPID ES256 JWT via `ring`).
//!
//! Reminder rules:
//! - Arrival ping loop (every 15 minutes): fires after an event's arrival/end
//!   time while `check_in_status == Pending` (up to 6 hours past arrival and
//!   capped at `max_reminders`, default 8).
//! - Indefinite delay loop (every 30 minutes): fires when `check_in_status ==
//!   Delayed` and `check_in_eta` is `None`.
//! - Revised ETA delay loop: stays quiet until `check_in_eta` passes, then
//!   pings every 15 minutes until resolved or `max_reminders` is reached.

use std::time::Duration;

use base64::Engine as _;
use chrono::{DateTime, Utc};
use ring::rand::SystemRandom;
use ring::signature::{EcdsaKeyPair, ECDSA_P256_SHA256_FIXED_SIGNING};
use serde_json::json;

use crate::backend::config::AppConfig;
use crate::models::{
    CheckInStatus, EventStatus, EventType, ItineraryEvent, PushSubscriptionRecord, VapidKeyResponse,
};

#[derive(Debug, Clone, Copy)]
pub struct ReminderPolicy {
    pub arrival_interval_mins: i64,
    pub delay_interval_mins: i64,
    pub max_reminders: u32,
    pub window_hours_after_trigger: i64,
}

impl Default for ReminderPolicy {
    fn default() -> Self {
        let cfg = AppConfig::default();
        Self {
            arrival_interval_mins: cfg.checkin_arrival_interval_mins,
            delay_interval_mins: cfg.checkin_delay_interval_mins,
            max_reminders: cfg.checkin_max_reminders,
            window_hours_after_trigger: cfg.checkin_window_hours,
        }
    }
}

impl ReminderPolicy {
    #[must_use]
    pub fn from_env() -> Self {
        let cfg = AppConfig::from_env();
        Self {
            arrival_interval_mins: cfg.checkin_arrival_interval_mins,
            delay_interval_mins: cfg.checkin_delay_interval_mins,
            max_reminders: cfg.checkin_max_reminders,
            window_hours_after_trigger: cfg.checkin_window_hours,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DueReminder {
    pub event_id: String,
    pub title: String,
    pub prompt: String,
}

#[derive(Debug, Clone, Default)]
pub struct ReminderEvaluation {
    pub checked_events: usize,
    pub due: Vec<DueReminder>,
    pub snoozed_max_reached: usize,
}

/// Pure, deterministic evaluator for check-in reminders (unit-tested directly).
#[must_use]
pub fn evaluate_checkin_reminders(
    events: &[ItineraryEvent],
    now: DateTime<Utc>,
    policy: ReminderPolicy,
) -> ReminderEvaluation {
    let mut eval = ReminderEvaluation::default();

    for ev in events {
        if ev.status == EventStatus::Canceled {
            continue;
        }
        let is_transport = matches!(
            ev.event_type,
            EventType::Flight | EventType::Train | EventType::Car | EventType::Transit
        );
        let is_accommodation = ev.event_type == EventType::Accommodation;
        let Some(arrival_base) = (if is_accommodation {
            ev.start_time.or(ev.end_time)
        } else {
            ev.end_time.or(ev.start_time)
        }) else {
            continue;
        };
        eval.checked_events += 1;

        match ev.check_in_status {
            CheckInStatus::CheckedOut | CheckInStatus::Changed | CheckInStatus::Canceled => {
                continue;
            }
            CheckInStatus::Arrived => {
                // Lodging check-out reminder at `end_time` once the traveler has arrived.
                if !is_accommodation {
                    continue;
                }
                let Some(checkout_at) = ev.end_time else {
                    continue;
                };
                if now < checkout_at
                    || now
                        > checkout_at + chrono::Duration::hours(policy.window_hours_after_trigger)
                {
                    continue;
                }
                if ev.reminder_count >= policy.max_reminders {
                    eval.snoozed_max_reached += 1;
                    continue;
                }
                let interval_ok = ev.last_reminded_at.is_none_or(|last| {
                    now - last >= chrono::Duration::minutes(policy.arrival_interval_mins)
                });
                if interval_ok {
                    eval.due.push(DueReminder {
                        event_id: ev.id.clone(),
                        title: ev.title.clone(),
                        prompt: format!(
                            "Checked out of '{}' yet? Tap to mark checked out.",
                            ev.title
                        ),
                    });
                }
            }
            CheckInStatus::Pending | CheckInStatus::CheckedIn => {
                // Transport pre-departure check-in reminder (30 min before start_time
                // through 15 min after start_time) when still Pending.
                if is_transport && ev.check_in_status == CheckInStatus::Pending {
                    if let Some(dep_at) = ev.start_time {
                        let dep_window_start = dep_at - chrono::Duration::minutes(30);
                        let dep_window_end = dep_at + chrono::Duration::minutes(15);
                        if now >= dep_window_start && now <= dep_window_end && now < arrival_base {
                            let interval_ok = ev.last_reminded_at.is_none_or(|last| {
                                now - last
                                    >= chrono::Duration::minutes(policy.arrival_interval_mins)
                            });
                            if interval_ok && ev.reminder_count < policy.max_reminders {
                                eval.due.push(DueReminder {
                                    event_id: ev.id.clone(),
                                    title: ev.title.clone(),
                                    prompt: format!(
                                        "Heading out for '{}'? Tap to mark at terminal / boarded.",
                                        ev.title
                                    ),
                                });
                            }
                            continue;
                        }
                    }
                }
                if now < arrival_base {
                    continue;
                }
                if now > arrival_base + chrono::Duration::hours(policy.window_hours_after_trigger) {
                    continue;
                }
                if ev.reminder_count >= policy.max_reminders {
                    eval.snoozed_max_reached += 1;
                    continue;
                }
                let interval_ok = ev.last_reminded_at.is_none_or(|last| {
                    now - last >= chrono::Duration::minutes(policy.arrival_interval_mins)
                });
                if interval_ok {
                    eval.due.push(DueReminder {
                        event_id: ev.id.clone(),
                        title: ev.title.clone(),
                        prompt: format!(
                            "Have you arrived/landed yet? Tap to mark '{}' as arrived.",
                            ev.title
                        ),
                    });
                }
            }
            CheckInStatus::Delayed => {
                if ev.reminder_count >= policy.max_reminders {
                    eval.snoozed_max_reached += 1;
                    continue;
                }
                if let Some(eta) = ev.check_in_eta {
                    // Stay quiet until the revised ETA passes, then re-ping every 15 min.
                    if now < eta {
                        continue;
                    }
                    if now > eta + chrono::Duration::hours(policy.window_hours_after_trigger) {
                        continue;
                    }
                    let interval_ok = ev.last_reminded_at.is_none_or(|last| {
                        now - last >= chrono::Duration::minutes(policy.arrival_interval_mins)
                    });
                    if interval_ok {
                        eval.due.push(DueReminder {
                            event_id: ev.id.clone(),
                            title: ev.title.clone(),
                            prompt: format!(
                                "Revised ETA passed for '{}'. Have you arrived yet?",
                                ev.title
                            ),
                        });
                    }
                } else {
                    // Indefinite delay: re-ping every 30 minutes.
                    let interval_ok = ev.last_reminded_at.is_none_or(|last| {
                        now - last >= chrono::Duration::minutes(policy.delay_interval_mins)
                    });
                    if interval_ok {
                        eval.due.push(DueReminder {
                            event_id: ev.id.clone(),
                            title: ev.title.clone(),
                            prompt: format!(
                                "Still delayed on '{}'? Tap to update status or ETA.",
                                ev.title
                            ),
                        });
                    }
                }
            }
        }
    }

    eval
}

/// VAPID credentials loaded from environment variables.
#[derive(Debug, Clone)]
pub struct VapidConfig {
    /// Uncompressed 65-byte P-256 public key encoded as URL-safe base64 (no padding).
    pub public_key_b64: String,
    /// Private key: either PKCS#8 DER (base64url/base64) or raw 32-byte P-256 scalar (base64url).
    pub private_key_b64: String,
    /// Contact URI (e.g. `"mailto:zach@example.com"`).
    pub subject: String,
}

impl VapidConfig {
    #[must_use]
    pub fn from_env() -> Option<Self> {
        let public_key_b64 = std::env::var("VAPID_PUBLIC_KEY").ok()?.trim().to_owned();
        let private_key_b64 = std::env::var("VAPID_PRIVATE_KEY").ok()?.trim().to_owned();
        if public_key_b64.is_empty() || private_key_b64.is_empty() {
            return None;
        }
        let subject = std::env::var("VAPID_SUBJECT")
            .ok()
            .map(|s| s.trim().to_owned())
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| "mailto:admin@zachary-ernst.dev".to_owned());
        Some(Self {
            public_key_b64,
            private_key_b64,
            subject,
        })
    }

    #[must_use]
    pub fn public_response() -> VapidKeyResponse {
        match Self::from_env() {
            Some(cfg) => VapidKeyResponse {
                configured: true,
                public_key: cfg.public_key_b64,
            },
            None => VapidKeyResponse {
                configured: false,
                public_key: String::new(),
            },
        }
    }
}

/// Build a signed RFC 8292 VAPID ES256 JWT for the push endpoint's origin (`aud`).
pub fn build_vapid_jwt(
    endpoint: &str,
    config: &VapidConfig,
    now_unix: i64,
) -> anyhow::Result<String> {
    let url = reqwest::Url::parse(endpoint)?;
    let origin = url.origin().ascii_serialization();
    if origin == "null" {
        return Err(anyhow::anyhow!("Push endpoint lacks a valid origin"));
    }

    let key_pair = load_vapid_keypair(&config.private_key_b64, &config.public_key_b64)?;
    let b64 = base64::engine::general_purpose::URL_SAFE_NO_PAD;
    let header = b64.encode(br#"{"typ":"JWT","alg":"ES256"}"#);
    let claims = json!({
        "aud": origin,
        "exp": now_unix + 12 * 3600,
        "sub": config.subject,
    });
    let claims_b64 = b64.encode(serde_json::to_vec(&claims)?);
    let signing_input = format!("{header}.{claims_b64}");

    let rng = SystemRandom::new();
    let sig = key_pair
        .sign(&rng, signing_input.as_bytes())
        .map_err(|_| anyhow::anyhow!("VAPID ES256 signing failed"))?;
    let sig_b64 = b64.encode(sig.as_ref());
    Ok(format!("{signing_input}.{sig_b64}"))
}

fn load_vapid_keypair(priv_b64: &str, pub_b64: &str) -> anyhow::Result<EcdsaKeyPair> {
    let priv_bytes = decode_flexible_b64(priv_b64)?;
    let rng = SystemRandom::new();

    // Case 1: Already a PKCS#8 DER key.
    if priv_bytes.len() != 32 {
        return EcdsaKeyPair::from_pkcs8(&ECDSA_P256_SHA256_FIXED_SIGNING, &priv_bytes, &rng)
            .map_err(|_| anyhow::anyhow!("Invalid PKCS#8 VAPID private key"));
    }

    // Case 2: Standard 32-byte raw P-256 scalar (output by `web-push generate-vapid-keys`)
    // paired with the 65-byte uncompressed public point -> wrap in RFC 5958 PKCS#8 DER.
    let pub_bytes = decode_flexible_b64(pub_b64)?;
    if pub_bytes.len() != 65 || pub_bytes.first() != Some(&0x04) {
        return Err(anyhow::anyhow!(
            "VAPID_PUBLIC_KEY must be a 65-byte uncompressed P-256 point"
        ));
    }
    let pkcs8 = wrap_p256_raw_to_pkcs8(&priv_bytes, &pub_bytes);
    EcdsaKeyPair::from_pkcs8(&ECDSA_P256_SHA256_FIXED_SIGNING, &pkcs8, &rng)
        .map_err(|_| anyhow::anyhow!("Failed to load raw P-256 VAPID keypair"))
}

fn decode_flexible_b64(raw: &str) -> anyhow::Result<Vec<u8>> {
    let trimmed = raw.trim();
    base64::engine::general_purpose::URL_SAFE_NO_PAD
        .decode(trimmed)
        .or_else(|_| base64::engine::general_purpose::URL_SAFE.decode(trimmed))
        .or_else(|_| base64::engine::general_purpose::STANDARD.decode(trimmed))
        .map_err(|e| anyhow::anyhow!("Base64 decode failed: {e}"))
}

/// Construct a valid RFC 5958 PKCS#8 v1 DER document for a P-256 keypair from
/// a 32-byte raw private scalar + 65-byte uncompressed public key.
fn wrap_p256_raw_to_pkcs8(priv_32: &[u8], pub_65: &[u8]) -> Vec<u8> {
    // Inner ECPrivateKey (RFC 5915):
    // 30 77
    //   02 01 01                  (version = 1)
    //   04 20 <32-byte priv>      (privateKey)
    //   a0 0a 06 08 2a8648ce3d030107  (parameters = prime256v1)
    //   a1 44 03 42 00 <65-byte pub>  (publicKey BIT STRING)
    // Outer PrivateKeyInfo (RFC 5958):
    // 30 81 87 (135 bytes)
    //   02 01 00                  (version = 0)
    //   30 13 06 07 2a8648ce3d0201 06 08 2a8648ce3d030107
    //   04 6d <ECPrivateKey without duplicate params: 109 bytes>
    let mut ec_priv = Vec::with_capacity(109);
    ec_priv.extend_from_slice(&[0x30, 0x6b, 0x02, 0x01, 0x01, 0x04, 0x20]);
    ec_priv.extend_from_slice(priv_32);
    ec_priv.extend_from_slice(&[0xa1, 0x44, 0x03, 0x42, 0x00]);
    ec_priv.extend_from_slice(pub_65);

    let mut pkcs8 = Vec::with_capacity(138);
    pkcs8.extend_from_slice(&[
        0x30, 0x81, 0x87, // SEQUENCE (135 bytes)
        0x02, 0x01, 0x00, // version = 0
        0x30, 0x13, // AlgorithmIdentifier (19 bytes)
        0x06, 0x07, 0x2a, 0x86, 0x48, 0xce, 0x3d, 0x02, 0x01, // id-ecPublicKey
        0x06, 0x08, 0x2a, 0x86, 0x48, 0xce, 0x3d, 0x03, 0x01, 0x07, // prime256v1
        0x04, 0x6d, // OCTET STRING (109 bytes)
    ]);
    pkcs8.extend_from_slice(&ec_priv);
    pkcs8
}

/// Send wake Web Push notifications to the given subscriptions.
/// Returns `(delivered_count, expired_endpoints_to_prune)`.
/// When `VAPID_*` env vars are unset or `PUSH_MODE=mock`, skips HTTP cleanly
/// without failing the caller's check-in.
pub async fn dispatch_web_pushes(
    subs: &[PushSubscriptionRecord],
    reason_log: &str,
) -> (usize, Vec<String>) {
    if subs.is_empty() {
        return (0, Vec::new());
    }
    if std::env::var("PUSH_MODE").as_deref() == Ok("mock") {
        tracing::info!(
            count = subs.len(),
            reason = reason_log,
            "PUSH_MODE=mock — simulated push delivery"
        );
        return (subs.len(), Vec::new());
    }
    let Some(vapid) = VapidConfig::from_env() else {
        tracing::info!(
            count = subs.len(),
            reason = reason_log,
            "VAPID keys not configured; skipping live Web Push delivery"
        );
        return (0, Vec::new());
    };

    let Ok(client) = reqwest::Client::builder()
        .timeout(Duration::from_secs(15))
        .build()
    else {
        return (0, Vec::new());
    };

    let now_unix = Utc::now().timestamp();
    let mut delivered = 0usize;
    let mut expired = Vec::new();

    for sub in subs {
        let Ok(jwt) = build_vapid_jwt(&sub.endpoint, &vapid, now_unix) else {
            tracing::warn!(endpoint = %sub.endpoint, "Skipping push: failed to sign VAPID JWT");
            continue;
        };
        let auth_header = format!("vapid t={jwt}, k={}", vapid.public_key_b64);
        match client
            .post(&sub.endpoint)
            .header("Authorization", auth_header)
            .header("TTL", "1800")
            .header("Urgency", "high")
            .header("Content-Length", "0")
            .send()
            .await
        {
            Ok(resp) if resp.status().is_success() => {
                delivered += 1;
            }
            Ok(resp)
                if resp.status() == reqwest::StatusCode::GONE
                    || resp.status() == reqwest::StatusCode::NOT_FOUND =>
            {
                expired.push(sub.endpoint.clone());
            }
            Ok(resp) => {
                tracing::warn!(
                    status = %resp.status(),
                    endpoint = %sub.endpoint,
                    "Web Push endpoint returned non-success status"
                );
            }
            Err(err) => {
                tracing::warn!(error = %err, "Web Push network request failed");
            }
        }
    }

    (delivered, expired)
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

    use super::*;
    use crate::models::EventType;
    use chrono::TimeZone;
    use ring::signature::KeyPair;

    fn sample_flight() -> ItineraryEvent {
        ItineraryEvent {
            id: "flt-1".to_owned(),
            trip_id: "default-trip".to_owned(),
            title: "Flight JFK -> FCO".to_owned(),
            start_time: Some(Utc.with_ymd_and_hms(2026, 12, 29, 22, 0, 0).unwrap()),
            end_time: Some(Utc.with_ymd_and_hms(2026, 12, 30, 7, 0, 0).unwrap()),
            timezone: "America/New_York".to_owned(),
            end_timezone: "Europe/Rome".to_owned(),
            location_name: "FCO Airport".to_owned(),
            address: String::new(),
            city: "Rome, Italy".to_owned(),
            provider: "ITA Airways".to_owned(),
            who: String::new(),
            booking_ref: String::new(),
            tracking_number: "AZ 609".to_owned(),
            tracking_url: String::new(),
            details: String::new(),
            event_type: EventType::Flight,
            source: "ai".to_owned(),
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
        }
    }

    #[test]
    fn arrival_and_delay_reminder_cadence_behaves_deterministically() {
        let policy = ReminderPolicy::default();
        let mut ev = sample_flight();

        // 1. Before landing -> 0 reminders.
        let before = Utc.with_ymd_and_hms(2026, 12, 30, 6, 45, 0).unwrap();
        assert!(
            evaluate_checkin_reminders(std::slice::from_ref(&ev), before, policy)
                .due
                .is_empty()
        );

        // 2. 5 min after landing -> 1st reminder fires.
        let t1 = Utc.with_ymd_and_hms(2026, 12, 30, 7, 5, 0).unwrap();
        let r1 = evaluate_checkin_reminders(std::slice::from_ref(&ev), t1, policy);
        assert_eq!(r1.due.len(), 1);
        assert!(r1.due[0].prompt.contains("Have you arrived/landed yet?"));

        // 3. 10 min after 1st reminder -> suppressed (15-min cooldown).
        ev.last_reminded_at = Some(t1);
        ev.reminder_count = 1;
        let t2 = Utc.with_ymd_and_hms(2026, 12, 30, 7, 15, 0).unwrap();
        assert!(
            evaluate_checkin_reminders(std::slice::from_ref(&ev), t2, policy)
                .due
                .is_empty()
        );

        // 4. 16 min after 1st reminder -> 2nd reminder fires.
        let t3 = Utc.with_ymd_and_hms(2026, 12, 30, 7, 21, 0).unwrap();
        assert_eq!(
            evaluate_checkin_reminders(std::slice::from_ref(&ev), t3, policy)
                .due
                .len(),
            1
        );

        // 5. Indefinite delay -> 30-min cadence (suppressed at +20m, fires at +31m).
        ev.check_in_status = CheckInStatus::Delayed;
        ev.check_in_eta = None;
        ev.last_reminded_at = Some(t3);
        let t4_early = t3 + chrono::Duration::minutes(20);
        assert!(
            evaluate_checkin_reminders(std::slice::from_ref(&ev), t4_early, policy)
                .due
                .is_empty()
        );
        let t4_due = t3 + chrono::Duration::minutes(31);
        let r_delay = evaluate_checkin_reminders(std::slice::from_ref(&ev), t4_due, policy);
        assert_eq!(r_delay.due.len(), 1);
        assert!(r_delay.due[0].prompt.contains("Still delayed"));

        // 6. Revised ETA set -> quiet until ETA passes.
        let new_eta = t4_due + chrono::Duration::hours(2);
        ev.check_in_eta = Some(new_eta);
        ev.last_reminded_at = Some(t4_due);
        assert!(evaluate_checkin_reminders(
            std::slice::from_ref(&ev),
            new_eta - chrono::Duration::minutes(10),
            policy
        )
        .due
        .is_empty());
        assert_eq!(
            evaluate_checkin_reminders(
                std::slice::from_ref(&ev),
                new_eta + chrono::Duration::minutes(5),
                policy
            )
            .due
            .len(),
            1
        );

        // 7. Max reminders cap auto-snoozes cleanly.
        ev.reminder_count = policy.max_reminders;
        let snoozed = evaluate_checkin_reminders(
            std::slice::from_ref(&ev),
            new_eta + chrono::Duration::minutes(30),
            policy,
        );
        assert!(snoozed.due.is_empty());
        assert_eq!(snoozed.snoozed_max_reached, 1);

        // 8. Arrived -> never reminds again.
        ev.check_in_status = CheckInStatus::Arrived;
        ev.reminder_count = 0;
        assert!(
            evaluate_checkin_reminders(std::slice::from_ref(&ev), t3, policy)
                .due
                .is_empty()
        );
    }

    #[test]
    fn accommodation_triggers_on_start_time_and_arrival_copy_avoids_check_in() {
        let mut stay = sample_flight();
        stay.event_type = EventType::Accommodation;
        stay.title = "Hotel Roma".to_owned();
        stay.start_time = Some(Utc.with_ymd_and_hms(2026, 12, 19, 17, 0, 0).unwrap());
        stay.end_time = Some(Utc.with_ymd_and_hms(2026, 12, 28, 15, 0, 0).unwrap());
        let policy = ReminderPolicy::default();

        // Before check-in start_time -> quiet.
        let before = Utc.with_ymd_and_hms(2026, 12, 19, 16, 30, 0).unwrap();
        assert!(
            evaluate_checkin_reminders(std::slice::from_ref(&stay), before, policy)
                .due
                .is_empty()
        );

        // 10 minutes after check-in start_time (days before checkout end_time) -> fires!
        let arrived = Utc.with_ymd_and_hms(2026, 12, 19, 17, 10, 0).unwrap();
        let eval = evaluate_checkin_reminders(std::slice::from_ref(&stay), arrived, policy);
        assert_eq!(eval.due.len(), 1);
        assert!(
            !eval.due[0].prompt.to_lowercase().contains("check in"),
            "arrival prompt should say arrived, not check in: {}",
            eval.due[0].prompt
        );

        // After marking Arrived, check-out reminder fires once end_time passes.
        stay.check_in_status = CheckInStatus::Arrived;
        stay.last_reminded_at = Some(arrived);
        let checkout_due = Utc.with_ymd_and_hms(2026, 12, 28, 15, 10, 0).unwrap();
        let co_eval = evaluate_checkin_reminders(std::slice::from_ref(&stay), checkout_due, policy);
        assert_eq!(co_eval.due.len(), 1);
        assert!(co_eval.due[0].prompt.contains("Checked out"));

        // Once CheckedOut, no more reminders.
        stay.check_in_status = CheckInStatus::CheckedOut;
        assert!(
            evaluate_checkin_reminders(std::slice::from_ref(&stay), checkout_due, policy)
                .due
                .is_empty()
        );
    }

    #[test]
    fn transport_reminds_at_departure_then_at_arrival() {
        let mut flt = sample_flight();
        let policy = ReminderPolicy::default();

        // 20 minutes before departure -> pre-departure "at terminal / boarded" reminder.
        let pre_dep = Utc.with_ymd_and_hms(2026, 12, 29, 21, 40, 0).unwrap();
        let dep_eval = evaluate_checkin_reminders(std::slice::from_ref(&flt), pre_dep, policy);
        assert_eq!(dep_eval.due.len(), 1);
        assert!(dep_eval.due[0].prompt.contains("at terminal / boarded"));

        // Once CheckedIn, stays quiet mid-flight, then fires arrival reminder after end_time.
        flt.check_in_status = CheckInStatus::CheckedIn;
        flt.last_reminded_at = Some(pre_dep);
        let mid_flight = Utc.with_ymd_and_hms(2026, 12, 30, 2, 0, 0).unwrap();
        assert!(
            evaluate_checkin_reminders(std::slice::from_ref(&flt), mid_flight, policy)
                .due
                .is_empty()
        );
        let landed = Utc.with_ymd_and_hms(2026, 12, 30, 7, 10, 0).unwrap();
        let arr_eval = evaluate_checkin_reminders(std::slice::from_ref(&flt), landed, policy);
        assert_eq!(arr_eval.due.len(), 1);
        assert!(arr_eval.due[0].prompt.contains("arrived/landed"));
    }

    #[test]
    fn signs_vapid_jwt_from_pkcs8_and_raw_p256_keys() {
        let rng = SystemRandom::new();
        let pkcs8 = EcdsaKeyPair::generate_pkcs8(&ECDSA_P256_SHA256_FIXED_SIGNING, &rng).unwrap();
        let pair = EcdsaKeyPair::from_pkcs8(&ECDSA_P256_SHA256_FIXED_SIGNING, pkcs8.as_ref(), &rng)
            .unwrap();

        let b64 = base64::engine::general_purpose::URL_SAFE_NO_PAD;
        let cfg = VapidConfig {
            public_key_b64: b64.encode(pair.public_key().as_ref()),
            private_key_b64: b64.encode(pkcs8.as_ref()),
            subject: "mailto:test@example.com".to_owned(),
        };

        let jwt = build_vapid_jwt(
            "https://fcm.googleapis.com/fcm/send/abc123",
            &cfg,
            1_760_000_000,
        )
        .unwrap();
        let parts: Vec<&str> = jwt.split('.').collect();
        assert_eq!(parts.len(), 3);
        let sig_bytes = b64.decode(parts[2]).unwrap();
        assert_eq!(
            sig_bytes.len(),
            64,
            "ES256 fixed signature must be 64 bytes"
        );

        // Also validate raw 32-byte scalar wrapping path (extract the 32-byte key from PKCS#8).
        let raw_bytes = pkcs8.as_ref();
        // Locate 0x04 0x20 tag preceding the 32-byte private scalar.
        let pos = raw_bytes
            .windows(2)
            .position(|w| w == [0x04, 0x20])
            .unwrap();
        let priv_32 = &raw_bytes[pos + 2..pos + 34];
        let raw_cfg = VapidConfig {
            public_key_b64: b64.encode(pair.public_key().as_ref()),
            private_key_b64: b64.encode(priv_32),
            subject: "mailto:test@example.com".to_owned(),
        };
        let jwt_raw = build_vapid_jwt(
            "https://fcm.googleapis.com/fcm/send/abc123",
            &raw_cfg,
            1_760_000_000,
        )
        .unwrap();
        assert_eq!(jwt_raw.split('.').count(), 3);
    }
}
