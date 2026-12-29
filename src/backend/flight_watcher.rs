//! Deterministic flight status watcher (Slice 6):
//! polls an external flight-status API ONLY during active flight windows
//! (3h before departure through 4h after scheduled arrival), detects real
//! state changes (delay >= 15 min, diversion, cancellation, landing), caches
//! live aircraft coordinates for the embedded map, and emits subscriber pushes.

use std::collections::HashMap;
use std::sync::Arc;
use std::time::Duration;

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use tokio::sync::RwLock;

use crate::backend::checkin_push::dispatch_web_pushes;
use crate::backend::database::server_db::ItineraryDb;
use crate::models::{
    CheckInStatus, EventStatus, EventType, ItineraryEvent, PushNotice, PushSubscriptionRecord,
    PushSubscriptionRole,
};

/// Minimum ETA shift (minutes) before alerting subscribers of a delay/holding pattern.
pub const DELAY_ALERT_THRESHOLD_MINS: i64 = 15;

/// Maximum number of live aircraft breadcrumbs retained per flight snapshot.
const MAX_TRACK_POINTS: usize = 120;

/// Single observed aircraft position along a flight's actual path.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct FlightTrackPoint {
    pub lat: f64,
    pub lon: f64,
    pub timestamp: DateTime<Utc>,
}

/// Cached live flight telemetry for one itinerary event.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct LiveFlightSnapshot {
    pub flight_code: String,
    #[serde(default)]
    pub operating_callsign: Option<String>,
    #[serde(default)]
    pub aircraft_type: Option<String>,
    /// Normalized lowercase status (`"scheduled"`, `"en_route"`, `"landed"`, `"diverted"`, `"canceled"`).
    pub status: String,
    #[serde(default)]
    pub raw_status: Option<String>,
    #[serde(default)]
    pub actual_departure: Option<DateTime<Utc>>,
    #[serde(default)]
    pub scheduled_arrival: Option<DateTime<Utc>>,
    pub estimated_arrival: Option<DateTime<Utc>>,
    #[serde(default)]
    pub actual_arrival: Option<DateTime<Utc>>,
    /// Arrival delay in seconds (negative = early, e.g. `-1200` = 20 minutes early).
    #[serde(default)]
    pub arrival_delay_secs: Option<i64>,
    #[serde(default)]
    pub progress_percent: Option<u8>,
    #[serde(default)]
    pub departure_gate: Option<String>,
    #[serde(default)]
    pub departure_terminal: Option<String>,
    #[serde(default)]
    pub arrival_gate: Option<String>,
    #[serde(default)]
    pub arrival_terminal: Option<String>,
    #[serde(default)]
    pub baggage_claim: Option<String>,
    #[serde(default)]
    pub route_distance_mi: Option<u32>,
    pub diverted_to: Option<String>,
    pub latitude: Option<f64>,
    pub longitude: Option<f64>,
    #[serde(default)]
    pub heading: Option<f64>,
    #[serde(default)]
    pub altitude_ft: Option<i32>,
    #[serde(default)]
    pub groundspeed_kts: Option<i32>,
    #[serde(default)]
    pub position_timestamp: Option<DateTime<Utc>>,
    #[serde(default)]
    pub track_points: Vec<FlightTrackPoint>,
    pub fetched_at: DateTime<Utc>,
}

/// Shared in-memory cache of live flight snapshots keyed by `event.id`.
#[derive(Clone, Default)]
pub struct FlightStatusCache {
    inner: Arc<RwLock<HashMap<String, LiveFlightSnapshot>>>,
}

impl FlightStatusCache {
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    pub async fn get(&self, event_id: &str) -> Option<LiveFlightSnapshot> {
        self.inner.read().await.get(event_id).cloned()
    }

    pub async fn set(&self, event_id: String, snap: LiveFlightSnapshot) {
        self.inner.write().await.insert(event_id, snap);
    }
}

/// Pure gate: returns `true` ONLY when `ev` is an active, non-canceled flight
/// within [start_time - 3h, end_time + 4h] and not yet marked Arrived.
#[must_use]
pub fn is_in_active_flight_window(ev: &ItineraryEvent, now: DateTime<Utc>) -> bool {
    if ev.event_type != EventType::Flight
        || ev.status == EventStatus::Canceled
        || ev.check_in_status == CheckInStatus::Arrived
    {
        return false;
    }
    let Some(start) = ev.start_time else {
        return false;
    };
    let end = ev.end_time.unwrap_or(start + chrono::Duration::hours(4));
    now >= start - chrono::Duration::hours(3) && now <= end + chrono::Duration::hours(4)
}

/// Extract a compact carrier+number flight identifier (e.g. `"AA4548"`).
#[must_use]
pub fn extract_flight_code(ev: &ItineraryEvent) -> Option<String> {
    let raw = format!("{} {}", ev.tracking_number, ev.title);
    let tokens: Vec<&str> = raw.split_whitespace().collect();
    for i in 0..tokens.len() {
        let t = tokens[i].trim_matches(|c: char| !c.is_ascii_alphanumeric());
        // Joined form like "AA4548" or "DL182"
        if t.len() >= 3
            && t.len() <= 6
            && t[..2].chars().all(|c| c.is_ascii_uppercase())
            && t[2..].chars().all(|c| c.is_ascii_digit())
        {
            return Some(t.to_owned());
        }
        // Split form like "AA" "4548"
        if t.len() == 2 && t.chars().all(|c| c.is_ascii_uppercase()) {
            if let Some(next) = tokens.get(i + 1) {
                let digits = next.trim_matches(|c: char| !c.is_ascii_digit());
                if !digits.is_empty() && digits.len() <= 4 {
                    return Some(format!("{t}{digits}"));
                }
            }
        }
    }
    None
}

fn fmt_local_eta(dt: DateTime<Utc>, ev: &ItineraryEvent) -> String {
    let tz_raw = if ev.end_timezone.trim().is_empty() {
        ev.timezone.as_str()
    } else {
        ev.end_timezone.as_str()
    };
    let tz = tz_raw
        .parse::<chrono_tz::Tz>()
        .unwrap_or(chrono_tz::America::New_York);
    dt.with_timezone(&tz).format("%-I:%M %p %Z").to_string()
}

/// Pure, deterministic state-transition evaluator: returns `Some(PushNotice)`
/// only when a meaningful flight event occurs (diversion, cancellation, >=15m
/// ETA shift, or landing) compared to `prev` / scheduled arrival.
#[must_use]
pub fn evaluate_flight_update(
    ev: &ItineraryEvent,
    prev: Option<&LiveFlightSnapshot>,
    next: &LiveFlightSnapshot,
) -> Option<PushNotice> {
    let status = next.status.to_lowercase();
    let prev_status = prev.map(|p| p.status.to_lowercase()).unwrap_or_default();

    // 1. Diversion (highest priority).
    if let Some(ref dest) = next.diverted_to {
        let changed = prev.and_then(|p| p.diverted_to.as_deref()) != Some(dest.as_str());
        if changed && !dest.trim().is_empty() {
            return Some(PushNotice {
                id: uuid::Uuid::new_v4().to_string(),
                title: "Flight Diverted".to_owned(),
                body: format!("{} has been diverted to {}.", ev.title, dest.trim()),
                url: format!("/?event={}", ev.id),
                tag: "itinerary-flight-alert".to_owned(),
                image: None,
                created_at: next.fetched_at,
            });
        }
    }

    // 2. Cancellation.
    if (status == "canceled" || status == "cancelled")
        && prev_status != "canceled"
        && prev_status != "cancelled"
    {
        return Some(PushNotice {
            id: uuid::Uuid::new_v4().to_string(),
            title: "Flight Canceled".to_owned(),
            body: format!("{} has been canceled.", ev.title),
            url: format!("/?event={}", ev.id),
            tag: "itinerary-flight-alert".to_owned(),
            image: None,
            created_at: next.fetched_at,
        });
    }

    // 3. Landed / Arrived.
    if (status == "landed" || status == "arrived")
        && prev_status != "landed"
        && prev_status != "arrived"
    {
        return Some(PushNotice {
            id: uuid::Uuid::new_v4().to_string(),
            title: "Flight Landed".to_owned(),
            body: format!(
                "{} has landed — waiting for traveler arrival confirmation.",
                ev.title
            ),
            url: format!("/?event={}", ev.id),
            tag: "itinerary-flight-alert".to_owned(),
            image: None,
            created_at: next.fetched_at,
        });
    }

    // 4. Delay / Holding pattern (ETA shifted by >= DELAY_ALERT_THRESHOLD_MINS).
    if let Some(new_eta) = next.estimated_arrival {
        let baseline = prev.and_then(|p| p.estimated_arrival).or(ev.end_time);
        if let Some(base) = baseline {
            let delta_mins = (new_eta - base).num_minutes();
            if delta_mins >= DELAY_ALERT_THRESHOLD_MINS {
                return Some(PushNotice {
                    id: uuid::Uuid::new_v4().to_string(),
                    title: "Flight Delayed".to_owned(),
                    body: format!(
                        "{} is delayed by ~{} min — new ETA {}.",
                        ev.title,
                        delta_mins,
                        fmt_local_eta(new_eta, ev)
                    ),
                    url: format!("/?event={}", ev.id),
                    tag: "itinerary-flight-alert".to_owned(),
                    image: None,
                    created_at: next.fetched_at,
                });
            }
        }
    }

    None
}

/// Extract an operating regional carrier ICAO callsign (e.g. `"RPA4368"`) when
/// `ev.details` or `ev.provider` mentions `"Operated by Republic Airways"` / etc.
#[must_use]
pub fn extract_operating_callsign(ev: &ItineraryEvent, marketing_code: &str) -> Option<String> {
    let digits: String = marketing_code
        .chars()
        .skip_while(|c| !c.is_ascii_digit())
        .take_while(char::is_ascii_digit)
        .collect();
    if digits.is_empty() {
        return None;
    }
    let hay = format!("{} {} {}", ev.provider, ev.details, ev.title).to_lowercase();
    const REGIONAL_OPERATORS: &[(&str, &str)] = &[
        ("republic", "RPA"),
        ("skywest", "SKW"),
        ("endeavor", "EDV"),
        ("envoy", "ENY"),
        ("psa airlines", "JIA"),
        ("mesa", "ASH"),
        ("piedmont", "PDT"),
        ("horizon", "QXE"),
        ("commuteair", "UCA"),
        ("gojet", "GJS"),
        ("air wisconsin", "AWI"),
        ("jazz aviation", "JZA"),
    ];
    for (needle, icao) in REGIONAL_OPERATORS {
        if hay.contains(needle) {
            return Some(format!("{icao}{digits}"));
        }
    }
    None
}

/// Extract `(origin_iata, dest_iata)` from titles like `"Flight CHS -> LGA"` or `"JFK → FCO"`.
#[must_use]
pub fn extract_route_airports(ev: &ItineraryEvent) -> Option<(String, String)> {
    let tokens: Vec<&str> = ev.title.split_whitespace().collect();
    for (i, tok) in tokens.iter().enumerate() {
        let is_arrow = matches!(*tok, "->" | "→" | "-" | "to" | "TO");
        if is_arrow && i > 0 && i + 1 < tokens.len() {
            let from = tokens[i - 1].trim_matches(|c: char| !c.is_ascii_alphabetic());
            let to = tokens[i + 1].trim_matches(|c: char| !c.is_ascii_alphabetic());
            if from.len() == 3
                && to.len() == 3
                && from.chars().all(|c| c.is_ascii_uppercase())
                && to.chars().all(|c| c.is_ascii_uppercase())
            {
                return Some((from.to_owned(), to.to_owned()));
            }
        }
    }
    None
}

fn parse_rfc3339_field(obj: &serde_json::Value, keys: &[&str]) -> Option<DateTime<Utc>> {
    for key in keys {
        if let Some(dt) = obj
            .get(*key)
            .and_then(serde_json::Value::as_str)
            .and_then(|s| DateTime::parse_from_rfc3339(s).ok())
            .map(|d| d.with_timezone(&Utc))
        {
            return Some(dt);
        }
    }
    None
}

fn non_empty_str(obj: &serde_json::Value, key: &str) -> Option<String> {
    obj.get(key)
        .and_then(serde_json::Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToOwned::to_owned)
}

/// Choose the flight entry from AeroAPI's `flights` array that actually matches
/// `ev` (by route IATA codes, active `en_route` state, and scheduled departure
/// proximity) instead of blindly picking `flights[0]` (which is often tomorrow's
/// scheduled flight).
#[must_use]
pub fn select_best_aeroapi_flight<'a>(
    flights: &'a [serde_json::Value],
    ev: &ItineraryEvent,
    now: DateTime<Utc>,
) -> Option<&'a serde_json::Value> {
    let route = extract_route_airports(ev);
    let target_start = ev.start_time.unwrap_or(now);

    flights.iter().max_by_key(|f| {
        let mut score: i64 = 0;
        let raw_status = f
            .get("status")
            .and_then(serde_json::Value::as_str)
            .unwrap_or("")
            .to_lowercase();
        let has_live_pos = f
            .get("last_position")
            .and_then(|p| p.get("latitude"))
            .and_then(serde_json::Value::as_f64)
            .is_some();

        if raw_status.contains("en route") {
            score += 45;
            if has_live_pos {
                score += 25;
            }
        } else if has_live_pos {
            score += 10;
        }

        if let Some((ref orig, ref dest)) = route {
            let f_orig = f
                .get("origin")
                .and_then(|o| o.get("code_iata").or_else(|| o.get("code")))
                .and_then(serde_json::Value::as_str)
                .unwrap_or("");
            let f_dest = f
                .get("destination")
                .and_then(|d| d.get("code_iata").or_else(|| d.get("code")))
                .and_then(serde_json::Value::as_str)
                .unwrap_or("");
            if f_orig.eq_ignore_ascii_case(orig) && f_dest.eq_ignore_ascii_case(dest) {
                score += 60;
            } else if !f_orig.is_empty() && !f_dest.is_empty() {
                score -= 30;
            }
        }

        if let Some(sched) = parse_rfc3339_field(
            f,
            &["actual_off", "actual_out", "scheduled_out", "scheduled_off"],
        ) {
            let diff_hours = (sched - target_start).num_minutes().abs() / 60;
            if diff_hours <= 12 {
                score += 40 - diff_hours * 3;
            } else {
                score -= 60 + diff_hours.min(72);
            }
        }
        score
    })
}

/// Pure AeroAPI v4 JSON parser: extracts every useful telemetry field and
/// preserves accumulated live track breadcrumbs across polls.
#[must_use]
pub fn parse_aeroapi_flight(
    flight: &serde_json::Value,
    flight_code: &str,
    fetched_at: DateTime<Utc>,
    prev: Option<&LiveFlightSnapshot>,
) -> LiveFlightSnapshot {
    let raw_status_orig = non_empty_str(flight, "status");
    let raw_status = raw_status_orig
        .as_deref()
        .unwrap_or("scheduled")
        .to_lowercase();
    let status = if flight
        .get("cancelled")
        .and_then(serde_json::Value::as_bool)
        .unwrap_or(false)
    {
        "canceled".to_owned()
    } else if flight
        .get("diverted")
        .and_then(serde_json::Value::as_bool)
        .unwrap_or(false)
    {
        "diverted".to_owned()
    } else if raw_status.contains("arrived") || raw_status.contains("landed") {
        "landed".to_owned()
    } else if raw_status.contains("en route") {
        "en_route".to_owned()
    } else {
        "scheduled".to_owned()
    };

    let actual_departure = parse_rfc3339_field(flight, &["actual_off", "actual_out"]);
    let scheduled_arrival = parse_rfc3339_field(flight, &["scheduled_in", "scheduled_on"]);
    let estimated_arrival = parse_rfc3339_field(flight, &["estimated_in", "estimated_on"]);
    let actual_arrival = parse_rfc3339_field(flight, &["actual_in", "actual_on"]);
    let arrival_delay_secs = flight
        .get("arrival_delay")
        .and_then(serde_json::Value::as_i64)
        .or_else(
            || match (estimated_arrival.or(actual_arrival), scheduled_arrival) {
                (Some(est), Some(sched)) => Some((est - sched).num_seconds()),
                _ => None,
            },
        );
    let progress_percent = flight
        .get("progress_percent")
        .and_then(serde_json::Value::as_u64)
        .map(|p| p.min(100) as u8);

    let operating_callsign = non_empty_str(flight, "ident_icao")
        .or_else(|| non_empty_str(flight, "ident"))
        .filter(|id| !id.eq_ignore_ascii_case(flight_code));
    let aircraft_type = non_empty_str(flight, "aircraft_type");
    let departure_gate = non_empty_str(flight, "gate_origin");
    let departure_terminal = non_empty_str(flight, "terminal_origin");
    let arrival_gate = non_empty_str(flight, "gate_destination");
    let arrival_terminal = non_empty_str(flight, "terminal_destination");
    let baggage_claim = non_empty_str(flight, "baggage_claim");
    let route_distance_mi = flight
        .get("route_distance")
        .and_then(serde_json::Value::as_u64)
        .and_then(|v| u32::try_from(v).ok());

    let diverted_to = if status == "diverted" {
        flight
            .get("destination")
            .and_then(|d| d.get("code_iata").or_else(|| d.get("code")))
            .and_then(serde_json::Value::as_str)
            .map(ToOwned::to_owned)
    } else {
        None
    };

    let last_pos = flight.get("last_position");
    let latitude = last_pos
        .and_then(|p| p.get("latitude"))
        .and_then(serde_json::Value::as_f64);
    let longitude = last_pos
        .and_then(|p| p.get("longitude"))
        .and_then(serde_json::Value::as_f64);
    let heading = last_pos
        .and_then(|p| p.get("heading"))
        .and_then(serde_json::Value::as_f64);
    // AeroAPI v4 reports `last_position.altitude` in hundreds of feet (e.g. 221 = 22,100 ft).
    let altitude_ft = last_pos
        .and_then(|p| p.get("altitude"))
        .and_then(serde_json::Value::as_i64)
        .and_then(|v| i32::try_from(v.saturating_mul(100)).ok());
    let groundspeed_kts = last_pos
        .and_then(|p| p.get("groundspeed"))
        .and_then(serde_json::Value::as_i64)
        .and_then(|v| i32::try_from(v).ok());
    let position_timestamp = last_pos.and_then(|p| parse_rfc3339_field(p, &["timestamp"]));

    let mut track_points = prev.map(|p| p.track_points.clone()).unwrap_or_default();
    if let (Some(lat), Some(lon)) = (latitude, longitude) {
        let should_append = track_points
            .last()
            .is_none_or(|last| (last.lat - lat).abs() > 0.01 || (last.lon - lon).abs() > 0.01);
        if should_append {
            track_points.push(FlightTrackPoint {
                lat,
                lon,
                timestamp: position_timestamp.unwrap_or(fetched_at),
            });
            if track_points.len() > MAX_TRACK_POINTS {
                let overflow = track_points.len() - MAX_TRACK_POINTS;
                track_points.drain(0..overflow);
            }
        }
    }

    LiveFlightSnapshot {
        flight_code: flight_code.to_owned(),
        operating_callsign,
        aircraft_type,
        status,
        raw_status: raw_status_orig,
        actual_departure,
        scheduled_arrival,
        estimated_arrival,
        actual_arrival,
        arrival_delay_secs,
        progress_percent,
        departure_gate,
        departure_terminal,
        arrival_gate,
        arrival_terminal,
        baggage_claim,
        route_distance_mi,
        diverted_to,
        latitude,
        longitude,
        heading,
        altitude_ft,
        groundspeed_kts,
        position_timestamp,
        track_points,
        fetched_at,
    }
}

/// Poll FlightAware AeroAPI v4 for a single flight identifier when
/// `FLIGHTAWARE_API_KEY` is configured.
async fn fetch_aeroapi_snapshot(
    client: &reqwest::Client,
    api_key: &str,
    flight_code: &str,
    ev: &ItineraryEvent,
    prev: Option<&LiveFlightSnapshot>,
) -> Option<LiveFlightSnapshot> {
    let safe_code: String = flight_code
        .chars()
        .filter(char::is_ascii_alphanumeric)
        .collect();
    if safe_code.is_empty() {
        return None;
    }
    let url = format!("https://aeroapi.flightaware.com/aeroapi/flights/{safe_code}");
    let resp = client
        .get(&url)
        .header("x-apikey", api_key)
        .send()
        .await
        .ok()?;
    if !resp.status().is_success() {
        return None;
    }
    let body: serde_json::Value = resp.json().await.ok()?;
    let flights = body.get("flights")?.as_array()?;
    let now = Utc::now();
    let flight = select_best_aeroapi_flight(flights, ev, now)?;
    Some(parse_aeroapi_flight(flight, flight_code, now, prev))
}

/// Spawn the background flight-status watcher loop (no-op unless
/// `FLIGHTAWARE_API_KEY` is set in the environment).
pub fn spawn_flight_watcher(db: Arc<dyn ItineraryDb>, cache: FlightStatusCache) {
    let api_key = std::env::var("FLIGHTAWARE_API_KEY")
        .ok()
        .map(|s| s.trim().to_owned())
        .filter(|s| !s.is_empty());
    let Some(api_key) = api_key else {
        tracing::info!("FLIGHTAWARE_API_KEY not set; flight status watcher disabled.");
        return;
    };
    let Ok(client) = reqwest::Client::builder()
        .timeout(Duration::from_secs(15))
        .build()
    else {
        return;
    };
    tokio::spawn(async move {
        // Poll every 120s so en-route aircraft position & ETA stay fresh (still 0 API calls when no flight is active).
        let mut interval = tokio::time::interval(Duration::from_secs(120));
        loop {
            interval.tick().await;
            let now = Utc::now();
            let events = db.get_events().await.unwrap_or_default();
            for ev in events {
                if !is_in_active_flight_window(&ev, now) {
                    continue;
                }
                let Some(code) = extract_flight_code(&ev) else {
                    continue;
                };
                let prev = cache.get(&ev.id).await;
                let mut next =
                    fetch_aeroapi_snapshot(&client, &api_key, &code, &ev, prev.as_ref()).await;
                // Fallback to regional operating callsign (e.g. RPA4368 for "Operated by Republic Airways")
                // if the marketing flight code returned no entry or lacked live ADS-B coordinates.
                let needs_op_fallback = next
                    .as_ref()
                    .is_none_or(|s| s.latitude.is_none() || s.longitude.is_none());
                if needs_op_fallback {
                    if let Some(op_code) = extract_operating_callsign(&ev, &code) {
                        if let Some(op_snap) =
                            fetch_aeroapi_snapshot(&client, &api_key, &op_code, &ev, prev.as_ref())
                                .await
                        {
                            if next.is_none()
                                || (op_snap.latitude.is_some() && op_snap.longitude.is_some())
                            {
                                next = Some(op_snap);
                            }
                        }
                    }
                }
                let Some(next) = next else {
                    continue;
                };
                if let Some(notice) = evaluate_flight_update(&ev, prev.as_ref(), &next) {
                    let _ = db.set_latest_push_notice(notice).await;
                    let family_subs: Vec<PushSubscriptionRecord> = db
                        .get_push_subscriptions()
                        .await
                        .unwrap_or_default()
                        .into_iter()
                        .filter(|s| s.role == PushSubscriptionRole::Family)
                        .collect();
                    let (_, expired) =
                        dispatch_web_pushes(&family_subs, &format!("flight:{code}")).await;
                    for dead in expired {
                        let _ = db.remove_push_subscription(&dead).await;
                    }
                }
                cache.set(ev.id.clone(), next).await;
            }
        }
    });
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used)]

    use chrono::TimeZone;

    use super::*;

    fn sample_flight() -> ItineraryEvent {
        ItineraryEvent {
            id: "flt-42".to_owned(),
            trip_id: "trip-1".to_owned(),
            title: "Flight LGA -> CHS".to_owned(),
            start_time: Some(Utc.with_ymd_and_hms(2026, 12, 19, 14, 43, 0).unwrap()),
            end_time: Some(Utc.with_ymd_and_hms(2026, 12, 19, 17, 8, 0).unwrap()),
            timezone: "America/New_York".to_owned(),
            end_timezone: "America/New_York".to_owned(),
            location_name: "Charleston Airport".to_owned(),
            address: String::new(),
            city: "Charleston, SC".to_owned(),
            provider: "American Airlines".to_owned(),
            who: String::new(),
            booking_ref: String::new(),
            tracking_number: "AA 4548".to_owned(),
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
    fn active_flight_window_only_polls_around_flight_times() {
        let ev = sample_flight();
        let day_before = Utc.with_ymd_and_hms(2026, 12, 18, 12, 0, 0).unwrap();
        let two_hrs_before = Utc.with_ymd_and_hms(2026, 12, 19, 12, 43, 0).unwrap();
        let mid_flight = Utc.with_ymd_and_hms(2026, 12, 19, 16, 0, 0).unwrap();
        let day_after = Utc.with_ymd_and_hms(2026, 12, 20, 12, 0, 0).unwrap();

        assert!(!is_in_active_flight_window(&ev, day_before));
        assert!(is_in_active_flight_window(&ev, two_hrs_before));
        assert!(is_in_active_flight_window(&ev, mid_flight));
        assert!(!is_in_active_flight_window(&ev, day_after));
        assert_eq!(extract_flight_code(&ev).as_deref(), Some("AA4548"));
    }

    #[test]
    fn detects_delay_diversion_and_landing_without_duplicate_alerts() {
        let ev = sample_flight();
        let t0 = Utc.with_ymd_and_hms(2026, 12, 19, 16, 0, 0).unwrap();

        // 10-minute shift -> below 15-min threshold, stays quiet.
        let minor = LiveFlightSnapshot {
            flight_code: "AA4548".to_owned(),
            operating_callsign: None,
            aircraft_type: None,
            status: "en_route".to_owned(),
            raw_status: Some("En Route / On Time".to_owned()),
            actual_departure: None,
            scheduled_arrival: None,
            estimated_arrival: Some(Utc.with_ymd_and_hms(2026, 12, 19, 17, 18, 0).unwrap()),
            actual_arrival: None,
            arrival_delay_secs: Some(600),
            progress_percent: Some(50),
            departure_gate: None,
            departure_terminal: None,
            arrival_gate: None,
            arrival_terminal: None,
            baggage_claim: None,
            route_distance_mi: None,
            diverted_to: None,
            latitude: Some(36.0),
            longitude: Some(-78.0),
            heading: Some(25.0),
            altitude_ft: Some(28000),
            groundspeed_kts: Some(440),
            position_timestamp: Some(t0),
            track_points: Vec::new(),
            fetched_at: t0,
        };
        assert!(evaluate_flight_update(&ev, None, &minor).is_none());

        // 30-minute holding pattern delay -> triggers Flight Delayed push!
        let delayed = LiveFlightSnapshot {
            estimated_arrival: Some(Utc.with_ymd_and_hms(2026, 12, 19, 17, 38, 0).unwrap()),
            ..minor.clone()
        };
        let alert = evaluate_flight_update(&ev, Some(&minor), &delayed).unwrap();
        assert_eq!(alert.title, "Flight Delayed");
        assert!(alert.body.contains("delayed"));
        assert_eq!(alert.url, "/?event=flt-42");

        // Same ETA on next poll -> no duplicate alert.
        assert!(evaluate_flight_update(&ev, Some(&delayed), &delayed).is_none());

        // Diversion -> triggers Flight Diverted push!
        let diverted = LiveFlightSnapshot {
            status: "diverted".to_owned(),
            diverted_to: Some("SAV".to_owned()),
            ..delayed.clone()
        };
        let div_alert = evaluate_flight_update(&ev, Some(&delayed), &diverted).unwrap();
        assert_eq!(div_alert.title, "Flight Diverted");
        assert!(div_alert.body.contains("SAV"));

        // Landed -> triggers Flight Landed push once.
        let landed = LiveFlightSnapshot {
            status: "landed".to_owned(),
            diverted_to: None,
            ..delayed.clone()
        };
        let land_alert = evaluate_flight_update(&ev, Some(&delayed), &landed).unwrap();
        assert_eq!(land_alert.title, "Flight Landed");
        assert!(evaluate_flight_update(&ev, Some(&landed), &landed).is_none());
    }

    #[test]
    fn extracts_regional_operating_callsign_and_route_airports() {
        let mut ev = sample_flight();
        ev.title = "Flight CHS -> LGA".to_owned();
        ev.tracking_number = "AA 4368".to_owned();
        ev.details = "Operated by Republic Airways as American Eagle".to_owned();

        assert_eq!(extract_flight_code(&ev).as_deref(), Some("AA4368"));
        assert_eq!(
            extract_operating_callsign(&ev, "AA4368").as_deref(),
            Some("RPA4368")
        );
        assert_eq!(
            extract_route_airports(&ev),
            Some(("CHS".to_owned(), "LGA".to_owned()))
        );
    }

    #[test]
    fn selects_active_en_route_flight_over_tomorrows_scheduled_first_entry() {
        let mut ev = sample_flight();
        ev.title = "Flight CHS -> LGA".to_owned();
        ev.start_time = Some(Utc.with_ymd_and_hms(2026, 12, 28, 22, 26, 0).unwrap());
        ev.end_time = Some(Utc.with_ymd_and_hms(2026, 12, 29, 0, 30, 0).unwrap());
        let now = Utc.with_ymd_and_hms(2026, 12, 28, 23, 41, 0).unwrap();

        let flights = vec![
            serde_json::json!({
                "ident_icao": "RPA4368",
                "status": "Scheduled",
                "scheduled_out": "2026-12-29T22:26:00Z",
                "origin": { "code_iata": "CHS" },
                "destination": { "code_iata": "LGA" },
                "last_position": null
            }),
            serde_json::json!({
                "ident_icao": "RPA4368",
                "aircraft_type": "E170",
                "status": "En Route / On Time",
                "actual_out": "2026-12-28T22:26:00Z",
                "scheduled_in": "2026-12-29T00:30:00Z",
                "estimated_in": "2026-12-29T00:10:00Z",
                "arrival_delay": -1200,
                "progress_percent": 83,
                "gate_origin": "B9",
                "gate_destination": "29",
                "route_distance": 643,
                "origin": { "code_iata": "CHS" },
                "destination": { "code_iata": "LGA" },
                "last_position": {
                    "latitude": 39.25,
                    "longitude": -75.40,
                    "heading": 32.0,
                    "altitude": 221,
                    "groundspeed": 455,
                    "timestamp": "2026-12-28T23:41:00Z"
                }
            }),
        ];

        let chosen = select_best_aeroapi_flight(&flights, &ev, now).unwrap();
        let snap1 = parse_aeroapi_flight(chosen, "AA4368", now, None);
        assert_eq!(snap1.status, "en_route");
        assert_eq!(snap1.operating_callsign.as_deref(), Some("RPA4368"));
        assert_eq!(snap1.aircraft_type.as_deref(), Some("E170"));
        assert_eq!(snap1.departure_gate.as_deref(), Some("B9"));
        assert_eq!(snap1.arrival_gate.as_deref(), Some("29"));
        assert_eq!(snap1.arrival_delay_secs, Some(-1200));
        assert_eq!(snap1.progress_percent, Some(83));
        assert_eq!(snap1.altitude_ft, Some(22100));
        assert_eq!(snap1.groundspeed_kts, Some(455));
        assert_eq!(snap1.heading, Some(32.0));
        assert_eq!(snap1.latitude, Some(39.25));
        assert_eq!(snap1.longitude, Some(-75.40));
        assert_eq!(snap1.track_points.len(), 1);

        // Next poll with new coordinates appends a breadcrumb without duplicating old ones.
        let mut next_flight = chosen.clone();
        next_flight["last_position"]["latitude"] = serde_json::json!(39.85);
        next_flight["last_position"]["longitude"] = serde_json::json!(-74.95);
        let t2 = Utc.with_ymd_and_hms(2026, 12, 28, 23, 45, 0).unwrap();
        let snap2 = parse_aeroapi_flight(&next_flight, "AA4368", t2, Some(&snap1));
        assert_eq!(snap2.track_points.len(), 2);
        assert_eq!(snap2.track_points[0].lat, 39.25);
        assert_eq!(snap2.track_points[1].lat, 39.85);
    }
}
