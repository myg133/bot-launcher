use agent_sidecar_contracts::PROTOCOL_VERSION;
use axum::Json;
use chrono::{DateTime, SecondsFormat, Utc};
use serde::de::DeserializeOwned;
use serde_json::{json, Value};
use std::path::PathBuf;
use uuid::Uuid;

use crate::errors::{db_error, AppError};
use crate::sessions_api::fetch_session;
use crate::state::AppState;
use crate::{permissions, platform, tools};

pub(crate) fn iso_now() -> String {
    Utc::now().to_rfc3339_opts(SecondsFormat::Millis, true)
}

pub(crate) fn iso_seconds(dt: DateTime<Utc>) -> String {
    dt.to_rfc3339_opts(SecondsFormat::Secs, true)
}

pub(crate) fn parse_iso_time(value: &str) -> Option<DateTime<Utc>> {
    DateTime::parse_from_rfc3339(value)
        .ok()
        .map(|dt| dt.with_timezone(&Utc))
}

pub(crate) fn new_id(prefix: &str) -> String {
    format!("{}_{}", prefix, Uuid::new_v4().simple())
}

pub(crate) fn parse_input<T: DeserializeOwned>(payload: Value, code: &str) -> Result<T, AppError> {
    serde_json::from_value(payload)
        .map_err(|e| AppError::bad_request(code, format!("参数格式错误: {e}")))
}

pub(crate) fn unique_error(error: sqlx::Error, code: &str, message: &str) -> AppError {
    if error.to_string().contains("UNIQUE constraint failed") {
        AppError::conflict(code, message)
    } else {
        db_error("write capability data", error)
    }
}

pub(crate) fn validate_permission_overrides(overrides: &Option<Value>) -> Result<(), AppError> {
    let Some(value) = overrides else {
        return Ok(());
    };
    let defs = tools::build_tools();
    let known: Vec<&str> = defs.iter().map(|d| d.name.as_str()).collect();
    permissions::validate_overrides(value, &known)
        .map_err(|message| AppError::bad_request("INVALID_PERMISSION_OVERRIDES", message))
}

pub(crate) async fn session_workdir_path(state: &AppState, session_id: &str) -> PathBuf {
    let workdir = fetch_session(&state.inner.pool, session_id)
        .await
        .ok()
        .flatten()
        .and_then(|session| session.workdir)
        .filter(|path| !path.trim().is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(|| {
            state
                .inner
                .cfg
                .data_dir
                .join("workspaces")
                .join(session_id)
        });
    let _ = tokio::fs::create_dir_all(&workdir).await;
    workdir
}

pub(crate) async fn health() -> Json<Value> {
    Json(json!({
        "ok": true,
        "service": "pibot-platformd",
        "protocolVersion": PROTOCOL_VERSION,
        "platform": platform::current().as_str(),
    }))
}

pub(crate) async fn list_tools() -> Json<Value> {
    let list: Vec<Value> = tools::build_tools()
        .into_iter()
        .map(|def| {
            json!({
                "name": def.name,
                "title": def.spec.title,
                "description": def.spec.description,
                "mutating": def.mutating,
                "inputSchema": def.spec.input_schema,
                "outputSchema": def.spec.output_schema,
            })
        })
        .collect();
    Json(json!({ "tools": list }))
}
