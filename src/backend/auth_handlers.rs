#[cfg(not(target_arch = "wasm32"))]
pub mod handlers {
    use crate::backend::auth::auth_service::{
        generate_jwt, generate_otp, send_otp_email, verify_otp,
    };
    use crate::backend::database::server_db::ItineraryDb;
    use crate::models::{LoginRequest, VerifyOtpRequest};
    use axum::{extract::State, http::StatusCode, response::IntoResponse, Json};
    use serde_json::json;
    use std::sync::Arc;

    pub async fn login_handler(
        State(db): State<Arc<dyn ItineraryDb>>,
        Json(payload): Json<LoginRequest>,
    ) -> impl IntoResponse {
        let email = payload.email.trim().to_lowercase();

        // Check whitelist
        match db.is_whitelisted(&email).await {
            Ok(Some(_role)) => {
                let code = generate_otp(&email);

                // Send email (asynchronously, ignoring errors for local dev)
                if let Err(e) = send_otp_email(&email, &code).await {
                    tracing::error!("Failed to send OTP email: {:?}", e);
                    // Continue, as stdout output works in local dev
                }

                (
                    StatusCode::OK,
                    Json(json!({ "message": "Access code sent" })),
                )
                    .into_response()
            }
            Ok(None) => (
                StatusCode::UNAUTHORIZED,
                Json(json!({ "error": "Email is not whitelisted" })),
            )
                .into_response(),
            Err(e) => {
                tracing::error!("Database check failed: {:?}", e);
                (
                    StatusCode::INTERNAL_SERVER_ERROR,
                    Json(json!({ "error": "Database error" })),
                )
                    .into_response()
            }
        }
    }

    pub async fn verify_handler(
        State(db): State<Arc<dyn ItineraryDb>>,
        Json(payload): Json<VerifyOtpRequest>,
    ) -> impl IntoResponse {
        let email = payload.email.trim().to_lowercase();

        if verify_otp(&email, &payload.code) {
            match db.is_whitelisted(&email).await {
                Ok(Some(role)) => match generate_jwt(&email, &role) {
                    Ok(token) => (
                        StatusCode::OK,
                        Json(json!({ "token": token, "email": email, "role": role })),
                    )
                        .into_response(),
                    Err(e) => {
                        tracing::error!("JWT generation error: {:?}", e);
                        (
                            StatusCode::INTERNAL_SERVER_ERROR,
                            Json(json!({ "error": "Token error" })),
                        )
                            .into_response()
                    }
                },
                _ => (
                    StatusCode::UNAUTHORIZED,
                    Json(json!({ "error": "Authorization expired" })),
                )
                    .into_response(),
            }
        } else {
            (
                StatusCode::UNAUTHORIZED,
                Json(json!({ "error": "Invalid or expired code" })),
            )
                .into_response()
        }
    }
}
