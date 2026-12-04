//! Gemini Developer API client for extracting rich travel itinerary events
//! (Who / What / Where / When / Booking Ref / Notes) from unstructured emails,
//! receipts, or chat notes.
//!
//! - Uses `generativelanguage.googleapis.com/v1beta/models/{model}:generateContent`
//!   with `responseMimeType: "application/json"` + `responseSchema`.
//! - Default model: `gemini-3.5-flash-lite` (500 RPD free tier), configurable
//!   via `GEMINI_MODEL` (e.g. `gemini-4-hydrogen`, `gemini-3.8-flash`).
//! - Handles Gemini thinking models by skipping `{"thought": true}` parts.
//! - Accepts incomplete info gracefully (empty/null start_time, end_time,
//!   address, who, etc.) and grounds against existing events so follow-up
//!   emails can fill in previously blank fields.
//! - Supports `AI_MODE=mock` for zero-cost offline development & testing.

#[cfg(not(target_arch = "wasm32"))]
pub mod ai_client {
    use crate::backend::merge::IncomingEvent;
    use crate::backend::scrub::strip_sensitive_travel_pii;
    use crate::models::{EventType, ItineraryEvent};
    use chrono::{DateTime, Utc};
    use serde::{Deserialize, Serialize};
    use serde_json::json;
    use std::time::Duration;

    const GEMINI_API_BASE: &str = "https://generativelanguage.googleapis.com/v1beta/models";
    pub const DEFAULT_GEMINI_MODEL: &str = "gemini-3.5-flash-lite";

    #[derive(Debug, Serialize)]
    struct GeminiRequest {
        #[serde(rename = "systemInstruction")]
        system_instruction: RequestContent,
        contents: Vec<RequestContent>,
        #[serde(rename = "generationConfig")]
        generation_config: GenerationConfig,
    }

    #[derive(Debug, Serialize)]
    struct RequestContent {
        parts: Vec<RequestPart>,
    }

    #[derive(Debug, Serialize)]
    struct RequestPart {
        text: String,
    }

    #[derive(Debug, Serialize)]
    struct GenerationConfig {
        #[serde(rename = "responseMimeType")]
        response_mime_type: String,
        #[serde(rename = "responseSchema")]
        response_schema: serde_json::Value,
    }

    #[derive(Debug, Deserialize)]
    struct GeminiResponse {
        #[serde(default)]
        candidates: Vec<WireCandidate>,
    }

    #[derive(Debug, Deserialize)]
    struct WireCandidate {
        #[serde(default)]
        content: WireContent,
    }

    #[derive(Debug, Default, Deserialize)]
    struct WireContent {
        #[serde(default)]
        parts: Vec<WirePart>,
    }

    #[derive(Debug, Deserialize)]
    struct WirePart {
        #[serde(default)]
        text: String,
        #[serde(default)]
        thought: bool,
    }

    #[derive(Debug, Deserialize)]
    struct ExtractedWrapper {
        #[serde(default)]
        events: Vec<ExtractedEvent>,
    }

    #[derive(Debug, Deserialize)]
    struct ExtractedEvent {
        #[serde(default)]
        updates_event_id: Option<String>,
        #[serde(default)]
        title: String,
        #[serde(default)]
        event_type: String,
        #[serde(default)]
        start_time_iso: Option<String>,
        #[serde(default)]
        end_time_iso: Option<String>,
        #[serde(default)]
        timezone: String,
        #[serde(default)]
        end_timezone: String,
        #[serde(default)]
        location_name: String,
        #[serde(default)]
        address: String,
        #[serde(default)]
        city: String,
        #[serde(default)]
        provider: String,
        #[serde(default)]
        who: String,
        #[serde(default)]
        booking_ref: String,
        #[serde(default)]
        tracking_number: String,
        #[serde(default)]
        tracking_url: String,
        #[serde(default)]
        details: String,
    }

    fn response_schema() -> serde_json::Value {
        json!({
            "type": "OBJECT",
            "properties": {
                "events": {
                    "type": "ARRAY",
                    "items": {
                        "type": "OBJECT",
                        "properties": {
                            "updates_event_id": {
                                "type": "STRING",
                                "nullable": true,
                                "description": "If this message updates or fills in missing details for an EXISTING event listed in the prompt, put that event's exact id here; otherwise null."
                            },
                            "title": {
                                "type": "STRING",
                                "description": "Clear short title (e.g. 'Flight JFK -> LIS', 'Stay at Alfama Flat', 'Train London -> Paris', 'Dinner with Alex')."
                            },
                            "event_type": {
                                "type": "STRING",
                                "enum": ["flight", "train", "car", "transit", "accommodation", "dining", "experience", "activity"]
                            },
                            "start_time_iso": {
                                "type": "STRING",
                                "nullable": true,
                                "description": "Start time in ISO 8601 UTC (e.g. '2026-07-06T02:50:00Z'). Set to null if the date/time is missing or genuinely unknown — NEVER fabricate a date."
                            },
                            "end_time_iso": {
                                "type": "STRING",
                                "nullable": true,
                                "description": "End time in ISO 8601 UTC. Set to null if unknown."
                            },
                            "timezone": {
                                "type": "STRING",
                                "description": "IANA timezone where this event STARTS / DEPARTS (e.g. 'America/New_York' for a JFK departure, NOT the arrival timezone). Empty string if unknown."
                            },
                            "end_timezone": {
                                "type": "STRING",
                                "description": "IANA timezone where this event ENDS / ARRIVES when different from departure timezone (e.g. 'Europe/Rome' for an FCO arrival after a JFK departure). Empty string when same as 'timezone' or unknown."
                            },
                            "location_name": {
                                "type": "STRING",
                                "description": "Airport, station, hotel, apartment, restaurant, or venue name. Empty string if unknown."
                            },
                            "address": {
                                "type": "STRING",
                                "description": "Full street address if present in text. Empty string if missing — do not invent."
                            },
                            "city": {
                                "type": "STRING",
                                "description": "City and country/state (e.g. 'Lisbon, Portugal' or 'Chicago, IL'). Empty string if unknown."
                            },
                            "provider": {
                                "type": "STRING",
                                "description": "External carrier, vendor, or host: airline (e.g. 'Delta', 'TAP Air Portugal'), bus/rail operator ('FlixBus', 'PKP Intercity', 'Lux Express'), hotel/property name, or Airbnb host name/phone."
                            },
                            "who": {
                                "type": "STRING",
                                "description": "Travel companions or friends/family Zach is meeting or staying with (people Zach knows personally). Leave empty string if solo or none mentioned — do NOT put airlines or hotels here."
                            },
                            "booking_ref": {
                                "type": "STRING",
                                "description": "Confirmation number, PNR, or reservation code. Empty string if none."
                            },
                            "tracking_number": {
                                "type": "STRING",
                                "description": "For transportation only: flight number (e.g. 'UA 104', 'TP 208'), train number (e.g. 'PKP EIP 1300', 'Amtrak 174'), or bus/ferry route number (e.g. 'FlixBus 042', 'Lux Express 314'). Empty string for non-transport events."
                            },
                            "tracking_url": {
                                "type": "STRING",
                                "description": "For transportation only: exact https:// live-tracking URL found inside the confirmation email, OR the carrier's well-known official live-tracking page (e.g. 'https://www.flightaware.com/live/flight/UA104', 'https://www.flixbus.com/track', 'https://portalpasazera.pl/'). Leave empty string if unsure — never invent a broken URL."
                            },
                            "details": {
                                "type": "STRING",
                                "description": "Useful extra details: check-in/out instructions, lockbox code, terminal/gate, seat, baggage, WiFi, cancellation notes, etc."
                            }
                        },
                        "required": ["title", "event_type"]
                    }
                }
            },
            "required": ["events"]
        })
    }

    fn build_system_prompt(existing: &[ItineraryEvent], reference_year: i32) -> String {
        let mut prompt = format!(
            "You are an expert personal travel itinerary extractor.\n\
             Parse unstructured travel emails, booking confirmations, follow-up host messages, \
             or quick notes into structured travel events capturing WHO, WHAT, WHERE, and WHEN.\n\n\
             Rules:\n\
             1. Transportation types: use 'flight' for planes, 'train' for rail, 'car' for car rentals/drives, 'transit' for buses/ferries/shuttles/taxis.\n\
             2. Room & board: use 'accommodation' for hotels/Airbnbs/apartments/stays, 'dining' for restaurants/meals.\n\
             3. Experiences: use 'experience' for tours/museums/tickets/concerts, 'activity' for everything else.\n\
             4. Timezones & UTC: convert all local event times to accurate ISO-8601 UTC ('...Z'), accounting for DST on the event date. Set 'timezone' to the DEPARTURE/START IANA timezone (e.g. 'America/New_York' for a JFK flight departure) and set 'end_timezone' to the ARRIVAL/END IANA timezone whenever the trip crosses timezones (e.g. 'Europe/Rome' for an FCO landing). Never use the arrival timezone for the departure time! If the year is omitted, assume {reference_year} unless context indicates otherwise.\n\
             5. Incomplete information: NEVER fail and NEVER invent missing details. If a date/time is missing or ambiguous, set start_time_iso/end_time_iso to null. If an address, host, or booking ref is absent, leave it as an empty string.\n\
             6. Transportation tracking & provider vs companions: put external airlines/operators/hotels/hosts in 'provider', and ONLY personal travel companions/friends in 'who' (empty if solo). For flights, trains, buses, and ferries, put the flight/train/bus number in 'tracking_number' (e.g. 'DL 412', 'FlixBus 042', 'PKP IC 1300'), and any live-tracking https:// URL from the email (or the carrier's official live tracker if known with high confidence) in 'tracking_url'. Leave 'tracking_url' empty if unsure.\n\
             7. Follow-up updates: check the EXISTING EVENTS list below. If the new message provides additional details (such as a street address, lockbox code, seat, updated time, or host contact) for an existing event, set 'updates_event_id' to that event's exact id.\n"
        );

        if !existing.is_empty() {
            prompt.push_str("\n=== EXISTING EVENTS (for matching follow-up updates) ===\n");
            for ev in existing {
                let start = ev
                    .start_time
                    .map_or_else(|| "UNDATED".to_owned(), |dt| dt.to_rfc3339());
                prompt.push_str(&format!(
                    "- id={} | title={} | type={} | start={} | loc={} | ref={} | address_missing={}\n",
                    ev.id,
                    ev.title,
                    ev.event_type,
                    start,
                    ev.location_name,
                    ev.booking_ref,
                    ev.address.trim().is_empty(),
                ));
            }
        }

        prompt
    }

    /// Pure response parser so real Gemini JSON (including thinking-model
    /// `thought: true` parts and incomplete/null fields) is unit-tested cleanly.
    pub fn parse_gemini_response(
        raw_body: &str,
        source: &str,
    ) -> anyhow::Result<Vec<IncomingEvent>> {
        let envelope: GeminiResponse = serde_json::from_str(raw_body)
            .map_err(|e| anyhow::anyhow!("Gemini response envelope decode failed: {e}"))?;
        let candidate = envelope
            .candidates
            .into_iter()
            .next()
            .ok_or_else(|| anyhow::anyhow!("Gemini returned no candidates"))?;

        let text: String = candidate
            .content
            .parts
            .into_iter()
            .filter(|p| !p.thought && !p.text.trim().is_empty())
            .map(|p| p.text)
            .collect();
        if text.trim().is_empty() {
            return Err(anyhow::anyhow!(
                "Gemini returned no non-thought content parts"
            ));
        }

        parse_extracted_json(&text, source)
    }

    pub fn parse_extracted_json(content: &str, source: &str) -> anyhow::Result<Vec<IncomingEvent>> {
        let trimmed = content.trim();
        let clean = if trimmed.starts_with("```") {
            let lines: Vec<&str> = trimmed.lines().collect();
            let start = usize::from(lines.first().is_some_and(|l| l.starts_with("```")));
            let end = if lines.last().is_some_and(|l| l.trim() == "```") {
                lines.len().saturating_sub(1)
            } else {
                lines.len()
            };
            lines.get(start..end).unwrap_or_default().join("\n")
        } else {
            trimmed.to_owned()
        };

        let raw_events: Vec<ExtractedEvent> =
            if let Ok(wrapped) = serde_json::from_str::<ExtractedWrapper>(&clean) {
                wrapped.events
            } else if let Ok(arr) = serde_json::from_str::<Vec<ExtractedEvent>>(&clean) {
                arr
            } else {
                return Err(anyhow::anyhow!(
                    "Failed to parse AI response into event list: {clean}"
                ));
            };

        let mut parsed = Vec::with_capacity(raw_events.len());
        for raw in raw_events {
            let start_time = parse_optional_iso(raw.start_time_iso.as_deref());
            let end_time = parse_optional_iso(raw.end_time_iso.as_deref());

            let updates_event_id = raw
                .updates_event_id
                .map(|s| s.trim().to_owned())
                .filter(|s| !s.is_empty());

            let event = ItineraryEvent {
                id: uuid::Uuid::new_v4().to_string(),
                title: raw.title.trim().to_owned(),
                start_time,
                end_time,
                timezone: raw.timezone.trim().to_owned(),
                end_timezone: raw.end_timezone.trim().to_owned(),
                location_name: raw.location_name.trim().to_owned(),
                address: raw.address.trim().to_owned(),
                city: raw.city.trim().to_owned(),
                provider: raw.provider.trim().to_owned(),
                who: raw.who.trim().to_owned(),
                booking_ref: raw.booking_ref.trim().to_owned(),
                tracking_number: raw.tracking_number.trim().to_owned(),
                tracking_url: sanitize_http_url(&raw.tracking_url),
                details: raw.details.trim().to_owned(),
                event_type: EventType::from_wire(&raw.event_type),
                source: source.to_owned(),
            };

            parsed.push(IncomingEvent {
                updates_event_id,
                event,
            });
        }

        Ok(parsed)
    }

    fn parse_optional_iso(raw: Option<&str>) -> Option<DateTime<Utc>> {
        let s = raw?.trim();
        if s.is_empty() {
            return None;
        }
        if let Ok(dt) = DateTime::parse_from_rfc3339(s) {
            return Some(dt.with_timezone(&Utc));
        }
        for fmt in ["%Y-%m-%dT%H:%M:%S", "%Y-%m-%dT%H:%M", "%Y-%m-%d %H:%M:%S"] {
            if let Ok(naive) = chrono::NaiveDateTime::parse_from_str(s, fmt) {
                return Some(DateTime::from_naive_utc_and_offset(naive, Utc));
            }
        }
        None
    }

    fn sanitize_http_url(raw: &str) -> String {
        let trimmed = raw.trim();
        if trimmed.starts_with("https://") || trimmed.starts_with("http://") {
            trimmed.to_owned()
        } else {
            String::new()
        }
    }

    /// Parse raw email/chat text into structured itinerary events using Gemini
    /// Developer API (or offline fixture mode when `AI_MODE=mock`).
    pub async fn parse_text_to_events(
        raw_text: &str,
        existing: &[ItineraryEvent],
        source: &str,
    ) -> anyhow::Result<Vec<IncomingEvent>> {
        // Mechanical PII & credential scrub BEFORE any text reaches Gemini or mock parser.
        let scrubbed_text = strip_sensitive_travel_pii(raw_text);

        if std::env::var("AI_MODE").as_deref() == Ok("mock") {
            tracing::warn!("AI_MODE=mock — returning deterministic local mock extraction");
            return Ok(mock_extract(&scrubbed_text, source));
        }

        let api_key = std::env::var("GEMINI_API_KEY")
            .ok()
            .map(|s| s.trim().to_owned())
            .filter(|s| !s.is_empty())
            .ok_or_else(|| {
                anyhow::anyhow!(
                    "GEMINI_API_KEY is not set. Add it to your local .env (or set AI_MODE=mock for offline testing)."
                )
            })?;

        let model_name = std::env::var("GEMINI_MODEL")
            .ok()
            .map(|s| s.trim().to_owned())
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| DEFAULT_GEMINI_MODEL.to_owned());

        let reference_year = chrono::Datelike::year(&Utc::now());
        let system_prompt = build_system_prompt(existing, reference_year);

        let body = GeminiRequest {
            system_instruction: RequestContent {
                parts: vec![RequestPart {
                    text: system_prompt,
                }],
            },
            contents: vec![RequestContent {
                parts: vec![RequestPart {
                    text: scrubbed_text,
                }],
            }],
            generation_config: GenerationConfig {
                response_mime_type: "application/json".to_owned(),
                response_schema: response_schema(),
            },
        };

        let url = format!("{GEMINI_API_BASE}/{model_name}:generateContent");
        let client = reqwest::Client::builder()
            .timeout(Duration::from_secs(60))
            .build()?;

        let response = client
            .post(&url)
            .header("x-goog-api-key", api_key.as_str())
            .json(&body)
            .send()
            .await
            .map_err(|e| {
                anyhow::anyhow!(
                    "Gemini request failed: {}",
                    redact(&e.to_string(), &api_key)
                )
            })?;

        let status = response.status();
        let raw_body = response.text().await.unwrap_or_default();
        if !status.is_success() {
            let safe_err = redact(&raw_body, &api_key);
            let snippet: String = safe_err.chars().take(300).collect();
            return Err(anyhow::anyhow!("Gemini API HTTP {status}: {snippet}"));
        }

        parse_gemini_response(&raw_body, source)
    }

    fn redact(msg: &str, secret: &str) -> String {
        if secret.is_empty() {
            msg.to_owned()
        } else {
            msg.replace(secret, "***")
        }
    }

    fn mock_extract(raw_text: &str, source: &str) -> Vec<IncomingEvent> {
        let preview: String = raw_text.trim().chars().take(60).collect();
        vec![IncomingEvent {
            updates_event_id: None,
            event: ItineraryEvent {
                id: uuid::Uuid::new_v4().to_string(),
                title: format!("Parsed note: {preview}"),
                start_time: None,
                end_time: None,
                timezone: String::new(),
                end_timezone: String::new(),
                location_name: String::new(),
                address: String::new(),
                city: String::new(),
                provider: String::new(),
                who: String::new(),
                booking_ref: String::new(),
                tracking_number: String::new(),
                tracking_url: String::new(),
                details: raw_text.trim().to_owned(),
                event_type: EventType::Activity,
                source: source.to_owned(),
            },
        }]
    }

    #[cfg(test)]
    mod tests {
        #![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

        use super::*;

        #[test]
        fn parses_gemini_response_with_thought_part_and_missing_fields() {
            let inner = json!({
                "events": [
                    {
                        "updates_event_id": null,
                        "title": "Eurostar London -> Paris",
                        "event_type": "train",
                        "start_time_iso": "2026-10-12T08:31:00Z",
                        "end_time_iso": "2026-10-12T10:47:00Z",
                        "timezone": "Europe/London",
                        "location_name": "St Pancras International",
                        "address": "",
                        "city": "London, UK",
                        "who": "Eurostar",
                        "booking_ref": "EUR42A",
                        "details": "Coach 7 Seat 21"
                    },
                    {
                        "updates_event_id": null,
                        "title": "Stay at Sam's Apartment",
                        "event_type": "accommodation",
                        "start_time_iso": null,
                        "end_time_iso": null,
                        "timezone": "Europe/Paris",
                        "location_name": "Sam's Place",
                        "address": "",
                        "city": "Paris, France",
                        "who": "Sam",
                        "booking_ref": "",
                        "details": "Date still TBD"
                    }
                ]
            })
            .to_string();

            let envelope = json!({
                "candidates": [{
                    "content": {
                        "parts": [
                            { "text": "Analyzing email...", "thought": true },
                            { "text": inner }
                        ]
                    },
                    "finishReason": "STOP"
                }],
                "usageMetadata": { "promptTokenCount": 120, "candidatesTokenCount": 80 }
            })
            .to_string();

            let parsed = parse_gemini_response(&envelope, "ai").unwrap();
            assert_eq!(parsed.len(), 2);

            assert_eq!(parsed[0].event.event_type, EventType::Train);
            assert!(parsed[0].event.start_time.is_some());
            assert_eq!(parsed[0].event.booking_ref, "EUR42A");

            // Second event has no start_time — parses cleanly and gets flagged critical.
            assert!(parsed[1].event.start_time.is_none());
            assert!(parsed[1].event.missing_info().has_critical());
        }
    }
}
