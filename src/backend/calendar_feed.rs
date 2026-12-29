//! RFC 5545 live iCalendar subscription feed (`/api/calendar/{token}.ics`).
//!
//! Protected by a 256-bit secret token stored in `LocalJsonDb` and distributed
//! only inside the passphrase-encrypted family snapshot. Never exports
//! `booking_ref` or private admin notes.

use chrono::{DateTime, Utc};

use crate::backend::scrub::strip_sensitive_travel_pii;
use crate::models::{EventStatus, EventType, ItineraryEvent};

fn escape_ical_text(raw: &str) -> String {
    raw.replace('\\', "\\\\")
        .replace('\r', "")
        .replace('\n', "\\n")
        .replace(';', "\\;")
        .replace(',', "\\,")
}

/// Fold one iCalendar content line at 75 octets (UTF-8 char-boundary safe).
fn fold_line(line: &str) -> String {
    if line.len() <= 75 {
        return line.to_owned();
    }
    let mut out = String::with_capacity(line.len() + 16);
    let mut cur_bytes = 0usize;
    let mut limit = 75usize;
    for ch in line.chars() {
        let len = ch.len_utf8();
        if cur_bytes + len > limit {
            out.push_str("\r\n ");
            cur_bytes = 1;
            limit = 75;
        }
        out.push(ch);
        cur_bytes += len;
    }
    out
}

fn fmt_utc_stamp(dt: DateTime<Utc>) -> String {
    dt.format("%Y%m%dT%H%M%SZ").to_string()
}

fn event_location(ev: &ItineraryEvent) -> String {
    let addr = ev.address.trim();
    if !addr.is_empty() {
        return addr.to_owned();
    }
    match (ev.location_name.trim(), ev.city.trim()) {
        ("", "") => String::new(),
        (l, "") => l.to_owned(),
        ("", c) => c.to_owned(),
        (l, c) if l.to_ascii_lowercase().contains(&c.to_ascii_lowercase()) => l.to_owned(),
        (l, c) => format!("{l}, {c}"),
    }
}

fn event_description(ev: &ItineraryEvent) -> String {
    let mut lines = Vec::new();
    if !ev.provider.trim().is_empty() {
        lines.push(format!("Provider: {}", ev.provider.trim()));
    }
    if !ev.who.trim().is_empty() {
        lines.push(format!("With: {}", ev.who.trim()));
    }
    if !ev.tracking_number.trim().is_empty() {
        lines.push(format!("Tracking #: {}", ev.tracking_number.trim()));
    }
    if !ev.status_note.trim().is_empty() {
        lines.push(format!("Status: {}", ev.status_note.trim()));
    }
    let details = strip_sensitive_travel_pii(ev.details.trim());
    if !details.is_empty() {
        lines.push(details);
    }
    lines.join("\n")
}

/// Build an RFC 5545 `VCALENDAR` feed for all dated events.
#[must_use]
pub fn build_ical_feed(
    traveler_name: &str,
    events: &[ItineraryEvent],
    now: DateTime<Utc>,
) -> String {
    let cal_name = format!("{traveler_name}'s Travel Itinerary");
    let mut lines: Vec<String> = vec![
        "BEGIN:VCALENDAR".to_owned(),
        "VERSION:2.0".to_owned(),
        "PRODID:-//ItineraryApp//Live Travel Calendar//EN".to_owned(),
        "CALSCALE:GREGORIAN".to_owned(),
        "METHOD:PUBLISH".to_owned(),
        format!("X-WR-CALNAME:{}", escape_ical_text(&cal_name)),
        "REFRESH-INTERVAL;VALUE=DURATION:PT1H".to_owned(),
        "X-PUBLISHED-TTL:PT1H".to_owned(),
    ];

    let mut dated: Vec<&ItineraryEvent> =
        events.iter().filter(|e| e.start_time.is_some()).collect();
    dated.sort_by_key(|e| e.start_time);

    let stamp = fmt_utc_stamp(now);
    for ev in dated {
        let Some(start) = ev.start_time else {
            continue;
        };
        let end = ev.end_time.unwrap_or_else(|| {
            if ev.event_type == EventType::Accommodation {
                start + chrono::Duration::hours(24)
            } else {
                start + chrono::Duration::hours(1)
            }
        });
        let status = if ev.status == EventStatus::Canceled {
            "CANCELLED"
        } else {
            "CONFIRMED"
        };
        let summary = format!("{traveler_name}: {}", ev.title.trim());

        lines.push("BEGIN:VEVENT".to_owned());
        lines.push(format!("UID:{}@itinerary-app", ev.id.trim()));
        lines.push(format!("DTSTAMP:{stamp}"));
        lines.push(format!("DTSTART:{}", fmt_utc_stamp(start)));
        lines.push(format!("DTEND:{}", fmt_utc_stamp(end)));
        lines.push(format!("SUMMARY:{}", escape_ical_text(&summary)));
        let loc = event_location(ev);
        if !loc.is_empty() {
            lines.push(format!("LOCATION:{}", escape_ical_text(&loc)));
        }
        let desc = event_description(ev);
        if !desc.is_empty() {
            lines.push(format!("DESCRIPTION:{}", escape_ical_text(&desc)));
        }
        lines.push("TRANSP:TRANSPARENT".to_owned());
        lines.push(format!("STATUS:{status}"));
        lines.push("END:VEVENT".to_owned());
    }

    lines.push("END:VCALENDAR".to_owned());
    let mut out = lines
        .iter()
        .map(|l| fold_line(l))
        .collect::<Vec<_>>()
        .join("\r\n");
    out.push_str("\r\n");
    out
}

/// Constant-time token comparison to avoid timing leaks on the secret feed URL.
#[must_use]
pub fn tokens_equal_ct(expected: &str, supplied: &str) -> bool {
    let a = expected.as_bytes();
    let b = supplied.as_bytes();
    if a.len() != b.len() || a.is_empty() {
        return false;
    }
    let mut diff = 0u8;
    for (&x, &y) in a.iter().zip(b.iter()) {
        diff |= x ^ y;
    }
    diff == 0
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used)]

    use chrono::TimeZone;

    use super::*;
    use crate::models::CheckInStatus;

    fn sample_event(id: &str, status: EventStatus) -> ItineraryEvent {
        ItineraryEvent {
            id: id.to_owned(),
            trip_id: "trip-1".to_owned(),
            title: "Flight JFK -> FCO".to_owned(),
            start_time: Some(Utc.with_ymd_and_hms(2026, 12, 29, 22, 25, 0).unwrap()),
            end_time: Some(Utc.with_ymd_and_hms(2026, 12, 30, 6, 45, 0).unwrap()),
            timezone: "America/New_York".to_owned(),
            end_timezone: "Europe/Rome".to_owned(),
            location_name: "Fiumicino".to_owned(),
            address: String::new(),
            city: "Rome, Italy".to_owned(),
            provider: "Delta Air Lines".to_owned(),
            who: String::new(),
            booking_ref: "SECRETREF99".to_owned(),
            tracking_number: "DL 182".to_owned(),
            tracking_url: String::new(),
            details: "Main Classic".to_owned(),
            event_type: EventType::Flight,
            source: "ai".to_owned(),
            status,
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
    fn builds_valid_rfc5545_feed_excluding_booking_ref_and_marking_canceled() {
        let now = Utc.with_ymd_and_hms(2026, 12, 20, 0, 0, 0).unwrap();
        let active = sample_event("ev-1", EventStatus::Scheduled);
        let canceled = sample_event("ev-2", EventStatus::Canceled);
        let ics = build_ical_feed("Zach", &[active, canceled], now);

        assert!(ics.starts_with("BEGIN:VCALENDAR\r\n"));
        assert!(ics.contains("UID:ev-1@itinerary-app\r\n"));
        assert!(ics.contains("UID:ev-2@itinerary-app\r\n"));
        assert!(ics.contains("STATUS:CONFIRMED\r\n"));
        assert!(ics.contains("STATUS:CANCELLED\r\n"));
        assert!(ics.contains("TRANSP:TRANSPARENT\r\n"));
        assert!(!ics.contains("SECRETREF99"), "booking_ref must never leak");
        assert!(ics.ends_with("END:VCALENDAR\r\n"));
    }

    #[test]
    fn constant_time_token_comparison_checks_exact_match() {
        assert!(tokens_equal_ct("abcdef1234", "abcdef1234"));
        assert!(!tokens_equal_ct("abcdef1234", "abcdef1235"));
        assert!(!tokens_equal_ct("abcdef1234", "abcdef"));
        assert!(!tokens_equal_ct("", ""));
    }
}
