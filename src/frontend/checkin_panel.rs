use chrono::{DateTime, NaiveDateTime, Utc};
use dioxus::prelude::*;

use crate::frontend::api;
use crate::frontend::login::get_token;
use crate::models::{
    CheckInAction, CheckInRequest, CheckInResponse, CheckInStatus, EventStatus, EventType,
    ItineraryEvent,
};

fn parse_eta_input(raw: &str) -> Option<DateTime<Utc>> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    if let Ok(dt) = DateTime::parse_from_rfc3339(trimmed) {
        return Some(dt.with_timezone(&Utc));
    }
    if let Ok(naive) = NaiveDateTime::parse_from_str(trimmed, "%Y-%m-%dT%H:%M") {
        return Some(DateTime::from_naive_utc_and_offset(naive, Utc));
    }
    None
}

/// Select the most relevant scheduled event for 1-tap check-in:
/// 1. Currently active or recently ended (within 6h) and not yet Arrived.
/// 2. Otherwise the next upcoming scheduled event.
/// 3. Fallback to the last dated scheduled event.
fn pick_default_checkin_event(events: &[ItineraryEvent], now: DateTime<Utc>) -> Option<String> {
    let scheduled: Vec<&ItineraryEvent> = events
        .iter()
        .filter(|e| e.status != EventStatus::Canceled && e.start_time.is_some())
        .collect();
    if scheduled.is_empty() {
        return None;
    }
    if let Some(ev) = scheduled.iter().find(|e| {
        e.check_in_status != CheckInStatus::Arrived
            && (e.is_active_at(now)
                || e.end_time
                    .or(e.start_time)
                    .is_some_and(|end| end <= now && now <= end + chrono::Duration::hours(6)))
    }) {
        return Some(ev.id.clone());
    }
    if let Some(ev) = scheduled
        .iter()
        .find(|e| e.start_time.is_some_and(|s| s > now))
    {
        return Some(ev.id.clone());
    }
    scheduled.last().map(|e| e.id.clone())
}

/// Thumb-friendly mobile Traveler Check-In card for `/admin`.
#[component]
pub fn CheckInPanel(events: Vec<ItineraryEvent>, on_updated: EventHandler<String>) -> Element {
    let mut selected_id = use_signal(String::new);
    let mut open_action = use_signal(|| Option::<CheckInAction>::None);
    let mut eta_input = use_signal(String::new);
    let mut note_input = use_signal(String::new);
    let mut send_to_ai = use_signal(|| false);
    let mut busy = use_signal(|| false);
    let mut local_err = use_signal(|| Option::<String>::None);

    let scheduled: Vec<ItineraryEvent> = events
        .iter()
        .filter(|e| e.status != EventStatus::Canceled && e.start_time.is_some())
        .cloned()
        .collect();

    if scheduled.is_empty() {
        return rsx! {};
    }

    let current_id = {
        let cur = selected_id.read().clone();
        if !cur.is_empty() && scheduled.iter().any(|e| e.id == cur) {
            cur
        } else {
            pick_default_checkin_event(&scheduled, Utc::now()).unwrap_or_default()
        }
    };
    let current_event = scheduled
        .iter()
        .find(|e| e.id == current_id)
        .cloned()
        .or_else(|| scheduled.first().cloned());

    let Some(ev) = current_event else {
        return rsx! {};
    };
    let ev_id_for_submit = ev.id.clone();

    let submit_checkin = move |(action, event_id): (CheckInAction, String)| async move {
        let eta_raw = eta_input.read().trim().to_owned();
        let parsed_eta = if eta_raw.is_empty() {
            None
        } else {
            match parse_eta_input(&eta_raw) {
                Some(dt) => Some(dt),
                None => {
                    local_err.set(Some(
                        "Invalid ETA format. Use YYYY-MM-DDTHH:MM (UTC).".to_owned(),
                    ));
                    return;
                }
            }
        };

        busy.set(true);
        local_err.set(None);
        let req = CheckInRequest {
            action,
            new_eta: parsed_eta,
            note: note_input.read().trim().to_owned(),
            send_to_ai: action == CheckInAction::Changed && *send_to_ai.read(),
        };
        let tok = get_token();
        match api::post_json::<_, CheckInResponse>(
            &format!("/api/checkin/{event_id}"),
            tok.as_deref(),
            &req,
        )
        .await
        {
            Ok(resp) => {
                open_action.set(None);
                eta_input.set(String::new());
                note_input.set(String::new());
                send_to_ai.set(false);
                let mut summary = format!("Check-in saved: {}", resp.event.status_note);
                if let Some(ai) = resp.ai_reply {
                    summary.push_str(&format!(" {ai}"));
                }
                if resp.published {
                    summary.push_str(" Snapshot refreshed.");
                }
                if let Some(pm) = resp.push_message {
                    summary.push_str(&format!(" {pm}"));
                }
                if resp.family_notified > 0 {
                    summary.push_str(&format!(
                        " Notified {} family device(s).",
                        resp.family_notified
                    ));
                }
                on_updated.call(summary);
            }
            Err(e) => local_err.set(Some(e)),
        }
        busy.set(false);
    };

    let active_drawer = *open_action.read();
    let status_badge = match ev.check_in_status {
        CheckInStatus::Pending => "Pending",
        CheckInStatus::CheckedIn => "At Terminal / Boarded",
        CheckInStatus::Arrived => "Arrived ✓",
        CheckInStatus::CheckedOut => "Checked Out ✓",
        CheckInStatus::Delayed => "Delayed",
        CheckInStatus::Changed => "Changed",
        CheckInStatus::Canceled => "Canceled",
    };
    let is_transport = matches!(
        ev.event_type,
        EventType::Flight | EventType::Train | EventType::Car | EventType::Transit
    );
    let is_accommodation = ev.event_type == EventType::Accommodation;

    rsx! {
        div { id: "checkin", class: "card checkin-card",
            div { class: "section-header", style: "margin-bottom: 0.6rem;",
                div {
                    div { class: "eyebrow-teal", "TRAVELER QUICK CHECK-IN" }
                    h2 { "{ev.title}" }
                }
                div { class: "action-bar", style: "margin-bottom: 0;",
                    span { class: "status-badge accommodation", "{status_badge}" }
                }
            }

            if scheduled.len() > 1 {
                div { class: "input-group", style: "margin-bottom: 0.75rem;",
                    select {
                        class: "input-field",
                        value: "{ev.id}",
                        onchange: move |e| {
                            selected_id.set(e.value());
                            open_action.set(None);
                        },
                        for item in scheduled.iter() {
                            option { key: "ci-{item.id}", value: "{item.id}", "{item.title}" }
                        }
                    }
                }
            }

            if !ev.status_note.is_empty() {
                div { class: "status-note-pill", style: "margin-bottom: 0.75rem;", "{ev.status_note}" }
            }
            if let Some(err) = local_err.read().clone() {
                div { class: "alert-box alert-error", style: "margin-bottom: 0.65rem;", "{err}" }
            }

            div { class: "checkin-btn-grid",
                if is_transport && ev.check_in_status == CheckInStatus::Pending {
                    {
                        let id_boarded = ev_id_for_submit.clone();
                        rsx! {
                            button {
                                class: "btn btn-secondary checkin-btn",
                                disabled: *busy.read(),
                                onclick: move |_| {
                                    spawn(submit_checkin((CheckInAction::CheckedIn, id_boarded.clone())));
                                },
                                "✈ At Terminal / Boarded"
                            }
                        }
                    }
                }
                {
                    let id_arrived = ev_id_for_submit.clone();
                    rsx! {
                        button {
                            class: "btn checkin-btn",
                            disabled: *busy.read(),
                            onclick: move |_| {
                                spawn(submit_checkin((CheckInAction::Arrived, id_arrived.clone())));
                            },
                            "✓ Arrived"
                        }
                    }
                }
                if is_accommodation && ev.check_in_status == CheckInStatus::Arrived {
                    {
                        let id_checkout = ev_id_for_submit.clone();
                        rsx! {
                            button {
                                class: "btn btn-secondary checkin-btn",
                                disabled: *busy.read(),
                                onclick: move |_| {
                                    spawn(submit_checkin((CheckInAction::CheckedOut, id_checkout.clone())));
                                },
                                "✓ Checked Out"
                            }
                        }
                    }
                }
                button {
                    class: if active_drawer == Some(CheckInAction::Delayed) { "btn checkin-btn" } else { "btn btn-secondary checkin-btn" },
                    disabled: *busy.read(),
                    onclick: move |_| {
                        open_action.set(Some(CheckInAction::Delayed));
                        local_err.set(None);
                    },
                    "⏱ Delayed"
                }
                button {
                    class: if active_drawer == Some(CheckInAction::Changed) { "btn checkin-btn" } else { "btn btn-secondary checkin-btn" },
                    disabled: *busy.read(),
                    onclick: move |_| {
                        open_action.set(Some(CheckInAction::Changed));
                        local_err.set(None);
                    },
                    "✎ Changed"
                }
                button {
                    class: if active_drawer == Some(CheckInAction::Canceled) { "btn btn-danger checkin-btn" } else { "btn btn-secondary btn-danger checkin-btn" },
                    disabled: *busy.read(),
                    onclick: move |_| {
                        open_action.set(Some(CheckInAction::Canceled));
                        local_err.set(None);
                    },
                    "✕ Canceled"
                }
            }

            if let Some(action) = active_drawer {
                div { class: "checkin-drawer",
                    if action == CheckInAction::Delayed {
                        div { class: "input-group",
                            label { class: "input-label", "New Expected Date/Time (UTC, optional — leave blank for indefinite delay & 30-min reminders)" }
                            input {
                                class: "input-field mono",
                                r#type: "datetime-local",
                                value: "{eta_input}",
                                oninput: move |e| eta_input.set(e.value()),
                            }
                        }
                    }
                    div { class: "input-group",
                        label { class: "input-label",
                            match action {
                                CheckInAction::Delayed => "Note for family (optional, e.g. 'Bus hasn't arrived — no ETA yet')",
                                CheckInAction::Changed => "What changed? (shown to family, or sent to Gemini below)",
                                CheckInAction::Canceled => "Cancellation reason (optional)",
                                CheckInAction::CheckedIn
                                | CheckInAction::Arrived
                                | CheckInAction::CheckedOut => "Optional note",
                            }
                        }
                        textarea {
                            class: "input-field",
                            rows: "2",
                            value: "{note_input}",
                            oninput: move |e| note_input.set(e.value()),
                        }
                    }
                    if action == CheckInAction::Changed {
                        label { class: "checkbox-row", style: "margin-bottom: 0.75rem;",
                            input {
                                r#type: "checkbox",
                                checked: *send_to_ai.read(),
                                onchange: move |e| send_to_ai.set(e.checked()),
                            }
                            span { "Also send this note to Gemini to adjust the itinerary" }
                        }
                    }
                    div { class: "action-bar", style: "margin-bottom: 0;",
                        {
                            let id_go = ev_id_for_submit.clone();
                            let btn_label = match action {
                                CheckInAction::Delayed => "Send Delay Update",
                                CheckInAction::Changed => "Send Change Update",
                                CheckInAction::Canceled => "Confirm Soft-Cancel",
                                CheckInAction::CheckedIn => "Confirm At Terminal / Boarded",
                                CheckInAction::Arrived => "Confirm Arrived",
                                CheckInAction::CheckedOut => "Confirm Checked Out",
                            };
                            rsx! {
                                button {
                                    class: "btn btn-sm",
                                    disabled: *busy.read(),
                                    onclick: move |_| {
                                        spawn(submit_checkin((action, id_go.clone())));
                                    },
                                    if *busy.read() { "Updating..." } else { "{btn_label}" }
                                }
                            }
                        }
                        button {
                            class: "btn btn-secondary btn-sm",
                            onclick: move |_| open_action.set(None),
                            "Close"
                        }
                    }
                }
            }
        }
    }
}
