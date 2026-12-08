//! Cross-platform HTTP helper for Dioxus frontend views.
//!
//! On `wasm32`, uses `gloo_net::http::Request` (browser `fetch`, native relative
//! URLs, zero reqwest-wasm quirks). On native SSR, returns cleanly without
//! making network calls during initial server render.

use serde::Serialize;
use serde::de::DeserializeOwned;

/// Fire-and-forget client error log to `/api/client-error` so every frontend
/// failure is visible in Azure Container Apps console logs.
#[cfg(target_arch = "wasm32")]
pub async fn report_client_error(source: &str, error: &str) {
    if source.contains("/api/client-error") || source.contains("/api/push/log-error") {
        return;
    }
    #[derive(Serialize)]
    struct ClientErrorPayload<'a> {
        source: &'a str,
        error: &'a str,
    }
    if let Ok(req) = gloo_net::http::Request::post("/api/client-error")
        .json(&ClientErrorPayload { source, error })
    {
        let _ = req.send().await;
    }
}

#[cfg(not(target_arch = "wasm32"))]
pub async fn report_client_error(_source: &str, _error: &str) {}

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
    let resp = match req.send().await {
        Ok(r) => r,
        Err(e) => {
            let msg = format!("Connection error: {e}");
            report_client_error(path, &msg).await;
            return Err(msg);
        }
    };
    if !resp.ok() {
        let body = resp.text().await.unwrap_or_default();
        let msg = format!("HTTP {}: {body}", resp.status());
        report_client_error(path, &msg).await;
        return Err(msg);
    }
    match resp.json::<T>().await {
        Ok(v) => Ok(v),
        Err(e) => {
            let msg = format!("Response parse error: {e}");
            report_client_error(path, &msg).await;
            Err(msg)
        }
    }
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
    let built = match req.json(body) {
        Ok(b) => b,
        Err(e) => {
            let msg = format!("Encode error: {e}");
            report_client_error(path, &msg).await;
            return Err(msg);
        }
    };
    let resp = match built.send().await {
        Ok(r) => r,
        Err(e) => {
            let msg = format!("Connection error: {e}");
            report_client_error(path, &msg).await;
            return Err(msg);
        }
    };
    if !resp.ok() {
        let err_body = resp.text().await.unwrap_or_default();
        let msg = format!("HTTP {}: {err_body}", resp.status());
        report_client_error(path, &msg).await;
        return Err(msg);
    }
    match resp.json::<T>().await {
        Ok(v) => Ok(v),
        Err(e) => {
            let msg = format!("Response parse error: {e}");
            report_client_error(path, &msg).await;
            Err(msg)
        }
    }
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
    let resp = match req.send().await {
        Ok(r) => r,
        Err(e) => {
            let msg = format!("Connection error: {e}");
            report_client_error(path, &msg).await;
            return Err(msg);
        }
    };
    if !resp.ok() {
        let err_body = resp.text().await.unwrap_or_default();
        let msg = format!("HTTP {}: {err_body}", resp.status());
        report_client_error(path, &msg).await;
        return Err(msg);
    }
    match resp.json::<T>().await {
        Ok(v) => Ok(v),
        Err(e) => {
            let msg = format!("Response parse error: {e}");
            report_client_error(path, &msg).await;
            Err(msg)
        }
    }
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
    let resp = match req.send().await {
        Ok(r) => r,
        Err(e) => {
            let msg = format!("Connection error: {e}");
            report_client_error(path, &msg).await;
            return Err(msg);
        }
    };
    if !resp.ok() {
        let err_body = resp.text().await.unwrap_or_default();
        let msg = format!("HTTP {}: {err_body}", resp.status());
        report_client_error(path, &msg).await;
        return Err(msg);
    }
    Ok(())
}

#[cfg(not(target_arch = "wasm32"))]
pub async fn delete_req(_path: &str, _token: Option<&str>) -> Result<(), String> {
    Err("SSR skip".to_owned())
}
