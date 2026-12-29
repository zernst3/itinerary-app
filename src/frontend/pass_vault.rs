//! Private Admin-Only Boarding Pass & Ticket Vault UI (`src/frontend/pass_vault.rs`).
//!
//! - Full-screen bright-white boarding pass modal (`PassModal`) with crisp vector
//!   Aztec / QR / PDF417 / Code128 barcode rendering, authenticated image/PDF
//!   backup viewer, and automatic 100% Android screen brightness via Capacitor's
//!   `ItineraryPass.setMaxBrightness` native plugin.
//! - One-tap file upload (`EventPassControls`) accepting screenshots, PDFs, and `.pkpass`.
//! - Android Share Sheet (`ACTION_SEND`) bridge (`PassShareBridge`) that catches
//!   passes shared from Delta/AA/United/Trenitalia/etc. and auto-attaches them.

use dioxus::prelude::*;

use crate::frontend::login::get_token;
use crate::models::{ItineraryEvent, TicketPass};

fn js_escape(s: &str) -> String {
    s.replace('\\', "\\\\")
        .replace('\'', "\\'")
        .replace('\n', "\\n")
        .replace('\r', "")
}

/// Set or restore 100% screen brightness via our native Android Capacitor plugin.
fn set_native_max_brightness(enabled: bool) {
    let flag = if enabled { "true" } else { "false" };
    let script = format!(
        r#"(() => {{
            try {{
                const p = window.Capacitor && window.Capacitor.Plugins && window.Capacitor.Plugins.ItineraryPass;
                if (p && typeof p.setMaxBrightness === 'function') {{
                    p.setMaxBrightness({{ enabled: {flag} }}).catch(() => {{}});
                }}
            }} catch (_) {{}}
        }})();"#
    );
    let _ = document::eval(&script);
}

/// Render a vector barcode into `#pass-barcode-canvas` using `bwip-js` (loaded once)
/// and/or load the authenticated image/PDF backup into `#pass-image-slot`.
fn render_pass_visuals_js(pass: &TicketPass, token: &str) -> String {
    let fmt = js_escape(&pass.barcode_format);
    let data = js_escape(&pass.barcode_data);
    let img_tok = js_escape(&pass.image_token);
    let img_ext = js_escape(&pass.image_ext);
    let auth_tok = js_escape(token);
    format!(
        r#"return await (async () => {{
    const fmt = '{fmt}';
    const data = '{data}';
    const imgTok = '{img_tok}';
    const imgExt = '{img_ext}';
    const authTok = '{auth_tok}';

    const canvas = document.getElementById('pass-barcode-canvas');
    if (canvas && data) {{
        try {{
            if (!window.bwipjs) {{
                await new Promise((resolve, reject) => {{
                    const s = document.createElement('script');
                    s.src = 'https://cdn.jsdelivr.net/npm/bwip-js@4.5.1/dist/bwip-js-min.js';
                    s.onload = resolve;
                    s.onerror = reject;
                    document.head.appendChild(s);
                }});
            }}
            const bcidMap = {{ aztec: 'azteccode', qr: 'qrcode', pdf417: 'pdf417', code128: 'code128' }};
            const bcid = bcidMap[fmt] || 'qrcode';
            window.bwipjs.toCanvas(canvas, {{
                bcid,
                text: data,
                scale: 4,
                includetext: false,
                backgroundcolor: 'ffffff',
                paddingwidth: 6,
                paddingheight: 6
            }});
            canvas.style.display = 'block';
        }} catch (_) {{
            canvas.style.display = 'none';
        }}
    }}

    const slot = document.getElementById('pass-file-slot');
    if (slot && imgTok && imgExt) {{
        try {{
            const headers = {{}};
            if (authTok) headers['Authorization'] = 'Bearer ' + authTok;
            const resp = await fetch('/api/admin/passes/' + encodeURIComponent(imgTok + '.' + imgExt), {{ headers }});
            if (resp.ok) {{
                const blob = await resp.blob();
                const url = URL.createObjectURL(blob);
                slot.innerHTML = '';
                if (imgExt === 'pdf') {{
                    const a = document.createElement('a');
                    a.href = url;
                    a.target = '_blank';
                    a.rel = 'noopener noreferrer';
                    a.className = 'btn btn-secondary btn-sm';
                    a.textContent = '📄 Open Original PDF Ticket ↗';
                    slot.appendChild(a);
                }} else {{
                    const img = document.createElement('img');
                    img.src = url;
                    img.alt = 'Boarding pass backup';
                    img.style.cssText = 'max-width:100%;max-height:52vh;border-radius:8px;border:1px solid #d4dde2;object-fit:contain;';
                    slot.appendChild(img);
                }}
            }}
        }} catch (_) {{}}
    }}
    return 'OK';
}})();"#
    )
}

/// Full-screen, bright-white, Wallet-style Boarding Pass / Ticket modal.
#[component]
pub fn PassModal(
    event_id: String,
    event_title: String,
    pass: TicketPass,
    on_close: EventHandler<()>,
    on_deleted: EventHandler<()>,
) -> Element {
    let mut deleting = use_signal(|| false);
    let pass_for_fx = pass.clone();
    use_effect(move || {
        set_native_max_brightness(true);
        let p = pass_for_fx.clone();
        spawn(async move {
            let tok = get_token().unwrap_or_default();
            let _ = document::eval(&render_pass_visuals_js(&p, &tok)).await;
        });
    });

    let close_now = move |_| {
        set_native_max_brightness(false);
        on_close.call(());
    };

    let ev_id_del = event_id.clone();
    let pass_id_del = pass.id.clone();
    let on_delete = move |_| {
        let eid = ev_id_del.clone();
        let pid = pass_id_del.clone();
        deleting.set(true);
        spawn(async move {
            let tok = get_token().unwrap_or_default();
            let tok_esc = js_escape(&tok);
            let script = format!(
                r#"return await (async () => {{
                    const h = {{}};
                    if ('{tok_esc}') h['Authorization'] = 'Bearer {tok_esc}';
                    const r = await fetch('/api/admin/events/{eid}/pass/{pid}', {{ method: 'DELETE', headers: h }});
                    return r.ok ? 'OK' : 'ERR';
                }})();"#
            );
            let _ = document::eval(&script).await;
            set_native_max_brightness(false);
            deleting.set(false);
            on_deleted.call(());
        });
    };

    rsx! {
        div {
            style: "position:fixed;inset:0;z-index:9999;background:#ffffff;color:#0b1f24;overflow-y:auto;padding:max(1rem, env(safe-area-inset-top)) 1rem 2rem;display:flex;flex-direction:column;align-items:center;",
            div { style: "width:100%;max-width:460px;",
                div { style: "display:flex;justify-content:space-between;align-items:center;margin-bottom:0.85rem;",
                    div {
                        div { style: "font-size:0.74rem;font-weight:700;letter-spacing:0.06em;text-transform:uppercase;color:#0a747d;",
                            "PRIVATE BOARDING PASS / TICKET"
                        }
                        h2 { style: "margin:0.15rem 0 0;font-size:1.25rem;color:#0b1f24;", "{event_title}" }
                    }
                    button {
                        class: "btn btn-secondary btn-sm",
                        style: "background:#e6eff2;color:#0b1f24;border:1px solid #b8cdd3;",
                        onclick: close_now,
                        "✕ Close"
                    }
                }

                div { style: "border:1.5px solid #cbd9de;border-radius:14px;padding:1rem;background:#ffffff;box-shadow:0 6px 24px rgba(0,0,0,0.08);",
                    div { style: "font-weight:700;font-size:1.05rem;margin-bottom:0.5rem;color:#0b1f24;",
                        "{pass.label}"
                    }
                    div { style: "display:grid;grid-template-columns:repeat(auto-fit, minmax(90px, 1fr));gap:0.5rem;margin-bottom:0.85rem;padding:0.65rem;border-radius:10px;background:#f3f8fa;",
                        if !pass.flight_or_route.is_empty() {
                            div {
                                div { style: "font-size:0.7rem;text-transform:uppercase;color:#4f6d75;", "Flight / Route" }
                                div { style: "font-weight:700;font-size:0.95rem;", "{pass.flight_or_route}" }
                            }
                        }
                        if !pass.gate.is_empty() {
                            div {
                                div { style: "font-size:0.7rem;text-transform:uppercase;color:#4f6d75;", "Gate" }
                                div { style: "font-weight:700;font-size:1.05rem;", "{pass.gate}" }
                            }
                        }
                        if !pass.seat.is_empty() {
                            div {
                                div { style: "font-size:0.7rem;text-transform:uppercase;color:#4f6d75;", "Seat" }
                                div { style: "font-weight:700;font-size:1.05rem;", "{pass.seat}" }
                            }
                        }
                        if !pass.boarding_group.is_empty() {
                            div {
                                div { style: "font-size:0.7rem;text-transform:uppercase;color:#4f6d75;", "Group" }
                                div { style: "font-weight:700;font-size:0.95rem;", "{pass.boarding_group}" }
                            }
                        }
                        if !pass.pnr.is_empty() {
                            div {
                                div { style: "font-size:0.7rem;text-transform:uppercase;color:#4f6d75;", "PNR" }
                                div { style: "font-weight:700;font-family:monospace;font-size:0.95rem;", "{pass.pnr}" }
                            }
                        }
                    }

                    // Razor-sharp vector barcode rendered from decoded Aztec/QR/PDF417 payload
                    div { style: "display:flex;flex-direction:column;align-items:center;gap:0.75rem;",
                        canvas {
                            id: "pass-barcode-canvas",
                            style: "display:none;max-width:100%;height:auto;background:#ffffff;padding:8px;border-radius:8px;",
                        }
                        div { id: "pass-file-slot", style: "width:100%;display:flex;justify-content:center;" }
                    }

                    if !pass.barcode_data.is_empty() {
                        div { style: "margin-top:0.75rem;font-family:monospace;font-size:0.7rem;color:#526e75;word-break:break-all;text-align:center;",
                            "{pass.barcode_format.to_uppercase()} · {pass.barcode_data}"
                        }
                    }
                }

                div { style: "margin-top:1rem;display:flex;justify-content:space-between;align-items:center;",
                    span { style: "font-size:0.76rem;color:#526e75;",
                        "Private to Admin — never shared with family or guest links."
                    }
                    button {
                        class: "btn btn-danger btn-sm",
                        disabled: deleting(),
                        onclick: on_delete,
                        if deleting() { "Removing..." } else { "Remove Pass" }
                    }
                }
            }
        }
    }
}

/// Compact Pass Vault bar embedded inside Quick Check-In for the selected event:
/// lets Zach open attached boarding passes at 100% brightness OR attach a
/// screenshot / PDF / `.pkpass` in one tap.
#[component]
pub fn EventPassBar(event: ItineraryEvent, on_changed: EventHandler<()>) -> Element {
    let mut active_pass = use_signal(|| Option::<TicketPass>::None);
    let mut uploading = use_signal(|| false);
    let mut feedback = use_signal(|| Option::<(bool, String)>::None);

    let ev_id = event.id.clone();
    let ev_title = event.title.clone();
    let input_id = format!("pass-file-input-{}", event.id);

    let on_pick_file = {
        let eid = ev_id.clone();
        let inp_id = input_id.clone();
        move |_| {
            let eid = eid.clone();
            let inp_id = inp_id.clone();
            uploading.set(true);
            feedback.set(None);
            spawn(async move {
                let tok = js_escape(&get_token().unwrap_or_default());
                let script = format!(
                    r#"return await (async () => {{
                        const inp = document.getElementById('{inp_id}');
                        if (!inp || !inp.files || !inp.files[0]) return 'NONE';
                        const file = inp.files[0];
                        const b64 = await new Promise((resolve, reject) => {{
                            const r = new FileReader();
                            r.onload = () => resolve(String(r.result || ''));
                            r.onerror = reject;
                            r.readAsDataURL(file);
                        }});
                        inp.value = '';
                        const h = {{ 'Content-Type': 'application/json' }};
                        if ('{tok}') h['Authorization'] = 'Bearer {tok}';
                        const resp = await fetch('/api/admin/events/{eid}/pass', {{
                            method: 'POST',
                            headers: h,
                            body: JSON.stringify({{ file_base64: b64, filename: file.name || '' }})
                        }});
                        if (!resp.ok) {{
                            const txt = await resp.text().catch(() => '');
                            return 'ERR:' + (txt || ('HTTP ' + resp.status));
                        }}
                        const data = await resp.json();
                        return 'OK:' + (data.label || 'Pass attached');
                    }})();"#
                );
                match document::eval(&script).await {
                    Ok(v) => {
                        let s = v.as_str().unwrap_or("");
                        if let Some(lbl) = s.strip_prefix("OK:") {
                            feedback.set(Some((false, format!("🎫 Attached: {lbl}"))));
                            on_changed.call(());
                        } else if let Some(err) = s.strip_prefix("ERR:") {
                            feedback.set(Some((true, format!("Could not attach pass: {err}"))));
                        }
                    }
                    Err(e) => feedback.set(Some((true, format!("Upload failed: {e}")))),
                }
                uploading.set(false);
            });
        }
    };

    rsx! {
        div { style: "margin-top:0.85rem;padding-top:0.75rem;border-top:1px solid rgba(15,164,175,0.22);",
            div { style: "display:flex;flex-wrap:wrap;align-items:center;gap:0.5rem;",
                span { class: "muted-line", style: "font-size:0.84rem;",
                    strong { "🎫 Private Passes / Tickets (Admin-only):" }
                }
                for p in event.passes.iter() {
                    {
                        let p_clone = p.clone();
                        rsx! {
                            button {
                                key: "pass-{p.id}",
                                class: "btn btn-sm",
                                onclick: move |_| active_pass.set(Some(p_clone.clone())),
                                "🎫 {p.label}"
                            }
                        }
                    }
                }
                label {
                    class: "btn btn-secondary btn-sm",
                    style: "cursor:pointer;margin:0;",
                    if uploading() { "Decoding..." } else { "+ Attach Pass (Screenshot / PDF / .pkpass)" }
                    input {
                        id: "{input_id}",
                        r#type: "file",
                        accept: "image/*,application/pdf,.pkpass",
                        style: "display:none;",
                        disabled: uploading(),
                        onchange: on_pick_file,
                    }
                }
            }
            if let Some((is_err, msg)) = feedback.read().clone() {
                div {
                    class: if is_err { "alert-box alert-error" } else { "alert-box alert-ok" },
                    style: "margin-top:0.45rem;margin-bottom:0;font-size:0.82rem;",
                    "{msg}"
                }
            }
            if let Some(pass) = active_pass.read().clone() {
                PassModal {
                    event_id: ev_id,
                    event_title: ev_title,
                    pass,
                    on_close: move |()| active_pass.set(None),
                    on_deleted: move |()| {
                        active_pass.set(None);
                        on_changed.call(());
                    },
                }
            }
        }
    }
}

/// Bridges Android's `ACTION_SEND` Share Sheet into `/admin`: when Zach shares
/// a boarding pass screenshot, PDF, or `.pkpass` from any airline/train app to
/// **Zach's Itinerary**, this automatically decodes and attaches it via
/// `POST /api/admin/passes/auto-attach`.
#[component]
pub fn PassShareBridge(on_attached: EventHandler<String>) -> Element {
    use_effect(move || {
        spawn(async move {
            let tok = js_escape(&get_token().unwrap_or_default());
            let script = format!(
                r#"return await (async () => {{
                    const p = window.Capacitor && window.Capacitor.Plugins && window.Capacitor.Plugins.ItineraryPass;
                    if (!p || typeof p.getPendingSharedPass !== 'function') return 'NONE';
                    const pending = await p.getPendingSharedPass();
                    if (!pending || !pending.file_base64) return 'NONE';
                    const h = {{ 'Content-Type': 'application/json' }};
                    if ('{tok}') h['Authorization'] = 'Bearer {tok}';
                    const resp = await fetch('/api/admin/passes/auto-attach', {{
                        method: 'POST',
                        headers: h,
                        body: JSON.stringify({{
                            file_base64: pending.file_base64,
                            filename: pending.filename || 'shared-pass.png'
                        }})
                    }});
                    if (!resp.ok) return 'ERR:HTTP ' + resp.status;
                    const data = await resp.json();
                    return 'OK:' + (data.message || 'Shared pass processed');
                }})();"#
            );
            if let Ok(v) = document::eval(&script).await {
                if let Some(s) = v.as_str() {
                    if let Some(msg) = s.strip_prefix("OK:") {
                        on_attached.call(msg.to_owned());
                    }
                }
            }
        });
    });
    rsx! {}
}
