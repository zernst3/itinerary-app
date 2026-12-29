#[cfg(not(target_arch = "wasm32"))]
pub mod mailgun_webhook {
    use crate::backend::ai_client::{is_transient_ai_error, parse_chat_turn};
    use crate::backend::auth::auth_service::{
        is_local_dev, send_mailgun_threaded_email, MailgunReplyOptions,
    };
    use crate::backend::config::AppConfig;
    use crate::backend::database::server_db::{ItineraryDb, DEFAULT_TRIP_ID};
    use crate::backend::merge::{
        apply_incoming_events_with_policy, detect_policy_conflicts, IncomingEvent,
    };
    use crate::backend::publish::publish_encrypted_snapshot;
    use crate::models::{
        ChatMessage, EmailDraftThread, ItineraryEvent, PendingDraftItem, Trip, TripDecision,
    };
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
    #[derive(Debug, Clone)]
    struct MailgunAttachment {
        filename: String,
        content_type: String,
        bytes: Vec<u8>,
    }

    struct ExtractedMailgun {
        fields: Vec<(String, String)>,
        attachments: Vec<MailgunAttachment>,
    }

    async fn extract_mailgun_fields(
        req: Request,
        content_type: &str,
    ) -> Result<ExtractedMailgun, String> {
        let lower_ct = content_type.to_ascii_lowercase();
        if lower_ct.starts_with("multipart/form-data") {
            let mut multipart = Multipart::from_request(req, &())
                .await
                .map_err(|e| format!("multipart extraction failed: {e}"))?;
            let mut fields = Vec::new();
            let mut attachments = Vec::new();
            while let Ok(Some(field)) = multipart.next_field().await {
                let name = field.name().unwrap_or("").to_owned();
                if name.is_empty() {
                    continue;
                }
                let fname = field.file_name().unwrap_or("").to_owned();
                let f_ct = field.content_type().unwrap_or("").to_ascii_lowercase();
                let is_file = !fname.is_empty()
                    || name.starts_with("attachment-")
                    || f_ct.starts_with("image/")
                    || f_ct.contains("pdf")
                    || f_ct.contains("pkpass");
                if is_file {
                    if attachments.len() < 4 {
                        if let Ok(bytes) = field.bytes().await {
                            if !bytes.is_empty() && bytes.len() <= 6 * 1024 * 1024 {
                                attachments.push(MailgunAttachment {
                                    filename: if fname.is_empty() { name } else { fname },
                                    content_type: f_ct,
                                    bytes: bytes.to_vec(),
                                });
                            }
                        }
                    }
                } else if let Ok(text) = field.text().await {
                    fields.push((name, text));
                }
            }
            Ok(ExtractedMailgun {
                fields,
                attachments,
            })
        } else {
            let Form(fields) = Form::<Vec<(String, String)>>::from_request(req, &())
                .await
                .map_err(|e| format!("form extraction failed: {e}"))?;
            Ok(ExtractedMailgun {
                fields,
                attachments: Vec::new(),
            })
        }
    }

    /// Decode any boarding pass / QR / `.pkpass` / PDF attachments from an
    /// inbound Mailgun email and auto-attach them privately (admin-only) to the
    /// matching itinerary event (default-attach + notify; only reports ambiguity
    /// when genuinely unclear).
    async fn attach_email_pass_attachments(
        db: &Arc<dyn ItineraryDb>,
        attachments: &[MailgunAttachment],
        just_saved_event_ids: &[String],
    ) -> Vec<String> {
        use crate::backend::pass_vault::vault::{
            decode_barcode_from_image_bytes, enrich_from_bcbp, extract_pkpass, into_ticket_pass,
            match_pass_to_event, ExtractedPass, PassMatchResult,
        };
        use ring::rand::{SecureRandom, SystemRandom};

        if attachments.is_empty() {
            return Vec::new();
        }
        let mut notes = Vec::new();
        let pass_dir = db
            .local_file_path()
            .and_then(|p| p.parent().map(std::path::PathBuf::from))
            .unwrap_or_else(|| std::path::PathBuf::from("."))
            .join("passes");

        for att in attachments {
            let lower = att.filename.to_ascii_lowercase();
            let is_pkpass = lower.ends_with(".pkpass")
                || att.content_type.contains("pkpass")
                || (att.bytes.len() >= 4 && &att.bytes[0..4] == b"PK\x03\x04");
            let is_pdf = lower.ends_with(".pdf")
                || att.content_type.contains("pdf")
                || att.bytes.starts_with(b"%PDF");
            let is_image = lower.ends_with(".png")
                || lower.ends_with(".jpg")
                || lower.ends_with(".jpeg")
                || att.content_type.starts_with("image/");
            if !is_pkpass && !is_pdf && !is_image {
                continue;
            }

            let mut extracted = ExtractedPass::default();
            let mut image_token = String::new();
            let mut image_ext = String::new();

            if is_pkpass {
                match extract_pkpass(&att.bytes) {
                    Ok(pk) => extracted = pk,
                    Err(_) => continue,
                }
            } else {
                if is_image {
                    if let Some((fmt, text)) = decode_barcode_from_image_bytes(&att.bytes) {
                        extracted.barcode_format = fmt;
                        extracted.barcode_data = text;
                    } else {
                        // Skip decorative email logos / signatures that carry no barcode
                        continue;
                    }
                }
                let ext = if is_pdf {
                    "pdf"
                } else if lower.ends_with(".png")
                    || att.bytes.starts_with(&[0x89, b'P', b'N', b'G'])
                {
                    "png"
                } else {
                    "jpg"
                };
                let mut tok_bytes = [0u8; 24];
                let _ = SystemRandom::new().fill(&mut tok_bytes);
                let tok: String = tok_bytes.iter().map(|b| format!("{b:02x}")).collect();
                if tokio::fs::create_dir_all(&pass_dir).await.is_ok()
                    && tokio::fs::write(pass_dir.join(format!("{tok}.{ext}")), &att.bytes)
                        .await
                        .is_ok()
                {
                    image_token = tok;
                    image_ext = ext.to_owned();
                }
            }
            enrich_from_bcbp(&mut extracted);
            if extracted.label.is_empty() && !att.filename.trim().is_empty() {
                extracted.label = att.filename.trim().to_owned();
            }
            let ticket = into_ticket_pass(
                extracted.clone(),
                image_token,
                image_ext,
                chrono::Utc::now(),
            );
            let all_events = db.get_events().await.unwrap_or_default();
            let target_id = match match_pass_to_event(&extracted, &all_events) {
                PassMatchResult::Matched(id) => Some(id),
                PassMatchResult::Ambiguous(ids) => {
                    let names: Vec<String> = ids
                        .iter()
                        .filter_map(|id| all_events.iter().find(|e| e.id == *id))
                        .map(|e| format!("'{}'", e.title))
                        .collect();
                    notes.push(format!(
                        "🎫 Decoded pass ({}) from '{}' but multiple events matched ({}) — reply with which event to attach it to.",
                        ticket.label,
                        att.filename,
                        names.join(", ")
                    ));
                    None
                }
                PassMatchResult::None => {
                    if just_saved_event_ids.len() == 1 {
                        Some(just_saved_event_ids[0].clone())
                    } else {
                        None
                    }
                }
            };
            if let Some(ev_id) = target_id {
                if let Some(mut ev) = all_events.into_iter().find(|e| e.id == ev_id) {
                    let ev_title = ev.title.clone();
                    ev.passes.push(ticket.clone());
                    if db.save_event(ev).await.is_ok() {
                        notes.push(format!(
                            "🎫 Attached private pass ({}) to '{}' (admin-only — reply if you'd like it moved).",
                            ticket.label, ev_title
                        ));
                    }
                }
            }
        }
        notes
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

    /// Extract `[ref:XXXXXXXX]` thread token from an email subject.
    #[must_use]
    pub fn extract_thread_ref(subject: &str) -> Option<String> {
        let lower = subject.to_ascii_lowercase();
        let start = lower.find("[ref:")?;
        let after = &subject[start + 5..];
        let end = after.find(']')?;
        let token = after[..end].trim();
        if !token.is_empty()
            && token.len() <= 32
            && token
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
        {
            Some(token.to_lowercase())
        } else {
            None
        }
    }

    /// Strip repeated `Re:`, `Fwd:`, `Itinerary Needs Review`, and `[ref:...]`
    /// markers so threaded replies stay concise and readable.
    #[must_use]
    pub fn clean_base_subject(subject: &str) -> String {
        let mut s = subject.trim().to_owned();
        loop {
            let trimmed = s.trim();
            let lower = trimmed.to_ascii_lowercase();
            if lower.starts_with("re:") {
                s = trimmed[3..].trim().to_owned();
            } else if lower.starts_with("fwd:") {
                s = trimmed[4..].trim().to_owned();
            } else if lower.starts_with("fw:") {
                s = trimmed[3..].trim().to_owned();
            } else if lower.starts_with("itinerary needs review") {
                let rest = trimmed["itinerary needs review".len()..].trim();
                let rest = if let Some(after_bracket) = rest.strip_prefix("[ref:") {
                    after_bracket
                        .find(']')
                        .map_or(rest, |idx| after_bracket[idx + 1..].trim())
                } else {
                    rest
                };
                s = rest.strip_prefix(':').unwrap_or(rest).trim().to_owned();
            } else if lower.starts_with("itinerary updated") {
                let rest = trimmed["itinerary updated".len()..].trim();
                s = rest.strip_prefix(':').unwrap_or(rest).trim().to_owned();
            } else {
                break;
            }
        }
        // Remove any trailing `[ref:...]` if present.
        if let Some(start) = s.to_ascii_lowercase().find("[ref:") {
            if let Some(end_rel) = s[start..].find(']') {
                let mut combined = String::new();
                combined.push_str(s[..start].trim_end());
                let after = s[start + end_rel + 1..].trim_start();
                if !after.is_empty() {
                    if !combined.is_empty() {
                        combined.push(' ');
                    }
                    combined.push_str(after);
                }
                s = combined;
            }
        }
        if s.is_empty() {
            "Travel Update".to_owned()
        } else {
            s
        }
    }

    /// Extract all RFC 5322 `<...@...>` message IDs from `In-Reply-To` / `References`.
    #[must_use]
    pub fn extract_message_ids(raw: &str) -> Vec<String> {
        let mut ids = Vec::new();
        let mut rest = raw;
        while let Some(start) = rest.find('<') {
            let after = &rest[start..];
            if let Some(end) = after.find('>') {
                let id = after[..=end].trim();
                if id.len() > 2
                    && id.contains('@')
                    && !ids.iter().any(|x: &String| x.eq_ignore_ascii_case(id))
                {
                    ids.push(id.to_owned());
                }
                rest = &after[end + 1..];
            } else {
                break;
            }
        }
        ids
    }

    fn inbound_reply_address() -> Option<String> {
        if let Ok(explicit) = std::env::var("MAILGUN_INBOUND_EMAIL") {
            let trimmed = explicit.trim();
            if !trimmed.is_empty() {
                return Some(trimmed.to_owned());
            }
        }
        std::env::var("MAILGUN_DOMAIN")
            .ok()
            .map(|d| d.trim().to_owned())
            .filter(|d| !d.is_empty())
            .map(|d| format!("trips@{d}"))
    }

    fn build_reply_options(
        incoming_msg_id: &str,
        prior_msg_ids: &[String],
        our_msg_id: Option<String>,
    ) -> MailgunReplyOptions {
        let mut refs: Vec<String> = prior_msg_ids.to_vec();
        if !incoming_msg_id.is_empty()
            && !refs.iter().any(|r| r.eq_ignore_ascii_case(incoming_msg_id))
        {
            refs.push(incoming_msg_id.to_owned());
        }
        MailgunReplyOptions {
            reply_to: inbound_reply_address(),
            in_reply_to: if incoming_msg_id.is_empty() {
                None
            } else {
                Some(incoming_msg_id.to_owned())
            },
            references: if refs.is_empty() {
                None
            } else {
                Some(refs.join(" "))
            },
            message_id: our_msg_id,
        }
    }

    /// Strip trailing mobile email client signatures (e.g. `Get Outlook for
    /// Android`, `Sent from my iPhone`, or standard `--` separators) so short
    /// reply commands like `"yes"` or `"discard"` match cleanly from phones.
    fn strip_mobile_signature(reply: &str) -> String {
        let mut kept: Vec<&str> = Vec::new();
        for line in reply.lines() {
            let trimmed = line.trim();
            let lower = trimmed.to_ascii_lowercase();
            let is_sig = trimmed == "--"
                || trimmed == "---"
                || lower.starts_with("get outlook for ")
                || lower.starts_with("get [outlook for ")
                || lower.starts_with("sent from my ")
                || lower.starts_with("sent from mail for ")
                || lower.starts_with("sent from outlook")
                || lower.starts_with("sent via ");
            if is_sig {
                break;
            }
            kept.push(line);
        }
        kept.join("\n").trim().to_owned()
    }

    fn is_discard_command(reply: &str) -> bool {
        let cleaned = strip_mobile_signature(reply);
        let lower = cleaned
            .trim()
            .trim_end_matches(['.', '!'])
            .trim()
            .to_ascii_lowercase();
        matches!(
            lower.as_str(),
            "discard" | "cancel" | "cancel draft" | "nevermind" | "never mind" | "ignore" | "drop"
        )
    }

    /// True when the traveler replied concisely to accept Gemini's #1
    /// recommendation (e.g. `"yes"`, `"1"`, `"sounds good"`, `"save anyway"`).
    /// Intentionally does NOT match longer sentences with caveats so custom
    /// free-text replies always flow through Gemini.
    fn is_accept_top_recommendation(reply: &str) -> bool {
        let cleaned = strip_mobile_signature(reply);
        let lower = cleaned
            .trim()
            .trim_end_matches(['.', '!'])
            .trim()
            .to_ascii_lowercase();
        matches!(
            lower.as_str(),
            "yes"
                | "y"
                | "yep"
                | "yeah"
                | "yup"
                | "ok"
                | "okay"
                | "1"
                | "option 1"
                | "#1"
                | "sounds good"
                | "looks good"
                | "go ahead"
                | "confirm"
                | "do it"
                | "save anyway"
                | "override"
                | "yes save"
                | "save as is"
                | "save as-is"
                | "approve"
        )
    }

    /// Parse explicit `"new trip: <Name>"` / `"create trip: <Name>"` commands.
    fn extract_explicit_new_trip_command(reply: &str) -> Option<String> {
        let cleaned = strip_mobile_signature(reply);
        let trimmed = cleaned.trim();
        let lower = trimmed.to_ascii_lowercase();
        for prefix in ["new trip:", "create trip:", "create new trip:"] {
            if lower.starts_with(prefix) {
                let rest = trimmed[prefix.len()..].trim();
                // Keep only single-line explicit commands; multi-sentence text goes to Gemini.
                if !rest.is_empty() && !rest.contains('\n') && rest.len() <= 80 {
                    return Some(rest.to_owned());
                }
            }
        }
        None
    }

    fn slugify_trip_id(name: &str) -> String {
        let mut slug = String::new();
        let mut prev_dash = false;
        for ch in name.chars() {
            if ch.is_ascii_alphanumeric() {
                slug.push(ch.to_ascii_lowercase());
                prev_dash = false;
            } else if !prev_dash && !slug.is_empty() {
                slug.push('-');
                prev_dash = true;
            }
        }
        let slug = slug.trim_matches('-').to_owned();
        let short_suffix: String = uuid::Uuid::new_v4()
            .simple()
            .to_string()
            .chars()
            .take(6)
            .collect();
        if slug.is_empty() {
            format!("trip-{short_suffix}")
        } else {
            format!(
                "{}-{short_suffix}",
                slug.chars().take(28).collect::<String>()
            )
        }
    }

    struct ResolvedTrip {
        id: String,
        name: String,
        created_new: bool,
        renamed_from: Option<String>,
        context_saved: bool,
        dates_updated: bool,
        trips: Vec<Trip>,
    }

    impl ResolvedTrip {
        fn has_metadata_change(&self) -> bool {
            self.created_new
                || self.renamed_from.is_some()
                || self.context_saved
                || self.dates_updated
        }
    }

    /// Resolve a `TripDecision` against existing trips:
    /// - Creates a new `Trip` (or cleanly renames an empty default placeholder)
    ///   when `action == "create_new"`.
    /// - Applies explicit renames (`rename_to`), date-range updates, and private
    ///   `ai_context` updates to existing trips.
    async fn resolve_or_create_trip(
        db: &Arc<dyn ItineraryDb>,
        trips: &[Trip],
        existing_events: &[ItineraryEvent],
        decision: Option<&TripDecision>,
        fallback_trip_id: &str,
    ) -> ResolvedTrip {
        if let Some(td) = decision {
            if td.action == "create_new" && !td.trip_name.trim().is_empty() {
                let desired_name = if td.rename_to.trim().is_empty() {
                    td.trip_name.trim().to_owned()
                } else {
                    td.rename_to.trim().to_owned()
                };

                // Reuse existing trip if a trip with the same name already exists.
                if let Some(existing_match) = trips
                    .iter()
                    .find(|t| t.name.trim().eq_ignore_ascii_case(&desired_name))
                {
                    return apply_trip_metadata_updates(db, trips, existing_match, td).await;
                }

                // If the only trip in the DB is the blank default placeholder with
                // zero events, rename it cleanly instead of leaving an orphan tab.
                let is_only_empty_default = trips.len() == 1
                    && trips
                        .first()
                        .is_some_and(|t| t.id == DEFAULT_TRIP_ID && t.name == "Upcoming Trip")
                    && existing_events.is_empty();

                let new_trip = if is_only_empty_default {
                    let mut renamed = trips.first().cloned().unwrap_or_else(|| Trip {
                        id: DEFAULT_TRIP_ID.to_owned(),
                        name: desired_name.clone(),
                        start_date: String::new(),
                        end_date: String::new(),
                        notes: String::new(),
                        ai_context: String::new(),
                        share_token: String::new(),
                        share_hide_private_notes: true,
                        parent_trip_id: String::new(),
                    });
                    renamed.name = desired_name.clone();
                    if !td.start_date.trim().is_empty() {
                        renamed.start_date = td.start_date.trim().to_owned();
                    }
                    if !td.end_date.trim().is_empty() {
                        renamed.end_date = td.end_date.trim().to_owned();
                    }
                    if !td.ai_context_update.trim().is_empty() {
                        renamed.ai_context = td.ai_context_update.trim().to_owned();
                    }
                    renamed
                } else {
                    Trip {
                        id: slugify_trip_id(&desired_name),
                        name: desired_name.clone(),
                        start_date: td.start_date.trim().to_owned(),
                        end_date: td.end_date.trim().to_owned(),
                        notes: String::new(),
                        ai_context: td.ai_context_update.trim().to_owned(),
                        share_token: String::new(),
                        share_hide_private_notes: true,
                        parent_trip_id: resolve_parent_trip_id(
                            &td.parent_trip_name,
                            &Trip {
                                id: slugify_trip_id(&desired_name),
                                name: desired_name.clone(),
                                start_date: td.start_date.trim().to_owned(),
                                end_date: td.end_date.trim().to_owned(),
                                notes: String::new(),
                                ai_context: String::new(),
                                share_token: String::new(),
                                share_hide_private_notes: true,
                                parent_trip_id: String::new(),
                            },
                            trips,
                        )
                        .unwrap_or_default(),
                    }
                };

                if db.save_trip(new_trip.clone()).await.is_ok() {
                    let updated_trips = db.get_trips().await.unwrap_or_else(|_| {
                        let mut next = trips.to_vec();
                        next.retain(|t| t.id != new_trip.id);
                        next.push(new_trip.clone());
                        next
                    });
                    return ResolvedTrip {
                        id: new_trip.id,
                        name: new_trip.name,
                        created_new: true,
                        renamed_from: None,
                        context_saved: !new_trip.ai_context.is_empty(),
                        dates_updated: !new_trip.start_date.is_empty()
                            || !new_trip.end_date.is_empty(),
                        trips: updated_trips,
                    };
                }
            }

            // `action == "existing"` (or fallback): match by trip_id, then by trip_name, then fallback.
            let matched_existing = td
                .trip_id
                .as_deref()
                .and_then(|tid| trips.iter().find(|t| t.id == tid))
                .or_else(|| {
                    let tn = td.trip_name.trim();
                    if tn.is_empty() {
                        None
                    } else {
                        trips
                            .iter()
                            .find(|t| t.name.trim().eq_ignore_ascii_case(tn))
                    }
                })
                .or_else(|| trips.iter().find(|t| t.id == fallback_trip_id));

            if let Some(found) = matched_existing {
                return apply_trip_metadata_updates(db, trips, found, td).await;
            }
        }

        let fallback_name = trips
            .iter()
            .find(|t| t.id == fallback_trip_id)
            .map_or_else(|| "Upcoming Trip".to_owned(), |t| t.name.clone());
        ResolvedTrip {
            id: fallback_trip_id.to_owned(),
            name: fallback_name,
            created_new: false,
            renamed_from: None,
            context_saved: false,
            dates_updated: false,
            trips: trips.to_vec(),
        }
    }

    /// Match a traveler-stated parent trip name or ID against existing trips,
    /// enforcing date-overlap and cycle checks (`can_be_parent_trip`).
    fn resolve_parent_trip_id(parent_ref: &str, child: &Trip, trips: &[Trip]) -> Option<String> {
        let needle = parent_ref.trim();
        if needle.is_empty() {
            return None;
        }
        let found = trips
            .iter()
            .find(|t| t.id == needle || t.name.trim().eq_ignore_ascii_case(needle))
            .or_else(|| {
                let lower = needle.to_ascii_lowercase();
                trips
                    .iter()
                    .find(|t| t.name.to_ascii_lowercase().contains(&lower))
            })?;
        crate::models::can_be_parent_trip(found, child, trips).then(|| found.id.clone())
    }

    async fn apply_trip_metadata_updates(
        db: &Arc<dyn ItineraryDb>,
        trips: &[Trip],
        existing_trip: &Trip,
        td: &TripDecision,
    ) -> ResolvedTrip {
        let mut updated = existing_trip.clone();
        let mut renamed_from = None;
        let mut context_saved = false;
        let mut dates_updated = false;
        let mut parent_updated = false;

        let new_name = td.rename_to.trim();
        if !new_name.is_empty() && !new_name.eq_ignore_ascii_case(updated.name.trim()) {
            renamed_from = Some(updated.name.clone());
            updated.name = new_name.to_owned();
        }
        let new_start = td.start_date.trim();
        if !new_start.is_empty() && new_start != updated.start_date.trim() {
            updated.start_date = new_start.to_owned();
            dates_updated = true;
        }
        let new_end = td.end_date.trim();
        if !new_end.is_empty() && new_end != updated.end_date.trim() {
            updated.end_date = new_end.to_owned();
            dates_updated = true;
        }
        let new_ctx = td.ai_context_update.trim();
        if !new_ctx.is_empty() && new_ctx != updated.ai_context.trim() {
            updated.ai_context = new_ctx.to_owned();
            context_saved = true;
        }
        if let Some(pid) = resolve_parent_trip_id(&td.parent_trip_name, &updated, trips) {
            if pid != updated.parent_trip_id {
                updated.parent_trip_id = pid;
                parent_updated = true;
            }
        }

        let mut next_trips = trips.to_vec();
        if (renamed_from.is_some() || context_saved || dates_updated || parent_updated)
            && db.save_trip(updated.clone()).await.is_ok()
        {
            next_trips = db.get_trips().await.unwrap_or_else(|_| {
                next_trips.retain(|t| t.id != updated.id);
                next_trips.push(updated.clone());
                next_trips
            });
        }

        ResolvedTrip {
            id: updated.id,
            name: updated.name,
            created_new: false,
            renamed_from,
            context_saved,
            dates_updated,
            trips: next_trips,
        }
    }

    fn format_trip_recommendation_block(decision: Option<&TripDecision>) -> String {
        let Some(td) = decision else {
            return String::new();
        };
        if td.trip_name.trim().is_empty() {
            return String::new();
        }
        let mut block = String::new();
        let label = if td.action == "create_new" {
            format!("Create new trip \"{}\"", td.trip_name.trim())
        } else {
            format!("Add to existing trip \"{}\"", td.trip_name.trim())
        };
        block.push_str(&format!("\n\nMy #1 recommendation: {label}"));
        if !td.reason.trim().is_empty() {
            block.push_str(&format!("\n  Why: {}", td.reason.trim()));
        }
        if !td.alternatives.is_empty() {
            block.push_str("\nOther possibilities:");
            for alt in &td.alternatives {
                block.push_str(&format!("\n  - {alt}"));
            }
        }
        block
    }

    fn infer_trip_from_reply<'a>(reply: &str, trips: &'a [Trip]) -> Option<&'a Trip> {
        if trips.len() <= 1 {
            return None;
        }
        let lower = reply.to_ascii_lowercase();
        let matches: Vec<&Trip> = trips
            .iter()
            .filter(|t| {
                let name = t.name.trim().to_ascii_lowercase();
                name.len() >= 3 && lower.contains(&name)
            })
            .collect();
        if matches.len() == 1 {
            matches.first().copied()
        } else {
            None
        }
    }

    struct PublishReplyContext<'a> {
        existing: &'a [ItineraryEvent],
        resolved: &'a ResolvedTrip,
        clean_sender: &'a str,
        base_subject: &'a str,
        admin_url: &'a str,
        incoming_msg_id: &'a str,
        prior_msg_ids: &'a [String],
        active_thread_id: Option<&'a str>,
        allow_edit_cancel: bool,
        attachments: &'a [MailgunAttachment],
    }

    async fn publish_and_reply_updated(
        db: &Arc<dyn ItineraryDb>,
        incoming: Vec<IncomingEvent>,
        ctx: &PublishReplyContext<'_>,
    ) -> axum::response::Response {
        let report = apply_incoming_events_with_policy(
            ctx.existing,
            incoming,
            &ctx.resolved.id,
            ctx.allow_edit_cancel,
        );
        for event in &report.saved_events {
            if let Err(e) = db.save_event(event.clone()).await {
                tracing::error!("Failed to save parsed event: {e:?}");
                return (StatusCode::INTERNAL_SERVER_ERROR, "Database save error").into_response();
            }
        }

        // Mark this Message-Id processed so Mailgun retries can never re-run it.
        let _ = db.mark_email_processed(ctx.incoming_msg_id).await;

        let changed_anything =
            report.added > 0 || report.updated > 0 || ctx.resolved.has_metadata_change();

        // Auto-refresh encrypted snapshot whenever anything changed.
        if changed_anything {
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
                        &ctx.resolved.trips,
                        &notes_now,
                        &out_path,
                        passphrase.trim(),
                        &traveler,
                        None,
                        None,
                    );
                }
            }
        }

        // Notify trip-scoped family subscribers whenever an emailed update reports a real delay.
        if !report.delayed_events.is_empty() {
            let subs = db.get_push_subscriptions().await.unwrap_or_default();
            for delayed_ev in &report.delayed_events {
                let mut body = format!("{} has been delayed", delayed_ev.title);
                if !delayed_ev.status_note.trim().is_empty() {
                    body.push_str(&format!(" — {}", delayed_ev.status_note.trim()));
                } else if let Some(st) = delayed_ev.start_time {
                    let tz = delayed_ev
                        .timezone
                        .trim()
                        .parse::<chrono_tz::Tz>()
                        .unwrap_or(chrono_tz::America::New_York);
                    body.push_str(&format!(
                        " — new time {}",
                        st.with_timezone(&tz).format("%a, %b %-d, %-I:%M %p %Z")
                    ));
                }
                let notice = crate::models::PushNotice {
                    id: uuid::Uuid::new_v4().to_string(),
                    title: if delayed_ev.event_type == crate::models::EventType::Flight {
                        "Flight Delayed".to_owned()
                    } else {
                        "Schedule Delayed".to_owned()
                    },
                    body,
                    url: format!("/?event={}", delayed_ev.id),
                    tag: "itinerary-delay".to_owned(),
                    image: None,
                    created_at: chrono::Utc::now(),
                };
                let _ = db.set_latest_push_notice(notice).await;
                let targets: Vec<crate::models::PushSubscriptionRecord> = subs
                    .iter()
                    .filter(|s| {
                        s.role == crate::models::PushSubscriptionRole::Family
                            && crate::server::should_deliver_push(
                                s,
                                Some(delayed_ev.trip_id.as_str()),
                                &ctx.resolved.trips,
                            )
                    })
                    .cloned()
                    .collect();
                if !targets.is_empty() {
                    let (_, expired) = crate::backend::checkin_push::dispatch_web_pushes(
                        &targets,
                        "event:delayed_email",
                    )
                    .await;
                    for dead in expired {
                        let _ = db.remove_push_subscription(&dead).await;
                    }
                }
            }
        }

        let summary = if !changed_anything && report.duplicates_skipped > 0 {
            format!(
                "Duplicate detected — skipped {} event(s) already on trip \"{}\" (nothing changed).",
                report.duplicates_skipped, ctx.resolved.name
            )
        } else {
            let mut parts: Vec<String> = Vec::new();
            if ctx.resolved.created_new {
                parts.push(format!("Created new trip \"{}\"", ctx.resolved.name));
            } else if let Some(ref old_name) = ctx.resolved.renamed_from {
                parts.push(format!(
                    "Renamed trip from \"{old_name}\" to \"{}\"",
                    ctx.resolved.name
                ));
            } else {
                parts.push(format!("Trip \"{}\"", ctx.resolved.name));
            }
            if ctx.resolved.dates_updated {
                parts.push("updated trip dates".to_owned());
            }
            if ctx.resolved.context_saved {
                parts.push("saved private AI trip context".to_owned());
            }
            if report.added > 0 || report.updated > 0 || !ctx.resolved.has_metadata_change() {
                parts.push(format!(
                    "added {} event(s) and updated {} event(s)",
                    report.added, report.updated
                ));
            }
            if report.duplicates_skipped > 0 {
                parts.push(format!(
                    "skipped {} duplicate(s)",
                    report.duplicates_skipped
                ));
            }
            let base_line = format!("{}.", parts.join("; "));
            if report.flagged_critical.is_empty() {
                base_line
            } else {
                format!(
                    "{base_line}\n\nNeeds manual fill-in: {}",
                    report.flagged_critical.join("; ")
                )
            }
        };

        let saved_ids: Vec<String> = report.saved_events.iter().map(|e| e.id.clone()).collect();
        let pass_notes = attach_email_pass_attachments(db, ctx.attachments, &saved_ids).await;
        let summary = if pass_notes.is_empty() {
            summary
        } else {
            format!("{summary}\n\n{}", pass_notes.join("\n"))
        };

        // Keep a lightweight thread anchor so replying directly to "Itinerary Updated"
        // lets the traveler rename the trip or add private trip planning context!
        let thread_id = ctx.active_thread_id.map_or_else(
            || {
                let full = uuid::Uuid::new_v4().simple().to_string();
                full.chars().take(8).collect()
            },
            str::to_owned,
        );
        let domain = std::env::var("MAILGUN_DOMAIN")
            .ok()
            .map(|d| d.trim().to_owned())
            .filter(|d| !d.is_empty())
            .unwrap_or_else(|| "mg.zachary-ernst.dev".to_owned());
        let our_msg_id = format!(
            "<updated-{thread_id}-{}@{domain}>",
            chrono::Utc::now().timestamp()
        );
        let mut msg_ids = ctx.prior_msg_ids.to_vec();
        for id in [ctx.incoming_msg_id.to_owned(), our_msg_id.clone()] {
            if !id.trim().is_empty() && !msg_ids.iter().any(|x| x.eq_ignore_ascii_case(&id)) {
                msg_ids.push(id);
            }
        }
        let reply_opts = build_reply_options(ctx.incoming_msg_id, &msg_ids, Some(our_msg_id));

        let _ = db
            .save_email_thread(EmailDraftThread {
                id: thread_id,
                sender_email: ctx.clean_sender.to_owned(),
                subject: ctx.base_subject.to_owned(),
                trip_id: ctx.resolved.id.clone(),
                suggested_trip: None,
                history: vec![ChatMessage {
                    role: "assistant".to_owned(),
                    content: summary.clone(),
                }],
                pending_drafts: Vec::new(),
                message_ids: msg_ids,
                updated_at: chrono::Utc::now(),
            })
            .await;

        let _ = send_mailgun_threaded_email(
            ctx.clean_sender,
            &format!("Re: Itinerary Updated: {}", ctx.base_subject),
            &format!(
                "{summary}\n\nReply to this email anytime to rename this trip or share planning context (e.g. \"I plan to be in Europe until March 1\").\nView Admin: {}/admin",
                ctx.admin_url
            ),
            &reply_opts,
        )
        .await;

        tracing::info!(
            added = report.added,
            updated = report.updated,
            duplicates_skipped = report.duplicates_skipped,
            trip = %ctx.resolved.name,
            "Processed inbound email"
        );

        (
            StatusCode::OK,
            format!(
                "Processed: {} added, {} updated, {} duplicates skipped",
                report.added, report.updated, report.duplicates_skipped
            ),
        )
            .into_response()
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

        let extracted_mg = match extract_mailgun_fields(req, &content_type).await {
            Ok(f) => f,
            Err(err) => {
                tracing::warn!(content_type = %content_type, error = %err, "Failed to parse Mailgun webhook payload");
                return (StatusCode::BAD_REQUEST, "Malformed webhook payload").into_response();
            }
        };
        let fields = extracted_mg.fields;
        let email_attachments = extracted_mg.attachments;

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
        let mut incoming_msg_id = String::new();
        let mut in_reply_to = String::new();
        let mut references = String::new();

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
                "Message-Id" | "message-id" | "Message-ID" => incoming_msg_id = text,
                "In-Reply-To" | "in-reply-to" => in_reply_to = text,
                "References" | "references" => references = text,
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

        // 3b. Suppress duplicate Mailgun deliveries for an already-processed Message-Id.
        if !incoming_msg_id.trim().is_empty()
            && db
                .has_processed_email(&incoming_msg_id)
                .await
                .unwrap_or(false)
        {
            tracing::info!(
                message_id = %incoming_msg_id,
                "Ignoring duplicate Mailgun delivery for already-processed email"
            );
            return (StatusCode::OK, "Duplicate email ignored").into_response();
        }

        // 4. Verify non-empty email body synchronously, mark Message-Id received,
        //    and immediately hand off AI extraction + DB save + outbound reply
        //    to a background Tokio task so Mailgun ALWAYS receives `200 OK` well
        //    within its strict 10-second webhook timeout (even on scale-to-zero
        //    cold starts or slow Gemini retries).
        let is_reply_subject = subject.trim().to_ascii_lowercase().starts_with("re:");
        let initial_body = if is_reply_subject && !stripped_text.trim().is_empty() {
            stripped_text.clone()
        } else {
            select_email_body(&body_plain, &stripped_text, &body_html, &stripped_html)
        };
        if initial_body.trim().is_empty() {
            tracing::warn!(sender = %clean_sender, "Rejected inbound email with empty body");
            return (StatusCode::BAD_REQUEST, "Empty email body").into_response();
        }

        // Record Message-Id before spawning so concurrent/duplicate deliveries
        // can never double-process the same email.
        let _ = db.mark_email_processed(&incoming_msg_id).await;

        let job = ValidatedInboundEmail {
            clean_sender,
            subject,
            body_plain,
            stripped_text,
            body_html,
            stripped_html,
            incoming_msg_id,
            in_reply_to,
            references,
            email_attachments,
        };
        let db_bg = Arc::clone(&db);
        tokio::spawn(async move {
            process_inbound_email(db_bg, job).await;
        });

        tracing::info!("Accepted inbound email for background processing (fast 200 OK)");
        (StatusCode::OK, "Accepted for background processing").into_response()
    }

    struct ValidatedInboundEmail {
        clean_sender: String,
        subject: String,
        body_plain: String,
        stripped_text: String,
        body_html: String,
        stripped_html: String,
        incoming_msg_id: String,
        in_reply_to: String,
        references: String,
        email_attachments: Vec<MailgunAttachment>,
    }

    async fn process_inbound_email(db: Arc<dyn ItineraryDb>, job: ValidatedInboundEmail) {
        let ValidatedInboundEmail {
            clean_sender,
            subject,
            body_plain,
            stripped_text,
            body_html,
            stripped_html,
            incoming_msg_id,
            in_reply_to,
            references,
            email_attachments,
        } = job;

        let ref_id = extract_thread_ref(&subject);
        let mut reply_msg_ids = extract_message_ids(&in_reply_to);
        for id in extract_message_ids(&references) {
            if !reply_msg_ids.iter().any(|x| x.eq_ignore_ascii_case(&id)) {
                reply_msg_ids.push(id);
            }
        }
        let active_thread = db
            .find_email_thread(&clean_sender, ref_id.as_deref(), &reply_msg_ids)
            .await
            .unwrap_or(None);

        let is_reply_subject = subject.trim().to_ascii_lowercase().starts_with("re:");
        let email_body =
            if (active_thread.is_some() || is_reply_subject) && !stripped_text.trim().is_empty() {
                stripped_text
            } else {
                select_email_body(&body_plain, &stripped_text, &body_html, &stripped_html)
            };
        if email_body.trim().is_empty() {
            return;
        }

        let base_subject = active_thread
            .as_ref()
            .map_or_else(|| clean_base_subject(&subject), |t| t.subject.clone());
        let admin_url = std::env::var("PUBLIC_APP_URL")
            .ok()
            .map(|s| s.trim().trim_end_matches('/').to_owned())
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| "https://itinerary.zachary-ernst.dev".to_owned());

        let existing = db.get_events().await.unwrap_or_default();
        let trips = db.get_trips().await.unwrap_or_default();

        // Handle quick reply commands (`discard` / `yes` / `new trip: ...`) on an active thread.
        if let Some(ref thread) = active_thread {
            let reply_opts = build_reply_options(&incoming_msg_id, &thread.message_ids, None);
            if is_discard_command(&email_body) {
                let _ = db.delete_email_thread(&thread.id).await;
                let _ = send_mailgun_threaded_email(
                    &clean_sender,
                    &format!("Re: Itinerary Draft Discarded: {base_subject}"),
                    "Draft discarded — nothing was added to your itinerary.",
                    &reply_opts,
                )
                .await;
                tracing::info!(thread_id = %thread.id, "Discarded email draft thread via reply");
                return;
            }

            let explicit_new_trip =
                extract_explicit_new_trip_command(&email_body).map(|name| TripDecision {
                    action: "create_new".to_owned(),
                    trip_id: None,
                    trip_name: name,
                    start_date: String::new(),
                    end_date: String::new(),
                    rename_to: String::new(),
                    ai_context_update: String::new(),
                    parent_trip_name: String::new(),
                    reason: "Requested explicitly by traveler".to_owned(),
                    alternatives: Vec::new(),
                });

            if (is_accept_top_recommendation(&email_body) || explicit_new_trip.is_some())
                && !thread.pending_drafts.is_empty()
            {
                let incoming: Vec<IncomingEvent> = thread
                    .pending_drafts
                    .iter()
                    .cloned()
                    .map(IncomingEvent::from_draft)
                    .collect();
                let accepted_review = is_accept_top_recommendation(&email_body);
                let conflicts = detect_policy_conflicts(&existing, &incoming);
                if conflicts.is_empty() || accepted_review {
                    let chosen_decision = explicit_new_trip
                        .as_ref()
                        .or(thread.suggested_trip.as_ref());
                    let resolved = resolve_or_create_trip(
                        &db,
                        &trips,
                        &existing,
                        chosen_decision,
                        &thread.trip_id,
                    )
                    .await;
                    let ctx = PublishReplyContext {
                        existing: &existing,
                        resolved: &resolved,
                        clean_sender: &clean_sender,
                        base_subject: &base_subject,
                        admin_url: &admin_url,
                        incoming_msg_id: &incoming_msg_id,
                        prior_msg_ids: &thread.message_ids,
                        active_thread_id: Some(&thread.id),
                        allow_edit_cancel: accepted_review,
                        attachments: &email_attachments,
                    };
                    let _ = publish_and_reply_updated(&db, incoming, &ctx).await;
                    return;
                }
                let _ = send_mailgun_threaded_email(
                    &clean_sender,
                    &format!("Re: Itinerary Needs Review [ref:{}]: {base_subject}", thread.id),
                    &format!(
                        "Email replies are additive-only and cannot overwrite or cancel existing events:\n- {}\n\nOpen Admin to apply edits/cancellations safely: {admin_url}/admin",
                        conflicts.join("\n- ")
                    ),
                    &reply_opts,
                )
                .await;
                return;
            }
        }

        // Determine default trip context (Gemini still sees ALL trips and can
        // recommend switching to another existing trip or creating a new one).
        let default_trip_id = trips
            .first()
            .map_or_else(|| DEFAULT_TRIP_ID.to_owned(), |t| t.id.clone());
        let target_trip_id = if let Some(matched) = infer_trip_from_reply(&email_body, &trips) {
            matched.id.clone()
        } else if let Some(ref thread) = active_thread {
            if trips.iter().any(|t| t.id == thread.trip_id) {
                thread.trip_id.clone()
            } else {
                default_trip_id
            }
        } else {
            default_trip_id
        };
        let target_trip_name = trips
            .iter()
            .find(|t| t.id == target_trip_id)
            .map_or_else(|| "Upcoming Trip".to_owned(), |t| t.name.clone());

        let (turn_input, prior_history, prior_drafts) = match &active_thread {
            Some(thread) => (
                email_body.clone(),
                thread.history.clone(),
                thread.pending_drafts.clone(),
            ),
            None => {
                let combined = if subject.trim().is_empty() {
                    email_body.clone()
                } else {
                    format!("Subject: {}\n\n{}", subject.trim(), email_body)
                };
                (combined, Vec::new(), Vec::new())
            }
        };

        // 5. Parse with Gemini (strictly additive / fill-blanks-only; never alters permissions).
        match parse_chat_turn(
            &turn_input,
            &prior_history,
            &prior_drafts,
            &existing,
            &target_trip_name,
            &trips,
            false,
            "email",
        )
        .await
        {
            Ok(outcome) => {
                let conflicts = detect_policy_conflicts(&existing, &outcome.items);
                let is_pure_trip_metadata_update = outcome.confidence == "high"
                    && outcome.items.is_empty()
                    && conflicts.is_empty()
                    && outcome.trip_decision.as_ref().is_some_and(|td| {
                        !td.rename_to.is_empty()
                            || !td.ai_context_update.is_empty()
                            || !td.start_date.is_empty()
                            || !td.end_date.is_empty()
                    });
                if !is_pure_trip_metadata_update
                    && (outcome.confidence != "high"
                        || !outcome.questions.is_empty()
                        || !conflicts.is_empty())
                {
                    let mut notes = outcome.questions;
                    notes.extend(conflicts);

                    let thread_id = active_thread.as_ref().map_or_else(
                        || {
                            let full = uuid::Uuid::new_v4().simple().to_string();
                            full.chars().take(8).collect()
                        },
                        |t| t.id.clone(),
                    );
                    let mut history = prior_history;
                    history.push(ChatMessage {
                        role: "user".to_owned(),
                        content: turn_input,
                    });
                    let summary_text = if notes.is_empty() {
                        "Ambiguous details detected".to_owned()
                    } else {
                        notes.join("\n- ")
                    };
                    let rec_block =
                        format_trip_recommendation_block(outcome.trip_decision.as_ref());
                    history.push(ChatMessage {
                        role: "assistant".to_owned(),
                        content: format!(
                            "Needs review ({} confidence): {summary_text}{rec_block}",
                            outcome.confidence
                        ),
                    });
                    let max_history = AppConfig::from_env().email_thread_max_history;
                    if history.len() > max_history {
                        let excess = history.len() - max_history;
                        history.drain(0..excess);
                    }

                    let drafts: Vec<PendingDraftItem> = outcome
                        .items
                        .into_iter()
                        .map(|mut item| {
                            if item.event.trip_id.trim().is_empty() {
                                item.event.trip_id = target_trip_id.clone();
                            }
                            item.into_draft()
                        })
                        .collect();

                    let domain = std::env::var("MAILGUN_DOMAIN")
                        .ok()
                        .map(|d| d.trim().to_owned())
                        .filter(|d| !d.is_empty())
                        .unwrap_or_else(|| "mg.zachary-ernst.dev".to_owned());
                    let our_msg_id = format!(
                        "<thread-{thread_id}-{}@{domain}>",
                        chrono::Utc::now().timestamp()
                    );
                    let mut message_ids = active_thread
                        .as_ref()
                        .map_or_else(Vec::new, |t| t.message_ids.clone());
                    for id in [incoming_msg_id.clone(), our_msg_id.clone()] {
                        if !id.trim().is_empty()
                            && !message_ids.iter().any(|x| x.eq_ignore_ascii_case(&id))
                        {
                            message_ids.push(id);
                        }
                    }

                    let reply_opts =
                        build_reply_options(&incoming_msg_id, &message_ids, Some(our_msg_id));

                    let _ = db
                        .save_email_thread(EmailDraftThread {
                            id: thread_id.clone(),
                            sender_email: clean_sender.clone(),
                            subject: base_subject.clone(),
                            trip_id: target_trip_id.clone(),
                            suggested_trip: outcome.trip_decision.clone(),
                            history,
                            pending_drafts: drafts,
                            message_ids,
                            updated_at: chrono::Utc::now(),
                        })
                        .await;

                    let reply_body = format!(
                        "Needs review before publishing ({} confidence):\n- {summary_text}{rec_block}\n\nReply \"yes\" to go with my #1 recommendation, reply with specifics (e.g. a trip name or \"new trip: <name>\"), or reply \"discard\" to drop it.\nOpen Admin: {admin_url}/admin",
                        outcome.confidence,
                    );
                    let _ = send_mailgun_threaded_email(
                        &clean_sender,
                        &format!("Re: Itinerary Needs Review [ref:{thread_id}]: {base_subject}"),
                        &reply_body,
                        &reply_opts,
                    )
                    .await;
                    tracing::info!(
                        thread_id = %thread_id,
                        confidence = %outcome.confidence,
                        "Flagged inbound email for review and saved clarification thread"
                    );
                    return;
                }

                let prior_ids = active_thread
                    .as_ref()
                    .map_or_else(Vec::new, |t| t.message_ids.clone());

                let resolved = resolve_or_create_trip(
                    &db,
                    &trips,
                    &existing,
                    outcome.trip_decision.as_ref(),
                    &target_trip_id,
                )
                .await;

                let ctx = PublishReplyContext {
                    existing: &existing,
                    resolved: &resolved,
                    clean_sender: &clean_sender,
                    base_subject: &base_subject,
                    admin_url: &admin_url,
                    incoming_msg_id: &incoming_msg_id,
                    prior_msg_ids: &prior_ids,
                    active_thread_id: active_thread.as_ref().map(|t| t.id.as_str()),
                    allow_edit_cancel: false,
                    attachments: &email_attachments,
                };
                let _ = publish_and_reply_updated(&db, outcome.items, &ctx).await;
            }
            Err(e) => {
                let prior_ids = active_thread
                    .as_ref()
                    .map_or_else(Vec::new, |t| t.message_ids.clone());
                let reply_opts = build_reply_options(&incoming_msg_id, &prior_ids, None);
                let body = if is_transient_ai_error(&e) {
                    tracing::warn!(
                        error = %e,
                        "Gemini temporarily unavailable after retries and fallback model"
                    );
                    format!(
                        "Gemini was temporarily busy even after automatic retries and fallback ({e}).\nPlease forward this email again in a couple minutes, or paste it in Admin: {admin_url}/admin"
                    )
                } else {
                    tracing::error!("AI parsing failed permanently: {e:?}");
                    format!(
                        "Could not parse the forwarded email automatically ({e}).\nPaste it directly in Admin: {admin_url}/admin"
                    )
                };
                let _ = send_mailgun_threaded_email(
                    &clean_sender,
                    &format!("Re: Itinerary Needs Review: {base_subject}"),
                    &body,
                    &reply_opts,
                )
                .await;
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

        #[test]
        fn thread_ref_subject_and_message_id_helpers_work() {
            assert_eq!(
                extract_thread_ref("Re: Itinerary Needs Review [ref:a1b2c3d4]: Delta Receipt"),
                Some("a1b2c3d4".to_owned())
            );
            assert_eq!(
                clean_base_subject(
                    "Re: Re: Itinerary Needs Review [ref:a1b2c3d4]: Fwd: Delta Receipt"
                ),
                "Delta Receipt"
            );
            assert_eq!(
                extract_message_ids("<msg1@live.com> <thread-a1b2c3d4-1@mg.zachary-ernst.dev>"),
                vec![
                    "<msg1@live.com>".to_owned(),
                    "<thread-a1b2c3d4-1@mg.zachary-ernst.dev>".to_owned()
                ]
            );
            assert!(is_discard_command("  Discard! "));
            assert!(is_accept_top_recommendation("yes"));
            assert!(is_accept_top_recommendation("Yes."));
            assert!(is_accept_top_recommendation("1"));
            assert!(is_accept_top_recommendation("save anyway"));
            assert!(!is_accept_top_recommendation("Yes, that's the Lisbon trip"));
            assert_eq!(
                extract_explicit_new_trip_command("New trip: Europe Spring 2027"),
                Some("Europe Spring 2027".to_owned())
            );
            assert_eq!(
                extract_explicit_new_trip_command("Yes, add it to Rome"),
                None
            );
            // Mobile email client signatures appended after short replies must not break detection.
            assert!(is_accept_top_recommendation(
                "yes\n\nGet Outlook for Android"
            ));
            assert!(is_accept_top_recommendation(
                "yes\nGet [Outlook for Android](https://aka.ms/AAb9ysg)"
            ));
            assert!(is_accept_top_recommendation("Yes!\n\nSent from my iPhone"));
            assert!(is_discard_command("discard\n\nGet Outlook for Android"));
            assert_eq!(
                extract_explicit_new_trip_command(
                    "new trip: Summerville Dec 2026\n\nGet Outlook for Android"
                ),
                Some("Summerville Dec 2026".to_owned())
            );
        }

        #[tokio::test]
        async fn email_thread_matches_by_ref_or_message_id_and_isolates_senders() {
            use crate::backend::database::server_db::LocalJsonDb;

            let tmp = std::env::temp_dir().join(format!(
                "itinerary_email_thread_{}.json",
                uuid::Uuid::new_v4()
            ));
            let db = LocalJsonDb::new(&tmp);

            let thread = EmailDraftThread {
                id: "deadbeef".to_owned(),
                sender_email: "zernst3@live.com".to_owned(),
                subject: "Delta Flight Receipt".to_owned(),
                trip_id: DEFAULT_TRIP_ID.to_owned(),
                suggested_trip: None,
                history: vec![ChatMessage {
                    role: "user".to_owned(),
                    content: "Forwarded flight".to_owned(),
                }],
                pending_drafts: Vec::new(),
                message_ids: vec!["<thread-deadbeef-1@mg.zachary-ernst.dev>".to_owned()],
                updated_at: chrono::Utc::now(),
            };
            db.save_email_thread(thread).await.unwrap();

            // Matches by subject [ref:...]
            let by_ref = db
                .find_email_thread("zernst3@live.com", Some("DEADBEEF"), &[])
                .await
                .unwrap();
            assert!(by_ref.is_some());

            // Matches by In-Reply-To Message-Id even if subject changed
            let by_msg = db
                .find_email_thread(
                    "zernst3@live.com",
                    None,
                    &["<thread-deadbeef-1@mg.zachary-ernst.dev>".to_owned()],
                )
                .await
                .unwrap();
            assert!(by_msg.is_some());

            // Isolates different senders strictly
            let wrong_sender = db
                .find_email_thread("someoneelse@example.com", Some("deadbeef"), &[])
                .await
                .unwrap();
            assert!(wrong_sender.is_none());

            // Deletion cleans up thread
            db.delete_email_thread("deadbeef").await.unwrap();
            let after_delete = db
                .find_email_thread("zernst3@live.com", Some("deadbeef"), &[])
                .await
                .unwrap();
            assert!(after_delete.is_none());

            let _ = std::fs::remove_file(tmp);
        }

        #[tokio::test]
        async fn resolve_or_create_trip_renames_empty_default_and_creates_new_trips() {
            use crate::backend::database::server_db::LocalJsonDb;

            let tmp = std::env::temp_dir().join(format!(
                "itinerary_trip_resolve_{}.json",
                uuid::Uuid::new_v4()
            ));
            let db: Arc<dyn ItineraryDb> = Arc::new(LocalJsonDb::new(&tmp));
            let trips = db.get_trips().await.unwrap();

            // 1. Empty default placeholder gets renamed cleanly instead of leaving an orphan tab.
            let create_rome = TripDecision {
                action: "create_new".to_owned(),
                trip_id: None,
                trip_name: "Rome — Feb 2027".to_owned(),
                start_date: "2027-02-18".to_owned(),
                end_date: "2027-02-28".to_owned(),
                rename_to: String::new(),
                ai_context_update: String::new(),
                parent_trip_name: String::new(),
                reason: "First real trip".to_owned(),
                alternatives: Vec::new(),
            };
            let res1 =
                resolve_or_create_trip(&db, &trips, &[], Some(&create_rome), DEFAULT_TRIP_ID).await;
            assert!(res1.created_new);
            assert_eq!(res1.id, DEFAULT_TRIP_ID);
            assert_eq!(res1.name, "Rome — Feb 2027");
            assert_eq!(res1.trips.len(), 1);

            // 2. Rename existing trip + update end_date + save private ai_context!
            let rename_and_ctx = TripDecision {
                action: "existing".to_owned(),
                trip_id: Some(res1.id.clone()),
                trip_name: res1.name.clone(),
                start_date: String::new(),
                end_date: "2027-03-01".to_owned(),
                rename_to: "Europe Winter 2026-2027".to_owned(),
                ai_context_update: "In Europe until March 1, visiting Italy & Poland".to_owned(),
                parent_trip_name: String::new(),
                reason: "User requested rename and shared planning context".to_owned(),
                alternatives: Vec::new(),
            };
            let res_renamed =
                resolve_or_create_trip(&db, &res1.trips, &[], Some(&rename_and_ctx), &res1.id)
                    .await;
            assert!(!res_renamed.created_new);
            assert_eq!(res_renamed.renamed_from.as_deref(), Some("Rome — Feb 2027"));
            assert_eq!(res_renamed.name, "Europe Winter 2026-2027");
            assert!(res_renamed.dates_updated);
            assert!(res_renamed.context_saved);
            assert_eq!(res_renamed.trips[0].end_date, "2027-03-01");
            assert!(res_renamed.trips[0].ai_context.contains("until March 1"));

            // 3. Second new trip creates a distinct trip record.
            let create_warsaw = TripDecision {
                action: "create_new".to_owned(),
                trip_id: None,
                trip_name: "Warsaw — Mar 2027".to_owned(),
                start_date: "2027-03-10".to_owned(),
                end_date: "2027-03-20".to_owned(),
                rename_to: String::new(),
                ai_context_update: String::new(),
                parent_trip_name: String::new(),
                reason: "Separate trip".to_owned(),
                alternatives: vec!["Add to existing trip: Europe Winter 2026-2027".to_owned()],
            };
            let res2 = resolve_or_create_trip(
                &db,
                &res_renamed.trips,
                &[],
                Some(&create_warsaw),
                &res_renamed.id,
            )
            .await;
            assert!(res2.created_new);
            assert_ne!(res2.id, res_renamed.id);
            assert_eq!(res2.name, "Warsaw — Mar 2027");
            assert_eq!(res2.trips.len(), 2);

            // 4. Requesting same trip name again reuses existing trip (no duplicate).
            let res3 = resolve_or_create_trip(
                &db,
                &res2.trips,
                &[],
                Some(&create_warsaw),
                &res_renamed.id,
            )
            .await;
            assert!(!res3.created_new);
            assert_eq!(res3.id, res2.id);
            assert_eq!(res3.name, "Warsaw — Mar 2027");
            assert_eq!(res3.trips.len(), 2);

            // 5. Processed Message-Id deduplication prevents re-processing retries.
            assert!(!db.has_processed_email("<abc@live.com>").await.unwrap());
            db.mark_email_processed("<abc@live.com>").await.unwrap();
            assert!(db.has_processed_email("<ABC@LIVE.COM>").await.unwrap());

            // 6. Formatting recommendation block includes #1, why, and alternatives.
            let rec_block = format_trip_recommendation_block(Some(&create_warsaw));
            assert!(
                rec_block.contains("My #1 recommendation: Create new trip \"Warsaw — Mar 2027\"")
            );
            assert!(rec_block.contains("Other possibilities:"));
            assert!(rec_block.contains("Europe Winter 2026-2027"));

            let _ = std::fs::remove_file(tmp);
        }
    }
}
