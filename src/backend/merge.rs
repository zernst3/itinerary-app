//! Deterministic merge engine for incomplete emails and follow-up updates.
//!
//! When an initial confirmation lacks details (e.g., an Airbnb booking without
//! the street address or check-in lockbox code), it is saved cleanly with blank
//! optional fields (or flagged critical if a start date is missing). When a
//! later email arrives referencing the same booking ref, event ID, or matching
//! title/location, [`apply_incoming_events`] fills in the blanks and appends
//! new details without creating duplicates or wiping existing information.

use crate::models::{EventStatus, ItineraryEvent, PendingDraftItem};

/// One incoming event parsed by Gemini (or an inbox scan), optionally naming
/// an existing event ID it updates or cancels.
#[derive(Debug, Clone)]
pub struct IncomingEvent {
    /// `"add"`, `"update"`, or `"cancel"`.
    pub action: String,
    pub updates_event_id: Option<String>,
    pub cancel_reason: String,
    /// When `true` on an `"update"`, resets check-in / boarded / arrived / delayed
    /// flags back to `Pending` and clears `status_note` / `check_in_eta`.
    pub reset_check_in: bool,
    /// When `true` on an `"update"`, preserves original scheduled times for strikethrough
    /// display and emits a subscriber delay push notification.
    pub is_delay_or_reschedule: bool,
    pub event: ItineraryEvent,
}

impl IncomingEvent {
    #[must_use]
    pub fn from_draft(draft: PendingDraftItem) -> Self {
        Self {
            action: draft.action,
            updates_event_id: draft.updates_event_id,
            cancel_reason: draft.cancel_reason,
            reset_check_in: draft.reset_check_in,
            is_delay_or_reschedule: draft.is_delay_or_reschedule,
            event: draft.event,
        }
    }

    #[must_use]
    pub fn into_draft(self) -> PendingDraftItem {
        PendingDraftItem {
            action: self.action,
            updates_event_id: self.updates_event_id,
            cancel_reason: self.cancel_reason,
            reset_check_in: self.reset_check_in,
            is_delay_or_reschedule: self.is_delay_or_reschedule,
            event: self.event,
        }
    }

    #[must_use]
    pub fn normalized_action(&self) -> &'static str {
        match self.action.trim().to_ascii_lowercase().as_str() {
            "cancel" | "cancelled" | "canceled" => "cancel",
            "update" | "edit" | "modify" => "update",
            _ => "add",
        }
    }
}

/// Summary of applying a batch of incoming parsed events against existing state.
#[derive(Debug, Clone, Default)]
pub struct MergeReport {
    pub added: usize,
    pub updated: usize,
    pub canceled: usize,
    pub duplicates_skipped: usize,
    pub saved_events: Vec<ItineraryEvent>,
    /// Subset of `saved_events` whose schedule changed due to a real delay/reschedule
    /// (`is_delay_or_reschedule == true`), used to notify subscribers.
    pub delayed_events: Vec<ItineraryEvent>,
    pub flagged_critical: Vec<String>,
    pub overwrite_conflicts: Vec<String>,
}

/// Inspect `incoming` against `existing` and report any proposed cancellations
/// or overwrites of already-populated fields. Filling in blank fields (such as
/// a follow-up Airbnb email supplying a previously missing street address) is
/// NOT treated as a conflict.
#[must_use]
pub fn detect_policy_conflicts(
    existing: &[ItineraryEvent],
    incoming: &[IncomingEvent],
) -> Vec<String> {
    let mut conflicts = Vec::new();
    for item in incoming {
        let action = item.normalized_action();
        let matched = find_matching_index(existing, item).map(|i| &existing[i]);
        if action == "cancel" {
            let label = matched
                .map(|e| e.title.as_str())
                .filter(|s| !s.trim().is_empty())
                .unwrap_or(item.event.title.as_str());
            conflicts.push(format!(
                "AI wants to mark '{label}' as Canceled. Check 'Allow AI to edit or cancel existing events' to approve."
            ));
            continue;
        }
        if let Some(base) = matched {
            let changed_fields = list_overwritten_fields(base, &item.event);
            if !changed_fields.is_empty() {
                conflicts.push(format!(
                    "AI wants to overwrite existing {} on '{}'. Check 'Allow AI to edit or cancel existing events' to approve.",
                    changed_fields.join(", "),
                    base.title
                ));
            }
        }
    }
    conflicts
}

/// Merge `incoming` events into `existing` in safe fill-blanks-only mode
/// (used by automated inbox scans and inbound email webhooks).
#[must_use]
pub fn apply_incoming_events(
    existing: &[ItineraryEvent],
    incoming: Vec<IncomingEvent>,
) -> MergeReport {
    apply_incoming_events_with_policy(existing, incoming, "default-trip", false)
}

/// Merge `incoming` events into `existing`, scoped to `default_trip_id` and
/// gated by `allow_edit_cancel` (when `true`, AI may overwrite existing
/// populated fields and soft-cancel events, never hard-delete).
#[must_use]
pub fn apply_incoming_events_with_policy(
    existing: &[ItineraryEvent],
    incoming: Vec<IncomingEvent>,
    default_trip_id: &str,
    allow_edit_cancel: bool,
) -> MergeReport {
    let mut working = existing.to_vec();
    let mut report = MergeReport::default();
    let trip_id = if default_trip_id.trim().is_empty() {
        "default-trip"
    } else {
        default_trip_id.trim()
    };

    for mut item in incoming {
        if item.event.trip_id.trim().is_empty() {
            item.event.trip_id = trip_id.to_owned();
        }
        let action = item.normalized_action();
        let matched_idx = find_matching_index(&working, &item);

        if action == "cancel" {
            if let Some(idx) = matched_idx {
                if !allow_edit_cancel {
                    report.overwrite_conflicts.push(format!(
                        "Blocked cancel of '{}' because edit/cancel permission is off.",
                        working[idx].title
                    ));
                    continue;
                }
                let mut canceled_ev = working[idx].clone();
                canceled_ev.status = EventStatus::Canceled;
                let reason = if !item.cancel_reason.trim().is_empty() {
                    item.cancel_reason.trim().to_owned()
                } else {
                    item.event.status_note.trim().to_owned()
                };
                if !reason.is_empty() {
                    canceled_ev.status_note = reason;
                }
                working[idx] = canceled_ev.clone();
                report.canceled += 1;
                report.saved_events.push(canceled_ev);
            } else {
                report.overwrite_conflicts.push(format!(
                    "Could not find an existing event matching '{}' to cancel.",
                    item.event.title
                ));
            }
            continue;
        }

        let final_event = if let Some(idx) = matched_idx {
            let conflicts = list_overwritten_fields(&working[idx], &item.event);
            if !allow_edit_cancel && !conflicts.is_empty() {
                report.overwrite_conflicts.push(format!(
                    "Blocked overwrite of {} on '{}' because edit/cancel permission is off.",
                    conflicts.join(", "),
                    working[idx].title
                ));
            }
            let mut merged = if allow_edit_cancel {
                merge_two_allowing_overwrite(&working[idx], &item.event)
            } else {
                merge_two(&working[idx], &item.event)
            };
            let time_changed = merged.start_time != working[idx].start_time
                || merged.end_time != working[idx].end_time;
            let mut is_real_delay = false;
            if allow_edit_cancel && time_changed {
                if item.is_delay_or_reschedule {
                    if merged.start_time != working[idx].start_time {
                        if let Some(old_start) = working[idx].start_time {
                            merged.original_start_time.get_or_insert(old_start);
                        }
                    }
                    if merged.end_time != working[idx].end_time {
                        if let Some(old_end) = working[idx].end_time {
                            merged.original_end_time.get_or_insert(old_end);
                        }
                    }
                    is_real_delay = true;
                } else {
                    // Silent user correction (typo / wrong initial time): never show crossed-out original time.
                    merged.original_start_time = None;
                    merged.original_end_time = None;
                }
            }
            if item.reset_check_in {
                if allow_edit_cancel {
                    merged.check_in_status = crate::models::CheckInStatus::Pending;
                    merged.check_in_eta = None;
                    merged.status = EventStatus::Scheduled;
                    merged.status_note.clear();
                    merged.reminder_count = 0;
                    merged.last_reminded_at = None;
                } else {
                    report.overwrite_conflicts.push(format!(
                        "Blocked resetting check-in flags on '{}' because edit/cancel permission is off.",
                        working[idx].title
                    ));
                }
            }
            if merged == working[idx] {
                report.duplicates_skipped += 1;
                continue;
            }
            working[idx] = merged.clone();
            report.updated += 1;
            if is_real_delay {
                report.delayed_events.push(merged.clone());
            }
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
        if let Some(idx) = existing.iter().position(|e| {
            normalize(&e.title) == inc_title && normalize(&e.location_name) == inc_loc
        }) {
            return Some(idx);
        }
    }

    // 4. Same event_type + matching tracking_number (e.g. flight/train number)
    //    within 24 hours — catches re-forwarded receipts even when titles differ.
    let inc_track = normalize(&incoming.event.tracking_number);
    if !inc_track.is_empty() {
        if let Some(inc_start) = incoming.event.start_time {
            if let Some(idx) = existing.iter().position(|e| {
                e.event_type == incoming.event.event_type
                    && normalize(&e.tracking_number) == inc_track
                    && e.start_time
                        .is_some_and(|st| (st - inc_start).num_seconds().abs() <= 24 * 60 * 60)
            }) {
                return Some(idx);
            }
        }
    }

    // 5. Same event_type + start_time within 15 min + matching city or provider
    //    — catches duplicate emails where AI rephrased title or omitted PNR.
    if let Some(inc_start) = incoming.event.start_time {
        let inc_city = normalize(&incoming.event.city);
        let inc_provider = normalize(&incoming.event.provider);
        if !inc_city.is_empty() || !inc_provider.is_empty() {
            if let Some(idx) = existing.iter().position(|e| {
                e.event_type == incoming.event.event_type
                    && e.start_time
                        .is_some_and(|st| (st - inc_start).num_seconds().abs() <= 15 * 60)
                    && ((!inc_city.is_empty() && normalize(&e.city) == inc_city)
                        || (!inc_provider.is_empty() && normalize(&e.provider) == inc_provider))
            }) {
                return Some(idx);
            }
        }
    }

    // 6. For explicit cancel actions, allow exact normalized title match if unique.
    if incoming.normalized_action() == "cancel" && !inc_title.is_empty() {
        let matches: Vec<usize> = existing
            .iter()
            .enumerate()
            .filter(|(_, e)| normalize(&e.title) == inc_title)
            .map(|(idx, _)| idx)
            .collect();
        if matches.len() == 1 {
            return matches.first().copied();
        }
    }

    None
}

fn conflicts_text(base: &str, patch: &str) -> bool {
    let b = base.trim();
    let p = patch.trim();
    if b.is_empty() || p.is_empty() {
        return false;
    }
    let bl = b.to_ascii_lowercase();
    let pl = p.to_ascii_lowercase();
    if bl == pl || pl.contains(&bl) || bl.contains(&pl) {
        return false;
    }
    true
}

fn list_overwritten_fields(base: &ItineraryEvent, patch: &ItineraryEvent) -> Vec<&'static str> {
    let mut fields = Vec::new();
    if let (Some(bs), Some(ps)) = (base.start_time, patch.start_time) {
        if bs != ps {
            fields.push("start time");
        }
    }
    if let (Some(be), Some(pe)) = (base.end_time, patch.end_time) {
        if be != pe {
            fields.push("end time");
        }
    }
    if conflicts_text(&base.timezone, &patch.timezone) {
        fields.push("timezone");
    }
    if conflicts_text(&base.end_timezone, &patch.end_timezone) {
        fields.push("arrival timezone");
    }
    if conflicts_text(&base.location_name, &patch.location_name) {
        fields.push("location");
    }
    if conflicts_text(&base.address, &patch.address) {
        fields.push("address");
    }
    if conflicts_text(&base.city, &patch.city) {
        fields.push("city");
    }
    if conflicts_text(&base.provider, &patch.provider) {
        fields.push("provider");
    }
    if conflicts_text(&base.tracking_number, &patch.tracking_number) {
        fields.push("tracking number");
    }
    fields
}

/// Fill in blank fields on `base` using non-empty fields from `patch`, never
/// erasing or overwriting existing populated values.
#[must_use]
pub fn merge_two(base: &ItineraryEvent, patch: &ItineraryEvent) -> ItineraryEvent {
    let mut merged = base.clone();

    if !patch.title.trim().is_empty() && merged.title.trim().is_empty() {
        merged.title = patch.title.trim().to_owned();
    }
    if merged.start_time.is_none() {
        if let Some(start) = patch.start_time {
            merged.start_time = Some(start);
        }
    }
    if merged.end_time.is_none() {
        if let Some(end) = patch.end_time {
            merged.end_time = Some(end);
        }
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
    merged.status_note = pick_filled(&merged.status_note, &patch.status_note);
    merged.details = merge_details(&merged.details, &patch.details);

    merged
}

/// Replace populated fields on `base` with non-empty revised values from `patch`
/// when `allow_edit_cancel` is explicitly enabled by the user.
#[must_use]
pub fn merge_two_allowing_overwrite(
    base: &ItineraryEvent,
    patch: &ItineraryEvent,
) -> ItineraryEvent {
    let mut merged = base.clone();

    if !patch.title.trim().is_empty() {
        merged.title = patch.title.trim().to_owned();
    }
    if let Some(start) = patch.start_time {
        merged.start_time = Some(start);
    }
    if let Some(end) = patch.end_time {
        merged.end_time = Some(end);
    }
    merged.timezone = pick_overwrite(&merged.timezone, &patch.timezone);
    merged.end_timezone = pick_overwrite(&merged.end_timezone, &patch.end_timezone);
    merged.location_name = pick_overwrite(&merged.location_name, &patch.location_name);
    merged.address = pick_overwrite(&merged.address, &patch.address);
    merged.city = pick_overwrite(&merged.city, &patch.city);
    merged.provider = pick_overwrite(&merged.provider, &patch.provider);
    merged.who = pick_overwrite(&merged.who, &patch.who);
    merged.booking_ref = pick_overwrite(&merged.booking_ref, &patch.booking_ref);
    merged.tracking_number = pick_overwrite(&merged.tracking_number, &patch.tracking_number);
    merged.tracking_url = pick_overwrite(&merged.tracking_url, &patch.tracking_url);
    merged.status_note = pick_overwrite(&merged.status_note, &patch.status_note);
    merged.details = merge_details(&merged.details, &patch.details);

    merged
}

fn pick_overwrite(base: &str, patch: &str) -> String {
    let p = patch.trim();
    if p.is_empty() {
        base.trim().to_owned()
    } else {
        p.to_owned()
    }
}

/// Prefer an updated non-empty patch value when the base is empty, or keep
/// base if patch is blank. When both are populated and patch is longer/more
/// specific (e.g. full address replacing partial), upgrade cleanly without losing info.
fn pick_filled(base: &str, patch: &str) -> String {
    let b = base.trim();
    let p = patch.trim();
    if p.is_empty() {
        return b.to_owned();
    }
    if b.is_empty() {
        return p.to_owned();
    }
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
    use crate::models::{CheckInStatus, EventType};
    use chrono::{TimeZone, Utc};

    fn blank_event(id: &str, title: &str, event_type: EventType) -> ItineraryEvent {
        ItineraryEvent {
            id: id.to_owned(),
            trip_id: "default-trip".to_owned(),
            title: title.to_owned(),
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
            event_type,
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
    fn follow_up_email_fills_missing_address_and_notes_without_duplicating() {
        let mut initial = blank_event("stay-1", "Airbnb Stay in Lisbon", EventType::Accommodation);
        initial.start_time = Some(Utc.with_ymd_and_hms(2026, 10, 1, 14, 0, 0).unwrap());
        initial.end_time = Some(Utc.with_ymd_and_hms(2026, 10, 5, 10, 0, 0).unwrap());
        initial.timezone = "Europe/Lisbon".to_owned();
        initial.location_name = "Alfama Flat".to_owned();
        initial.city = "Lisbon, Portugal".to_owned();
        initial.provider = "Host: Maria".to_owned();
        initial.booking_ref = "HMXYZ123".to_owned();
        initial.details = "Booked 4 nights.".to_owned();

        let mut follow_ev = blank_event(
            "temp-new-id",
            "Check-in Instructions",
            EventType::Accommodation,
        );
        follow_ev.address = "Rua das Escolas Gerais 42, 1100-213 Lisboa".to_owned();
        follow_ev.booking_ref = "hmxyz123".to_owned();
        follow_ev.details = "Lockbox code: 4829. WiFi: AlfamaGuest".to_owned();

        let followup = IncomingEvent {
            action: "update".to_owned(),
            updates_event_id: None,
            cancel_reason: String::new(),
            reset_check_in: false,
            is_delay_or_reschedule: false,
            event: follow_ev,
        };

        assert!(detect_policy_conflicts(
            std::slice::from_ref(&initial),
            std::slice::from_ref(&followup)
        )
        .is_empty());

        let report = apply_incoming_events(&[initial], vec![followup]);
        assert_eq!(report.added, 0);
        assert_eq!(report.updated, 1);
        assert!(report.flagged_critical.is_empty());
        assert!(report.overwrite_conflicts.is_empty());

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
        let mut ev = blank_event("draft-1", "Dinner with Alex", EventType::Dining);
        ev.location_name = "Downtown Bistro".to_owned();
        ev.city = "Lisbon".to_owned();
        ev.who = "Alex".to_owned();
        ev.details = "Time TBD".to_owned();

        let undated = IncomingEvent {
            action: "add".to_owned(),
            updates_event_id: None,
            cancel_reason: String::new(),
            reset_check_in: false,
            is_delay_or_reschedule: false,
            event: ev,
        };

        let report = apply_incoming_events(&[], vec![undated]);
        assert_eq!(report.added, 1);
        assert_eq!(report.flagged_critical.len(), 1);
        assert!(report.flagged_critical[0].contains("start date/time"));
    }

    #[test]
    fn two_distinct_flight_legs_with_same_pnr_are_not_collapsed() {
        let mut leg1 = blank_event("f1", "Flight JFK -> LIS", EventType::Flight);
        leg1.start_time = Some(Utc.with_ymd_and_hms(2026, 10, 1, 22, 0, 0).unwrap());
        leg1.end_time = Some(Utc.with_ymd_and_hms(2026, 10, 2, 5, 0, 0).unwrap());
        leg1.timezone = "America/New_York".to_owned();
        leg1.end_timezone = "Europe/Lisbon".to_owned();
        leg1.location_name = "JFK Airport".to_owned();
        leg1.city = "New York".to_owned();
        leg1.provider = "TAP Air Portugal".to_owned();
        leg1.booking_ref = "PNR777".to_owned();
        leg1.tracking_number = "TP 208".to_owned();

        let mut leg2_ev = blank_event("f2", "Flight LIS -> JFK", EventType::Flight);
        leg2_ev.start_time = Some(Utc.with_ymd_and_hms(2026, 10, 10, 11, 0, 0).unwrap());
        leg2_ev.end_time = Some(Utc.with_ymd_and_hms(2026, 10, 10, 19, 0, 0).unwrap());
        leg2_ev.timezone = "Europe/Lisbon".to_owned();
        leg2_ev.end_timezone = "America/New_York".to_owned();
        leg2_ev.location_name = "Lisbon Airport".to_owned();
        leg2_ev.city = "Lisbon".to_owned();
        leg2_ev.provider = "TAP Air Portugal".to_owned();
        leg2_ev.booking_ref = "PNR777".to_owned();
        leg2_ev.tracking_number = "TP 209".to_owned();

        let leg2 = IncomingEvent {
            action: "add".to_owned(),
            updates_event_id: None,
            cancel_reason: String::new(),
            reset_check_in: false,
            is_delay_or_reschedule: false,
            event: leg2_ev,
        };

        let report = apply_incoming_events(&[leg1], vec![leg2]);
        assert_eq!(report.added, 1);
        assert_eq!(report.updated, 0);
    }

    #[test]
    fn cancel_and_overwrite_require_allow_edit_cancel_permission() {
        let mut existing = blank_event("bus-1", "FlixBus Warsaw -> Vilnius", EventType::Transit);
        existing.start_time = Some(Utc.with_ymd_and_hms(2026, 12, 30, 8, 0, 0).unwrap());
        existing.location_name = "Warsaw West".to_owned();

        let mut cancel_ev = blank_event("tmp", "FlixBus Warsaw -> Vilnius", EventType::Transit);
        cancel_ev.status_note = "Strike canceled bus".to_owned();
        let cancel_req = IncomingEvent {
            action: "cancel".to_owned(),
            updates_event_id: Some("bus-1".to_owned()),
            cancel_reason: "Strike canceled bus".to_owned(),
            reset_check_in: false,
            is_delay_or_reschedule: false,
            event: cancel_ev,
        };

        // Denied when allow_edit_cancel = false
        let conflicts = detect_policy_conflicts(
            std::slice::from_ref(&existing),
            std::slice::from_ref(&cancel_req),
        );
        assert_eq!(conflicts.len(), 1);
        let denied = apply_incoming_events_with_policy(
            std::slice::from_ref(&existing),
            vec![cancel_req.clone()],
            "trip-dec",
            false,
        );
        assert_eq!(denied.canceled, 0);
        assert_eq!(denied.overwrite_conflicts.len(), 1);

        // Allowed when allow_edit_cancel = true -> soft-canceled, never deleted
        let approved = apply_incoming_events_with_policy(
            std::slice::from_ref(&existing),
            vec![cancel_req],
            "trip-dec",
            true,
        );
        assert_eq!(approved.canceled, 1);
        assert_eq!(approved.saved_events.len(), 1);
        assert_eq!(approved.saved_events[0].status, EventStatus::Canceled);
        assert_eq!(approved.saved_events[0].status_note, "Strike canceled bus");

        // Time overwrite also gated by allow_edit_cancel
        let mut revised = blank_event("tmp2", "FlixBus Warsaw -> Vilnius", EventType::Transit);
        let new_start = Utc.with_ymd_and_hms(2026, 12, 30, 11, 30, 0).unwrap();
        revised.start_time = Some(new_start);
        let revise_req = IncomingEvent {
            action: "update".to_owned(),
            updates_event_id: Some("bus-1".to_owned()),
            cancel_reason: String::new(),
            reset_check_in: false,
            is_delay_or_reschedule: false,
            event: revised,
        };
        assert_eq!(
            detect_policy_conflicts(
                std::slice::from_ref(&existing),
                std::slice::from_ref(&revise_req),
            )
            .len(),
            1
        );
        let applied =
            apply_incoming_events_with_policy(&[existing], vec![revise_req], "trip-dec", true);
        assert_eq!(applied.updated, 1);
        assert_eq!(applied.saved_events[0].start_time, Some(new_start));
    }

    #[test]
    fn skips_duplicate_event_even_with_rephrased_title_and_no_booking_ref() {
        let mut existing = blank_event("flt-1", "Flight ORD -> FCO", EventType::Flight);
        existing.trip_id = "trip-rome".to_owned();
        existing.start_time = Some(Utc.with_ymd_and_hms(2026, 12, 18, 22, 0, 0).unwrap());
        existing.tracking_number = "UA 970".to_owned();
        existing.provider = "United Airlines".to_owned();
        existing.city = "Chicago, IL".to_owned();

        // Rephrased title, omitted booking_ref, same flight number & date -> refused as duplicate.
        let mut dup = blank_event(
            "flt-tmp",
            "United Flight Chicago to Rome",
            EventType::Flight,
        );
        dup.start_time = Some(Utc.with_ymd_and_hms(2026, 12, 18, 22, 0, 0).unwrap());
        dup.tracking_number = "UA970".to_owned();
        dup.provider = "United Airlines".to_owned();
        dup.city = "Chicago, IL".to_owned();

        let incoming = IncomingEvent {
            action: "add".to_owned(),
            updates_event_id: None,
            cancel_reason: String::new(),
            reset_check_in: false,
            is_delay_or_reschedule: false,
            event: dup,
        };
        let report =
            apply_incoming_events_with_policy(&[existing], vec![incoming], "trip-rome", false);
        assert_eq!(report.added, 0);
        assert_eq!(report.updated, 0);
        assert_eq!(report.duplicates_skipped, 1);
        assert!(report.saved_events.is_empty());
    }

    #[test]
    fn ai_reset_check_in_clears_boarded_and_arrived_flags_when_edit_allowed() {
        let mut existing = blank_event("flt-jfk-fco", "Flight JFK -> FCO", EventType::Flight);
        existing.check_in_status = crate::models::CheckInStatus::Arrived;
        existing.status_note = "Arrived (12:42 AM CET)".to_owned();
        let req = IncomingEvent {
            action: "update".to_owned(),
            updates_event_id: Some("flt-jfk-fco".to_owned()),
            cancel_reason: String::new(),
            reset_check_in: true,
            is_delay_or_reschedule: false,
            event: blank_event("tmp", "Flight JFK -> FCO", EventType::Flight),
        };
        let report =
            apply_incoming_events_with_policy(&[existing], vec![req], "default-trip", true);
        assert_eq!(report.updated, 1);
        let saved = &report.saved_events[0];
        assert_eq!(saved.check_in_status, crate::models::CheckInStatus::Pending);
        assert!(saved.status_note.is_empty());
        assert_eq!(saved.status, EventStatus::Scheduled);
    }

    #[test]
    fn ai_delay_preserves_original_times_across_cascading_delays_while_correction_clears_them() {
        let orig_dep = Utc.with_ymd_and_hms(2026, 12, 29, 22, 25, 0).unwrap();
        let orig_arr = Utc.with_ymd_and_hms(2026, 12, 30, 6, 45, 0).unwrap();
        let delay1_dep = Utc.with_ymd_and_hms(2026, 12, 29, 23, 39, 0).unwrap();
        let delay1_arr = Utc.with_ymd_and_hms(2026, 12, 30, 7, 59, 0).unwrap();
        let delay2_dep = Utc.with_ymd_and_hms(2026, 12, 30, 0, 15, 0).unwrap();
        let delay2_arr = Utc.with_ymd_and_hms(2026, 12, 30, 8, 35, 0).unwrap();

        let mut existing = blank_event("flt-dl182", "Flight JFK -> FCO", EventType::Flight);
        existing.start_time = Some(orig_dep);
        existing.end_time = Some(orig_arr);

        // 1. First real airline delay: preserves original times and flags delayed_events for push.
        let mut patch1 = blank_event("tmp1", "Flight JFK -> FCO", EventType::Flight);
        patch1.start_time = Some(delay1_dep);
        patch1.end_time = Some(delay1_arr);
        patch1.status_note = "Delayed by 1 hour 14 minutes".to_owned();
        let r1 = apply_incoming_events_with_policy(
            &[existing],
            vec![IncomingEvent {
                action: "update".to_owned(),
                updates_event_id: Some("flt-dl182".to_owned()),
                cancel_reason: String::new(),
                reset_check_in: false,
                is_delay_or_reschedule: true,
                event: patch1,
            }],
            "trip-eu",
            true,
        );
        assert_eq!(r1.delayed_events.len(), 1);
        let after1 = r1.saved_events[0].clone();
        assert_eq!(after1.start_time, Some(delay1_dep));
        assert_eq!(after1.end_time, Some(delay1_arr));
        assert_eq!(after1.original_start_time, Some(orig_dep));
        assert_eq!(after1.original_end_time, Some(orig_arr));

        // 2. Second cascading delay: keeps the TRUE original scheduled times (orig_dep / orig_arr).
        let mut patch2 = blank_event("tmp2", "Flight JFK -> FCO", EventType::Flight);
        patch2.start_time = Some(delay2_dep);
        patch2.end_time = Some(delay2_arr);
        let r2 = apply_incoming_events_with_policy(
            &[after1],
            vec![IncomingEvent {
                action: "update".to_owned(),
                updates_event_id: Some("flt-dl182".to_owned()),
                cancel_reason: String::new(),
                reset_check_in: false,
                is_delay_or_reschedule: true,
                event: patch2,
            }],
            "trip-eu",
            true,
        );
        assert_eq!(r2.delayed_events.len(), 1);
        let after2 = r2.saved_events[0].clone();
        assert_eq!(after2.start_time, Some(delay2_dep));
        assert_eq!(after2.original_start_time, Some(orig_dep));
        assert_eq!(after2.original_end_time, Some(orig_arr));

        // 3. Silent user correction (is_delay_or_reschedule = false): clears strikethrough times and sends NO delay push.
        let mut fix = blank_event("tmp3", "Flight JFK -> FCO", EventType::Flight);
        fix.start_time = Some(orig_dep);
        fix.end_time = Some(orig_arr);
        let r3 = apply_incoming_events_with_policy(
            &[after2],
            vec![IncomingEvent {
                action: "update".to_owned(),
                updates_event_id: Some("flt-dl182".to_owned()),
                cancel_reason: String::new(),
                reset_check_in: false,
                is_delay_or_reschedule: false,
                event: fix,
            }],
            "trip-eu",
            true,
        );
        assert!(
            r3.delayed_events.is_empty(),
            "silent correction must not emit delay push"
        );
        let after3 = &r3.saved_events[0];
        assert_eq!(after3.original_start_time, None);
        assert_eq!(after3.original_end_time, None);
    }
}
