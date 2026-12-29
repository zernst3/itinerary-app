//! Mechanical PII & credential scrubber run BEFORE any text leaves this
//! machine to Gemini (`ai_client::parse_text_to_events`) and as defense-in-depth
//! before encrypting the family-facing snapshot (`publish_encrypted_snapshot`).
//!
//! Redacts payment cards, bank/routing numbers, frequent-flyer / loyalty /
//! passport / KTN / redress numbers, SSNs, passwords, and API keys/tokens while
//! preserving ISO dates (`2026-12-29`), flight/train/bus numbers (`DL 412`),
//! 5-digit ZIP codes, 6-character booking refs (`ABC123`), and international
//! phone numbers (`+351 912 345 678`).

use chrono::NaiveDate;

/// Scrub sensitive secrets, payment details, and frequent-flyer/ID numbers from
/// raw travel text before sending to an external LLM or publishing.
#[must_use]
pub fn strip_sensitive_travel_pii(text: &str) -> String {
    text.lines()
        .map(scrub_line)
        .collect::<Vec<String>>()
        .join("\n")
}

fn scrub_line(line: &str) -> String {
    let tokens: Vec<&str> = line.split_whitespace().collect();
    if tokens.is_empty() {
        return line.to_owned();
    }

    let mut out: Vec<String> = Vec::with_capacity(tokens.len());
    let mut i = 0usize;

    while i < tokens.len() {
        let tok = tokens[i];
        let lower = trim_punct(tok).to_ascii_lowercase();

        // Two-word sensitive labels followed by a value:
        // "frequent flyer 987654321", "known traveler 987654321",
        // "card ending 4321", "account number 12345678", "api key AIza..."
        if i + 2 < tokens.len() {
            let next_lower = trim_punct(tokens[i + 1]).to_ascii_lowercase();
            let two_word_label = matches!(
                (lower.as_str(), next_lower.as_str()),
                ("frequent", "flyer" | "flier")
                    | ("known", "traveler" | "traveller")
                    | ("tsa", "pre" | "precheck")
                    | ("api", "key" | "token")
                    | ("access", "token")
                    | ("credit", "card")
                    | ("debit", "card")
                    | ("card", "ending" | "number" | "no")
                    | ("account", "number" | "no" | "ending")
                    | ("acct", "number" | "no" | "ending")
                    | ("routing", "number" | "no")
                    | ("passport", "number" | "no")
                    | ("redress", "number" | "no")
                    | ("loyalty", "number" | "no" | "id")
                    | ("member", "number" | "no" | "id")
                    | ("skymiles", "number" | "no" | "id")
                    | ("mileageplus", "number" | "no" | "id")
                    | ("aadvantage", "number" | "no" | "id")
                    | ("ending", "in")
            );
            if two_word_label {
                let mut skip = 2;
                // Handle optional filler word like "in" or "#" ("card ending in 4321", "frequent flyer # 123456")
                if i + 3 < tokens.len()
                    && matches!(
                        trim_punct(tokens[i + 2]).to_ascii_lowercase().as_str(),
                        "in" | "#" | "no" | "number" | "is" | ""
                    )
                {
                    skip = 3;
                }
                if i + skip < tokens.len() && looks_like_id_or_secret(tokens[i + skip]) {
                    out.push(tok.to_owned());
                    for k in 1..skip {
                        out.push(tokens[i + k].to_owned());
                    }
                    out.push("[REDACTED]".to_owned());
                    i += skip + 1;
                    continue;
                }
            }
        }

        // Single-word sensitive labels followed by a value:
        // "SkyMiles: 9876543210", "Password: mysecret", "KTN: 987654321", "CVV 123"
        if i + 1 < tokens.len() && is_single_word_sensitive_label(&lower) {
            let mut value_idx = i + 1;
            if value_idx + 1 < tokens.len()
                && matches!(
                    trim_punct(tokens[value_idx]).to_ascii_lowercase().as_str(),
                    "#" | "no" | "number" | "is" | ""
                )
            {
                value_idx += 1;
            }
            if is_always_secret_label(&lower) || looks_like_id_or_secret(tokens[value_idx]) {
                for item in &tokens[i..value_idx] {
                    out.push((*item).to_owned());
                }
                out.push("[REDACTED]".to_owned());
                i = value_idx + 1;
                continue;
            }
        }

        // Multi-token spaced 15-16 digit card numbers: "4532 1234 5678 9012" or "3782 822463 10005"
        if let Some(span) = spaced_card_span(&tokens[i..]) {
            out.push("[REDACTED]".to_owned());
            i += span;
            continue;
        }

        out.push(scrub_single_token(tok));
        i += 1;
    }

    out.join(" ")
}

fn is_single_word_sensitive_label(lower: &str) -> bool {
    matches!(
        lower,
        "password"
            | "passwd"
            | "passphrase"
            | "secret"
            | "apikey"
            | "api_key"
            | "token"
            | "bearer"
            | "cvv"
            | "cvc"
            | "ssn"
            | "skymiles"
            | "aadvantage"
            | "mileageplus"
            | "ffn"
            | "ktn"
            | "redress"
            | "passport"
            | "loyalty"
            | "routing"
            | "iban"
            | "acct"
            | "account"
    )
}

fn is_always_secret_label(lower: &str) -> bool {
    matches!(
        lower,
        "password" | "passwd" | "passphrase" | "secret" | "apikey" | "api_key" | "token" | "bearer"
    )
}

fn looks_like_id_or_secret(tok: &str) -> bool {
    let cleaned = trim_punct(tok);
    let digits = cleaned.chars().filter(char::is_ascii_digit).count();
    digits >= 3
        || cleaned.contains('*')
        || cleaned.to_ascii_lowercase().contains("xx")
        || cleaned.len() >= 16
}

fn spaced_card_span(slice: &[&str]) -> Option<usize> {
    // 4 groups of 4 digits: 4532 1234 5678 9012
    if slice.len() >= 4
        && slice[..4].iter().all(|t| {
            let s = trim_punct(t);
            s.len() == 4 && s.chars().all(|c| c.is_ascii_digit() || c == '*')
        })
    {
        return Some(4);
    }
    // Amex 4-6-5: 3782 822463 10005
    if slice.len() >= 3 {
        let a = trim_punct(slice[0]);
        let b = trim_punct(slice[1]);
        let c = trim_punct(slice[2]);
        if a.len() == 4
            && b.len() == 6
            && c.len() == 5
            && a.chars().all(|ch| ch.is_ascii_digit())
            && b.chars().all(|ch| ch.is_ascii_digit())
            && c.chars().all(|ch| ch.is_ascii_digit())
        {
            return Some(3);
        }
    }
    None
}

fn scrub_single_token(tok: &str) -> String {
    let stripped = trim_punct(tok);
    let lower = stripped.to_ascii_lowercase();

    // Known API key / token prefixes (Gemini, OpenAI, Anthropic, GitHub, Slack, AWS)
    if stripped.len() >= 20
        && (stripped.starts_with("AIza")
            || stripped.starts_with("sk-")
            || stripped.starts_with("ghp_")
            || stripped.starts_with("gho_")
            || stripped.starts_with("github_pat_")
            || stripped.starts_with("xoxb-")
            || stripped.starts_with("xoxp-")
            || stripped.starts_with("AKIA"))
    {
        return "[REDACTED]".to_owned();
    }

    // Glued key=value or label#digits (e.g. "password=abc", "skymiles#9876543210", "acct#123456")
    for prefix in [
        "password=",
        "password:",
        "passwd=",
        "passwd:",
        "passphrase=",
        "passphrase:",
        "api_key=",
        "api_key:",
        "apikey=",
        "apikey:",
        "token=",
        "token:",
        "secret=",
        "secret:",
    ] {
        if lower.starts_with(prefix) && stripped.len() > prefix.len() {
            return format!("{}[REDACTED]", &stripped[..prefix.len()]);
        }
    }
    for prefix in [
        "skymiles",
        "aadvantage",
        "mileageplus",
        "ffn",
        "ktn",
        "passport",
        "redress",
        "acct",
        "account",
        "card",
        "routing",
        "iban",
        "ssn",
    ] {
        if let Some(rest) = lower.strip_prefix(prefix) {
            let digits = rest.chars().filter(char::is_ascii_digit).count();
            if digits >= 4 {
                return "[REDACTED]".to_owned();
            }
        }
    }

    // Preserve international phone numbers (`+351-912-345-678`) and US/CA area-code
    // phones (`(212)555-0199`), while NEVER exempting parenthesized card numbers like `(4532-1234-5678-9012)`.
    if tok.starts_with('+') || is_parenthesized_area_phone(tok) {
        return tok.to_owned();
    }

    let digits_only: usize = stripped.chars().filter(char::is_ascii_digit).count();

    // Masked card/account suffixes: **4321, ****1234, XXXX1234, ...4321
    let trimmed_raw = tok.trim_matches(|c: char| matches!(c, ',' | ';' | '(' | ')' | '"' | '\''));
    if (trimmed_raw.contains("**")
        || trimmed_raw.to_ascii_lowercase().contains("xx")
        || trimmed_raw.starts_with("..."))
        && digits_only >= 3
    {
        return "[REDACTED]".to_owned();
    }

    // Dashed card/SSN/account/routing numbers (>= 8 digits, not a valid ISO date YYYY-MM-DD
    // and not a standard US 10-digit phone number XXX-XXX-XXXX).
    if digits_only >= 8
        && !is_iso_date(stripped)
        && !is_us_dashed_phone(stripped)
        && stripped
            .chars()
            .all(|c| c.is_ascii_digit() || matches!(c, '-' | '*' | 'x' | 'X'))
    {
        return "[REDACTED]".to_owned();
    }

    // Contiguous run of 8+ digits (frequent flyer numbers, bank accounts, PANs, KTN).
    // Preserves 5-digit ZIP codes, 4-digit years/flight numbers, and 6-char booking refs.
    if max_digit_run(stripped) >= 8 && !stripped.contains("://") {
        return "[REDACTED]".to_owned();
    }

    tok.to_owned()
}

fn trim_punct(tok: &str) -> &str {
    tok.trim_matches(|c: char| matches!(c, ',' | ';' | '.' | '(' | ')' | '#' | ':' | '"' | '\''))
}

fn max_digit_run(s: &str) -> usize {
    let mut best = 0usize;
    let mut cur = 0usize;
    for ch in s.chars() {
        if ch.is_ascii_digit() {
            cur += 1;
            best = best.max(cur);
        } else {
            cur = 0;
        }
    }
    best
}

fn is_iso_date(s: &str) -> bool {
    let b = s.as_bytes();
    if b.len() != 10 || b[4] != b'-' || b[7] != b'-' {
        return false;
    }
    let Ok(year) = s[0..4].parse::<i32>() else {
        return false;
    };
    let Ok(month) = s[5..7].parse::<u32>() else {
        return false;
    };
    let Ok(day) = s[8..10].parse::<u32>() else {
        return false;
    };
    (1900..=2199).contains(&year) && NaiveDate::from_ymd_opt(year, month, day).is_some()
}

/// Preserve standard `NNN-NNN-NNNN` US/CA phone numbers (e.g. host phone `212-555-0199`)
/// while still redacting `NNN-NN-NNNN` SSNs (3-2-4), `NNN-NNN-NNN` routing (3-3-3),
/// `NNNN-NNNN` accounts (4-4), and 16-digit dashed cards (4-4-4-4).
fn is_us_dashed_phone(s: &str) -> bool {
    let b = s.as_bytes();
    b.len() == 12
        && b[3] == b'-'
        && b[7] == b'-'
        && s[0..3].chars().all(|c| c.is_ascii_digit())
        && s[4..7].chars().all(|c| c.is_ascii_digit())
        && s[8..12].chars().all(|c| c.is_ascii_digit())
}

/// Match `(NNN)` or `(NNN)NNN-NNNN` phone tokens without ever matching `(4532-1234-5678-9012)`
/// or `(123)4567890123456`.
fn is_parenthesized_area_phone(tok: &str) -> bool {
    let b = tok.as_bytes();
    let digits = tok.chars().filter(char::is_ascii_digit).count();
    b.len() >= 5
        && b[0] == b'('
        && b[4] == b')'
        && tok[1..4].chars().all(|c| c.is_ascii_digit())
        && (digits == 3 || digits == 10)
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

    use super::*;

    #[test]
    fn redacts_frequent_flyer_cards_passwords_and_api_keys_while_keeping_travel_details() {
        let email = "\
Delta Confirmation H7K9LM — Flight DL 412 on 2026-12-29
SkyMiles: 9876543210 | Known Traveler: 123456789 | Passport # P98765432
Paid with Visa ending in 4321 (4532-1234-5678-9012) CVV: 882
Password: MySecretPassword! api_key=AIzaSyDummySecretKeyValue1234567890
Host phone: +39-06-555-0199 or 212-555-0199, ZIP 11430";

        let scrubbed = strip_sensitive_travel_pii(email);

        // Travel essentials preserved
        assert!(scrubbed.contains("H7K9LM"));
        assert!(scrubbed.contains("DL 412"));
        assert!(scrubbed.contains("2026-12-29"));
        assert!(scrubbed.contains("+39-06-555-0199"));
        assert!(scrubbed.contains("212-555-0199"));
        assert!(scrubbed.contains("11430"));

        // Sensitive PII redacted
        assert!(!scrubbed.contains("9876543210"));
        assert!(!scrubbed.contains("123456789"));
        assert!(!scrubbed.contains("P98765432"));
        assert!(!scrubbed.contains("4321"));
        assert!(!scrubbed.contains("4532-1234-5678-9012"));
        assert!(!scrubbed.contains("882"));
        assert!(!scrubbed.contains("MySecretPassword"));
        assert!(!scrubbed.contains("AIzaSyDummySecretKeyValue1234567890"));
    }

    #[test]
    fn redacts_glued_colon_secrets_spaced_amex_and_fake_parenthesized_cards() {
        let text = "\
secret:TopSecretValue token:eyJhbGciOiJIUzI1NiJ9 passphrase:my-family-key
Amex 3782 822463 10005 | Visa 4532 1234 5678 9012 | Masked ****9988
Fake phone-card (123)4567890123456 vs real phone (212)555-0199
SSN 123-45-6789 | GitHub ghp_1234567890abcdefghij123456";

        let scrubbed = strip_sensitive_travel_pii(text);
        assert!(!scrubbed.contains("TopSecretValue"));
        assert!(!scrubbed.contains("eyJhbGciOiJIUzI1NiJ9"));
        assert!(!scrubbed.contains("my-family-key"));
        assert!(!scrubbed.contains("822463"));
        assert!(!scrubbed.contains("5678"));
        assert!(!scrubbed.contains("9988"));
        assert!(!scrubbed.contains("4567890123456"));
        assert!(!scrubbed.contains("123-45-6789"));
        assert!(!scrubbed.contains("ghp_1234567890abcdefghij123456"));
        // Real US area-code phone is preserved.
        assert!(scrubbed.contains("(212)555-0199"));
    }
}
