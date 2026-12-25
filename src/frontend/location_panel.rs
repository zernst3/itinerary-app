//! Admin "Silent Transit Location" card: lets the traveler toggle periodic
//! silent GPS pings (or send a one-tap manual ping) during a Drive, Train, or
//! Bus event so the family viewer's traced route map snaps to real coordinates
//! without ever sending a push notification.

use dioxus::prelude::*;

use crate::frontend::login::get_token;

const LOAD_PREFS_JS: &str = r#"return (() => {
    try {
        const enabled = localStorage.getItem('itin_loc_ping_enabled') === '1';
        const interval = parseInt(localStorage.getItem('itin_loc_ping_interval_min') || '10', 10);
        const last = localStorage.getItem('itin_loc_ping_last') || '';
        return JSON.stringify({
            enabled,
            interval: [5, 10, 15, 30].includes(interval) ? interval : 10,
            last
        });
    } catch (_) {
        return JSON.stringify({ enabled: false, interval: 10, last: '' });
    }
})();"#;

fn configure_pinger_js(enabled: bool, interval_min: u32, token: &str, send_now: bool) -> String {
    let tok_escaped = token.replace('\\', "\\\\").replace('\'', "\\'");
    let en = if enabled { "true" } else { "false" };
    let now = if send_now { "true" } else { "false" };
    format!(
        r#"return await (async () => {{
    try {{
        localStorage.setItem('itin_loc_ping_enabled', {en} ? '1' : '0');
        localStorage.setItem('itin_loc_ping_interval_min', String({interval_min}));
    }} catch (_) {{}}

    const sendPing = async () => {{
        if (!('geolocation' in navigator)) {{
            return 'ERR:Geolocation is not supported by this browser.';
        }}
        const pos = await new Promise((resolve, reject) => {{
            navigator.geolocation.getCurrentPosition(resolve, reject, {{
                enableHighAccuracy: false,
                timeout: 12000,
                maximumAge: 60000
            }});
        }});
        const lat = pos.coords.latitude;
        const lon = pos.coords.longitude;
        const headers = {{ 'Content-Type': 'application/json' }};
        const tok = '{tok_escaped}';
        if (tok) headers['Authorization'] = 'Bearer ' + tok;
        const resp = await fetch('/api/admin/location-ping', {{
            method: 'POST',
            headers,
            body: JSON.stringify({{ lat, lon }})
        }});
        if (!resp.ok) {{
            return 'ERR:Location ping failed (HTTP ' + resp.status + ').';
        }}
        const stamp = new Date().toLocaleTimeString([], {{ hour: 'numeric', minute: '2-digit' }});
        const summary = stamp + ' (' + lat.toFixed(3) + ', ' + lon.toFixed(3) + ')';
        try {{
            localStorage.setItem('itin_loc_ping_last', summary);
            localStorage.setItem('itin_loc_ping_last_ms', String(Date.now()));
        }} catch (_) {{}}
        return 'OK:' + summary;
    }};

    // Clear any previous timer/listener before re-registering
    if (window.__itinLocPing) {{
        if (window.__itinLocPing.timer) clearInterval(window.__itinLocPing.timer);
        if (window.__itinLocPing.visHandler) {{
            document.removeEventListener('visibilitychange', window.__itinLocPing.visHandler);
        }}
        window.__itinLocPing = null;
    }}

    if ({en}) {{
        const intervalMs = {interval_min} * 60 * 1000;
        const timer = setInterval(() => {{
            if (!document.hidden) sendPing().catch(() => {{}});
        }}, intervalMs);
        const visHandler = () => {{
            if (document.hidden) return;
            let lastMs = 0;
            try {{ lastMs = parseInt(localStorage.getItem('itin_loc_ping_last_ms') || '0', 10) || 0; }} catch (_) {{}}
            if (Date.now() - lastMs >= intervalMs) {{
                sendPing().catch(() => {{}});
            }}
        }};
        document.addEventListener('visibilitychange', visHandler);
        window.__itinLocPing = {{ timer, visHandler }};
    }}

    if ({now}) {{
        try {{
            return await sendPing();
        }} catch (e) {{
            const msg = e && e.message ? e.message : 'Location permission denied or unavailable.';
            return 'ERR:' + msg;
        }}
    }}
    return 'SAVED';
}})();"#
    )
}

#[derive(serde::Deserialize)]
struct SavedPingPrefs {
    enabled: bool,
    interval: u32,
    last: String,
}

#[component]
pub fn SilentLocationPanel() -> Element {
    let mut enabled = use_signal(|| false);
    let mut interval_min = use_signal(|| 10u32);
    let mut last_ping = use_signal(String::new);
    let mut busy = use_signal(|| false);
    let mut banner = use_signal(|| Option::<Result<String, String>>::None);

    use_effect(move || {
        spawn(async move {
            if let Ok(val) = document::eval(LOAD_PREFS_JS).await {
                if let Some(raw) = val.as_str() {
                    if let Ok(prefs) = serde_json::from_str::<SavedPingPrefs>(raw) {
                        enabled.set(prefs.enabled);
                        interval_min.set(prefs.interval);
                        last_ping.set(prefs.last);
                        if prefs.enabled {
                            let tok = get_token().unwrap_or_default();
                            let _ = document::eval(&configure_pinger_js(
                                true,
                                prefs.interval,
                                &tok,
                                false,
                            ))
                            .await;
                        }
                    }
                }
            }
        });
    });

    let run_pinger = move |next_enabled: bool, next_interval: u32, send_now: bool| async move {
        busy.set(true);
        banner.set(None);
        let tok = get_token().unwrap_or_default();
        let js = configure_pinger_js(next_enabled, next_interval, &tok, send_now);
        match document::eval(&js).await {
            Ok(val) => {
                let s = val.as_str().unwrap_or("");
                if let Some(summary) = s.strip_prefix("OK:") {
                    last_ping.set(summary.to_owned());
                    banner.set(Some(Ok(format!(
                        "Silent location updated at {summary} (no family notification sent)."
                    ))));
                } else if let Some(err) = s.strip_prefix("ERR:") {
                    banner.set(Some(Err(err.to_owned())));
                } else if !next_enabled {
                    banner.set(Some(Ok("Auto-ping turned off on this device.".to_owned())));
                }
            }
            Err(e) => banner.set(Some(Err(format!("Location ping failed: {e}")))),
        }
        busy.set(false);
    };

    let on_toggle = move |_| async move {
        let next = !*enabled.read();
        let iv = *interval_min.read();
        enabled.set(next);
        run_pinger(next, iv, next).await;
    };

    let on_interval_change = move |evt: FormEvent| async move {
        let iv = evt.value().parse::<u32>().unwrap_or(10);
        interval_min.set(iv);
        let is_on = *enabled.read();
        run_pinger(is_on, iv, false).await;
    };

    let on_ping_now = move |_| async move {
        let is_on = *enabled.read();
        let iv = *interval_min.read();
        run_pinger(is_on, iv, true).await;
    };

    let is_on = *enabled.read();
    let iv = *interval_min.read();
    let is_busy = *busy.read();
    let last = last_ping.read().clone();

    rsx! {
        div { class: "admin-panel", style: "margin-top: 1.5rem;",
            div { class: "section-header", style: "margin-bottom: 0.4rem;",
                h2 { "Silent Transit Location" }
                div { style: "display: flex; gap: 0.5rem; flex-wrap: wrap;",
                    button {
                        class: if is_on { "btn btn-primary btn-sm" } else { "btn btn-secondary btn-sm" },
                        disabled: is_busy,
                        onclick: on_toggle,
                        if is_on { "Auto-ping: ON" } else { "Auto-ping: OFF" }
                    }
                    button {
                        class: "btn btn-secondary btn-sm",
                        disabled: is_busy,
                        onclick: on_ping_now,
                        if is_busy { "Pinging..." } else { "Ping now" }
                    }
                }
            }
            p { class: "muted-line", style: "margin-bottom: 0.6rem;",
                "Silently updates your position on the family viewer's Drive / Train / Bus route map without sending any push notifications. Auto-expires after 20 minutes; also refreshes automatically when you switch back to this app."
            }
            div { style: "display: flex; align-items: center; gap: 0.65rem; flex-wrap: wrap; margin-bottom: 0.5rem;",
                label { class: "muted-line", r#for: "loc-ping-interval",
                    strong { "Update every:" }
                }
                select {
                    id: "loc-ping-interval",
                    class: "input",
                    style: "width: auto; min-width: 120px;",
                    value: "{iv}",
                    onchange: on_interval_change,
                    option { value: "5", "5 minutes" }
                    option { value: "10", "10 minutes" }
                    option { value: "15", "15 minutes" }
                    option { value: "30", "30 minutes" }
                }
                if !last.is_empty() {
                    span { class: "muted-line",
                        strong { "Last ping: " }
                        span { class: "mono", "{last}" }
                    }
                }
            }
            if let Some(res) = banner.read().clone() {
                match res {
                    Ok(msg) => rsx! { div { class: "alert-box alert-success", "{msg}" } },
                    Err(err) => rsx! { div { class: "alert-box alert-error", "{err}" } },
                }
            }
        }
    }
}
