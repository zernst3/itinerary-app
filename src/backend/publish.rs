//! Passphrase-encrypted static publisher for GitHub Pages (`docs/itinerary.enc.json`).
//!
//! Uses PBKDF2-HMAC-SHA256 (600,000 iterations) + AES-256-GCM via `ring`,
//! matching the browser's native Web Crypto API (`crypto.subtle`) byte-for-byte.
//! Plaintext travel details NEVER enter git; only the encrypted JSON envelope
//! is written to `docs/itinerary.enc.json`.

use std::num::NonZeroU32;
use std::path::Path;

use base64::Engine as _;
use chrono::Utc;
use ring::aead::{Aad, LessSafeKey, Nonce, UnboundKey, AES_256_GCM};
use ring::pbkdf2;
use ring::rand::{SecureRandom, SystemRandom};
use serde::{Deserialize, Serialize};

use crate::backend::ai_client::sanitize_tracking_url;
use crate::backend::scrub::strip_sensitive_travel_pii;
use crate::models::{EventStatus, ItineraryEvent, PublishResponse, Trip};

pub const PBKDF2_ITERATIONS: u32 = 600_000;
const SALT_LEN: usize = 16;
const NONCE_LEN: usize = 12;

/// Public-safe encrypted envelope written to `docs/itinerary.enc.json`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct EncryptedEnvelope {
    pub version: u32,
    pub kdf: String,
    pub iterations: u32,
    pub salt_b64: String,
    pub iv_b64: String,
    pub ciphertext_b64: String,
    pub updated_at: String,
}

/// Plaintext payload encrypted inside `ciphertext_b64`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PublishedPayload {
    pub traveler_name: String,
    pub updated_at: String,
    #[serde(default)]
    pub notes: String,
    #[serde(default)]
    pub trips: Vec<Trip>,
    pub events: Vec<ItineraryEvent>,
    /// Secret 256-bit token for `/api/calendar/{token}.ics`, distributed only
    /// inside this passphrase-encrypted family snapshot.
    #[serde(default)]
    pub calendar_feed_token: String,
}

/// Encrypt `payload` with `passphrase` using PBKDF2-HMAC-SHA256 + AES-256-GCM.
pub fn encrypt_payload(
    payload: &PublishedPayload,
    passphrase: &str,
) -> anyhow::Result<EncryptedEnvelope> {
    if passphrase.trim().len() < 6 {
        return Err(anyhow::anyhow!(
            "ITINERARY_VIEWER_PASSPHRASE must be at least 6 characters"
        ));
    }

    let rng = SystemRandom::new();
    let mut salt = [0u8; SALT_LEN];
    let mut iv = [0u8; NONCE_LEN];
    rng.fill(&mut salt)
        .map_err(|_| anyhow::anyhow!("failed to generate random salt"))?;
    rng.fill(&mut iv)
        .map_err(|_| anyhow::anyhow!("failed to generate random nonce"))?;

    let mut key_bytes = [0u8; 32];
    let iters = NonZeroU32::new(PBKDF2_ITERATIONS)
        .ok_or_else(|| anyhow::anyhow!("invalid iteration count"))?;
    pbkdf2::derive(
        pbkdf2::PBKDF2_HMAC_SHA256,
        iters,
        &salt,
        passphrase.as_bytes(),
        &mut key_bytes,
    );

    let unbound = UnboundKey::new(&AES_256_GCM, &key_bytes)
        .map_err(|_| anyhow::anyhow!("failed to initialize AES-256-GCM key"))?;
    let key = LessSafeKey::new(unbound);

    let mut buf = serde_json::to_vec(payload)?;
    let nonce = Nonce::assume_unique_for_key(iv);
    key.seal_in_place_append_tag(nonce, Aad::empty(), &mut buf)
        .map_err(|_| anyhow::anyhow!("AES-256-GCM encryption failed"))?;

    let b64 = base64::engine::general_purpose::STANDARD;
    Ok(EncryptedEnvelope {
        version: 1,
        kdf: "PBKDF2-SHA256".to_owned(),
        iterations: PBKDF2_ITERATIONS,
        salt_b64: b64.encode(salt),
        iv_b64: b64.encode(iv),
        ciphertext_b64: b64.encode(buf),
        updated_at: payload.updated_at.clone(),
    })
}

/// Decrypt an [`EncryptedEnvelope`] (used by tests to verify round-trip fidelity).
pub fn decrypt_envelope(
    env: &EncryptedEnvelope,
    passphrase: &str,
) -> anyhow::Result<PublishedPayload> {
    let b64 = base64::engine::general_purpose::STANDARD;
    let salt = b64.decode(&env.salt_b64)?;
    let iv_vec = b64.decode(&env.iv_b64)?;
    let iv: [u8; NONCE_LEN] = iv_vec
        .try_into()
        .map_err(|_| anyhow::anyhow!("invalid IV length"))?;
    let mut ciphertext = b64.decode(&env.ciphertext_b64)?;

    let mut key_bytes = [0u8; 32];
    let iters = NonZeroU32::new(env.iterations)
        .ok_or_else(|| anyhow::anyhow!("invalid iteration count"))?;
    pbkdf2::derive(
        pbkdf2::PBKDF2_HMAC_SHA256,
        iters,
        &salt,
        passphrase.as_bytes(),
        &mut key_bytes,
    );

    let unbound = UnboundKey::new(&AES_256_GCM, &key_bytes)
        .map_err(|_| anyhow::anyhow!("failed to initialize AES-256-GCM key"))?;
    let key = LessSafeKey::new(unbound);

    let plaintext = key
        .open_in_place(
            Nonce::assume_unique_for_key(iv),
            Aad::empty(),
            &mut ciphertext,
        )
        .map_err(|_| anyhow::anyhow!("decryption failed (wrong passphrase or corrupted data)"))?;

    let payload: PublishedPayload = serde_json::from_slice(plaintext)?;
    Ok(payload)
}

/// Sanitize an event before publishing to the family-facing encrypted snapshot:
/// - Always strips `booking_ref` (airline PNR + name allows modifying/canceling bookings;
///   stays in local `/admin` only).
/// - Scrubs any frequent-flyer, card, passport, or secret tokens from text fields.
/// - Enforces the carrier domain allow-list on `tracking_url`.
#[must_use]
pub fn sanitize_event_for_publish(event: &ItineraryEvent) -> ItineraryEvent {
    let mut clean = event.clone();
    clean.booking_ref.clear();
    clean.passes.clear();
    clean.details = strip_sensitive_travel_pii(&clean.details);
    clean.who = strip_sensitive_travel_pii(&clean.who);
    clean.provider = strip_sensitive_travel_pii(&clean.provider);
    clean.status_note = strip_sensitive_travel_pii(&clean.status_note);
    clean.postcard_caption = strip_sensitive_travel_pii(&clean.postcard_caption);
    clean.tracking_url = sanitize_tracking_url(&clean.tracking_url);
    clean
}

/// Publish dated scheduled events and trip metadata to `docs/itinerary.enc.json`
/// (encrypted with `ITINERARY_VIEWER_PASSPHRASE`) and optionally copy `local_db.json`
/// to `BACKUP_DIR` (e.g. a Google Drive synced folder).
#[allow(clippy::too_many_arguments)]
pub fn publish_encrypted_snapshot(
    events: &[ItineraryEvent],
    trips: &[Trip],
    notes: &str,
    output_path: &Path,
    passphrase: &str,
    traveler_name: &str,
    backup_dir: Option<&Path>,
    local_db_path: Option<&Path>,
) -> anyhow::Result<PublishResponse> {
    publish_encrypted_snapshot_with_calendar(
        events,
        trips,
        notes,
        output_path,
        passphrase,
        traveler_name,
        backup_dir,
        local_db_path,
        "",
    )
}

#[allow(clippy::too_many_arguments)]
pub fn publish_encrypted_snapshot_with_calendar(
    events: &[ItineraryEvent],
    trips: &[Trip],
    notes: &str,
    output_path: &Path,
    passphrase: &str,
    traveler_name: &str,
    backup_dir: Option<&Path>,
    local_db_path: Option<&Path>,
    calendar_feed_token: &str,
) -> anyhow::Result<PublishResponse> {
    let scheduled_events: Vec<&ItineraryEvent> = events
        .iter()
        .filter(|e| e.status != EventStatus::Canceled)
        .collect();
    let mut dated: Vec<ItineraryEvent> = scheduled_events
        .iter()
        .filter(|e| e.start_time.is_some())
        .map(|e| sanitize_event_for_publish(e))
        .collect();
    dated.sort_by_key(|e| e.start_time);
    let undated_skipped_count = scheduled_events.len().saturating_sub(dated.len());

    let sanitized_trips: Vec<Trip> = trips
        .iter()
        .map(|t| Trip {
            id: t.id.clone(),
            name: t.name.clone(),
            start_date: t.start_date.clone(),
            end_date: t.end_date.clone(),
            notes: strip_sensitive_travel_pii(t.notes.trim()),
            ai_context: String::new(),
            share_token: String::new(),
            share_hide_private_notes: true,
            parent_trip_id: t.parent_trip_id.clone(),
        })
        .collect();

    let updated_at = Utc::now().to_rfc3339();
    let payload = PublishedPayload {
        traveler_name: traveler_name.to_owned(),
        updated_at: updated_at.clone(),
        notes: strip_sensitive_travel_pii(notes.trim()),
        trips: sanitized_trips,
        events: dated.clone(),
        calendar_feed_token: calendar_feed_token.to_owned(),
    };

    let envelope = encrypt_payload(&payload, passphrase)?;
    if let Some(parent) = output_path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let json = serde_json::to_string_pretty(&envelope)?;
    std::fs::write(output_path, json)?;

    // Optional automatic backup copy of local_db.json to BACKUP_DIR (e.g. Google Drive).
    let backup_path = match (backup_dir, local_db_path) {
        (Some(dir), Some(db_file)) if db_file.exists() => {
            std::fs::create_dir_all(dir)?;
            let ts = Utc::now().format("%Y%m%dT%H%M%SZ");
            let dest = dir.join(format!("itinerary-backup-{ts}.json"));
            std::fs::copy(db_file, &dest)?;
            Some(dest.display().to_string())
        }
        _ => None,
    };

    Ok(PublishResponse {
        output_path: output_path.display().to_string(),
        event_count: dated.len(),
        undated_skipped_count,
        updated_at,
        backup_path,
        pushed: false,
        push_message: None,
    })
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

    use super::*;
    use crate::models::{CheckInStatus, EventType};
    use chrono::TimeZone;

    #[test]
    fn encrypts_hides_plaintext_excludes_canceled_and_round_trips() {
        let ev = ItineraryEvent {
            id: "1".to_owned(),
            trip_id: "trip-paris".to_owned(),
            title: "Secret Hotel".to_owned(),
            start_time: Some(Utc.with_ymd_and_hms(2026, 10, 1, 15, 0, 0).unwrap()),
            end_time: Some(Utc.with_ymd_and_hms(2026, 10, 3, 11, 0, 0).unwrap()),
            timezone: "Europe/Paris".to_owned(),
            end_timezone: String::new(),
            location_name: "Hotel Lumiere".to_owned(),
            address: "123 Rue Secret, 75001 Paris".to_owned(),
            city: "Paris, France".to_owned(),
            provider: "Host: Claire".to_owned(),
            who: String::new(),
            booking_ref: "CONF998877".to_owned(),
            tracking_number: String::new(),
            tracking_url: "https://phish.example/steal".to_owned(),
            details: "Lockbox 9482 | SkyMiles: 9876543210".to_owned(),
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
        let mut canceled_ev = ev.clone();
        canceled_ev.id = "2".to_owned();
        canceled_ev.title = "Canceled Bus".to_owned();
        canceled_ev.status = EventStatus::Canceled;

        let sanitized = sanitize_event_for_publish(&ev);
        assert!(
            sanitized.booking_ref.is_empty(),
            "booking_ref must be stripped from public family snapshot"
        );
        assert!(
            sanitized.tracking_url.is_empty(),
            "untrusted tracking_url must be stripped from public family snapshot"
        );
        assert!(
            !sanitized.details.contains("9876543210"),
            "frequent flyer numbers must be stripped from public family snapshot"
        );
        assert!(sanitized.details.contains("Lockbox 9482"));

        let trips = vec![Trip {
            id: "trip-paris".to_owned(),
            name: "Paris Autumn".to_owned(),
            start_date: "2026-10-01".to_owned(),
            end_date: "2026-10-05".to_owned(),
            notes: "Reach me on WhatsApp".to_owned(),
            ai_context: "Private AI planning context".to_owned(),
            share_token: String::new(),
            share_hide_private_notes: true,
            parent_trip_id: String::new(),
        }];

        let out_path = std::env::temp_dir().join(format!(
            "itinerary_publish_test_{}.json",
            uuid::Uuid::new_v4()
        ));
        let res = publish_encrypted_snapshot(
            &[ev, canceled_ev],
            &trips,
            "Emergency contact: Mom +1-555-0100",
            &out_path,
            "family-pass-2026",
            "Zach",
            None,
            None,
        )
        .unwrap();
        assert_eq!(res.event_count, 1, "canceled event must be excluded");

        let serialized = std::fs::read_to_string(&out_path).unwrap();
        let _ = std::fs::remove_file(&out_path);

        // Plaintext PII must NOT appear in the encrypted blob.
        assert!(!serialized.contains("CONF998877"));
        assert!(!serialized.contains("Rue Secret"));
        assert!(!serialized.contains("Lockbox 9482"));

        let env: EncryptedEnvelope = serde_json::from_str(&serialized).unwrap();
        // Correct passphrase decrypts cleanly — and booking_ref + frequent flyer # remain stripped.
        let decoded = decrypt_envelope(&env, "family-pass-2026").unwrap();
        assert_eq!(decoded.events.len(), 1);
        assert_eq!(decoded.trips.len(), 1);
        assert_eq!(decoded.trips[0].name, "Paris Autumn");
        assert!(
            decoded.trips[0].ai_context.is_empty(),
            "private AI planning context must never be published to family viewer"
        );
        assert!(decoded.events[0].booking_ref.is_empty());
        assert_eq!(decoded.events[0].title, "Secret Hotel");
        assert!(!decoded.events[0].details.contains("9876543210"));

        // Wrong passphrase fails.
        assert!(decrypt_envelope(&env, "wrong-pass").is_err());
    }

    #[test]
    fn sanitize_and_publish_strip_passes_share_tokens_and_reject_weak_passphrases() {
        use crate::models::TicketPass;

        let mut ev = ItineraryEvent {
            id: "flt-pass".to_owned(),
            trip_id: "trip-eu".to_owned(),
            title: "Flight JFK -> FCO".to_owned(),
            start_time: Some(Utc.with_ymd_and_hms(2026, 12, 29, 22, 0, 0).unwrap()),
            end_time: Some(Utc.with_ymd_and_hms(2026, 12, 30, 6, 0, 0).unwrap()),
            timezone: "America/New_York".to_owned(),
            end_timezone: "Europe/Rome".to_owned(),
            location_name: "JFK Airport".to_owned(),
            address: String::new(),
            city: "Rome, Italy".to_owned(),
            provider: "ITA Airways".to_owned(),
            who: String::new(),
            booking_ref: "PNR777".to_owned(),
            tracking_number: "AZ 609".to_owned(),
            tracking_url: "https://flightaware.com/live/flight/AZ609".to_owned(),
            details: "Seat 14A".to_owned(),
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
            postcard_caption: "Passport # P12345678".to_owned(),
            postcard_taken_at: None,
            original_start_time: None,
            original_end_time: None,
            passes: vec![TicketPass {
                id: "pass-1".to_owned(),
                label: "JFK -> FCO Boarding Pass".to_owned(),
                barcode_format: "aztec".to_owned(),
                barcode_data: "M1ERNST/ZACH          EPNR777 JFKFCOAZ 0609 363Y014A0001 100"
                    .to_owned(),
                image_token: "a".repeat(48),
                image_ext: "png".to_owned(),
                carrier: "AZ".to_owned(),
                flight_or_route: "AZ 609".to_owned(),
                origin: "JFK".to_owned(),
                destination: "FCO".to_owned(),
                seat: "14A".to_owned(),
                gate: "B22".to_owned(),
                boarding_group: "2".to_owned(),
                pnr: "PNR777".to_owned(),
                added_at: Utc.with_ymd_and_hms(2026, 12, 29, 10, 0, 0).unwrap(),
            }],
        };

        let clean = sanitize_event_for_publish(&ev);
        assert!(
            clean.passes.is_empty(),
            "private boarding passes must NEVER be published"
        );
        assert!(clean.booking_ref.is_empty());
        assert!(!clean.postcard_caption.contains("P12345678"));
        assert_eq!(
            clean.tracking_url,
            "https://flightaware.com/live/flight/AZ609"
        );

        // Undated event is skipped and counted.
        let mut undated = ev.clone();
        undated.id = "undated-1".to_owned();
        undated.start_time = None;
        ev.passes.clear();

        let trip = Trip {
            id: "trip-eu".to_owned(),
            name: "Europe".to_owned(),
            start_date: "2026-12-29".to_owned(),
            end_date: "2027-01-15".to_owned(),
            notes: "api_key:AIzaSySecretKey123456789012345".to_owned(),
            ai_context: "Do not leak".to_owned(),
            share_token: "a".repeat(64),
            share_hide_private_notes: false,
            parent_trip_id: String::new(),
        };

        let out_path = std::env::temp_dir().join(format!(
            "itinerary_publish_sec_{}.json",
            uuid::Uuid::new_v4()
        ));
        // Short passphrase (< 6 chars) must be rejected.
        assert!(publish_encrypted_snapshot(
            std::slice::from_ref(&ev),
            std::slice::from_ref(&trip),
            "",
            &out_path,
            "12345",
            "Zach",
            None,
            None
        )
        .is_err());

        let res = publish_encrypted_snapshot(
            &[ev, undated],
            &[trip],
            "",
            &out_path,
            "strong-passphrase",
            "Zach",
            None,
            None,
        )
        .unwrap();
        assert_eq!(res.event_count, 1);
        assert_eq!(res.undated_skipped_count, 1);

        let serialized = std::fs::read_to_string(&out_path).unwrap();
        let _ = std::fs::remove_file(&out_path);
        let env: EncryptedEnvelope = serde_json::from_str(&serialized).unwrap();
        let decoded = decrypt_envelope(&env, "strong-passphrase").unwrap();
        assert!(
            decoded.trips[0].share_token.is_empty(),
            "share_token must never leak into family snapshot"
        );
        assert!(!decoded.trips[0]
            .notes
            .contains("AIzaSySecretKey123456789012345"));
    }
}
