use chorale_core::{CellValue, ColumnDef, ColumnId, RowId, TableState};
use chorale_dioxus::{use_table, Table, UseTableHandle};
use chrono::{DateTime, NaiveDateTime, Utc};
use dioxus::prelude::*;
use serde::Deserialize;

use crate::frontend::admin_notifications::AdminNotificationCenter;
use crate::frontend::api;
use crate::frontend::backup_panel::BackupPanel;
use crate::frontend::checkin_panel::CheckInPanel;
use crate::frontend::location_panel::SilentLocationPanel;
use crate::frontend::login::{clear_auth, get_token};
use crate::frontend::push_settings::AdminPushSettings;
use crate::frontend::timeline_rows::effective_window;
use crate::frontend::trip_bar::TripBar;
use crate::models::{
    AdminBroadcastRequest, AdminBroadcastResponse, ChatMessage, ChatRequest, ChatResponse,
    CheckInStatus, EventStatus, EventStatusUpdateRequest, EventType, ItineraryEvent,
    PendingDraftItem, Trip, TripNotes,
};
use crate::routes::Route;

#[derive(Deserialize)]
struct AuthModeResp {
    local_dev: bool,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum EventFilter {
    All,
    NeedsAttention,
    Transport,
    Stays,
    Experiences,
}

impl EventFilter {
    fn matches(self, ev: &ItineraryEvent) -> bool {
        match self {
            Self::All => true,
            Self::NeedsAttention => {
                ev.status != EventStatus::Canceled && ev.missing_info().has_critical()
            }
            Self::Transport => matches!(
                ev.event_type,
                EventType::Flight | EventType::Train | EventType::Car | EventType::Transit
            ),
            Self::Stays => ev.event_type == EventType::Accommodation,
            Self::Experiences => matches!(
                ev.event_type,
                EventType::Dining | EventType::Experience | EventType::Activity
            ),
        }
    }
}

/// Row model for the unified Chorale events table (one table per panel).
#[derive(Clone, PartialEq)]
struct EventTableRow {
    event: ItineraryEvent,
    status_label: String,
    type_label: String,
    when_label: String,
    where_label: String,
}

impl EventTableRow {
    fn from_event(ev: ItineraryEvent) -> Self {
        let status_label = if ev.status == EventStatus::Canceled {
            "Canceled".to_owned()
        } else {
            ev.missing_info().summary()
        };
        let type_label = ev.event_type.label().to_owned();
        let when_label = ev
            .start_time
            .map(|dt| format_event_local_time(dt, &ev.timezone))
            .unwrap_or_else(|| "MISSING DATE".to_owned());
        let where_label = ev.display_place();
        Self {
            event: ev,
            status_label,
            type_label,
            when_label,
            where_label,
        }
    }
}

fn event_columns() -> Vec<ColumnDef<EventTableRow>> {
    vec![
        ColumnDef::new(ColumnId("status"), "Status", |r: &EventTableRow| {
            CellValue::Text(r.status_label.clone())
        })
        .sortable()
        .initial_width(150.0),
        ColumnDef::new(ColumnId("type"), "Type", |r: &EventTableRow| {
            CellValue::Text(r.type_label.clone())
        })
        .sortable()
        .initial_width(105.0),
        ColumnDef::new(ColumnId("title"), "What", |r: &EventTableRow| {
            CellValue::Text(r.event.title.clone())
        })
        .sortable()
        .initial_width(210.0),
        ColumnDef::new(ColumnId("when"), "When (Local)", |r: &EventTableRow| {
            CellValue::Text(r.when_label.clone())
        })
        .sortable()
        .initial_width(185.0),
        ColumnDef::new(ColumnId("where"), "Where", |r: &EventTableRow| {
            CellValue::Text(r.where_label.clone())
        })
        .sortable()
        .initial_width(180.0),
        ColumnDef::new(
            ColumnId("provider"),
            "Provider / Host",
            |r: &EventTableRow| {
                CellValue::Text(if r.event.provider.is_empty() {
                    r.event.who.clone()
                } else {
                    r.event.provider.clone()
                })
            },
        )
        .initial_width(145.0),
    ]
}

fn resolve_event_tz(tz_name: &str) -> chrono_tz::Tz {
    let trimmed = tz_name.trim();
    if trimmed.is_empty() {
        return chrono_tz::America::New_York;
    }
    trimmed
        .parse::<chrono_tz::Tz>()
        .unwrap_or(chrono_tz::America::New_York)
}

pub(crate) fn format_event_local_time(dt: DateTime<Utc>, tz_name: &str) -> String {
    let tz = resolve_event_tz(tz_name);
    dt.with_timezone(&tz)
        .format("%a, %b %-d, %-I:%M %p %Z")
        .to_string()
}

pub(crate) fn parse_local_input(raw: &str, tz_name: &str) -> Option<DateTime<Utc>> {
    use chrono::TimeZone;

    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    if let Ok(dt) = DateTime::parse_from_rfc3339(trimmed) {
        return Some(dt.with_timezone(&Utc));
    }
    let tz = resolve_event_tz(tz_name);
    let naive = NaiveDateTime::parse_from_str(trimmed, "%Y-%m-%dT%H:%M")
        .or_else(|_| NaiveDateTime::parse_from_str(trimmed, "%Y-%m-%d %H:%M"))
        .ok()?;
    tz.from_local_datetime(&naive)
        .earliest()
        .map(|dt| dt.with_timezone(&Utc))
}

pub(crate) fn format_local_for_input(dt: Option<DateTime<Utc>>, tz_name: &str) -> String {
    let tz = resolve_event_tz(tz_name);
    dt.map(|d| d.with_timezone(&tz).format("%Y-%m-%dT%H:%M").to_string())
        .unwrap_or_default()
}

#[component]
pub fn Admin() -> Element {
    let mut chat_input = use_signal(String::new);
    let mut chat_history = use_signal(|| {
        vec![ChatMessage {
            role: "assistant".to_owned(),
            content: "Paste any flight, train, hotel, car rental, or follow-up check-in email. Incomplete info is fine — missing dates will be flagged for you, and follow-up emails automatically fill in blanks.".to_owned(),
        }]
    });
    let mut events = use_signal(Vec::<ItineraryEvent>::new);
    let mut trips = use_signal(Vec::<Trip>::new);
    let mut selected_trip_id = use_signal(|| "default-trip".to_owned());
    let mut active_filter = use_signal(|| EventFilter::All);
    let mut loading_events = use_signal(|| false);
    let mut sending_chat = use_signal(|| false);
    let mut allow_edit_cancel = use_signal(|| false);
    let mut pending_drafts = use_signal(Vec::<PendingDraftItem>::new);
    let mut pending_confidence = use_signal(String::new);
    let mut pending_questions = use_signal(Vec::<String>::new);
    let mut error_msg = use_signal(|| Option::<String>::None);
    let mut status_msg = use_signal(|| Option::<String>::None);
    let mut trip_notes = use_signal(String::new);
    let mut saving_notes = use_signal(|| false);

    // Manual Add / Edit form state
    let mut show_form = use_signal(|| false);
    let mut edit_id = use_signal(String::new);
    let mut form_trip_id = use_signal(|| "default-trip".to_owned());
    let mut form_status = use_signal(|| EventStatus::Scheduled);
    let mut form_status_note = use_signal(String::new);
    let mut form_title = use_signal(String::new);
    let mut form_type = use_signal(|| "accommodation".to_owned());
    let mut form_start = use_signal(String::new);
    let mut form_end = use_signal(String::new);
    let mut form_tz = use_signal(String::new);
    let mut form_end_tz = use_signal(String::new);
    let mut form_location = use_signal(String::new);
    let mut form_city = use_signal(String::new);
    let mut form_address = use_signal(String::new);
    let mut form_provider = use_signal(String::new);
    let mut form_who = use_signal(String::new);
    let mut form_ref = use_signal(String::new);
    let mut broadcast_msg = use_signal(String::new);
    let mut broadcast_sending = use_signal(|| false);
    let mut broadcast_feedback = use_signal(|| Option::<(bool, String)>::None);

    let mut form_tracking_num = use_signal(String::new);
    let mut form_tracking_url = use_signal(String::new);
    let mut form_details = use_signal(String::new);
    let mut saving_form = use_signal(|| false);

    let navigator = use_navigator();

    // Auth guard: allow seamless access in LOCAL_DEV=true; otherwise require JWT.
    use_effect(move || {
        if get_token().is_some() {
            return;
        }
        spawn(async move {
            match api::get_json::<AuthModeResp>("/api/auth/mode").await {
                Ok(m) if m.local_dev => {}
                Ok(_) => {
                    navigator.push(Route::Login {});
                }
                Err(_) => {}
            }
        });
    });

    let fetch_admin_events = move || async move {
        loading_events.set(true);
        let tok = get_token();
        match api::get_json_authed::<Vec<ItineraryEvent>>("/api/events", tok.as_deref()).await {
            Ok(list) => events.set(list),
            Err(e) if e == "SSR skip" => {}
            Err(e) => error_msg.set(Some(e)),
        }
        if let Ok(trip_list) = api::get_json_authed::<Vec<Trip>>("/api/trips", tok.as_deref()).await
        {
            let current_sel = selected_trip_id.read().clone();
            if current_sel != "__all__"
                && !trip_list.is_empty()
                && !trip_list.iter().any(|t| t.id == current_sel)
            {
                if let Some(first) = trip_list.first() {
                    selected_trip_id.set(first.id.clone());
                }
            }
            trips.set(trip_list);
        }
        if let Ok(n) = api::get_json_authed::<TripNotes>("/api/notes", tok.as_deref()).await {
            trip_notes.set(n.notes);
        }
        loading_events.set(false);
    };

    let _initial_load = use_resource(fetch_admin_events);

    let mut load_event_into_form = move |ev: ItineraryEvent| {
        edit_id.set(ev.id);
        form_trip_id.set(if ev.trip_id.is_empty() {
            "default-trip".to_owned()
        } else {
            ev.trip_id
        });
        form_status.set(ev.status);
        form_status_note.set(ev.status_note);
        form_title.set(ev.title);
        form_type.set(ev.event_type.to_string());
        let end_tz_eff = if ev.end_timezone.trim().is_empty() {
            ev.timezone.as_str()
        } else {
            ev.end_timezone.as_str()
        };
        form_start.set(format_local_for_input(ev.start_time, &ev.timezone));
        form_end.set(format_local_for_input(ev.end_time, end_tz_eff));
        form_tz.set(ev.timezone);
        form_end_tz.set(ev.end_timezone);
        form_location.set(ev.location_name);
        form_city.set(ev.city);
        form_address.set(ev.address);
        form_provider.set(ev.provider);
        form_who.set(ev.who);
        form_ref.set(ev.booking_ref);
        form_tracking_num.set(ev.tracking_number);
        form_tracking_url.set(ev.tracking_url);
        form_details.set(ev.details);
        show_form.set(true);
    };

    let mut reset_form = move || {
        let cur_trip = selected_trip_id.read().clone();
        let default_tid = if cur_trip == "__all__" {
            trips
                .read()
                .first()
                .map_or_else(|| "default-trip".to_owned(), |t| t.id.clone())
        } else {
            cur_trip
        };
        edit_id.set(String::new());
        form_trip_id.set(default_tid);
        form_status.set(EventStatus::Scheduled);
        form_status_note.set(String::new());
        form_title.set(String::new());
        form_type.set("accommodation".to_owned());
        form_start.set(String::new());
        form_end.set(String::new());
        form_tz.set(String::new());
        form_end_tz.set(String::new());
        form_location.set(String::new());
        form_city.set(String::new());
        form_address.set(String::new());
        form_provider.set(String::new());
        form_who.set(String::new());
        form_ref.set(String::new());
        form_tracking_num.set(String::new());
        form_tracking_url.set(String::new());
        form_details.set(String::new());
        show_form.set(true);
    };

    let on_send_chat = move |force_save: bool| async move {
        let text = chat_input.read().trim().to_owned();
        if !force_save && text.is_empty() {
            return;
        }
        if !force_save {
            chat_input.set(String::new());
            chat_history.write().push(ChatMessage {
                role: "user".to_owned(),
                content: text.clone(),
            });
        }
        sending_chat.set(true);
        error_msg.set(None);
        status_msg.set(None);

        let payload = ChatRequest {
            message: text,
            history: chat_history.read().clone(),
            trip_id: selected_trip_id.read().clone(),
            allow_edit_cancel: *allow_edit_cancel.read(),
            force_save,
            pending_drafts: pending_drafts.read().clone(),
        };
        let tok = get_token();
        match api::post_json::<_, ChatResponse>("/api/chat", tok.as_deref(), &payload).await {
            Ok(data) => {
                chat_history.write().push(ChatMessage {
                    role: "assistant".to_owned(),
                    content: data.reply,
                });
                if data.needs_clarification {
                    pending_drafts.set(data.pending_drafts);
                    pending_confidence.set(data.confidence);
                    pending_questions.set(data.questions);
                } else {
                    pending_drafts.set(Vec::new());
                    pending_confidence.set(String::new());
                    pending_questions.set(Vec::new());
                    fetch_admin_events().await;
                }
            }
            Err(e) => error_msg.set(Some(e)),
        }
        sending_chat.set(false);
    };

    let on_save_manual = move |_| async move {
        let title = form_title.read().trim().to_owned();
        if title.is_empty() {
            error_msg.set(Some("Please enter a title for the event.".to_owned()));
            return;
        }
        let start_tz_val = form_tz.read().trim().to_owned();
        let end_tz_raw = form_end_tz.read().trim().to_owned();
        let end_tz_val = if end_tz_raw.is_empty() {
            start_tz_val.clone()
        } else {
            end_tz_raw
        };
        let start_raw = form_start.read().trim().to_owned();
        let start_time = if start_raw.is_empty() {
            None
        } else {
            match parse_local_input(&start_raw, &start_tz_val) {
                Some(dt) => Some(dt),
                None => {
                    error_msg.set(Some(
                        "Invalid start time format. Use YYYY-MM-DDTHH:MM (event local time) or RFC3339."
                            .to_owned(),
                    ));
                    return;
                }
            }
        };
        let end_raw = form_end.read().trim().to_owned();
        let end_time = if end_raw.is_empty() {
            None
        } else {
            match parse_local_input(&end_raw, &end_tz_val) {
                Some(dt) => Some(dt),
                None => {
                    error_msg.set(Some(
                        "Invalid end time format. Use YYYY-MM-DDTHH:MM (event local time) or RFC3339."
                            .to_owned(),
                    ));
                    return;
                }
            }
        };
        if let (Some(s), Some(e)) = (start_time, end_time) {
            if e < s {
                error_msg.set(Some(
                    "End time cannot be earlier than start time.".to_owned(),
                ));
                return;
            }
        }
        saving_form.set(true);
        error_msg.set(None);
        status_msg.set(None);

        let ev = ItineraryEvent {
            id: edit_id.read().trim().to_owned(),
            trip_id: form_trip_id.read().trim().to_owned(),
            title,
            start_time,
            end_time,
            timezone: form_tz.read().trim().to_owned(),
            end_timezone: form_end_tz.read().trim().to_owned(),
            location_name: form_location.read().trim().to_owned(),
            address: form_address.read().trim().to_owned(),
            city: form_city.read().trim().to_owned(),
            provider: form_provider.read().trim().to_owned(),
            who: form_who.read().trim().to_owned(),
            booking_ref: form_ref.read().trim().to_owned(),
            tracking_number: form_tracking_num.read().trim().to_owned(),
            tracking_url: form_tracking_url.read().trim().to_owned(),
            details: form_details.read().trim().to_owned(),
            event_type: EventType::from_wire(&form_type.read()),
            source: "manual".to_owned(),
            status: *form_status.read(),
            status_note: form_status_note.read().trim().to_owned(),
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

        let tok = get_token();
        match api::post_json::<_, ItineraryEvent>("/api/events", tok.as_deref(), &ev).await {
            Ok(_) => {
                show_form.set(false);
                status_msg.set(Some("Event saved.".to_owned()));
                fetch_admin_events().await;
            }
            Err(e) => error_msg.set(Some(e)),
        }
        saving_form.set(false);
    };

    let on_save_notes = move |_| async move {
        saving_notes.set(true);
        error_msg.set(None);
        status_msg.set(None);
        let payload = TripNotes {
            notes: trip_notes.read().clone(),
        };
        let tok = get_token();
        match api::post_json::<_, TripNotes>("/api/notes", tok.as_deref(), &payload).await {
            Ok(_) => status_msg.set(Some("Custom trip notes saved and live.".to_owned())),
            Err(e) => error_msg.set(Some(e)),
        }
        saving_notes.set(false);
    };

    let on_delete_event = move |id: String| async move {
        error_msg.set(None);
        let tok = get_token();
        match api::delete_req(&format!("/api/events/{id}"), tok.as_deref()).await {
            Ok(()) => {
                status_msg.set(Some("Event deleted.".to_owned()));
                fetch_admin_events().await;
            }
            Err(e) => error_msg.set(Some(e)),
        }
    };

    let on_toggle_status = move |(id, next_status): (String, EventStatus)| async move {
        error_msg.set(None);
        status_msg.set(None);
        let req = EventStatusUpdateRequest {
            status: next_status,
            status_note: None,
        };
        let tok = get_token();
        match api::post_json::<_, ItineraryEvent>(
            &format!("/api/events/{id}/status"),
            tok.as_deref(),
            &req,
        )
        .await
        {
            Ok(_) => {
                let label = if next_status == EventStatus::Canceled {
                    "Event marked Canceled (hidden from family view; click Restore anytime)."
                } else {
                    "Event restored to Scheduled."
                };
                status_msg.set(Some(label.to_owned()));
                fetch_admin_events().await;
            }
            Err(e) => error_msg.set(Some(e)),
        }
    };

    let all_events = events.read().clone();
    let all_trips = trips.read().clone();
    let cur_trip_id = selected_trip_id.read().clone();
    let scoped_events: Vec<ItineraryEvent> = if cur_trip_id == "__all__" {
        all_events
    } else {
        all_events
            .into_iter()
            .filter(|e| e.trip_id == cur_trip_id || e.trip_id.is_empty())
            .collect()
    };
    let critical_events: Vec<ItineraryEvent> = scoped_events
        .iter()
        .filter(|e| e.status != EventStatus::Canceled && e.missing_info().has_critical())
        .cloned()
        .collect();
    let current_filter = *active_filter.read();
    let mut filtered_events: Vec<ItineraryEvent> = scoped_events
        .iter()
        .filter(|e| current_filter.matches(e))
        .cloned()
        .collect();
    sort_events_chronologically(&mut filtered_events, &scoped_events);
    let current_pending = pending_drafts.read().clone();
    let has_pending = !current_pending.is_empty() || !pending_questions.read().is_empty();

    rsx! {
        div { class: "container container-wide",
            div { class: "nav-header",
                a { href: "/", class: "nav-link", "← View Timeline" }
                div { style: "display: flex; gap: 0.5rem; align-items: center; flex-wrap: wrap;",
                    AdminNotificationCenter {}
                    button {
                        class: "btn btn-secondary btn-sm",
                        onclick: move |_| {
                            clear_auth();
                            let _ = dioxus::document::eval("window.location.assign('/');");
                        },
                        "Exit Admin"
                    }
                }
            }

            h1 { "Itinerary Admin Console" }
            p { class: "muted-line", style: "margin-bottom: 1rem;",
                "Forward booking emails or paste them below for Gemini to parse, add manual stays and plans, and check in while traveling. Changes publish to the family viewer automatically."
            }

            crate::frontend::pass_vault::PassShareBridge {
                on_attached: move |msg: String| {
                    status_msg.set(Some(msg));
                    spawn(fetch_admin_events());
                },
            }

            TripBar {
                trips: all_trips.clone(),
                selected_trip_id: cur_trip_id.clone(),
                on_select: move |tid: String| selected_trip_id.set(tid),
                on_created: move |created: Trip| {
                    selected_trip_id.set(created.id.clone());
                    status_msg.set(Some(format!("Created trip '{}'.", created.name)));
                    spawn(fetch_admin_events());
                },
                on_share_updated: move |_msg: String| {
                    spawn(async move {
                        let tok = get_token();
                        if let Ok(list) = api::get_json_authed::<Vec<Trip>>("/api/trips", tok.as_deref()).await {
                            trips.set(list);
                        }
                    });
                },
            }

            CheckInPanel {
                events: scoped_events.clone(),
                on_updated: move |msg: String| {
                    status_msg.set(Some(msg));
                    spawn(fetch_admin_events());
                },
            }

            // Custom Admin Broadcast to Subscribers
            div { class: "card", style: "margin-bottom: 1.25rem;",
                h2 { style: "margin-bottom: 0.35rem;", "Send Update to Subscribers" }
                p { class: "muted-line", style: "margin-bottom: 0.75rem;",
                    "Send a custom push notification to everyone subscribed to live updates."
                }
                div { style: "display: flex; flex-wrap: wrap; gap: 0.5rem; align-items: center;",
                    input {
                        class: "input-field",
                        style: "flex: 1 1 220px;",
                        r#type: "text",
                        maxlength: "240",
                        placeholder: "e.g., Landed early, grabbing coffee before heading over!",
                        value: "{broadcast_msg}",
                        oninput: move |e| broadcast_msg.set(e.value()),
                    }
                    button {
                        class: "btn",
                        r#type: "button",
                        disabled: broadcast_sending() || broadcast_msg.read().trim().is_empty(),
                        onclick: move |_| {
                            let text = broadcast_msg.read().trim().to_owned();
                            if text.is_empty() {
                                return;
                            }
                            broadcast_sending.set(true);
                            broadcast_feedback.set(None);
                            spawn(async move {
                                let tok = get_token();
                                let req = AdminBroadcastRequest {
                                    title: String::new(),
                                    message: text,
                                };
                                match api::post_json::<_, AdminBroadcastResponse>(
                                    "/api/admin/broadcast",
                                    tok.as_deref(),
                                    &req,
                                )
                                .await
                                {
                                    Ok(resp) => {
                                        broadcast_msg.set(String::new());
                                        broadcast_feedback.set(Some((
                                            false,
                                            format!(
                                                "Sent push notification to {} subscriber(s).",
                                                resp.notified
                                            ),
                                        )));
                                    }
                                    Err(e) => {
                                        broadcast_feedback
                                            .set(Some((true, format!("Failed to send: {e}"))));
                                    }
                                }
                                broadcast_sending.set(false);
                            });
                        },
                        if broadcast_sending() { "Sending…" } else { "Send Push" }
                    }
                }
                if let Some((is_err, text)) = broadcast_feedback.read().clone() {
                    div {
                        class: if is_err { "alert-box alert-error" } else { "alert-box alert-ok" },
                        style: "margin-top: 0.6rem; margin-bottom: 0;",
                        "{text}"
                    }
                }
            }

            // Action Bar
            div { class: "action-bar",
                button {
                    class: "btn",
                    onclick: move |_| reset_form(),
                    "+ Add Manual Event"
                }
            }

            if let Some(err) = error_msg.read().clone() {
                div { class: "alert-box alert-error", "{err}" }
            }
            if let Some(ok) = status_msg.read().clone() {
                div { class: "alert-box alert-ok", "{ok}" }
            }

            // Critical Missing-Info Attention Panel
            if !critical_events.is_empty() {
                div { class: "alert-box alert-warn",
                    strong { "Needs Your Attention ({critical_events.len()} item(s) missing critical details):" }
                    div { class: "attention-list",
                        for ev in critical_events {
                            {
                                let key_id = ev.id.clone();
                                let summary = ev.missing_info().summary();
                                let display_title = if ev.title.trim().is_empty() {
                                    "Untitled event".to_owned()
                                } else {
                                    ev.title.clone()
                                };
                                let ev_for_edit = ev.clone();
                                rsx! {
                                    div { key: "{key_id}", class: "attention-row",
                                        span {
                                            strong { "{display_title}" }
                                            " — {summary}"
                                        }
                                        button {
                                            class: "btn btn-sm",
                                            onclick: move |_| load_event_into_form(ev_for_edit.clone()),
                                            "Fill In"
                                        }
                                    }
                                }
                            }
                        }
                    }
                }
            }

            // Manual Add / Edit Form
            if *show_form.read() {
                div { class: "card", style: "margin-bottom: 1.5rem;",
                    h2 { style: "margin-bottom: 1rem;",
                        if edit_id.read().is_empty() { "Add Manual Event" } else { "Edit Event" }
                    }
                    div { class: "form-grid",
                        div { class: "input-group",
                            label { class: "input-label", "Title (What) *" }
                            input {
                                class: "input-field",
                                placeholder: "e.g. Stay at Alex's Apartment",
                                value: "{form_title}",
                                oninput: move |e| form_title.set(e.value()),
                            }
                        }
                        div { class: "input-group",
                            label { class: "input-label", "Category" }
                            select {
                                class: "input-field",
                                value: "{form_type}",
                                onchange: move |e| form_type.set(e.value()),
                                for ty in EventType::ALL {
                                    option { key: "{ty}", value: "{ty}", "{ty.label()}" }
                                }
                            }
                        }
                        div { class: "input-group",
                            label { class: "input-label", "Start Time (Event Local: YYYY-MM-DDTHH:MM) *" }
                            input {
                                class: "input-field mono",
                                placeholder: "2026-10-12T15:00",
                                value: "{form_start}",
                                oninput: move |e| form_start.set(e.value()),
                            }
                        }
                        div { class: "input-group",
                            label { class: "input-label", "End Time (Event Local: YYYY-MM-DDTHH:MM)" }
                            input {
                                class: "input-field mono",
                                placeholder: "2026-10-15T11:00",
                                value: "{form_end}",
                                oninput: move |e| form_end.set(e.value()),
                            }
                        }
                        div { class: "input-group",
                            label { class: "input-label", "Departure / Start Timezone (IANA)" }
                            input {
                                class: "input-field mono",
                                placeholder: "America/New_York",
                                value: "{form_tz}",
                                oninput: move |e| form_tz.set(e.value()),
                            }
                        }
                        div { class: "input-group",
                            label { class: "input-label", "Arrival / End Timezone (if different)" }
                            input {
                                class: "input-field mono",
                                placeholder: "Europe/Rome (blank if same)",
                                value: "{form_end_tz}",
                                oninput: move |e| form_end_tz.set(e.value()),
                            }
                        }
                        div { class: "input-group",
                            label { class: "input-label", "Location Name (Where) *" }
                            input {
                                class: "input-field",
                                placeholder: "Airport, Hotel, or Friend's Apartment",
                                value: "{form_location}",
                                oninput: move |e| form_location.set(e.value()),
                            }
                        }
                        div { class: "input-group",
                            label { class: "input-label", "City / Country" }
                            input {
                                class: "input-field",
                                placeholder: "Lisbon, Portugal",
                                value: "{form_city}",
                                oninput: move |e| form_city.set(e.value()),
                            }
                        }
                        div { class: "input-group",
                            label { class: "input-label", "Street Address" }
                            input {
                                class: "input-field",
                                placeholder: "Full street address (for Google Maps)",
                                value: "{form_address}",
                                oninput: move |e| form_address.set(e.value()),
                            }
                        }
                        div { class: "input-group",
                            label { class: "input-label", "Provider / Host (Airline, Hotel, Bus/Rail, Host)" }
                            input {
                                class: "input-field",
                                placeholder: "Delta / FlixBus / Host: Maria (+351 ...)",
                                value: "{form_provider}",
                                oninput: move |e| form_provider.set(e.value()),
                            }
                        }
                        div { class: "input-group",
                            label { class: "input-label", "With / Companions (optional)" }
                            input {
                                class: "input-field",
                                placeholder: "People you're traveling with / meeting",
                                value: "{form_who}",
                                oninput: move |e| form_who.set(e.value()),
                            }
                        }
                        div { class: "input-group",
                            label { class: "input-label", "Booking / Confirmation Ref" }
                            input {
                                class: "input-field mono",
                                placeholder: "PNR / Confirmation #",
                                value: "{form_ref}",
                                oninput: move |e| form_ref.set(e.value()),
                            }
                        }
                        div { class: "input-group",
                            label { class: "input-label", "Tracking # (Flight / Train / Bus #)" }
                            input {
                                class: "input-field mono",
                                placeholder: "e.g. DL 412, FlixBus 042, PKP EIP 1300",
                                value: "{form_tracking_num}",
                                oninput: move |e| form_tracking_num.set(e.value()),
                            }
                        }
                        div { class: "input-group",
                            label { class: "input-label", "Live Tracking URL (optional)" }
                            input {
                                class: "input-field",
                                placeholder: "https://...",
                                value: "{form_tracking_url}",
                                oninput: move |e| form_tracking_url.set(e.value()),
                            }
                        }
                        div { class: "input-group",
                            label { class: "input-label", "Trip" }
                            select {
                                class: "input-field",
                                value: "{form_trip_id}",
                                onchange: move |e| form_trip_id.set(e.value()),
                                for t in all_trips.iter() {
                                    option { key: "form-trip-{t.id}", value: "{t.id}", "{t.name}" }
                                }
                            }
                        }
                        div { class: "input-group",
                            label { class: "input-label", "Live Status Note (shown prominently in amber)" }
                            input {
                                class: "input-field",
                                placeholder: "e.g. Delayed ~30 min — waiting on bus",
                                value: "{form_status_note}",
                                oninput: move |e| form_status_note.set(e.value()),
                            }
                        }
                    }
                    div { class: "input-group", style: "margin-top: 0.75rem;",
                        label { class: "input-label", "Notes / Details (check-in rules, lockbox, gate, seat)" }
                        textarea {
                            class: "input-field",
                            rows: "3",
                            value: "{form_details}",
                            oninput: move |e| form_details.set(e.value()),
                        }
                    }
                    div { class: "action-bar", style: "margin-top: 1rem;",
                        button {
                            class: "btn",
                            disabled: *saving_form.read(),
                            onclick: on_save_manual,
                            if *saving_form.read() { "Saving..." } else { "Save Event" }
                        }
                        button {
                            class: "btn btn-secondary",
                            onclick: move |_| show_form.set(false),
                            "Cancel"
                        }
                    }
                }
            }

            // Section 1: AI Parser Chat
            div { style: "margin-bottom: 2rem;",
                div { class: "section-header", style: "margin-bottom: 0.5rem;",
                    h2 { "AI Email & Note Parser (Gemini)" }
                    label { class: "checkbox-row",
                        input {
                            r#type: "checkbox",
                            checked: *allow_edit_cancel.read(),
                            onchange: move |e| allow_edit_cancel.set(e.checked()),
                        }
                        span { "Allow AI to edit or cancel existing events" }
                    }
                }
                if has_pending {
                    div { class: "alert-box alert-warn draft-review-card",
                        div { class: "section-header", style: "margin-bottom: 0.5rem;",
                            strong { "Pending AI Draft — Review Before Saving" }
                            if !pending_confidence.read().is_empty() {
                                span { class: "status-badge activity",
                                    "Confidence: {pending_confidence.read().to_uppercase()}"
                                }
                            }
                        }
                        if !pending_questions.read().is_empty() {
                            ul { class: "draft-questions",
                                for (qi, q) in pending_questions.read().iter().enumerate() {
                                    li { key: "q-{qi}", "{q}" }
                                }
                            }
                        }
                        if !current_pending.is_empty() {
                            div { class: "attention-list", style: "margin-bottom: 0.75rem;",
                                for (di, draft) in current_pending.iter().enumerate() {
                                    {
                                        let act = draft.action.to_uppercase();
                                        let title = if draft.event.title.is_empty() {
                                            "Untitled event".to_owned()
                                        } else {
                                            draft.event.title.clone()
                                        };
                                        let when = draft
                                            .event
                                            .start_time
                                            .map(|dt| format_event_local_time(dt, &draft.event.timezone))
                                            .unwrap_or_else(|| "Date TBD".to_owned());
                                        rsx! {
                                            div { key: "draft-{di}", class: "attention-row",
                                                span {
                                                    strong { "[{act}] {title}" }
                                                    " · {when}"
                                                    if !draft.cancel_reason.is_empty() {
                                                        " — {draft.cancel_reason}"
                                                    }
                                                }
                                            }
                                        }
                                    }
                                }
                            }
                        }
                        div { class: "action-bar", style: "margin-bottom: 0;",
                            button {
                                class: "btn btn-sm",
                                disabled: *sending_chat.read() || current_pending.is_empty(),
                                onclick: move |_| { spawn(on_send_chat(true)); },
                                "Save Anyway (Override)"
                            }
                            button {
                                class: "btn btn-secondary btn-sm",
                                onclick: move |_| {
                                    pending_drafts.set(Vec::new());
                                    pending_confidence.set(String::new());
                                    pending_questions.set(Vec::new());
                                },
                                "Discard Draft"
                            }
                        }
                    }
                }
                div { class: "chat-container",
                    div { class: "chat-history",
                        for (idx, msg) in chat_history.read().iter().enumerate() {
                            {
                                let cls = if msg.role == "user" { "chat-msg user" } else { "chat-msg assistant" };
                                rsx! {
                                    div { key: "msg-{idx}", class: cls, "{msg.content}" }
                                }
                            }
                        }
                        if *sending_chat.read() {
                            div { class: "chat-msg assistant", "Gemini is extracting and merging details..." }
                        }
                    }
                    div { class: "chat-input-area",
                        textarea {
                            class: "chat-input",
                            rows: "2",
                            placeholder: if has_pending {
                                "Reply to clarify Gemini's question above..."
                            } else {
                                "Paste a booking confirmation, follow-up host message, or quick trip note..."
                            },
                            value: "{chat_input}",
                            oninput: move |e| chat_input.set(e.value()),
                        }
                        button {
                            class: "btn",
                            onclick: move |_| { spawn(on_send_chat(false)); },
                            disabled: *sending_chat.read(),
                            if has_pending { "Send" } else { "Parse" }
                        }
                    }
                }
            }

            // Section 1b: Custom Trip Notes (shown prominently on Timeline & deployed page)
            div { class: "card", style: "margin-bottom: 2rem;",
                div { class: "section-header", style: "margin-bottom: 0.5rem;",
                    h2 { "Custom Trip Notes" }
                    button {
                        class: "btn btn-sm",
                        disabled: *saving_notes.read(),
                        onclick: on_save_notes,
                        if *saving_notes.read() { "Saving..." } else { "Save Notes" }
                    }
                }
                p { class: "muted-line", style: "margin-bottom: 0.6rem;",
                    "Add general trip info for viewers (emergency contacts, international phone/WhatsApp number, travel insurance, general reminders)."
                }
                textarea {
                    class: "input-field",
                    rows: "4",
                    placeholder: "e.g. Best way to reach me is WhatsApp +1-555-... | Travel insurance policy #...",
                    value: "{trip_notes}",
                    oninput: move |e| trip_notes.set(e.value()),
                }
            }

            // Section 2: Unified Chorale Events Table (one table per panel)
            div {
                div { class: "section-header",
                    h2 { "All Itinerary Events ({filtered_events.len()})" }
                    div { class: "filter-bar",
                        button {
                            class: if current_filter == EventFilter::All { "btn btn-sm" } else { "btn btn-secondary btn-sm" },
                            onclick: move |_| active_filter.set(EventFilter::All),
                            "All"
                        }
                        button {
                            class: if current_filter == EventFilter::NeedsAttention { "btn btn-sm" } else { "btn btn-secondary btn-sm" },
                            onclick: move |_| active_filter.set(EventFilter::NeedsAttention),
                            "Needs Attention"
                        }
                        button {
                            class: if current_filter == EventFilter::Transport { "btn btn-sm" } else { "btn btn-secondary btn-sm" },
                            onclick: move |_| active_filter.set(EventFilter::Transport),
                            "Transport"
                        }
                        button {
                            class: if current_filter == EventFilter::Stays { "btn btn-sm" } else { "btn btn-secondary btn-sm" },
                            onclick: move |_| active_filter.set(EventFilter::Stays),
                            "Stays"
                        }
                        button {
                            class: if current_filter == EventFilter::Experiences { "btn btn-sm" } else { "btn btn-secondary btn-sm" },
                            onclick: move |_| active_filter.set(EventFilter::Experiences),
                            "Experiences"
                        }
                    }
                }

                if *loading_events.read() {
                    p { "Loading events..." }
                } else if filtered_events.is_empty() {
                    p { class: "muted-line", "No events match this filter." }
                } else {
                    {
                        let table_key = format!(
                            "{}-{}",
                            current_filter as u8,
                            serde_json::to_string(&filtered_events).unwrap_or_default()
                        );
                        rsx! {
                            ChoraleEventsPanel {
                                key: "{table_key}",
                                events: filtered_events,
                                on_edit: move |ev: ItineraryEvent| load_event_into_form(ev),
                                on_toggle_status: move |pair: (String, EventStatus)| {
                                    spawn(on_toggle_status(pair));
                                },
                                on_delete: move |id: String| {
                                    spawn(on_delete_event(id));
                                },
                            }
                        }
                    }
                }
            }

            // Section 3: Device & data settings
            SilentLocationPanel {}
            AdminPushSettings {}
            BackupPanel {}
        }
    }
}

/// Dedicated Chorale table panel (keyed re-mount when filtered rows change).
#[component]
fn ChoraleEventsPanel(
    events: Vec<ItineraryEvent>,
    on_edit: EventHandler<ItineraryEvent>,
    on_toggle_status: EventHandler<(String, EventStatus)>,
    on_delete: EventHandler<String>,
) -> Element {
    let rows: Vec<(RowId, EventTableRow)> = events
        .into_iter()
        .map(|ev| (RowId::new(), EventTableRow::from_event(ev)))
        .collect();
    let count = rows.len().max(1);

    let table: UseTableHandle<EventTableRow> = use_table(move || {
        let mut state = TableState::new(rows.clone(), event_columns());
        state.page_size = count.max(25);
        state
    });

    rsx! {
        div { class: "table-wrap",
            Table {
                handle: table,
                inline: true,
                sort_enabled: true,
                detail_renderer: Callback::new(move |row: EventTableRow| {
                    let ev = row.event.clone();
                    let ev_edit = ev.clone();
                    let ev_id = ev.id.clone();
                    let ev_id_toggle = ev.id.clone();
                    let is_canceled = ev.status == EventStatus::Canceled;
                    let next_status = if is_canceled {
                        EventStatus::Scheduled
                    } else {
                        EventStatus::Canceled
                    };
                    let maps_url = ev.google_maps_url();
                    rsx! {
                        div { class: "detail-drawer",
                            if is_canceled || !ev.status_note.is_empty() {
                                div { class: "status-note-pill", style: "margin-bottom: 0.65rem;",
                                    if is_canceled {
                                        span { class: "status-badge badge-canceled", "CANCELED" }
                                        " "
                                    }
                                    if !ev.status_note.is_empty() {
                                        span { "{ev.status_note}" }
                                    }
                                }
                            }
                            div { class: "detail-grid",
                                if !ev.address.is_empty() {
                                    div {
                                        strong { "Address: " }
                                        "{ev.address} "
                                        if let Some(url) = maps_url {
                                            a {
                                                href: "{url}",
                                                target: "_blank",
                                                rel: "noopener noreferrer",
                                                class: "nav-link",
                                                "(Open in Maps ↗)"
                                            }
                                        }
                                    }
                                }
                                if !ev.provider.is_empty() {
                                    div {
                                        strong { "Provider / Host: " }
                                        "{ev.provider}"
                                    }
                                }
                                if !ev.who.is_empty() {
                                    div {
                                        strong { "With: " }
                                        "{ev.who}"
                                    }
                                }
                                if !ev.tracking_number.is_empty() {
                                    div {
                                        strong { "Tracking #: " }
                                        span { class: "mono", "{ev.tracking_number}" }
                                        if !ev.tracking_url.is_empty() {
                                            " "
                                            a {
                                                href: "{ev.tracking_url}",
                                                target: "_blank",
                                                rel: "noopener noreferrer",
                                                class: "nav-link",
                                                "(Live Tracker ↗)"
                                            }
                                        }
                                    }
                                }
                                if !ev.booking_ref.is_empty() {
                                    div {
                                        strong { "Booking Ref: " }
                                        span { class: "mono", "{ev.booking_ref}" }
                                    }
                                }
                                if !ev.timezone.is_empty() {
                                    div {
                                        strong { "Timezone: " }
                                        span { class: "mono", "{ev.timezone}" }
                                    }
                                }
                                if !ev.details.is_empty() {
                                    div {
                                        strong { "Notes: " }
                                        "{ev.details}"
                                    }
                                }
                            }
                            div { class: "action-bar", style: "margin-top: 0.75rem;",
                                button {
                                    class: "btn btn-sm",
                                    onclick: move |_| on_edit.call(ev_edit.clone()),
                                    "Edit Details"
                                }
                                button {
                                    class: "btn btn-secondary btn-sm",
                                    onclick: move |_| on_toggle_status.call((ev_id_toggle.clone(), next_status)),
                                    if is_canceled { "Restore Event" } else { "Cancel Event" }
                                }
                                button {
                                    class: "btn btn-secondary btn-sm btn-danger",
                                    onclick: move |_| on_delete.call(ev_id.clone()),
                                    "Delete"
                                }
                            }
                        }
                    }
                }),
            }
        }
    }
}

/// Sort Admin table events using the same effective-window chronology as the
/// family timeline (so a stay whose check-in opens before the arriving flight
/// lands sorts right *after* that flight).
fn sort_events_chronologically(events: &mut [ItineraryEvent], all_events: &[ItineraryEvent]) {
    events.sort_by(|a, b| {
        let ka = effective_window(a, all_events)
            .map(|(s, _)| s)
            .or(a.start_time);
        let kb = effective_window(b, all_events)
            .map(|(s, _)| s)
            .or(b.start_time);
        match (ka, kb) {
            (Some(ta), Some(tb)) => ta.cmp(&tb).then_with(|| {
                let a_stay = u8::from(a.event_type == EventType::Accommodation);
                let b_stay = u8::from(b.event_type == EventType::Accommodation);
                a_stay.cmp(&b_stay)
            }),
            (Some(_), None) => std::cmp::Ordering::Less,
            (None, Some(_)) => std::cmp::Ordering::Greater,
            (None, None) => a.title.cmp(&b.title),
        }
    });
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used)]

    use chrono::TimeZone;

    use super::*;

    #[test]
    fn admin_table_sorts_stay_after_arriving_flight_even_when_checkin_is_earlier() {
        let stay = ItineraryEvent {
            id: "stay-bk".to_owned(),
            trip_id: "trip-1".to_owned(),
            title: "Stay in Brooklyn".to_owned(),
            // Check-in opens at 4:00 PM EST (21:00 UTC)
            start_time: Some(Utc.with_ymd_and_hms(2026, 12, 28, 21, 0, 0).unwrap()),
            end_time: Some(Utc.with_ymd_and_hms(2026, 12, 29, 16, 0, 0).unwrap()),
            timezone: "America/New_York".to_owned(),
            end_timezone: "America/New_York".to_owned(),
            location_name: "Brooklyn".to_owned(),
            address: String::new(),
            city: "Brooklyn, NY".to_owned(),
            provider: String::new(),
            who: String::new(),
            booking_ref: String::new(),
            tracking_number: String::new(),
            tracking_url: String::new(),
            details: String::new(),
            event_type: EventType::Accommodation,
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
        let flight = ItineraryEvent {
            id: "flt-home".to_owned(),
            title: "Flight CHS -> LGA".to_owned(),
            // Departs 5:24 PM EST (22:24 UTC), lands 7:30 PM EST (00:30 UTC Dec 29)
            start_time: Some(Utc.with_ymd_and_hms(2026, 12, 28, 22, 24, 0).unwrap()),
            end_time: Some(Utc.with_ymd_and_hms(2026, 12, 29, 0, 30, 0).unwrap()),
            event_type: EventType::Flight,
            ..stay.clone()
        };

        let all = vec![stay.clone(), flight.clone()];
        let mut sorted = all.clone();
        sort_events_chronologically(&mut sorted, &all);
        assert_eq!(sorted[0].id, "flt-home");
        assert_eq!(sorted[1].id, "stay-bk");
    }

    #[test]
    fn admin_local_time_helpers_display_and_round_trip_event_timezone() {
        use chrono::TimeZone;

        // 2026-12-29 23:39 UTC == Tue, Dec 29, 6:39 PM EST in America/New_York
        let dt = Utc.with_ymd_and_hms(2026, 12, 29, 23, 39, 0).unwrap();
        let display = format_event_local_time(dt, "America/New_York");
        assert_eq!(display, "Tue, Dec 29, 6:39 PM EST");
        assert!(!display.contains("UTC"));

        let input_str = format_local_for_input(Some(dt), "America/New_York");
        assert_eq!(input_str, "2026-12-29T18:39");

        let parsed = parse_local_input(&input_str, "America/New_York").unwrap();
        assert_eq!(parsed, dt);
    }
}
