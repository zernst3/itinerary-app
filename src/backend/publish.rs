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

use crate::models::{ItineraryEvent, PublishResponse};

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
    pub events: Vec<ItineraryEvent>,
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

/// Publish dated events to `docs/itinerary.enc.json` (encrypted with
/// `ITINERARY_VIEWER_PASSPHRASE`) and optionally copy `local_db.json` to
/// `BACKUP_DIR` (e.g. a Google Drive synced folder).
pub fn publish_encrypted_snapshot(
    events: &[ItineraryEvent],
    notes: &str,
    output_path: &Path,
    passphrase: &str,
    traveler_name: &str,
    backup_dir: Option<&Path>,
    local_db_path: Option<&Path>,
) -> anyhow::Result<PublishResponse> {
    let mut dated: Vec<ItineraryEvent> = events
        .iter()
        .filter(|e| e.start_time.is_some())
        .cloned()
        .collect();
    dated.sort_by_key(|e| e.start_time);
    let undated_skipped_count = events.len().saturating_sub(dated.len());

    let updated_at = Utc::now().to_rfc3339();
    let payload = PublishedPayload {
        traveler_name: traveler_name.to_owned(),
        updated_at: updated_at.clone(),
        notes: notes.trim().to_owned(),
        events: dated.clone(),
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
    use crate::models::EventType;
    use chrono::TimeZone;

    #[test]
    fn encrypts_hides_plaintext_and_round_trips_with_passphrase() {
        let ev = ItineraryEvent {
            id: "1".to_owned(),
            title: "Secret Hotel".to_owned(),
            start_time: Some(Utc.with_ymd_and_hms(2026, 10, 1, 15, 0, 0).unwrap()),
            end_time: Some(Utc.with_ymd_and_hms(2026, 10, 3, 11, 0, 0).unwrap()),
            timezone: "Europe/Paris".to_owned(),
            location_name: "Hotel Lumiere".to_owned(),
            address: "123 Rue Secret, 75001 Paris".to_owned(),
            city: "Paris, France".to_owned(),
            provider: "Host: Claire".to_owned(),
            who: String::new(),
            booking_ref: "CONF998877".to_owned(),
            tracking_number: String::new(),
            tracking_url: String::new(),
            details: "Lockbox 9482".to_owned(),
            event_type: EventType::Accommodation,
            source: "manual".to_owned(),
        };
        let payload = PublishedPayload {
            traveler_name: "Zach".to_owned(),
            updated_at: "2026-10-01T00:00:00Z".to_owned(),
            notes: "Emergency contact: Mom +1-555-0100".to_owned(),
            events: vec![ev],
        };

        let env = encrypt_payload(&payload, "family-pass-2026").unwrap();
        let serialized = serde_json::to_string(&env).unwrap();

        // Plaintext PII must NOT appear in the encrypted blob.
        assert!(!serialized.contains("CONF998877"));
        assert!(!serialized.contains("Rue Secret"));
        assert!(!serialized.contains("Lockbox 9482"));

        // Correct passphrase decrypts cleanly.
        let decoded = decrypt_envelope(&env, "family-pass-2026").unwrap();
        assert_eq!(decoded.events.len(), 1);
        assert_eq!(decoded.events[0].booking_ref, "CONF998877");

        // Wrong passphrase fails.
        assert!(decrypt_envelope(&env, "wrong-pass").is_err());
    }
}
