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
        const is_native = !!(window.Capacitor && typeof window.Capacitor.isNativePlatform === 'function' && window.Capacitor.isNativePlatform());
        return JSON.stringify({
            enabled,
            interval: [5, 10, 15, 30].includes(interval) ? interval : 10,
            last,
            is_native
        });
    } catch (_) {
        return JSON.stringify({ enabled: false, interval: 10, last: '', is_native: false });
    }
})();"#;

fn download_apk_js(token: &str) -> String {
    let tok_esc = token.replace('\\', "\\\\").replace('\'', "\\'");
    format!(
        r#"return await (async () => {{
    try {{
        const headers = {{}};
        const tok = '{tok_esc}';
        if (tok) headers['Authorization'] = 'Bearer ' + tok;
        const resp = await fetch('/api/admin/android-apk', {{ headers }});
        if (!resp.ok) return 'ERR:Could not fetch APK link (HTTP ' + resp.status + ').';
        const data = await resp.json();
        if (!data || !data.download_url) return 'ERR:Android APK is not configured yet.';
        window.open(data.download_url, '_blank', 'noopener');
        return 'OK:Started Android APK download.';
    }} catch (e) {{
        return 'ERR:' + (e && e.message ? e.message : String(e));
    }}
}})();"#
    )
}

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

    const postCoords = async (lat, lon) => {{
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
        return await postCoords(pos.coords.latitude, pos.coords.longitude);
    }};

    // Clear any previous timer/listener/native watcher before re-registering
    const bgGeo = window.Capacitor && window.Capacitor.Plugins ? window.Capacitor.Plugins.BackgroundGeolocation : null;
    if (window.__itinLocPing) {{
        if (window.__itinLocPing.timer) clearInterval(window.__itinLocPing.timer);
        if (window.__itinLocPing.visHandler) {{
            document.removeEventListener('visibilitychange', window.__itinLocPing.visHandler);
        }}
        if (window.__itinLocPing.watcherId && bgGeo && typeof bgGeo.removeWatcher === 'function') {{
            try {{ await bgGeo.removeWatcher({{ id: window.__itinLocPing.watcherId }}); }} catch (_) {{}}
        }}
        window.__itinLocPing = null;
    }}

    if ({en}) {{
        const intervalMs = {interval_min} * 60 * 1000;
        let watcherId = null;
        if (bgGeo && typeof bgGeo.addWatcher === 'function') {{
            try {{
                watcherId = await bgGeo.addWatcher(
                    {{
                        backgroundMessage: 'Silently updating your transit route location',
                        backgroundTitle: "Zach's Itinerary · Transit",
                        requestPermissions: true,
                        stale: false,
                        distanceFilter: 150
                    }},
                    (location, error) => {{
                        if (error || !location) return;
                        let lastMs = 0;
                        try {{ lastMs = parseInt(localStorage.getItem('itin_loc_ping_last_ms') || '0', 10) || 0; }} catch (_) {{}}
                        if (Date.now() - lastMs >= intervalMs) {{
                            postCoords(location.latitude, location.longitude).catch(() => {{}});
                        }}
                    }}
                );
            }} catch (_) {{}}
        }}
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
        window.__itinLocPing = {{ timer, visHandler, watcherId }};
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
    #[serde(default)]
    is_native: bool,
}

#[component]
pub fn SilentLocationPanel() -> Element {
    let mut enabled = use_signal(|| false);
    let mut interval_min = use_signal(|| 10u32);
    let mut last_ping = use_signal(String::new);
    let mut is_native = use_signal(|| false);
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
                        is_native.set(prefs.is_native);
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

    let on_download_apk = move |_| async move {
        banner.set(None);
        let tok = get_token().unwrap_or_default();
        match document::eval(&download_apk_js(&tok)).await {
            Ok(val) => {
                let s = val.as_str().unwrap_or("");
                if let Some(msg) = s.strip_prefix("OK:") {
                    banner.set(Some(Ok(msg.to_owned())));
                } else if let Some(err) = s.strip_prefix("ERR:") {
                    banner.set(Some(Err(err.to_owned())));
                }
            }
            Err(e) => banner.set(Some(Err(format!("APK download failed: {e}")))),
        }
    };

    let is_on = *enabled.read();
    let iv = *interval_min.read();
    let is_busy = *busy.read();
    let native_mode = *is_native.read();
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
                if native_mode {
                    "Running inside your personal Android app — native background GPS stays active while Google Maps is open or the screen is locked. Strictly silent (zero family notifications)."
                } else {
                    "Silently updates your position on the family viewer's Drive / Train / Bus route map without sending push notifications. For screen-off / Google Maps background updates, install your personal Android app below."
                }
            }
            div { style: "display: flex; align-items: center; gap: 0.65rem; flex-wrap: wrap; margin-bottom: 0.6rem;",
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
                button {
                    class: "btn btn-secondary btn-sm",
                    onclick: on_download_apk,
                    if native_mode { "📱 Update Android App (.apk)" } else { "📱 Download Android App (.apk)" }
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
