//! Cross-platform HTTP helper for Dioxus frontend views.
//!
//! On `wasm32`, uses `gloo_net::http::Request` (browser `fetch`, native relative
//! URLs, zero reqwest-wasm quirks). On native SSR, returns cleanly without
//! making network calls during initial server render.

use serde::de::DeserializeOwned;
use serde::Serialize;

#[cfg(target_arch = "wasm32")]
pub async fn get_json<T: DeserializeOwned>(path: &str) -> Result<T, String> {
    get_json_authed(path, None).await
}

#[cfg(not(target_arch = "wasm32"))]
pub async fn get_json<T: DeserializeOwned>(_path: &str) -> Result<T, String> {
    Err("SSR skip".to_owned())
}

#[cfg(target_arch = "wasm32")]
pub async fn get_json_authed<T: DeserializeOwned>(
    path: &str,
    token: Option<&str>,
) -> Result<T, String> {
    let mut req = gloo_net::http::Request::get(path);
    if let Some(tok) = token.filter(|t| !t.is_empty()) {
        req = req.header("Authorization", &format!("Bearer {tok}"));
    }
    let resp = req
        .send()
        .await
        .map_err(|e| format!("Connection error: {e}"))?;
    if !resp.ok() {
        let body = resp.text().await.unwrap_or_default();
        return Err(format!("HTTP {}: {body}", resp.status()));
    }
    resp.json::<T>()
        .await
        .map_err(|e| format!("Response parse error: {e}"))
}

#[cfg(not(target_arch = "wasm32"))]
pub async fn get_json_authed<T: DeserializeOwned>(
    _path: &str,
    _token: Option<&str>,
) -> Result<T, String> {
    Err("SSR skip".to_owned())
}

#[cfg(target_arch = "wasm32")]
pub async fn post_json<B: Serialize, T: DeserializeOwned>(
    path: &str,
    token: Option<&str>,
    body: &B,
) -> Result<T, String> {
    let mut req = gloo_net::http::Request::post(path);
    if let Some(tok) = token.filter(|t| !t.is_empty()) {
        req = req.header("Authorization", &format!("Bearer {tok}"));
    }
    let resp = req
        .json(body)
        .map_err(|e| format!("Encode error: {e}"))?
        .send()
        .await
        .map_err(|e| format!("Connection error: {e}"))?;
    if !resp.ok() {
        let err_body = resp.text().await.unwrap_or_default();
        return Err(format!("HTTP {}: {err_body}", resp.status()));
    }
    resp.json::<T>()
        .await
        .map_err(|e| format!("Response parse error: {e}"))
}

#[cfg(not(target_arch = "wasm32"))]
pub async fn post_json<B: Serialize, T: DeserializeOwned>(
    _path: &str,
    _token: Option<&str>,
    _body: &B,
) -> Result<T, String> {
    Err("SSR skip".to_owned())
}

#[cfg(target_arch = "wasm32")]
pub async fn post_empty<T: DeserializeOwned>(path: &str, token: Option<&str>) -> Result<T, String> {
    let mut req = gloo_net::http::Request::post(path);
    if let Some(tok) = token.filter(|t| !t.is_empty()) {
        req = req.header("Authorization", &format!("Bearer {tok}"));
    }
    let resp = req
        .send()
        .await
        .map_err(|e| format!("Connection error: {e}"))?;
    if !resp.ok() {
        let err_body = resp.text().await.unwrap_or_default();
        return Err(format!("HTTP {}: {err_body}", resp.status()));
    }
    resp.json::<T>()
        .await
        .map_err(|e| format!("Response parse error: {e}"))
}

#[cfg(not(target_arch = "wasm32"))]
pub async fn post_empty<T: DeserializeOwned>(
    _path: &str,
    _token: Option<&str>,
) -> Result<T, String> {
    Err("SSR skip".to_owned())
}

#[cfg(target_arch = "wasm32")]
pub async fn delete_req(path: &str, token: Option<&str>) -> Result<(), String> {
    let mut req = gloo_net::http::Request::delete(path);
    if let Some(tok) = token.filter(|t| !t.is_empty()) {
        req = req.header("Authorization", &format!("Bearer {tok}"));
    }
    let resp = req
        .send()
        .await
        .map_err(|e| format!("Connection error: {e}"))?;
    if !resp.ok() {
        let err_body = resp.text().await.unwrap_or_default();
        return Err(format!("HTTP {}: {err_body}", resp.status()));
    }
    Ok(())
}

#[cfg(not(target_arch = "wasm32"))]
pub async fn delete_req(_path: &str, _token: Option<&str>) -> Result<(), String> {
    Err("SSR skip".to_owned())
}
