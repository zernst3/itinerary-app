use dioxus::prelude::*;

use crate::frontend::api;
use crate::frontend::login::get_token;
use crate::models::{ShareTripRequest, ShareTripResponse, Trip};

/// Compact Trip selector bar + `+ New Trip` inline form + single-trip Share Link
/// controls for `/admin`.
#[component]
pub fn TripBar(
    trips: Vec<Trip>,
    selected_trip_id: String,
    on_select: EventHandler<String>,
    on_created: EventHandler<Trip>,
    on_share_updated: EventHandler<String>,
) -> Element {
    let mut show_new = use_signal(|| false);
    let mut name = use_signal(String::new);
    let mut start_date = use_signal(String::new);
    let mut end_date = use_signal(String::new);
    let mut saving = use_signal(|| false);
    let mut err_msg = use_signal(|| Option::<String>::None);
    let mut share_busy = use_signal(|| false);
    let mut share_feedback = use_signal(|| Option::<(bool, String)>::None);

    let active_trip = trips.iter().find(|t| t.id == selected_trip_id).cloned();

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
            share_token: String::new(),
            share_hide_private_notes: true,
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

            if let Some(cur) = active_trip {
                {
                    let tid_enable = cur.id.clone();
                    let tid_regen = cur.id.clone();
                    let tid_revoke = cur.id.clone();
                    let tid_toggle = cur.id.clone();
                    let cur_token = cur.share_token.clone();
                    let has_link = !cur_token.is_empty();
                    let hide_priv = cur.share_hide_private_notes;
                    let token_for_copy = cur_token.clone();
                    let run_share = move |tid: String, action: &'static str, hide: Option<bool>| async move {
                        share_busy.set(true);
                        share_feedback.set(None);
                        let tok = get_token();
                        let req = ShareTripRequest {
                            action: action.to_owned(),
                            hide_private_notes: hide,
                        };
                        match api::post_json::<_, ShareTripResponse>(
                            &format!("/api/admin/trips/{tid}/share"),
                            tok.as_deref(),
                            &req,
                        )
                        .await
                        {
                            Ok(resp) => {
                                let msg = match action {
                                    "revoke" => "Share link revoked — old URL now returns 404.".to_owned(),
                                    "regenerate" => "Generated a fresh share link (old link invalidated).".to_owned(),
                                    _ if resp.share_path.is_empty() => "Share settings updated.".to_owned(),
                                    _ => "Share link ready! Click Copy Link to text it.".to_owned(),
                                };
                                share_feedback.set(Some((false, msg.clone())));
                                on_share_updated.call(msg);
                            }
                            Err(e) => share_feedback.set(Some((true, format!("Share update failed: {e}")))),
                        }
                        share_busy.set(false);
                    };

                    rsx! {
                        div { style: "margin-top: 0.7rem; padding-top: 0.65rem; border-top: 1px solid rgba(15,164,175,0.22);",
                            div { style: "display: flex; flex-wrap: wrap; align-items: center; gap: 0.5rem;",
                                span { class: "muted-line", style: "font-size: 0.84rem;",
                                    strong { "Direct Share Link (this trip only, no access key):" }
                                }
                                if !has_link {
                                    button {
                                        class: "btn btn-secondary btn-sm",
                                        disabled: share_busy(),
                                        onclick: move |_| {
                                            let tid = tid_enable.clone();
                                            async move { run_share(tid, "enable", Some(true)).await; }
                                        },
                                        if share_busy() { "Creating..." } else { "🔗 Create Share Link" }
                                    }
                                } else {
                                    button {
                                        class: "btn btn-primary btn-sm",
                                        disabled: share_busy(),
                                        onclick: move |_| {
                                            let tok_js = token_for_copy.replace('\\', "\\\\").replace('\'', "\\'");
                                            async move {
                                                let script = format!(
                                                    r#"return await (async () => {{
                                                        const url = window.location.origin + '/trip/{tok_js}';
                                                        try {{
                                                            await navigator.clipboard.writeText(url);
                                                            return 'OK:' + url;
                                                        }} catch (_) {{
                                                            window.prompt('Copy this trip share link:', url);
                                                            return 'OK:' + url;
                                                        }}
                                                    }})();"#
                                                );
                                                if let Ok(v) = dioxus::document::eval(&script).await {
                                                    if let Some(s) = v.as_str() {
                                                        if let Some(url) = s.strip_prefix("OK:") {
                                                            share_feedback.set(Some((false, format!("Copied: {url}"))));
                                                        }
                                                    }
                                                }
                                            }
                                        },
                                        "📋 Copy Share Link"
                                    }
                                    button {
                                        class: "btn btn-secondary btn-sm",
                                        disabled: share_busy(),
                                        onclick: move |_| {
                                            let tid = tid_regen.clone();
                                            async move { run_share(tid, "regenerate", None).await; }
                                        },
                                        "🔄 Regenerate"
                                    }
                                    button {
                                        class: "btn btn-secondary btn-sm",
                                        disabled: share_busy(),
                                        onclick: move |_| {
                                            let tid = tid_revoke.clone();
                                            async move { run_share(tid, "revoke", None).await; }
                                        },
                                        "🚫 Revoke"
                                    }
                                }
                            }
                            if has_link {
                                div { style: "margin-top: 0.45rem; display: flex; flex-wrap: wrap; align-items: center; gap: 0.75rem;",
                                    label { class: "muted-line", style: "display: inline-flex; align-items: center; gap: 0.35rem; font-size: 0.82rem; cursor: pointer;",
                                        input {
                                            r#type: "checkbox",
                                            checked: hide_priv,
                                            disabled: share_busy(),
                                            onchange: move |e| {
                                                let tid = tid_toggle.clone();
                                                let next = e.checked();
                                                async move { run_share(tid, "enable", Some(next)).await; }
                                            },
                                        }
                                        "Hide booking refs & private notes (lockbox codes, host phones)"
                                    }
                                }
                            }
                            if let Some((is_err, msg)) = share_feedback.read().clone() {
                                div {
                                    class: if is_err { "alert-box alert-error" } else { "alert-box alert-ok" },
                                    style: "margin-top: 0.45rem; margin-bottom: 0; font-size: 0.82rem;",
                                    "{msg}"
                                }
                            }
                        }
                    }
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
