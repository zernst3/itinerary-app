//! Pure helpers for the signed-in timeline (`/timeline`): which events are
//! happening now and how they stack, which trips overlap, and the rows of the
//! list (trip dividers, events, gap notes). Kept free of Dioxus so the rules
//! are unit tested. The family viewer (`docs/index.html`) mirrors the same
//! rules in JavaScript; change both together.

use chrono::{DateTime, Duration, Utc};

use crate::models::ItineraryEvent;

/// A free stretch longer than this between scheduled items gets a gap note.
fn gap_note_threshold() -> Duration {
    Duration::hours(6)
}

/// When an event with no end time is treated as over (matches
/// [`ItineraryEvent::is_active_at`]).
fn default_length() -> Duration {
    Duration::hours(2)
}

/// The moment an event stops being "happening now".
#[must_use]
pub fn effective_end(event: &ItineraryEvent) -> Option<DateTime<Utc>> {
    let start = event.start_time?;
    Some(event.end_time.unwrap_or(start + default_length()))
}

/// Every event happening at `now`, the most recently started first. A short
/// trip inside a long stay (a weekend in Tallinn during two months in Riga)
/// comes first and the stay that contains it follows. Events that start at
/// the same moment put the shorter one first.
#[must_use]
pub fn ongoing_stack(events: &[ItineraryEvent], now: DateTime<Utc>) -> Vec<ItineraryEvent> {
    let mut ongoing: Vec<ItineraryEvent> = events
        .iter()
        .filter(|e| e.is_active_at(now))
        .cloned()
        .collect();
    ongoing.sort_by(|a, b| {
        b.start_time
            .cmp(&a.start_time)
            .then_with(|| effective_end(a).cmp(&effective_end(b)))
            .then_with(|| a.id.cmp(&b.id))
    });
    ongoing
}

/// The next event to start after `now`, whatever order `events` is in.
#[must_use]
pub fn next_upcoming(events: &[ItineraryEvent], now: DateTime<Utc>) -> Option<ItineraryEvent> {
    events
        .iter()
        .filter(|e| e.start_time.is_some_and(|s| s > now))
        .min_by_key(|e| e.start_time)
        .cloned()
}

/// Whether the time spans of two different trips overlap (each trip spans
/// from its first event's start to its last event's end). When they do,
/// dividers between trips would flip back and forth, so the list labels each
/// card with its trip instead.
#[must_use]
pub fn trips_overlap(events: &[ItineraryEvent]) -> bool {
    let mut spans: Vec<(DateTime<Utc>, DateTime<Utc>)> = Vec::new();
    let mut trip_ids: Vec<&str> = Vec::new();
    for event in events {
        let (Some(start), Some(end)) = (event.start_time, effective_end(event)) else {
            continue;
        };
        if let Some(i) = trip_ids.iter().position(|t| *t == event.trip_id) {
            let span = &mut spans[i];
            span.0 = span.0.min(start);
            span.1 = span.1.max(end);
        } else {
            trip_ids.push(event.trip_id.as_str());
            spans.push((start, end));
        }
    }
    spans.sort();
    let mut latest_end: Option<DateTime<Utc>> = None;
    for (start, end) in spans {
        if latest_end.is_some_and(|e| start < e) {
            return true;
        }
        latest_end = Some(latest_end.map_or(end, |e| e.max(end)));
    }
    false
}

pub enum TimelineRow {
    TripDivider {
        key: String,
        name: String,
    },
    Event(Box<ItineraryEvent>),
    PlanningNote {
        key: String,
        title: String,
        details: String,
    },
}

/// The list rows for `events` (sorted by start time). Trip dividers appear
/// where the trip changes when `show_trip_dividers` is set. A gap note
/// appears when nothing is scheduled for more than six hours: the gap is
/// measured from the latest end of EVERY earlier event, so a long stay that
/// is still running (Riga) covers the time after a short trip inside it.
pub fn build_rows(
    events: &[ItineraryEvent],
    show_trip_dividers: bool,
    trip_name_for: impl Fn(&str) -> String,
) -> Vec<TimelineRow> {
    let mut rows = Vec::new();
    let mut last_trip_id: Option<&str> = None;
    // The latest end among the events so far, and the event it belongs to.
    let mut covered: Option<(DateTime<Utc>, &ItineraryEvent)> = None;
    for (i, event) in events.iter().enumerate() {
        if show_trip_dividers && last_trip_id != Some(event.trip_id.as_str()) {
            rows.push(TimelineRow::TripDivider {
                key: format!("trip-div-{}-{}", event.trip_id, i),
                name: trip_name_for(&event.trip_id),
            });
            last_trip_id = Some(event.trip_id.as_str());
        }
        rows.push(TimelineRow::Event(Box::new(event.clone())));

        if let Some(end) = event.end_time.or(event.start_time) {
            if covered.is_none_or(|(c, _)| end > c) {
                covered = Some((end, event));
            }
        }
        let (Some(next), Some((covered_until, from))) = (events.get(i + 1), covered) else {
            continue;
        };
        let Some(next_start) = next.start_time else {
            continue;
        };
        let gap = next_start - covered_until;
        if gap <= gap_note_threshold() {
            continue;
        }
        let from_place = from.display_place();
        let next_place = next.display_place();
        let title = if from_place == next_place {
            "Open Schedule Window".to_owned()
        } else {
            format!("Gap: {from_place} → {next_place}")
        };
        let days = gap.num_days();
        let details = if days > 0 {
            format!("{days} day(s) between scheduled items.")
        } else {
            format!("{} hour(s) between scheduled items.", gap.num_hours())
        };
        rows.push(TimelineRow::PlanningNote {
            key: format!("gap-{}-{}", from.id, next.id),
            title,
            details,
        });
    }
    rows
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

    use super::*;
    use crate::models::{CheckInStatus, EventStatus, EventType};
    use chrono::TimeZone;

    fn at(month: u32, day: u32, hour: u32) -> DateTime<Utc> {
        Utc.with_ymd_and_hms(2027, month, day, hour, 0, 0).unwrap()
    }

    fn event(
        id: &str,
        trip: &str,
        city: &str,
        start: DateTime<Utc>,
        end: Option<DateTime<Utc>>,
    ) -> ItineraryEvent {
        ItineraryEvent {
            id: id.to_owned(),
            trip_id: trip.to_owned(),
            title: id.to_owned(),
            start_time: Some(start),
            end_time: end,
            timezone: "Europe/Riga".to_owned(),
            end_timezone: String::new(),
            location_name: String::new(),
            address: String::new(),
            city: city.to_owned(),
            provider: String::new(),
            who: String::new(),
            booking_ref: String::new(),
            tracking_number: String::new(),
            tracking_url: String::new(),
            details: String::new(),
            event_type: EventType::Accommodation,
            source: "manual".to_owned(),
            status: EventStatus::Scheduled,
            status_note: String::new(),
            check_in_status: CheckInStatus::Pending,
            check_in_eta: None,
            last_reminded_at: None,
            reminder_count: 0,
        }
    }

    /// Two months in Riga with a weekend in Tallinn inside it, then a flight.
    fn riga_with_tallinn(tallinn_trip: &str) -> Vec<ItineraryEvent> {
        vec![
            event(
                "riga-stay",
                "baltics",
                "Riga",
                at(1, 5, 12),
                Some(at(3, 5, 9)),
            ),
            event(
                "bus-there",
                tallinn_trip,
                "Riga",
                at(2, 13, 8),
                Some(at(2, 13, 12)),
            ),
            event(
                "tallinn-stay",
                tallinn_trip,
                "Tallinn",
                at(2, 13, 14),
                Some(at(2, 15, 10)),
            ),
            event(
                "bus-back",
                tallinn_trip,
                "Tallinn",
                at(2, 15, 12),
                Some(at(2, 15, 16)),
            ),
            event(
                "flight-home",
                "baltics",
                "Riga",
                at(3, 5, 11),
                Some(at(3, 5, 20)),
            ),
        ]
    }

    fn notes(rows: &[TimelineRow]) -> Vec<String> {
        rows.iter()
            .filter_map(|r| match r {
                TimelineRow::PlanningNote { title, details, .. } => {
                    Some(format!("{title}: {details}"))
                }
                TimelineRow::TripDivider { .. } | TimelineRow::Event(_) => None,
            })
            .collect()
    }

    fn ids(stack: &[ItineraryEvent]) -> Vec<&str> {
        stack.iter().map(|e| e.id.as_str()).collect()
    }

    #[test]
    fn the_weekend_trip_stacks_above_the_stay_that_contains_it() {
        let events = riga_with_tallinn("baltics");
        let saturday = at(2, 14, 12);
        assert_eq!(
            ids(&ongoing_stack(&events, saturday)),
            ["tallinn-stay", "riga-stay"]
        );
    }

    #[test]
    fn the_stay_returns_to_the_top_when_the_weekend_ends() {
        let events = riga_with_tallinn("baltics");
        assert_eq!(ids(&ongoing_stack(&events, at(2, 20, 12))), ["riga-stay"]);
    }

    #[test]
    fn overlapping_events_from_separate_trips_stack_the_same_way() {
        let events = riga_with_tallinn("tallinn-weekend");
        assert_eq!(
            ids(&ongoing_stack(&events, at(2, 13, 9))),
            ["bus-there", "riga-stay"]
        );
    }

    #[test]
    fn events_starting_together_put_the_shorter_one_first() {
        let events = vec![
            event("long", "t", "Riga", at(1, 1, 10), Some(at(1, 9, 10))),
            event("short", "t", "Riga", at(1, 1, 10), Some(at(1, 1, 12))),
        ];
        assert_eq!(
            ids(&ongoing_stack(&events, at(1, 1, 11))),
            ["short", "long"]
        );
    }

    #[test]
    fn up_next_is_the_earliest_future_start_whatever_the_order() {
        let mut events = riga_with_tallinn("baltics");
        events.reverse();
        let next = next_upcoming(&events, at(2, 1, 0)).unwrap();
        assert_eq!(next.id, "bus-there");
    }

    #[test]
    fn no_gap_note_while_a_longer_stay_is_still_running() {
        let events = riga_with_tallinn("baltics");
        let rows = build_rows(&events, false, str::to_owned);
        assert_eq!(notes(&rows), Vec::<String>::new());
    }

    #[test]
    fn a_short_item_inside_a_stay_does_not_open_a_gap() {
        let events = vec![
            event("riga-stay", "t", "Riga", at(1, 5, 12), Some(at(3, 5, 9))),
            event("concert", "t", "Riga", at(1, 20, 19), Some(at(1, 20, 22))),
            event("dinner", "t", "Riga", at(2, 2, 19), Some(at(2, 2, 21))),
        ];
        let rows = build_rows(&events, false, str::to_owned);
        assert_eq!(notes(&rows), Vec::<String>::new());
    }

    #[test]
    fn a_real_gap_after_the_stay_still_gets_a_note_from_the_stay() {
        let events = vec![
            event("riga-stay", "t", "Riga", at(1, 5, 12), Some(at(3, 5, 9))),
            event("concert", "t", "Riga", at(1, 20, 19), Some(at(1, 20, 22))),
            event("vilnius", "t", "Vilnius", at(3, 8, 9), Some(at(3, 10, 9))),
        ];
        let rows = build_rows(&events, false, str::to_owned);
        assert_eq!(
            notes(&rows),
            ["Gap: Riga → Vilnius: 3 day(s) between scheduled items."]
        );
    }

    #[test]
    fn back_to_back_events_without_overlap_keep_the_old_gap_notes() {
        let events = vec![
            event("hotel", "t", "Rome", at(1, 1, 14), Some(at(1, 3, 10))),
            event("train", "t", "Florence", at(1, 3, 20), Some(at(1, 3, 22))),
        ];
        let rows = build_rows(&events, false, str::to_owned);
        assert_eq!(
            notes(&rows),
            ["Gap: Rome → Florence: 10 hour(s) between scheduled items."]
        );
    }

    #[test]
    fn trips_that_overlap_in_time_are_detected() {
        assert!(trips_overlap(&riga_with_tallinn("tallinn-weekend")));
    }

    #[test]
    fn one_trip_or_trips_in_sequence_do_not_overlap() {
        assert!(!trips_overlap(&riga_with_tallinn("baltics")));
        let sequential = vec![
            event("a", "italy", "Rome", at(1, 1, 10), Some(at(1, 9, 10))),
            event("b", "baltics", "Riga", at(1, 10, 10), Some(at(1, 20, 10))),
        ];
        assert!(!trips_overlap(&sequential));
    }

    #[test]
    fn dividers_appear_where_the_trip_changes() {
        let events = vec![
            event("a", "italy", "Rome", at(1, 1, 10), Some(at(1, 2, 10))),
            event("b", "baltics", "Riga", at(1, 2, 12), Some(at(1, 3, 10))),
        ];
        let rows = build_rows(&events, true, |t| format!("Trip {t}"));
        let dividers: Vec<&str> = rows
            .iter()
            .filter_map(|r| match r {
                TimelineRow::TripDivider { name, .. } => Some(name.as_str()),
                TimelineRow::Event(_) | TimelineRow::PlanningNote { .. } => None,
            })
            .collect();
        assert_eq!(dividers, ["Trip italy", "Trip baltics"]);
    }
}
