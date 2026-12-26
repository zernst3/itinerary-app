//! Fixed-size scrollable Notification Center popover for `/admin`:
//! displays admin notifications (family 👍 check-in replies, etc.) with
//! All / Unread filter tabs, Mark all read, internal scroll, and
//! "Show more (next 10)" pagination — matching the family viewer UX.

use std::collections::HashSet;

use dioxus::prelude::*;

use crate::frontend::api;
use crate::frontend::login::get_token;
use crate::models::PushNotice;

const LOAD_ADMIN_READ_JS: &str = r#"return (() => {
    try {
        return localStorage.getItem('itin_admin_read_notices_v1') || '[]';
    } catch (_) {
        return '[]';
    }
})();"#;

fn save_admin_read_js(ids: &HashSet<String>) -> String {
    let vec: Vec<&String> = ids.iter().take(200).collect();
    let json = serde_json::to_string(&vec).unwrap_or_else(|_| "[]".to_owned());
    let esc = json.replace('\\', "\\\\").replace('\'', "\\'");
    format!("try {{ localStorage.setItem('itin_admin_read_notices_v1', '{esc}'); }} catch (_) {{}}")
}

#[component]
pub fn AdminNotificationCenter() -> Element {
    let mut open = use_signal(|| false);
    let mut items = use_signal(Vec::<PushNotice>::new);
    let mut read_ids = use_signal(HashSet::<String>::new);
    let mut unread_only = use_signal(|| false);
    let mut visible_limit = use_signal(|| 10usize);

    let fetch_all = move || async move {
        let tok = get_token();
        if let Ok(list) =
            api::get_json_authed::<Vec<PushNotice>>("/api/admin/notifications", tok.as_deref())
                .await
        {
            items.set(list);
        }
    };

    use_effect(move || {
        spawn(async move {
            if let Ok(val) = document::eval(LOAD_ADMIN_READ_JS).await {
                if let Some(raw) = val.as_str() {
                    if let Ok(parsed) = serde_json::from_str::<Vec<String>>(raw) {
                        read_ids.set(parsed.into_iter().collect());
                    }
                }
            }
            fetch_all().await;
        });
    });

    let all_items = items.read().clone();
    let read_set = read_ids.read().clone();
    let unread_count = all_items
        .iter()
        .filter(|n| !n.id.is_empty() && !read_set.contains(&n.id))
        .count();

    let filtered: Vec<PushNotice> = if *unread_only.read() {
        all_items
            .iter()
            .filter(|n| !read_set.contains(&n.id))
            .cloned()
            .collect()
    } else {
        all_items.clone()
    };

    let limit = *visible_limit.read();
    let total_filtered = filtered.len();
    let visible: Vec<PushNotice> = filtered.into_iter().take(limit).collect();
    let remaining = total_filtered.saturating_sub(visible.len());

    let btn_label = if unread_count > 0 {
        format!("🔔 Notifications ({unread_count})")
    } else {
        "🔔 Notifications".to_owned()
    };

    rsx! {
        div { style: "position: relative; display: inline-block;",
            button {
                class: "btn btn-secondary btn-sm",
                onclick: move |_| {
                    let next = !*open.read();
                    open.set(next);
                    if next {
                        visible_limit.set(10);
                        spawn(fetch_all());
                    }
                },
                "{btn_label}"
            }

            if *open.read() {
                div {
                    style: "position: fixed; inset: 0; z-index: 9390; background: rgba(2, 14, 18, 0.58); backdrop-filter: blur(2px);",
                    onclick: move |_| open.set(false),
                }
                div {
                    style: "position: fixed; top: 58px; left: 50%; transform: translateX(-50%); z-index: 9400; width: min(94vw, 460px); max-height: min(74vh, 520px); display: flex; flex-direction: column; background: rgba(0, 34, 40, 0.97); border: 1px solid rgba(72, 220, 230, 0.45); border-radius: 14px; box-shadow: 0 20px 60px rgba(0, 0, 0, 0.65); padding: 0.85rem 0.95rem;",
                    div { style: "display: flex; align-items: center; justify-content: space-between; gap: 0.5rem; padding-bottom: 0.55rem; border-bottom: 1px solid rgba(175, 221, 229, 0.18); flex-shrink: 0;",
                        strong { style: "font-size: 0.96rem; color: #fff;", "🔔 Admin Notifications" }
                        div { style: "display: flex; gap: 0.4rem;",
                            button {
                                class: "btn btn-secondary btn-sm",
                                onclick: move |_| {
                                    let mut next = read_ids.read().clone();
                                    for n in items.read().iter() {
                                        if !n.id.is_empty() {
                                            next.insert(n.id.clone());
                                        }
                                    }
                                    let js = save_admin_read_js(&next);
                                    read_ids.set(next);
                                    let _ = document::eval(&js);
                                },
                                "Mark all read"
                            }
                            button {
                                class: "btn btn-secondary btn-sm",
                                onclick: move |_| open.set(false),
                                "✕"
                            }
                        }
                    }

                    div { style: "display: flex; gap: 0.4rem; margin: 0.55rem 0; flex-shrink: 0;",
                        button {
                            class: if !*unread_only.read() { "btn btn-sm" } else { "btn btn-secondary btn-sm" },
                            onclick: move |_| {
                                unread_only.set(false);
                                visible_limit.set(10);
                            },
                            "All ({all_items.len()})"
                        }
                        button {
                            class: if *unread_only.read() { "btn btn-sm" } else { "btn btn-secondary btn-sm" },
                            onclick: move |_| {
                                unread_only.set(true);
                                visible_limit.set(10);
                            },
                            "Unread ({unread_count})"
                        }
                    }

                    div { style: "flex: 1 1 auto; overflow-y: auto; padding-right: 0.2rem;",
                        if visible.is_empty() {
                            div { class: "muted-line", style: "padding: 1rem 0; text-align: center;",
                                if *unread_only.read() {
                                    "You’re all caught up!"
                                } else {
                                    "No admin notifications yet."
                                }
                            }
                        } else {
                            for n in visible {
                                {
                                    let is_unread = !read_set.contains(&n.id);
                                    let nid = n.id.clone();
                                    let bg = if is_unread {
                                        "rgba(72, 220, 230, 0.14)"
                                    } else {
                                        "rgba(255, 255, 255, 0.03)"
                                    };
                                    let border = if is_unread {
                                        "rgba(72, 220, 230, 0.45)"
                                    } else {
                                        "rgba(255, 255, 255, 0.08)"
                                    };
                                    let opacity = if is_unread { "1" } else { "0.76" };
                                    let stamp = n
                                        .created_at
                                        .with_timezone(&chrono_tz::America::New_York)
                                        .format("%b %-d, %-I:%M %p %Z")
                                        .to_string();
                                    rsx! {
                                        div {
                                            key: "{n.id}",
                                            style: "padding: 0.6rem 0.7rem; border-radius: 9px; cursor: pointer; margin-bottom: 0.45rem; background: {bg}; border: 1px solid {border}; opacity: {opacity};",
                                            onclick: move |_| {
                                                let mut next = read_ids.read().clone();
                                                next.insert(nid.clone());
                                                let js = save_admin_read_js(&next);
                                                read_ids.set(next);
                                                let _ = document::eval(&js);
                                            },
                                            div { style: "display: flex; justify-content: space-between; gap: 0.5rem; align-items: baseline;",
                                                strong { style: "font-size: 0.88rem; color: #fff;",
                                                    if is_unread { "● {n.title}" } else { "{n.title}" }
                                                }
                                                span { class: "muted-line", style: "font-size: 0.72rem; margin: 0;", "{stamp}" }
                                            }
                                            div { style: "font-size: 0.84rem; color: #d7ecee; margin-top: 0.2rem;", "{n.body}" }
                                        }
                                    }
                                }
                            }
                        }
                    }

                    if remaining > 0 {
                        div { style: "padding-top: 0.55rem; border-top: 1px solid rgba(175, 221, 229, 0.16); display: flex; justify-content: center; flex-shrink: 0;",
                            button {
                                class: "btn btn-secondary btn-sm",
                                onclick: move |_| {
                                    let cur = *visible_limit.read();
                                    visible_limit.set(cur + 10);
                                },
                                { format!("Show more (next {} of {remaining})", remaining.min(10)) }
                            }
                        }
                    }
                }
            }
        }
    }
}
