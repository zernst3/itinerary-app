//! Admin "Notifications" settings card: subscribe/unsubscribe this device to
//! admin check-in reminder pushes.
//!
//! The browser keeps ONE push subscription per origin, shared by the admin
//! console and the family viewer. Admin and family notifications are separate
//! server-side registrations (`role`) on that shared endpoint, so:
//! - status comes from `POST /api/push/status`, not from "the browser has a
//!   subscription";
//! - subscribing reuses the existing browser subscription (re-creating it
//!   would change the endpoint and orphan the other role's registration);
//! - unsubscribing removes only the admin role, and drops the browser
//!   subscription only when no role is left on it.

use dioxus::prelude::*;

use crate::frontend::api;
use crate::frontend::login::get_token;
use crate::models::VapidKeyResponse;

const STATUS_JS: &str = r#"return await (async () => {
    try {
        const nativeRem = window.Capacitor && window.Capacitor.Plugins && window.Capacitor.Plugins.ItineraryReminder;
        if (nativeRem && typeof nativeRem.getStatus === 'function') {
            const st = await nativeRem.getStatus();
            return !!(st && st.enabled);
        }
        if (!('serviceWorker' in navigator) || !('PushManager' in window)) return false;
        const reg = await navigator.serviceWorker.getRegistration('/');
        if (!reg) return false;
        const sub = await reg.pushManager.getSubscription();
        if (!sub) return false;
        const resp = await fetch('/api/push/status', {
            method: 'POST',
            headers: { 'Content-Type': 'application/json' },
            body: JSON.stringify({ endpoint: sub.endpoint })
        });
        if (!resp.ok) return false;
        const j = await resp.json();
        return !!(j && j.admin);
    } catch (_) {
        return false;
    }
})();"#;

const UNSUBSCRIBE_JS: &str = r#"return await (async () => {
    try {
        const nativeRem = window.Capacitor && window.Capacitor.Plugins && window.Capacitor.Plugins.ItineraryReminder;
        if (nativeRem && typeof nativeRem.disable === 'function') {
            await nativeRem.disable();
            return 'UNSUB:Native Android check-in reminders turned off on this device.';
        }
        const reg = await navigator.serviceWorker.getRegistration('/');
        const sub = reg ? await reg.pushManager.getSubscription() : null;
        if (!sub) return 'UNSUB:Check-in reminders are off on this device.';
        const endpoint = sub.endpoint;
        const resp = await fetch('/api/push/unsubscribe', {
            method: 'POST',
            headers: { 'Content-Type': 'application/json' },
            body: JSON.stringify({ endpoint, role: 'admin' })
        });
        if (!resp.ok) return 'ERR:Could not unsubscribe (' + resp.status + ').';
        try {
            const st = await fetch('/api/push/status', {
                method: 'POST',
                headers: { 'Content-Type': 'application/json' },
                body: JSON.stringify({ endpoint })
            });
            const j = st.ok ? await st.json() : null;
            if (j && !j.admin && !j.family) await sub.unsubscribe();
        } catch (_) {}
        return 'UNSUB:Check-in reminders turned off on this device.';
    } catch (e) {
        return 'ERR:Could not unsubscribe: ' + (e && e.message ? e.message : String(e));
    }
})();"#;

fn subscribe_js(pub_key: &str, token: &str) -> String {
    format!(
        r#"return await (async () => {{
    const reportErr = async (msg) => {{
        try {{
            await fetch('/api/client-error', {{
                method: 'POST',
                headers: {{ 'Content-Type': 'application/json' }},
                body: JSON.stringify({{ role: 'admin:push', error: msg, user_agent: navigator.userAgent }})
            }});
        }} catch (_) {{}}
        return 'ERR:' + msg;
    }};
    try {{
        const nativeRem = window.Capacitor && window.Capacitor.Plugins && window.Capacitor.Plugins.ItineraryReminder;
        if (nativeRem && typeof nativeRem.enable === 'function') {{
            await nativeRem.enable({{
                apiBase: window.location.origin,
                token: '{token}'
            }});
            return 'OK:Native Android check-in reminders enabled (checks every 5 min).';
        }}
        if (!('serviceWorker' in navigator) || !('PushManager' in window)) {{
            return await reportErr('Web Push needs a push-capable browser (or update your Android app for native reminders).');
        }}
        if (!'{pub_key}') {{
            return await reportErr('Push is not configured on the server (VAPID_PUBLIC_KEY / VAPID_PRIVATE_KEY).');
        }}
        const perm = await Notification.requestPermission();
        if (perm !== 'granted') return await reportErr('Notification permission denied.');
        await navigator.serviceWorker.register('/sw.js');
        const reg = await navigator.serviceWorker.ready;
        const b64 = '{pub_key}'.replace(/-/g, '+').replace(/_/g, '/');
        const pad = '='.repeat((4 - b64.length % 4) % 4);
        const raw = atob(b64 + pad);
        const keyBytes = Uint8Array.from([...raw].map(c => c.charCodeAt(0)));
        let sub = await reg.pushManager.getSubscription();
        if (sub) {{
            // Reuse the shared subscription unless it was made with another VAPID key.
            const cur = sub.options && sub.options.applicationServerKey
                ? new Uint8Array(sub.options.applicationServerKey) : null;
            const same = cur && cur.length === keyBytes.length && cur.every((b, i) => b === keyBytes[i]);
            if (!same) {{
                try {{ await sub.unsubscribe(); }} catch (_) {{}}
                sub = null;
            }}
        }}
        if (!sub) {{
            sub = await reg.pushManager.subscribe({{ userVisibleOnly: true, applicationServerKey: keyBytes }});
        }}
        const j = sub.toJSON();
        const headers = {{ 'Content-Type': 'application/json' }};
        const token = '{token}';
        if (token) headers['Authorization'] = 'Bearer ' + token;
        const resp = await fetch('/api/push/subscribe', {{
            method: 'POST',
            headers,
            body: JSON.stringify({{
                role: 'admin',
                endpoint: sub.endpoint,
                p256dh: (j.keys && j.keys.p256dh) || '',
                auth: (j.keys && j.keys.auth) || '',
                label: navigator.userAgent.slice(0, 60)
            }})
        }});
        if (!resp.ok) return await reportErr('Failed to save push subscription (' + resp.status + ').');
        return 'OK:Check-in reminders enabled on this device.';
    }} catch (e) {{
        return await reportErr(e && e.message ? e.message : String(e));
    }}
}})();"#
    )
}

/// Admin-only device setting for check-in reminder pushes.
#[component]
pub fn AdminPushSettings() -> Element {
    let mut subscribed = use_signal(|| false);
    let mut busy = use_signal(|| false);
    let mut msg = use_signal(|| Option::<(bool, String)>::None);
    let mut vapid = use_signal(|| Option::<VapidKeyResponse>::None);

    let _init = use_resource(move || async move {
        if let Ok(v) = api::get_json::<VapidKeyResponse>("/api/push/vapid-key").await {
            vapid.set(Some(v));
        }
        if let Ok(val) = dioxus::document::eval(STATUS_JS).await {
            subscribed.set(val.as_bool() == Some(true));
        }
    });

    let on_toggle = move |_| async move {
        if *busy.read() {
            return;
        }
        busy.set(true);
        msg.set(None);
        if *subscribed.read() {
            match dioxus::document::eval(UNSUBSCRIBE_JS).await {
                Ok(val) => {
                    let s = val.as_str().unwrap_or("ERR:Could not unsubscribe.");
                    if let Some(ok) = s.strip_prefix("UNSUB:") {
                        subscribed.set(false);
                        msg.set(Some((false, ok.to_owned())));
                    } else {
                        msg.set(Some((true, s.trim_start_matches("ERR:").to_owned())));
                    }
                }
                Err(_) => msg.set(Some((true, "Could not unsubscribe.".to_owned()))),
            }
            busy.set(false);
            return;
        }

        let pub_key = vapid
            .read()
            .as_ref()
            .filter(|v| v.configured && !v.public_key.is_empty())
            .map(|v| v.public_key.clone())
            .unwrap_or_default();
        let js = subscribe_js(&pub_key, &get_token().unwrap_or_default());
        match dioxus::document::eval(&js).await {
            Ok(val) => {
                let s = val.as_str().unwrap_or("ERR:Could not enable push.");
                if let Some(ok) = s.strip_prefix("OK:") {
                    subscribed.set(true);
                    msg.set(Some((false, ok.to_owned())));
                } else {
                    msg.set(Some((true, s.trim_start_matches("ERR:").to_owned())));
                }
            }
            Err(_) => msg.set(Some((true, "Could not enable push.".to_owned()))),
        }
        busy.set(false);
    };

    rsx! {
        div { class: "admin-panel", style: "margin-top: 1.5rem;",
            div { class: "section-header", style: "margin-bottom: 0.4rem;",
                h2 { "Check-In Reminders" }
                button {
                    class: "btn btn-secondary btn-sm",
                    disabled: *busy.read(),
                    onclick: on_toggle,
                    if *busy.read() {
                        "Working..."
                    } else if *subscribed.read() {
                        "Turn Off on This Device"
                    } else {
                        "Turn On for This Device"
                    }
                }
            }
            p { class: "muted-line", style: "margin-bottom: 0.5rem;",
                if *subscribed.read() {
                    "On: this device gets a push when it's time to check in to an event. "
                } else {
                    "Off: turn on to get a push on this device when it's time to check in to an event. "
                }
                "Separate from the family viewer's live-update notifications."
            }
            if let Some((is_err, text)) = msg.read().clone() {
                div { class: if is_err { "alert-box alert-error" } else { "alert-box alert-ok" }, "{text}" }
            }
        }
    }
}
