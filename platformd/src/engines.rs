use axum::extract::State;
use axum::http::StatusCode;
use axum::Json;
use serde_json::{json, Value};
use std::time::Duration;

use crate::errors::AppError;
use crate::state::AppState;

async fn sidecar_request(
    state: &AppState,
    method: reqwest::Method,
    path: &str,
    timeout: Duration,
) -> Result<Value, AppError> {
    let url = format!(
        "{}{}",
        state.inner.cfg.sidecar.url.trim_end_matches('/'),
        path
    );
    let mut request = state.inner.http.request(method, &url).timeout(timeout);
    if let Some(token) = state
        .inner
        .cfg
        .sidecar
        .token
        .as_deref()
        .filter(|token| !token.is_empty())
    {
        request = request.bearer_auth(token);
    }
    let response = request.send().await.map_err(|error| {
        AppError::new(
            StatusCode::BAD_GATEWAY,
            "SIDECAR_UNAVAILABLE",
            format!("连接本地 sidecar 失败: {error}"),
        )
    })?;
    let status = response.status();
    let text = response.text().await.unwrap_or_default();
    if !status.is_success() {
        let detail = serde_json::from_str::<Value>(&text)
            .ok()
            .and_then(|value| {
                value
                    .pointer("/error/message")
                    .and_then(Value::as_str)
                    .map(str::to_string)
            })
            .unwrap_or_else(|| text.chars().take(300).collect());
        return Err(AppError::new(
            StatusCode::BAD_GATEWAY,
            "SIDECAR_ENGINE_ERROR",
            format!("sidecar 返回 HTTP {}: {detail}", status.as_u16()),
        ));
    }
    serde_json::from_str(&text).map_err(|error| {
        AppError::new(
            StatusCode::BAD_GATEWAY,
            "SIDECAR_INVALID_RESPONSE",
            format!("解析 sidecar 响应失败: {error}"),
        )
    })
}

fn public_engines(value: &Value, key: &str) -> Vec<Value> {
    value
        .get(key)
        .and_then(Value::as_array)
        .map(|items| {
            items
                .iter()
                .filter(|item| item.get("name").and_then(Value::as_str) != Some("fake"))
                .cloned()
                .collect()
        })
        .unwrap_or_default()
}

pub(crate) async fn list_engines_handler(
    State(state): State<AppState>,
) -> Result<Json<Value>, AppError> {
    let value = sidecar_request(
        &state,
        reqwest::Method::GET,
        "/v1/capabilities",
        Duration::from_secs(8),
    )
    .await?;
    Ok(Json(json!({
        "engines": public_engines(&value, "engines"),
        "protocolVersions": value.get("protocolVersions").cloned().unwrap_or_else(|| json!([])),
        "limits": value.get("limits").cloned().unwrap_or(Value::Null),
        "deliveryModes": value.get("deliveryModes").cloned().unwrap_or_else(|| json!([])),
        "authRequired": value.get("authRequired").cloned().unwrap_or(json!(false)),
    })))
}

pub(crate) async fn refresh_engines_handler(
    State(state): State<AppState>,
) -> Result<Json<Value>, AppError> {
    let value = sidecar_request(
        &state,
        reqwest::Method::POST,
        "/v1/admin/engines/refresh",
        Duration::from_secs(20),
    )
    .await?;
    let engines = if value.get("items").is_some() {
        public_engines(&value, "items")
    } else {
        public_engines(&value, "engines")
    };
    Ok(Json(json!({ "engines": engines })))
}
