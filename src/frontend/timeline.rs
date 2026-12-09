use chrono::{DateTime, Local, Utc};
use chrono_tz::Tz;
use dioxus::prelude::*;

use crate::frontend::api;
use crate::frontend::login::get_token;
use crate::models::{EventStatus, ItineraryEvent, Trip, TripNotes};
use crate::routes::Route;

enum TimelineRow {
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

/// The viewer's IANA time zone, read from the browser. chrono's `Local` has no
/// zone name in wasm, so formatting it with `%Z` prints a bare offset such as
/// "-05:00" instead of "EST".
fn viewer_tz() -> Option<Tz> {
    #[cfg(target_arch = "wasm32")]
    {
        let opts = js_sys::Intl::DateTimeFormat::new(&js_sys::Array::new(), &js_sys::Object::new())
            .resolved_options();
        let name = js_sys::Reflect::get(&opts, &"timeZone".into())
            .ok()?
            .as_string()?;
        name.parse::<Tz>().ok()
    }
    #[cfg(not(target_arch = "wasm32"))]
    {
        None
    }
}

fn format_event_time_parts(dt: DateTime<Utc>, tz_name: &str) -> (String, Option<String>) {
    let local_dt: DateTime<Local> = DateTime::from(dt);
    let (viewer_fmt, viewer_naive) = match viewer_tz() {
        Some(vtz) => {
            let v = dt.with_timezone(&vtz);
            (
                format!("{}", v.format("%a %b %d, %I:%M %p %Z")),
                v.naive_local(),
            )
        }
        None => (
            format!("{}", local_dt.format("%a %b %d, %I:%M %p %Z")),
            local_dt.naive_local(),
        ),
    };
    if let Ok(event_tz) = tz_name.trim().parse::<Tz>() {
        let in_event_tz = dt.with_timezone(&event_tz);
        let primary = format!(
            "{} {}",
            in_event_tz.format("%a %b %d, %I:%M %p"),
            in_event_tz.format("%Z"),
        );
        // Omit redundant "Your time" when viewer is already in the same local time.
        if primary == viewer_fmt || in_event_tz.naive_local() == viewer_naive {
            return (primary, None);
        }
        return (primary, Some(format!("Your time: {viewer_fmt}")));
    }
    (
        format!(
            "{} (UTC {})",
            local_dt.format("%a %b %d, %I:%M %p"),
            dt.format("%H:%M")
        ),
        None,
    )
}

#[component]
pub fn Timeline() -> Element {
    let mut events = use_signal(Vec::<ItineraryEvent>::new);
    let mut trips = use_signal(Vec::<Trip>::new);
    let mut trip_notes = use_signal(String::new);
    let mut loading = use_signal(|| true);
    let mut error_msg = use_signal(|| Option::<String>::None);
    let now = use_signal(Utc::now);

    let fetch_events = move || async move {
        loading.set(true);
        error_msg.set(None);
        let tok = get_token();

        match api::get_json_authed::<Vec<ItineraryEvent>>("/api/events", tok.as_deref()).await {
            Ok(list) => events.set(list),
            Err(e) if e == "SSR skip" => {}
            Err(e) => error_msg.set(Some(e)),
        }
        if let Ok(t) = api::get_json_authed::<Vec<Trip>>("/api/trips", tok.as_deref()).await {
            trips.set(t);
        }
        if let Ok(n) = api::get_json_authed::<TripNotes>("/api/notes", tok.as_deref()).await {
            trip_notes.set(n.notes);
        }
        loading.set(false);
    };

    let _initial_load = use_resource(fetch_events);

    let current_time = *now.read();
    let all_events = events.read();
    let all_trips = trips.read();
    let scheduled_events: Vec<&ItineraryEvent> = all_events
        .iter()
        .filter(|e| e.status != EventStatus::Canceled)
        .collect();
    let dated_events: Vec<ItineraryEvent> = scheduled_events
        .iter()
        .filter(|e| e.start_time.is_some())
        .map(|e| (*e).clone())
        .collect();
    let undated_count = scheduled_events.len().saturating_sub(dated_events.len());

    let distinct_trip_ids: std::collections::HashSet<&str> = dated_events
        .iter()
        .map(|e| e.trip_id.as_str())
        .filter(|id| !id.is_empty())
        .collect();
    let has_named_trip = distinct_trip_ids.iter().any(|tid| {
        all_trips
            .iter()
            .find(|t| t.id == *tid)
            .is_some_and(|t| !t.name.trim().is_empty() && t.name.trim() != "Upcoming Trip")
    });
    let show_trip_dividers = distinct_trip_ids.len() > 1 || has_named_trip;
    let trip_name_for = |tid: &str| -> String {
        all_trips
            .iter()
            .find(|t| t.id == tid)
            .map_or_else(|| "Upcoming Trip".to_owned(), |t| t.name.clone())
    };

    // Prefer the shortest/most specific active event when items overlap
    // (e.g., a flight or dinner occurring during a multi-day hotel stay).
    let active_event = dated_events
        .iter()
        .filter(|e| e.is_active_at(current_time))
        .min_by_key(|e| {
            let start = e.start_time.unwrap_or(current_time);
            let end = e
                .end_time
                .unwrap_or_else(|| start + chrono::Duration::hours(2));
            (end - start).num_seconds()
        })
        .cloned();
    let next_event = dated_events
        .iter()
        .find(|e| e.start_time.is_some_and(|s| s > current_time))
        .cloned();

    let mut timeline_rows = Vec::new();
    let mut last_trip_id: Option<String> = None;
    for (i, current_event) in dated_events.iter().enumerate() {
        if show_trip_dividers && last_trip_id.as_deref() != Some(current_event.trip_id.as_str()) {
            let label = trip_name_for(&current_event.trip_id);
            timeline_rows.push(TimelineRow::TripDivider {
                key: format!("trip-div-{}-{}", current_event.trip_id, i),
                name: label,
            });
            last_trip_id = Some(current_event.trip_id.clone());
        }
        timeline_rows.push(TimelineRow::Event(Box::new(current_event.clone())));

        if let Some(next) = dated_events.get(i + 1) {
            if let (Some(curr_end), Some(next_start)) = (
                current_event.end_time.or(current_event.start_time),
                next.start_time,
            ) {
                let gap = next_start - curr_end;
                let curr_place = current_event.display_place();
                let next_place = next.display_place();
                if gap > chrono::Duration::hours(6) {
                    let title = if curr_place != next_place {
                        format!("Gap: {curr_place} → {next_place}")
                    } else {
                        "Open Schedule Window".to_owned()
                    };
                    let days = gap.num_days();
                    let hours = gap.num_hours();
                    let details = if days > 0 {
                        format!("{days} day(s) between scheduled items.")
                    } else {
                        format!("{hours} hour(s) between scheduled items.")
                    };
                    timeline_rows.push(TimelineRow::PlanningNote {
                        key: format!("gap-{}-{}", current_event.id, next.id),
                        title,
                        details,
                    });
                }
            }
        }
    }

    rsx! {
        div { class: "container",
            div { class: "nav-header",
                h1 { "Travel Itinerary" }
                div { class: "nav-links",
                    Link { to: Route::Admin {}, class: "nav-link", "Admin Console →" }
                }
            }

            if undated_count > 0 {
                div { class: "alert-box alert-warn",
                    "{undated_count} draft item(s) missing dates are hidden from the timeline. "
                    Link { to: Route::Admin {}, class: "nav-link", "Review in Admin →" }
                }
            }

            if *loading.read() {
                div { style: "text-align: center; margin: 4rem 0;",
                    p { "Loading travel plans..." }
                }
            } else if let Some(err) = error_msg.read().clone() {
                div { class: "alert-box alert-error",
                    p { "Error: {err}" }
                    button {
                        class: "btn btn-secondary",
                        style: "margin-top: 0.75rem;",
                        onclick: move |_| { spawn(fetch_events()); },
                        "Retry"
                    }
                }
            } else {
                if let Some(event) = active_event {
                    div { class: "current-banner",
                        div {
                            div { class: "eyebrow-teal", "RIGHT NOW" }
                            h2 { "{event.title}" }
                            if !event.status_note.is_empty() {
                                div { class: "status-note-pill", style: "margin: 0.4rem 0;", "{event.status_note}" }
                            }
                            p { class: "muted-line", "At {event.display_place()}" }
                            if !event.provider.is_empty() {
                                p { class: "muted-line", "Provider: {event.provider}" }
                            }
                            if !event.who.is_empty() {
                                p { class: "muted-line", "With: {event.who}" }
                            }
                            if !event.tracking_number.is_empty() {
                                p { class: "muted-line mono", "Tracking #: {event.tracking_number}" }
                            }
                            if let Some(url) = event.google_maps_url() {
                                a {
                                    href: "{url}",
                                    target: "_blank",
                                    rel: "noopener noreferrer",
                                    class: "nav-link",
                                    "Open in Google Maps ↗"
                                }
                            }
                        }
                        div { class: "pulse" }
                    }
                } else if let Some(next) = next_event {
                    if let Some(st) = next.start_time {
                        {
                            let (next_primary, next_yours) =
                                format_event_time_parts(st, &next.timezone);
                            rsx! {
                                div { class: "planning-card", style: "margin-bottom: 1.5rem;",
                                    div { class: "planning-card-header",
                                        span { "UP NEXT" }
                                        span { "{next.title}" }
                                    }
                                    p { class: "muted-line",
                                        span { class: "time-pair",
                                            if let Some(yt) = next_yours {
                                                span { "{next_primary}" }
                                                span { class: "your-time", "({yt})" }
                                            } else {
                                                span { class: "your-time", "{next_primary}" }
                                            }
                                        }
                                        " · {next.display_place()}"
                                    }
                                }
                            }
                        }
                    }
                }

                if !trip_notes.read().trim().is_empty() {
                    div { class: "card", style: "margin-bottom: 1.5rem;",
                        div { class: "eyebrow-teal", "TRIP NOTES" }
                        div { class: "event-details", style: "margin-top: 0.4rem;", "{trip_notes}" }
                    }
                }

                if timeline_rows.is_empty() {
                    div { style: "text-align: center; margin: 4rem 0;",
                        p { "No dated itinerary items yet. Add one or paste a confirmation in Admin." }
                    }
                }

                div { class: "timeline",
                    for row in timeline_rows {
                        match row {
                            TimelineRow::TripDivider { key, name } => {
                                rsx! {
                                    div { key: "{key}", class: "trip-divider",
                                        span { "{name}" }
                                    }
                                }
                            }
                            TimelineRow::Event(event) => {
                                let is_active = event.is_active_at(current_time);
                                let badge_class = event.event_type.badge_class();
                                let type_label = event.event_type.label();
                                let (time_primary, time_yours) = event
                                    .start_time
                                    .map(|st| format_event_time_parts(st, &event.timezone))
                                    .unwrap_or_else(|| ("Date TBD".to_owned(), None));
                                let end_tz = if event.end_timezone.trim().is_empty() {
                                    event.timezone.as_str()
                                } else {
                                    event.end_timezone.as_str()
                                };
                                let end_parts = event
                                    .end_time
                                    .map(|et| format_event_time_parts(et, end_tz));
                                let maps_url = event.google_maps_url();
                                let place = event.display_place();
                                let key_id = event.id.clone();

                                rsx! {
                                    div {
                                        key: "{key_id}",
                                        class: if is_active { "timeline-item active" } else { "timeline-item" },
                                        div { class: "timeline-dot" }
                                        div { class: if is_active { "card active" } else { "card" },
                                            div { class: "event-time",
                                                span { class: "time-pair",
                                                    if let Some(yt) = time_yours {
                                                        span { "{time_primary}" }
                                                        span { class: "your-time", "({yt})" }
                                                    } else {
                                                        span { class: "your-time", "{time_primary}" }
                                                    }
                                                }
                                                span { class: "{badge_class}", "{type_label}" }
                                            }
                                            div { class: "event-title", "{event.title}" }
                                            if !event.status_note.is_empty() {
                                                div { class: "status-note-pill", style: "margin-bottom: 0.5rem;", "{event.status_note}" }
                                            }
                                            if let Some((end_p, end_y)) = end_parts {
                                                div { class: "muted-line",
                                                    "Ends: "
                                                    span { class: "time-pair",
                                                        if let Some(ey) = end_y {
                                                            span { "{end_p}" }
                                                            span { class: "your-time", "({ey})" }
                                                        } else {
                                                            span { class: "your-time", "{end_p}" }
                                                        }
                                                    }
                                                }
                                            }
                                            div { class: "event-meta",
                                                span { "Where: {place}" }
                                                if !event.provider.is_empty() {
                                                    span { "Provider: {event.provider}" }
                                                }
                                                if !event.who.is_empty() {
                                                    span { "With: {event.who}" }
                                                }
                                                if !event.tracking_number.is_empty() {
                                                    span { class: "mono", "Tracking #: {event.tracking_number}" }
                                                }
                                                if !event.booking_ref.is_empty() {
                                                    span { class: "mono", "Ref: {event.booking_ref}" }
                                                }
                                            }
                                            if !event.address.is_empty() {
                                                div { class: "muted-line",
                                                    "Address: {event.address} "
                                                    if let Some(url) = maps_url {
                                                        a {
                                                            href: "{url}",
                                                            target: "_blank",
                                                            rel: "noopener noreferrer",
                                                            class: "nav-link",
                                                            "(Maps ↗)"
                                                        }
                                                    }
                                                }
                                            }
                                            if !event.details.is_empty() {
                                                div { class: "event-details", "{event.details}" }
                                            }
                                        }
                                    }
                                }
                            }
                            TimelineRow::PlanningNote { key, title, details } => {
                                rsx! {
                                    div { key: "{key}", class: "planning-card",
                                        div { class: "planning-card-header",
                                            span { "{title}" }
                                        }
                                        p { style: "font-size: 0.85rem;", "{details}" }
                                    }
                                }
                            }
                        }
                    }
                }
            }
        }
    }
}
