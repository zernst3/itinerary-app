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
    use crate::backend::config::AppConfig;
    use crate::backend::merge::IncomingEvent;
    use crate::backend::scrub::strip_sensitive_travel_pii;
    use crate::models::{
        ChatMessage, CheckInStatus, EventStatus, EventType, ItineraryEvent, PendingDraftItem, Trip,
        TripDecision,
    };
    use chrono::{DateTime, Utc};
    use serde::{Deserialize, Serialize};
    use serde_json::json;
    use std::time::Duration;

    const GEMINI_API_BASE: &str = "https://generativelanguage.googleapis.com/v1beta/models";
    pub const DEFAULT_GEMINI_MODEL: &str = "gemini-flash-lite-latest";

    /// Explicit carrier / live-tracker domain allow-list so a prompt-injected
    /// email can never plant phishing URLs into the family viewer.
    const ALLOWED_TRACKING_DOMAINS: &[&str] = &[
        "flightaware.com",
        "flightstats.com",
        "flightradar24.com",
        "flixbus.com",
        "amtrak.com",
        "portalpasazera.pl",
        "intercity.pl",
        "luxexpress.eu",
        "oebb.at",
        "sbb.ch",
        "eurostar.com",
        "bahn.de",
        "trenitalia.com",
        "italotreno.it",
        "renfe.com",
        "sncf-connect.com",
        "cp.pt",
        "ns.nl",
        "nationalrail.co.uk",
        "gobrightline.com",
        "google.com",
    ];

    /// Structured outcome of a single Gemini extraction / clarification turn.
    #[derive(Debug, Clone)]
    pub struct AiParseOutcome {
        /// `"high"`, `"medium"`, or `"low"`.
        pub confidence: String,
        pub questions: Vec<String>,
        pub trip_decision: Option<TripDecision>,
        pub items: Vec<IncomingEvent>,
    }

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
        #[serde(skip_serializing_if = "Option::is_none")]
        role: Option<String>,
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
        #[serde(default = "default_confidence")]
        confidence: String,
        #[serde(default)]
        questions: Vec<String>,
        #[serde(default)]
        trip_decision: Option<TripDecision>,
        #[serde(default)]
        events: Vec<ExtractedEvent>,
    }

    fn default_confidence() -> String {
        "high".to_owned()
    }

    fn default_action() -> String {
        "add".to_owned()
    }

    #[derive(Debug, Deserialize)]
    struct ExtractedEvent {
        #[serde(default = "default_action")]
        action: String,
        #[serde(default)]
        updates_event_id: Option<String>,
        #[serde(default)]
        cancel_reason: String,
        #[serde(default)]
        reset_check_in: bool,
        #[serde(default)]
        is_delay_or_reschedule: bool,
        #[serde(default)]
        status_note: String,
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
                "confidence": {
                    "type": "STRING",
                    "enum": ["high", "medium", "low"],
                    "description": "Use 'high' only when all extracted actions, dates, and target trip are clear and unambiguous. Use 'medium' or 'low' if dates appear to belong to a different trip, if it is unclear which existing event to update/cancel, or if critical details are ambiguous."
                },
                "questions": {
                    "type": "ARRAY",
                    "items": { "type": "STRING" },
                    "description": "Concise, plain-language clarifying questions for the traveler when confidence is 'medium' or 'low'. Empty array when confidence is 'high'."
                },
                "trip_decision": {
                    "type": "OBJECT",
                    "description": "Your #1 recommended trip placement for these events: either attach to an existing trip ('existing') or create a brand-new trip ('create_new').",
                    "properties": {
                        "action": {
                            "type": "STRING",
                            "enum": ["existing", "create_new"],
                            "description": "'existing' to attach to an existing trip listed in the prompt, or 'create_new' to create a new trip."
                        },
                        "trip_id": {
                            "type": "STRING",
                            "nullable": true,
                            "description": "Exact existing trip id when action='existing'; null when action='create_new'."
                        },
                        "trip_name": {
                            "type": "STRING",
                            "description": "Matched existing trip name, OR a concise descriptive new trip name (e.g. 'Rome & Warsaw — Mar 2027') when action='create_new'."
                        },
                        "start_date": {
                            "type": "STRING",
                            "description": "Optional YYYY-MM-DD start date when action='create_new'; empty string otherwise."
                        },
                        "end_date": {
                            "type": "STRING",
                            "description": "Optional YYYY-MM-DD end date when creating a trip or when the traveler mentions when the trip ends (e.g. 'in Europe until March 1' -> '2027-03-01'); empty string otherwise."
                        },
                        "rename_to": {
                            "type": "STRING",
                            "description": "Optional new title if the traveler explicitly asks to rename an existing trip (e.g. 'Rename this trip to Europe Winter 2026-2027'). Empty string otherwise."
                        },
                        "ai_context_update": {
                            "type": "STRING",
                            "description": "Optional concise private trip-planning summary amalgamating any existing trip context with new high-level plans the traveler shared (e.g. 'In Europe until 2027-03-01, bouncing between Italy, Austria, and Poland'). Empty string if no new planning context was shared."
                        },
                        "parent_trip_name": {
                            "type": "STRING",
                            "description": "Optional name or ID of an existing parent trip if the traveler explicitly states this trip is a sub-trip inside it (e.g. 'Europe Winter 2026 is the parent trip for this trip'). Empty string otherwise."
                        },
                        "reason": {
                            "type": "STRING",
                            "description": "Brief 1-sentence reason explaining why this is your #1 recommendation."
                        },
                        "alternatives": {
                            "type": "ARRAY",
                            "items": { "type": "STRING" },
                            "description": "Ordered runner-up possibilities if another interpretation is plausible (e.g. ['Create new trip: Warsaw — March 2027']). Empty array when obvious."
                        }
                    },
                    "required": [
                        "action",
                        "trip_id",
                        "trip_name",
                        "start_date",
                        "end_date",
                        "rename_to",
                        "ai_context_update",
                        "reason",
                        "alternatives"
                    ]
                },
                "events": {
                    "type": "ARRAY",
                    "items": {
                        "type": "OBJECT",
                        "properties": {
                            "action": {
                                "type": "STRING",
                                "enum": ["add", "update", "cancel"],
                                "description": "'add' for a new event, 'update' to fill blanks or revise an existing event (set updates_event_id), 'cancel' ONLY when an existing booking is explicitly canceled (soft-cancel, never delete)."
                            },
                            "updates_event_id": {
                                "type": "STRING",
                                "nullable": true,
                                "description": "If this message updates, fills in missing details for, or cancels an EXISTING event listed in the prompt, put that event's exact id here; otherwise null."
                            },
                            "cancel_reason": {
                                "type": "STRING",
                                "description": "Short reason if action is 'cancel' (e.g. 'Flight rebooked', 'Bus canceled due to strike'). Empty string otherwise."
                            },
                            "reset_check_in": {
                                "type": "BOOLEAN",
                                "description": "Set true ONLY when the traveler explicitly asks to undo, clear, or remove check-in / boarded / arrived / delayed / canceled status flags on an existing event (e.g. 'Remove the boarded and arrived flags on my JFK to FCO flight'). Set action='update' and updates_event_id to that event's id."
                            },
                            "is_delay_or_reschedule": {
                                "type": "BOOLEAN",
                                "description": "Set true ONLY when the message reports an actual airline/carrier/host delay, schedule change, or rebooking (e.g. 'delayed by 1 hour 14 minutes', 'new departure time', 'flight rescheduled'). Set false when the traveler is merely correcting a typo, wrong timezone, or mistaken initial entry (a correction, not a delay)."
                            },
                            "status_note": {
                                "type": "STRING",
                                "description": "Optional short live status note for family (e.g. 'Delayed ~45 min', 'Gate changed to B12'). Empty string for normal confirmations."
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
                                "description": "For transportation only: exact https:// live-tracking URL on a known carrier/tracker domain (flightaware.com, flightradar24.com, flixbus.com, amtrak.com, portalpasazera.pl, intercity.pl, luxexpress.eu, oebb.at, sbb.ch, eurostar.com, bahn.de, trenitalia.com, italotreno.it, renfe.com, sncf-connect.com, cp.pt, ns.nl, nationalrail.co.uk, gobrightline.com). Leave empty string if unsure."
                            },
                            "details": {
                                "type": "STRING",
                                "description": "Useful extra details: check-in/out instructions, lockbox code, terminal/gate, seat, baggage, WiFi, cancellation notes, etc."
                            }
                        },
                        "required": ["action", "title", "event_type"]
                    }
                }
            },
            "required": ["confidence", "questions", "trip_decision", "events"]
        })
    }

    /// Filter historical events and trips out of Gemini's prompt context when
    /// they ended more than `lookback_days` before `now` (while keeping undated
    /// drafts, active/upcoming trips, and all recent history). A value of `0`
    /// disables pruning and returns everything.
    #[must_use]
    pub fn filter_context_by_lookback(
        events: &[ItineraryEvent],
        trips: &[Trip],
        now: DateTime<Utc>,
        lookback_days: i64,
    ) -> (Vec<ItineraryEvent>, Vec<Trip>) {
        if lookback_days <= 0 {
            return (events.to_vec(), trips.to_vec());
        }
        let cutoff = now - chrono::Duration::days(lookback_days);
        let cutoff_date = cutoff.date_naive();

        let kept_events: Vec<ItineraryEvent> = events
            .iter()
            .filter(|ev| match ev.end_time.or(ev.start_time) {
                Some(effective_end) => effective_end >= cutoff,
                None => true,
            })
            .cloned()
            .collect();

        let kept_trips: Vec<Trip> = trips
            .iter()
            .filter(|trip| {
                let has_kept_event = kept_events.iter().any(|ev| ev.trip_id == trip.id);
                if has_kept_event {
                    return true;
                }
                let end_parsed =
                    chrono::NaiveDate::parse_from_str(trip.end_date.trim(), "%Y-%m-%d").ok();
                let start_parsed =
                    chrono::NaiveDate::parse_from_str(trip.start_date.trim(), "%Y-%m-%d").ok();
                match end_parsed.or(start_parsed) {
                    Some(trip_end) => trip_end >= cutoff_date,
                    None => true,
                }
            })
            .cloned()
            .collect();

        (kept_events, kept_trips)
    }

    fn build_system_prompt(
        trip_events: &[ItineraryEvent],
        selected_trip_name: &str,
        other_trips: &[Trip],
        allow_edit_cancel: bool,
        reference_year: i32,
    ) -> String {
        let edit_cancel_policy = if allow_edit_cancel {
            "ENABLED — you may propose action='update' with revised times/details or action='cancel' (soft-cancel with cancel_reason; never delete)."
        } else {
            "DISABLED — prefer action='add' or filling blank fields only. If the message clearly asks to cancel or change an existing event's time/location, still emit the accurate action='cancel'/'update' and set confidence='medium' with a short confirmation question."
        };

        let mut prompt = format!(
            "You are an expert personal travel itinerary extractor.\n\
             Currently selected trip: {selected_trip_name}\n\
             Edit/Cancel permission: {edit_cancel_policy}\n\n\
             Parse unstructured travel emails, booking confirmations, follow-up host messages, \
             or quick notes into structured travel events capturing WHO, WHAT, WHERE, and WHEN.\n\n\
             Rules:\n\
             1. Transportation types: use 'flight' for planes, 'train' for rail, 'car' for car rentals/drives, 'transit' for buses/ferries/shuttles/taxis.\n\
             2. Room & board: use 'accommodation' for hotels/Airbnbs/apartments/stays, 'dining' for restaurants/meals.\n\
             3. Experiences: use 'experience' for tours/museums/tickets/concerts, 'activity' for everything else.\n\
             4. Timezones & UTC: convert all local event times to accurate ISO-8601 UTC ('...Z'), accounting for DST on the event date. Set 'timezone' to the DEPARTURE/START IANA timezone (e.g. 'America/New_York' for a JFK flight departure) and set 'end_timezone' to the ARRIVAL/END IANA timezone whenever the trip crosses timezones (e.g. 'Europe/Rome' for an FCO landing). Never use the arrival timezone for the departure time! If the year is omitted, assume {reference_year} unless context indicates otherwise.\n\
             5. Incomplete information: NEVER fail and NEVER invent missing details. If a date/time is missing or ambiguous, set start_time_iso/end_time_iso to null. If an address, host, or booking ref is absent, leave it as an empty string.\n\
             6. Transportation tracking & provider vs companions: put external airlines/operators/hotels/hosts in 'provider', and ONLY personal travel companions/friends in 'who' (empty if solo). For flights, trains, buses, and ferries, put the flight/train/bus number in 'tracking_number' and only use official carrier live-tracking https:// URLs.\n\
             7. Follow-up updates & cancellations: check the EXISTING EVENTS list below. If the message updates an existing event, set action='update' and updates_event_id to that event's exact id. If it cancels an existing event, set action='cancel', updates_event_id, and cancel_reason.\n\
             8. Trip assignment, continuity & new-trip detection: ALWAYS populate 'trip_decision' with your #1 best recommendation (either action='existing' with exact trip_id + trip_name, OR action='create_new' with a concise descriptive trip_name like 'Europe — Mar 2027'), a 1-sentence 'reason', and any plausible runner-up options in 'alternatives'.\n\
                - Same-trip continuity: if existing events ALREADY bridge the dates between an earlier leg and this booking (e.g. hotels/accommodations, stays, or connecting transit between a one-way flight to Rome and a later one-way flight home from Warsaw), treat it as the same existing trip with confidence='high' (assuming event details are clear).\n\
                - Ambiguous gap or possible new trip: if there is an unbridged gap (e.g. a one-way flight to Rome and a later one-way return from Warsaw with NO room & board / stays bridging the time in between), OR the dates fall well outside every existing trip's dates, OR only an empty placeholder trip named 'Upcoming Trip' exists, do NOT silently guess — set confidence='medium', put your #1 best guess in 'trip_decision', list the other plausible option(s) in 'trip_decision.alternatives', and ask 1 concise question in 'questions' stating what you think #1 is so the traveler can reply 'yes' or give specifics.\n\
                - Clarification follow-ups: if the conversation history shows the traveler already confirmed or specified which trip to use (or requested a new trip name), apply their choice in 'trip_decision' and set confidence='high' unless event details themselves are still ambiguous.\n\
                - Trip renames & private planning context: if the traveler asks to rename a trip, set trip_decision.rename_to (and leave events=[] if no bookings were added). If the traveler shares high-level trip intentions (e.g. 'I plan to be in Europe until March 1'), set trip_decision.ai_context_update to a concise amalgamated summary combining the trip's existing context with the new details, update start_date/end_date if mentioned, and use each trip's saved context when judging whether future emails belong to that trip. Whenever confidence='high' (including pure trip renames or TBD planning context notes), set questions=[] — NEVER add chatty follow-up questions about TBD cities or future plans.\n\
             9. Duplicate prevention: ALWAYS check EXISTING EVENTS before emitting action='add'. If the email describes a booking that already exists (same booking_ref, same flight/train number & date, or same start time + provider/city) and supplies NO new missing fields, do NOT emit a duplicate — return events=[] (or action='update' with updates_event_id ONLY if filling blank fields).\n"
        );

        if !trip_events.is_empty() {
            prompt.push_str("\n=== EXISTING EVENTS ===\n");
            for ev in trip_events {
                let start = ev
                    .start_time
                    .map_or_else(|| "UNDATED".to_owned(), |dt| dt.to_rfc3339());
                let end = ev
                    .end_time
                    .map_or_else(|| "-".to_owned(), |dt| dt.to_rfc3339());
                let status_str = if ev.status == EventStatus::Canceled {
                    "canceled"
                } else {
                    "scheduled"
                };
                prompt.push_str(&format!(
                    "- id={} | trip={} | status={} | title={} | type={} | start={} | end={} | city={} | loc={} | ref={} | address_missing={}\n",
                    ev.id,
                    ev.trip_id,
                    status_str,
                    ev.title,
                    ev.event_type,
                    start,
                    end,
                    ev.city,
                    ev.location_name,
                    ev.booking_ref,
                    ev.address.trim().is_empty(),
                ));
            }
        }

        if !other_trips.is_empty() {
            prompt
                .push_str("\n=== EXISTING TRIPS (use exact trip_id when action='existing') ===\n");
            for t in other_trips {
                let ctx_part = if t.ai_context.trim().is_empty() {
                    String::new()
                } else {
                    format!(" | context={}", t.ai_context.trim())
                };
                prompt.push_str(&format!(
                    "- id={} | name={} ({} to {}){ctx_part}\n",
                    t.id,
                    t.name,
                    if t.start_date.is_empty() {
                        "?"
                    } else {
                        t.start_date.as_str()
                    },
                    if t.end_date.is_empty() {
                        "?"
                    } else {
                        t.end_date.as_str()
                    },
                ));
            }
        }

        prompt
    }

    /// Pure response parser so real Gemini JSON (including thinking-model
    /// `thought: true` parts, confidence/questions, and incomplete/null fields)
    /// is unit-tested cleanly.
    pub fn parse_gemini_response(raw_body: &str, source: &str) -> anyhow::Result<AiParseOutcome> {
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

    pub fn parse_extracted_json(content: &str, source: &str) -> anyhow::Result<AiParseOutcome> {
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

        let (confidence, questions, trip_decision, raw_events): (
            String,
            Vec<String>,
            Option<TripDecision>,
            Vec<ExtractedEvent>,
        ) = if let Ok(wrapped) = serde_json::from_str::<ExtractedWrapper>(&clean) {
            (
                wrapped.confidence,
                wrapped.questions,
                wrapped.trip_decision,
                wrapped.events,
            )
        } else if let Ok(arr) = serde_json::from_str::<Vec<ExtractedEvent>>(&clean) {
            ("high".to_owned(), Vec::new(), None, arr)
        } else {
            return Err(anyhow::anyhow!(
                "Failed to parse AI response into event list: {clean}"
            ));
        };

        let clean_trip_decision = trip_decision.map(|mut td| {
            td.action = match td.action.trim().to_ascii_lowercase().as_str() {
                "create_new" | "new" | "create" => "create_new".to_owned(),
                _ => "existing".to_owned(),
            };
            td.trip_id = td
                .trip_id
                .map(|s| s.trim().to_owned())
                .filter(|s| !s.is_empty());
            td.trip_name = td.trip_name.trim().to_owned();
            td.start_date = td.start_date.trim().to_owned();
            td.end_date = td.end_date.trim().to_owned();
            td.rename_to = td.rename_to.trim().to_owned();
            td.ai_context_update = td.ai_context_update.trim().to_owned();
            td.reason = td.reason.trim().to_owned();
            td.alternatives = td
                .alternatives
                .into_iter()
                .map(|a| a.trim().to_owned())
                .filter(|a| !a.is_empty())
                .collect();
            td
        });

        let norm_confidence = match confidence.trim().to_ascii_lowercase().as_str() {
            "low" => "low".to_owned(),
            "medium" => "medium".to_owned(),
            _ => "high".to_owned(),
        };
        let clean_questions: Vec<String> = questions
            .into_iter()
            .map(|q| q.trim().to_owned())
            .filter(|q| !q.is_empty())
            .collect();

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
                trip_id: String::new(),
                title: raw.title.trim().to_owned(),
                start_time,
                end_time,
                original_start_time: None,
                original_end_time: None,
                timezone: raw.timezone.trim().to_owned(),
                end_timezone: raw.end_timezone.trim().to_owned(),
                location_name: raw.location_name.trim().to_owned(),
                address: raw.address.trim().to_owned(),
                city: raw.city.trim().to_owned(),
                provider: raw.provider.trim().to_owned(),
                who: raw.who.trim().to_owned(),
                booking_ref: raw.booking_ref.trim().to_owned(),
                tracking_number: raw.tracking_number.trim().to_owned(),
                tracking_url: sanitize_tracking_url(&raw.tracking_url),
                details: raw.details.trim().to_owned(),
                event_type: EventType::from_wire(&raw.event_type),
                source: source.to_owned(),
                status: EventStatus::Scheduled,
                status_note: raw.status_note.trim().to_owned(),
                check_in_status: CheckInStatus::Pending,
                check_in_eta: None,
                last_reminded_at: None,
                reminder_count: 0,
                postcard_token: String::new(),
                postcard_image: String::new(),
                postcard_caption: String::new(),
                postcard_taken_at: None,
                passes: Vec::new(),
            };

            parsed.push(IncomingEvent {
                action: raw.action.trim().to_ascii_lowercase(),
                updates_event_id,
                cancel_reason: raw.cancel_reason.trim().to_owned(),
                reset_check_in: raw.reset_check_in,
                is_delay_or_reschedule: raw.is_delay_or_reschedule,
                event,
            });
        }

        Ok(AiParseOutcome {
            confidence: norm_confidence,
            questions: clean_questions,
            trip_decision: clean_trip_decision,
            items: parsed,
        })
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

    /// Strict allow-list validator for live-tracking URLs. Rejects non-HTTPS,
    /// embedded credentials (`user:pass@`), and any host outside the trusted
    /// carrier/tracker allow-list so prompt-injected emails cannot plant phishing links.
    #[must_use]
    pub fn sanitize_tracking_url(raw: &str) -> String {
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            return String::new();
        }
        let Ok(url) = reqwest::Url::parse(trimmed) else {
            return String::new();
        };
        if url.scheme() != "https" {
            return String::new();
        }
        if !url.username().is_empty() || url.password().is_some() {
            return String::new();
        }
        let Some(host) = url.host_str() else {
            return String::new();
        };
        let host_lc = host.to_ascii_lowercase();
        let allowed = ALLOWED_TRACKING_DOMAINS
            .iter()
            .any(|domain| host_lc == *domain || host_lc.ends_with(&format!(".{domain}")));
        if allowed {
            url.to_string()
        } else {
            String::new()
        }
    }

    /// Multi-turn, trip-scoped Gemini extraction supporting clarification loops
    /// and edit/cancel permission gating.
    #[allow(clippy::too_many_arguments)]
    pub async fn parse_chat_turn(
        raw_text: &str,
        history: &[ChatMessage],
        pending_drafts: &[PendingDraftItem],
        trip_events: &[ItineraryEvent],
        selected_trip_name: &str,
        other_trips: &[Trip],
        allow_edit_cancel: bool,
        source: &str,
    ) -> anyhow::Result<AiParseOutcome> {
        let scrubbed_text = strip_sensitive_travel_pii(raw_text);

        if std::env::var("AI_MODE").as_deref() == Ok("mock") {
            tracing::warn!("AI_MODE=mock — returning deterministic local mock extraction");
            return Ok(mock_extract(&scrubbed_text, trip_events, source));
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

        let primary_model = std::env::var("GEMINI_MODEL")
            .ok()
            .map(|s| s.trim().to_owned())
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| DEFAULT_GEMINI_MODEL.to_owned());

        let cfg = AppConfig::from_env();
        let models = build_model_chain(&primary_model, &AppConfig::gemini_fallback_models());
        let now = Utc::now();
        let (visible_events, visible_trips) =
            filter_context_by_lookback(trip_events, other_trips, now, cfg.ai_context_lookback_days);
        let reference_year = chrono::Datelike::year(&now);
        let system_prompt = build_system_prompt(
            &visible_events,
            selected_trip_name,
            &visible_trips,
            allow_edit_cancel,
            reference_year,
        );

        let mut contents: Vec<RequestContent> = Vec::new();
        // Include up to `AI_CHAT_HISTORY_LIMIT` prior turns for clarification continuity.
        let recent_start = history.len().saturating_sub(cfg.ai_chat_history_limit);
        for msg in &history[recent_start..] {
            let trimmed = msg.content.trim();
            if trimmed.is_empty() {
                continue;
            }
            let role = if msg.role == "user" { "user" } else { "model" };
            contents.push(RequestContent {
                role: Some(role.to_owned()),
                parts: vec![RequestPart {
                    text: strip_sensitive_travel_pii(trimmed),
                }],
            });
        }

        let mut user_turn = scrubbed_text;
        if !pending_drafts.is_empty() {
            if let Ok(drafts_json) = serde_json::to_string_pretty(pending_drafts) {
                user_turn = format!(
                    "User's clarification reply:\n{user_turn}\n\nPending draft items from previous turn (refine and return the complete updated events list):\n{drafts_json}"
                );
            }
        }
        // Avoid duplicating the final message if history already ended with the exact user message.
        let last_was_same_user = history
            .last()
            .is_some_and(|m| m.role == "user" && m.content.trim() == raw_text.trim());
        if last_was_same_user && !contents.is_empty() {
            if let Some(last) = contents.last_mut() {
                last.parts = vec![RequestPart { text: user_turn }];
            }
        } else {
            contents.push(RequestContent {
                role: Some("user".to_owned()),
                parts: vec![RequestPart { text: user_turn }],
            });
        }

        let body = GeminiRequest {
            system_instruction: RequestContent {
                role: None,
                parts: vec![RequestPart {
                    text: system_prompt,
                }],
            },
            contents,
            generation_config: GenerationConfig {
                response_mime_type: "application/json".to_owned(),
                response_schema: response_schema(),
            },
        };

        let client = reqwest::Client::builder()
            .timeout(Duration::from_secs(cfg.gemini_timeout_secs))
            .build()?;

        let mut last_error = anyhow::anyhow!("No Gemini models configured");
        for (model_idx, model_name) in models.iter().enumerate() {
            if model_idx > 0 {
                tracing::warn!(
                    primary = %primary_model,
                    fallback = %model_name,
                    "Primary Gemini model unavailable; trying fallback model"
                );
            }
            let url = format!("{GEMINI_API_BASE}/{model_name}:generateContent");
            let max_attempts = cfg.gemini_max_retries.saturating_add(1);

            for attempt in 0..max_attempts {
                let send_res = client
                    .post(&url)
                    .header("x-goog-api-key", api_key.as_str())
                    .json(&body)
                    .send()
                    .await;

                match send_res {
                    Ok(response) => {
                        let status = response.status();
                        let raw_body = response.text().await.unwrap_or_default();
                        if status.is_success() {
                            return parse_gemini_response(&raw_body, source);
                        }
                        let safe_err = redact(&raw_body, &api_key);
                        let snippet: String = safe_err.chars().take(300).collect();
                        last_error = anyhow::anyhow!("Gemini API HTTP {status}: {snippet}");

                        if is_transient_gemini_status(status) {
                            tracing::warn!(
                                model = %model_name,
                                attempt = attempt + 1,
                                max_attempts = max_attempts,
                                status = %status,
                                "Transient Gemini error; backing off"
                            );
                            if attempt + 1 < max_attempts {
                                let shift = u32::try_from(attempt).unwrap_or(3).min(4);
                                let delay_secs = cfg
                                    .gemini_retry_base_secs
                                    .saturating_mul(1_u64 << shift)
                                    .min(15);
                                tokio::time::sleep(Duration::from_secs(delay_secs)).await;
                                continue;
                            }
                            break;
                        }

                        // Model not found (404): try fallback model if any.
                        if status == reqwest::StatusCode::NOT_FOUND {
                            tracing::warn!(model = %model_name, "Gemini model returned 404; trying fallback");
                            break;
                        }

                        // Permanent client/auth error (400/401/403): fail immediately.
                        return Err(last_error);
                    }
                    Err(e) => {
                        last_error = anyhow::anyhow!(
                            "Gemini request failed: {}",
                            redact(&e.to_string(), &api_key)
                        );
                        tracing::warn!(
                            model = %model_name,
                            attempt = attempt + 1,
                            max_attempts = max_attempts,
                            error = %last_error,
                            "Transient Gemini network/timeout error"
                        );
                        if attempt + 1 < max_attempts {
                            let shift = u32::try_from(attempt).unwrap_or(3).min(4);
                            let delay_secs = cfg
                                .gemini_retry_base_secs
                                .saturating_mul(1_u64 << shift)
                                .min(15);
                            tokio::time::sleep(Duration::from_secs(delay_secs)).await;
                            continue;
                        }
                        break;
                    }
                }
            }
        }

        Err(last_error)
    }

    #[must_use]
    pub fn build_model_chain(primary: &str, fallbacks: &[String]) -> Vec<String> {
        let mut chain = Vec::new();
        let primary_trim = primary.trim();
        if !primary_trim.is_empty() {
            chain.push(primary_trim.to_owned());
        }
        for fb in fallbacks {
            let trimmed = fb.trim();
            if !trimmed.is_empty() && !chain.iter().any(|m| m.eq_ignore_ascii_case(trimmed)) {
                chain.push(trimmed.to_owned());
            }
        }
        chain
    }

    #[must_use]
    pub fn is_transient_gemini_status(status: reqwest::StatusCode) -> bool {
        matches!(
            status,
            reqwest::StatusCode::TOO_MANY_REQUESTS
                | reqwest::StatusCode::INTERNAL_SERVER_ERROR
                | reqwest::StatusCode::BAD_GATEWAY
                | reqwest::StatusCode::SERVICE_UNAVAILABLE
                | reqwest::StatusCode::GATEWAY_TIMEOUT
        )
    }

    /// True when an error returned by `parse_chat_turn` represents a temporary
    /// upstream Gemini spike or timeout (so webhooks can return 503 for silent
    /// retry instead of spamming the user with failure emails).
    #[must_use]
    pub fn is_transient_ai_error(err: &anyhow::Error) -> bool {
        let msg = err.to_string();
        msg.contains("HTTP 429")
            || msg.contains("HTTP 500")
            || msg.contains("HTTP 502")
            || msg.contains("HTTP 503")
            || msg.contains("HTTP 504")
            || msg.contains("UNAVAILABLE")
            || msg.contains("Gemini request failed:")
    }

    /// Single-shot convenience wrapper used by inbox scans and inbound webhooks.
    pub async fn parse_text_to_events(
        raw_text: &str,
        existing: &[ItineraryEvent],
        source: &str,
    ) -> anyhow::Result<Vec<IncomingEvent>> {
        let outcome = parse_chat_turn(
            raw_text,
            &[],
            &[],
            existing,
            "Upcoming Trip",
            &[],
            false,
            source,
        )
        .await?;
        Ok(outcome.items)
    }

    fn redact(msg: &str, secret: &str) -> String {
        if secret.is_empty() {
            msg.to_owned()
        } else {
            msg.replace(secret, "***")
        }
    }

    fn mock_extract(raw_text: &str, existing: &[ItineraryEvent], source: &str) -> AiParseOutcome {
        let trimmed = raw_text.trim();
        let preview: String = trimmed.chars().take(60).collect();

        if let Some(rest) = trimmed.strip_prefix("CANCEL:") {
            let target_title = rest.trim();
            let matched = existing
                .iter()
                .find(|e| {
                    e.title
                        .to_ascii_lowercase()
                        .contains(&target_title.to_ascii_lowercase())
                })
                .or_else(|| existing.first());
            return AiParseOutcome {
                confidence: "high".to_owned(),
                questions: Vec::new(),
                trip_decision: None,
                items: vec![IncomingEvent {
                    action: "cancel".to_owned(),
                    updates_event_id: matched.map(|e| e.id.clone()),
                    cancel_reason: "Canceled via traveler update".to_owned(),
                    reset_check_in: false,
                    is_delay_or_reschedule: false,
                    event: ItineraryEvent {
                        id: uuid::Uuid::new_v4().to_string(),
                        trip_id: String::new(),
                        title: matched
                            .map(|e| e.title.clone())
                            .unwrap_or_else(|| target_title.to_owned()),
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
                        details: String::new(),
                        event_type: EventType::Activity,
                        source: source.to_owned(),
                        status: EventStatus::Scheduled,
                        status_note: "Canceled via traveler update".to_owned(),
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
                    },
                }],
            };
        }

        let is_uncertain = trimmed.contains("UNCERTAIN") || trimmed.contains("??");
        AiParseOutcome {
            confidence: if is_uncertain {
                "low".to_owned()
            } else {
                "high".to_owned()
            },
            questions: if is_uncertain {
                vec!["Which date and timezone should this event use?".to_owned()]
            } else {
                Vec::new()
            },
            trip_decision: None,
            items: vec![IncomingEvent {
                action: "add".to_owned(),
                updates_event_id: None,
                cancel_reason: String::new(),
                reset_check_in: false,
                is_delay_or_reschedule: false,
                event: ItineraryEvent {
                    id: uuid::Uuid::new_v4().to_string(),
                    trip_id: String::new(),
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
                    details: trimmed.to_owned(),
                    event_type: EventType::Activity,
                    source: source.to_owned(),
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
                },
            }],
        }
    }

    #[cfg(test)]
    mod tests {
        #![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

        use super::*;

        #[test]
        fn parses_gemini_response_with_thought_part_and_missing_fields() {
            let inner = json!({
                "confidence": "medium",
                "questions": ["Is Sam's Apartment on Oct 12 or Oct 13?"],
                "events": [
                    {
                        "action": "add",
                        "updates_event_id": null,
                        "title": "Eurostar London -> Paris",
                        "event_type": "train",
                        "start_time_iso": "2026-10-12T08:31:00Z",
                        "end_time_iso": "2026-10-12T10:47:00Z",
                        "timezone": "Europe/London",
                        "end_timezone": "Europe/Paris",
                        "location_name": "St Pancras International",
                        "address": "",
                        "city": "London, UK",
                        "provider": "Eurostar",
                        "who": "",
                        "booking_ref": "EUR42A",
                        "tracking_url": "https://www.eurostar.com/us-en/travel-info/service-information",
                        "details": "Coach 7 Seat 21"
                    },
                    {
                        "action": "add",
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

            let outcome = parse_gemini_response(&envelope, "ai").unwrap();
            assert_eq!(outcome.confidence, "medium");
            assert_eq!(outcome.questions.len(), 1);
            assert_eq!(outcome.items.len(), 2);

            assert_eq!(outcome.items[0].event.event_type, EventType::Train);
            assert!(outcome.items[0].event.start_time.is_some());
            assert_eq!(outcome.items[0].event.booking_ref, "EUR42A");
            assert!(outcome.items[0]
                .event
                .tracking_url
                .starts_with("https://www.eurostar.com/"));

            // Second event has no start_time — parses cleanly and gets flagged critical.
            assert!(outcome.items[1].event.start_time.is_none());
            assert!(outcome.items[1].event.missing_info().has_critical());
        }

        #[test]
        fn sanitize_tracking_url_allows_trusted_carriers_and_blocks_phishing() {
            // Trusted exact & subdomain HTTPS URLs pass.
            assert_eq!(
                sanitize_tracking_url("https://www.flightaware.com/live/flight/DL123"),
                "https://www.flightaware.com/live/flight/DL123"
            );
            assert_eq!(
                sanitize_tracking_url("https://flixbus.com/track"),
                "https://flixbus.com/track"
            );
            assert_eq!(
                sanitize_tracking_url("https://portalpasazera.pl/en"),
                "https://portalpasazera.pl/en"
            );

            // Phishing lookalikes, non-HTTPS, credentials, and JS URLs are stripped.
            assert!(sanitize_tracking_url("https://evil-flightaware.com/wire-money").is_empty());
            assert!(sanitize_tracking_url("https://phish.example/flightaware.com").is_empty());
            assert!(
                sanitize_tracking_url("http://www.flightaware.com/live/flight/DL123").is_empty()
            );
            assert!(sanitize_tracking_url("https://flightaware.com@evil.example/pay").is_empty());
            assert!(sanitize_tracking_url("javascript:alert(1)").is_empty());
        }

        #[test]
        fn parse_extracted_json_decodes_trip_decision_with_alternatives() {
            let raw = serde_json::json!({
                "confidence": "medium",
                "questions": ["Should I add this Warsaw return flight to your Rome trip, or create a new trip?"],
                "trip_decision": {
                    "action": "existing",
                    "trip_id": "europe-2027",
                    "trip_name": "Rome — Feb 2027",
                    "reason": "Could be the return leg of Rome — Feb 2027, though no stays are booked in between yet.",
                    "alternatives": ["Create new trip: Warsaw — Mar 2027"]
                },
                "events": [
                    {
                        "action": "add",
                        "title": "Flight WAW -> ORD",
                        "event_type": "flight",
                        "start_time_iso": "2027-03-15T11:30:00Z",
                        "timezone": "Europe/Warsaw",
                        "end_timezone": "America/Chicago",
                        "location_name": "Warsaw Chopin Airport (WAW)",
                        "city": "Warsaw, Poland",
                        "provider": "LOT Polish Airlines",
                        "tracking_number": "LO 3"
                    }
                ]
            })
            .to_string();

            let outcome = parse_extracted_json(&raw, "email").unwrap();
            assert_eq!(outcome.confidence, "medium");
            let td = outcome.trip_decision.unwrap();
            assert_eq!(td.action, "existing");
            assert_eq!(td.trip_id.as_deref(), Some("europe-2027"));
            assert_eq!(td.trip_name, "Rome — Feb 2027");
            assert_eq!(td.alternatives, vec!["Create new trip: Warsaw — Mar 2027"]);
        }

        #[test]
        fn lookback_filter_prunes_old_trips_and_events_while_keeping_recent_and_undated() {
            use chrono::TimeZone;

            let now = Utc.with_ymd_and_hms(2026, 12, 4, 12, 0, 0).unwrap();
            let old_trip = Trip {
                id: "old-2025".to_owned(),
                name: "Old 2025 Trip".to_owned(),
                start_date: "2025-04-01".to_owned(),
                end_date: "2025-04-15".to_owned(),
                notes: String::new(),
                ai_context: String::new(),
                share_token: String::new(),
                share_hide_private_notes: true,
                parent_trip_id: String::new(),
            };
            let recent_trip = Trip {
                id: "recent-2026".to_owned(),
                name: "Recent Summer 2026".to_owned(),
                start_date: "2026-08-01".to_owned(),
                end_date: "2026-08-10".to_owned(),
                notes: String::new(),
                ai_context: String::new(),
                share_token: String::new(),
                share_hide_private_notes: true,
                parent_trip_id: String::new(),
            };
            let undated_trip = Trip {
                id: "new-trip".to_owned(),
                name: "Upcoming Trip".to_owned(),
                start_date: String::new(),
                end_date: String::new(),
                notes: String::new(),
                ai_context: String::new(),
                share_token: String::new(),
                share_hide_private_notes: true,
                parent_trip_id: String::new(),
            };

            let mk_event = |id: &str, trip_id: &str, start: Option<DateTime<Utc>>| ItineraryEvent {
                id: id.to_owned(),
                trip_id: trip_id.to_owned(),
                title: id.to_owned(),
                start_time: start,
                end_time: start,
                timezone: "UTC".to_owned(),
                end_timezone: String::new(),
                location_name: String::new(),
                address: String::new(),
                city: String::new(),
                provider: String::new(),
                who: String::new(),
                booking_ref: String::new(),
                tracking_number: String::new(),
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
            };

            let events = vec![
                mk_event(
                    "ev-old",
                    "old-2025",
                    Some(Utc.with_ymd_and_hms(2025, 4, 2, 10, 0, 0).unwrap()),
                ),
                mk_event(
                    "ev-recent",
                    "recent-2026",
                    Some(Utc.with_ymd_and_hms(2026, 8, 2, 10, 0, 0).unwrap()),
                ),
                mk_event("ev-undated", "new-trip", None),
            ];
            let trips = vec![old_trip, recent_trip, undated_trip];

            let (kept_events, kept_trips) = filter_context_by_lookback(&events, &trips, now, 180);
            assert_eq!(kept_events.len(), 2);
            assert!(kept_events.iter().all(|e| e.id != "ev-old"));
            assert_eq!(kept_trips.len(), 2);
            assert!(kept_trips.iter().all(|t| t.id != "old-2025"));

            // 0 disables lookback pruning completely.
            let (all_events, all_trips) = filter_context_by_lookback(&events, &trips, now, 0);
            assert_eq!(all_events.len(), 3);
            assert_eq!(all_trips.len(), 3);
        }

        #[test]
        fn model_chain_deduplicates_and_transient_error_classifier_works() {
            let chain = build_model_chain(
                "gemini-3.5-flash-lite",
                &[
                    "gemini-3.5-flash-lite".to_owned(),
                    "gemini-3.1-flash-lite".to_owned(),
                    " ".to_owned(),
                    "gemini-flash-lite-latest".to_owned(),
                ],
            );
            assert_eq!(
                chain,
                vec![
                    "gemini-3.5-flash-lite".to_owned(),
                    "gemini-3.1-flash-lite".to_owned(),
                    "gemini-flash-lite-latest".to_owned(),
                ]
            );

            assert!(is_transient_gemini_status(
                reqwest::StatusCode::SERVICE_UNAVAILABLE
            ));
            assert!(is_transient_gemini_status(
                reqwest::StatusCode::TOO_MANY_REQUESTS
            ));
            assert!(!is_transient_gemini_status(
                reqwest::StatusCode::BAD_REQUEST
            ));

            assert!(is_transient_ai_error(&anyhow::anyhow!(
                "Gemini API HTTP 503 Service Unavailable: UNAVAILABLE"
            )));
            assert!(is_transient_ai_error(&anyhow::anyhow!(
                "Gemini request failed: operation timed out"
            )));
            assert!(!is_transient_ai_error(&anyhow::anyhow!(
                "Gemini API HTTP 400 Bad Request: invalid schema"
            )));
        }

        #[test]
        fn response_schema_requires_trip_decision_and_metadata_fields() {
            let schema = response_schema();
            let top_req = schema["required"].as_array().unwrap();
            assert!(top_req.iter().any(|v| v == "trip_decision"));
            let td_req = schema["properties"]["trip_decision"]["required"]
                .as_array()
                .unwrap();
            for field in ["rename_to", "ai_context_update", "start_date", "end_date"] {
                assert!(
                    td_req.iter().any(|v| v == field),
                    "trip_decision.required must include {field}"
                );
            }
        }
    }
}
