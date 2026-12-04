use dioxus::prelude::*;
use serde::Deserialize;

use crate::frontend::api;
use crate::routes::Route;

pub fn get_token() -> Option<String> {
    #[cfg(target_arch = "wasm32")]
    {
        if let Some(window) = web_sys::window() {
            if let Ok(Some(storage)) = window.local_storage() {
                return storage.get_item("itinerary_jwt").ok().flatten();
            }
        }
    }
    None
}

pub fn set_auth(_token: &str, _email: &str, _role: &str) {
    #[cfg(target_arch = "wasm32")]
    {
        if let Some(window) = web_sys::window() {
            if let Ok(Some(storage)) = window.local_storage() {
                let _ = storage.set_item("itinerary_jwt", _token);
                let _ = storage.set_item("itinerary_email", _email);
                let _ = storage.set_item("itinerary_role", _role);
            }
        }
    }
}

pub fn clear_auth() {
    #[cfg(target_arch = "wasm32")]
    {
        if let Some(window) = web_sys::window() {
            if let Ok(Some(storage)) = window.local_storage() {
                let _ = storage.remove_item("itinerary_jwt");
                let _ = storage.remove_item("itinerary_email");
                let _ = storage.remove_item("itinerary_role");
            }
        }
    }
}

#[derive(Deserialize)]
struct AuthModeResp {
    local_dev: bool,
}

#[derive(Deserialize)]
struct AuthResponse {
    token: String,
    email: String,
    role: String,
}

#[component]
pub fn Login() -> Element {
    let mut email = use_signal(String::new);
    let mut code = use_signal(String::new);
    let mut error_msg = use_signal(|| Option::<String>::None);
    let mut status_msg = use_signal(|| Option::<String>::None);
    let mut waiting_for_code = use_signal(|| false);
    let navigator = use_navigator();

    // If already logged in OR running in LOCAL_DEV mode, jump straight to Admin.
    use_effect(move || {
        if get_token().is_some() {
            navigator.push(Route::Admin {});
            return;
        }
        spawn(async move {
            if let Ok(mode) = api::get_json::<AuthModeResp>("/api/auth/mode").await {
                if mode.local_dev {
                    navigator.push(Route::Admin {});
                }
            }
        });
    });

    let on_request_code = move |_| async move {
        error_msg.set(None);
        status_msg.set(Some("Sending access code...".to_owned()));

        let payload = serde_json::json!({ "email": email.read().clone() });
        match api::post_json::<_, serde_json::Value>("/api/auth/login", None, &payload).await {
            Ok(_) => {
                status_msg.set(Some(
                    "Access code sent! Check your email or local terminal.".to_owned(),
                ));
                waiting_for_code.set(true);
            }
            Err(e) => {
                status_msg.set(None);
                error_msg.set(Some(format!("Login failed: {e}")));
            }
        }
    };

    let on_verify_code = move |_| async move {
        error_msg.set(None);
        status_msg.set(Some("Verifying code...".to_owned()));

        let payload = serde_json::json!({
            "email": email.read().clone(),
            "code": code.read().clone()
        });
        match api::post_json::<_, AuthResponse>("/api/auth/verify", None, &payload).await {
            Ok(data) => {
                set_auth(&data.token, &data.email, &data.role);
                navigator.push(Route::Admin {});
            }
            Err(e) => {
                status_msg.set(None);
                error_msg.set(Some(format!("Verify failed: {e}")));
            }
        }
    };

    rsx! {
        div { class: "container",
            div { class: "nav-header",
                Link { to: Route::Timeline {}, class: "nav-link", "← Back to Timeline" }
                h2 { "Itinerary Access" }
            }

            div { class: "card", style: "max-width: 400px; margin: 4rem auto 0 auto;",
                h2 { style: "margin-bottom: 1.5rem; text-align: center;", "Sign In" }

                if let Some(msg) = error_msg.read().clone() {
                    div { class: "alert-box alert-error", "{msg}" }
                }

                if let Some(msg) = status_msg.read().clone() {
                    div { class: "alert-box alert-ok", "{msg}" }
                }

                if !*waiting_for_code.read() {
                    div { class: "input-group",
                        label { class: "input-label", "Whitelisted Email Address" }
                        input {
                            class: "input-field",
                            placeholder: "you@example.com",
                            value: "{email}",
                            oninput: move |e| email.set(e.value()),
                        }
                    }
                    button {
                        class: "btn",
                        style: "width: 100%; margin-top: 1rem;",
                        onclick: on_request_code,
                        "Request Access Code"
                    }
                } else {
                    div { class: "input-group",
                        label { class: "input-label", "One-Time Access Code" }
                        input {
                            class: "input-field mono",
                            placeholder: "123456",
                            value: "{code}",
                            oninput: move |e| code.set(e.value()),
                        }
                    }
                    button {
                        class: "btn",
                        style: "width: 100%; margin-top: 1rem;",
                        onclick: on_verify_code,
                        "Verify Code"
                    }
                    button {
                        class: "btn btn-secondary",
                        style: "width: 100%; margin-top: 0.5rem;",
                        onclick: move |_| {
                            waiting_for_code.set(false);
                            status_msg.set(None);
                            error_msg.set(None);
                        },
                        "Back"
                    }
                }
                div {
                    style: "margin-top: 1.25rem; padding-top: 0.9rem; border-top: 1px solid rgba(255,255,255,0.1); text-align: center;",
                    a {
                        href: "/",
                        style: "color: var(--color-text-muted, #9fb4ae); font-size: 0.88rem; text-decoration: none;",
                        "← Back to Live Itinerary"
                    }
                }
            }
        }
    }
}
