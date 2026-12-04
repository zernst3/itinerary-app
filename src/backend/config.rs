//! Centralized runtime configuration loaded from environment variables with
//! sensible defaults so operational thresholds are never hardcoded inline.

use std::env;

/// Tunable operational settings for AI context lookback, email clarification
/// threads, auth OTPs, webhook limits, and traveler check-in reminders.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AppConfig {
    /// How many days back past events/trips remain visible in Gemini's prompt
    /// context (`AI_CONTEXT_LOOKBACK_DAYS`, default `180` ≈ 6 months).
    /// Set to `0` to include all historical trips and events.
    pub ai_context_lookback_days: i64,
    /// Maximum prior chat turns sent to Gemini (`AI_CHAT_HISTORY_LIMIT`, default `6`).
    pub ai_chat_history_limit: usize,
    /// Hours before a `"Needs Review"` email thread expires
    /// (`EMAIL_THREAD_TTL_HOURS`, default `72`).
    pub email_thread_ttl_hours: i64,
    /// Maximum active email threads persisted (`EMAIL_THREAD_MAX_ACTIVE`, default `50`).
    pub email_thread_max_active: usize,
    /// Maximum Q&A messages stored per email thread (`EMAIL_THREAD_MAX_HISTORY`, default `12`).
    pub email_thread_max_history: usize,
    /// Maximum processed inbound email Message-IDs retained for duplicate
    /// suppression (`EMAIL_DEDUP_MAX_IDS`, default `200`).
    pub email_dedup_max_ids: usize,
    /// Maximum inbound webhook payload size in bytes (`EMAIL_INGEST_MAX_BODY_MB`, default `10` MiB).
    pub email_ingest_max_body_bytes: usize,
    /// Admin OTP login code validity in seconds (`OTP_TTL_SECS`, default `600`).
    pub otp_ttl_secs: u64,
    /// Check-in arrival reminder cadence in minutes (`CHECKIN_ARRIVAL_INTERVAL_MINS`, default `15`).
    pub checkin_arrival_interval_mins: i64,
    /// Check-in indefinite-delay cadence in minutes (`CHECKIN_DELAY_INTERVAL_MINS`, default `30`).
    pub checkin_delay_interval_mins: i64,
    /// Maximum check-in pings per phase (`CHECKIN_MAX_REMINDERS`, default `8`).
    pub checkin_max_reminders: u32,
    /// Hours after trigger during which check-in pings fire (`CHECKIN_WINDOW_HOURS`, default `6`).
    pub checkin_window_hours: i64,
    /// Retries per Gemini model on transient 429/5xx errors (`GEMINI_MAX_RETRIES`, default `2`).
    pub gemini_max_retries: usize,
    /// Base backoff delay in seconds between Gemini retries (`GEMINI_RETRY_BASE_SECS`, default `2`).
    pub gemini_retry_base_secs: u64,
    /// Per-attempt HTTP timeout in seconds for Gemini calls (`GEMINI_TIMEOUT_SECS`, default `60`).
    pub gemini_timeout_secs: u64,
}

impl Default for AppConfig {
    fn default() -> Self {
        Self {
            ai_context_lookback_days: 180,
            ai_chat_history_limit: 6,
            email_thread_ttl_hours: 72,
            email_thread_max_active: 50,
            email_thread_max_history: 12,
            email_dedup_max_ids: 200,
            email_ingest_max_body_bytes: 10 * 1024 * 1024,
            otp_ttl_secs: 600,
            checkin_arrival_interval_mins: 15,
            checkin_delay_interval_mins: 30,
            checkin_max_reminders: 8,
            checkin_window_hours: 6,
            gemini_max_retries: 2,
            gemini_retry_base_secs: 2,
            gemini_timeout_secs: 60,
        }
    }
}

fn parse_env_i64(key: &str, default: i64, min: i64) -> i64 {
    env::var(key)
        .ok()
        .and_then(|v| v.trim().parse::<i64>().ok())
        .filter(|&v| v >= min)
        .unwrap_or(default)
}

fn parse_env_usize(key: &str, default: usize, min: usize) -> usize {
    env::var(key)
        .ok()
        .and_then(|v| v.trim().parse::<usize>().ok())
        .filter(|&v| v >= min)
        .unwrap_or(default)
}

fn parse_env_u64(key: &str, default: u64, min: u64) -> u64 {
    env::var(key)
        .ok()
        .and_then(|v| v.trim().parse::<u64>().ok())
        .filter(|&v| v >= min)
        .unwrap_or(default)
}

fn parse_env_u32(key: &str, default: u32, min: u32) -> u32 {
    env::var(key)
        .ok()
        .and_then(|v| v.trim().parse::<u32>().ok())
        .filter(|&v| v >= min)
        .unwrap_or(default)
}

impl AppConfig {
    /// Load configuration from environment variables, falling back to safe defaults.
    #[must_use]
    pub fn from_env() -> Self {
        let defaults = Self::default();
        let max_body_mb = parse_env_usize("EMAIL_INGEST_MAX_BODY_MB", 10, 1);
        Self {
            ai_context_lookback_days: parse_env_i64(
                "AI_CONTEXT_LOOKBACK_DAYS",
                defaults.ai_context_lookback_days,
                0,
            ),
            ai_chat_history_limit: parse_env_usize(
                "AI_CHAT_HISTORY_LIMIT",
                defaults.ai_chat_history_limit,
                1,
            ),
            email_thread_ttl_hours: parse_env_i64(
                "EMAIL_THREAD_TTL_HOURS",
                defaults.email_thread_ttl_hours,
                1,
            ),
            email_thread_max_active: parse_env_usize(
                "EMAIL_THREAD_MAX_ACTIVE",
                defaults.email_thread_max_active,
                1,
            ),
            email_thread_max_history: parse_env_usize(
                "EMAIL_THREAD_MAX_HISTORY",
                defaults.email_thread_max_history,
                2,
            ),
            email_dedup_max_ids: parse_env_usize(
                "EMAIL_DEDUP_MAX_IDS",
                defaults.email_dedup_max_ids,
                10,
            ),
            email_ingest_max_body_bytes: max_body_mb.saturating_mul(1024 * 1024),
            otp_ttl_secs: parse_env_u64("OTP_TTL_SECS", defaults.otp_ttl_secs, 60),
            checkin_arrival_interval_mins: parse_env_i64(
                "CHECKIN_ARRIVAL_INTERVAL_MINS",
                defaults.checkin_arrival_interval_mins,
                1,
            ),
            checkin_delay_interval_mins: parse_env_i64(
                "CHECKIN_DELAY_INTERVAL_MINS",
                defaults.checkin_delay_interval_mins,
                1,
            ),
            checkin_max_reminders: parse_env_u32(
                "CHECKIN_MAX_REMINDERS",
                defaults.checkin_max_reminders,
                1,
            ),
            checkin_window_hours: parse_env_i64(
                "CHECKIN_WINDOW_HOURS",
                defaults.checkin_window_hours,
                1,
            ),
            gemini_max_retries: parse_env_usize(
                "GEMINI_MAX_RETRIES",
                defaults.gemini_max_retries,
                0,
            ),
            gemini_retry_base_secs: parse_env_u64(
                "GEMINI_RETRY_BASE_SECS",
                defaults.gemini_retry_base_secs,
                1,
            ),
            gemini_timeout_secs: parse_env_u64(
                "GEMINI_TIMEOUT_SECS",
                defaults.gemini_timeout_secs,
                5,
            ),
        }
    }

    /// Ordered fallback Gemini models from `GEMINI_FALLBACK_MODELS`
    /// (comma-separated; defaults to `["gemini-3.1-flash-lite"]`; set to
    /// `"none"` to disable fallback models).
    #[must_use]
    pub fn gemini_fallback_models() -> Vec<String> {
        match env::var("GEMINI_FALLBACK_MODELS") {
            Ok(raw) => {
                let trimmed = raw.trim();
                if trimmed.is_empty() || trimmed.eq_ignore_ascii_case("none") {
                    Vec::new()
                } else {
                    trimmed
                        .split(',')
                        .map(|s| s.trim().to_owned())
                        .filter(|s| !s.is_empty())
                        .collect()
                }
            }
            Err(_) => vec!["gemini-3.1-flash-lite".to_owned()],
        }
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

    use super::*;

    #[test]
    fn defaults_match_expected_operational_baseline() {
        let cfg = AppConfig::default();
        assert_eq!(cfg.ai_context_lookback_days, 180);
        assert_eq!(cfg.ai_chat_history_limit, 6);
        assert_eq!(cfg.email_thread_ttl_hours, 72);
        assert_eq!(cfg.email_thread_max_active, 50);
        assert_eq!(cfg.email_thread_max_history, 12);
        assert_eq!(cfg.email_ingest_max_body_bytes, 10 * 1024 * 1024);
        assert_eq!(cfg.otp_ttl_secs, 600);
        assert_eq!(cfg.checkin_arrival_interval_mins, 15);
        assert_eq!(cfg.checkin_delay_interval_mins, 30);
        assert_eq!(cfg.checkin_max_reminders, 8);
        assert_eq!(cfg.checkin_window_hours, 6);
    }
}
