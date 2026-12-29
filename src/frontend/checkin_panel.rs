use chrono::{DateTime, NaiveDateTime, Utc};
use dioxus::prelude::*;

use crate::frontend::api;
use crate::frontend::login::get_token;
use crate::frontend::timeline_rows::effective_window;
use crate::models::{
    CheckInAction, CheckInReplyRecord, CheckInRequest, CheckInResponse, CheckInStatus, EventStatus,
    EventType, ItineraryEvent, PostcardUpdateRequest, PostcardUpdateResponse,
};

fn pick_and_upload_postcard_js(
    event_id: &str,
    caption: &str,
    notify_family: bool,
    token: &str,
) -> String {
    let id_esc = event_id.replace('\\', "\\\\").replace('\'', "\\'");
    let cap_esc = caption
        .replace('\\', "\\\\")
        .replace('\'', "\\'")
        .replace('\n', " ");
    let tok_esc = token.replace('\\', "\\\\").replace('\'', "\\'");
    let notify_str = if notify_family { "true" } else { "false" };
    format!(
        r#"return await (async () => {{
    try {{
        const file = await new Promise((resolve) => {{
            const inp = document.createElement('input');
            inp.type = 'file';
            inp.accept = 'image/*';
            inp.onchange = () => resolve(inp.files && inp.files[0] ? inp.files[0] : null);
            inp.oncancel = () => resolve(null);
            inp.click();
        }});
        if (!file) return 'CANCEL';

        const bitmap = await createImageBitmap(file);
        // Up to 4K resolution (3840px max side, stored on /data/postcards/ — zero bloat to itinerary.enc.json!)
        const maxSide = 3840;
        const scale = Math.min(1, maxSide / Math.max(bitmap.width, bitmap.height));
        const w = Math.max(1, Math.round(bitmap.width * scale));
        const h = Math.max(1, Math.round(bitmap.height * scale));
        const canvas = document.createElement('canvas');
        canvas.width = w;
        canvas.height = h;
        const ctx = canvas.getContext('2d');
        ctx.drawImage(bitmap, 0, 0, w, h);
        bitmap.close();

        // High-res JPEG (~0.8-1.8 MB at 4K; step down gently only if > 4.2 MB)
        let dataUrl = canvas.toDataURL('image/jpeg', 0.84);
        if (dataUrl.length > 5200000) dataUrl = canvas.toDataURL('image/jpeg', 0.72);
        if (dataUrl.length > 5600000) dataUrl = canvas.toDataURL('image/jpeg', 0.58);

        const headers = {{ 'Content-Type': 'application/json' }};
        const tok = '{tok_esc}';
        if (tok) headers['Authorization'] = 'Bearer ' + tok;

        const resp = await fetch('/api/events/' + encodeURIComponent('{id_esc}') + '/postcard', {{
            method: 'POST',
            headers,
            body: JSON.stringify({{ image_data_url: dataUrl, caption: '{cap_esc}', notify_family: {notify_str} }})
        }});
        if (!resp.ok) {{
            const txt = await resp.text().catch(() => '');
            return 'ERR:Postcard upload failed (HTTP ' + resp.status + '): ' + txt;
        }}
        const resJson = await resp.json().catch(() => ({{}}));
        const kb = Math.round((dataUrl.length * 0.75) / 1024);
        const notifyNote = resJson && resJson.family_notified > 0
            ? ' · notified ' + resJson.family_notified + ' family device(s) with image'
            : '';
        return 'OK:4K Live Postcard published (' + w + '×' + h + ', ' + kb + ' KB' + notifyNote + ').';
    }} catch (e) {{
        return 'ERR:' + (e && e.message ? e.message : String(e));
    }}
}})();"#
    )
}

fn parse_eta_input(raw: &str, tz: chrono_tz::Tz) -> Option<DateTime<Utc>> {
    use chrono::TimeZone;

    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    if let Ok(dt) = DateTime::parse_from_rfc3339(trimmed) {
        return Some(dt.with_timezone(&Utc));
    }
    if let Ok(naive) = NaiveDateTime::parse_from_str(trimmed, "%Y-%m-%dT%H:%M") {
        return tz
            .from_local_datetime(&naive)
            .earliest()
            .map(|dt| dt.with_timezone(&Utc));
    }
    None
}

/// Select the most relevant scheduled event for 1-tap check-in:
/// 1. Currently active or recently ended (within 6h) and not yet Arrived.
/// 2. Otherwise the next upcoming scheduled event (using `effective_window` so
///    flights come before overlapping stays whose nominal check-in is earlier).
/// 3. Fallback to the last dated scheduled event.
fn pick_default_checkin_event(events: &[ItineraryEvent], now: DateTime<Utc>) -> Option<String> {
    let mut scheduled: Vec<&ItineraryEvent> = events
        .iter()
        .filter(|e| e.status != EventStatus::Canceled && e.start_time.is_some())
        .collect();
    if scheduled.is_empty() {
        return None;
    }
    scheduled.sort_by_key(|e| (effective_window(e, events).map(|w| w.0), e.start_time));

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
        .find(|e| effective_window(e, events).is_some_and(|w| w.0 > now))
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
    let mut postcard_caption = use_signal(String::new);
    let mut postcard_notify = use_signal(|| true);
    let mut postcard_busy = use_signal(|| false);
    let mut busy = use_signal(|| false);
    let mut local_err = use_signal(|| Option::<String>::None);
    let mut recent_replies = use_signal(Vec::<CheckInReplyRecord>::new);

    let _load_replies = use_resource(move || async move {
        let tok = get_token();
        if let Ok(list) =
            api::get_json_authed::<Vec<CheckInReplyRecord>>("/api/admin/replies", tok.as_deref())
                .await
        {
            recent_replies.set(list);
        }
    });

    let mut scheduled: Vec<ItineraryEvent> = events
        .iter()
        .filter(|e| e.status != EventStatus::Canceled && e.start_time.is_some())
        .cloned()
        .collect();
    scheduled.sort_by_key(|e| (effective_window(e, &events).map(|w| w.0), e.start_time));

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
    let ev_eta_tz_str = if ev.end_timezone.trim().is_empty() {
        ev.timezone.as_str()
    } else {
        ev.end_timezone.as_str()
    };
    let ev_eta_tz: chrono_tz::Tz = ev_eta_tz_str
        .trim()
        .parse()
        .unwrap_or(chrono_tz::America::New_York);
    let ev_eta_tz_display = if ev_eta_tz_str.trim().is_empty() {
        "America/New_York".to_owned()
    } else {
        ev_eta_tz_str.trim().to_owned()
    };

    let submit_checkin = move |(action, event_id): (CheckInAction, String)| async move {
        let eta_raw = eta_input.read().trim().to_owned();
        let parsed_eta = if eta_raw.is_empty() {
            None
        } else {
            match parse_eta_input(&eta_raw, ev_eta_tz) {
                Some(dt) => Some(dt),
                None => {
                    local_err.set(Some(
                        "Invalid ETA format. Use YYYY-MM-DDTHH:MM (event local time).".to_owned(),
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
                if ev.check_in_status != CheckInStatus::Pending || ev.status == EventStatus::Canceled {
                    {
                        let id_undo = ev_id_for_submit.clone();
                        rsx! {
                            button {
                                class: "btn btn-secondary checkin-btn",
                                disabled: *busy.read(),
                                onclick: move |_| {
                                    spawn(submit_checkin((CheckInAction::Undo, id_undo.clone())));
                                },
                                "↩ Undo Check-In"
                            }
                        }
                    }
                }
            }

            if let Some(action) = active_drawer {
                div { class: "checkin-drawer",
                    if action == CheckInAction::Delayed {
                        div { class: "input-group",
                            label { class: "input-label", "New Expected Date/Time ({ev_eta_tz_display}, optional — leave blank for indefinite delay & 30-min reminders)" }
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
                                | CheckInAction::CheckedOut
                                | CheckInAction::Undo => "Optional note",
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
                                CheckInAction::Undo => "Undo Check-In",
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

            // Private admin-only Boarding Passes & Tickets (never published to family/shared views)
            crate::frontend::pass_vault::EventPassBar {
                event: ev.clone(),
                on_changed: move |()| on_updated.call("Updated private boarding pass.".to_owned()),
            }

            // Live Postcard attachment strip (1 optional 4K candid photo per event, stored on /data/postcards/)
            {
                let has_pc = !ev.postcard_token.is_empty() || !ev.postcard_image.is_empty();
                let preview_src = if !ev.postcard_token.is_empty() {
                    format!("/api/postcard/{}.jpg", ev.postcard_token)
                } else {
                    ev.postcard_image.clone()
                };
                rsx! {
                    div { style: "margin-top: 0.9rem; padding-top: 0.85rem; border-top: 1px solid rgba(175, 221, 229, 0.2);",
                        div { style: "display: flex; align-items: center; justify-content: space-between; gap: 0.5rem; flex-wrap: wrap; margin-bottom: 0.45rem;",
                            span { class: "muted-line", style: "margin: 0;",
                                strong { "📷 Live Postcard (up to 4K) " }
                                "(1 photo per event — shows on family viewer & inside push notification)"
                            }
                            div { style: "display: flex; gap: 0.4rem; flex-wrap: wrap;",
                                {
                                    let id_attach = ev.id.clone();
                                    rsx! {
                                        button {
                                            class: "btn btn-secondary btn-sm",
                                            disabled: *postcard_busy.read(),
                                            onclick: move |_| {
                                                let eid = id_attach.clone();
                                                let cap = postcard_caption.read().trim().to_owned();
                                                let notify = *postcard_notify.read();
                                                spawn(async move {
                                                    postcard_busy.set(true);
                                                    local_err.set(None);
                                                    let tok = get_token().unwrap_or_default();
                                                    let js = pick_and_upload_postcard_js(&eid, &cap, notify, &tok);
                                                    match document::eval(&js).await {
                                                        Ok(val) => {
                                                            let s = val.as_str().unwrap_or("");
                                                            if let Some(msg) = s.strip_prefix("OK:") {
                                                                on_updated.call(msg.to_owned());
                                                            } else if let Some(err) = s.strip_prefix("ERR:") {
                                                                local_err.set(Some(err.to_owned()));
                                                            }
                                                        }
                                                        Err(e) => local_err.set(Some(format!("Postcard failed: {e}"))),
                                                    }
                                                    postcard_busy.set(false);
                                                });
                                            },
                                            if *postcard_busy.read() {
                                                "Uploading..."
                                            } else if has_pc {
                                                "Replace Postcard"
                                            } else {
                                                "📷 Attach Postcard"
                                            }
                                        }
                                    }
                                }
                                if has_pc {
                                    {
                                        let id_rm = ev.id.clone();
                                        rsx! {
                                            button {
                                                class: "btn btn-secondary btn-sm",
                                                disabled: *postcard_busy.read(),
                                                onclick: move |_| {
                                                    let eid = id_rm.clone();
                                                    spawn(async move {
                                                        postcard_busy.set(true);
                                                        local_err.set(None);
                                                        let tok = get_token();
                                                        let req = PostcardUpdateRequest {
                                                            image_data_url: String::new(),
                                                            caption: String::new(),
                                                            notify_family: false,
                                                        };
                                                        match api::post_json::<_, PostcardUpdateResponse>(
                                                            &format!("/api/events/{eid}/postcard"),
                                                            tok.as_deref(),
                                                            &req,
                                                        )
                                                        .await
                                                        {
                                                            Ok(_) => {
                                                                postcard_caption.set(String::new());
                                                                on_updated.call("Live Postcard removed.".to_owned());
                                                            }
                                                            Err(e) => local_err.set(Some(format!("Remove failed: {e}"))),
                                                        }
                                                        postcard_busy.set(false);
                                                    });
                                                },
                                                "Remove"
                                            }
                                        }
                                    }
                                }
                            }
                        }
                        input {
                            class: "input-field",
                            style: "margin-bottom: 0.45rem;",
                            placeholder: "Optional caption (e.g. Made it to Riga! View from the balcony)",
                            value: "{postcard_caption}",
                            oninput: move |e| postcard_caption.set(e.value()),
                        }
                        label { class: "checkbox-row", style: "margin-bottom: 0.5rem;",
                            input {
                                r#type: "checkbox",
                                checked: *postcard_notify.read(),
                                onchange: move |e| postcard_notify.set(e.checked()),
                            }
                            span { "Notify family with this postcard image banner" }
                        }
                        if has_pc {
                            div { style: "display: flex; align-items: center; gap: 0.65rem; margin-top: 0.25rem;",
                                img {
                                    src: "{preview_src}",
                                    alt: "Attached Live Postcard",
                                    style: "width: 72px; height: 54px; object-fit: cover; border-radius: 8px; border: 1px solid rgba(175,221,229,0.35);",
                                }
                                div { class: "muted-line", style: "margin: 0;",
                                    if !ev.postcard_caption.is_empty() {
                                        "“{ev.postcard_caption}”"
                                    } else {
                                        "4K Postcard attached & live on family viewer."
                                    }
                                }
                            }
                        }
                    }
                }
            }

            if !recent_replies.read().is_empty() {
                div { style: "margin-top: 0.9rem; padding-top: 0.85rem; border-top: 1px solid rgba(175, 221, 229, 0.2);",
                    div { class: "muted-line", style: "margin-bottom: 0.45rem;",
                        strong { "💬 Recent Family Replies" }
                    }
                    for r in recent_replies.read().iter().take(5) {
                        div {
                            key: "{r.id}",
                            class: "muted-line",
                            style: "margin-bottom: 0.3rem; font-size: 0.86rem;",
                            "{r.reaction} "
                            strong { "{r.sender_name}" }
                            " on {r.event_title}"
                            if !r.message.is_empty() {
                                ": “{r.message}”"
                            }
                        }
                    }
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::TimeZone;

    fn make_ev(
        id: &str,
        kind: EventType,
        start: DateTime<Utc>,
        end: DateTime<Utc>,
    ) -> ItineraryEvent {
        ItineraryEvent {
            id: id.to_owned(),
            trip_id: "t-1".to_owned(),
            title: id.to_owned(),
            start_time: Some(start),
            end_time: Some(end),
            timezone: "America/New_York".to_owned(),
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
            event_type: kind,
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

    /// Regression test: when a stay's nominal check-in (3:00 PM) is earlier than
    /// the arriving flight (5:24 PM), Quick Check-In must select the flight first.
    #[test]
    fn picks_upcoming_flight_before_overlapping_stay_with_earlier_checkin() {
        let now = Utc.with_ymd_and_hms(2026, 12, 25, 18, 0, 0).unwrap();
        let stay = make_ev(
            "stay-brooklyn",
            EventType::Accommodation,
            Utc.with_ymd_and_hms(2026, 12, 28, 20, 0, 0).unwrap(), // 3:00 PM ET
            Utc.with_ymd_and_hms(2026, 12, 30, 16, 0, 0).unwrap(),
        );
        let flight = make_ev(
            "flight-chs-lga",
            EventType::Flight,
            Utc.with_ymd_and_hms(2026, 12, 28, 22, 24, 0).unwrap(), // 5:24 PM ET
            Utc.with_ymd_and_hms(2026, 12, 29, 0, 15, 0).unwrap(),
        );
        // Stay appears before flight in raw start_time order
        let picked = pick_default_checkin_event(&[stay, flight], now);
        assert_eq!(picked.as_deref(), Some("flight-chs-lga"));
    }

    #[test]
    fn skips_canceled_and_arrived_events_to_pick_next_upcoming() {
        let now = Utc.with_ymd_and_hms(2026, 12, 25, 18, 0, 0).unwrap();
        let mut arrived_stay = make_ev(
            "stay-now",
            EventType::Accommodation,
            Utc.with_ymd_and_hms(2026, 12, 24, 15, 0, 0).unwrap(),
            Utc.with_ymd_and_hms(2026, 12, 28, 15, 0, 0).unwrap(),
        );
        arrived_stay.check_in_status = CheckInStatus::Arrived;

        let mut canceled_flight = make_ev(
            "flight-canceled",
            EventType::Flight,
            Utc.with_ymd_and_hms(2026, 12, 26, 12, 0, 0).unwrap(),
            Utc.with_ymd_and_hms(2026, 12, 26, 14, 0, 0).unwrap(),
        );
        canceled_flight.status = EventStatus::Canceled;

        let next_flight = make_ev(
            "flight-next",
            EventType::Flight,
            Utc.with_ymd_and_hms(2026, 12, 27, 12, 0, 0).unwrap(),
            Utc.with_ymd_and_hms(2026, 12, 27, 14, 0, 0).unwrap(),
        );

        let picked = pick_default_checkin_event(&[arrived_stay, canceled_flight, next_flight], now);
        assert_eq!(picked.as_deref(), Some("flight-next"));
    }
}
