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

    const tok = '{tok_escaped}';
    const bgGeo = window.Capacitor && window.Capacitor.Plugins ? window.Capacitor.Plugins.BackgroundGeolocation : null;

    const authHeaders = (json) => {{
        const h = {{}};
        if (json) h['Content-Type'] = 'application/json';
        if (tok) h['Authorization'] = 'Bearer ' + tok;
        return h;
    }};

    const fetchTransitWindow = async () => {{
        try {{
            const resp = await fetch('/api/admin/transit-window', {{ headers: authHeaders(false) }});
            if (!resp.ok) return {{ active: false, event_title: null }};
            return await resp.json();
        }} catch (_) {{
            return {{ active: false, event_title: null }};
        }}
    }};

    const stopNativeWatcher = async () => {{
        if (window.__itinLocPing && window.__itinLocPing.watcherId && bgGeo && typeof bgGeo.removeWatcher === 'function') {{
            try {{ await bgGeo.removeWatcher({{ id: window.__itinLocPing.watcherId }}); }} catch (_) {{}}
            window.__itinLocPing.watcherId = null;
        }}
    }};

    const postCoords = async (lat, lon) => {{
        const resp = await fetch('/api/admin/location-ping', {{
            method: 'POST',
            headers: authHeaders(true),
            body: JSON.stringify({{ lat, lon }})
        }});
        if (!resp.ok) {{
            return 'ERR:Location ping failed (HTTP ' + resp.status + ').';
        }}
        let data = null;
        try {{ data = await resp.json(); }} catch (_) {{}}
        // Auto-shutdown Android GPS foreground service as soon as the Drive/Train/Bus window ends
        if (data && data.transit_active === false) {{
            await stopNativeWatcher();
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
    if (window.__itinLocPing) {{
        if (window.__itinLocPing.timer) clearInterval(window.__itinLocPing.timer);
        if (window.__itinLocPing.standbyTimer) clearInterval(window.__itinLocPing.standbyTimer);
        if (window.__itinLocPing.visHandler) {{
            document.removeEventListener('visibilitychange', window.__itinLocPing.visHandler);
        }}
        await stopNativeWatcher();
        window.__itinLocPing = null;
    }}

    let windowStatus = {{ active: false, event_title: null }};
    if ({en}) {{
        const intervalMs = {interval_min} * 60 * 1000;
        const state = {{ timer: null, standbyTimer: null, visHandler: null, watcherId: null }};
        window.__itinLocPing = state;

        const syncGpsToTransitWindow = async () => {{
            const win = await fetchTransitWindow();
            windowStatus = win;
            if (!win || !win.active) {{
                // Outside Drive/Train/Bus: physically stop Android GPS watcher (0% GPS battery)
                await stopNativeWatcher();
                return false;
            }}
            if (!state.watcherId && bgGeo && typeof bgGeo.addWatcher === 'function') {{
                try {{
                    state.watcherId = await bgGeo.addWatcher(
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
            return true;
        }};

        await syncGpsToTransitWindow();

        state.timer = setInterval(async () => {{
            if (document.hidden) return;
            const active = await syncGpsToTransitWindow();
            if (active) {{
                sendPing().catch(() => {{}});
            }}
        }}, intervalMs);

        // Lightweight non-GPS standby check every 5 min while app is open so GPS wakes when transit starts
        state.standbyTimer = setInterval(() => {{
            if (!document.hidden) {{
                syncGpsToTransitWindow().catch(() => {{}});
            }}
        }}, 5 * 60 * 1000);

        state.visHandler = async () => {{
            if (document.hidden) return;
            const active = await syncGpsToTransitWindow();
            if (!active) return;
            let lastMs = 0;
            try {{ lastMs = parseInt(localStorage.getItem('itin_loc_ping_last_ms') || '0', 10) || 0; }} catch (_) {{}}
            if (Date.now() - lastMs >= intervalMs) {{
                sendPing().catch(() => {{}});
            }}
        }};
        document.addEventListener('visibilitychange', state.visHandler);
    }}

    if ({now}) {{
        try {{
            return await sendPing();
        }} catch (e) {{
            const msg = e && e.message ? e.message : 'Location permission denied or unavailable.';
            return 'ERR:' + msg;
        }}
    }}
    if ({en}) {{
        if (windowStatus && windowStatus.active) {{
            return 'ACTIVE:' + (windowStatus.event_title || 'Active transit');
        }}
        return 'STANDBY';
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
                } else if let Some(title) = s.strip_prefix("ACTIVE:") {
                    banner.set(Some(Ok(format!(
                        "GPS active for \"{title}\" — will auto-stop when you arrive."
                    ))));
                } else if s == "STANDBY" {
                    banner.set(Some(Ok(
                        "GPS standby (0% GPS battery) — will auto-start only during Drive / Train / Bus events."
                            .to_owned(),
                    )));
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
        // Never force an immediate GPS fix on toggle — let the transit window gate it.
        run_pinger(next, iv, false).await;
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
                    "Running inside your personal Android app — native background GPS automatically activates ONLY during Drive / Train / Bus events and shuts off completely outside them (0% GPS battery). Strictly silent (zero family notifications)."
                } else {
                    "Silently updates your position on the family viewer's Drive / Train / Bus route map only during active ground-transit events, without sending push notifications. For screen-off / Google Maps background updates, install your personal Android app below."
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
