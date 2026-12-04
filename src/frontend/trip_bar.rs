use dioxus::prelude::*;

use crate::frontend::api;
use crate::frontend::login::get_token;
use crate::models::Trip;

/// Compact Trip selector bar + `+ New Trip` inline form for `/admin`.
#[component]
pub fn TripBar(
    trips: Vec<Trip>,
    selected_trip_id: String,
    on_select: EventHandler<String>,
    on_created: EventHandler<Trip>,
) -> Element {
    let mut show_new = use_signal(|| false);
    let mut name = use_signal(String::new);
    let mut start_date = use_signal(String::new);
    let mut end_date = use_signal(String::new);
    let mut saving = use_signal(|| false);
    let mut err_msg = use_signal(|| Option::<String>::None);

    let on_create = move |_| async move {
        let trimmed_name = name.read().trim().to_owned();
        if trimmed_name.is_empty() {
            err_msg.set(Some(
                "Enter a trip name (e.g. 'Europe Winter 2026').".to_owned(),
            ));
            return;
        }
        saving.set(true);
        err_msg.set(None);
        let payload = Trip {
            id: String::new(),
            name: trimmed_name,
            start_date: start_date.read().trim().to_owned(),
            end_date: end_date.read().trim().to_owned(),
            notes: String::new(),
            ai_context: String::new(),
        };
        let tok = get_token();
        match api::post_json::<_, Trip>("/api/trips", tok.as_deref(), &payload).await {
            Ok(created) => {
                name.set(String::new());
                start_date.set(String::new());
                end_date.set(String::new());
                show_new.set(false);
                on_created.call(created);
            }
            Err(e) => err_msg.set(Some(e)),
        }
        saving.set(false);
    };

    rsx! {
        div { class: "card trip-bar",
            div { class: "trip-bar-row",
                div { class: "trip-select-wrap",
                    label { class: "input-label", style: "margin-bottom: 0.25rem;", "Active Trip (scopes AI & table)" }
                    select {
                        class: "input-field",
                        value: "{selected_trip_id}",
                        onchange: move |e| on_select.call(e.value()),
                        for t in trips.iter() {
                            {
                                let dates = match (t.start_date.is_empty(), t.end_date.is_empty()) {
                                    (false, false) => format!(" ({} → {})", t.start_date, t.end_date),
                                    (false, true) => format!(" (from {})", t.start_date),
                                    _ => String::new(),
                                };
                                let label = format!("{}{}", t.name, dates);
                                rsx! {
                                    option { key: "{t.id}", value: "{t.id}", "{label}" }
                                }
                            }
                        }
                        option { value: "__all__", "All Trips (Combined View)" }
                    }
                }
                button {
                    class: "btn btn-secondary btn-sm",
                    onclick: move |_| {
                        let next = !*show_new.read();
                        show_new.set(next);
                        err_msg.set(None);
                    },
                    if *show_new.read() { "Close" } else { "+ New Trip" }
                }
            }

            if *show_new.read() {
                div { class: "new-trip-form",
                    if let Some(err) = err_msg.read().clone() {
                        div { class: "alert-box alert-error", style: "margin-bottom: 0.65rem;", "{err}" }
                    }
                    div { class: "form-grid",
                        div { class: "input-group", style: "margin-bottom: 0;",
                            label { class: "input-label", "Trip Name *" }
                            input {
                                class: "input-field",
                                placeholder: "e.g. Italy & Baltics Dec 2026",
                                value: "{name}",
                                oninput: move |e| name.set(e.value()),
                            }
                        }
                        div { class: "input-group", style: "margin-bottom: 0;",
                            label { class: "input-label", "Start Date (optional)" }
                            input {
                                class: "input-field mono",
                                r#type: "date",
                                value: "{start_date}",
                                oninput: move |e| start_date.set(e.value()),
                            }
                        }
                        div { class: "input-group", style: "margin-bottom: 0;",
                            label { class: "input-label", "End Date (optional)" }
                            input {
                                class: "input-field mono",
                                r#type: "date",
                                value: "{end_date}",
                                oninput: move |e| end_date.set(e.value()),
                            }
                        }
                    }
                    div { class: "action-bar", style: "margin-top: 0.75rem; margin-bottom: 0;",
                        button {
                            class: "btn btn-sm",
                            disabled: *saving.read(),
                            onclick: on_create,
                            if *saving.read() { "Creating..." } else { "Create Trip" }
                        }
                    }
                }
            }
        }
    }
}
