#[cfg(not(target_arch = "wasm32"))]
pub mod auth_service {
    use crate::backend::config::AppConfig;
    use crate::models::UserSession;
    use base64::Engine as _;
    use hmac::{Hmac, Mac};
    use rand::Rng;
    use sha2::Sha256;
    use std::collections::HashMap;
    use std::sync::{LazyLock, Mutex};
    use std::time::{Duration, Instant};

    type HmacSha256 = Hmac<Sha256>;

    const DEV_FALLBACK_SECRET: &str = "itinerary-local-dev-only-secret";
    const MAX_OTP_ATTEMPTS: u8 = 5;

    struct OtpEntry {
        code: String,
        expiry: Instant,
        attempts: u8,
    }

    static OTP_STORE: LazyLock<Mutex<HashMap<String, OtpEntry>>> =
        LazyLock::new(|| Mutex::new(HashMap::new()));

    fn ct_eq_bytes(a: &[u8], b: &[u8]) -> bool {
        if a.len() != b.len() {
            return false;
        }
        let mut diff = 0u8;
        for (x, y) in a.iter().zip(b.iter()) {
            diff |= x ^ y;
        }
        diff == 0
    }

    /// True when running in local-only dev mode (`LOCAL_DEV=true`, default true
    /// when unset so running locally with zero config works seamlessly).
    #[must_use]
    pub fn is_local_dev() -> bool {
        std::env::var("LOCAL_DEV")
            .map(|v| v.trim().eq_ignore_ascii_case("true"))
            .unwrap_or(true)
    }

    fn jwt_secret() -> anyhow::Result<Vec<u8>> {
        if let Ok(secret) = std::env::var("JWT_SECRET") {
            let trimmed = secret.trim();
            if !trimmed.is_empty() {
                return Ok(trimmed.as_bytes().to_vec());
            }
        }
        if is_local_dev() {
            tracing::warn!(
                "JWT_SECRET not set; using local-dev fallback secret (set JWT_SECRET before any deployment)"
            );
            Ok(DEV_FALLBACK_SECRET.as_bytes().to_vec())
        } else {
            Err(anyhow::anyhow!(
                "JWT_SECRET environment variable must be set when LOCAL_DEV=false"
            ))
        }
    }

    pub fn generate_otp(email: &str) -> String {
        let mut rng = rand::thread_rng();
        let code: u32 = rng.gen_range(100_000..=999_999);
        let code_str = code.to_string();

        if let Ok(mut store) = OTP_STORE.lock() {
            let ttl_secs = AppConfig::from_env().otp_ttl_secs;
            let expiry = Instant::now() + Duration::from_secs(ttl_secs);
            store.insert(
                email.trim().to_lowercase(),
                OtpEntry {
                    code: code_str.clone(),
                    expiry,
                    attempts: 0,
                },
            );
        }

        code_str
    }

    pub fn verify_otp(email: &str, input_code: &str) -> bool {
        let Ok(mut store) = OTP_STORE.lock() else {
            return false;
        };
        let email_key = email.trim().to_lowercase();
        let trimmed_input = input_code.trim();

        let Some(entry) = store.get_mut(&email_key) else {
            return false;
        };
        if Instant::now() >= entry.expiry {
            store.remove(&email_key);
            return false;
        }
        if ct_eq_bytes(entry.code.as_bytes(), trimmed_input.as_bytes()) {
            store.remove(&email_key);
            return true;
        }
        entry.attempts = entry.attempts.saturating_add(1);
        if entry.attempts >= MAX_OTP_ATTEMPTS {
            store.remove(&email_key);
        }
        false
    }

    #[derive(Debug, Clone, Default)]
    pub struct MailgunReplyOptions {
        pub reply_to: Option<String>,
        pub in_reply_to: Option<String>,
        pub references: Option<String>,
        pub message_id: Option<String>,
    }

    pub async fn send_mailgun_text_email(
        to: &str,
        subject: &str,
        text_body: &str,
    ) -> anyhow::Result<()> {
        send_mailgun_threaded_email(to, subject, text_body, &MailgunReplyOptions::default()).await
    }

    pub async fn send_mailgun_threaded_email(
        to: &str,
        subject: &str,
        text_body: &str,
        opts: &MailgunReplyOptions,
    ) -> anyhow::Result<()> {
        let mailgun_key = std::env::var("MAILGUN_API_KEY")
            .ok()
            .map(|s| s.trim().to_owned())
            .filter(|s| !s.is_empty());
        let mailgun_domain = std::env::var("MAILGUN_DOMAIN")
            .ok()
            .map(|s| s.trim().to_owned())
            .filter(|s| !s.is_empty());

        let (Some(key), Some(domain)) = (mailgun_key, mailgun_domain) else {
            tracing::info!("[MAILGUN UNCONFIGURED] Would email {to} | {subject}: {text_body}");
            return Ok(());
        };

        let base_url = std::env::var("MAILGUN_BASE_URL")
            .ok()
            .map(|s| s.trim().trim_end_matches('/').to_owned())
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| "https://api.mailgun.net/v3".to_owned());

        let client = reqwest::Client::builder()
            .timeout(Duration::from_secs(20))
            .build()?;

        let mut form: Vec<(&str, String)> = vec![
            ("from", format!("Itinerary App <noreply@{domain}>")),
            ("to", to.to_owned()),
            ("subject", subject.to_owned()),
            ("text", text_body.to_owned()),
        ];
        if let Some(reply_to) = opts.reply_to.as_deref().filter(|s| !s.trim().is_empty()) {
            form.push(("h:Reply-To", reply_to.trim().to_owned()));
        }
        if let Some(in_reply_to) = opts.in_reply_to.as_deref().filter(|s| !s.trim().is_empty()) {
            form.push(("h:In-Reply-To", in_reply_to.trim().to_owned()));
        }
        if let Some(references) = opts.references.as_deref().filter(|s| !s.trim().is_empty()) {
            form.push(("h:References", references.trim().to_owned()));
        }
        if let Some(message_id) = opts.message_id.as_deref().filter(|s| !s.trim().is_empty()) {
            form.push(("h:Message-Id", message_id.trim().to_owned()));
        }

        let response = client
            .post(format!("{base_url}/{domain}/messages"))
            .basic_auth("api", Some(&key))
            .form(&form)
            .send()
            .await?;

        if !response.status().is_success() {
            let status = response.status();
            let err = response.text().await.unwrap_or_default();
            tracing::error!("Mailgun API error HTTP {status}: {err}");
            return Err(anyhow::anyhow!(
                "Failed to send email via Mailgun (HTTP {status})"
            ));
        }

        Ok(())
    }

    pub async fn send_otp_email(email: &str, code: &str) -> anyhow::Result<()> {
        if is_local_dev() {
            tracing::info!("[LOCAL DEV] OTP code for {email}: {code}");
            return Ok(());
        }
        send_mailgun_text_email(
            email,
            "Your Itinerary Access Code",
            &format!("Your one-time login code is: {code}\nThis code expires in 10 minutes."),
        )
        .await
    }

    pub fn generate_jwt(email: &str, role: &str) -> anyhow::Result<String> {
        let secret = jwt_secret()?;
        let exp_ts = chrono::Utc::now()
            .checked_add_signed(chrono::Duration::days(365))
            .ok_or_else(|| anyhow::anyhow!("Date overflow"))?
            .timestamp();
        let exp = usize::try_from(exp_ts).map_err(|_| anyhow::anyhow!("Negative timestamp"))?;

        let claims = UserSession {
            email: email.trim().to_lowercase(),
            role: role.to_owned(),
            exp,
        };

        let b64 = base64::engine::general_purpose::URL_SAFE_NO_PAD;
        let payload = b64.encode(serde_json::to_vec(&claims)?);
        let mut mac =
            HmacSha256::new_from_slice(&secret).map_err(|_| anyhow::anyhow!("invalid HMAC key"))?;
        mac.update(payload.as_bytes());
        let sig = b64.encode(mac.finalize().into_bytes());
        Ok(format!("{payload}.{sig}"))
    }

    pub fn verify_jwt(token: &str) -> Option<UserSession> {
        let secret = jwt_secret().ok()?;
        let (payload, sig_b64) = token.split_once('.')?;
        let b64 = base64::engine::general_purpose::URL_SAFE_NO_PAD;
        let sig = b64.decode(sig_b64).ok()?;
        let mut mac = HmacSha256::new_from_slice(&secret).ok()?;
        mac.update(payload.as_bytes());
        mac.verify_slice(&sig).ok()?;
        let bytes = b64.decode(payload).ok()?;
        let session: UserSession = serde_json::from_slice(&bytes).ok()?;
        let now = usize::try_from(chrono::Utc::now().timestamp()).ok()?;
        (session.exp > now).then_some(session)
    }

    #[cfg(test)]
    mod tests {
        #![allow(clippy::unwrap_used, clippy::expect_used)]

        use super::*;

        #[test]
        fn otp_verifies_once_trims_whitespace_and_locks_out_after_failed_attempts() {
            let email = format!("otp-test-{}@example.com", uuid::Uuid::new_v4());
            let code = generate_otp(&email);
            assert_eq!(code.len(), 6);
            assert!(code.chars().all(|c| c.is_ascii_digit()));

            // Trimmed input & case-insensitive email succeed once.
            assert!(verify_otp(&email.to_uppercase(), &format!(" {code} ")));
            // Replay of the same OTP is rejected.
            assert!(!verify_otp(&email, &code));

            // Brute-force lockout: 5 wrong guesses invalidate the active OTP.
            let email2 = format!("otp-lockout-{}@example.com", uuid::Uuid::new_v4());
            let code2 = generate_otp(&email2);
            let wrong = if code2 == "000000" {
                "111111"
            } else {
                "000000"
            };
            for _ in 0..MAX_OTP_ATTEMPTS {
                assert!(!verify_otp(&email2, wrong));
            }
            assert!(
                !verify_otp(&email2, &code2),
                "OTP must be invalidated after MAX_OTP_ATTEMPTS failed guesses"
            );
        }

        #[test]
        fn jwt_round_trips_and_rejects_tampered_or_expired_tokens() {
            let token = generate_jwt("  Zach@Example.COM ", "admin").unwrap();
            let session = verify_jwt(&token).expect("fresh token must verify");
            assert_eq!(session.email, "zach@example.com");
            assert_eq!(session.role, "admin");

            // Tampered signature rejected.
            let (payload, sig) = token.split_once('.').unwrap();
            let bad_sig = format!("{sig}A");
            assert!(verify_jwt(&format!("{payload}.{bad_sig}")).is_none());

            // Tampered payload rejected.
            let b64 = base64::engine::general_purpose::URL_SAFE_NO_PAD;
            let forged_claims = UserSession {
                email: "attacker@example.com".to_owned(),
                role: "admin".to_owned(),
                exp: session.exp,
            };
            let forged_payload = b64.encode(serde_json::to_vec(&forged_claims).unwrap());
            assert!(verify_jwt(&format!("{forged_payload}.{sig}")).is_none());

            // Malformed token rejected.
            assert!(verify_jwt("not-a-jwt").is_none());
            assert!(verify_jwt("").is_none());

            // Expired token signed with the real secret is still rejected.
            let secret = jwt_secret().unwrap();
            let expired_claims = UserSession {
                email: "zach@example.com".to_owned(),
                role: "admin".to_owned(),
                exp: 1_000_000, // 1970
            };
            let exp_payload = b64.encode(serde_json::to_vec(&expired_claims).unwrap());
            let mut mac = HmacSha256::new_from_slice(&secret).unwrap();
            mac.update(exp_payload.as_bytes());
            let exp_sig = b64.encode(mac.finalize().into_bytes());
            assert!(verify_jwt(&format!("{exp_payload}.{exp_sig}")).is_none());
        }
    }
}
