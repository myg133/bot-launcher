use axum::extract::State;
use axum::http::{header, HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};

use crate::errors::AppError;
use crate::state::AppState;

pub(crate) async fn api_auth_middleware(
    State(state): State<AppState>,
    request: axum::extract::Request,
    next: axum::middleware::Next,
) -> Response {
    if let Some(expected) = state
        .inner
        .cfg
        .api_token
        .as_deref()
        .filter(|token| !token.is_empty())
    {
        if request.uri().path().starts_with("/api/") {
            let provided = request
                .headers()
                .get(header::AUTHORIZATION)
                .and_then(|value| value.to_str().ok())
                .and_then(|value| value.strip_prefix("Bearer "))
                .unwrap_or("");
            if !constant_time_eq(provided.as_bytes(), expected.as_bytes()) {
                return AppError::new(
                    StatusCode::UNAUTHORIZED,
                    "UNAUTHORIZED",
                    "管理 API 需要有效的 Bearer token",
                )
                .into_response();
            }
        }
    }
    next.run(request).await
}

pub(crate) async fn check_callback_auth(state: &AppState, headers: &HeaderMap) -> Result<(), AppError> {
    let Some(expected) = state.inner.cfg.callback_token.as_deref() else {
        return Ok(());
    };
    if expected.is_empty() {
        return Ok(());
    }
    let supplied = headers
        .get(header::AUTHORIZATION)
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.strip_prefix("Bearer "));
    match supplied {
        Some(token) if constant_time_eq(token.as_bytes(), expected.as_bytes()) => Ok(()),
        _ => Err(AppError::new(
            StatusCode::UNAUTHORIZED,
            "UNAUTHORIZED",
            "回调认证失败",
        )),
    }
}

pub(crate) fn constant_time_eq(a: &[u8], b: &[u8]) -> bool {
    if a.len() != b.len() {
        return false;
    }
    let mut diff = 0u8;
    for (x, y) in a.iter().zip(b.iter()) {
        diff |= x ^ y;
    }
    diff == 0
}
