//! Pure helpers for the signed-in timeline (`/timeline`): which events are
//! happening now and how they stack, which trips interleave, and the rows of the
//! list (trip dividers, events, gap notes). Kept free of Dioxus so the rules
//! are unit tested. The family viewer (`docs/index.html`) mirrors the same
//! rules in JavaScript; change both together.

use chrono::{DateTime, Duration, Utc};

use crate::models::{EventType, ItineraryEvent};

/// A free stretch longer than this between scheduled items gets a gap note.
fn gap_note_threshold() -> Duration {
    Duration::hours(6)
}

/// When an event with no end time is treated as over (matches
/// [`ItineraryEvent::is_active_at`]).
fn default_length() -> Duration {
    Duration::hours(2)
}

/// Maximum gap after a stay's earliest check-in time during which an arriving
/// transport is treated as the arrival for that stay (forward chronology).
fn checkin_arrival_window() -> Duration {
    Duration::hours(18)
}

/// Maximum gap before a stay's checkout deadline during which a departing
/// transport is treated as leaving that stay early (reverse chronology).
fn checkout_departure_window() -> Duration {
    Duration::hours(12)
}

/// Guard so a departing transport on a short 1-night stay is never mistaken
/// for an arriving transport on the previous evening.
fn checkout_guard_window() -> Duration {
    Duration::hours(6)
}

/// The moment an event stops being "happening now", honoring a delayed
/// `check_in_eta` when later than the scheduled `end_time`.
#[must_use]
pub fn effective_end(event: &ItineraryEvent) -> Option<DateTime<Utc>> {
    let start = event.start_time?;
    let base_end = event.end_time.unwrap_or(start + default_length());
    Some(match event.check_in_eta {
        Some(eta) if eta > base_end => eta,
        _ => base_end,
    })
}

/// Flights, trains, cars and transit: being on the move.
fn is_transport(event: &ItineraryEvent) -> bool {
    matches!(
        event.event_type,
        EventType::Flight | EventType::Train | EventType::Car | EventType::Transit
    )
}

/// Effective `(start, end)` window for `event` given all scheduled events:
///
/// - For non-stays, this is simply `(start_time, effective_end)`.
/// - For a `Stay` (`EventType::Accommodation`), hotel/Airbnb check-in is an
///   *earliest* check-in window and checkout is a *latest* checkout deadline:
///   - **Forward (late arrival):** if a transport arrives after `stay.start`
///     within 12 hours (and before checkout, and does not depart within 6 hours
///     of checkout), the stay effectively starts when that transport arrives.
///   - **Reverse (early departure):** if a transport departs before `stay.end`
///     within 12 hours (and after the effective start), the stay effectively
///     ends when that transport departs.
#[must_use]
pub fn effective_window(
    event: &ItineraryEvent,
    all_events: &[ItineraryEvent],
) -> Option<(DateTime<Utc>, DateTime<Utc>)> {
    let start = event.start_time?;
    let end = effective_end(event)?;
    if event.event_type != EventType::Accommodation {
        return Some((start, end));
    }

    let mut eff_start = start;
    for other in all_events {
        if other.id == event.id || !is_transport(other) {
            continue;
        }
        let (Some(ts), Some(te)) = (other.start_time, effective_end(other)) else {
            continue;
        };
        if te > eff_start
            && te < end
            && (te - start) <= checkin_arrival_window()
            && ts < end - checkout_guard_window()
        {
            eff_start = te;
        }
    }

    let mut eff_end = end;
    for other in all_events {
        if other.id == event.id || !is_transport(other) {
            continue;
        }
        let Some(ts) = other.start_time else {
            continue;
        };
        if ts > eff_start && ts < eff_end && (end - ts) <= checkout_departure_window() {
            eff_end = ts;
        }
    }

    Some((eff_start, eff_end))
}

/// Sort `events` into true chronological order: a `Stay` whose earliest
/// check-in opens before an arriving same-day transport sorts right *after*
/// that transport, while staying *before* an early checkout-day departure.
pub fn sort_chronological(events: &mut [ItineraryEvent]) {
    let snapshot = events.to_vec();
    events.sort_by(|a, b| {
        let a_eff = effective_window(a, &snapshot).map(|(s, _)| s);
        let b_eff = effective_window(b, &snapshot).map(|(s, _)| s);
        let a_is_stay = a.event_type == EventType::Accommodation;
        let b_is_stay = b.event_type == EventType::Accommodation;
        a_eff
            .cmp(&b_eff)
            .then_with(|| a_is_stay.cmp(&b_is_stay))
            .then_with(|| a.start_time.cmp(&b.start_time))
            .then_with(|| a.id.cmp(&b.id))
    });
}

/// Every event happening at `now`, the most recently started first. A short
/// trip inside a long stay (a weekend in Tallinn during two months in Riga)
/// comes first and the stay that contains it follows. Transport in progress
/// always comes first, and a destination stay whose raw check-in opens before
/// an arriving flight/train/bus does NOT activate until that transport lands
/// (`eff_start <= now <= eff_end`, evaluated across all trips). Events that
/// start at the same moment put the shorter one first.
#[must_use]
pub fn ongoing_stack(events: &[ItineraryEvent], now: DateTime<Utc>) -> Vec<ItineraryEvent> {
    let mut ongoing: Vec<(DateTime<Utc>, DateTime<Utc>, ItineraryEvent)> = events
        .iter()
        .filter_map(|e| {
            let (eff_start, eff_end) = effective_window(e, events)?;
            (eff_start <= now && now <= eff_end).then(|| (eff_start, eff_end, e.clone()))
        })
        .collect();
    ongoing.sort_by(|(sa, ea, a), (sb, eb, b)| {
        is_transport(b)
            .cmp(&is_transport(a))
            .then_with(|| sb.cmp(sa))
            .then_with(|| ea.cmp(eb))
            .then_with(|| a.id.cmp(&b.id))
    });
    ongoing.into_iter().map(|(_, _, e)| e).collect()
}

/// The next event to start after `now`, whatever order `events` is in.
#[must_use]
pub fn next_upcoming(events: &[ItineraryEvent], now: DateTime<Utc>) -> Option<ItineraryEvent> {
    events
        .iter()
        .filter_map(|e| {
            let (eff_start, _) = effective_window(e, events)?;
            (eff_start > now).then_some((eff_start, e.event_type == EventType::Accommodation, e))
        })
        .min_by(|(sa, stay_a, ea), (sb, stay_b, eb)| {
            sa.cmp(sb)
                .then_with(|| stay_a.cmp(stay_b))
                .then_with(|| ea.start_time.cmp(&eb.start_time))
                .then_with(|| ea.id.cmp(&eb.id))
        })
        .map(|(_, _, e)| e.clone())
}

/// Whether trips interleave: in start order, a trip comes back after a
/// different trip (Riga, then a Tallinn trip, then Riga again). Trip dividers
/// would then flip back and forth, so the list labels each card with its trip
/// instead. Trips that merely touch at a boundary (checkout after the next
/// trip's flight leaves) do not interleave and keep their dividers.
#[must_use]
pub fn trips_interleave(events: &[ItineraryEvent]) -> bool {
    let mut dated: Vec<ItineraryEvent> = events
        .iter()
        .filter(|e| e.start_time.is_some())
        .cloned()
        .collect();
    sort_chronological(&mut dated);
    let mut finished: Vec<&str> = Vec::new();
    let mut current: Option<&str> = None;
    for event in &dated {
        let trip = event.trip_id.as_str();
        if current == Some(trip) {
            continue;
        }
        if finished.contains(&trip) {
            return true;
        }
        if let Some(prev) = current {
            finished.push(prev);
        }
        current = Some(trip);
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
            // `>=`: on a tie the later event is the "from" place, as before.
            if covered.is_none_or(|(c, _)| end >= c) {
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
            postcard_token: String::new(),
            postcard_image: String::new(),
            postcard_caption: String::new(),
            postcard_taken_at: None,
            original_start_time: None,
            original_end_time: None,
            passes: Vec::new(),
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
    fn a_flight_in_progress_keeps_destination_hotel_out_of_ongoing_until_landing() {
        let mut flight = event("flight", "t", "Riga", at(1, 1, 8), Some(at(1, 1, 20)));
        flight.event_type = EventType::Flight;
        let hotel = event("hotel", "t", "Lisbon", at(1, 1, 15), Some(at(1, 4, 11)));
        let events = vec![flight, hotel];
        assert_eq!(ids(&ongoing_stack(&events, at(1, 1, 16))), ["flight"]);
        assert_eq!(ids(&ongoing_stack(&events, at(1, 1, 21))), ["hotel"]);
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
    fn a_trip_inside_another_trip_interleaves() {
        assert!(trips_interleave(&riga_with_tallinn("tallinn-weekend")));
    }

    #[test]
    fn one_trip_or_trips_in_sequence_do_not_interleave() {
        assert!(!trips_interleave(&riga_with_tallinn("baltics")));
        let sequential = vec![
            event("a", "italy", "Rome", at(1, 1, 10), Some(at(1, 9, 10))),
            event("b", "baltics", "Riga", at(1, 10, 10), Some(at(1, 20, 10))),
        ];
        assert!(!trips_interleave(&sequential));
    }

    #[test]
    fn trips_touching_at_checkout_keep_their_dividers() {
        // The hotel checkout (11:00) is after the next trip's flight (08:00).
        let events = vec![
            event(
                "rome-hotel",
                "italy",
                "Rome",
                at(6, 5, 14),
                Some(at(6, 10, 11)),
            ),
            event(
                "flight",
                "baltics",
                "Rome",
                at(6, 10, 8),
                Some(at(6, 10, 12)),
            ),
            event(
                "riga",
                "baltics",
                "Riga",
                at(6, 10, 15),
                Some(at(6, 20, 11)),
            ),
        ];
        assert!(!trips_interleave(&events));
    }

    #[test]
    fn a_tie_on_end_time_names_the_later_event_as_the_gap_start() {
        let events = vec![
            event("a", "t", "Rome", at(1, 1, 10), Some(at(1, 1, 12))),
            event("b", "t", "Florence", at(1, 1, 12), None),
            event("c", "t", "Pisa", at(1, 1, 20), Some(at(1, 1, 22))),
        ];
        let rows = build_rows(&events, false, str::to_owned);
        assert_eq!(
            notes(&rows),
            ["Gap: Florence → Pisa: 8 hour(s) between scheduled items."]
        );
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

    #[test]
    fn stay_sorts_after_late_same_day_arrival_and_before_early_checkout_departure() {
        // Forward + reverse on a 1-night stay:
        // - Stay check-in opens Dec 28 16:00, check-out by Dec 29 11:00
        // - Arriving flight Dec 28 17:24 -> 19:30 (after 16:00 check-in opens)
        // - Departing flight Dec 29 08:30 -> 10:30 (before 11:00 check-out)
        let mut stay = event(
            "stay-bk",
            "t",
            "Brooklyn",
            at(12, 28, 16),
            Some(at(12, 29, 11)),
        );
        stay.event_type = EventType::Accommodation;
        let mut arrive = event(
            "flight-in",
            "t",
            "LGA",
            at(12, 28, 17),
            Some(at(12, 28, 19)),
        );
        arrive.event_type = EventType::Flight;
        let mut depart = event(
            "flight-out",
            "t",
            "BOS",
            at(12, 29, 8),
            Some(at(12, 29, 10)),
        );
        depart.event_type = EventType::Flight;

        let mut events = vec![stay.clone(), arrive.clone(), depart.clone()];
        sort_chronological(&mut events);
        let ids: Vec<&str> = events.iter().map(|e| e.id.as_str()).collect();
        assert_eq!(ids, ["flight-in", "stay-bk", "flight-out"]);

        // Forward: while in flight arriving (18:00 Dec 28), ONLY the arriving flight is ongoing
        // (the destination stay waits until landing at 19:00).
        let during_arrival: Vec<String> = ongoing_stack(&events, at(12, 28, 18))
            .into_iter()
            .map(|e| e.id)
            .collect();
        assert_eq!(during_arrival, ["flight-in"]);

        // After landing (20:00 Dec 28), the stay is ongoing.
        let during_stay: Vec<String> = ongoing_stack(&events, at(12, 28, 20))
            .into_iter()
            .map(|e| e.id)
            .collect();
        assert_eq!(during_stay, ["stay-bk"]);

        // Reverse: while on the departing flight (09:00 Dec 29, before 11:00 checkout),
        // the stay is already completed and only the departing flight is ongoing.
        let during_departure: Vec<String> = ongoing_stack(&events, at(12, 29, 9))
            .into_iter()
            .map(|e| e.id)
            .collect();
        assert_eq!(during_departure, ["flight-out"]);
    }

    #[test]
    fn destination_stay_does_not_activate_before_inbound_flight_lands_even_across_trips() {
        // Reproduces exact Charleston -> Brooklyn bug:
        // - Origin stay in Trip A ends at 17:00 (when flight departs)
        // - Flight CHS -> LGA in Trip A is 17:00..19:00
        // - Destination Airbnb in Trip B has 15:00 check-in (before flight takeoff!)
        let mut origin_stay = event(
            "stay-chs",
            "trip-a",
            "Summerville",
            at(12, 24, 15),
            Some(at(12, 28, 17)),
        );
        origin_stay.event_type = EventType::Accommodation;
        let mut flight = event(
            "flight-chs-lga",
            "trip-a",
            "LGA",
            at(12, 28, 17),
            Some(at(12, 28, 19)),
        );
        flight.event_type = EventType::Flight;
        let mut dest_stay = event(
            "stay-bk",
            "trip-b",
            "Brooklyn",
            at(12, 28, 15),
            Some(at(12, 29, 11)),
        );
        dest_stay.event_type = EventType::Accommodation;

        let events = vec![origin_stay, flight, dest_stay];

        // 1. At 16:50 (10 min before takeoff): ONLY origin stay is ongoing; Brooklyn Airbnb must NOT show yet!
        let before_takeoff: Vec<String> = ongoing_stack(&events, at(12, 28, 16))
            .into_iter()
            .map(|e| e.id)
            .collect();
        assert_eq!(before_takeoff, ["stay-chs"]);

        // 2. At 18:00 (mid-flight): ONLY the flight is ongoing; Brooklyn Airbnb must NOT show while in the air!
        let mid_flight: Vec<String> = ongoing_stack(&events, at(12, 28, 18))
            .into_iter()
            .map(|e| e.id)
            .collect();
        assert_eq!(mid_flight, ["flight-chs-lga"]);

        // 3. At 20:00 (after landing): Brooklyn Airbnb is now active!
        let after_landing: Vec<String> = ongoing_stack(&events, at(12, 28, 20))
            .into_iter()
            .map(|e| e.id)
            .collect();
        assert_eq!(after_landing, ["stay-bk"]);
    }
}
