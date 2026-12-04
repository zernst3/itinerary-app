//! Deterministic merge engine for incomplete emails and follow-up updates.
//!
//! When an initial confirmation lacks details (e.g., an Airbnb booking without
//! the street address or check-in lockbox code), it is saved cleanly with blank
//! optional fields (or flagged critical if a start date is missing). When a
//! later email arrives referencing the same booking ref, event ID, or matching
//! title/location, [`apply_incoming_events`] fills in the blanks and appends
//! new details without creating duplicates or wiping existing information.

use crate::models::ItineraryEvent;

/// One incoming event parsed by Gemini (or an inbox scan), optionally naming
/// an existing event ID it updates.
#[derive(Debug, Clone)]
pub struct IncomingEvent {
    pub updates_event_id: Option<String>,
    pub event: ItineraryEvent,
}

/// Summary of applying a batch of incoming parsed events against existing state.
#[derive(Debug, Clone, Default)]
pub struct MergeReport {
    pub added: usize,
    pub updated: usize,
    pub saved_events: Vec<ItineraryEvent>,
    pub flagged_critical: Vec<String>,
}

/// Merge `incoming` events into `existing`, returning the merged list of
/// events that were added or updated plus a summary report.
#[must_use]
pub fn apply_incoming_events(
    existing: &[ItineraryEvent],
    incoming: Vec<IncomingEvent>,
) -> MergeReport {
    let mut working = existing.to_vec();
    let mut report = MergeReport::default();

    for item in incoming {
        let matched_idx = find_matching_index(&working, &item);
        let final_event = if let Some(idx) = matched_idx {
            let merged = merge_two(&working[idx], &item.event);
            working[idx] = merged.clone();
            report.updated += 1;
            merged
        } else {
            let new_ev = item.event;
            working.push(new_ev.clone());
            report.added += 1;
            new_ev
        };

        let missing = final_event.missing_info();
        if missing.has_critical() {
            let label = if final_event.title.trim().is_empty() {
                "Untitled event".to_owned()
            } else {
                final_event.title.clone()
            };
            report
                .flagged_critical
                .push(format!("{label} ({})", missing.critical.join(", ")));
        }
        report.saved_events.push(final_event);
    }

    report
}

fn find_matching_index(existing: &[ItineraryEvent], incoming: &IncomingEvent) -> Option<usize> {
    // 1. Explicit ID match from AI grounding against existing events.
    if let Some(ref target_id) = incoming.updates_event_id {
        let trimmed = target_id.trim();
        if !trimmed.is_empty() {
            if let Some(idx) = existing.iter().position(|e| e.id == trimmed) {
                return Some(idx);
            }
        }
    }

    // 2. Non-empty booking_ref match (case-insensitive) of the same event type,
    //    or same title when multiple legs share one airline PNR (e.g. outbound
    //    and return flights share a booking ref — don't collapse distinct legs!).
    let inc_ref = normalize(&incoming.event.booking_ref);
    if !inc_ref.is_empty() {
        let inc_title = normalize(&incoming.event.title);
        let inc_loc = normalize(&incoming.event.location_name);
        if let Some(idx) = existing.iter().position(|e| {
            normalize(&e.booking_ref) == inc_ref
                && e.event_type == incoming.event.event_type
                && (normalize(&e.title) == inc_title
                    || (!inc_loc.is_empty() && normalize(&e.location_name) == inc_loc)
                    || e.event_type == crate::models::EventType::Accommodation)
        }) {
            return Some(idx);
        }
    }

    // 3. Exact normalized title + non-empty location match.
    let inc_title = normalize(&incoming.event.title);
    let inc_loc = normalize(&incoming.event.location_name);
    if !inc_title.is_empty() && !inc_loc.is_empty() {
        return existing.iter().position(|e| {
            normalize(&e.title) == inc_title && normalize(&e.location_name) == inc_loc
        });
    }

    None
}

/// Fill in blank fields on `base` using non-empty fields from `patch`, never
/// erasing existing populated values with empty strings.
#[must_use]
pub fn merge_two(base: &ItineraryEvent, patch: &ItineraryEvent) -> ItineraryEvent {
    let mut merged = base.clone();

    if !patch.title.trim().is_empty() && merged.title.trim().is_empty() {
        merged.title = patch.title.trim().to_owned();
    }
    if let Some(start) = patch.start_time {
        if merged.start_time.is_none() || start != merged.start_time.unwrap_or(start) {
            // Update start_time if previously missing or explicitly revised by follow-up email.
            merged.start_time = Some(start);
        }
    }
    if let Some(end) = patch.end_time {
        merged.end_time = Some(end);
    }
    merged.timezone = pick_filled(&merged.timezone, &patch.timezone);
    merged.end_timezone = pick_filled(&merged.end_timezone, &patch.end_timezone);
    merged.location_name = pick_filled(&merged.location_name, &patch.location_name);
    merged.address = pick_filled(&merged.address, &patch.address);
    merged.city = pick_filled(&merged.city, &patch.city);
    merged.provider = pick_filled(&merged.provider, &patch.provider);
    merged.who = pick_filled(&merged.who, &patch.who);
    merged.booking_ref = pick_filled(&merged.booking_ref, &patch.booking_ref);
    merged.tracking_number = pick_filled(&merged.tracking_number, &patch.tracking_number);
    merged.tracking_url = pick_filled(&merged.tracking_url, &patch.tracking_url);
    merged.details = merge_details(&merged.details, &patch.details);

    merged
}

/// Prefer an updated non-empty patch value when the base is empty, or keep
/// base if patch is blank. When both are populated and patch is longer/more
/// specific (e.g. full address replacing partial), prefer patch only if base
/// was empty — wait: for address/who/city, if patch is non-empty and differs,
/// prefer the newer non-empty value if base was empty OR patch contains base.
fn pick_filled(base: &str, patch: &str) -> String {
    let b = base.trim();
    let p = patch.trim();
    if p.is_empty() {
        return b.to_owned();
    }
    if b.is_empty() {
        return p.to_owned();
    }
    // If the follow-up provides a more detailed version (e.g. adds street/postal),
    // upgrade cleanly without losing info.
    if p.len() > b.len() && p.to_ascii_lowercase().contains(&b.to_ascii_lowercase()) {
        p.to_owned()
    } else {
        b.to_owned()
    }
}

fn merge_details(base: &str, patch: &str) -> String {
    let b = base.trim();
    let p = patch.trim();
    if p.is_empty() {
        return b.to_owned();
    }
    if b.is_empty() {
        return p.to_owned();
    }
    if b.to_ascii_lowercase().contains(&p.to_ascii_lowercase()) {
        return b.to_owned();
    }
    format!("{b}\n{p}")
}

fn normalize(s: &str) -> String {
    s.trim().to_ascii_lowercase()
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

    use super::*;
    use crate::models::EventType;
    use chrono::{TimeZone, Utc};

    #[test]
    fn follow_up_email_fills_missing_address_and_notes_without_duplicating() {
        let initial = ItineraryEvent {
            id: "stay-1".to_owned(),
            title: "Airbnb Stay in Lisbon".to_owned(),
            start_time: Some(Utc.with_ymd_and_hms(2026, 10, 1, 14, 0, 0).unwrap()),
            end_time: Some(Utc.with_ymd_and_hms(2026, 10, 5, 10, 0, 0).unwrap()),
            timezone: "Europe/Lisbon".to_owned(),
            end_timezone: String::new(),
            location_name: "Alfama Flat".to_owned(),
            address: String::new(), // missing initially!
            city: "Lisbon, Portugal".to_owned(),
            provider: "Host: Maria".to_owned(),
            who: String::new(),
            booking_ref: "HMXYZ123".to_owned(),
            tracking_number: String::new(),
            tracking_url: String::new(),
            details: "Booked 4 nights.".to_owned(),
            event_type: EventType::Accommodation,
            source: "ai".to_owned(),
        };

        let followup = IncomingEvent {
            updates_event_id: None,
            event: ItineraryEvent {
                id: "temp-new-id".to_owned(),
                title: "Check-in Instructions".to_owned(),
                start_time: None,
                end_time: None,
                timezone: String::new(),
                end_timezone: String::new(),
                location_name: String::new(),
                address: "Rua das Escolas Gerais 42, 1100-213 Lisboa".to_owned(),
                city: String::new(),
                provider: String::new(),
                who: String::new(),
                booking_ref: "hmxyz123".to_owned(), // case-insensitive match!
                tracking_number: String::new(),
                tracking_url: String::new(),
                details: "Lockbox code: 4829. WiFi: AlfamaGuest".to_owned(),
                event_type: EventType::Accommodation,
                source: "ai".to_owned(),
            },
        };

        let report = apply_incoming_events(&[initial], vec![followup]);
        assert_eq!(report.added, 0);
        assert_eq!(report.updated, 1);
        assert!(report.flagged_critical.is_empty());

        let merged = &report.saved_events[0];
        assert_eq!(merged.id, "stay-1");
        assert_eq!(merged.title, "Airbnb Stay in Lisbon");
        assert_eq!(merged.address, "Rua das Escolas Gerais 42, 1100-213 Lisboa");
        assert_eq!(merged.provider, "Host: Maria");
        assert!(merged.details.contains("Booked 4 nights."));
        assert!(merged.details.contains("Lockbox code: 4829"));
    }

    #[test]
    fn incomplete_event_without_date_is_saved_and_flagged_critical() {
        let undated = IncomingEvent {
            updates_event_id: None,
            event: ItineraryEvent {
                id: "draft-1".to_owned(),
                title: "Dinner with Alex".to_owned(),
                start_time: None,
                end_time: None,
                timezone: String::new(),
                end_timezone: String::new(),
                location_name: "Downtown Bistro".to_owned(),
                address: String::new(),
                city: "Lisbon".to_owned(),
                provider: String::new(),
                who: "Alex".to_owned(),
                booking_ref: String::new(),
                tracking_number: String::new(),
                tracking_url: String::new(),
                details: "Time TBD".to_owned(),
                event_type: EventType::Dining,
                source: "ai".to_owned(),
            },
        };

        let report = apply_incoming_events(&[], vec![undated]);
        assert_eq!(report.added, 1);
        assert_eq!(report.flagged_critical.len(), 1);
        assert!(report.flagged_critical[0].contains("start date/time"));
    }

    #[test]
    fn two_distinct_flight_legs_with_same_pnr_are_not_collapsed() {
        let leg1 = ItineraryEvent {
            id: "f1".to_owned(),
            title: "Flight JFK -> LIS".to_owned(),
            start_time: Some(Utc.with_ymd_and_hms(2026, 10, 1, 22, 0, 0).unwrap()),
            end_time: Some(Utc.with_ymd_and_hms(2026, 10, 2, 5, 0, 0).unwrap()),
            timezone: "America/New_York".to_owned(),
            end_timezone: "Europe/Lisbon".to_owned(),
            location_name: "JFK Airport".to_owned(),
            address: String::new(),
            city: "New York".to_owned(),
            provider: "TAP Air Portugal".to_owned(),
            who: String::new(),
            booking_ref: "PNR777".to_owned(),
            tracking_number: "TP 208".to_owned(),
            tracking_url: String::new(),
            details: String::new(),
            event_type: EventType::Flight,
            source: "ai".to_owned(),
        };
        let leg2 = IncomingEvent {
            updates_event_id: None,
            event: ItineraryEvent {
                id: "f2".to_owned(),
                title: "Flight LIS -> JFK".to_owned(),
                start_time: Some(Utc.with_ymd_and_hms(2026, 10, 10, 11, 0, 0).unwrap()),
                end_time: Some(Utc.with_ymd_and_hms(2026, 10, 10, 19, 0, 0).unwrap()),
                timezone: "Europe/Lisbon".to_owned(),
                end_timezone: "America/New_York".to_owned(),
                location_name: "Lisbon Airport".to_owned(),
                address: String::new(),
                city: "Lisbon".to_owned(),
                provider: "TAP Air Portugal".to_owned(),
                who: String::new(),
                booking_ref: "PNR777".to_owned(),
                tracking_number: "TP 209".to_owned(),
                tracking_url: String::new(),
                details: String::new(),
                event_type: EventType::Flight,
                source: "ai".to_owned(),
            },
        };

        let report = apply_incoming_events(&[leg1], vec![leg2]);
        assert_eq!(report.added, 1);
        assert_eq!(report.updated, 0);
    }
}
