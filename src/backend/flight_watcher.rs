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

/// Cached live flight telemetry for one itinerary event.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct LiveFlightSnapshot {
    pub flight_code: String,
    /// Normalized lowercase status (`"scheduled"`, `"en_route"`, `"landed"`, `"diverted"`, `"canceled"`).
    pub status: String,
    pub estimated_arrival: Option<DateTime<Utc>>,
    pub diverted_to: Option<String>,
    pub latitude: Option<f64>,
    pub longitude: Option<f64>,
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

/// Poll FlightAware AeroAPI v4 for a single flight identifier when
/// `FLIGHTAWARE_API_KEY` is configured.
async fn fetch_aeroapi_snapshot(
    client: &reqwest::Client,
    api_key: &str,
    flight_code: &str,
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
    let flight = body.get("flights")?.as_array()?.first()?;
    let raw_status = flight
        .get("status")
        .and_then(|v| v.as_str())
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
    let estimated_arrival = flight
        .get("estimated_on")
        .or_else(|| flight.get("estimated_in"))
        .and_then(|v| v.as_str())
        .and_then(|s| DateTime::parse_from_rfc3339(s).ok())
        .map(|d| d.with_timezone(&Utc));
    let diverted_to = if status == "diverted" {
        flight
            .get("destination")
            .and_then(|d| d.get("code_iata").or_else(|| d.get("code")))
            .and_then(|v| v.as_str())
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

    Some(LiveFlightSnapshot {
        flight_code: flight_code.to_owned(),
        status,
        estimated_arrival,
        diverted_to,
        latitude,
        longitude,
        fetched_at: Utc::now(),
    })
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
        let mut interval = tokio::time::interval(Duration::from_secs(300));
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
                let Some(next) = fetch_aeroapi_snapshot(&client, &api_key, &code).await else {
                    continue;
                };
                let prev = cache.get(&ev.id).await;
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
            status: "en_route".to_owned(),
            estimated_arrival: Some(Utc.with_ymd_and_hms(2026, 12, 19, 17, 18, 0).unwrap()),
            diverted_to: None,
            latitude: Some(36.0),
            longitude: Some(-78.0),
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
}
