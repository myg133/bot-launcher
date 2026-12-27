use axum::extract::State;
use axum::http::StatusCode;
use axum::Json;
use serde_json::{json, Value};
use std::time::Duration;

use crate::errors::AppError;
use crate::state::AppState;

async fn sidecar_request_json(
    state: &AppState,
    method: reqwest::Method,
    path: &str,
    timeout: Duration,
    body: Option<Value>,
) -> Result<Value, AppError> {
    let url = format!(
        "{}{}",
        state.inner.cfg.sidecar.url.trim_end_matches('/'),
        path
    );
    let mut request = state.inner.http.request(method, &url).timeout(timeout);
    if let Some(body) = body {
        request = request.json(&body);
    }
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

async fn sidecar_request(
    state: &AppState,
    method: reqwest::Method,
    path: &str,
    timeout: Duration,
) -> Result<Value, AppError> {
    sidecar_request_json(state, method, path, timeout, None).await
}

pub(crate) async fn sync_sidecar_timeout_limit(state: &AppState, timeout_seconds: u32) {
    let timeout_seconds = timeout_seconds.clamp(5, 86_400);
    if let Err(error) = sidecar_request_json(
        state,
        reqwest::Method::PUT,
        "/v1/admin/limits",
        Duration::from_secs(5),
        Some(json!({ "timeoutSeconds": timeout_seconds })),
    )
    .await
    {
        eprintln!("同步 sidecar 运行超时上限失败: {}", error.message);
    }
}

fn version_failed(version: &str) -> bool {
    let lower = version.to_ascii_lowercase();
    lower.contains("未找到")
        || lower.contains("not found")
        || lower.contains("no such file or directory")
        || lower.contains("permission denied")
}

fn normalize_engine(mut engine: Value) -> Value {
    if engine.get("available").and_then(Value::as_bool) != Some(true) {
        return engine;
    }
    let Some(version) = engine
        .get("version")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|value| !value.is_empty())
    else {
        return engine;
    };
    if !version_failed(version) {
        return engine;
    }
    let reason = version.split_whitespace().collect::<Vec<_>>().join(" ");
    let reason: String = reason.chars().take(240).collect();
    engine["available"] = json!(false);
    engine["version"] = Value::Null;
    engine["unavailableReason"] = json!(format!("引擎检测失败: {reason}"));
    engine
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
                .map(normalize_engine)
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
#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn public_engines_hide_fake_and_mark_failed_versions_unavailable() {
        let payload = json!({
            "engines": [
                {"name": "fake", "available": true, "version": "test"},
                {"name": "pi", "available": true, "version": "0.50.1"},
                {
                    "name": "broken",
                    "available": true,
                    "version": "/tmp/wrapper: line 24: exec: pi: 未找到"
                }
            ]
        });
        let engines = public_engines(&payload, "engines");
        assert_eq!(engines.len(), 2);
        assert_eq!(engines[0]["name"], "pi");
        assert_eq!(engines[0]["available"], true);
        assert_eq!(engines[0]["version"], "0.50.1");
        assert_eq!(engines[1]["name"], "broken");
        assert_eq!(engines[1]["available"], false);
        assert!(engines[1]["version"].is_null());
        assert!(engines[1]["unavailableReason"]
            .as_str()
            .unwrap()
            .contains("未找到"));
    }
}
