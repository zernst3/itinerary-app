use chrono::{DateTime, Local, Utc};
use chrono_tz::Tz;
use dioxus::prelude::*;

use crate::frontend::api;
use crate::frontend::login::get_token;
use crate::frontend::timeline_rows::{
    build_rows, next_upcoming, ongoing_stack, sort_chronological, trips_interleave, TimelineRow,
};
use crate::models::{EventStatus, EventType, ItineraryEvent, Trip, TripNotes};
use crate::routes::Route;

/// The trip drop-down's value for "every trip".
const ALL_TRIPS: &str = "__all__";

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
    let mut selected_trip = use_signal(|| ALL_TRIPS.to_owned());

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
    let mut all_dated: Vec<ItineraryEvent> = scheduled_events
        .iter()
        .filter(|e| e.start_time.is_some())
        .map(|e| (*e).clone())
        .collect();
    sort_chronological(&mut all_dated);
    let undated_count = scheduled_events.len().saturating_sub(all_dated.len());

    // Trips that have dated events, in the order their first event starts
    // (events arrive sorted by start time).
    let mut trip_options: Vec<String> = Vec::new();
    for e in &all_dated {
        if !trip_options.contains(&e.trip_id) {
            trip_options.push(e.trip_id.clone());
        }
    }
    let chosen_trip = selected_trip.read().clone();
    let chosen_trip = if trip_options.contains(&chosen_trip) {
        chosen_trip
    } else {
        ALL_TRIPS.to_owned()
    };
    let dated_events: Vec<ItineraryEvent> = all_dated
        .iter()
        .filter(|e| chosen_trip == ALL_TRIPS || e.trip_id == chosen_trip)
        .cloned()
        .collect();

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
    let multiple_trips = distinct_trip_ids.len() > 1;
    // Trips that interleave (a weekend trip inside a long stay booked as its
    // own trip) would make dividers flip back and forth, so each card is
    // labelled with its trip instead.
    let overlapping_trips = multiple_trips && trips_interleave(&dated_events);
    let show_trip_dividers = (multiple_trips || has_named_trip) && !overlapping_trips;
    let trip_name_for = |tid: &str| -> String {
        all_trips
            .iter()
            .find(|t| t.id == tid)
            .map(|t| t.name.trim())
            .filter(|n| !n.is_empty())
            .map_or_else(|| "Upcoming Trip".to_owned(), str::to_owned)
    };

    // Everything happening now, the most recently started on top: a weekend
    // trip sits above the long stay that contains it.
    let ongoing = ongoing_stack(&dated_events, current_time);
    let active_event = ongoing.first().cloned();
    let also_ongoing: Vec<ItineraryEvent> = ongoing.iter().skip(1).cloned().collect();
    let top_active_id = active_event.as_ref().map(|e| e.id.clone());
    let next_event = next_upcoming(&dated_events, current_time);
    let show_trip_on_cards = multiple_trips;
    let active_trip_label = active_event
        .as_ref()
        .map(|e| trip_name_for(&e.trip_id))
        .unwrap_or_default();
    let also_ongoing: Vec<(ItineraryEvent, String, Option<String>)> = also_ongoing
        .into_iter()
        .map(|e| {
            let label = trip_name_for(&e.trip_id);
            let until = e.end_time.map(|et| {
                let tz = if e.end_timezone.trim().is_empty() {
                    e.timezone.as_str()
                } else {
                    e.end_timezone.as_str()
                };
                format_event_time_parts(et, tz).0
            });
            (e, label, until)
        })
        .collect();
    let trip_choices: Vec<(String, String)> = trip_options
        .iter()
        .map(|tid| (tid.clone(), trip_name_for(tid)))
        .collect();

    let timeline_rows = build_rows(&dated_events, show_trip_dividers, trip_name_for);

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
                if trip_choices.len() > 1 {
                    div { class: "trip-filter",
                        label { class: "input-label", r#for: "trip-filter-select", "Trip" }
                        select {
                            id: "trip-filter-select",
                            class: "input-field",
                            value: "{chosen_trip}",
                            onchange: move |e| selected_trip.set(e.value()),
                            option { value: ALL_TRIPS, selected: chosen_trip == ALL_TRIPS, "All trips" }
                            for (tid, name) in trip_choices.iter() {
                                option {
                                    key: "{tid}",
                                    value: "{tid}",
                                    selected: chosen_trip == *tid,
                                    "{name}"
                                }
                            }
                        }
                    }
                }

                if let Some(event) = active_event {
                    div { class: "current-banner",
                        div {
                            div { class: "eyebrow-teal", "RIGHT NOW" }
                            if show_trip_on_cards {
                                span { class: "trip-chip", "{active_trip_label}" }
                            }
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
                }

                // The longer events this one sits inside (the Riga stay under
                // the Tallinn weekend), most recently started first.
                if !also_ongoing.is_empty() {
                    div { class: "ongoing-stack",
                        for (event, trip_label, until) in also_ongoing.iter() {
                            div { key: "{event.id}", class: "ongoing-card",
                                div { class: "eyebrow-teal", "ALSO ONGOING" }
                                if show_trip_on_cards {
                                    span { class: "trip-chip", "{trip_label}" }
                                }
                                div { class: "ongoing-title", "{event.title}" }
                                p { class: "muted-line", "At {event.display_place()}" }
                                if let Some(u) = until {
                                    p { class: "muted-line", "Until {u}" }
                                }
                            }
                        }
                    }
                }

                if let Some(next) = next_event {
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
                                // The event on top of the RIGHT NOW stack gets the full
                                // highlight; others still running get a lighter one.
                                let is_active = top_active_id.as_deref() == Some(event.id.as_str());
                                let is_ongoing = !is_active && event.is_active_at(current_time);
                                let card_class = if is_active {
                                    "card active"
                                } else if is_ongoing {
                                    "card ongoing"
                                } else {
                                    "card"
                                };
                                let card_trip = if overlapping_trips {
                                    Some(trip_name_for(&event.trip_id))
                                } else {
                                    None
                                };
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
                                        class: if is_active { "timeline-item active" } else if is_ongoing { "timeline-item ongoing" } else { "timeline-item" },
                                        div { class: "timeline-dot" }
                                        div { class: "{card_class}",
                                            div { class: "event-time",
                                                span { class: "time-pair",
                                                    if event.event_type == EventType::Accommodation {
                                                        span { "Check-in from " }
                                                    }
                                                    if let Some(yt) = time_yours {
                                                        span { "{time_primary}" }
                                                        span { class: "your-time", "({yt})" }
                                                    } else {
                                                        span { class: "your-time", "{time_primary}" }
                                                    }
                                                }
                                                span { class: "{badge_class}", "{type_label}" }
                                            }
                                            if let Some(t) = card_trip {
                                                span { class: "trip-chip", "{t}" }
                                            }
                                            div { class: "event-title", "{event.title}" }
                                            if !event.status_note.is_empty() {
                                                div { class: "status-note-pill", style: "margin-bottom: 0.5rem;", "{event.status_note}" }
                                            }
                                            if let Some((end_p, end_y)) = end_parts {
                                                div { class: "muted-line",
                                                    if event.event_type == EventType::Accommodation {
                                                        "Check-out by "
                                                    } else {
                                                        "Ends: "
                                                    }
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
