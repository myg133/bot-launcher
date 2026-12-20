mod advanced;
mod a11y;
mod approvals;
mod background;
mod browser;
mod capabilities;
mod computer;
mod config;
mod cron;
mod cua;
mod handoff;
mod mcp;
mod memory_ext;
mod office;
mod permissions;
mod pet;
mod platform;
mod sandbox;
mod tools;
mod vision;
mod vision_models;
mod workspace;

use agent_sidecar_contracts::{
    Attachment, CallbackReceipt, Error, HeartbeatReceipt, HeartbeatReceiptCommand, HeartbeatEvent,
    RunRequest, Runtime, SchemaDocument, SettledEvent, StepAction, StepActionAction,
    StepCompletedEvent, StepCompletedEventStatus, StepSpec, StepSpecDisplay, StepSpecRetry,
    ToolCallEvent, ToolResultEvent, TurnEvent,
    HEARTBEAT_EVENT_KIND, PROTOCOL_VERSION, SETTLED_EVENT_KIND, STEP_COMPLETED_EVENT_KIND,
    TOOL_CALL_EVENT_KIND, TURN_EVENT_KIND,
};
use axum::body::Bytes;
use axum::extract::{Path, Query, State};
use axum::http::{header, HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use chrono::{DateTime, Duration as ChronoDuration, SecondsFormat, Utc};
use config::{ConfigFile, MutableSettings};
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use sqlx::sqlite::{
    SqliteConnectOptions, SqliteJournalMode, SqlitePool, SqlitePoolOptions,
};
use sqlx::Row;
use std::collections::HashMap;
use std::future::Future;
use std::path::PathBuf;
use std::pin::Pin;
use std::process::Stdio;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::{Mutex, RwLock};
use uuid::Uuid;

const KIND_TURN: &str = TURN_EVENT_KIND;
const KIND_STEP_COMPLETED: &str = STEP_COMPLETED_EVENT_KIND;
const KIND_TOOL_CALL: &str = TOOL_CALL_EVENT_KIND;
const KIND_HEARTBEAT: &str = HEARTBEAT_EVENT_KIND;
const KIND_SETTLED: &str = SETTLED_EVENT_KIND;

#[derive(Clone)]
pub(crate) struct AppState {
    pub(crate) inner: Arc<Inner>,
}

pub(crate) struct Inner {
    pub(crate) cfg: ConfigFile,
    pub(crate) settings: RwLock<MutableSettings>,
    pub(crate) pool: SqlitePool,
    pub(crate) http: reqwest::Client,
    pub(crate) callbacks_lock: Mutex<()>,
    pub(crate) post_lock: Mutex<()>,
    pub(crate) settings_write_lock: Mutex<()>,
    pub(crate) shutdown: AtomicBool,
    pub(crate) sidecar_child: Arc<Mutex<Option<tokio::process::Child>>>,
    pub(crate) browser: Arc<browser::BrowserManager>,
    pub(crate) background: Arc<background::BackgroundManager>,
    pub(crate) vision_models: Arc<vision_models::VisionModelManager>,
}

#[derive(Debug)]
pub(crate) struct AppError {
    pub(crate) status: StatusCode,
    pub(crate) code: String,
    pub(crate) message: String,
    pub(crate) details: Option<Value>,
}

impl AppError {
    pub(crate) fn new(status: StatusCode, code: impl Into<String>, message: impl Into<String>) -> Self {
        Self {
            status,
            code: code.into(),
            message: message.into(),
            details: None,
        }
    }

    pub(crate) fn with_details(mut self, details: Value) -> Self {
        self.details = Some(details);
        self
    }

    pub(crate) fn bad_request(code: &str, message: impl Into<String>) -> Self {
        Self::new(StatusCode::BAD_REQUEST, code, message)
    }

    pub(crate) fn not_found(code: &str, message: impl Into<String>) -> Self {
        Self::new(StatusCode::NOT_FOUND, code, message)
    }

    pub(crate) fn conflict(code: &str, message: impl Into<String>) -> Self {
        Self::new(StatusCode::CONFLICT, code, message)
    }

    pub(crate) fn internal() -> Self {
        Self::new(
            StatusCode::INTERNAL_SERVER_ERROR,
            "INTERNAL_ERROR",
            "本地平台内部错误",
        )
    }
}

impl IntoResponse for AppError {
    fn into_response(self) -> Response {
        let mut error = json!({
            "code": self.code,
            "message": self.message,
        });
        if let Some(details) = self.details {
            error["details"] = details;
        }
        (
            self.status,
            Json(json!({
                "error": error,
                "requestId": format!("req_{}", Uuid::new_v4().simple())
            })),
        )
            .into_response()
    }
}

pub(crate) fn db_error(context: &str, err: sqlx::Error) -> AppError {
    eprintln!("database error while {context}: {err}");
    AppError::internal()
}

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

#[derive(Clone, Debug)]
struct RunRow {
    run_id: String,
    attempt_id: String,
    session_id: String,
    status: String,
    instruction: String,
    step_json: String,
    provisional_text: String,
    thinking_text: String,
    output_json: Option<String>,
    error_json: Option<String>,
    usage_json: Option<String>,
    agent_session_id: Option<String>,
    lease_until: Option<String>,
    cancel_requested: bool,
    created_at: String,
    updated_at: String,
}

impl RunRow {
    fn step(&self) -> Result<StepSpec, AppError> {
        serde_json::from_str(&self.step_json)
            .map_err(|_| AppError::internal())
    }

    fn is_terminal(&self) -> bool {
        matches!(
            self.status.as_str(),
            "completed" | "failed" | "cancelled" | "suspended"
        )
    }
}

fn run_from_row(row: &sqlx::sqlite::SqliteRow) -> Result<RunRow, sqlx::Error> {
    let cancel_int: i64 = row.try_get("cancel_requested")?;
    Ok(RunRow {
        run_id: row.try_get("run_id")?,
        attempt_id: row.try_get("attempt_id")?,
        session_id: row.try_get("session_id")?,
        status: row.try_get("status")?,
        instruction: row.try_get("instruction")?,
        step_json: row.try_get("step_json")?,
        provisional_text: row.try_get("provisional_text")?,
        thinking_text: row.try_get("thinking_text").unwrap_or_default(),
        output_json: row.try_get("output_json")?,
        error_json: row.try_get("error_json")?,
        usage_json: row.try_get("usage_json")?,
        agent_session_id: row.try_get("agent_session_id")?,
        lease_until: row.try_get("lease_until")?,
        cancel_requested: cancel_int != 0,
        created_at: row.try_get("created_at")?,
        updated_at: row.try_get("updated_at")?,
    })
}

async fn fetch_run(pool: &SqlitePool, run_id: &str) -> Result<Option<RunRow>, sqlx::Error> {
    let row = sqlx::query(
        "SELECT run_id, attempt_id, session_id, status, instruction, step_json, \
         provisional_text, thinking_text, output_json, error_json, usage_json, agent_session_id, \
         lease_until, cancel_requested, created_at, updated_at \
         FROM runs WHERE run_id = ?",
    )
    .bind(run_id)
    .fetch_optional(pool)
    .await?;
    row.as_ref().map(run_from_row).transpose()
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct RunView {
    run_id: String,
    attempt_id: String,
    session_id: String,
    status: String,
    instruction: String,
    provisional_text: String,
    thinking_text: String,
    output: Option<Value>,
    error: Option<Value>,
    usage: Option<Value>,
    agent_session_id: Option<String>,
    lease_until: Option<String>,
    cancel_requested: bool,
    created_at: String,
    updated_at: String,
}

fn parse_json_column(value: Option<&String>) -> Option<Value> {
    value.and_then(|text| serde_json::from_str(text).ok())
}

fn run_view(row: &RunRow) -> RunView {
    RunView {
        run_id: row.run_id.clone(),
        attempt_id: row.attempt_id.clone(),
        session_id: row.session_id.clone(),
        status: row.status.clone(),
        instruction: row.instruction.clone(),
        provisional_text: row.provisional_text.clone(),
        thinking_text: row.thinking_text.clone(),
        output: parse_json_column(row.output_json.as_ref()),
        error: parse_json_column(row.error_json.as_ref()),
        usage: parse_json_column(row.usage_json.as_ref()),
        agent_session_id: row.agent_session_id.clone(),
        lease_until: row.lease_until.clone(),
        cancel_requested: row.cancel_requested,
        created_at: row.created_at.clone(),
        updated_at: row.updated_at.clone(),
    }
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct MessageView {
    id: String,
    role: String,
    text: String,
    thinking_text: String,
    run_id: Option<String>,
    events: Vec<Value>,
    created_at: String,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct SessionView {
    id: String,
    title: String,
    bot_id: Option<String>,
    group_id: Option<String>,
    kind: String,
    workdir: Option<String>,
    created_at: String,
    updated_at: String,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct SessionSummary {
    id: String,
    title: String,
    preview: Option<String>,
    active: bool,
    bot_id: Option<String>,
    group_id: Option<String>,
    kind: String,
    created_at: String,
    updated_at: String,
}

#[derive(Clone, Debug, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct TaskPolicy {
    #[serde(default)]
    max_steps: Option<u32>,
    #[serde(default)]
    max_budget_seconds: Option<u32>,
    #[serde(default)]
    max_cost_micros: Option<i64>,
    #[serde(default)]
    require_approval_steps: Vec<String>,
    #[serde(default)]
    approval_prompt: Option<String>,
}

impl TaskPolicy {
    fn normalized(mut self) -> Self {
        let mut steps: Vec<String> = Vec::new();
        for step in self.require_approval_steps.drain(..) {
            let trimmed = step.trim();
            if !trimmed.is_empty() && !steps.iter().any(|existing| existing == trimmed) {
                steps.push(trimmed.to_string());
            }
        }
        self.require_approval_steps = steps;
        self.approval_prompt = self
            .approval_prompt
            .map(|value| value.trim().to_string())
            .filter(|value| !value.is_empty());
        self
    }

    fn validate(&self) -> Result<(), AppError> {
        if let Some(max_steps) = self.max_steps {
            if !(1..=1000).contains(&max_steps) {
                return Err(AppError::bad_request(
                    "INVALID_TASK_POLICY",
                    "taskPolicy.maxSteps 需在 1–1000 之间",
                ));
            }
        }
        if let Some(max_budget_seconds) = self.max_budget_seconds {
            if !(5..=86_400).contains(&max_budget_seconds) {
                return Err(AppError::bad_request(
                    "INVALID_TASK_POLICY",
                    "taskPolicy.maxBudgetSeconds 需在 5–86400 之间",
                ));
            }
        }
        if let Some(max_cost_micros) = self.max_cost_micros {
            if !(0..=1_000_000_000_000).contains(&max_cost_micros) {
                return Err(AppError::bad_request(
                    "INVALID_TASK_POLICY",
                    "taskPolicy.maxCostMicros 需在 0–1000000000000 之间",
                ));
            }
        }
        if self.require_approval_steps.len() > 50 {
            return Err(AppError::bad_request(
                "INVALID_TASK_POLICY",
                "taskPolicy.requireApprovalSteps 不能超过 50 项",
            ));
        }
        for step_id in &self.require_approval_steps {
            if step_id.is_empty() || step_id.chars().count() > 80 {
                return Err(AppError::bad_request(
                    "INVALID_TASK_POLICY",
                    "taskPolicy.requireApprovalSteps 每项应为 1–80 个字符",
                ));
            }
        }
        if let Some(prompt) = &self.approval_prompt {
            if prompt.chars().count() > 500 {
                return Err(AppError::bad_request(
                    "INVALID_TASK_POLICY",
                    "taskPolicy.approvalPrompt 不能超过 500 个字符",
                ));
            }
        }
        Ok(())
    }

    fn requires_approval(&self, step_id: &str) -> bool {
        self.require_approval_steps
            .iter()
            .any(|candidate| candidate == step_id)
    }
}

async fn fetch_task_policy(
    pool: &SqlitePool,
    session_id: &str,
) -> Result<Option<TaskPolicy>, AppError> {
    let raw: Option<Option<String>> =
        sqlx::query_scalar("SELECT task_policy_json FROM sessions WHERE id = ?")
            .bind(session_id)
            .fetch_optional(pool)
            .await
            .map_err(|e| db_error("load task policy", e))?;
    let Some(Some(raw)) = raw else {
        return Ok(None);
    };
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Ok(None);
    }
    let policy: TaskPolicy = serde_json::from_str(trimmed).map_err(|error| {
        eprintln!("解析会话 taskPolicy 失败: {error}");
        AppError::internal()
    })?;
    Ok(Some(policy))
}

async fn session_workdir_path(state: &AppState, session_id: &str) -> PathBuf {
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

async fn health() -> Json<Value> {
    Json(json!({
        "ok": true,
        "service": "pibot-platformd",
        "protocolVersion": PROTOCOL_VERSION,
        "platform": platform::current().as_str(),
    }))
}

async fn get_settings(
    State(state): State<AppState>,
) -> Result<Json<Value>, AppError> {
    let settings = state.inner.settings.read().await.clone();
    let sandbox = settings.sandbox.clone();
    let defs = tools::build_tools();
    let available: Vec<Value> = defs
        .iter()
        .map(|def| {
            json!({
                "name": def.name,
                "title": def.spec.title,
                "description": def.spec.description,
                "mutating": def.mutating,
                "category": tools::tool_category(&def.name)
            })
        })
        .collect();
    let security_presets = permissions::preset_catalog(&defs);
    Ok(Json(json!({
        "settings": settings,
        "availableTools": available,
        "securityPresets": security_presets,
        "sidecarUrl": state.inner.cfg.sidecar.url,
        "callbackUrl": state.inner.cfg.callback_url,
        "dataDir": state.inner.cfg.data_dir,
        "sandbox": sandbox,
        "config": {
            "listen": state.inner.cfg.listen,
            "sidecar": {
                "url": state.inner.cfg.sidecar.url,
                "delivery": state.inner.cfg.sidecar.delivery,
                "spawn": state.inner.cfg.sidecar.spawn,
                "binary": state.inner.cfg.sidecar.binary,
                "configPath": state.inner.cfg.sidecar.config_path,
                "workRoot": state.inner.cfg.sidecar.work_root,
            },
            "background": state.inner.cfg.background,
            "callbackUrl": state.inner.cfg.callback_url,
            "dataDir": state.inner.cfg.data_dir,
            "apiAuthEnabled": state.inner.cfg.api_token.as_deref().map(|t| !t.is_empty()).unwrap_or(false),
            "callbackAuthEnabled": state.inner.cfg.callback_token.as_deref().map(|t| !t.is_empty()).unwrap_or(false),
        }
    })))
}

async fn put_settings(
    State(state): State<AppState>,
    Json(payload): Json<Value>,
) -> Result<Json<Value>, AppError> {
    let Some(object) = payload.as_object() else {
        return Err(AppError::bad_request(
            "INVALID_SETTINGS",
            "配置必须是 JSON 对象",
        ));
    };
    for section in ["runtime", "policy", "ui"] {
        if !object.contains_key(section) {
            return Err(AppError::bad_request(
                "INVALID_SETTINGS",
                format!("缺少配置段: {section}"),
            ));
        }
    }
    let previous_vision = state.inner.settings.read().await.vision.clone();
    let existing_vision = previous_vision.clone();
    let has_vision = object.contains_key("vision");
    let mut settings: MutableSettings = serde_json::from_value(payload)
        .map_err(|e| AppError::bad_request("INVALID_SETTINGS", format!("配置格式不正确: {e}")))?;
    if !has_vision {
        settings.vision = existing_vision;
    }
    let defs = tools::build_tools();
    let level = permissions::normalize_level(&settings.policy.security_preset);
    permissions::apply_preset(&mut settings.policy, &level, &defs)
        .map_err(|m| AppError::bad_request("INVALID_SETTINGS", m))?;
    let known: Vec<&str> = defs.iter().map(|d| d.name.as_str()).collect();
    settings
        .validate(&known)
        .map_err(|m| AppError::bad_request("INVALID_SETTINGS", m))?;
    vision_models::validate_models(&settings.vision.models)
        .map_err(|m| AppError::bad_request("INVALID_SETTINGS", m))?;
    let install_missing = settings.vision.enabled
        && settings.vision.auto_install
        && !previous_vision.enabled;
    let _guard = state.inner.settings_write_lock.lock().await;
    write_settings_db_and_memory(&state, &settings).await?;
    drop(_guard);
    vision_models::apply_vision_settings(&state, install_missing).await;
    Ok(Json(json!({ "settings": settings })))
}

async fn write_settings_db_and_memory(
    state: &AppState,
    settings: &MutableSettings,
) -> Result<(), AppError> {
    let value = serde_json::to_string(settings).map_err(|_| AppError::internal())?;
    let now = iso_now();
    sqlx::query(
        "INSERT INTO settings(key, value, updated_at) VALUES('settings', ?, ?) \
         ON CONFLICT(key) DO UPDATE SET value = excluded.value, updated_at = excluded.updated_at",
    )
    .bind(&value)
    .bind(&now)
    .execute(&state.inner.pool)
    .await
    .map_err(|e| db_error("save settings", e))?;
    *state.inner.settings.write().await = settings.clone();
    Ok(())
}

/// Apply a partial settings patch for the agent tool. Serializes writes with
/// HTTP PUT, validates against known tools, persists to SQLite/in-memory state,
/// and records a redacted audit diff (MutableSettings contains no secrets).
pub(crate) async fn apply_settings_patch(
    state: &AppState,
    patch: &config::SettingsPatch,
    reason: &str,
    actor: &str,
    session_id: Option<&str>,
    run_id: Option<&str>,
) -> Result<(MutableSettings, Vec<String>), AppError> {
    let _guard = state.inner.settings_write_lock.lock().await;
    let current = state.inner.settings.read().await.clone();
    let previous_vision = current.vision.clone();
    let mut next = patch
        .apply(current.clone())
        .map_err(|message| AppError::bad_request("INVALID_SETTINGS", message))?;
    let defs = tools::build_tools();
    let level = permissions::normalize_level(&next.policy.security_preset);
    permissions::apply_preset(&mut next.policy, &level, &defs)
        .map_err(|message| AppError::bad_request("INVALID_SETTINGS", message))?;
    let known: Vec<&str> = defs.iter().map(|d| d.name.as_str()).collect();
    next.validate(&known)
        .map_err(|message| AppError::bad_request("INVALID_SETTINGS", message))?;
    vision_models::validate_models(&next.vision.models)
        .map_err(|message| AppError::bad_request("INVALID_SETTINGS", message))?;
    let changed = config::changed_settings_paths(&current, &next);
    if changed.is_empty() {
        return Ok((current, changed));
    }
    write_settings_db_and_memory(state, &next).await?;
    let detail = json!({
        "reason": reason,
        "changed": &changed,
        "before": &current,
        "after": &next,
    });
    let _ = approvals::record_audit(
        &state.inner.pool,
        "settings",
        "updated",
        actor,
        session_id,
        run_id,
        Some("settings_update"),
        None,
        detail,
    )
    .await;
    drop(_guard);
    let install_missing = next.vision.enabled
        && next.vision.auto_install
        && !previous_vision.enabled;
    vision_models::apply_vision_settings(state, install_missing).await;
    Ok((next, changed))
}

async fn list_sessions(
    State(state): State<AppState>,
) -> Result<Json<Value>, AppError> {
    let rows = sqlx::query(
        "SELECT id, title, bot_id, group_id, kind, created_at, updated_at FROM sessions \
         ORDER BY updated_at DESC, rowid DESC",
    )
    .fetch_all(&state.inner.pool)
    .await
    .map_err(|e| db_error("list sessions", e))?;
    let mut sessions = Vec::with_capacity(rows.len());
    for row in rows {
        let id: String = row.try_get("id").map_err(|e| db_error("session id", e))?;
        let title: String = row.try_get("title").map_err(|e| db_error("session title", e))?;
        let bot_id: Option<String> = row.try_get("bot_id").map_err(|e| db_error("session bot", e))?;
        let group_id: Option<String> = row
            .try_get("group_id")
            .map_err(|e| db_error("session group", e))?;
        let kind: String = row
            .try_get("kind")
            .map_err(|e| db_error("session kind", e))?;
        let created_at: String = row
            .try_get("created_at")
            .map_err(|e| db_error("session created_at", e))?;
        let updated_at: String = row
            .try_get("updated_at")
            .map_err(|e| db_error("session updated_at", e))?;
        let preview: Option<String> = sqlx::query_scalar(
            "SELECT text FROM messages WHERE session_id = ? \
             ORDER BY created_at DESC, rowid DESC LIMIT 1",
        )
        .bind(&id)
        .fetch_optional(&state.inner.pool)
        .await
        .map_err(|e| db_error("session preview", e))?;
        let active: bool = sqlx::query_scalar(
            "SELECT EXISTS(SELECT 1 FROM runs WHERE session_id = ? \
             AND status IN ('dispatching','running'))",
        )
        .bind(&id)
        .fetch_one(&state.inner.pool)
        .await
        .map_err(|e| db_error("session active", e))?;
        sessions.push(SessionSummary {
            id,
            title,
            preview,
            active,
            bot_id,
            group_id,
            kind,
            created_at,
            updated_at,
        });
    }
    Ok(Json(json!({ "sessions": sessions })))
}

fn validate_permission_overrides(overrides: &Option<Value>) -> Result<(), AppError> {
    let Some(value) = overrides else {
        return Ok(());
    };
    let defs = tools::build_tools();
    let known: Vec<&str> = defs.iter().map(|d| d.name.as_str()).collect();
    permissions::validate_overrides(value, &known)
        .map_err(|message| AppError::bad_request("INVALID_PERMISSION_OVERRIDES", message))
}

async fn ensure_scope_exists(
    state: &AppState,
    bot_id: Option<&str>,
    group_id: Option<&str>,
) -> Result<(), AppError> {
    if let Some(group_id) = group_id.filter(|s| !s.is_empty()) {
        if capabilities::get_group(&state.inner.pool, group_id)
            .await
            .map_err(|e| db_error("check group", e))?
            .is_none()
        {
            return Err(AppError::not_found("GROUP_NOT_FOUND", "群聊不存在"));
        }
    }
    if let Some(bot_id) = bot_id.filter(|s| !s.is_empty()) {
        if capabilities::get_bot(&state.inner.pool, bot_id)
            .await
            .map_err(|e| db_error("check bot", e))?
            .is_none()
        {
            return Err(AppError::not_found("BOT_NOT_FOUND", "Bot 不存在"));
        }
    }
    Ok(())
}

async fn resolve_session_workdir(
    state: &AppState,
    raw: Option<String>,
    session_id: &str,
) -> Result<PathBuf, AppError> {
    let path = match raw.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
        Some(raw) => {
            let candidate = PathBuf::from(raw);
            if candidate.is_absolute() {
                candidate
            } else {
                state.inner.cfg.data_dir.join(candidate)
            }
        }
        None => state
            .inner
            .cfg
            .data_dir
            .join("workspaces")
            .join(session_id),
    };
    tokio::fs::create_dir_all(&path)
        .await
        .map_err(|e| {
            AppError::bad_request("INVALID_WORKDIR", format!("无法创建会话工作目录: {e}"))
        })?;
    Ok(path)
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct CreateSessionBody {
    #[serde(default)]
    title: Option<String>,
    #[serde(default)]
    bot_id: Option<String>,
    #[serde(default)]
    group_id: Option<String>,
    #[serde(default)]
    kind: Option<String>,
    #[serde(default)]
    workdir: Option<String>,
    #[serde(default)]
    workflow: Option<Vec<Value>>,
    #[serde(default)]
    task_policy: Option<TaskPolicy>,
}

async fn create_session(
    State(state): State<AppState>,
    Json(body): Json<CreateSessionBody>,
) -> Result<Response, AppError> {
    let title = body
        .title
        .map(|t| t.trim().to_string())
        .filter(|t| !t.is_empty())
        .unwrap_or_else(|| "新对话".to_string());
    if title.chars().count() > 120 {
        return Err(AppError::bad_request(
            "INVALID_TITLE",
            "会话标题不能超过 120 个字符",
        ));
    }
    let mut bot_id = body.bot_id.filter(|s| !s.trim().is_empty());
    let group_id = body.group_id.filter(|s| !s.trim().is_empty());
    let mut kind = body
        .kind
        .unwrap_or_else(|| if group_id.is_some() { "group".into() } else { "chat".into() });
    if kind == "group" && group_id.is_none() {
        return Err(AppError::bad_request("INVALID_KIND", "群聊会话需要 groupId"));
    }
    if group_id.is_none() && bot_id.is_none() {
        bot_id = Some("pi".into());
    }
    if group_id.is_some() {
        kind = "group".into();
    }
    ensure_scope_exists(&state, bot_id.as_deref(), group_id.as_deref()).await?;
    let id = new_id("sess");
    let workdir = resolve_session_workdir(&state, body.workdir, &id).await?;
    let workdir_text = workdir.to_string_lossy().to_string();
    let workflow_json = match body.workflow {
        Some(steps) if !steps.is_empty() => Some(
            serde_json::to_string(&steps)
                .map_err(|_| AppError::bad_request("INVALID_WORKFLOW", "workflow 无法序列化"))?,
        ),
        _ => None,
    };
    let task_policy_json = match body.task_policy {
        Some(policy) => {
            let policy = policy.normalized();
            policy.validate()?;
            Some(
                serde_json::to_string(&policy)
                    .map_err(|_| AppError::bad_request("INVALID_TASK_POLICY", "taskPolicy 无法序列化"))?,
            )
        }
        None => None,
    };
    let now = iso_now();
    sqlx::query(
        "INSERT INTO sessions(id, title, bot_id, group_id, kind, workdir, workflow_json, \
         task_policy_json, created_at, updated_at) VALUES(?, ?, ?, ?, ?, ?, ?, ?, ?, ?)",
    )
    .bind(&id)
    .bind(&title)
    .bind(&bot_id)
    .bind(&group_id)
    .bind(&kind)
    .bind(&workdir_text)
    .bind(&workflow_json)
    .bind(&task_policy_json)
    .bind(&now)
    .bind(&now)
    .execute(&state.inner.pool)
    .await
    .map_err(|e| db_error("create session", e))?;
    Ok((
        StatusCode::CREATED,
        Json(json!({
            "session": SessionView {
                id,
                title,
                bot_id,
                group_id,
                kind,
                workdir: Some(workdir_text),
                created_at: now.clone(),
                updated_at: now,
            }
        })),
    )
        .into_response())
}

pub(crate) async fn fetch_session(pool: &SqlitePool, id: &str) -> Result<Option<SessionView>, AppError> {
    let row = sqlx::query(
        "SELECT id, title, bot_id, group_id, kind, workdir, created_at, updated_at \
         FROM sessions WHERE id = ?",
    )
    .bind(id)
    .fetch_optional(pool)
    .await
    .map_err(|e| db_error("fetch session", e))?;
    let Some(row) = row else {
        return Ok(None);
    };
    Ok(Some(SessionView {
        id: row.try_get("id").map_err(|e| db_error("session id", e))?,
        title: row.try_get("title").map_err(|e| db_error("session title", e))?,
        bot_id: row.try_get("bot_id").map_err(|e| db_error("session bot", e))?,
        group_id: row.try_get("group_id").map_err(|e| db_error("session group", e))?,
        kind: row.try_get("kind").map_err(|e| db_error("session kind", e))?,
        workdir: row.try_get("workdir").map_err(|e| db_error("session workdir", e))?,
        created_at: row
            .try_get("created_at")
            .map_err(|e| db_error("session created_at", e))?,
        updated_at: row
            .try_get("updated_at")
            .map_err(|e| db_error("session updated_at", e))?,
    }))
}

async fn get_session(
    State(state): State<AppState>,
    Path(id): Path<String>,
) -> Result<Json<Value>, AppError> {
    let session = fetch_session(&state.inner.pool, &id)
        .await?
        .ok_or_else(|| AppError::not_found("SESSION_NOT_FOUND", "会话不存在"))?;
    let rows = sqlx::query(
        "SELECT m.id, m.role, m.text, m.run_id, m.created_at, \
         CASE WHEN m.role = 'assistant' THEN COALESCE(r.thinking_text, '') ELSE '' END AS thinking_text \
         FROM messages m LEFT JOIN runs r ON r.run_id = m.run_id \
         WHERE m.session_id = ? ORDER BY m.created_at ASC, m.rowid ASC",
    )
    .bind(&id)
    .fetch_all(&state.inner.pool)
    .await
    .map_err(|e| db_error("list messages", e))?;
    let event_rows = sqlx::query(
        "SELECT run_id, kind, status, tool_name, text, args_json, result_json, error_json, \
         created_at FROM run_events WHERE session_id = ? AND kind = 'tool' ORDER BY id ASC",
    )
    .bind(&id)
    .fetch_all(&state.inner.pool)
    .await
    .map_err(|e| db_error("list message tool events", e))?;
    let event_json = |row: &sqlx::sqlite::SqliteRow| -> Value {
        let parse = |column: &str| -> Option<Value> {
            row.try_get::<Option<String>, _>(column)
                .ok()
                .flatten()
                .and_then(|raw| serde_json::from_str::<Value>(&raw).ok())
        };
        json!({
            "kind": row.try_get::<String, _>("kind").unwrap_or_default(),
            "status": row.try_get::<String, _>("status").unwrap_or_default(),
            "toolName": row.try_get::<Option<String>, _>("tool_name").ok().flatten(),
            "text": row.try_get::<Option<String>, _>("text").ok().flatten(),
            "args": parse("args_json"),
            "result": parse("result_json"),
            "error": parse("error_json"),
            "createdAt": row.try_get::<String, _>("created_at").unwrap_or_default(),
        })
    };
    let mut tool_events_by_run: HashMap<String, Vec<Value>> = HashMap::new();
    for row in &event_rows {
        let run_id: String = row.try_get("run_id").unwrap_or_default();
        if run_id.is_empty() {
            continue;
        }
        tool_events_by_run
            .entry(run_id)
            .or_default()
            .push(event_json(row));
    }
    let mut messages = Vec::with_capacity(rows.len());
    for row in rows {
        let role: String = row.try_get("role").map_err(|e| db_error("message role", e))?;
        let run_id: Option<String> = row.try_get("run_id").map_err(|e| db_error("message run_id", e))?;
        let events = if role == "assistant" {
            run_id
                .as_ref()
                .and_then(|run_id| tool_events_by_run.get(run_id))
                .cloned()
                .unwrap_or_default()
        } else {
            Vec::new()
        };
        messages.push(MessageView {
            id: row.try_get("id").map_err(|e| db_error("message id", e))?,
            role,
            text: row.try_get("text").map_err(|e| db_error("message text", e))?,
            thinking_text: row.try_get("thinking_text").unwrap_or_default(),
            run_id,
            events,
            created_at: row
                .try_get("created_at")
                .map_err(|e| db_error("message created_at", e))?,
        });
    }
    let latest_run_row = sqlx::query(
        "SELECT * FROM runs WHERE session_id = ? ORDER BY created_at DESC, rowid DESC LIMIT 1",
    )
    .bind(&id)
    .fetch_optional(&state.inner.pool)
    .await
    .map_err(|e| db_error("latest run", e))?;
    let latest_run_view = latest_run_row
        .as_ref()
        .map(run_from_row)
        .transpose()
        .map_err(|e| db_error("parse latest run", e))?
        .map(|r| run_view(&r));
    let latest_run = match latest_run_view {
        Some(view) => {
            let mut rows = sqlx::query(
                "SELECT kind, status, tool_name, text, args_json, result_json, error_json, \
                 created_at FROM run_events WHERE run_id = ? ORDER BY id DESC LIMIT 100",
            )
            .bind(&view.run_id)
            .fetch_all(&state.inner.pool)
            .await
            .map_err(|e| db_error("list run events", e))?;
            rows.reverse();
            let events: Vec<Value> = rows.iter().map(&event_json).collect();
            let mut value = serde_json::to_value(&view).map_err(|_| AppError::internal())?;
            if let Some(object) = value.as_object_mut() {
                object.insert("events".into(), Value::Array(events));
                let control = crate::cua::control_state(&state.inner.pool, &view.run_id)
                    .await
                    .unwrap_or_default();
                object.insert("computerStopped".into(), json!(control.stopped));
                object.insert("computerPaused".into(), json!(control.paused));
                object.insert(
                    "computerForegroundMode".into(),
                    match control.foreground_mode {
                        Some(mode) => json!(mode),
                        None => Value::Null,
                    },
                );
                object.insert(
                    "computerActivityState".into(),
                    match control.activity_state {
                        Some(state) => json!(state),
                        None => Value::Null,
                    },
                );
                object.insert(
                    "computerActivityAt".into(),
                    match control.activity_at {
                        Some(at) => json!(at),
                        None => Value::Null,
                    },
                );
                object.insert(
                    "computerConfirmation".into(),
                    control.pending_confirmation.unwrap_or(Value::Null),
                );
                let user_question = crate::handoff::pending_question(&state.inner.pool, &view.run_id)
                    .await
                    .unwrap_or(None)
                    .unwrap_or(Value::Null);
                object.insert("userQuestion".into(), user_question);
            }
            Some(value)
        }
        None => None,
    };
    let computer_steps = crate::cua::session_steps(&state.inner.pool, &id, 30)
        .await
        .unwrap_or_default();
    let tasks = advanced::session_task_values(&state.inner.pool, &id)
        .await
        .map_err(|e| db_error("list session tasks", e))?;
    let plans = advanced::session_plan_values(&state.inner.pool, &id)
        .await
        .map_err(|e| db_error("list session plans", e))?;
    let session_meta = sqlx::query(
        "SELECT workflow_json, task_policy_json FROM sessions WHERE id = ?",
    )
    .bind(&id)
    .fetch_one(&state.inner.pool)
    .await
    .map_err(|e| db_error("load session workflow", e))?;
    let workflow_raw: Option<String> = session_meta.try_get("workflow_json").ok().flatten();
    let workflow = parse_workflow_json(workflow_raw.as_deref());
    let task_policy_raw: Option<String> = session_meta
        .try_get("task_policy_json")
        .ok()
        .flatten();
    let task_policy = task_policy_raw
        .as_deref()
        .and_then(|raw| serde_json::from_str::<TaskPolicy>(raw).ok());
    let workflow_graph =
        build_workflow_graph(&workflow, task_policy.as_ref(), latest_run_row.as_ref());
    Ok(Json(json!({
        "session": session,
        "messages": messages,
        "latestRun": latest_run,
        "computerSteps": computer_steps,
        "tasks": tasks,
        "plans": plans,
        "workflowGraph": workflow_graph,
    })))
}

fn build_workflow_graph(
    workflow: &[Value],
    task_policy: Option<&TaskPolicy>,
    latest_run: Option<&sqlx::sqlite::SqliteRow>,
) -> Option<Value> {
    if workflow.is_empty() {
        return None;
    }
    let mut run_status: Option<String> = None;
    let mut run_id: Option<String> = None;
    let mut run_workflow_len = 0usize;
    let mut outputs_count = 0usize;
    let mut step_index = 0usize;
    let mut step_attempt = 0i64;
    let mut has_pending_step = false;
    if let Some(row) = latest_run {
        let workflow_raw: Option<String> = row.try_get("workflow_json").ok().flatten();
        let run_workflow = parse_workflow_json(workflow_raw.as_deref());
        if !run_workflow.is_empty() {
            run_status = row.try_get::<String, _>("status").ok();
            run_id = row.try_get::<Option<String>, _>("run_id").ok().flatten();
            run_workflow_len = run_workflow.len();
            outputs_count = row
                .try_get::<Option<String>, _>("step_outputs_json")
                .ok()
                .flatten()
                .and_then(|raw| serde_json::from_str::<Vec<Value>>(&raw).ok())
                .map(|items| items.len())
                .unwrap_or(0);
            step_index = row
                .try_get::<i64, _>("step_index")
                .unwrap_or(0)
                .max(0) as usize;
            step_attempt = row.try_get::<i64, _>("step_attempt").unwrap_or(0);
            has_pending_step = row
                .try_get::<Option<String>, _>("pending_step_json")
                .ok()
                .flatten()
                .map(|raw| !raw.trim().is_empty())
                .unwrap_or(false);
        }
    }
    let completed_limit = outputs_count.min(run_workflow_len);
    let has_run_state = run_status.is_some();
    let mut nodes: Vec<Value> = Vec::with_capacity(workflow.len());
    let mut edges: Vec<Value> = Vec::new();
    let mut layers: Vec<Value> = Vec::with_capacity(workflow.len());
    for (index, def) in workflow.iter().enumerate() {
        let step_id = def
            .get("stepId")
            .or_else(|| def.get("step_id"))
            .and_then(Value::as_str)
            .filter(|value| !value.trim().is_empty())
            .map(str::to_string)
            .unwrap_or_else(|| format!("step{}", index + 1));
        let stage_id = def
            .get("stageId")
            .or_else(|| def.get("stage_id"))
            .and_then(Value::as_str)
            .filter(|value| !value.trim().is_empty())
            .map(str::to_string)
            .unwrap_or_else(|| "chat".to_string());
        let mut status = "pending";
        if let Some(run_state) = run_status.as_deref() {
            if index < completed_limit {
                status = "completed";
            } else if run_state == "completed" {
                if index < run_workflow_len {
                    status = "completed";
                }
            } else if run_state == "suspended" {
                let approval_index = if has_pending_step {
                    step_index + 1
                } else {
                    step_index
                };
                if index == approval_index {
                    status = "waiting_approval";
                } else if index < approval_index {
                    status = "completed";
                }
            } else if run_state == "failed" || run_state == "cancelled" {
                if index == step_index {
                    status = if run_state == "cancelled" {
                        "cancelled"
                    } else {
                        "failed"
                    };
                } else if index < step_index {
                    status = "completed";
                }
            } else if run_state == "running"
                || run_state == "dispatching"
                || run_state == "waking"
            {
                if index == step_index {
                    status = if run_state == "dispatching" {
                        "dispatching"
                    } else {
                        "running"
                    };
                } else if index < step_index {
                    status = "completed";
                }
            }
        }
        let approval_required = task_policy
            .map(|policy| policy.requires_approval(&step_id))
            .unwrap_or(false);
        let instruction_preview: String = def
            .get("instruction")
            .and_then(Value::as_str)
            .unwrap_or("")
            .chars()
            .take(120)
            .collect();
        let node_id = format!("wf-step-{index}");
        let attempt_value = if has_run_state && index == step_index {
            Some(step_attempt + 1)
        } else {
            None
        };
        nodes.push(json!({
            "id": node_id,
            "stepId": step_id,
            "stageId": stage_id,
            "title": step_id,
            "status": status,
            "layer": index,
            "approvalRequired": approval_required,
            "instructionPreview": instruction_preview,
            "attempt": attempt_value,
        }));
        layers.push(json!([format!("wf-step-{index}")]));
        if index > 0 {
            edges.push(json!({
                "from": format!("wf-step-{}", index - 1),
                "to": format!("wf-step-{index}"),
            }));
        }
    }
    Some(json!({
        "nodes": nodes,
        "edges": edges,
        "layers": layers,
        "hasCycle": false,
        "hasMissingDependencies": false,
        "runId": run_id,
        "stepIndex": if has_run_state { Some(step_index) } else { None },
    }))
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct RenameSessionBody {
    #[serde(default)]
    title: Option<String>,
    #[serde(default)]
    bot_id: Option<String>,
    #[serde(default)]
    group_id: Option<String>,
    #[serde(default)]
    kind: Option<String>,
    #[serde(default)]
    workdir: Option<String>,
}

async fn rename_session(
    State(state): State<AppState>,
    Path(id): Path<String>,
    Json(body): Json<RenameSessionBody>,
) -> Result<Json<Value>, AppError> {
    let Some(mut session) = fetch_session(&state.inner.pool, &id).await? else {
        return Err(AppError::not_found("SESSION_NOT_FOUND", "会话不存在"));
    };
    if let Some(raw_title) = &body.title {
        let title = raw_title.trim().to_string();
        if title.is_empty() || title.chars().count() > 120 {
            return Err(AppError::bad_request(
                "INVALID_TITLE",
                "会话标题应为 1–120 个字符",
            ));
        }
        session.title = title;
    }
    if body.title.is_none()
        && body.bot_id.is_none()
        && body.group_id.is_none()
        && body.kind.is_none()
        && body.workdir.is_none()
    {
        return Err(AppError::bad_request("EMPTY_UPDATE", "没有需要更新的字段"));
    }
    if let Some(bot_id) = &body.bot_id {
        session.bot_id = if bot_id.trim().is_empty() {
            None
        } else {
            Some(bot_id.trim().to_string())
        };
    }
    if let Some(group_id) = &body.group_id {
        session.group_id = if group_id.trim().is_empty() {
            None
        } else {
            Some(group_id.trim().to_string())
        };
    }
    if let Some(kind) = &body.kind {
        session.kind = kind.clone();
    }
    if session.group_id.is_some() {
        session.kind = "group".into();
    } else if session.bot_id.is_none() {
        session.bot_id = Some("pi".into());
        if session.kind == "group" {
            session.kind = "chat".into();
        }
    }
    if let Some(workdir) = &body.workdir {
        let path = resolve_session_workdir(&state, Some(workdir.clone()), &id).await?;
        session.workdir = Some(path.to_string_lossy().to_string());
    }
    ensure_scope_exists(
        &state,
        session.bot_id.as_deref(),
        session.group_id.as_deref(),
    )
    .await?;
    let now = iso_now();
    sqlx::query(
        "UPDATE sessions SET title = ?, bot_id = ?, group_id = ?, kind = ?, workdir = ?, \
         updated_at = ? WHERE id = ?",
    )
    .bind(&session.title)
    .bind(&session.bot_id)
    .bind(&session.group_id)
    .bind(&session.kind)
    .bind(&session.workdir)
    .bind(&now)
    .bind(&id)
    .execute(&state.inner.pool)
    .await
    .map_err(|e| db_error("update session", e))?;
    session.updated_at = now;
    Ok(Json(json!({ "session": session })))
}

async fn delete_session(
    State(state): State<AppState>,
    Path(id): Path<String>,
) -> Result<Json<Value>, AppError> {
    let Some(session) = fetch_session(&state.inner.pool, &id).await? else {
        return Err(AppError::not_found("SESSION_NOT_FOUND", "会话不存在"));
    };
    let active: bool = sqlx::query_scalar(
        "SELECT EXISTS(SELECT 1 FROM runs WHERE session_id = ?1 \
         AND status IN ('dispatching','running'))",
    )
    .bind(&id)
    .fetch_one(&state.inner.pool)
    .await
    .map_err(|e| db_error("check active session runs", e))?;
    if active {
        return Err(AppError::conflict(
            "SESSION_BUSY",
            "当前会话仍有运行中的请求，请先取消或等待完成",
        ));
    }
    let running_tasks: Vec<String> = sqlx::query_scalar(
        "SELECT id FROM background_tasks WHERE session_id = ?1 \
         AND status IN ('starting','running')",
    )
    .bind(&id)
    .fetch_all(&state.inner.pool)
    .await
    .map_err(|e| db_error("list session background tasks", e))?;
    for task_id in running_tasks {
        let _ = state.inner.background.kill(&task_id).await;
    }

    let mut tx = state
        .inner
        .pool
        .begin()
        .await
        .map_err(|e| db_error("begin delete session", e))?;
    let statements = [
        "DELETE FROM group_tasks WHERE session_id = ?1 OR plan_id IN (SELECT id FROM group_plans WHERE session_id = ?1)",
        "DELETE FROM group_plans WHERE session_id = ?1",
        "DELETE FROM tasks WHERE session_id = ?1 OR parent_session_id = ?1",
        "DELETE FROM bot_messages WHERE session_id = ?1 OR parent_session_id = ?1",
        "DELETE FROM todos WHERE session_id = ?1",
        "DELETE FROM memory_proposals WHERE session_id = ?1",
        "DELETE FROM media_jobs WHERE session_id = ?1",
        "DELETE FROM acp_sessions WHERE session_id = ?1",
        "DELETE FROM routine_runs WHERE session_id = ?1",
        "UPDATE channels SET session_id = NULL WHERE session_id = ?1",
        "UPDATE routines SET session_id = NULL WHERE session_id = ?1",
        "UPDATE auto_checks SET session_id = NULL WHERE session_id = ?1",
        "DELETE FROM work_locations WHERE session_id = ?1",
        "DELETE FROM folder_locks WHERE session_id = ?1",
        "DELETE FROM background_tasks WHERE session_id = ?1",
        "DELETE FROM approvals WHERE session_id = ?1",
        "DELETE FROM usage_records WHERE session_id = ?1",
        "DELETE FROM attachments WHERE session_id = ?1",
        "DELETE FROM run_events WHERE session_id = ?1",
        "DELETE FROM runs WHERE session_id = ?1",
        "DELETE FROM messages WHERE session_id = ?1",
        "DELETE FROM tool_grants WHERE scope = 'session' AND scope_id = ?1",
        "DELETE FROM sessions WHERE id = ?1",
    ];
    for statement in statements {
        sqlx::query(statement)
            .bind(&id)
            .execute(&mut *tx)
            .await
            .map_err(|e| db_error("delete session data", e))?;
    }
    tx.commit()
        .await
        .map_err(|e| db_error("commit delete session", e))?;

    let default_workdir = state.inner.cfg.data_dir.join("workspaces").join(&id);
    if session
        .workdir
        .as_ref()
        .map(PathBuf::from)
        .as_deref()
        == Some(default_workdir.as_path())
    {
        let _ = tokio::fs::remove_dir_all(&default_workdir).await;
    }
    Ok(Json(json!({ "ok": true, "deleted": id })))
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct SendMessageBody {
    text: String,
    #[serde(default, alias = "attachment_ids")]
    attachment_ids: Vec<String>,
}

async fn resolve_message_attachments(
    pool: &SqlitePool,
    session_id: &str,
    ids: &[String],
) -> Result<Vec<Attachment>, AppError> {
    if ids.len() > 16 {
        return Err(AppError::bad_request(
            "INVALID_ATTACHMENT",
            "单条消息最多附带 16 个附件",
        ));
    }
    let mut attachments = Vec::with_capacity(ids.len());
    for raw_id in ids {
        let id = raw_id.trim();
        if id.is_empty() {
            return Err(AppError::bad_request(
                "INVALID_ATTACHMENT",
                "attachmentIds 不能包含空值",
            ));
        }
        let row = sqlx::query(
            "SELECT name, mime, path FROM attachments WHERE id = ? AND session_id = ?",
        )
        .bind(id)
        .bind(session_id)
        .fetch_optional(pool)
        .await
        .map_err(|e| db_error("load message attachment", e))?
        .ok_or_else(|| {
            AppError::not_found(
                "ATTACHMENT_NOT_FOUND",
                format!("会话附件不存在或不属于当前会话: {id}"),
            )
        })?;
        let name: String = row.try_get("name").unwrap_or_else(|_| "attachment.bin".into());
        let mime: String = row
            .try_get("mime")
            .unwrap_or_else(|_| "application/octet-stream".into());
        let path: String = row.try_get("path").unwrap_or_default();
        let metadata = tokio::fs::metadata(&path)
            .await
            .map_err(|_| AppError::not_found("ATTACHMENT_NOT_FOUND", "附件文件已不存在"))?;
        if !metadata.is_file() {
            return Err(AppError::bad_request(
                "INVALID_ATTACHMENT",
                "附件路径不是文件",
            ));
        }
        if metadata.len() > 32 * 1024 * 1024 {
            return Err(AppError::bad_request(
                "ATTACHMENT_TOO_LARGE",
                "单个附件不能超过 32MB",
            ));
        }
        attachments.push(Attachment {
            name,
            mime_type: if mime.trim().is_empty() {
                "application/octet-stream".into()
            } else {
                mime
            },
            data_base64: None,
            path: Some(path),
        });
    }
    Ok(attachments)
}

async fn post_message(
    State(state): State<AppState>,
    Path(session_id): Path<String>,
    Json(body): Json<SendMessageBody>,
) -> Result<Response, AppError> {
    let text = body.text.trim().to_string();
    if text.is_empty() {
        return Err(AppError::bad_request("EMPTY_MESSAGE", "消息不能为空"));
    }
    if text.chars().count() > 32_000 {
        return Err(AppError::bad_request(
            "MESSAGE_TOO_LONG",
            "单条消息不能超过 32000 个字符",
        ));
    }
    let attachments =
        resolve_message_attachments(&state.inner.pool, &session_id, &body.attachment_ids).await?;
    let started =
        start_run_for_session_with_attachments(&state, &session_id, &text, attachments).await?;
    Ok((StatusCode::ACCEPTED, Json(started)).into_response())
}

fn default_chat_output_schema() -> SchemaDocument {
    json!({
        "type": "object",
        "minProperties": 1,
        "properties": {
            "text": {
                "type": "string",
                "description": "给用户的最终中文答复"
            },
            "summary": {
                "type": "string",
                "description": "兼容摘要字段；没有 text 时作为答复显示"
            },
            "toolResult": {
                "description": "工具回路测试时可以附带工具结果"
            }
        },
        "additionalProperties": false
    })
}

fn parse_workflow_json(value: Option<&str>) -> Vec<Value> {
    value
        .and_then(|text| serde_json::from_str::<Vec<Value>>(text).ok())
        .unwrap_or_default()
}

fn build_workflow_step(
    def: &Value,
    step_run_id: String,
    available_tools: &[agent_sidecar_contracts::ToolSpec],
    fallback_instruction: &str,
    previous_output: Option<&Value>,
) -> Result<StepSpec, AppError> {
    let Some(obj) = def.as_object() else {
        return Err(AppError::bad_request(
            "INVALID_WORKFLOW",
            "workflow 步骤必须是 JSON 对象",
        ));
    };
    let step_id = obj
        .get("stepId")
        .or_else(|| obj.get("step_id"))
        .and_then(Value::as_str)
        .filter(|s| !s.trim().is_empty())
        .unwrap_or("chat")
        .to_string();
    let stage_id = obj
        .get("stageId")
        .or_else(|| obj.get("stage_id"))
        .and_then(Value::as_str)
        .filter(|s| !s.trim().is_empty())
        .unwrap_or("chat")
        .to_string();
    let raw_instruction = obj
        .get("instruction")
        .and_then(Value::as_str)
        .filter(|s| !s.trim().is_empty())
        .unwrap_or(fallback_instruction);
    let instruction = match previous_output {
        Some(prev) => raw_instruction.replace(
            "{{previousOutput}}",
            &serde_json::to_string(prev).unwrap_or_else(|_| "null".into()),
        ),
        None => raw_instruction.to_string(),
    };
    let input = match previous_output {
        Some(prev) => match obj.get("input") {
            Some(Value::Object(map)) => {
                let mut merged = map.clone();
                merged.insert("previousOutput".into(), prev.clone());
                Some(Value::Object(merged))
            }
            Some(other) => Some(json!({ "value": other, "previousOutput": prev })),
            None => Some(json!({ "previousOutput": prev })),
        },
        None => obj.get("input").cloned(),
    };
    let tools: Vec<agent_sidecar_contracts::ToolSpec> =
        if let Some(names) = obj.get("tools").and_then(Value::as_array) {
            let wanted: Vec<&str> = names.iter().filter_map(Value::as_str).collect();
            available_tools
                .iter()
                .filter(|tool| wanted.contains(&tool.name.as_str()))
                .cloned()
                .collect()
        } else {
            available_tools.to_vec()
        };
    let output_schema: SchemaDocument = obj
        .get("outputSchema")
        .or_else(|| obj.get("output_schema"))
        .cloned()
        .unwrap_or_else(default_chat_output_schema);
    let display = match obj.get("display").and_then(Value::as_str) {
        Some("none") => None,
        _ => Some(StepSpecDisplay::Provisional),
    };
    let retry = match obj.get("retry") {
        Some(value) if !value.is_null() => Some(
            serde_json::from_value::<StepSpecRetry>(value.clone())
                .map_err(|e| AppError::bad_request("INVALID_WORKFLOW", format!("retry 格式错误: {e}")))?,
        ),
        _ => None,
    };
    Ok(StepSpec {
        stage_id,
        step_id,
        step_run_id,
        instruction,
        input,
        input_schema: None,
        tools,
        output_schema,
        display,
        attachments: None,
        local_tools: None,
        retry,
    })
}

fn effective_tool_mode(
    settings: &MutableSettings,
    overrides: &Value,
    tool_name: &str,
    category: &str,
) -> String {
    if let Some(mode) = overrides
        .get(tool_name)
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
    {
        return mode.to_string();
    }
    if let Some(mode) = overrides
        .get(category)
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
    {
        return mode.to_string();
    }
    settings
        .policy
        .category_permissions
        .get(category)
        .cloned()
        .unwrap_or_default()
}

/// Returns `(mode, from_explicit_override)` for an MCP tool.
/// explicit layers: bot/group tool/category overrides and categoryPermissions.
/// fallback: global policy.mcpPermission (missing/empty -> never).
fn effective_mcp_mode(
    settings: &MutableSettings,
    overrides: &Value,
    tool_name: &str,
) -> (String, bool) {
    let tool_override = overrides
        .get(tool_name)
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty());
    if let Some(mode) = tool_override {
        return (mode.to_string(), true);
    }
    let category_override = overrides
        .get("connector")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty());
    if let Some(mode) = category_override {
        return (mode.to_string(), true);
    }
    if let Some(mode) = settings
        .policy
        .category_permissions
        .get("connector")
        .filter(|s| !s.is_empty())
    {
        return (mode.clone(), true);
    }
    let mode = settings.policy.mcp_permission.trim();
    if mode.is_empty() {
        ("never".to_string(), false)
    } else {
        (mode.to_string(), false)
    }
}

fn url_host(raw: &str) -> Option<String> {
    reqwest::Url::parse(raw)
        .ok()
        .and_then(|url| url.host_str().map(|host| host.to_ascii_lowercase()))
}

fn domain_allowed(host: &str, allowed: &[String]) -> bool {
    if allowed.is_empty() {
        return true;
    }
    let host = host.to_ascii_lowercase();
    allowed.iter().any(|entry| {
        let entry = entry.trim().to_ascii_lowercase();
        if entry.is_empty() {
            return false;
        }
        if let Some(suffix) = entry.strip_prefix("*.") {
            host == suffix || host.ends_with(&format!(".{suffix}"))
        } else if let Some(suffix) = entry.strip_prefix('.') {
            host == suffix || host.ends_with(&format!(".{suffix}"))
        } else {
            host == entry || host.ends_with(&format!(".{entry}"))
        }
    })
}

fn danger_reason_for_tool(
    tool_name: &str,
    args: &Value,
    sandbox: &config::SandboxConfig,
) -> Result<Option<&'static str>, AppError> {
    if tool_name == "settings_update" && config::settings_update_requires_fresh_approval(args) {
        return Ok(Some("sensitive_settings_change"));
    }
    if matches!(
        tool_name,
        "web_fetch" | "browser_open" | "browser_navigate" | "browser_request"
    ) {
        if let Some(url) = args.get("url").and_then(Value::as_str) {
            if let Some(host) = url_host(url) {
                if !domain_allowed(&host, &sandbox.allowed_domains) {
                    return Err(AppError::bad_request(
                        "DOMAIN_NOT_ALLOWED",
                        format!("域名不在 sandbox.allowedDomains 白名单内: {host}"),
                    ));
                }
            }
        }
    }
    if matches!(tool_name, "run_command" | "background_command") {
        if let Some(command) = args.get("command").and_then(Value::as_str) {
            let lower = command.to_ascii_lowercase();
            let danger_patterns = [
                "rm -rf",
                "rm -fr",
                "sudo ",
                "mkfs",
                "dd if=",
                "shutdown",
                "reboot",
                "chmod -r 777",
                "curl | sh",
                "curl|sh",
                "wget | sh",
                "wget|sh",
                "systemctl",
                "pkill",
                "kill -9",
                "> /dev/",
                ":(){",
                ":(){ :|:& };:",
            ];
            if danger_patterns.iter().any(|pattern| lower.contains(pattern)) {
                return Ok(Some("dangerous_command"));
            }
        }
    }
    Ok(None)
}

pub(crate) fn start_run_for_session<'a>(
    state: &'a AppState,
    session_id: &'a str,
    text: &'a str,
) -> Pin<Box<dyn Future<Output = Result<Value, AppError>> + Send + 'a>> {
    start_run_for_session_with_attachments(state, session_id, text, Vec::new())
}

pub(crate) fn start_run_for_session_with_attachments<'a>(
    state: &'a AppState,
    session_id: &'a str,
    text: &'a str,
    message_attachments: Vec<Attachment>,
) -> Pin<Box<dyn Future<Output = Result<Value, AppError>> + Send + 'a>> {
    Box::pin(async move {
    let _post_guard = state.inner.post_lock.lock().await;
    let session = fetch_session(&state.inner.pool, session_id)
        .await?
        .ok_or_else(|| AppError::not_found("SESSION_NOT_FOUND", "会话不存在"))?;
    if let Some(active_id) = sqlx::query_scalar::<_, String>(
        "SELECT run_id FROM runs WHERE session_id = ? \
         AND status IN ('dispatching','running') LIMIT 1",
    )
    .bind(session_id)
    .fetch_optional(&state.inner.pool)
    .await
    .map_err(|e| db_error("check active run", e))?
    {
        return Err(AppError::conflict(
            "SESSION_BUSY",
            format!("当前会话仍在运行（{active_id}），请等待完成或先取消"),
        )
        .with_details(json!({ "runId": active_id })));
    }
    let previous_agent_session: Option<String> = sqlx::query_scalar(
        "SELECT agent_session_id FROM runs WHERE session_id = ? \
         AND agent_session_id IS NOT NULL ORDER BY created_at DESC, rowid DESC LIMIT 1",
    )
    .bind(session_id)
    .fetch_optional(&state.inner.pool)
    .await
    .map_err(|e| db_error("previous agent session", e))?;

    let settings = state.inner.settings.read().await.clone();
    let task_policy = fetch_task_policy(&state.inner.pool, session_id).await?;
    if let Some(workdir) = session
        .workdir
        .as_deref()
        .filter(|path| !path.trim().is_empty())
    {
        let _ = advanced::sync_project_memories_from_file(&state.inner.pool, workdir).await;
    }
    let task_cost_limit = task_policy
        .as_ref()
        .and_then(|policy| policy.max_cost_micros);
    if settings.runtime.max_cost_micros.is_some() || task_cost_limit.is_some() {
        let spent = advanced::session_cost_micros(&state.inner.pool, session_id)
            .await
            .map_err(|e| db_error("check session cost", e))?;
        if let Some(limit) = settings.runtime.max_cost_micros {
            if spent >= limit as i64 {
                return Err(AppError::bad_request(
                    "BUDGET_EXCEEDED",
                    format!("会话累计费用 {spent} 微单位已达到预算上限 {limit}"),
                )
                .with_details(json!({"spentMicros": spent, "limitMicros": limit, "source": "settings"})));
            }
        }
        if let Some(limit) = task_cost_limit {
            if spent >= limit {
                return Err(AppError::bad_request(
                    "BUDGET_EXCEEDED",
                    format!("会话累计费用 {spent} 微单位已达到任务预算上限 {limit}"),
                )
                .with_details(json!({"spentMicros": spent, "limitMicros": limit, "source": "taskPolicy"})));
            }
        }
    }
    let effective_budget_seconds = task_policy
        .as_ref()
        .and_then(|policy| policy.max_budget_seconds)
        .map(|max| max.min(settings.runtime.budget_seconds))
        .unwrap_or(settings.runtime.budget_seconds);
    let task_deadline_dt = task_policy
        .as_ref()
        .and_then(|policy| policy.max_budget_seconds)
        .map(|max| Utc::now() + ChronoDuration::seconds(max as i64));
    let task_deadline_at_text = task_deadline_dt.map(iso_seconds);
    let prompt_session = capabilities::PromptSession {
        id: session.id.clone(),
        title: session.title.clone(),
        bot_id: session.bot_id.clone(),
        group_id: session.group_id.clone(),
        kind: session.kind.clone(),
        workdir: session.workdir.clone(),
    };
    let prompt = capabilities::build_prompt(
        &state.inner.pool,
        &prompt_session,
        text,
        &state.inner.cfg.data_dir,
    )
    .await
    .map_err(|e| db_error("build prompt", e))?;
    let overrides = prompt.permission_overrides.clone();
    let workflow_raw: Option<String> =
        sqlx::query_scalar("SELECT workflow_json FROM sessions WHERE id = ?")
            .bind(session_id)
            .fetch_optional(&state.inner.pool)
            .await
            .map_err(|e| db_error("load session workflow", e))?
            .flatten();
    let workflow = parse_workflow_json(workflow_raw.as_deref());
    let defs = tools::build_tools();
    let selected_defs: Vec<&tools::ToolDef> = defs
        .iter()
        .filter(|d| {
            let category = tools::tool_category(&d.name);
            let mode = effective_tool_mode(&settings, &overrides, &d.name, category);
            mode != "never"
                && (mode == "always"
                    || mode == "ask"
                    || settings.policy.allowed_tools.contains(&d.name))
        })
        .collect();
    let mut step_tools: Vec<agent_sidecar_contracts::ToolSpec> =
        selected_defs.iter().map(|d| d.spec.clone()).collect();
    for spec in mcp::discover_tool_specs(&state.inner.pool).await {
        let (mode, _) = effective_mcp_mode(&settings, &overrides, &spec.name);
        if mode != "never" {
            step_tools.push(spec);
        }
    }
    let run_id = new_id("run");
    let attempt_id = new_id("att");
    let step_run_id = new_id("step");
    let message_id = new_id("msg");
    let trace_id = new_id("trace");
    let now = iso_now();

    let instruction = prompt.instruction.clone();
    if !workflow.is_empty() {
        if let Err(error) =
            workspace::init_workflow_plan(&prompt.workdir, session_id, &run_id, &workflow).await
        {
            eprintln!("初始化工作区计划失败: {error}");
        }
    }
    let step = match workflow.first() {
        Some(first) => {
            let mut built = build_workflow_step(
                first,
                step_run_id.clone(),
                &step_tools,
                &instruction,
                None,
            )?;
            let context = workspace::stage_context_for_step(&prompt.workdir, &run_id, 0).await;
            if !context.is_empty() {
                built.instruction = format!("{}\n\n{}", built.instruction.trim_end(), context);
            }
            if !message_attachments.is_empty() {
                built.attachments = Some(message_attachments.clone());
            }
            built
        }
        None => StepSpec {
            stage_id: "chat".into(),
            step_id: "chat".into(),
            step_run_id: step_run_id.clone(),
            instruction: instruction.clone(),
            input: Some(json!({ "message": text, "sessionId": session_id })),
            input_schema: None,
            tools: step_tools,
            output_schema: default_chat_output_schema(),
            display: Some(StepSpecDisplay::Provisional),
            attachments: if message_attachments.is_empty() {
                None
            } else {
                Some(message_attachments.clone())
            },
            local_tools: None,
            retry: None,
        },
    };
    let initial_step_id = step.step_id.clone();
    let needs_initial_approval = !workflow.is_empty()
        && task_policy
            .as_ref()
            .map(|policy| policy.requires_approval(&initial_step_id))
            .unwrap_or(false);
    let initial_step_executions: i64 = if needs_initial_approval { 0 } else { 1 };
    let step_json = serde_json::to_string(&step).map_err(|_| AppError::internal())?;
    let workflow_json = if workflow.is_empty() {
        None
    } else {
        Some(serde_json::to_string(&workflow).map_err(|_| AppError::internal())?)
    };
    let deadline = task_deadline_dt.unwrap_or_else(|| {
        Utc::now() + ChronoDuration::seconds((effective_budget_seconds as i64) + 60)
    });
    let resolved = advanced::resolve_runtime(
        &state.inner.pool,
        &settings,
        prompt.engine.clone(),
        prompt.model_id.clone(),
    )
    .await;
    let engine = resolved.engine;
    let model_id = resolved.model_id;
    let runtime_max_cost_micros = match (
        settings.runtime.max_cost_micros.map(|value| value as i64),
        task_cost_limit,
    ) {
        (Some(settings_limit), Some(task_limit)) => Some(settings_limit.min(task_limit)),
        (Some(settings_limit), None) => Some(settings_limit),
        (None, Some(task_limit)) => Some(task_limit),
        (None, None) => None,
    };
    let runtime = Runtime {
        engine,
        engine_version: None,
        model_id,
        base_url: resolved.base_url,
        model_token: resolved.model_token,
        budget_seconds: Some(effective_budget_seconds),
        deadline_at: Some(iso_seconds(deadline)),
        heartbeat_interval_seconds: Some(settings.runtime.heartbeat_interval_seconds),
        max_tokens: None,
        max_cost: runtime_max_cost_micros.map(|v| v as f64 / 1_000_000.0),
        agent_session_id: previous_agent_session,
    };
    let request = RunRequest {
        protocol_version: PROTOCOL_VERSION,
        run_id: run_id.clone(),
        attempt_id: attempt_id.clone(),
        session_id: session_id.to_string(),
        trace_id: Some(trace_id.clone()),
        runtime,
        agent: None,
        step,
    };

    let mut tx = state
        .inner
        .pool
        .begin()
        .await
        .map_err(|e| db_error("begin post message", e))?;
    sqlx::query(
        "INSERT INTO runs(run_id, attempt_id, session_id, trace_id, status, instruction, step_json, \
         workflow_json, step_index, step_attempt, task_deadline_at, step_executions, \
         created_at, updated_at) \
         VALUES(?, ?, ?, ?, 'dispatching', ?, ?, ?, 0, 0, ?, ?, ?, ?)",
    )
    .bind(&run_id)
    .bind(&attempt_id)
    .bind(session_id)
    .bind(&trace_id)
    .bind(&instruction)
    .bind(&step_json)
    .bind(&workflow_json)
    .bind(&task_deadline_at_text)
    .bind(initial_step_executions)
    .bind(&now)
    .bind(&now)
    .execute(&mut *tx)
    .await
    .map_err(|e| {
        let text = e.to_string();
        if text.contains("idx_runs_active_session") || text.contains("UNIQUE constraint failed") {
            AppError::conflict("SESSION_BUSY", "当前会话仍在运行，请等待完成或先取消")
        } else {
            db_error("insert run", e)
        }
    })?;
    sqlx::query(
        "INSERT INTO messages(id, session_id, run_id, role, text, created_at) \
         VALUES(?, ?, ?, 'user', ?, ?)",
    )
    .bind(&message_id)
    .bind(session_id)
    .bind(&run_id)
    .bind(text)
    .bind(&now)
    .execute(&mut *tx)
    .await
    .map_err(|e| db_error("insert user message", e))?;
    sqlx::query("UPDATE sessions SET updated_at = ? WHERE id = ?")
        .bind(&now)
        .bind(session_id)
        .execute(&mut *tx)
        .await
        .map_err(|e| db_error("touch session", e))?;
    tx.commit()
        .await
        .map_err(|e| db_error("commit post message", e))?;
    record_run_event(
        &state.inner.pool,
        session_id,
        &run_id,
        Some(&format!("run:{}:queued", run_id)),
        "status",
        "queued",
        None,
        Some("已提交任务"),
        None,
        None,
        None,
    )
    .await;

    if needs_initial_approval {
        let approval_bot_id = prompt.bot_id.clone().unwrap_or_else(|| "pi".into());
        let approval_prompt = task_policy
            .as_ref()
            .and_then(|policy| policy.approval_prompt.clone())
            .unwrap_or_default();
        let approval = approvals::request_step_approval(
            &state.inner.pool,
            &run_id,
            session_id,
            &approval_bot_id,
            &initial_step_id,
            0,
            &approval_prompt,
        )
        .await
        .map_err(|e| db_error("request step approval", e))?;
        let suspended_at = iso_now();
        sqlx::query(
            "UPDATE runs SET status = 'suspended', updated_at = ? \
             WHERE run_id = ? AND status = 'dispatching'",
        )
        .bind(&suspended_at)
        .bind(&run_id)
        .execute(&state.inner.pool)
        .await
        .map_err(|e| db_error("suspend run for approval", e))?;
        let _ = workspace::set_step_progress(
            &prompt.workdir,
            &run_id,
            0,
            "waiting_approval",
        )
        .await;
        let _ = approvals::record_audit(
            &state.inner.pool,
            "step_approval",
            "requested",
            "platform",
            Some(session_id),
            Some(&run_id),
            Some(&initial_step_id),
            Some(&approval.id),
            json!({
                "stepId": initial_step_id,
                "stepIndex": 0,
                "prompt": approval_prompt,
            }),
        )
        .await;
        record_run_event(
            &state.inner.pool,
            session_id,
            &run_id,
            Some(&format!("approval:{}:requested", run_id)),
            "status",
            "suspended",
            Some(&initial_step_id),
            Some("等待步骤审批"),
            None,
            None,
            None,
        )
        .await;
        return Ok(json!({
            "runId": run_id,
            "attemptId": attempt_id,
            "stepRunId": step_run_id,
            "messageId": message_id,
            "status": "suspended",
            "approvalId": approval.id,
            "botId": prompt.bot_id,
            "workdir": prompt.workdir.to_string_lossy()
        }));
    }

    let state_for_dispatch = state.clone();
    let run_id_for_dispatch = run_id.clone();
    tokio::spawn(async move {
        dispatch_to_sidecar(state_for_dispatch, run_id_for_dispatch, request).await;
    });

    Ok(json!({
        "runId": run_id,
        "attemptId": attempt_id,
        "stepRunId": step_run_id,
        "messageId": message_id,
        "status": "dispatching",
        "botId": prompt.bot_id,
        "workdir": prompt.workdir.to_string_lossy()
    }))
    })
}

const MAX_DISPATCH_ATTEMPTS: u32 = 4;

fn dispatch_retry_delay(attempt_index: u32, retry_after: Option<&str>) -> Duration {
    if let Some(seconds) = retry_after.and_then(|value| value.trim().parse::<u64>().ok()) {
        return Duration::from_millis(seconds.saturating_mul(1000).clamp(50, 2000));
    }
    match attempt_index {
        0 => Duration::from_millis(200),
        1 => Duration::from_millis(500),
        _ => Duration::from_millis(1000),
    }
}

fn thinking_from_engine_raw(content: &str) -> String {
    let mut streamed = String::new();
    let mut fallback_blocks: Vec<String> = Vec::new();
    for line in content.lines() {
        let line = line.trim();
        if line.is_empty() {
            continue;
        }
        let Ok(record) = serde_json::from_str::<Value>(line) else {
            continue;
        };
        match record.get("type").and_then(Value::as_str) {
            Some("message_update") => {
                let Some(event) = record.get("assistantMessageEvent") else {
                    continue;
                };
                match event.get("type").and_then(Value::as_str) {
                    Some("thinking_start") => {
                        if !streamed.trim().is_empty() && !streamed.ends_with("\n\n") {
                            streamed.push_str("\n\n");
                        }
                    }
                    Some("thinking_delta") => {
                        if let Some(delta) = event.get("delta").and_then(Value::as_str) {
                            if !delta.is_empty() {
                                streamed.push_str(delta);
                            }
                        }
                    }
                    _ => {}
                }
            }
            Some("message_end") => {
                if let Some(blocks) = record
                    .get("message")
                    .and_then(|message| message.get("content"))
                    .and_then(Value::as_array)
                {
                    for block in blocks {
                        if block.get("type").and_then(Value::as_str) == Some("thinking") {
                            if let Some(text) = block
                                .get("thinking")
                                .and_then(Value::as_str)
                                .map(str::trim)
                                .filter(|text| !text.is_empty())
                            {
                                fallback_blocks.push(text.to_string());
                            }
                        }
                    }
                }
            }
            _ => {}
        }
    }
    if streamed.trim().is_empty() {
        fallback_blocks.join("\n\n")
    } else {
        streamed
    }
}

fn usage_from_engine_raw(content: &str) -> Option<Value> {
    let mut input_tokens = 0u64;
    let mut output_tokens = 0u64;
    let mut cache_read = 0u64;
    let mut cache_write = 0u64;
    let mut cost = 0.0f64;
    let mut cost_seen = false;
    let mut seen = false;
    for line in content.lines() {
        let line = line.trim();
        if line.is_empty() {
            continue;
        }
        let Ok(record) = serde_json::from_str::<Value>(line) else {
            continue;
        };
        if record.get("type").and_then(Value::as_str) != Some("message_end") {
            continue;
        }
        let Some(message) = record.get("message") else {
            continue;
        };
        if message
            .get("role")
            .and_then(Value::as_str)
            .map(|role| role != "assistant")
            .unwrap_or(false)
        {
            continue;
        }
        let Some(usage) = message.get("usage").or_else(|| record.get("usage")) else {
            continue;
        };
        if !usage.is_object() {
            continue;
        }
        seen = true;
        let value = |keys: &[&str]| -> u64 {
            keys.iter()
                .find_map(|key| usage.get(*key).and_then(Value::as_u64))
                .unwrap_or(0)
        };
        input_tokens = input_tokens.saturating_add(value(&["input", "inputTokens", "promptTokens"]));
        output_tokens = output_tokens.saturating_add(value(&["output", "outputTokens", "completionTokens"]));
        cache_read = cache_read.saturating_add(value(&["cacheRead", "cacheReadTokens"]));
        cache_write = cache_write.saturating_add(value(&["cacheWrite", "cacheWriteTokens"]));
        match usage.get("cost") {
            Some(Value::Number(number)) => {
                if let Some(total) = number.as_f64() {
                    cost += total;
                    cost_seen = true;
                }
            }
            Some(Value::Object(map)) => {
                if let Some(total) = map.get("total").and_then(Value::as_f64) {
                    cost += total;
                    cost_seen = true;
                } else {
                    let sum: f64 = map.values().filter_map(Value::as_f64).sum();
                    if sum > 0.0 {
                        cost += sum;
                        cost_seen = true;
                    }
                }
            }
            _ => {}
        }
    }
    if !seen {
        return None;
    }
    let prompt_tokens = input_tokens
        .saturating_add(cache_read)
        .saturating_add(cache_write);
    let total_tokens = prompt_tokens.saturating_add(output_tokens);
    let mut result = json!({
        "inputTokens": prompt_tokens,
        "outputTokens": output_tokens,
        "totalTokens": total_tokens,
        "cacheReadTokens": cache_read,
        "cacheWriteTokens": cache_write,
        "source": "engine_raw"
    });
    if cost_seen {
        result["cost"] = json!(cost);
    }
    Some(result)
}

async fn collect_engine_thinking(dir: &std::path::Path) -> String {
    let Ok(mut entries) = tokio::fs::read_dir(dir).await else {
        return String::new();
    };
    let mut files = Vec::new();
    while let Ok(Some(entry)) = entries.next_entry().await {
        let path = entry.path();
        if path.extension().and_then(|ext| ext.to_str()) == Some("jsonl") {
            files.push(path);
        }
    }
    files.sort();
    let mut combined = String::new();
    for path in files {
        let Ok(content) = tokio::fs::read_to_string(&path).await else {
            continue;
        };
        let text = thinking_from_engine_raw(&content);
        let text = text.trim();
        if text.is_empty() {
            continue;
        }
        if !combined.is_empty() {
            combined.push_str("\n\n");
        }
        combined.push_str(text);
    }
    if combined.chars().count() > 200_000 {
        let mut truncated: String = combined.chars().take(200_000).collect();
        truncated.push_str("\n…");
        truncated
    } else {
        combined
    }
}

async fn collect_engine_usage(dir: &std::path::Path) -> Option<Value> {
    let Ok(mut entries) = tokio::fs::read_dir(dir).await else {
        return None;
    };
    let mut files = Vec::new();
    while let Ok(Some(entry)) = entries.next_entry().await {
        let path = entry.path();
        if path.extension().and_then(|ext| ext.to_str()) == Some("jsonl") {
            files.push(path);
        }
    }
    files.sort();
    let mut input_tokens = 0u64;
    let mut output_tokens = 0u64;
    let mut cache_read = 0u64;
    let mut cache_write = 0u64;
    let mut cost = 0.0f64;
    let mut cost_seen = false;
    let mut seen = false;
    for path in files {
        let Ok(content) = tokio::fs::read_to_string(&path).await else {
            continue;
        };
        let Some(usage) = usage_from_engine_raw(&content) else {
            continue;
        };
        seen = true;
        input_tokens = input_tokens
            .saturating_add(usage.get("inputTokens").and_then(Value::as_u64).unwrap_or(0));
        output_tokens = output_tokens
            .saturating_add(usage.get("outputTokens").and_then(Value::as_u64).unwrap_or(0));
        cache_read = cache_read
            .saturating_add(usage.get("cacheReadTokens").and_then(Value::as_u64).unwrap_or(0));
        cache_write = cache_write
            .saturating_add(usage.get("cacheWriteTokens").and_then(Value::as_u64).unwrap_or(0));
        if let Some(value) = usage.get("cost").and_then(Value::as_f64) {
            cost += value;
            cost_seen = true;
        }
    }
    if !seen {
        return None;
    }
    let mut result = json!({
        "inputTokens": input_tokens,
        "outputTokens": output_tokens,
        "totalTokens": input_tokens.saturating_add(output_tokens),
        "cacheReadTokens": cache_read,
        "cacheWriteTokens": cache_write,
        "source": "engine_raw"
    });
    if cost_seen {
        result["cost"] = json!(cost);
    }
    Some(result)
}

async fn sync_run_thinking(state: &AppState, run_id: &str, attempt_id: &str) {
    let Some(work_root) = state.inner.cfg.sidecar.work_root.as_ref() else {
        return;
    };
    let dir = work_root.join("runs").join(run_id).join("engine-raw");
    let thinking = collect_engine_thinking(&dir).await;
    if !thinking.is_empty() {
        let _ = sqlx::query(
            "UPDATE runs SET thinking_text = ?, updated_at = ? \
             WHERE run_id = ? AND attempt_id = ? AND thinking_text <> ?",
        )
        .bind(&thinking)
        .bind(iso_now())
        .bind(run_id)
        .bind(attempt_id)
        .bind(&thinking)
        .execute(&state.inner.pool)
        .await;
    }
    if let Some(usage) = collect_engine_usage(&dir).await {
        if let Ok(usage_json) = serde_json::to_string(&usage) {
            let _ = sqlx::query(
                "UPDATE runs SET usage_json = ?, updated_at = ? \
                 WHERE run_id = ? AND attempt_id = ? \
                   AND (usage_json IS NULL OR usage_json = '' OR usage_json = 'null')",
            )
            .bind(&usage_json)
            .bind(iso_now())
            .bind(run_id)
            .bind(attempt_id)
            .execute(&state.inner.pool)
            .await;
        }
    }
}

async fn thinking_tailer(state: AppState, run_id: String, attempt_id: String) {
    if state.inner.cfg.sidecar.work_root.is_none() {
        return;
    }
    loop {
        sync_run_thinking(&state, &run_id, &attempt_id).await;
        if state.inner.shutdown.load(Ordering::Relaxed) {
            return;
        }
        match fetch_run(&state.inner.pool, &run_id).await {
            Ok(Some(run)) if run.attempt_id == attempt_id && !run.is_terminal() => {}
            _ => break,
        }
        tokio::time::sleep(Duration::from_millis(120)).await;
    }
    tokio::time::sleep(Duration::from_millis(120)).await;
    sync_run_thinking(&state, &run_id, &attempt_id).await;
    // The pi MCP bridge does not forward usage in `complete_step`; when the
    // sidecar omitted usage, record the totals aggregated from pi's raw JSONL.
    if let Ok(Some(run)) = fetch_run(&state.inner.pool, &run_id).await {
        if run.attempt_id == attempt_id {
            if let Some(usage_json) = run
                .usage_json
                .as_deref()
                .filter(|text| !text.trim().is_empty() && *text != "null")
            {
                record_run_usage(&state, &run, Some(usage_json)).await;
            }
        }
    }
    if let Some(work_root) = state.inner.cfg.sidecar.work_root.as_ref() {
        let raw_dir = work_root.join("runs").join(&run_id).join("engine-raw");
        let _ = tokio::fs::remove_dir_all(&raw_dir).await;
    }
}

async fn dispatch_to_sidecar(state: AppState, run_id: String, request: RunRequest) {
    let url = format!(
        "{}/v1/runs",
        state.inner.cfg.sidecar.url.trim_end_matches('/')
    );
    let attempt_id = request.attempt_id.clone();
    if let Some(work_root) = state.inner.cfg.sidecar.work_root.as_ref() {
        let raw_dir = work_root.join("runs").join(&run_id).join("engine-raw");
        let _ = tokio::fs::remove_dir_all(&raw_dir).await;
        let _ = sqlx::query(
            "UPDATE runs SET thinking_text = '' WHERE run_id = ? AND attempt_id = ?",
        )
        .bind(&run_id)
        .bind(&attempt_id)
        .execute(&state.inner.pool)
        .await;
    }
    let mut last_error: Option<Error> = None;
    for attempt_index in 0..MAX_DISPATCH_ATTEMPTS {
        match fetch_run(&state.inner.pool, &run_id).await {
            Ok(Some(local)) => {
                if local.attempt_id != attempt_id || local.is_terminal() {
                    return;
                }
                if local.cancel_requested {
                    let _ = notify_sidecar_cancel(&state, &run_id).await;
                    finalize_cancelled_run(
                        &state,
                        &run_id,
                        Some(&attempt_id),
                        "cancel_during_dispatch",
                    )
                    .await;
                    return;
                }
            }
            Ok(None) => return,
            Err(error) => eprintln!("读取派发 run {run_id} 状态失败: {error}"),
        }
        let mut builder = state
            .inner
            .http
            .post(&url)
            .timeout(Duration::from_secs(5))
            .json(&request);
        if let Some(token) = state.inner.cfg.sidecar.token.as_deref() {
            if !token.is_empty() {
                builder = builder.bearer_auth(token);
            }
        }
        match builder.send().await {
            Ok(resp) if resp.status().is_success() => {
                let now = iso_now();
                let updated = sqlx::query(
                    "UPDATE runs SET status = 'running', updated_at = ? \
                     WHERE run_id = ? AND attempt_id = ? AND status = 'dispatching' \
                     AND cancel_requested = 0",
                )
                .bind(&now)
                .bind(&run_id)
                .bind(&attempt_id)
                .execute(&state.inner.pool)
                .await;
                match updated {
                    Ok(done) if done.rows_affected() > 0 => {
                        let tail_state = state.clone();
                        let tail_run = run_id.clone();
                        let tail_attempt = attempt_id.clone();
                        tokio::spawn(async move {
                            thinking_tailer(tail_state, tail_run, tail_attempt).await;
                        });
                        if state.inner.cfg.sidecar.delivery.eq_ignore_ascii_case("sse") {
                            let poller_state = state.clone();
                            let poller_run = run_id.clone();
                            let poller_attempt = attempt_id.clone();
                            tokio::spawn(async move {
                                sse_poll_run(poller_state, poller_run, poller_attempt).await;
                            });
                        }
                    }
                    Ok(_) => {
                        if let Ok(Some(local)) = fetch_run(&state.inner.pool, &run_id).await {
                            if local.attempt_id == attempt_id
                                && (local.cancel_requested || local.status == "cancelled")
                            {
                                let _ = notify_sidecar_cancel(&state, &run_id).await;
                                if !local.is_terminal() {
                                    finalize_cancelled_run(
                                        &state,
                                        &run_id,
                                        Some(&attempt_id),
                                        "cancel_during_dispatch",
                                    )
                                    .await;
                                }
                            }
                        }
                    }
                    Err(error) => eprintln!("标记 run {run_id} running 失败: {error}"),
                }
                return;
            }
            Ok(resp) => {
                let status = resp.status();
                let retry_after = resp
                    .headers()
                    .get("retry-after")
                    .and_then(|value| value.to_str().ok())
                    .map(str::to_string);
                let body = resp.text().await.unwrap_or_default();
                let short: String = body.chars().take(400).collect();
                let retryable = status.is_server_error() || status.as_u16() == 429;
                let error = Error {
                    code: format!("SIDECAR_HTTP_{}", status.as_u16()),
                    message: format!("sidecar 拒绝执行请求（HTTP {status}）: {short}"),
                    details: Some(json!({
                        "httpStatus": status.as_u16(),
                        "attempts": attempt_index + 1,
                    })),
                    retryable: Some(retryable),
                };
                if !retryable {
                    handle_dispatch_failure(&state, &run_id, &attempt_id, error).await;
                    return;
                }
                last_error = Some(error);
                if attempt_index + 1 < MAX_DISPATCH_ATTEMPTS {
                    tokio::time::sleep(dispatch_retry_delay(
                        attempt_index,
                        retry_after.as_deref(),
                    ))
                    .await;
                }
            }
            Err(e) => {
                let error = Error {
                    code: "SIDECAR_UNREACHABLE".into(),
                    message: "无法连接本地 sidecar，请确认它已启动并与 daemon 使用相同地址".into(),
                    details: Some(json!({
                        "reason": e.to_string(),
                        "attempts": attempt_index + 1,
                    })),
                    retryable: Some(true),
                };
                last_error = Some(error);
                if attempt_index + 1 < MAX_DISPATCH_ATTEMPTS {
                    tokio::time::sleep(dispatch_retry_delay(attempt_index, None)).await;
                }
            }
        }
    }
    let mut error = last_error.unwrap_or_else(|| Error {
        code: "SIDECAR_UNREACHABLE".into(),
        message: "无法连接本地 sidecar，请确认它已启动并与 daemon 使用相同地址".into(),
        details: None,
        retryable: Some(true),
    });
    if let Some(details) = error.details.as_mut() {
        if let Some(obj) = details.as_object_mut() {
            obj.insert("attempts".into(), json!(MAX_DISPATCH_ATTEMPTS));
            obj.insert("exhausted".into(), json!(true));
        }
    }
    handle_dispatch_failure(&state, &run_id, &attempt_id, error).await;
}

async fn sse_post_json(state: &AppState, url: &str, body: &Value) -> Result<(), String> {
    for attempt in 0..3u32 {
        let mut builder = state
            .inner
            .http
            .post(url)
            .timeout(Duration::from_secs(10))
            .json(body);
        if let Some(token) = state.inner.cfg.sidecar.token.as_deref() {
            if !token.is_empty() {
                builder = builder.bearer_auth(token);
            }
        }
        match builder.send().await {
            Ok(resp) if resp.status().is_success() => return Ok(()),
            Ok(resp) => {
                let status = resp.status();
                let text = resp.text().await.unwrap_or_default();
                if attempt == 2 {
                    return Err(format!(
                        "HTTP {status}: {}",
                        text.chars().take(300).collect::<String>()
                    ));
                }
            }
            Err(error) => {
                if attempt == 2 {
                    return Err(error.to_string());
                }
            }
        }
        tokio::time::sleep(Duration::from_millis(150)).await;
    }
    Ok(())
}

async fn sse_post_heartbeat_stop(state: &AppState, run_id: &str) {
    let url = format!(
        "{}/v1/runs/{run_id}/heartbeat",
        state.inner.cfg.sidecar.url.trim_end_matches('/')
    );
    let _ = sse_post_json(state, &url, &json!({"command": "stop"})).await;
}

fn sse_tool_error_body(event: &Value, callback_id: Option<&str>, error: &AppError) -> Value {
    json!({
        "protocolVersion": PROTOCOL_VERSION,
        "kind": "tool_result",
        "runId": event.get("runId").cloned().unwrap_or(json!("")),
        "attemptId": event.get("attemptId").cloned().unwrap_or(json!("")),
        "stepRunId": event.get("stepRunId").cloned().unwrap_or(Value::Null),
        "traceId": event.get("traceId").cloned().unwrap_or(Value::Null),
        "callbackId": callback_id_for(callback_id),
        "sessionId": event.get("sessionId").cloned().unwrap_or(Value::Null),
        "toolName": event.get("toolName").cloned().unwrap_or(Value::Null),
        "error": {
            "code": error.code,
            "message": error.message,
            "details": error.details.clone(),
            "retryable": false
        }
    })
}

async fn sse_process_event(state: &AppState, run_id: &str, event: &Value) {
    let kind = event.get("kind").and_then(Value::as_str).unwrap_or("");
    let callback_id = event.get("callbackId").and_then(Value::as_str);
    let base = state.inner.cfg.sidecar.url.trim_end_matches('/');
    match kind {
        KIND_TURN => {
            if let Err(error) = handle_turn(state, event, callback_id).await {
                eprintln!("SSE turn 处理失败: {}", error.message);
            }
        }
        KIND_TOOL_CALL => {
            let body = match handle_tool_call_traced(state, event, callback_id).await {
                Ok(value) => value,
                Err(error) => sse_tool_error_body(event, callback_id, &error),
            };
            let url = format!("{base}/v1/runs/{run_id}/tool-result");
            if let Err(error) = sse_post_json(state, &url, &body).await {
                eprintln!("SSE tool-result 回执失败: {error}");
            }
        }
        KIND_STEP_COMPLETED => {
            let body = match handle_step_completed(state, event, callback_id).await {
                Ok(value) => value,
                Err(error) => {
                    let error = Error {
                        code: error.code,
                        message: error.message,
                        details: error.details.clone(),
                        retryable: Some(false),
                    };
                    step_action_receipt(callback_id_for(callback_id), StepActionAction::Fail, Some(error))
                        .unwrap_or_else(|_| json!({}))
                }
            };
            let url = format!("{base}/v1/runs/{run_id}/step-action");
            if let Err(error) = sse_post_json(state, &url, &body).await {
                eprintln!("SSE step-action 回执失败: {error}");
            }
        }
        KIND_HEARTBEAT => match handle_heartbeat(state, event).await {
            Ok(receipt) => {
                if receipt.get("command").and_then(Value::as_str) == Some("stop") {
                    sse_post_heartbeat_stop(state, run_id).await;
                }
            }
            Err(error) => eprintln!("SSE heartbeat 处理失败: {}", error.message),
        },
        KIND_SETTLED => {
            if let Err(error) = handle_settled(state, event, callback_id).await {
                eprintln!("SSE settled 处理失败: {}", error.message);
            }
        }
        _ => {}
    }
}

async fn sse_poll_run(state: AppState, run_id: String, expected_attempt_id: String) {
    let base = state.inner.cfg.sidecar.url.trim_end_matches('/').to_string();
    let mut after: u64 = 0;
    let mut errors: u32 = 0;
    loop {
        if state.inner.shutdown.load(Ordering::Relaxed) {
            return;
        }
        let local = match fetch_run(&state.inner.pool, &run_id).await {
            Ok(Some(run)) => run,
            _ => return,
        };
        if local.is_terminal() || local.attempt_id != expected_attempt_id {
            return;
        }
        let url = format!("{base}/v1/runs/{run_id}/events?after={after}&wait=2000");
        let mut builder = state
            .inner
            .http
            .get(&url)
            .timeout(Duration::from_secs(10));
        if let Some(token) = state.inner.cfg.sidecar.token.as_deref() {
            if !token.is_empty() {
                builder = builder.bearer_auth(token);
            }
        }
        match builder.send().await {
            Ok(resp) if resp.status().is_success() => {
                errors = 0;
                let value: Value = match resp.json().await {
                    Ok(value) => value,
                    Err(error) => {
                        eprintln!("SSE 事件响应解析失败: {error}");
                        tokio::time::sleep(Duration::from_millis(200)).await;
                        continue;
                    }
                };
                let items = value
                    .get("items")
                    .and_then(Value::as_array)
                    .cloned()
                    .unwrap_or_default();
                let settled_flag = value
                    .get("settled")
                    .and_then(Value::as_bool)
                    .unwrap_or(false);
                let mut processed_settled = false;
                for item in items {
                    let seq = item.get("seq").and_then(Value::as_u64).unwrap_or(after);
                    if seq <= after {
                        continue;
                    }
                    if let Some(event) = item.get("event") {
                        if event.get("kind").and_then(Value::as_str) == Some(KIND_SETTLED) {
                            processed_settled = true;
                        }
                        sse_process_event(&state, &run_id, event).await;
                    }
                    after = seq;
                }
                if processed_settled || settled_flag {
                    return;
                }
            }
            Ok(resp) if resp.status() == StatusCode::NOT_FOUND => {
                match fetch_run(&state.inner.pool, &run_id).await {
                    Ok(Some(run)) if !run.is_terminal() => {
                        errors += 1;
                        if errors >= 3 {
                            let error = Error {
                                code: "SIDECAR_SSE_NOT_FOUND".into(),
                                message: "sidecar 已丢失该 run 的事件流".into(),
                                details: None,
                                retryable: Some(false),
                            };
                            fail_run(&state, &run_id, error).await;
                            return;
                        }
                        tokio::time::sleep(Duration::from_millis(200)).await;
                    }
                    _ => return,
                }
            }
            Ok(resp) => {
                errors += 1;
                eprintln!(
                    "SSE 事件流返回 HTTP {}",
                    resp.status().as_u16()
                );
                if errors >= 8 {
                    let error = Error {
                        code: "SIDECAR_SSE_HTTP_ERROR".into(),
                        message: format!(
                            "sidecar 事件流连续失败（HTTP {}）",
                            resp.status().as_u16()
                        ),
                        details: None,
                        retryable: Some(false),
                    };
                    fail_run(&state, &run_id, error).await;
                    return;
                }
                tokio::time::sleep(Duration::from_millis(300)).await;
            }
            Err(error) => {
                errors += 1;
                if errors >= 8 {
                    let failure = Error {
                        code: "SIDECAR_SSE_UNREACHABLE".into(),
                        message: "无法连接本地 sidecar 事件流".into(),
                        details: Some(json!({"reason": error.to_string()})),
                        retryable: Some(false),
                    };
                    fail_run(&state, &run_id, failure).await;
                    return;
                }
                tokio::time::sleep(Duration::from_millis(300)).await;
            }
        }
    }
}

async fn finalize_cancelled_run(
    state: &AppState,
    run_id: &str,
    expected_attempt: Option<&str>,
    reason: &str,
) -> bool {
    let now = iso_now();
    let result = match expected_attempt {
        Some(attempt_id) => sqlx::query(
            "UPDATE runs SET status = 'cancelled', error_json = NULL, lease_until = NULL, \
             updated_at = ? WHERE run_id = ? AND attempt_id = ? \
             AND status IN ('dispatching','running') AND cancel_requested = 1",
        )
        .bind(&now)
        .bind(run_id)
        .bind(attempt_id)
        .execute(&state.inner.pool)
        .await,
        None => sqlx::query(
            "UPDATE runs SET status = 'cancelled', error_json = NULL, lease_until = NULL, \
             updated_at = ? WHERE run_id = ? \
             AND status IN ('dispatching','running') AND cancel_requested = 1",
        )
        .bind(&now)
        .bind(run_id)
        .execute(&state.inner.pool)
        .await,
    };
    match result {
        Ok(done) if done.rows_affected() > 0 => {
            let _ = approvals::expire_for_run(&state.inner.pool, run_id, "run_cancelled").await;
            let _ = approvals::record_audit(
                &state.inner.pool,
                "run",
                "cancelled",
                "platform",
                None,
                Some(run_id),
                None,
                None,
                json!({ "reason": reason }),
            )
            .await;
            if let Ok(Some(run)) = fetch_run(&state.inner.pool, run_id).await {
                let _ = upsert_assistant_message(state, &run, "（已取消）").await;
            }
            true
        }
        Ok(_) => false,
        Err(error) => {
            eprintln!("标记 run {run_id} 取消失败: {error}");
            false
        }
    }
}

async fn handle_dispatch_failure(
    state: &AppState,
    run_id: &str,
    attempt_id: &str,
    error: Error,
) {
    if let Ok(Some(run)) = fetch_run(&state.inner.pool, run_id).await {
        if run.attempt_id != attempt_id || run.is_terminal() {
            return;
        }
        if run.cancel_requested {
            let _ = notify_sidecar_cancel(state, run_id).await;
            finalize_cancelled_run(
                state,
                run_id,
                Some(attempt_id),
                "cancel_during_dispatch",
            )
            .await;
            return;
        }
    }
    fail_run_for_attempt(state, run_id, Some(attempt_id), error).await;
}

async fn fail_run(state: &AppState, run_id: &str, error: Error) {
    fail_run_for_attempt(state, run_id, None, error).await;
}

async fn fail_run_for_attempt(
    state: &AppState,
    run_id: &str,
    expected_attempt: Option<&str>,
    error: Error,
) {
    if let Ok(Some(run)) = fetch_run(&state.inner.pool, run_id).await {
        if run.is_terminal() {
            return;
        }
        if let Some(attempt_id) = expected_attempt {
            if run.attempt_id != attempt_id {
                return;
            }
        }
        if run.cancel_requested {
            finalize_cancelled_run(state, run_id, expected_attempt, "cancel_requested").await;
            return;
        }
    }
    let now = iso_now();
    let error_text = serde_json::to_string(&error).unwrap_or_else(|_| "{}".into());
    let result = match expected_attempt {
        Some(attempt_id) => sqlx::query(
            "UPDATE runs SET status = 'failed', error_json = ?, lease_until = NULL, updated_at = ? \
             WHERE run_id = ? AND attempt_id = ? AND status IN ('dispatching','running') \
             AND cancel_requested = 0",
        )
        .bind(&error_text)
        .bind(&now)
        .bind(run_id)
        .bind(attempt_id)
        .execute(&state.inner.pool)
        .await,
        None => sqlx::query(
            "UPDATE runs SET status = 'failed', error_json = ?, lease_until = NULL, updated_at = ? \
             WHERE run_id = ? AND status IN ('dispatching','running') AND cancel_requested = 0",
        )
        .bind(&error_text)
        .bind(&now)
        .bind(run_id)
        .execute(&state.inner.pool)
        .await,
    };
    match result {
        Ok(done) if done.rows_affected() > 0 => {
            let _ = approvals::expire_for_run(&state.inner.pool, run_id, "run_failed").await;
            if let Ok(Some(run)) = fetch_run(&state.inner.pool, run_id).await {
                let text = format!("⚠️ 运行失败（{}）：{}", error.code, error.message);
                let _ = upsert_assistant_message(state, &run, &text).await;
            }
        }
        Ok(_) => {
            if let Ok(Some(run)) = fetch_run(&state.inner.pool, run_id).await {
                if run.cancel_requested
                    && expected_attempt
                        .map(|attempt_id| attempt_id == run.attempt_id)
                        .unwrap_or(true)
                {
                    finalize_cancelled_run(state, run_id, expected_attempt, "cancel_requested").await;
                }
            }
        }
        Err(e) => eprintln!("failed to persist run failure: {e}"),
    }
}

async fn get_run(
    State(state): State<AppState>,
    Path(run_id): Path<String>,
) -> Result<Json<Value>, AppError> {
    let run = fetch_run(&state.inner.pool, &run_id)
        .await
        .map_err(|e| db_error("fetch run", e))?
        .ok_or_else(|| AppError::not_found("RUN_NOT_FOUND", "运行记录不存在"))?;
    Ok(Json(json!({ "run": run_view(&run) })))
}

async fn notify_sidecar_cancel(state: &AppState, run_id: &str) -> bool {
    let url = format!(
        "{}/v1/runs/{}/cancel",
        state.inner.cfg.sidecar.url.trim_end_matches('/'),
        run_id
    );
    let mut builder = state
        .inner
        .http
        .post(&url)
        .timeout(Duration::from_secs(5));
    if let Some(token) = state.inner.cfg.sidecar.token.as_deref() {
        if !token.is_empty() {
            builder = builder.bearer_auth(token);
        }
    }
    match builder.send().await {
        Ok(resp) => resp.status().is_success(),
        Err(_) => false,
    }
}

pub(crate) async fn cancel_run_internal(
    state: &AppState,
    run_id: &str,
) -> Result<Value, AppError> {
    let run = fetch_run(&state.inner.pool, run_id)
        .await
        .map_err(|e| db_error("fetch run for cancel", e))?
        .ok_or_else(|| AppError::not_found("RUN_NOT_FOUND", "运行记录不存在"))?;
    if run.is_terminal() {
        return Ok(json!({
            "run": run_view(&run),
            "status": "already_terminal"
        }));
    }
    let now = iso_now();
    sqlx::query(
        "UPDATE runs SET cancel_requested = 1, updated_at = ? \
         WHERE run_id = ? AND status IN ('dispatching','running')",
    )
    .bind(&now)
    .bind(run_id)
    .execute(&state.inner.pool)
    .await
    .map_err(|e| db_error("mark cancel", e))?;
    let _ = approvals::expire_for_run(&state.inner.pool, run_id, "cancel_requested").await;
    let _ = approvals::record_audit(
        &state.inner.pool,
        "run",
        "cancel_requested",
        "user",
        Some(&run.session_id),
        Some(run_id),
        None,
        None,
        json!({}),
    )
    .await;

    let sidecar_notified = notify_sidecar_cancel(state, run_id).await;
    let updated = fetch_run(&state.inner.pool, run_id)
        .await
        .map_err(|e| db_error("refetch run after cancel", e))?
        .unwrap_or(run);
    Ok(json!({
        "run": run_view(&updated),
        "sidecarNotified": sidecar_notified
    }))
}

async fn cancel_run(
    State(state): State<AppState>,
    Path(run_id): Path<String>,
) -> Result<Json<Value>, AppError> {
    Ok(Json(cancel_run_internal(&state, &run_id).await?))
}

async fn list_tools() -> Json<Value> {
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

fn parse_input<T: DeserializeOwned>(payload: Value, code: &str) -> Result<T, AppError> {
    serde_json::from_value(payload)
        .map_err(|e| AppError::bad_request(code, format!("参数格式错误: {e}")))
}

fn unique_error(error: sqlx::Error, code: &str, message: &str) -> AppError {
    if error.to_string().contains("UNIQUE constraint failed") {
        AppError::conflict(code, message)
    } else {
        db_error("write capability data", error)
    }
}

async fn list_bots_handler(State(state): State<AppState>) -> Result<Json<Value>, AppError> {
    let bots = capabilities::list_bots(&state.inner.pool, true)
        .await
        .map_err(|e| db_error("list bots", e))?;
    Ok(Json(json!({ "bots": bots })))
}

async fn create_bot_handler(
    State(state): State<AppState>,
    Json(payload): Json<Value>,
) -> Result<Response, AppError> {
    let input: capabilities::BotInput = parse_input(payload, "INVALID_BOT")?;
    let name = input.name.as_deref().map(str::trim).unwrap_or("");
    if name.is_empty() || name.chars().count() > 80 {
        return Err(AppError::bad_request(
            "INVALID_BOT",
            "Bot 名称应为 1–80 个字符",
        ));
    }
    if let Some(category) = input.category.as_deref() {
        if !matches!(category, "chat" | "image") {
            return Err(AppError::bad_request(
                "INVALID_BOT",
                "Bot category 只能是 chat 或 image",
            ));
        }
    }
    validate_permission_overrides(&input.permission_overrides)?;
    let bot = capabilities::create_bot(&state.inner.pool, &input)
        .await
        .map_err(|e| db_error("create bot", e))?;
    Ok((StatusCode::CREATED, Json(json!({ "bot": bot }))).into_response())
}

async fn get_bot_handler(
    State(state): State<AppState>,
    Path(id): Path<String>,
) -> Result<Json<Value>, AppError> {
    let bot = capabilities::get_bot(&state.inner.pool, &id)
        .await
        .map_err(|e| db_error("get bot", e))?
        .ok_or_else(|| AppError::not_found("BOT_NOT_FOUND", "Bot 不存在"))?;
    Ok(Json(json!({ "bot": bot })))
}

async fn update_bot_handler(
    State(state): State<AppState>,
    Path(id): Path<String>,
    Json(payload): Json<Value>,
) -> Result<Json<Value>, AppError> {
    let input: capabilities::BotInput = parse_input(payload, "INVALID_BOT")?;
    if let Some(name) = input.name.as_deref() {
        let trimmed = name.trim();
        if trimmed.is_empty() || trimmed.chars().count() > 80 {
            return Err(AppError::bad_request(
                "INVALID_BOT",
                "Bot 名称应为 1–80 个字符",
            ));
        }
    }
    if let Some(category) = input.category.as_deref() {
        if !matches!(category, "chat" | "image") {
            return Err(AppError::bad_request(
                "INVALID_BOT",
                "Bot category 只能是 chat 或 image",
            ));
        }
    }
    validate_permission_overrides(&input.permission_overrides)?;
    let bot = capabilities::update_bot(&state.inner.pool, &id, &input)
        .await
        .map_err(|e| db_error("update bot", e))?
        .ok_or_else(|| AppError::not_found("BOT_NOT_FOUND", "Bot 不存在"))?;
    Ok(Json(json!({ "bot": bot })))
}

async fn delete_bot_handler(
    State(state): State<AppState>,
    Path(id): Path<String>,
) -> Result<Json<Value>, AppError> {
    let existing = capabilities::get_bot(&state.inner.pool, &id)
        .await
        .map_err(|e| db_error("get bot", e))?
        .ok_or_else(|| AppError::not_found("BOT_NOT_FOUND", "Bot 不存在"))?;
    if existing.builtin {
        return Err(AppError::bad_request("BUILTIN_BOT", "内置 Bot 不能删除"));
    }
    let deleted = capabilities::delete_bot(&state.inner.pool, &id)
        .await
        .map_err(|e| db_error("delete bot", e))?;
    Ok(Json(json!({ "deleted": deleted })))
}

async fn list_groups_handler(State(state): State<AppState>) -> Result<Json<Value>, AppError> {
    let groups = capabilities::list_groups(&state.inner.pool)
        .await
        .map_err(|e| db_error("list groups", e))?;
    Ok(Json(json!({ "groups": groups })))
}

async fn create_group_handler(
    State(state): State<AppState>,
    Json(payload): Json<Value>,
) -> Result<Response, AppError> {
    let input: capabilities::GroupInput = parse_input(payload, "INVALID_GROUP")?;
    let name = input.name.as_deref().map(str::trim).unwrap_or("");
    if name.is_empty() || name.chars().count() > 80 {
        return Err(AppError::bad_request(
            "INVALID_GROUP",
            "群名应为 1–80 个字符",
        ));
    }
    if let Some(coordinator) = input.coordinator_bot_id.as_deref() {
        ensure_scope_exists(&state, Some(coordinator), None).await?;
    }
    if let Some(members) = &input.member_ids {
        for member in members {
            ensure_scope_exists(&state, Some(member), None).await?;
        }
    }
    validate_permission_overrides(&input.permission_overrides)?;
    let group = capabilities::create_group(&state.inner.pool, &input)
        .await
        .map_err(|e| db_error("create group", e))?;
    Ok((StatusCode::CREATED, Json(json!({ "group": group }))).into_response())
}

async fn get_group_handler(
    State(state): State<AppState>,
    Path(id): Path<String>,
) -> Result<Json<Value>, AppError> {
    let group = capabilities::get_group(&state.inner.pool, &id)
        .await
        .map_err(|e| db_error("get group", e))?
        .ok_or_else(|| AppError::not_found("GROUP_NOT_FOUND", "群聊不存在"))?;
    Ok(Json(json!({ "group": group })))
}

async fn update_group_handler(
    State(state): State<AppState>,
    Path(id): Path<String>,
    Json(payload): Json<Value>,
) -> Result<Json<Value>, AppError> {
    let input: capabilities::GroupInput = parse_input(payload, "INVALID_GROUP")?;
    if let Some(name) = input.name.as_deref() {
        let trimmed = name.trim();
        if trimmed.is_empty() || trimmed.chars().count() > 80 {
            return Err(AppError::bad_request(
                "INVALID_GROUP",
                "群名应为 1–80 个字符",
            ));
        }
    }
    if let Some(coordinator) = input.coordinator_bot_id.as_deref() {
        if !coordinator.trim().is_empty() {
            ensure_scope_exists(&state, Some(coordinator), None).await?;
        }
    }
    if let Some(members) = &input.member_ids {
        for member in members {
            ensure_scope_exists(&state, Some(member), None).await?;
        }
    }
    validate_permission_overrides(&input.permission_overrides)?;
    let group = capabilities::update_group(&state.inner.pool, &id, &input)
        .await
        .map_err(|e| db_error("update group", e))?
        .ok_or_else(|| AppError::not_found("GROUP_NOT_FOUND", "群聊不存在"))?;
    Ok(Json(json!({ "group": group })))
}

async fn delete_group_handler(
    State(state): State<AppState>,
    Path(id): Path<String>,
) -> Result<Json<Value>, AppError> {
    let deleted = capabilities::delete_group(&state.inner.pool, &id)
        .await
        .map_err(|e| db_error("delete group", e))?;
    if !deleted {
        return Err(AppError::not_found("GROUP_NOT_FOUND", "群聊不存在"));
    }
    Ok(Json(json!({ "deleted": true })))
}

async fn list_skills_handler(State(state): State<AppState>) -> Result<Json<Value>, AppError> {
    let skills = capabilities::list_skills(&state.inner.pool)
        .await
        .map_err(|e| db_error("list skills", e))?;
    Ok(Json(json!({ "skills": skills })))
}

fn validate_skill_input(input: &capabilities::SkillInput) -> Result<(), AppError> {
    if let Some(name) = input.name.as_deref() {
        let trimmed = name.trim();
        if trimmed.is_empty() || trimmed.chars().count() > 80 {
            return Err(AppError::bad_request(
                "INVALID_SKILL",
                "技能名称应为 1–80 个字符",
            ));
        }
    }
    if let Some(content) = input.content.as_deref() {
        if content.trim().is_empty() {
            return Err(AppError::bad_request("INVALID_SKILL", "技能内容不能为空"));
        }
        if content.len() > 2 * 1024 * 1024 {
            return Err(AppError::bad_request("INVALID_SKILL", "技能内容超过 2MB 上限"));
        }
    }
    Ok(())
}

async fn create_skill_handler(
    State(state): State<AppState>,
    Json(payload): Json<Value>,
) -> Result<Response, AppError> {
    let input: capabilities::SkillInput = parse_input(payload, "INVALID_SKILL")?;
    validate_skill_input(&input)?;
    if input.content.as_deref().map(str::trim).unwrap_or("").is_empty() {
        return Err(AppError::bad_request("INVALID_SKILL", "缺少技能内容 content"));
    }
    let skill = capabilities::create_skill(&state.inner.pool, &input)
        .await
        .map_err(|e| unique_error(e, "SKILL_NAME_EXISTS", "已存在同名技能"))?;
    Ok((StatusCode::CREATED, Json(json!({ "skill": skill }))).into_response())
}

async fn get_skill_handler(
    State(state): State<AppState>,
    Path(id): Path<String>,
) -> Result<Json<Value>, AppError> {
    let skill = capabilities::get_skill(&state.inner.pool, &id)
        .await
        .map_err(|e| db_error("get skill", e))?
        .ok_or_else(|| AppError::not_found("SKILL_NOT_FOUND", "技能不存在"))?;
    Ok(Json(json!({ "skill": skill })))
}

async fn update_skill_handler(
    State(state): State<AppState>,
    Path(id): Path<String>,
    Json(payload): Json<Value>,
) -> Result<Json<Value>, AppError> {
    let input: capabilities::SkillInput = parse_input(payload, "INVALID_SKILL")?;
    validate_skill_input(&input)?;
    let skill = capabilities::update_skill(&state.inner.pool, &id, &input)
        .await
        .map_err(|e| unique_error(e, "SKILL_NAME_EXISTS", "已存在同名技能"))?
        .ok_or_else(|| AppError::not_found("SKILL_NOT_FOUND", "技能不存在"))?;
    Ok(Json(json!({ "skill": skill })))
}

async fn delete_skill_handler(
    State(state): State<AppState>,
    Path(id): Path<String>,
) -> Result<Json<Value>, AppError> {
    let existing = capabilities::get_skill(&state.inner.pool, &id)
        .await
        .map_err(|e| db_error("get skill", e))?
        .ok_or_else(|| AppError::not_found("SKILL_NOT_FOUND", "技能不存在"))?;
    if existing.builtin {
        return Err(AppError::bad_request("BUILTIN_SKILL", "内置技能不能删除"));
    }
    let deleted = capabilities::delete_skill(&state.inner.pool, &id)
        .await
        .map_err(|e| db_error("delete skill", e))?;
    Ok(Json(json!({ "deleted": deleted })))
}

async fn import_skill_handler(
    State(state): State<AppState>,
    Json(payload): Json<Value>,
) -> Result<Response, AppError> {
    let obj = payload
        .as_object()
        .ok_or_else(|| AppError::bad_request("INVALID_SKILL", "请求体必须是 JSON 对象"))?;
    let content = if let Some(content) = obj.get("content").and_then(Value::as_str) {
        content.to_string()
    } else if let Some(path) = obj.get("path").and_then(Value::as_str) {
        let path = PathBuf::from(path);
        let file = if path.is_dir() {
            path.join("SKILL.md")
        } else {
            path
        };
        tokio::fs::read_to_string(&file).await.map_err(|e| {
            AppError::bad_request("SKILL_IMPORT_FAILED", format!("读取技能文件失败: {e}"))
        })?
    } else {
        return Err(AppError::bad_request(
            "INVALID_SKILL",
            "需要 content 或 path",
        ));
    };
    if content.len() > 2 * 1024 * 1024 {
        return Err(AppError::bad_request("INVALID_SKILL", "技能文件超过 2MB 上限"));
    }
    let input = capabilities::skill_import_from_content(&content);
    if input.name.as_deref().map(str::trim).unwrap_or("").is_empty() {
        return Err(AppError::bad_request(
            "INVALID_SKILL",
            "SKILL.md 缺少 front matter name",
        ));
    }
    let skill = capabilities::create_skill(&state.inner.pool, &input)
        .await
        .map_err(|e| unique_error(e, "SKILL_NAME_EXISTS", "已存在同名技能"))?;
    Ok((StatusCode::CREATED, Json(json!({ "skill": skill }))).into_response())
}

async fn list_skill_proposals_handler(
    State(state): State<AppState>,
) -> Result<Json<Value>, AppError> {
    let proposals = capabilities::list_skill_proposals(&state.inner.pool)
        .await
        .map_err(|e| db_error("list skill proposals", e))?;
    Ok(Json(json!({ "proposals": proposals })))
}

async fn approve_skill_proposal_handler(
    State(state): State<AppState>,
    Path(id): Path<String>,
) -> Result<Json<Value>, AppError> {
    let skill = capabilities::approve_skill_proposal(&state.inner.pool, &id)
        .await
        .map_err(|e| unique_error(e, "SKILL_NAME_EXISTS", "已存在同名技能"))?
        .ok_or_else(|| AppError::not_found("PROPOSAL_NOT_FOUND", "技能提议不存在或已处理"))?;
    Ok(Json(json!({ "skill": skill })))
}

async fn reject_skill_proposal_handler(
    State(state): State<AppState>,
    Path(id): Path<String>,
) -> Result<Json<Value>, AppError> {
    let result = sqlx::query(
        "UPDATE skill_proposals SET status = 'rejected', updated_at = ? WHERE id = ? AND status = 'pending'",
    )
    .bind(iso_now())
    .bind(&id)
    .execute(&state.inner.pool)
    .await
    .map_err(|e| db_error("reject skill proposal", e))?;
    if result.rows_affected() == 0 {
        return Err(AppError::not_found("PROPOSAL_NOT_FOUND", "技能提议不存在或已处理"));
    }
    Ok(Json(json!({ "rejected": true })))
}

async fn list_memories_handler(
    State(state): State<AppState>,
    Query(params): Query<HashMap<String, String>>,
) -> Result<Json<Value>, AppError> {
    let include_archived = params
        .get("includeArchived")
        .map(|v| v == "1" || v == "true")
        .unwrap_or(false);
    let memories = capabilities::list_memories(
        &state.inner.pool,
        params.get("scope").map(String::as_str),
        params.get("ownerId").map(String::as_str),
        params.get("q").map(String::as_str),
        include_archived,
    )
    .await
    .map_err(|e| db_error("list memories", e))?;
    Ok(Json(json!({ "memories": memories })))
}

fn validate_memory_input(input: &capabilities::MemoryInput, creating: bool) -> Result<(), AppError> {
    if creating {
        if input.text.as_deref().map(str::trim).unwrap_or("").is_empty() {
            return Err(AppError::bad_request("INVALID_MEMORY", "缺少 text"));
        }
    }
    if let Some(category) = input.category.as_deref() {
        if !matches!(category, "about_you" | "work" | "how_to") {
            return Err(AppError::bad_request(
                "INVALID_MEMORY",
                "category 只能是 about_you / work / how_to",
            ));
        }
    }
    if let Some(scope) = input.scope.as_deref() {
        if !matches!(scope, "bot" | "group" | "project" | "global") {
            return Err(AppError::bad_request(
                "INVALID_MEMORY",
                "scope 只能是 bot / group / project / global",
            ));
        }
    }
    for value in [input.why.as_deref(), input.how.as_deref()].into_iter().flatten() {
        if value.chars().count() > 300 {
            return Err(AppError::bad_request("INVALID_MEMORY", "why/how 各限 300 字符"));
        }
    }
    Ok(())
}

async fn create_memory_handler(
    State(state): State<AppState>,
    Json(payload): Json<Value>,
) -> Result<Response, AppError> {
    let input: capabilities::MemoryInput = parse_input(payload, "INVALID_MEMORY")?;
    validate_memory_input(&input, true)?;
    if input.scope.as_deref() == Some("project")
        && input.owner_id.as_deref().map(str::trim).unwrap_or("").is_empty()
    {
        return Err(AppError::bad_request(
            "INVALID_MEMORY",
            "scope=project 需要提供 ownerId（工作目录绝对路径）",
        ));
    }
    let memory = capabilities::add_memory(&state.inner.pool, &input)
        .await
        .map_err(|e| db_error("add memory", e))?;
    if memory.scope == "project" {
        if let Some(owner) = memory.owner_id.as_deref() {
            capabilities::sync_project_memory_file(&state.inner.pool, owner)
                .await
                .map_err(|message| {
                    AppError::new(
                        StatusCode::INTERNAL_SERVER_ERROR,
                        "PROJECT_MEMORY_SYNC_FAILED",
                        message,
                    )
                })?;
        }
    }
    Ok((StatusCode::CREATED, Json(json!({ "memory": memory }))).into_response())
}

async fn update_memory_handler(
    State(state): State<AppState>,
    Path(id): Path<String>,
    Json(payload): Json<Value>,
) -> Result<Json<Value>, AppError> {
    let input: capabilities::MemoryInput = parse_input(payload, "INVALID_MEMORY")?;
    validate_memory_input(&input, false)?;
    let old_owner = capabilities::get_memory(&state.inner.pool, &id)
        .await
        .map_err(|e| db_error("get memory before update", e))?
        .filter(|memory| memory.scope == "project")
        .and_then(|memory| memory.owner_id);
    let memory = capabilities::update_memory(&state.inner.pool, &id, &input)
        .await
        .map_err(|e| db_error("update memory", e))?
        .ok_or_else(|| AppError::not_found("MEMORY_NOT_FOUND", "记忆不存在"))?;
    let mut owners: Vec<String> = Vec::new();
    if let Some(owner) = old_owner {
        owners.push(owner);
    }
    if memory.scope == "project" {
        if let Some(owner) = memory.owner_id.clone() {
            if !owners.contains(&owner) {
                owners.push(owner);
            }
        }
    }
    for owner in owners {
        capabilities::sync_project_memory_file(&state.inner.pool, &owner)
            .await
            .map_err(|message| {
                AppError::new(
                    StatusCode::INTERNAL_SERVER_ERROR,
                    "PROJECT_MEMORY_SYNC_FAILED",
                    message,
                )
            })?;
    }
    Ok(Json(json!({ "memory": memory })))
}

async fn delete_memory_handler(
    State(state): State<AppState>,
    Path(id): Path<String>,
) -> Result<Json<Value>, AppError> {
    let old_owner = capabilities::get_memory(&state.inner.pool, &id)
        .await
        .map_err(|e| db_error("get memory before delete", e))?
        .filter(|memory| memory.scope == "project")
        .and_then(|memory| memory.owner_id);
    let deleted = capabilities::delete_memory(&state.inner.pool, &id)
        .await
        .map_err(|e| db_error("delete memory", e))?;
    if !deleted {
        return Err(AppError::not_found("MEMORY_NOT_FOUND", "记忆不存在"));
    }
    if let Some(owner) = old_owner {
        capabilities::sync_project_memory_file(&state.inner.pool, &owner)
            .await
            .map_err(|message| {
                AppError::new(
                    StatusCode::INTERNAL_SERVER_ERROR,
                    "PROJECT_MEMORY_SYNC_FAILED",
                    message,
                )
            })?;
    }
    Ok(Json(json!({ "deleted": true })))
}

async fn list_knowledge_handler(
    State(state): State<AppState>,
    Query(params): Query<HashMap<String, String>>,
) -> Result<Json<Value>, AppError> {
    let items = capabilities::list_knowledge(
        &state.inner.pool,
        params.get("scope").map(String::as_str),
        params.get("ownerId").map(String::as_str),
        params.get("q").map(String::as_str),
    )
    .await
    .map_err(|e| db_error("list knowledge", e))?;
    Ok(Json(json!({ "knowledge": items })))
}

async fn create_knowledge_handler(
    State(state): State<AppState>,
    Json(payload): Json<Value>,
) -> Result<Response, AppError> {
    let input: capabilities::KnowledgeInput = parse_input(payload, "INVALID_KNOWLEDGE")?;
    let title = input.title.as_deref().map(str::trim).unwrap_or("");
    if title.is_empty() || title.chars().count() > 200 {
        return Err(AppError::bad_request(
            "INVALID_KNOWLEDGE",
            "知识标题应为 1–200 个字符",
        ));
    }
    if input.content.is_none() {
        return Err(AppError::bad_request("INVALID_KNOWLEDGE", "缺少 content"));
    }
    let item = capabilities::create_knowledge(&state.inner.pool, &input)
        .await
        .map_err(|e| db_error("create knowledge", e))?;
    Ok((StatusCode::CREATED, Json(json!({ "item": item }))).into_response())
}

async fn get_knowledge_handler(
    State(state): State<AppState>,
    Path(id): Path<String>,
) -> Result<Json<Value>, AppError> {
    let item = capabilities::get_knowledge(&state.inner.pool, &id)
        .await
        .map_err(|e| db_error("get knowledge", e))?
        .ok_or_else(|| AppError::not_found("KNOWLEDGE_NOT_FOUND", "知识条目不存在"))?;
    Ok(Json(json!({ "item": item })))
}

async fn update_knowledge_handler(
    State(state): State<AppState>,
    Path(id): Path<String>,
    Json(payload): Json<Value>,
) -> Result<Json<Value>, AppError> {
    let input: capabilities::KnowledgeInput = parse_input(payload, "INVALID_KNOWLEDGE")?;
    if let Some(title) = input.title.as_deref() {
        if title.trim().is_empty() || title.chars().count() > 200 {
            return Err(AppError::bad_request(
                "INVALID_KNOWLEDGE",
                "知识标题应为 1–200 个字符",
            ));
        }
    }
    let item = capabilities::update_knowledge(&state.inner.pool, &id, &input)
        .await
        .map_err(|e| db_error("update knowledge", e))?
        .ok_or_else(|| AppError::not_found("KNOWLEDGE_NOT_FOUND", "知识条目不存在"))?;
    Ok(Json(json!({ "item": item })))
}

async fn delete_knowledge_handler(
    State(state): State<AppState>,
    Path(id): Path<String>,
) -> Result<Json<Value>, AppError> {
    let deleted = capabilities::delete_knowledge(&state.inner.pool, &id)
        .await
        .map_err(|e| db_error("delete knowledge", e))?;
    if !deleted {
        return Err(AppError::not_found("KNOWLEDGE_NOT_FOUND", "知识条目不存在"));
    }
    Ok(Json(json!({ "deleted": true })))
}

async fn list_mcp_servers_handler(
    State(state): State<AppState>,
) -> Result<Json<Value>, AppError> {
    let servers = capabilities::list_mcp_servers(&state.inner.pool)
        .await
        .map_err(|e| db_error("list mcp servers", e))?;
    Ok(Json(json!({ "servers": servers })))
}

async fn create_mcp_server_handler(
    State(state): State<AppState>,
    Json(payload): Json<Value>,
) -> Result<Response, AppError> {
    let input: capabilities::McpServerInput = parse_input(payload, "INVALID_MCP_SERVER")?;
    let name = input.name.as_deref().map(str::trim).unwrap_or("");
    if name.is_empty() || name.chars().count() > 80 {
        return Err(AppError::bad_request(
            "INVALID_MCP_SERVER",
            "MCP server 名称应为 1–80 个字符",
        ));
    }
    let transport = input.transport.as_deref().unwrap_or("stdio");
    let remote = matches!(transport, "http" | "remote" | "sse");
    if remote {
        if input.url.as_deref().map(str::trim).unwrap_or("").is_empty() {
            return Err(AppError::bad_request("INVALID_MCP_SERVER", "remote MCP 缺少 url"));
        }
    } else if input.command.as_deref().map(str::trim).unwrap_or("").is_empty() {
        return Err(AppError::bad_request("INVALID_MCP_SERVER", "缺少 command"));
    }
    let server = capabilities::create_mcp_server(&state.inner.pool, &input)
        .await
        .map_err(|e| db_error("create mcp server", e))?;
    Ok((StatusCode::CREATED, Json(json!({ "server": server }))).into_response())
}

async fn get_mcp_server_handler(
    State(state): State<AppState>,
    Path(id): Path<String>,
) -> Result<Json<Value>, AppError> {
    let server = capabilities::get_mcp_server(&state.inner.pool, &id)
        .await
        .map_err(|e| db_error("get mcp server", e))?
        .ok_or_else(|| AppError::not_found("MCP_SERVER_NOT_FOUND", "MCP server 不存在"))?;
    Ok(Json(json!({ "server": server })))
}

async fn update_mcp_server_handler(
    State(state): State<AppState>,
    Path(id): Path<String>,
    Json(payload): Json<Value>,
) -> Result<Json<Value>, AppError> {
    let input: capabilities::McpServerInput = parse_input(payload, "INVALID_MCP_SERVER")?;
    if let Some(name) = input.name.as_deref() {
        if name.trim().is_empty() || name.chars().count() > 80 {
            return Err(AppError::bad_request(
                "INVALID_MCP_SERVER",
                "MCP server 名称应为 1–80 个字符",
            ));
        }
    }
    if let Some(command) = input.command.as_deref() {
        if command.trim().is_empty() {
            return Err(AppError::bad_request("INVALID_MCP_SERVER", "command 不能为空"));
        }
    }
    let server = capabilities::update_mcp_server(&state.inner.pool, &id, &input)
        .await
        .map_err(|e| db_error("update mcp server", e))?
        .ok_or_else(|| AppError::not_found("MCP_SERVER_NOT_FOUND", "MCP server 不存在"))?;
    Ok(Json(json!({ "server": server })))
}

async fn delete_mcp_server_handler(
    State(state): State<AppState>,
    Path(id): Path<String>,
) -> Result<Json<Value>, AppError> {
    let deleted = capabilities::delete_mcp_server(&state.inner.pool, &id)
        .await
        .map_err(|e| db_error("delete mcp server", e))?;
    if !deleted {
        return Err(AppError::not_found("MCP_SERVER_NOT_FOUND", "MCP server 不存在"));
    }
    Ok(Json(json!({ "deleted": true })))
}

async fn list_mcp_tools_handler(
    State(state): State<AppState>,
    Path(id): Path<String>,
) -> Result<Json<Value>, AppError> {
    let server = capabilities::get_mcp_server(&state.inner.pool, &id)
        .await
        .map_err(|e| db_error("get mcp server", e))?
        .ok_or_else(|| AppError::not_found("MCP_SERVER_NOT_FOUND", "MCP server 不存在"))?;
    let tools = mcp::list_tools(&server).await.map_err(|message| {
        AppError::new(StatusCode::BAD_GATEWAY, "MCP_DISCOVERY_FAILED", message)
    })?;
    let list: Vec<Value> = tools
        .into_iter()
        .map(|tool| {
            json!({
                "name": tool.name,
                "fullName": mcp::tool_full_name(&server.id, &tool.name),
                "description": tool.description,
                "inputSchema": tool.input_schema,
                "readOnlyHint": tool.read_only,
            })
        })
        .collect();
    Ok(Json(json!({ "tools": list })))
}

async fn list_routines_handler(State(state): State<AppState>) -> Result<Json<Value>, AppError> {
    let routines = capabilities::list_routines(&state.inner.pool)
        .await
        .map_err(|e| db_error("list routines", e))?;
    Ok(Json(json!({ "routines": routines })))
}

fn validate_routine_input(input: &capabilities::RoutineInput, creating: bool) -> Result<(), AppError> {
    if creating {
        if input.title.as_deref().map(str::trim).unwrap_or("").is_empty() {
            return Err(AppError::bad_request("INVALID_ROUTINE", "缺少 title"));
        }
        if input.prompt.as_deref().map(str::trim).unwrap_or("").is_empty() {
            return Err(AppError::bad_request("INVALID_ROUTINE", "缺少 prompt"));
        }
        if input.schedule.is_none() {
            return Err(AppError::bad_request("INVALID_ROUTINE", "缺少 schedule"));
        }
    } else {
        if input.title.as_deref().map(str::trim) == Some("") {
            return Err(AppError::bad_request("INVALID_ROUTINE", "title 不能为空"));
        }
        if input.prompt.as_deref().map(str::trim) == Some("") {
            return Err(AppError::bad_request("INVALID_ROUTINE", "prompt 不能为空"));
        }
    }
    if let Some(schedule) = input.schedule.as_deref() {
        cron::CronSchedule::parse(schedule)
            .map_err(|message| AppError::bad_request("INVALID_ROUTINE", message))?;
    }
    Ok(())
}

async fn create_routine_handler(
    State(state): State<AppState>,
    Json(payload): Json<Value>,
) -> Result<Response, AppError> {
    let mut input: capabilities::RoutineInput = parse_input(payload, "INVALID_ROUTINE")?;
    validate_routine_input(&input, true)?;
    if input.bot_id.as_deref().map(str::trim).unwrap_or("").is_empty()
        && input.group_id.as_deref().map(str::trim).unwrap_or("").is_empty()
    {
        input.bot_id = Some("pi".into());
    }
    ensure_scope_exists(
        &state,
        input.bot_id.as_deref(),
        input.group_id.as_deref(),
    )
    .await?;
    if let Some(session_id) = input.session_id.as_deref() {
        if fetch_session(&state.inner.pool, session_id).await?.is_none() {
            return Err(AppError::not_found("SESSION_NOT_FOUND", "会话不存在"));
        }
    }
    let routine = capabilities::create_routine(&state.inner.pool, &input)
        .await
        .map_err(|message| AppError::bad_request("INVALID_ROUTINE", message))?;
    Ok((StatusCode::CREATED, Json(json!({ "routine": routine }))).into_response())
}

async fn get_routine_handler(
    State(state): State<AppState>,
    Path(id): Path<String>,
) -> Result<Json<Value>, AppError> {
    let routine = capabilities::get_routine(&state.inner.pool, &id)
        .await
        .map_err(|e| db_error("get routine", e))?
        .ok_or_else(|| AppError::not_found("ROUTINE_NOT_FOUND", "例行任务不存在"))?;
    let runs = capabilities::list_routine_runs(&state.inner.pool, &id)
        .await
        .map_err(|e| db_error("list routine runs", e))?;
    Ok(Json(json!({ "routine": routine, "runs": runs })))
}

async fn update_routine_handler(
    State(state): State<AppState>,
    Path(id): Path<String>,
    Json(payload): Json<Value>,
) -> Result<Json<Value>, AppError> {
    let input: capabilities::RoutineInput = parse_input(payload, "INVALID_ROUTINE")?;
    validate_routine_input(&input, false)?;
    ensure_scope_exists(
        &state,
        input.bot_id.as_deref(),
        input.group_id.as_deref(),
    )
    .await?;
    let routine = capabilities::update_routine(&state.inner.pool, &id, &input)
        .await
        .map_err(|message| AppError::bad_request("INVALID_ROUTINE", message))?
        .ok_or_else(|| AppError::not_found("ROUTINE_NOT_FOUND", "例行任务不存在"))?;
    Ok(Json(json!({ "routine": routine })))
}

async fn delete_routine_handler(
    State(state): State<AppState>,
    Path(id): Path<String>,
) -> Result<Json<Value>, AppError> {
    let deleted = capabilities::delete_routine(&state.inner.pool, &id)
        .await
        .map_err(|e| db_error("delete routine", e))?;
    if !deleted {
        return Err(AppError::not_found("ROUTINE_NOT_FOUND", "例行任务不存在"));
    }
    Ok(Json(json!({ "deleted": true })))
}

async fn set_routine_enabled_handler(
    state: &AppState,
    id: &str,
    enabled: bool,
) -> Result<Json<Value>, AppError> {
    let routine = capabilities::set_routine_enabled(&state.inner.pool, id, enabled)
        .await
        .map_err(|message| AppError::bad_request("INVALID_ROUTINE", message))?
        .ok_or_else(|| AppError::not_found("ROUTINE_NOT_FOUND", "例行任务不存在"))?;
    Ok(Json(json!({ "routine": routine })))
}

async fn enable_routine_handler(
    State(state): State<AppState>,
    Path(id): Path<String>,
) -> Result<Json<Value>, AppError> {
    set_routine_enabled_handler(&state, &id, true).await
}

async fn disable_routine_handler(
    State(state): State<AppState>,
    Path(id): Path<String>,
) -> Result<Json<Value>, AppError> {
    set_routine_enabled_handler(&state, &id, false).await
}

async fn ensure_routine_session(
    state: &AppState,
    routine: &capabilities::RoutineRow,
) -> Result<String, AppError> {
    if let Some(existing) = routine.session_id.as_deref() {
        if fetch_session(&state.inner.pool, existing).await?.is_some() {
            return Ok(existing.to_string());
        }
    }
    let session_id = new_id("sess");
    let mut title: String = format!("例行任务 · {}", routine.title);
    if title.chars().count() > 120 {
        title = title.chars().take(120).collect();
    }
    let group_id = routine
        .group_id
        .clone()
        .filter(|value| !value.trim().is_empty());
    let bot_id = routine
        .bot_id
        .clone()
        .filter(|value| !value.trim().is_empty());
    let bot_id = if group_id.is_none() && bot_id.is_none() {
        Some("pi".to_string())
    } else {
        bot_id
    };
    ensure_scope_exists(state, bot_id.as_deref(), group_id.as_deref()).await?;
    let kind = if group_id.is_some() { "group" } else { "chat" };
    let workdir = resolve_session_workdir(state, None, &session_id).await?;
    let workdir_text = workdir.to_string_lossy().to_string();
    let now = iso_now();
    sqlx::query(
        "INSERT INTO sessions(id, title, bot_id, group_id, kind, workdir, created_at, updated_at) \
         VALUES(?,?,?,?,?,?,?,?)",
    )
    .bind(&session_id)
    .bind(&title)
    .bind(&bot_id)
    .bind(&group_id)
    .bind(kind)
    .bind(&workdir_text)
    .bind(&now)
    .bind(&now)
    .execute(&state.inner.pool)
    .await
    .map_err(|e| db_error("create routine session", e))?;
    sqlx::query("UPDATE routines SET session_id = ?, updated_at = ? WHERE id = ?")
        .bind(&session_id)
        .bind(&now)
        .bind(&routine.id)
        .execute(&state.inner.pool)
        .await
        .map_err(|e| db_error("link routine session", e))?;
    Ok(session_id)
}

fn is_loopback_url(url: &str) -> bool {
    reqwest::Url::parse(url)
        .ok()
        .and_then(|parsed| parsed.host_str().map(|host| matches!(host, "127.0.0.1" | "localhost" | "::1")))
        .unwrap_or(false)
}

async fn send_routine_notify(state: &AppState, notify_url: Option<&str>, payload: &Value) {
    let Some(url) = notify_url.filter(|url| is_loopback_url(url)) else {
        return;
    };
    let _ = state
        .inner
        .http
        .post(url)
        .timeout(Duration::from_secs(5))
        .json(payload)
        .send()
        .await;
}

async fn monitor_routine_run(
    state: AppState,
    routine_id: String,
    run_id: String,
    notify_url: Option<String>,
) {
    let deadline = tokio::time::Instant::now() + Duration::from_secs(300);
    loop {
        if state
            .inner
            .shutdown
            .load(std::sync::atomic::Ordering::Relaxed)
            || tokio::time::Instant::now() >= deadline
        {
            return;
        }
        let row = sqlx::query("SELECT status, output_json, error_json FROM runs WHERE run_id = ?")
            .bind(&run_id)
            .fetch_optional(&state.inner.pool)
            .await;
        if let Ok(Some(row)) = row {
            let status: String = row.try_get("status").unwrap_or_else(|_| "running".into());
            if matches!(status.as_str(), "completed" | "failed" | "cancelled" | "suspended") {
                let output: Option<Value> = row
                    .try_get::<String, _>("output_json")
                    .ok()
                    .and_then(|text| serde_json::from_str(&text).ok());
                let error: Option<Value> = row
                    .try_get::<String, _>("error_json")
                    .ok()
                    .and_then(|text| serde_json::from_str(&text).ok());
                let error_text = error
                    .as_ref()
                    .and_then(|value| value.get("message"))
                    .and_then(Value::as_str)
                    .map(str::to_string);
                let now = iso_now();
                let _ = sqlx::query(
                    "UPDATE routines SET last_status = ?, last_error = ?, updated_at = ? WHERE id = ?",
                )
                .bind(&status)
                .bind(&error_text)
                .bind(&now)
                .bind(&routine_id)
                .execute(&state.inner.pool)
                .await;
                let _ = sqlx::query(
                    "UPDATE routine_runs SET status = ?, finished_at = ?, error = ? WHERE run_id = ?",
                )
                .bind(&status)
                .bind(&now)
                .bind(&error_text)
                .bind(&run_id)
                .execute(&state.inner.pool)
                .await;
                if let Some(url) = notify_url.as_deref() {
                    send_routine_notify(
                        &state,
                        Some(url),
                        &json!({
                            "kind": "routine",
                            "routineId": routine_id,
                            "runId": run_id,
                            "status": status,
                            "output": output,
                            "error": error,
                        }),
                    )
                    .await;
                }
                return;
            }
        }
        tokio::time::sleep(Duration::from_millis(150)).await;
    }
}

async fn run_routine_once(
    state: &AppState,
    routine: &capabilities::RoutineRow,
) -> Result<Value, AppError> {
    let session_id = ensure_routine_session(state, routine).await?;
    match start_run_for_session(state, &session_id, &routine.prompt).await {
        Ok(started) => {
            let run_id = started
                .get("runId")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string();
            let _ = capabilities::record_routine_run(
                &state.inner.pool,
                &routine.id,
                Some(&session_id),
                Some(&run_id),
                "dispatched",
                None,
            )
            .await;
            let now = iso_now();
            let _ = sqlx::query(
                "UPDATE routines SET last_run_at = ?, last_status = 'dispatched', last_error = NULL, \
                 updated_at = ? WHERE id = ?",
            )
            .bind(&now)
            .bind(&now)
            .bind(&routine.id)
            .execute(&state.inner.pool)
            .await;
            if !run_id.is_empty() {
                tokio::spawn(monitor_routine_run(
                    state.clone(),
                    routine.id.clone(),
                    run_id.clone(),
                    routine.notify_url.clone(),
                ));
            }
            Ok(json!({
                "sessionId": session_id,
                "runId": run_id,
                "started": started
            }))
        }
        Err(error) => {
            let _ = capabilities::record_routine_run(
                &state.inner.pool,
                &routine.id,
                Some(&session_id),
                None,
                "failed",
                Some(&error.message),
            )
            .await;
            let now = iso_now();
            let _ = sqlx::query(
                "UPDATE routines SET last_run_at = ?, last_status = 'failed', last_error = ?, \
                 updated_at = ? WHERE id = ?",
            )
            .bind(&now)
            .bind(&error.message)
            .bind(&now)
            .bind(&routine.id)
            .execute(&state.inner.pool)
            .await;
            if let Some(url) = routine.notify_url.as_deref() {
                send_routine_notify(
                    state,
                    Some(url),
                    &json!({
                        "kind": "routine",
                        "routineId": routine.id,
                        "runId": Value::Null,
                        "status": "failed",
                        "error": {"code": error.code, "message": error.message},
                    }),
                )
                .await;
            }
            Err(error)
        }
    }
}

async fn run_routine_handler(
    State(state): State<AppState>,
    Path(id): Path<String>,
) -> Result<Json<Value>, AppError> {
    let routine = capabilities::get_routine(&state.inner.pool, &id)
        .await
        .map_err(|e| db_error("get routine", e))?
        .ok_or_else(|| AppError::not_found("ROUTINE_NOT_FOUND", "例行任务不存在"))?;
    let result = run_routine_once(&state, &routine).await?;
    Ok(Json(json!({ "routineId": id, "result": result })))
}

async fn list_routine_runs_handler(
    State(state): State<AppState>,
    Path(id): Path<String>,
) -> Result<Json<Value>, AppError> {
    let runs = capabilities::list_routine_runs(&state.inner.pool, &id)
        .await
        .map_err(|e| db_error("list routine runs", e))?;
    Ok(Json(json!({ "runs": runs })))
}

async fn list_todos_handler(
    State(state): State<AppState>,
    Query(params): Query<HashMap<String, String>>,
) -> Result<Json<Value>, AppError> {
    let todos = capabilities::list_todos(
        &state.inner.pool,
        params.get("sessionId").map(String::as_str),
        params.get("botId").map(String::as_str),
    )
    .await
    .map_err(|e| db_error("list todos", e))?;
    Ok(Json(json!({ "todos": todos })))
}

async fn create_todo_handler(
    State(state): State<AppState>,
    Json(payload): Json<Value>,
) -> Result<Response, AppError> {
    let obj = payload
        .as_object()
        .ok_or_else(|| AppError::bad_request("INVALID_TODO", "请求体必须是 JSON 对象"))?;
    let title = obj
        .get("title")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| AppError::bad_request("INVALID_TODO", "缺少 title"))?;
    if title.chars().count() > 500 {
        return Err(AppError::bad_request("INVALID_TODO", "待办标题超过 500 字符"));
    }
    let session_id = obj
        .get("sessionId")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty());
    let bot_id = obj
        .get("botId")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty());
    let due = obj.get("due").and_then(Value::as_str);
    let todo = capabilities::add_todo(
        &state.inner.pool,
        session_id,
        bot_id,
        title,
        due,
    )
    .await
    .map_err(|e| db_error("create todo", e))?;
    Ok((StatusCode::CREATED, Json(json!({ "todo": todo }))).into_response())
}

async fn update_todo_handler(
    State(state): State<AppState>,
    Path(id): Path<String>,
    Json(payload): Json<Value>,
) -> Result<Json<Value>, AppError> {
    let obj = payload
        .as_object()
        .ok_or_else(|| AppError::bad_request("INVALID_TODO", "请求体必须是 JSON 对象"))?;
    let status = obj.get("status").and_then(Value::as_str);
    if let Some(status) = status {
        if !matches!(status, "open" | "doing" | "done" | "cancelled") {
            return Err(AppError::bad_request(
                "INVALID_TODO",
                "status 只能是 open / doing / done / cancelled",
            ));
        }
    }
    let notes = obj.get("notes").and_then(Value::as_str);
    let todo = capabilities::update_todo(&state.inner.pool, &id, status, notes)
        .await
        .map_err(|e| db_error("update todo", e))?
        .ok_or_else(|| AppError::not_found("TODO_NOT_FOUND", "待办不存在"))?;
    Ok(Json(json!({ "todo": todo })))
}

fn sha256_hex(value: &str) -> String {
    let digest = Sha256::digest(value.as_bytes());
    let mut out = String::with_capacity(64);
    for byte in digest {
        use std::fmt::Write;
        let _ = write!(out, "{byte:02x}");
    }
    out
}

fn validate_channel_reply_url(value: Option<&str>) -> Result<Option<String>, AppError> {
    let Some(raw) = value.map(str::trim).filter(|value| !value.is_empty()) else {
        return Ok(None);
    };
    if raw.len() > 2048 {
        return Err(AppError::bad_request(
            "INVALID_CHANNEL",
            "replyUrl 不能超过 2048 字符",
        ));
    }
    let parsed = reqwest::Url::parse(raw)
        .map_err(|_| AppError::bad_request("INVALID_CHANNEL", "replyUrl 格式无效"))?;
    if !matches!(parsed.scheme(), "http" | "https") {
        return Err(AppError::bad_request(
            "INVALID_CHANNEL",
            "replyUrl 只支持 http/https",
        ));
    }
    Ok(Some(raw.to_string()))
}

fn validate_channel_input(
    state: &AppState,
    input: &capabilities::ChannelInput,
    creating: bool,
) -> Result<(), AppError> {
    if creating || input.name.is_some() {
        let name = input.name.as_deref().map(str::trim).unwrap_or("");
        if name.is_empty() || name.chars().count() > 80 {
            return Err(AppError::bad_request(
                "INVALID_CHANNEL",
                "渠道名称应为 1–80 个字符",
            ));
        }
    }
    if let Some(kind) = input.kind.as_deref() {
        if !matches!(kind.trim(), "webhook" | "feishu" | "wecom" | "slack" | "wechat") {
            return Err(AppError::bad_request(
                "INVALID_CHANNEL",
                "kind 只支持 webhook/feishu/wecom/slack/wechat",
            ));
        }
    }
    validate_channel_reply_url(input.reply_url.as_deref())?;
    let _ = state;
    Ok(())
}

async fn ensure_channel_session(
    state: &AppState,
    channel: &capabilities::ChannelRow,
    requested_session: Option<&str>,
) -> Result<String, AppError> {
    if let Some(existing) = channel.session_id.as_deref() {
        if fetch_session(&state.inner.pool, existing).await?.is_some() {
            return Ok(existing.to_string());
        }
    }
    if let Some(requested) = requested_session.map(str::trim).filter(|v| !v.is_empty()) {
        if fetch_session(&state.inner.pool, requested).await?.is_none() {
            return Err(AppError::not_found("SESSION_NOT_FOUND", "会话不存在"));
        }
        capabilities::set_channel_session(&state.inner.pool, &channel.id, requested)
            .await
            .map_err(|e| db_error("bind channel session", e))?;
        return Ok(requested.to_string());
    }
    let session_id = new_id("sess");
    let mut title = format!("渠道 · {}", channel.name);
    if title.chars().count() > 120 {
        title = title.chars().take(120).collect();
    }
    let workdir = resolve_session_workdir(state, None, &session_id).await?;
    let now = iso_now();
    sqlx::query(
        "INSERT INTO sessions(id, title, bot_id, group_id, kind, workdir, created_at, updated_at) \
         VALUES(?,?,?,?,?,?,?,?)",
    )
    .bind(&session_id)
    .bind(&title)
    .bind(Some("pi"))
    .bind(Option::<String>::None)
    .bind("chat")
    .bind(workdir.to_string_lossy().to_string())
    .bind(&now)
    .bind(&now)
    .execute(&state.inner.pool)
    .await
    .map_err(|e| db_error("create channel session", e))?;
    capabilities::set_channel_session(&state.inner.pool, &channel.id, &session_id)
        .await
        .map_err(|e| db_error("bind channel session", e))?;
    Ok(session_id)
}

async fn list_channels_handler(
    State(state): State<AppState>,
) -> Result<Json<Value>, AppError> {
    let channels = capabilities::list_channels(&state.inner.pool)
        .await
        .map_err(|e| db_error("list channels", e))?;
    Ok(Json(json!({ "channels": channels })))
}

async fn create_channel_handler(
    State(state): State<AppState>,
    Json(payload): Json<Value>,
) -> Result<Response, AppError> {
    let input: capabilities::ChannelInput = parse_input(payload, "INVALID_CHANNEL")?;
    validate_channel_input(&state, &input, true)?;
    if let Some(session_id) = input.session_id.as_deref().filter(|v| !v.trim().is_empty()) {
        if fetch_session(&state.inner.pool, session_id.trim()).await?.is_none() {
            return Err(AppError::not_found("SESSION_NOT_FOUND", "会话不存在"));
        }
    }
    let secret = format!("chn_{}", Uuid::new_v4().simple());
    let secret_hash = sha256_hex(&secret);
    let input = input;
    let channel = capabilities::create_channel(&state.inner.pool, &input, &secret_hash)
        .await
        .map_err(|e| db_error("create channel", e))?;
    Ok((
        StatusCode::CREATED,
        Json(json!({
            "channel": channel,
            "secret": secret,
            "inboundPath": format!("/api/channels/{}/inbound", channel.id)
        })),
    )
        .into_response())
}

async fn get_channel_handler(
    State(state): State<AppState>,
    Path(id): Path<String>,
) -> Result<Json<Value>, AppError> {
    let channel = capabilities::get_channel(&state.inner.pool, &id)
        .await
        .map_err(|e| db_error("get channel", e))?
        .ok_or_else(|| AppError::not_found("CHANNEL_NOT_FOUND", "渠道不存在"))?;
    Ok(Json(json!({ "channel": channel })))
}

async fn update_channel_handler(
    State(state): State<AppState>,
    Path(id): Path<String>,
    Json(payload): Json<Value>,
) -> Result<Json<Value>, AppError> {
    let input: capabilities::ChannelInput = parse_input(payload, "INVALID_CHANNEL")?;
    validate_channel_input(&state, &input, false)?;
    if input.name.is_none()
        && input.kind.is_none()
        && input.session_id.is_none()
        && input.reply_url.is_none()
        && input.enabled.is_none()
    {
        return Err(AppError::bad_request("EMPTY_UPDATE", "没有需要更新的字段"));
    }
    if let Some(session_id) = input.session_id.as_deref().filter(|v| !v.trim().is_empty()) {
        if fetch_session(&state.inner.pool, session_id.trim()).await?.is_none() {
            return Err(AppError::not_found("SESSION_NOT_FOUND", "会话不存在"));
        }
    }
    let channel = capabilities::update_channel(&state.inner.pool, &id, &input)
        .await
        .map_err(|e| db_error("update channel", e))?
        .ok_or_else(|| AppError::not_found("CHANNEL_NOT_FOUND", "渠道不存在"))?;
    Ok(Json(json!({ "channel": channel })))
}

async fn delete_channel_handler(
    State(state): State<AppState>,
    Path(id): Path<String>,
) -> Result<Json<Value>, AppError> {
    let deleted = capabilities::delete_channel(&state.inner.pool, &id)
        .await
        .map_err(|e| db_error("delete channel", e))?;
    if !deleted {
        return Err(AppError::not_found("CHANNEL_NOT_FOUND", "渠道不存在"));
    }
    Ok(Json(json!({ "deleted": true })))
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct ChannelInboundBody {
    text: String,
    #[serde(default)]
    session_id: Option<String>,
}

async fn channel_inbound_handler(
    State(state): State<AppState>,
    Path(id): Path<String>,
    headers: HeaderMap,
    Json(body): Json<ChannelInboundBody>,
) -> Result<Response, AppError> {
    let channel = capabilities::get_channel(&state.inner.pool, &id)
        .await
        .map_err(|e| db_error("get channel", e))?
        .ok_or_else(|| AppError::not_found("CHANNEL_NOT_FOUND", "渠道不存在"))?;
    if !channel.enabled {
        return Err(AppError::new(
            StatusCode::FORBIDDEN,
            "CHANNEL_DISABLED",
            "渠道已停用",
        ));
    }
    let supplied = headers
        .get(header::AUTHORIZATION)
        .and_then(|value| value.to_str().ok())
        .and_then(|value| value.strip_prefix("Bearer "))
        .unwrap_or("");
    let expected_hash = capabilities::get_channel_secret_hash(&state.inner.pool, &id)
        .await
        .map_err(|e| db_error("channel secret", e))?
        .unwrap_or_default();
    let supplied_hash = sha256_hex(supplied);
    if supplied.is_empty() || !constant_time_eq(supplied_hash.as_bytes(), expected_hash.as_bytes()) {
        return Err(AppError::new(
            StatusCode::UNAUTHORIZED,
            "UNAUTHORIZED",
            "渠道密钥无效",
        ));
    }
    let text = body.text.trim().to_string();
    if text.is_empty() {
        return Err(AppError::bad_request("EMPTY_MESSAGE", "消息不能为空"));
    }
    if text.chars().count() > 32_000 {
        return Err(AppError::bad_request(
            "MESSAGE_TOO_LONG",
            "单条消息不能超过 32000 个字符",
        ));
    }
    if let (Some(bound), Some(requested)) = (
        channel.session_id.as_deref(),
        body.session_id.as_deref().map(str::trim).filter(|v| !v.is_empty()),
    ) {
        if bound != requested {
            return Err(AppError::bad_request(
                "CHANNEL_SESSION_MISMATCH",
                "渠道已绑定其他会话",
            ));
        }
    }
    let session_id =
        ensure_channel_session(&state, &channel, body.session_id.as_deref()).await?;
    let started = start_run_for_session(&state, &session_id, &text).await?;
    Ok((
        StatusCode::ACCEPTED,
        Json(json!({
            "channelId": id,
            "sessionId": session_id,
            "started": started
        })),
    )
        .into_response())
}

async fn deliver_channel_reply(
    state: AppState,
    session_id: String,
    run_id: String,
    status: String,
    text: Option<String>,
    output_json: Option<String>,
    error_json: Option<String>,
) {
    let channels = match capabilities::channels_for_session(&state.inner.pool, &session_id).await {
        Ok(channels) => channels,
        Err(error) => {
            eprintln!("渠道回复查询失败: {error}");
            return;
        }
    };
    let output = output_json
        .as_deref()
        .and_then(|value| serde_json::from_str::<Value>(value).ok());
    let error = error_json
        .as_deref()
        .and_then(|value| serde_json::from_str::<Value>(value).ok());
    for channel in channels {
        let Some(reply_url) = channel.reply_url.clone() else {
            continue;
        };
        let payload = json!({
            "channelId": channel.id,
            "sessionId": session_id,
            "runId": run_id,
            "status": status,
            "text": text,
            "output": output,
            "error": error
        });
        let result = state
            .inner
            .http
            .post(&reply_url)
            .timeout(Duration::from_secs(10))
            .header("X-Pibot-Channel", &channel.id)
            .json(&payload)
            .send()
            .await;
        match result {
            Ok(response) if response.status().is_success() => {}
            Ok(response) => eprintln!(
                "渠道 {} 回复投递失败: HTTP {}",
                channel.id,
                response.status().as_u16()
            ),
            Err(error) => eprintln!("渠道 {} 回复投递失败: {error}", channel.id),
        }
    }
}

async fn list_approvals_handler(
    State(state): State<AppState>,
    Query(params): Query<HashMap<String, String>>,
) -> Result<Json<Value>, AppError> {
    let approvals = approvals::list_approvals(
        &state.inner.pool,
        params.get("status").map(String::as_str),
        params.get("sessionId").map(String::as_str),
        params.get("runId").map(String::as_str),
        params
            .get("limit")
            .and_then(|value| value.parse::<i64>().ok())
            .unwrap_or(100),
    )
    .await
    .map_err(|e| db_error("list approvals", e))?;
    Ok(Json(json!({ "approvals": approvals })))
}

async fn get_approval_handler(
    State(state): State<AppState>,
    Path(id): Path<String>,
) -> Result<Json<Value>, AppError> {
    let approval = approvals::get_approval(&state.inner.pool, &id)
        .await
        .map_err(|e| db_error("get approval", e))?
        .ok_or_else(|| AppError::not_found("APPROVAL_NOT_FOUND", "审批不存在"))?;
    Ok(Json(json!({ "approval": approval })))
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct ApprovalDecisionBody {
    decision: String,
    #[serde(default)]
    scope: Option<String>,
    #[serde(default)]
    note: Option<String>,
}

async fn resume_step_approval(
    state: &AppState,
    approval: &approvals::ApprovalRow,
) -> Result<(), AppError> {
    let row = sqlx::query("SELECT * FROM runs WHERE run_id = ?")
        .bind(&approval.run_id)
        .fetch_optional(&state.inner.pool)
        .await
        .map_err(|e| db_error("load run for step approval", e))?
        .ok_or_else(|| AppError::not_found("RUN_NOT_FOUND", "审批对应的 run 不存在"))?;
    let status: String = row.try_get("status").unwrap_or_default();
    if status != "suspended" {
        return Err(AppError::conflict(
            "STEP_APPROVAL_STALE",
            format!("run 当前状态为 {status}，不在等待审批状态"),
        ));
    }
    let cancel_requested: i64 = row.try_get("cancel_requested").unwrap_or(0);
    if cancel_requested != 0 {
        return Err(AppError::conflict(
            "STEP_APPROVAL_STALE",
            "run 已请求取消，不能继续审批步骤",
        ));
    }
    let session_id: String = row
        .try_get("session_id")
        .map_err(|e| db_error("read run session", e))?;
    let trace_id: Option<String> = row.try_get("trace_id").ok().flatten();
    let current_step_raw: String = row
        .try_get("step_json")
        .map_err(|e| db_error("read run step", e))?;
    let pending_step_raw: Option<String> = row.try_get("pending_step_json").ok().flatten();
    let step_index: i64 = row.try_get("step_index").unwrap_or(0);
    let (mut step, next_step_index): (StepSpec, i64) = if let Some(raw) = pending_step_raw {
        (
            serde_json::from_str(&raw).map_err(|error| {
                eprintln!("解析待审批步骤失败: {error}");
                AppError::internal()
            })?,
            step_index + 1,
        )
    } else {
        (
            serde_json::from_str(&current_step_raw).map_err(|error| {
                eprintln!("解析首个审批步骤失败: {error}");
                AppError::internal()
            })?,
            step_index,
        )
    };
    let attempt_id = new_id("att");
    step.step_run_id = new_id("step");
    let step_id = step.step_id.clone();
    let step_json = serde_json::to_string(&step).map_err(|_| AppError::internal())?;
    let request = build_recovery_run_request(
        state,
        &approval.run_id,
        &session_id,
        trace_id,
        attempt_id.clone(),
        step,
    )
    .await
    .map_err(|message| AppError::conflict("STEP_APPROVAL_RESUME_FAILED", message))?;
    let now = iso_now();
    let updated = sqlx::query(
        "UPDATE runs SET attempt_id = ?, step_json = ?, pending_step_json = NULL, \
         step_index = ?, step_attempt = 0, step_executions = step_executions + 1, \
         status = 'dispatching', provisional_text = '', error_json = NULL, \
         lease_until = NULL, updated_at = ? \
         WHERE run_id = ? AND status = 'suspended' AND cancel_requested = 0 \
         AND output_json IS NULL",
    )
    .bind(&attempt_id)
    .bind(&step_json)
    .bind(next_step_index)
    .bind(&now)
    .bind(&approval.run_id)
    .execute(&state.inner.pool)
    .await
    .map_err(|e| db_error("resume approved step", e))?;
    if updated.rows_affected() == 0 {
        return Err(AppError::conflict(
            "STEP_APPROVAL_STALE",
            "run 状态已变化，无法恢复审批步骤",
        ));
    }
    let _ = approvals::record_audit(
        &state.inner.pool,
        "run",
        "recovered",
        "platform",
        Some(&session_id),
        Some(&approval.run_id),
        Some(&step_id),
        Some(&approval.id),
        json!({
            "reason": "step_approval_granted",
            "stepId": step_id,
            "stepIndex": next_step_index,
            "attemptId": attempt_id,
            "approvalId": approval.id,
        }),
    )
    .await;
    let workdir = session_workdir_path(state, &session_id).await;
    let _ = workspace::set_step_progress(
        &workdir,
        &approval.run_id,
        next_step_index.max(0) as usize,
        "running",
    )
    .await;
    let state_for_dispatch = state.clone();
    let run_id_for_dispatch = approval.run_id.clone();
    tokio::spawn(async move {
        dispatch_to_sidecar(state_for_dispatch, run_id_for_dispatch, request).await;
    });
    Ok(())
}

async fn deny_step_approval(
    state: &AppState,
    approval: &approvals::ApprovalRow,
) -> Result<(), AppError> {
    let step_id = approval
        .tool_name
        .strip_prefix("step_approval:")
        .unwrap_or(&approval.tool_name)
        .to_string();
    let error = Error {
        code: "STEP_APPROVAL_DENIED".into(),
        message: format!("用户拒绝执行步骤「{step_id}」"),
        details: Some(json!({
            "stepId": step_id,
            "approvalId": approval.id,
        })),
        retryable: Some(false),
    };
    let error_json = serde_json::to_string(&error).unwrap_or_else(|_| "{}".into());
    let now = iso_now();
    let updated = sqlx::query(
        "UPDATE runs SET status = 'failed', pending_step_json = NULL, error_json = ?, \
         lease_until = NULL, updated_at = ? \
         WHERE run_id = ? AND status = 'suspended' AND cancel_requested = 0",
    )
    .bind(&error_json)
    .bind(&now)
    .bind(&approval.run_id)
    .execute(&state.inner.pool)
    .await
    .map_err(|e| db_error("deny step approval", e))?;
    if updated.rows_affected() > 0 {
        let _ = approvals::expire_for_run(&state.inner.pool, &approval.run_id, "step_approval_denied").await;
        let _ = approvals::record_audit(
            &state.inner.pool,
            "run",
            "failed",
            "user",
            Some(&approval.session_id),
            Some(&approval.run_id),
            Some(&step_id),
            Some(&approval.id),
            json!({
                "reason": "step_approval_denied",
                "error": {"code": error.code, "message": error.message},
            }),
        )
        .await;
        if let Ok(Some(run)) = fetch_run(&state.inner.pool, &approval.run_id).await {
            let text = format!("⚠️ 运行失败（{}）：{}", error.code, error.message);
            let _ = upsert_assistant_message(state, &run, &text).await;
        }
        let workdir = session_workdir_path(state, &approval.session_id).await;
        let _ = workspace::set_run_status(&workdir, &approval.run_id, "failed").await;
    }
    Ok(())
}

async fn decide_approval_handler(
    State(state): State<AppState>,
    Path(id): Path<String>,
    Json(body): Json<ApprovalDecisionBody>,
) -> Result<Json<Value>, AppError> {
    let approve = match body.decision.as_str() {
        "approve" | "approved" => true,
        "deny" | "denied" => false,
        _ => {
            return Err(AppError::bad_request(
                "INVALID_APPROVAL_DECISION",
                "decision 只能是 approve 或 deny",
            ))
        }
    };
    if let Some(note) = body.note.as_deref() {
        if note.chars().count() > 500 {
            return Err(AppError::bad_request(
                "INVALID_APPROVAL_DECISION",
                "note 不能超过 500 字符",
            ));
        }
    }
    let approved = approve;
    let approval = approvals::decide_approval(
        &state.inner.pool,
        &id,
        approve,
        body.scope.as_deref(),
        body.note.as_deref(),
    )
    .await
    .map_err(|error| match error {
        approvals::DecideError::NotFound => {
            AppError::not_found("APPROVAL_NOT_FOUND", "审批不存在")
        }
        approvals::DecideError::AlreadyDecided(status) => AppError::conflict(
            "APPROVAL_ALREADY_DECIDED",
            format!("审批已处理（{status}）"),
        ),
        approvals::DecideError::Expired(reason) => {
            AppError::conflict("APPROVAL_EXPIRED", format!("审批已过期: {reason}"))
        }
        approvals::DecideError::InvalidScope => AppError::bad_request(
            "INVALID_APPROVAL_SCOPE",
            "scope 只能是 once / session / bot / global",
        ),
        approvals::DecideError::FreshApprovalRequired => AppError::bad_request(
            "FRESH_APPROVAL_REQUIRED",
            "敏感配置变更每次都需要单独批准（仅支持 scope=once）",
        ),
        approvals::DecideError::Db(error) => db_error("decide approval", error),
    })?;
    if approval.tool_name.starts_with("step_approval:") {
        if approved {
            resume_step_approval(&state, &approval).await?;
        } else {
            deny_step_approval(&state, &approval).await?;
        }
        return Ok(Json(json!({ "approval": approval })));
    }
    if approved {
        let followup_state = state.clone();
        let followup_approval = approval.clone();
        tokio::spawn(async move {
            maybe_followup_approval(followup_state, followup_approval).await;
        });
    }
    Ok(Json(json!({ "approval": approval })))
}

async fn maybe_followup_approval(state: AppState, initial: approvals::ApprovalRow) {
    let pool = &state.inner.pool;
    let Some(decided_at) = initial.decided_at.clone() else {
        return;
    };
    let mut approval = initial;
    let wait_deadline = tokio::time::Instant::now() + Duration::from_secs(60);
    loop {
        match approvals::get_approval(pool, &approval.id).await {
            Ok(Some(row)) => approval = row,
            _ => return,
        }
        if approval.status != "approved" || approval.followup_run_id.is_some() {
            return;
        }
        if approval.remember_scope.as_deref() == Some("once") && approval.consumed_at.is_some() {
            return;
        }
        if approvals::tool_retried_since(
            pool,
            &approval.session_id,
            &approval.run_id,
            &approval.tool_name,
            &decided_at,
        )
        .await
        .unwrap_or(false)
        {
            return;
        }
        let run_active = match fetch_run(pool, &approval.run_id).await {
            Ok(Some(run)) => {
                matches!(run.status.as_str(), "dispatching" | "running") && !run.cancel_requested
            }
            Ok(None) => false,
            Err(_) => false,
        };
        if !run_active {
            break;
        }
        if tokio::time::Instant::now() >= wait_deadline {
            return;
        }
        tokio::time::sleep(Duration::from_millis(250)).await;
    }

    let idle_deadline = tokio::time::Instant::now() + Duration::from_secs(10);
    loop {
        let active: Option<String> = sqlx::query_scalar(
            "SELECT run_id FROM runs WHERE session_id = ? \
             AND status IN ('dispatching','running') LIMIT 1",
        )
        .bind(&approval.session_id)
        .fetch_optional(pool)
        .await
        .ok()
        .flatten();
        if active.is_none() {
            break;
        }
        if tokio::time::Instant::now() >= idle_deadline {
            return;
        }
        tokio::time::sleep(Duration::from_millis(200)).await;
    }

    let Ok(Some(current)) = approvals::get_approval(pool, &approval.id).await else {
        return;
    };
    if current.status != "approved" || current.followup_run_id.is_some() {
        return;
    }
    if current.remember_scope.as_deref() == Some("once") && current.consumed_at.is_some() {
        return;
    }
    if approvals::tool_retried_since(
        pool,
        &current.session_id,
        &current.run_id,
        &current.tool_name,
        &decided_at,
    )
    .await
    .unwrap_or(false)
    {
        return;
    }

    let message = format!(
        "用户已在审批卡批准工具 {} 的执行（approvalId={}）。请继续之前的任务：如果该工具尚未执行，请立即使用相同参数重试该工具调用；如果已经执行，请汇总结果。参数预览：{}",
        current.tool_name,
        current.id,
        preview_json(&current.args)
    );
    let mut attempts = 0u32;
    let started = loop {
        match start_run_for_session(&state, &current.session_id, &message).await {
            Err(error) if error.code == "SESSION_BUSY" && attempts < 5 => {
                attempts += 1;
                tokio::time::sleep(Duration::from_millis(300)).await;
            }
            other => break other,
        }
    };
    match started {
        Ok(started) => {
            if let Some(run_id) = started.get("runId").and_then(Value::as_str) {
                let _ = approvals::set_followup_run(pool, &current.id, run_id).await;
                let _ = approvals::record_audit(
                    pool,
                    "approval",
                    "followed_up",
                    "platform",
                    Some(&current.session_id),
                    Some(run_id),
                    Some(&current.tool_name),
                    Some(&current.id),
                    json!({
                        "originalRunId": current.run_id,
                        "scope": current.remember_scope,
                        "argsPreview": preview_json(&current.args)
                    }),
                )
                .await;
            }
        }
        Err(error) => {
            let _ = approvals::record_audit(
                pool,
                "approval",
                "followup_failed",
                "platform",
                Some(&current.session_id),
                Some(&current.run_id),
                Some(&current.tool_name),
                Some(&current.id),
                json!({"code": error.code, "message": error.message}),
            )
            .await;
        }
    }
}

async fn list_grants_handler(State(state): State<AppState>) -> Result<Json<Value>, AppError> {
    let grants = approvals::list_grants(&state.inner.pool)
        .await
        .map_err(|e| db_error("list grants", e))?;
    Ok(Json(json!({ "grants": grants })))
}

async fn delete_grant_handler(
    State(state): State<AppState>,
    Path(id): Path<String>,
) -> Result<Json<Value>, AppError> {
    let grant = approvals::revoke_grant(&state.inner.pool, &id)
        .await
        .map_err(|e| db_error("revoke grant", e))?
        .ok_or_else(|| AppError::not_found("GRANT_NOT_FOUND", "授权不存在"))?;
    let session_id = if grant.scope == "session" {
        Some(grant.scope_id.as_str())
    } else {
        None
    };
    let _ = approvals::record_audit(
        &state.inner.pool,
        "grant",
        "revoked",
        "user",
        session_id,
        None,
        Some(&grant.tool_name),
        None,
        json!({"scope": grant.scope, "scopeId": grant.scope_id, "grantId": grant.id}),
    )
    .await;
    Ok(Json(json!({ "deleted": true })))
}

async fn list_memory_proposals_handler(
    State(state): State<AppState>,
    Query(params): Query<HashMap<String, String>>,
) -> Result<Json<Value>, AppError> {
    let proposals = memory_ext::list_proposals(
        &state.inner.pool,
        params.get("status").map(String::as_str),
        params.get("sessionId").map(String::as_str),
        params
            .get("limit")
            .and_then(|value| value.parse::<i64>().ok())
            .unwrap_or(100),
    )
    .await
    .map_err(|error| db_error("list memory proposals", error))?;
    Ok(Json(json!({ "proposals": proposals })))
}

async fn approve_memory_proposal_handler(
    State(state): State<AppState>,
    Path(id): Path<String>,
) -> Result<Json<Value>, AppError> {
    let (proposal, memory) = memory_ext::approve_proposal(&state.inner.pool, &id)
        .await
        .map_err(|error| match error {
            memory_ext::ApproveError::NotFound => {
                AppError::not_found("MEMORY_PROPOSAL_NOT_FOUND", "记忆提案不存在")
            }
            memory_ext::ApproveError::NotPending(status) => AppError::conflict(
                "MEMORY_PROPOSAL_NOT_PENDING",
                format!("记忆提案已处理（{status}）"),
            ),
            memory_ext::ApproveError::Db(error) => db_error("approve memory proposal", error),
        })?;
    let _ = approvals::record_audit(
        &state.inner.pool,
        "memory",
        "proposal_approved",
        "user",
        Some(&proposal.session_id),
        None,
        None,
        None,
        json!({"proposalId": proposal.id, "memoryId": memory.id, "text": proposal.text}),
    )
    .await;
    Ok(Json(json!({ "proposal": proposal, "memory": memory })))
}

async fn reject_memory_proposal_handler(
    State(state): State<AppState>,
    Path(id): Path<String>,
) -> Result<Json<Value>, AppError> {
    let proposal = memory_ext::get_proposal(&state.inner.pool, &id)
        .await
        .map_err(|error| db_error("get memory proposal", error))?
        .ok_or_else(|| AppError::not_found("MEMORY_PROPOSAL_NOT_FOUND", "记忆提案不存在"))?;
    let rejected = memory_ext::reject_proposal(&state.inner.pool, &id)
        .await
        .map_err(|error| db_error("reject memory proposal", error))?;
    if !rejected {
        return Err(AppError::conflict(
            "MEMORY_PROPOSAL_NOT_PENDING",
            format!("记忆提案已处理（{}）", proposal.status),
        ));
    }
    let _ = approvals::record_audit(
        &state.inner.pool,
        "memory",
        "proposal_rejected",
        "user",
        Some(&proposal.session_id),
        None,
        None,
        None,
        json!({"proposalId": proposal.id, "text": proposal.text}),
    )
    .await;
    Ok(Json(json!({ "rejected": true })))
}

async fn list_background_tasks_handler(
    State(state): State<AppState>,
    Query(params): Query<HashMap<String, String>>,
) -> Result<Json<Value>, AppError> {
    let tasks = background::list_tasks(
        &state.inner.pool,
        params.get("sessionId").map(String::as_str),
        params
            .get("limit")
            .and_then(|value| value.parse::<i64>().ok())
            .unwrap_or(50),
    )
    .await
    .map_err(|error| db_error("list background tasks", error))?;
    Ok(Json(json!({ "tasks": tasks })))
}

async fn get_background_task_handler(
    State(state): State<AppState>,
    Path(id): Path<String>,
) -> Result<Json<Value>, AppError> {
    let task = background::task_view(&state.inner.pool, &id, true)
        .await
        .map_err(|error| db_error("get background task", error))?
        .ok_or_else(|| AppError::not_found("BACKGROUND_TASK_NOT_FOUND", "后台任务不存在"))?;
    Ok(Json(json!({ "task": task })))
}

async fn list_audit_handler(
    State(state): State<AppState>,
    Query(params): Query<HashMap<String, String>>,
) -> Result<Json<Value>, AppError> {
    let entries = approvals::list_audit(
        &state.inner.pool,
        params.get("category").map(String::as_str),
        params.get("sessionId").map(String::as_str),
        params.get("runId").map(String::as_str),
        params
            .get("limit")
            .and_then(|value| value.parse::<i64>().ok())
            .unwrap_or(100),
    )
    .await
    .map_err(|e| db_error("list audit", e))?;
    Ok(Json(json!({ "entries": entries })))
}

async fn routine_scheduler(state: AppState) {
    loop {
        tokio::time::sleep(Duration::from_secs(2)).await;
        if state.inner.shutdown.load(Ordering::Relaxed) {
            return;
        }
        let due = match capabilities::due_routines(&state.inner.pool).await {
            Ok(due) => due,
            Err(error) => {
                eprintln!("例行任务调度查询失败: {error}");
                continue;
            }
        };
        for routine in due {
            let outcome = run_routine_once(&state, &routine).await;
            let (status, error_text) = match &outcome {
                Ok(_) => ("dispatched", None),
                Err(error) => ("failed", Some(error.message.clone())),
            };
            if let Err(error) = capabilities::schedule_next_routine(
                &state.inner.pool,
                &routine,
                status,
                error_text.as_deref(),
            )
            .await
            {
                eprintln!("例行任务 {} 更新下次运行时间失败: {error}", routine.id);
            }
            if let Err(error) = outcome {
                eprintln!("例行任务 {} 运行失败: {} ({})", routine.id, error.message, error.code);
            }
        }
    }
}

async fn api_auth_middleware(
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

async fn check_callback_auth(state: &AppState, headers: &HeaderMap) -> Result<(), AppError> {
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

async fn handle_callback(
    State(state): State<AppState>,
    headers: HeaderMap,
    body: Bytes,
) -> Result<Json<Value>, AppError> {
    check_callback_auth(&state, &headers).await?;
    let event: Value = serde_json::from_slice(&body)
        .map_err(|_| AppError::bad_request("INVALID_PAYLOAD", "回调请求体不是合法 JSON"))?;
    let version = event
        .get("protocolVersion")
        .and_then(Value::as_u64)
        .unwrap_or(0);
    if version != PROTOCOL_VERSION as u64 {
        return Err(AppError::new(
            StatusCode::UNPROCESSABLE_ENTITY,
            "UNSUPPORTED_VERSION",
            format!("仅接受协议版本 {PROTOCOL_VERSION}"),
        ));
    }
    let kind = event
        .get("kind")
        .and_then(Value::as_str)
        .ok_or_else(|| AppError::bad_request("INVALID_PAYLOAD", "缺少 kind"))?
        .to_string();
    let callback_id = event
        .get("callbackId")
        .and_then(Value::as_str)
        .map(str::to_string);
    let canonical_body = serde_json::to_string(&event).map_err(|_| AppError::internal())?;

    let _guard = state.inner.callbacks_lock.lock().await;
    if let Some(cb_id) = callback_id.as_deref() {
        let existing = sqlx::query_as::<_, (String, String)>(
            "SELECT body, response FROM callbacks WHERE callback_id = ?",
        )
        .bind(cb_id)
        .fetch_optional(&state.inner.pool)
        .await
        .map_err(|e| db_error("check callback idempotency", e))?;
        if let Some((stored_body, stored_response)) = existing {
            if stored_body != canonical_body {
                return Err(AppError::conflict(
                    "IDEMPOTENCY_CONFLICT",
                    "同一 callbackId 携带了不同请求体",
                ));
            }
            let value: Value = serde_json::from_str(&stored_response)
                .map_err(|_| AppError::internal())?;
            return Ok(Json(value));
        }
    }

    let response = process_callback_event(&state, &kind, &event, callback_id.as_deref()).await?;
    let response_text = serde_json::to_string(&response).map_err(|_| AppError::internal())?;
    if let Some(cb_id) = callback_id.as_deref() {
        sqlx::query(
            "INSERT INTO callbacks(callback_id, kind, body, response, created_at) \
             VALUES(?, ?, ?, ?, ?)",
        )
        .bind(cb_id)
        .bind(&kind)
        .bind(&canonical_body)
        .bind(&response_text)
        .bind(iso_now())
        .execute(&state.inner.pool)
        .await
        .map_err(|e| db_error("store callback receipt", e))?;
    }
    Ok(Json(response))
}

async fn load_and_verify_run(
    state: &AppState,
    event: &Value,
) -> Result<RunRow, AppError> {
    let run_id = event
        .get("runId")
        .and_then(Value::as_str)
        .ok_or_else(|| AppError::bad_request("INVALID_PAYLOAD", "缺少 runId"))?;
    let attempt_id = event
        .get("attemptId")
        .and_then(Value::as_str)
        .ok_or_else(|| AppError::bad_request("INVALID_PAYLOAD", "缺少 attemptId"))?;
    let run = fetch_run(&state.inner.pool, run_id)
        .await
        .map_err(|e| db_error("load run for callback", e))?
        .ok_or_else(|| AppError::not_found("RUN_NOT_FOUND", "回调对应的 run 不存在"))?;
    if run.attempt_id != attempt_id {
        return Err(AppError::conflict("STALE_ATTEMPT", "回调的 attemptId 不是当前 attempt"));
    }
    if let Some(step_run_id) = event.get("stepRunId").and_then(Value::as_str) {
        let step = run.step()?;
        if step.step_run_id != step_run_id {
            return Err(AppError::conflict("STEP_RUN_MISMATCH", "回调的 stepRunId 不匹配"));
        }
    }
    if let Some(session_id) = event.get("sessionId").and_then(Value::as_str) {
        if run.session_id != session_id {
            return Err(AppError::conflict("SESSION_MISMATCH", "回调的 sessionId 不匹配"));
        }
    }
    Ok(run)
}

fn callback_id_for(event_callback_id: Option<&str>) -> String {
    event_callback_id
        .map(str::to_string)
        .unwrap_or_else(|| new_id("cb"))
}

fn ok_receipt(callback_id: &str) -> CallbackReceipt {
    CallbackReceipt {
        protocol_version: PROTOCOL_VERSION,
        callback_id: callback_id.to_string(),
        ack: Some(true),
        result: None,
        error: None,
        step_action: None,
        lease_until: None,
        command: None,
    }
}

async fn process_callback_event(
    state: &AppState,
    kind: &str,
    event: &Value,
    callback_id: Option<&str>,
) -> Result<Value, AppError> {
    match kind {
        KIND_TURN => handle_turn(state, event, callback_id).await,
        KIND_STEP_COMPLETED => handle_step_completed(state, event, callback_id).await,
        KIND_TOOL_CALL => handle_tool_call_traced(state, event, callback_id).await,
        KIND_HEARTBEAT => handle_heartbeat(state, event).await,
        KIND_SETTLED => handle_settled(state, event, callback_id).await,
        other => Err(AppError::bad_request(
            "UNSUPPORTED_CALLBACK_KIND",
            format!("不支持的回调事件类型: {other}"),
        )),
    }
}

async fn handle_turn(
    state: &AppState,
    event: &Value,
    callback_id: Option<&str>,
) -> Result<Value, AppError> {
    let run = load_and_verify_run(state, event).await?;
    if run.is_terminal() {
        return Err(AppError::conflict("RUN_TERMINAL", "run 已收尾，不再接收 turn 事件"));
    }
    let turn: TurnEvent = serde_json::from_value(event.clone())
        .map_err(|e| AppError::bad_request("INVALID_PAYLOAD", format!("turn 事件格式错误: {e}")))?;
    let turn_key = format!(
        "turn:{}:{}:{}",
        run.run_id,
        run.attempt_id,
        turn.step_run_id.as_deref().unwrap_or("step")
    );
    let now = iso_now();
    let update = sqlx::query(
        "UPDATE runs SET provisional_text = provisional_text || ?, \
         agent_session_id = COALESCE(?, agent_session_id), \
         status = CASE WHEN status = 'dispatching' THEN 'running' ELSE status END, \
         updated_at = ? WHERE run_id = ?",
    )
    .bind(turn.text.unwrap_or_default())
    .bind(turn.agent_session_id)
    .bind(&now)
    .bind(&run.run_id)
    .execute(&state.inner.pool)
    .await
    .map_err(|e| db_error("apply turn", e))?;
    if update.rows_affected() == 0 {
        return Err(AppError::conflict("RUN_TERMINAL", "run 已收尾"));
    }
    record_run_event(
        &state.inner.pool,
        &run.session_id,
        &run.run_id,
        Some(&turn_key),
        "thinking",
        "running",
        None,
        Some("模型正在思考并生成回答…"),
        None,
        None,
        None,
    )
    .await;
    let receipt = ok_receipt(&callback_id_for(callback_id));
    serde_json::to_value(receipt).map_err(|_| AppError::internal())
}

fn step_action_receipt_full(
    callback_id: String,
    action: StepActionAction,
    step: Option<StepSpec>,
    error: Option<Error>,
) -> Result<Value, AppError> {
    let receipt = CallbackReceipt {
        protocol_version: PROTOCOL_VERSION,
        callback_id,
        ack: None,
        result: None,
        error: error.clone(),
        step_action: Some(StepAction {
            action,
            step,
            result: None,
            error,
            wait_id: None,
        }),
        lease_until: None,
        command: None,
    };
    serde_json::to_value(receipt).map_err(|_| AppError::internal())
}

fn step_action_receipt(
    callback_id: String,
    action: StepActionAction,
    error: Option<Error>,
) -> Result<Value, AppError> {
    step_action_receipt_full(callback_id, action, None, error)
}

async fn fail_step_output(
    state: &AppState,
    run: &RunRow,
    now: &str,
    usage_json: Option<&str>,
    callback_id: &str,
    error: Error,
) -> Result<Value, AppError> {
    let error_text = serde_json::to_string(&error).unwrap_or_else(|_| "{}".into());
    sqlx::query(
        "UPDATE runs SET error_json = ?, usage_json = COALESCE(?, usage_json), updated_at = ? \
         WHERE run_id = ? AND status IN ('dispatching','running')",
    )
    .bind(&error_text)
    .bind(usage_json)
    .bind(now)
    .bind(&run.run_id)
    .execute(&state.inner.pool)
    .await
    .map_err(|e| db_error("store step failure", e))?;
    step_action_receipt(callback_id.to_string(), StepActionAction::Fail, Some(error))
}

async fn maybe_retry_step(
    state: &AppState,
    run: &RunRow,
    step: &StepSpec,
    now: &str,
    usage_json: Option<&str>,
    callback_id: &str,
) -> Result<Option<Value>, AppError> {
    let Some(retry) = step.retry.as_ref() else {
        return Ok(None);
    };
    let max_attempts = retry.max_attempts.unwrap_or(1).max(1);
    let attempt: i64 = sqlx::query_scalar("SELECT step_attempt FROM runs WHERE run_id = ?")
        .bind(&run.run_id)
        .fetch_optional(&state.inner.pool)
        .await
        .map_err(|e| db_error("read step attempt", e))?
        .unwrap_or(0);
    if (attempt + 1) as u32 >= max_attempts {
        return Ok(None);
    }
    let mut next_step = step.clone();
    next_step.step_run_id = new_id("step");
    let step_json = serde_json::to_string(&next_step).map_err(|_| AppError::internal())?;
    let lease_seconds = state.inner.settings.read().await.runtime.lease_seconds;
    let lease_until = iso_seconds(Utc::now() + ChronoDuration::seconds(lease_seconds as i64));
    sqlx::query(
        "UPDATE runs SET step_json = ?, step_attempt = step_attempt + 1, \
         provisional_text = '', output_json = NULL, error_json = NULL, \
         usage_json = COALESCE(?, usage_json), lease_until = ?, updated_at = ?, \
         status = CASE WHEN status = 'dispatching' THEN 'running' ELSE status END \
         WHERE run_id = ? AND status IN ('dispatching','running')",
    )
    .bind(&step_json)
    .bind(usage_json)
    .bind(&lease_until)
    .bind(now)
    .bind(&run.run_id)
    .execute(&state.inner.pool)
    .await
    .map_err(|e| db_error("schedule step retry", e))?;
    Ok(Some(step_action_receipt_full(
        callback_id.to_string(),
        StepActionAction::Retry,
        Some(next_step),
        None,
    )?))
}

async fn record_run_usage(state: &AppState, run: &RunRow, usage_json: Option<&str>) {
    let Some(usage_json) = usage_json else {
        return;
    };
    let settings = state.inner.settings.read().await.clone();
    let resolved =
        advanced::resolve_runtime(&state.inner.pool, &settings, None, None).await;
    let bot_id: Option<String> = sqlx::query_scalar("SELECT bot_id FROM sessions WHERE id = ?")
        .bind(&run.session_id)
        .fetch_optional(&state.inner.pool)
        .await
        .ok()
        .flatten();
    let _ = advanced::record_usage(
        &state.inner.pool,
        &run.run_id,
        &run.session_id,
        bot_id.as_deref(),
        &resolved.engine,
        resolved.model_id.as_deref(),
        Some(usage_json),
        resolved.input_price_micros_per_1k,
        resolved.output_price_micros_per_1k,
    )
    .await;
}

fn step_action_suspend_receipt(callback_id: String, wait_id: String) -> Result<Value, AppError> {
    let receipt = CallbackReceipt {
        protocol_version: PROTOCOL_VERSION,
        callback_id,
        ack: None,
        result: None,
        error: None,
        step_action: Some(StepAction {
            action: StepActionAction::Suspend,
            step: None,
            result: None,
            error: None,
            wait_id: Some(wait_id),
        }),
        lease_until: None,
        command: None,
    };
    serde_json::to_value(receipt).map_err(|_| AppError::internal())
}

async fn handle_step_completed(
    state: &AppState,
    event: &Value,
    callback_id: Option<&str>,
) -> Result<Value, AppError> {
    let run = load_and_verify_run(state, event).await?;
    if run.is_terminal() {
        return Err(AppError::conflict("RUN_TERMINAL", "run 已收尾，不再裁决步骤"));
    }
    let completed: StepCompletedEvent = serde_json::from_value(event.clone()).map_err(|e| {
        AppError::bad_request("INVALID_PAYLOAD", format!("step_completed 事件格式错误: {e}"))
    })?;
    let cb_id = callback_id_for(callback_id);
    let now = iso_now();
    let usage_json = completed
        .usage
        .as_ref()
        .and_then(|u| serde_json::to_string(u).ok());
    let lease_seconds = state.inner.settings.read().await.runtime.lease_seconds;
    let step = run.step()?;

    match completed.status {
        StepCompletedEventStatus::Submitted => {
            let Some(output) = completed.output.clone() else {
                let error = Error {
                    code: "OUTPUT_MISSING".into(),
                    message: "step_completed.status=submitted 但未携带 output".into(),
                    details: None,
                    retryable: Some(false),
                };
                if let Some(receipt) = maybe_retry_step(
                    state,
                    &run,
                    &step,
                    &now,
                    usage_json.as_deref(),
                    &cb_id,
                )
                .await?
                {
                    return Ok(receipt);
                }
                return fail_step_output(
                    state,
                    &run,
                    &now,
                    usage_json.as_deref(),
                    &cb_id,
                    error,
                )
                .await;
            };
            if let Err(details) = validate_output(&step.output_schema, &output) {
                let error = Error {
                    code: "OUTPUT_SCHEMA_MISMATCH".into(),
                    message: "步骤产出不符合 outputSchema".into(),
                    details: Some(json!({ "violations": details })),
                    retryable: Some(false),
                };
                if let Some(receipt) = maybe_retry_step(
                    state,
                    &run,
                    &step,
                    &now,
                    usage_json.as_deref(),
                    &cb_id,
                )
                .await?
                {
                    return Ok(receipt);
                }
                return fail_step_output(
                    state,
                    &run,
                    &now,
                    usage_json.as_deref(),
                    &cb_id,
                    error,
                )
                .await;
            }

            let task_policy = fetch_task_policy(&state.inner.pool, &run.session_id).await?;
            let workdir = session_workdir_path(state, &run.session_id).await;
            let meta = sqlx::query(
                "SELECT workflow_json, step_index, step_outputs_json, step_executions \
                 FROM runs WHERE run_id = ?",
            )
            .bind(&run.run_id)
            .fetch_optional(&state.inner.pool)
            .await
            .map_err(|e| db_error("read run workflow", e))?;
            let (workflow_raw, step_index, outputs_raw, step_executions): (
                Option<String>,
                i64,
                Option<String>,
                i64,
            ) = match meta {
                Some(row) => (
                    row.try_get("workflow_json").ok().flatten(),
                    row.try_get("step_index").unwrap_or(0),
                    row.try_get("step_outputs_json").ok().flatten(),
                    row.try_get("step_executions").unwrap_or(0),
                ),
                None => (None, 0, None, 0),
            };
            let workflow = parse_workflow_json(workflow_raw.as_deref());
            let next_index = (step_index.max(0) as usize) + 1;
            if next_index < workflow.len() {
                if let Some(max_steps) = task_policy.as_ref().and_then(|policy| policy.max_steps) {
                    let next_executions = step_executions + 1;
                    if next_executions > max_steps as i64 {
                        let error = Error {
                            code: "TASK_MAX_STEPS_EXCEEDED".into(),
                            message: format!(
                                "任务步骤执行次数已达上限（maxSteps={max_steps}）"
                            ),
                            details: Some(json!({
                                "maxSteps": max_steps,
                                "stepExecutions": step_executions,
                            })),
                            retryable: Some(false),
                        };
                        let _ = approvals::record_audit(
                            &state.inner.pool,
                            "task",
                            "limit_exceeded",
                            "platform",
                            Some(&run.session_id),
                            Some(&run.run_id),
                            None,
                            None,
                            json!({
                                "limit": "maxSteps",
                                "maxSteps": max_steps,
                                "stepExecutions": step_executions,
                            }),
                        )
                        .await;
                        let _ = workspace::set_run_status(&workdir, &run.run_id, "failed").await;
                        return fail_step_output(
                            state,
                            &run,
                            &now,
                            usage_json.as_deref(),
                            &cb_id,
                            error,
                        )
                        .await;
                    }
                }
                let mut next_step = build_workflow_step(
                    &workflow[next_index],
                    new_id("step"),
                    &step.tools,
                    &run.instruction,
                    Some(&output),
                )?;
                let next_step_id = next_step.step_id.clone();
                let mut outputs: Vec<Value> = outputs_raw
                    .as_deref()
                    .and_then(|raw| serde_json::from_str(raw).ok())
                    .unwrap_or_default();
                outputs.push(json!({
                    "stepId": step.step_id,
                    "stepRunId": completed.step_run_id,
                    "output": output
                }));
                let outputs_json =
                    serde_json::to_string(&outputs).map_err(|_| AppError::internal())?;
                let _ = workspace::record_step_completed(
                    &workdir,
                    &run.session_id,
                    &run.run_id,
                    &workflow,
                    &step.step_id,
                    &step.stage_id,
                    &completed.step_run_id,
                    &output,
                    Some(next_index),
                )
                .await;
                let context =
                    workspace::stage_context_for_step(&workdir, &run.run_id, next_index).await;
                if !context.is_empty() {
                    next_step.instruction =
                        format!("{}\n\n{}", next_step.instruction.trim_end(), context);
                }
                let step_json =
                    serde_json::to_string(&next_step).map_err(|_| AppError::internal())?;
                let needs_step_approval = task_policy
                    .as_ref()
                    .map(|policy| policy.requires_approval(&next_step_id))
                    .unwrap_or(false);
                if needs_step_approval {
                    let approval_bot_id = sqlx::query("SELECT bot_id FROM sessions WHERE id = ?")
                        .bind(&run.session_id)
                        .fetch_optional(&state.inner.pool)
                        .await
                        .ok()
                        .flatten()
                        .and_then(|row| row.try_get::<Option<String>, _>("bot_id").ok().flatten())
                        .unwrap_or_else(|| "pi".into());
                    let approval_prompt = task_policy
                        .as_ref()
                        .and_then(|policy| policy.approval_prompt.clone())
                        .unwrap_or_default();
                    let approval = approvals::request_step_approval(
                        &state.inner.pool,
                        &run.run_id,
                        &run.session_id,
                        &approval_bot_id,
                        &next_step_id,
                        next_index,
                        &approval_prompt,
                    )
                    .await
                    .map_err(|e| db_error("request step approval", e))?;
                    let updated = sqlx::query(
                        "UPDATE runs SET pending_step_json = ?, step_outputs_json = ?, \
                         output_json = NULL, provisional_text = '', error_json = NULL, \
                         usage_json = COALESCE(?, usage_json), lease_until = NULL, \
                         updated_at = ?, status = 'suspended' \
                         WHERE run_id = ? AND status IN ('dispatching','running')",
                    )
                    .bind(&step_json)
                    .bind(&outputs_json)
                    .bind(usage_json.as_deref())
                    .bind(&now)
                    .bind(&run.run_id)
                    .execute(&state.inner.pool)
                    .await
                    .map_err(|e| db_error("suspend run for step approval", e))?;
                    if updated.rows_affected() == 0 {
                        return Err(AppError::conflict(
                            "RUN_STATE_CHANGED",
                            "run 状态已变化，无法进入审批等待",
                        ));
                    }
                    let _ = workspace::set_step_progress(
                        &workdir,
                        &run.run_id,
                        next_index,
                        "waiting_approval",
                    )
                    .await;
                    let _ = approvals::record_audit(
                        &state.inner.pool,
                        "step_approval",
                        "requested",
                        "platform",
                        Some(&run.session_id),
                        Some(&run.run_id),
                        Some(&next_step_id),
                        Some(&approval.id),
                        json!({
                            "stepId": next_step_id,
                            "stepIndex": next_index,
                            "prompt": approval_prompt,
                        }),
                    )
                    .await;
                    return step_action_suspend_receipt(cb_id, approval.id);
                }
                let lease_until =
                    iso_seconds(Utc::now() + ChronoDuration::seconds(lease_seconds as i64));
                sqlx::query(
                    "UPDATE runs SET step_json = ?, step_index = ?, step_attempt = 0, \
                     pending_step_json = NULL, step_executions = step_executions + 1, \
                     step_outputs_json = ?, output_json = NULL, provisional_text = '', \
                     error_json = NULL, usage_json = COALESCE(?, usage_json), lease_until = ?, \
                     updated_at = ?, \
                     status = CASE WHEN status = 'dispatching' THEN 'running' ELSE status END \
                     WHERE run_id = ? AND status IN ('dispatching','running')",
                )
                .bind(&step_json)
                .bind(next_index as i64)
                .bind(&outputs_json)
                .bind(usage_json.as_deref())
                .bind(&lease_until)
                .bind(&now)
                .bind(&run.run_id)
                .execute(&state.inner.pool)
                .await
                .map_err(|e| db_error("advance run step", e))?;
                return step_action_receipt_full(
                    cb_id,
                    StepActionAction::Next,
                    Some(next_step),
                    None,
                );
            }

            let output_json = serde_json::to_string(&output).map_err(|_| AppError::internal())?;
            let mut outputs: Vec<Value> = outputs_raw
                .as_deref()
                .and_then(|raw| serde_json::from_str(raw).ok())
                .unwrap_or_default();
            outputs.push(json!({
                "stepId": step.step_id,
                "stepRunId": completed.step_run_id,
                "output": output
            }));
            let outputs_json = serde_json::to_string(&outputs).map_err(|_| AppError::internal())?;
            let lease_until =
                iso_seconds(Utc::now() + ChronoDuration::seconds(lease_seconds as i64));
            let updated = sqlx::query(
                "UPDATE runs SET output_json = ?, step_outputs_json = ?, \
                 pending_step_json = NULL, \
                 usage_json = COALESCE(?, usage_json), \
                 lease_until = ?, updated_at = ?, \
                 status = CASE WHEN status = 'dispatching' THEN 'running' ELSE status END \
                 WHERE run_id = ? AND status IN ('dispatching','running')",
            )
            .bind(&output_json)
            .bind(&outputs_json)
            .bind(usage_json.as_deref())
            .bind(&lease_until)
            .bind(&now)
            .bind(&run.run_id)
            .execute(&state.inner.pool)
            .await
            .map_err(|e| db_error("store step output", e))?;
            if updated.rows_affected() > 0 {
                let _ = workspace::record_step_completed(
                    &workdir,
                    &run.session_id,
                    &run.run_id,
                    &workflow,
                    &step.step_id,
                    &step.stage_id,
                    &completed.step_run_id,
                    &output,
                    None,
                )
                .await;
                upsert_assistant_message(state, &run, &output_to_text(&output)).await?;
            }
            record_run_usage(state, &run, usage_json.as_deref()).await;
            step_action_receipt(cb_id, StepActionAction::Finish, None)
        }
        StepCompletedEventStatus::MissingOutput => {
            let error = completed.error.clone().unwrap_or(Error {
                code: "MISSING_OUTPUT".into(),
                message: "引擎结束但未交付合法结构化输出".into(),
                details: None,
                retryable: Some(false),
            });
            if let Some(receipt) = maybe_retry_step(
                state,
                &run,
                &step,
                &now,
                usage_json.as_deref(),
                &cb_id,
            )
            .await?
            {
                return Ok(receipt);
            }
            let error_text = serde_json::to_string(&error).unwrap_or_else(|_| "{}".into());
            sqlx::query(
                "UPDATE runs SET error_json = ?, usage_json = COALESCE(?, usage_json), \
                 updated_at = ? WHERE run_id = ? AND status IN ('dispatching','running')",
            )
            .bind(&error_text)
            .bind(&usage_json)
            .bind(&now)
            .bind(&run.run_id)
            .execute(&state.inner.pool)
            .await
            .map_err(|e| db_error("store missing output", e))?;
            let interim = if run.provisional_text.trim().is_empty() {
                "（未交付符合要求的结构化结果）".to_string()
            } else {
                run.provisional_text.clone()
            };
            upsert_assistant_message(state, &run, &interim).await?;
            record_run_usage(state, &run, usage_json.as_deref()).await;
            step_action_receipt(cb_id, StepActionAction::Fail, Some(error))
        }
    }
}

enum ApprovalCheck {
    Allowed(Option<&'static str>),
    Blocked(Error),
}

fn preview_json_limit(value: &Value, max_chars: usize) -> String {
    let text = serde_json::to_string(value).unwrap_or_else(|_| value.to_string());
    if text.chars().count() > max_chars {
        let mut out: String = text.chars().take(max_chars).collect();
        out.push('…');
        out
    } else {
        text
    }
}

fn preview_json(value: &Value) -> String {
    preview_json_limit(value, 500)
}

#[allow(clippy::too_many_arguments)]
async fn record_run_event(
    pool: &SqlitePool,
    session_id: &str,
    run_id: &str,
    dedupe_key: Option<&str>,
    kind: &str,
    status: &str,
    tool_name: Option<&str>,
    text: Option<&str>,
    args: Option<&Value>,
    result: Option<&Value>,
    error: Option<&Value>,
) {
    let args_json = args.map(|value| preview_json_limit(value, 2000));
    let result_json = result.map(|value| preview_json_limit(value, 2000));
    let error_json = error.map(|value| preview_json_limit(value, 1000));
    let _ = sqlx::query(
        "INSERT INTO run_events(session_id, run_id, dedupe_key, kind, status, tool_name, \
         text, args_json, result_json, error_json, created_at) \
         VALUES(?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11) \
         ON CONFLICT(dedupe_key) DO UPDATE SET \
         status = excluded.status, \
         tool_name = COALESCE(excluded.tool_name, run_events.tool_name), \
         text = COALESCE(excluded.text, run_events.text), \
         args_json = COALESCE(excluded.args_json, run_events.args_json), \
         result_json = COALESCE(excluded.result_json, run_events.result_json), \
         error_json = COALESCE(excluded.error_json, run_events.error_json)",
    )
    .bind(session_id)
    .bind(run_id)
    .bind(dedupe_key)
    .bind(kind)
    .bind(status)
    .bind(tool_name)
    .bind(text)
    .bind(args_json)
    .bind(result_json)
    .bind(error_json)
    .bind(iso_now())
    .execute(pool)
    .await;
}

async fn handle_tool_call_traced(
    state: &AppState,
    event: &Value,
    callback_id: Option<&str>,
) -> Result<Value, AppError> {
    let run_id = event
        .get("runId")
        .and_then(Value::as_str)
        .map(str::to_string);
    let session_hint = event
        .get("sessionId")
        .and_then(Value::as_str)
        .map(str::to_string);
    let tool_name = event
        .get("toolName")
        .and_then(Value::as_str)
        .map(str::to_string);
    let args = event.get("args").cloned();
    let cb_id = callback_id_for(callback_id);
    let outcome = handle_tool_call(state, event, callback_id).await;
    if let Some(run_id) = run_id {
        let session_id = match session_hint {
            Some(session_id) if !session_id.is_empty() => Some(session_id),
            _ => sqlx::query_scalar("SELECT session_id FROM runs WHERE run_id = ?")
                .bind(&run_id)
                .fetch_optional(&state.inner.pool)
                .await
                .ok()
                .flatten(),
        };
        if let Some(session_id) = session_id {
            let tool = tool_name.as_deref().unwrap_or("unknown");
            let key = format!("tool:{}:{}", run_id, cb_id);
            match &outcome {
                Ok(value) => {
                    let result = value.get("result").filter(|value| !value.is_null());
                    let error = value.get("error").filter(|value| !value.is_null());
                    let status = if error.is_none() && result.is_some() {
                        "completed"
                    } else if let Some(code) = error
                        .and_then(|value| value.get("code"))
                        .and_then(Value::as_str)
                    {
                        match code {
                            "APPROVAL_REQUIRED" => "approval_required",
                            "TOOL_DENIED" | "TOOL_NOT_ALLOWED" => "denied",
                            _ => "failed",
                        }
                    } else {
                        "failed"
                    };
                    record_run_event(
                        &state.inner.pool,
                        &session_id,
                        &run_id,
                        Some(&key),
                        "tool",
                        status,
                        Some(tool),
                        None,
                        args.as_ref(),
                        result,
                        error,
                    )
                    .await;
                }
                Err(error) => {
                    let error_value = json!({
                        "code": error.code,
                        "message": error.message,
                        "details": error.details,
                    });
                    record_run_event(
                        &state.inner.pool,
                        &session_id,
                        &run_id,
                        Some(&key),
                        "tool",
                        "failed",
                        Some(tool),
                        None,
                        args.as_ref(),
                        None,
                        Some(&error_value),
                    )
                    .await;
                }
            }
        }
    }
    outcome
}

async fn check_tool_approval(
    state: &AppState,
    run: &RunRow,
    tool_name: &str,
    args: &Value,
    callback_id: &str,
    approval_principal: &str,
    fresh_only: bool,
) -> Result<ApprovalCheck, AppError> {
    let outcome = if fresh_only {
        approvals::authorize_fresh(
            &state.inner.pool,
            &run.run_id,
            &run.session_id,
            approval_principal,
            tool_name,
            args,
            Some(callback_id),
        )
        .await
    } else {
        approvals::authorize(
            &state.inner.pool,
            &run.run_id,
            &run.session_id,
            approval_principal,
            tool_name,
            args,
            Some(callback_id),
        )
        .await
    }
    .map_err(|error| db_error("authorize tool call", error))?;
    match outcome {
        approvals::GateOutcome::Allowed { via, grant_id } => {
            let _ = approvals::record_audit(
                &state.inner.pool,
                "tool",
                "auto_allowed",
                "policy",
                Some(&run.session_id),
                Some(&run.run_id),
                Some(tool_name),
                None,
                json!({"via": via, "grantId": grant_id}),
            )
            .await;
            Ok(ApprovalCheck::Allowed(Some(via)))
        }
        approvals::GateOutcome::ApprovalRequired { approval, created } => {
            if created {
                let _ = approvals::record_audit(
                    &state.inner.pool,
                    "approval",
                    "requested",
                    "platform",
                    Some(&run.session_id),
                    Some(&run.run_id),
                    Some(tool_name),
                    Some(&approval.id),
                    json!({
                        "argsPreview": preview_json(args),
                        "callbackId": callback_id,
                        "botId": approval.bot_id
                    }),
                )
                .await;
            }
            let _ = approvals::record_audit(
                &state.inner.pool,
                "tool",
                "approval_required",
                "platform",
                Some(&run.session_id),
                Some(&run.run_id),
                Some(tool_name),
                Some(&approval.id),
                json!({"created": created}),
            )
            .await;
            Ok(ApprovalCheck::Blocked(Error {
                code: "APPROVAL_REQUIRED".into(),
                message: format!("工具 {tool_name} 需要用户批准；允许后请重试同一工具调用"),
                details: Some(json!({
                    "approvalId": approval.id,
                    "toolName": tool_name,
                    "runId": run.run_id,
                    "sessionId": run.session_id,
                    "status": "pending",
                    "argsPreview": preview_json(args)
                })),
                retryable: Some(true),
            }))
        }
        approvals::GateOutcome::Denied { approval_id } => {
            let _ = approvals::record_audit(
                &state.inner.pool,
                "tool",
                "denied",
                "user",
                Some(&run.session_id),
                Some(&run.run_id),
                Some(tool_name),
                Some(&approval_id),
                json!({"reason": "user_denied"}),
            )
            .await;
            Ok(ApprovalCheck::Blocked(Error {
                code: "TOOL_DENIED".into(),
                message: format!("用户已拒绝工具 {tool_name} 的执行"),
                details: Some(json!({"approvalId": approval_id})),
                retryable: Some(false),
            }))
        }
    }
}

async fn handle_tool_call(
    state: &AppState,
    event: &Value,
    callback_id: Option<&str>,
) -> Result<Value, AppError> {
    let run = load_and_verify_run(state, event).await?;
    let call: ToolCallEvent = serde_json::from_value(event.clone()).map_err(|e| {
        AppError::bad_request("INVALID_PAYLOAD", format!("tool_call 事件格式错误: {e}"))
    })?;
    let cb_id = callback_id_for(callback_id);
    let mut response = ToolResultEvent {
        protocol_version: PROTOCOL_VERSION,
        kind: "tool_result".into(),
        run_id: run.run_id.clone(),
        attempt_id: run.attempt_id.clone(),
        step_run_id: call.step_run_id.clone(),
        trace_id: call.trace_id.clone(),
        callback_id: Some(cb_id.clone()),
        session_id: call.session_id.clone(),
        tool_name: Some(call.tool_name.clone()),
        result: None,
        error: None,
    };
    if run.is_terminal() || run.cancel_requested {
        response.error = Some(tools::tool_error(
            "RUN_NOT_ACTIVE",
            "run 正在结束或已取消，工具不再执行",
            false,
        ));
        return serde_json::to_value(response).map_err(|_| AppError::internal());
    }

    const FORBIDDEN_KEYS: [&str; 7] = [
        "runId",
        "attemptId",
        "stepRunId",
        "sessionId",
        "callbackId",
        "callbackUrl",
        "traceId",
    ];
    if let Some(obj) = call.args.as_object() {
        if let Some(key) = FORBIDDEN_KEYS.iter().find(|k| obj.contains_key(**k)) {
            response.error = Some(tools::tool_error(
                "TOOL_ARGS_FORBIDDEN",
                format!("工具入参不得携带执行标识或回调地址: {key}"),
                true,
            ));
            return serde_json::to_value(response).map_err(|_| AppError::internal());
        }
    }

    let step = run.step()?;
    let declared = step.tools.iter().any(|t| t.name == call.tool_name);
    if !declared {
        response.error = Some(tools::tool_error(
            "TOOL_NOT_DECLARED",
            format!("工具未在本步声明: {}", call.tool_name),
            false,
        ));
        return serde_json::to_value(response).map_err(|_| AppError::internal());
    }
    let defs = tools::build_tools();
    let settings = state.inner.settings.read().await.clone();
    let session_row = sqlx::query(
        "SELECT bot_id, group_id, workdir FROM sessions WHERE id = ?",
    )
    .bind(&run.session_id)
    .fetch_optional(&state.inner.pool)
    .await
    .map_err(|e| db_error("load session for tool", e))?;
    let bot_id: Option<String> = session_row
        .as_ref()
        .and_then(|row| row.try_get("bot_id").ok().flatten());
    let group_id: Option<String> = session_row
        .as_ref()
        .and_then(|row| row.try_get("group_id").ok().flatten());
    let session_workdir: Option<String> = session_row
        .as_ref()
        .and_then(|row| row.try_get("workdir").ok().flatten());
    let overrides =
        capabilities::permission_overrides(&state.inner.pool, bot_id.as_deref(), group_id.as_deref())
            .await
            .unwrap_or_else(|_| json!({}));
    let approval_principal = bot_id
        .clone()
        .or_else(|| group_id.clone())
        .unwrap_or_else(|| "pi".to_string());
    let category = tools::tool_category(&call.tool_name);
    let tool_override = overrides
        .get(&call.tool_name)
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .unwrap_or("");
    let category_override = overrides
        .get(category)
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .unwrap_or("");
    let category_policy = settings
        .policy
        .category_permissions
        .get(category)
        .map(String::as_str)
        .unwrap_or("");
    let override_mode = if !tool_override.is_empty() {
        tool_override
    } else if !category_override.is_empty() {
        category_override
    } else {
        category_policy
    };

    if call.tool_name.starts_with("mcp__") {
        let (mcp_mode, mcp_explicit) =
            effective_mcp_mode(&settings, &overrides, &call.tool_name);
        if mcp_mode == "never" {
            let _ = approvals::record_audit(
                &state.inner.pool,
                "tool",
                "not_allowed",
                "policy",
                Some(&run.session_id),
                Some(&run.run_id),
                Some(&call.tool_name),
                None,
                json!({"mcpPermission": mcp_mode, "override": override_mode}),
            )
            .await;
            response.error = Some(tools::tool_error(
                "TOOL_NOT_ALLOWED",
                format!("MCP 工具权限未允许: {}", call.tool_name),
                false,
            ));
            return serde_json::to_value(response).map_err(|_| AppError::internal());
        }
        let Some(rest) = call.tool_name.strip_prefix("mcp__") else {
            response.error = Some(tools::tool_error("TOOL_NOT_REGISTERED", "无效的 MCP 工具名", false));
            return serde_json::to_value(response).map_err(|_| AppError::internal());
        };
        let Some((server_id, tool_name)) = rest.split_once("__") else {
            response.error = Some(tools::tool_error("TOOL_NOT_REGISTERED", "无效的 MCP 工具名", false));
            return serde_json::to_value(response).map_err(|_| AppError::internal());
        };
        let server = capabilities::get_mcp_server(&state.inner.pool, server_id)
            .await
            .map_err(|e| db_error("load mcp server", e))?;
        let Some(server) = server else {
            response.error = Some(tools::tool_error("TOOL_NOT_REGISTERED", "MCP server 不存在", false));
            return serde_json::to_value(response).map_err(|_| AppError::internal());
        };
        if !server.enabled {
            response.error = Some(tools::tool_error("TOOL_NOT_ALLOWED", "MCP server 已停用", false));
            return serde_json::to_value(response).map_err(|_| AppError::internal());
        }
        let read_only = step
            .tools
            .iter()
            .find(|tool| tool.name == call.tool_name)
            .and_then(|tool| tool.annotations.as_ref())
            .and_then(|annotations| annotations.read_only_hint)
            .unwrap_or(false);
        let needs_approval = if mcp_explicit {
            // Explicit tool/category override: `ask` asks on every call,
            // `always` trusts the server, matching static tool semantics.
            mcp_mode == "ask"
                || (!read_only && mcp_mode != "always" && !server.auto_approve)
        } else {
            // Preset policy: `ask` lets read-only MCP tools run and gates
            // mutating ones; `always` allows all calls. `never` handled above.
            mcp_mode == "ask" && !read_only && !server.auto_approve
        };
        let mut gate_via: Option<&'static str> = None;
        if needs_approval {
            match check_tool_approval(
                state,
                &run,
                &call.tool_name,
                &call.args,
                &cb_id,
                &approval_principal,
                false,
            )
            .await?
            {
                ApprovalCheck::Allowed(via) => gate_via = via,
                ApprovalCheck::Blocked(error) => {
                    response.error = Some(error);
                    return serde_json::to_value(response).map_err(|_| AppError::internal());
                }
            }
        }
        match mcp::call_tool(&server, tool_name, &call.args).await {
            Ok(value) => {
                let _ = approvals::record_audit(
                    &state.inner.pool,
                    "tool",
                    "executed",
                    "platform",
                    Some(&run.session_id),
                    Some(&run.run_id),
                    Some(&call.tool_name),
                    None,
                    json!({"via": gate_via, "resultPreview": preview_json(&value)}),
                )
                .await;
                let _ = sqlx::query("UPDATE runs SET updated_at = ? WHERE run_id = ?")
                    .bind(iso_now())
                    .bind(&run.run_id)
                    .execute(&state.inner.pool)
                    .await;
                response.result = Some(value);
            }
            Err(error) => {
                let _ = approvals::record_audit(
                    &state.inner.pool,
                    "tool",
                    "failed",
                    "platform",
                    Some(&run.session_id),
                    Some(&run.run_id),
                    Some(&call.tool_name),
                    None,
                    json!({"via": gate_via, "code": "MCP_TOOL_FAILED", "message": preview_json(&json!(error))}),
                )
                .await;
                response.error = Some(tools::tool_error("MCP_TOOL_FAILED", error, true));
            }
        }
        return serde_json::to_value(response).map_err(|_| AppError::internal());
    }

    let Some(def) = defs.iter().find(|d| d.name == call.tool_name) else {
        response.error = Some(tools::tool_error(
            "TOOL_NOT_REGISTERED",
            format!("平台未注册工具: {}", call.tool_name),
            false,
        ));
        return serde_json::to_value(response).map_err(|_| AppError::internal());
    };
    let danger_reason = match danger_reason_for_tool(&call.tool_name, &call.args, &settings.sandbox)
    {
        Ok(reason) => reason,
        Err(error) => {
            response.error = Some(tools::tool_error(error.code.as_str(), error.message, false));
            return serde_json::to_value(response).map_err(|_| AppError::internal());
        }
    };
    let allowed = override_mode == "always"
        || override_mode == "ask"
        || (override_mode != "never"
            && settings.policy.allowed_tools.contains(&call.tool_name));
    if !allowed {
        let _ = approvals::record_audit(
            &state.inner.pool,
            "tool",
            "not_allowed",
            "policy",
            Some(&run.session_id),
            Some(&run.run_id),
            Some(&call.tool_name),
            None,
            json!({"override": override_mode, "category": category}),
        )
        .await;
        response.error = Some(tools::tool_error(
            "TOOL_NOT_ALLOWED",
            format!("当前工具权限未允许: {}", call.tool_name),
            false,
        ));
        return serde_json::to_value(response).map_err(|_| AppError::internal());
    }
    let routine_preauth = advanced::routine_preauth_for_session(
        &state.inner.pool,
        &run.session_id,
        &call.tool_name,
    )
    .await;
    let mut needs_approval = override_mode == "ask"
        || danger_reason.is_some()
        || (def.mutating
            && override_mode != "always"
            && !settings
                .policy
                .auto_approve_tools
                .contains(&call.tool_name));
    let mut gate_via: Option<&'static str> = None;
    if routine_preauth && danger_reason.is_none() {
        needs_approval = false;
        gate_via = Some("routine_preauth");
    }
    if needs_approval {
        match check_tool_approval(
            state,
            &run,
            &call.tool_name,
            &call.args,
            &cb_id,
            &approval_principal,
            danger_reason == Some("sensitive_settings_change"),
        )
        .await?
        {
            ApprovalCheck::Allowed(via) => gate_via = via,
            ApprovalCheck::Blocked(error) => {
                response.error = Some(error);
                return serde_json::to_value(response).map_err(|_| AppError::internal());
            }
        }
    } else if override_mode == "always"
        || settings
            .policy
            .auto_approve_tools
            .contains(&call.tool_name)
    {
        gate_via = Some(if override_mode == "always" {
            "override_always"
        } else {
            "auto_approve"
        });
    }
    if let Some(reason) = danger_reason {
        let _ = approvals::record_audit(
            &state.inner.pool,
            "tool",
            "danger_checked",
            "policy",
            Some(&run.session_id),
            Some(&run.run_id),
            Some(&call.tool_name),
            None,
            json!({"reason": reason, "gate": gate_via}),
        )
        .await;
    }
    let notes_dir = state.inner.cfg.data_dir.join("notes");
    let workdir = session_workdir
        .filter(|path| !path.trim().is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(|| {
            state
                .inner
                .cfg
                .data_dir
                .join("workspaces")
                .join(&run.session_id)
        });
    if let Err(error) = tokio::fs::create_dir_all(&workdir).await {
        response.error = Some(tools::tool_error(
            "WORKDIR_FAILED",
            format!("无法创建会话工作目录: {error}"),
            false,
        ));
        return serde_json::to_value(response).map_err(|_| AppError::internal());
    }
    let ctx = tools::ToolContext {
        pool: state.inner.pool.clone(),
        data_dir: state.inner.cfg.data_dir.clone(),
        workdir,
        session_id: run.session_id.clone(),
        run_id: run.run_id.clone(),
        bot_id,
        group_id,
        http: state.inner.http.clone(),
        browser: state.inner.browser.clone(),
        background: state.inner.background.clone(),
        sandbox: settings.sandbox.clone(),
        app: Some(state.clone()),
        extra_workdirs: advanced::work_location_paths(&state.inner.pool, &run.session_id).await,
    };
    match tools::execute_tool(def, &call.args, &notes_dir, &ctx).await {
        Ok(value) => {
            let _ = approvals::record_audit(
                &state.inner.pool,
                "tool",
                "executed",
                "platform",
                Some(&run.session_id),
                Some(&run.run_id),
                Some(&call.tool_name),
                None,
                json!({"via": gate_via, "resultPreview": preview_json(&value)}),
            )
            .await;
            let _ = sqlx::query("UPDATE runs SET updated_at = ? WHERE run_id = ?")
                .bind(iso_now())
                .bind(&run.run_id)
                .execute(&state.inner.pool)
                .await;
            response.result = Some(value);
        }
        Err(error) => {
            let _ = approvals::record_audit(
                &state.inner.pool,
                "tool",
                "failed",
                "platform",
                Some(&run.session_id),
                Some(&run.run_id),
                Some(&call.tool_name),
                None,
                json!({"via": gate_via, "code": error.code, "message": error.message}),
            )
            .await;
            response.error = Some(error);
        }
    }
    serde_json::to_value(response).map_err(|_| AppError::internal())
}

async fn handle_heartbeat(state: &AppState, event: &Value) -> Result<Value, AppError> {
    let run = load_and_verify_run(state, event).await?;
    let _hb: HeartbeatEvent = serde_json::from_value(event.clone()).map_err(|e| {
        AppError::bad_request("INVALID_PAYLOAD", format!("heartbeat 事件格式错误: {e}"))
    })?;
    if run.is_terminal() || run.cancel_requested {
        let receipt = HeartbeatReceipt {
            protocol_version: PROTOCOL_VERSION,
            command: HeartbeatReceiptCommand::Stop,
            lease_until: None,
        };
        return serde_json::to_value(receipt).map_err(|_| AppError::internal());
    }
    let lease_seconds = state.inner.settings.read().await.runtime.lease_seconds;
    let lease = Utc::now() + ChronoDuration::seconds(lease_seconds as i64);
    let lease_until = iso_seconds(lease);
    let now = iso_now();
    sqlx::query(
        "UPDATE runs SET lease_until = ?, updated_at = ?, \
         status = CASE WHEN status = 'dispatching' THEN 'running' ELSE status END \
         WHERE run_id = ?",
    )
    .bind(&lease_until)
    .bind(&now)
    .bind(&run.run_id)
    .execute(&state.inner.pool)
    .await
    .map_err(|e| db_error("extend heartbeat lease", e))?;
    let receipt = HeartbeatReceipt {
        protocol_version: PROTOCOL_VERSION,
        command: HeartbeatReceiptCommand::Continue,
        lease_until: Some(lease_until),
    };
    serde_json::to_value(receipt).map_err(|_| AppError::internal())
}

fn maybe_retry_history_unavailable<'a>(
    state: &'a AppState,
    run: &'a RunRow,
    cb_id: &'a str,
) -> std::pin::Pin<
    Box<
        dyn std::future::Future<Output = Result<Option<Value>, AppError>> + Send + 'a,
    >,
> {
    Box::pin(async move {
    // 历史已不可用：无论是否还能自动重试，都先清除该会话的旧引擎会话绑定，
    // 避免后续消息继续携带失效 agentSessionId。
    sqlx::query("UPDATE runs SET agent_session_id = NULL WHERE session_id = ?")
        .bind(&run.session_id)
        .execute(&state.inner.pool)
        .await
        .map_err(|e| db_error("clear stale agent session binding", e))?;
    let row = sqlx::query("SELECT * FROM runs WHERE run_id = ?")
        .bind(&run.run_id)
        .fetch_optional(&state.inner.pool)
        .await
        .map_err(|e| db_error("load run for history retry", e))?;
    let Some(row) = row else {
        return Ok(None);
    };
    let status: String = row.try_get("status").unwrap_or_default();
    let current_attempt: String = row.try_get("attempt_id").unwrap_or_default();
    if current_attempt != run.attempt_id || !matches!(status.as_str(), "dispatching" | "running") {
        return Ok(None);
    }
    let cancel_requested: i64 = row.try_get("cancel_requested").unwrap_or(0);
    let resume_count: i64 = row.try_get("resume_count").unwrap_or(0);
    let output_json: Option<String> = row.try_get("output_json").ok().flatten();
    if cancel_requested != 0 || resume_count >= MAX_AUTO_RECOVERIES || output_json.is_some() {
        return Ok(None);
    }
    let session_id: String = row.try_get("session_id").map_err(|e| db_error("read run session", e))?;
    let trace_id: Option<String> = row.try_get("trace_id").ok().flatten();
    let step_json_raw: String =
        row.try_get("step_json").map_err(|e| db_error("read run step", e))?;
    let mut step: StepSpec = serde_json::from_str(&step_json_raw).map_err(|error| {
        eprintln!("历史缺失降级解析步骤失败: {error}");
        AppError::internal()
    })?;
    let attempt_id = new_id("att");
    step.step_run_id = new_id("step");
    let step_json = serde_json::to_string(&step).map_err(|_| AppError::internal())?;
    let request = match build_recovery_run_request(
        state,
        &run.run_id,
        &session_id,
        trace_id,
        attempt_id.clone(),
        step.clone(),
    )
    .await
    {
        Ok(request) => request,
        Err(error) => {
            eprintln!("历史缺失降级构建请求失败: {error}");
            return Ok(None);
        }
    };
    let now = iso_now();
    let updated = sqlx::query(
        "UPDATE runs SET attempt_id = ?, step_json = ?, status = 'dispatching', \
         provisional_text = '', error_json = NULL, lease_until = NULL, \
         resume_count = resume_count + 1, updated_at = ? \
         WHERE run_id = ? AND attempt_id = ? AND status IN ('dispatching','running') \
         AND cancel_requested = 0 AND output_json IS NULL",
    )
    .bind(&attempt_id)
    .bind(&step_json)
    .bind(&now)
    .bind(&run.run_id)
    .bind(&run.attempt_id)
    .execute(&state.inner.pool)
    .await
    .map_err(|e| db_error("schedule history retry", e))?;
    if updated.rows_affected() == 0 {
        return Ok(None);
    }
    let _ = approvals::expire_for_run(&state.inner.pool, &run.run_id, "session_history_retry").await;
    let _ = approvals::record_audit(
        &state.inner.pool,
        "run",
        "recovered",
        "platform",
        Some(&session_id),
        Some(&run.run_id),
        None,
        None,
        json!({
            "reason": "SESSION_HISTORY_UNAVAILABLE",
            "attemptId": attempt_id,
            "resumeCount": resume_count + 1,
            "clearedAgentSession": true,
        }),
    )
    .await;
    let state_for_dispatch = state.clone();
    let run_id_for_dispatch = run.run_id.clone();
    tokio::spawn(async move {
        dispatch_to_sidecar(state_for_dispatch, run_id_for_dispatch, request).await;
    });
    let receipt = ok_receipt(cb_id);
    Ok(Some(
        serde_json::to_value(receipt).map_err(|_| AppError::internal())?,
    ))
    })
}

async fn handle_settled(
    state: &AppState,
    event: &Value,
    callback_id: Option<&str>,
) -> Result<Value, AppError> {
    let run = load_and_verify_run(state, event).await?;
    let settled: SettledEvent = serde_json::from_value(event.clone())
        .map_err(|e| AppError::bad_request("INVALID_PAYLOAD", format!("settled 事件格式错误: {e}")))?;
    let cb_id = callback_id_for(callback_id);
    if run.is_terminal() {
        return serde_json::to_value(ok_receipt(&cb_id))
            .map_err(|_| AppError::internal());
    }
    use agent_sidecar_contracts::SettledEventRuntimeStatus as RS;
    let now = iso_now();
    let usage_json = settled
        .usage
        .as_ref()
        .and_then(|u| serde_json::to_string(u).ok());
    let mut final_status = match settled.runtime_status {
        RS::Completed => "completed",
        RS::Failed => "failed",
        RS::Cancelled => "cancelled",
        RS::Suspended => "suspended",
    };
    let stored_error: Option<Error> = run
        .error_json
        .as_deref()
        .and_then(|text| serde_json::from_str(text).ok());

    if final_status == "failed" {
        let effective_error = stored_error.clone().or_else(|| settled.error.clone());
        if effective_error
            .as_ref()
            .map(|error| error.code == "SESSION_HISTORY_UNAVAILABLE")
            .unwrap_or(false)
        {
            if let Some(receipt) = maybe_retry_history_unavailable(state, &run, &cb_id).await? {
                return Ok(receipt);
            }
        }
    }

    if final_status == "completed" && run.output_json.is_none() {
        final_status = "failed";
    }
    let final_error: Option<Error> = if final_status == "failed" {
        if run.output_json.is_none()
            && settled.runtime_status == RS::Completed
        {
            Some(Error {
                code: "MISSING_OUTPUT".into(),
                message: "run 标记 completed，但平台没有已校验的结构化输出".into(),
                details: None,
                retryable: Some(false),
            })
        } else {
            stored_error
                .or_else(|| settled.error.clone())
                .or(Some(Error {
                    code: "RUN_FAILED".into(),
                    message: "引擎执行失败".into(),
                    details: None,
                    retryable: Some(false),
                }))
        }
    } else {
        None
    };
    let error_json = match final_status {
        "failed" => final_error
            .as_ref()
            .and_then(|e| serde_json::to_string(e).ok()),
        "cancelled" | "suspended" => settled
            .error
            .as_ref()
            .and_then(|e| serde_json::to_string(e).ok())
            .or_else(|| run.error_json.clone()),
        _ => None,
    };
    let output_json = match final_status {
        "completed" => run
            .output_json
            .clone()
            .or_else(|| settled.result.as_ref().and_then(|v| serde_json::to_string(v).ok())),
        _ => run.output_json.clone(),
    };

    let updated = sqlx::query(
        "UPDATE runs SET status = ?, output_json = ?, error_json = ?, \
         lease_until = NULL, usage_json = COALESCE(?, usage_json), updated_at = ? \
         WHERE run_id = ? AND status IN ('dispatching','running')",
    )
    .bind(final_status)
    .bind(&output_json)
    .bind(&error_json)
    .bind(&usage_json)
    .bind(&now)
    .bind(&run.run_id)
    .execute(&state.inner.pool)
    .await
    .map_err(|e| db_error("settle run", e))?;
    if updated.rows_affected() == 0 {
        return serde_json::to_value(ok_receipt(&cb_id))
            .map_err(|_| AppError::internal());
    }
    let workdir = session_workdir_path(state, &run.session_id).await;
    let _ = workspace::set_run_status(&workdir, &run.run_id, final_status).await;
    if final_status == "cancelled" {
        let _ = approvals::expire_for_run(&state.inner.pool, &run.run_id, "run_cancelled").await;
    }
    let _ = approvals::record_audit(
        &state.inner.pool,
        "run",
        final_status,
        "platform",
        Some(&run.session_id),
        Some(&run.run_id),
        None,
        None,
        json!({
            "error": final_error.as_ref().map(|e| json!({"code": e.code, "message": e.message})),
            "outputPreview": output_json.as_deref().map(|text| text.chars().take(300).collect::<String>())
        }),
    )
    .await;

    let assistant_text = match final_status {
        "completed" => output_json
            .as_deref()
            .and_then(|s| serde_json::from_str::<Value>(s).ok())
            .map(|v| output_to_text(&v))
            .or_else(|| Some("（已完成）".to_string())),
        "failed" => Some(match final_error.as_ref() {
            Some(e) => format!("⚠️ 运行失败（{}）：{}", e.code, e.message),
            None => "⚠️ 运行失败".to_string(),
        }),
        "cancelled" => Some("（已取消）".to_string()),
        "suspended" => Some("（已暂停，等待条件满足后可恢复）".to_string()),
        _ => None,
    };
    if let Some(text) = assistant_text.as_ref() {
        upsert_assistant_message(state, &run, text).await?;
    }
    if final_status == "completed" {
        if let Err(error) =
            memory_ext::extract_for_run(&state.inner.pool, &run.run_id, &run.session_id).await
        {
            eprintln!("记忆提案提炼失败: {error}");
        }
    }
    let delivery_state = state.clone();
    let delivery_session = run.session_id.clone();
    let delivery_run = run.run_id.clone();
    let delivery_status = final_status.to_string();
    let delivery_text = assistant_text.clone();
    let delivery_output = output_json.clone();
    let delivery_error = error_json.clone();
    tokio::spawn(async move {
        deliver_channel_reply(
            delivery_state,
            delivery_session,
            delivery_run,
            delivery_status,
            delivery_text,
            delivery_output,
            delivery_error,
        )
        .await;
    });
    let receipt = ok_receipt(&cb_id);
    serde_json::to_value(receipt).map_err(|_| AppError::internal())
}

async fn upsert_assistant_message(
    state: &AppState,
    run: &RunRow,
    text: &str,
) -> Result<(), AppError> {
    let now = iso_now();
    let id = new_id("msg");
    let mut tx = state
        .inner
        .pool
        .begin()
        .await
        .map_err(|e| db_error("begin assistant message", e))?;
    sqlx::query(
        "INSERT INTO messages(id, session_id, run_id, role, text, created_at) \
         VALUES(?, ?, ?, 'assistant', ?, ?) \
         ON CONFLICT(run_id, role) DO UPDATE SET text = excluded.text, created_at = excluded.created_at",
    )
    .bind(&id)
    .bind(&run.session_id)
    .bind(&run.run_id)
    .bind(text)
    .bind(&now)
    .execute(&mut *tx)
    .await
    .map_err(|e| db_error("upsert assistant message", e))?;
    sqlx::query("UPDATE sessions SET updated_at = ? WHERE id = ?")
        .bind(&now)
        .bind(&run.session_id)
        .execute(&mut *tx)
        .await
        .map_err(|e| db_error("touch session for assistant", e))?;
    tx.commit()
        .await
        .map_err(|e| db_error("commit assistant message", e))?;
    Ok(())
}

pub(crate) fn output_to_text(output: &Value) -> String {
    if let Some(text) = output.get("text").and_then(Value::as_str) {
        return text.to_string();
    }
    if let Some(text) = output.get("summary").and_then(Value::as_str) {
        if let Some(tool_result) = output.get("toolResult") {
            return format!(
                "{text}\n\n工具结果：{}",
                serde_json::to_string_pretty(tool_result)
                    .unwrap_or_else(|_| "（结果无法显示）".into())
            );
        }
        return text.to_string();
    }
    if let Some(text) = output.as_str() {
        return text.to_string();
    }
    serde_json::to_string_pretty(output).unwrap_or_else(|_| "（结果无法显示）".into())
}

fn validate_output(schema: &Value, value: &Value) -> Result<(), Value> {
    let mut violations = Vec::new();
    validate_value(schema, value, "$", &mut violations);
    if violations.is_empty() {
        Ok(())
    } else {
        Err(json!(violations))
    }
}

fn validate_value(schema: &Value, value: &Value, path: &str, violations: &mut Vec<String>) {
    if let Some(enum_values) = schema.get("enum").and_then(Value::as_array) {
        if !enum_values.iter().any(|v| v == value) {
            violations.push(format!("{path}: 不在 enum 允许值内"));
        }
    }
    let ty = schema.get("type").and_then(Value::as_str).unwrap_or("");
    match ty {
        "object" => {
            let Some(obj) = value.as_object() else {
                violations.push(format!("{path}: 应为 object"));
                return;
            };
            if let Some(min) = schema.get("minProperties").and_then(Value::as_u64) {
                if (obj.len() as u64) < min {
                    violations.push(format!("{path}: 字段数量少于 {min}"));
                }
            }
            if let Some(required) = schema.get("required").and_then(Value::as_array) {
                for key in required.iter().filter_map(Value::as_str) {
                    if !obj.contains_key(key) {
                        violations.push(format!("{path}: 缺少必填字段 {key}"));
                    }
                }
            }
            let properties = schema.get("properties").and_then(Value::as_object);
            if let Some(props) = properties {
                for (key, val) in obj {
                    if let Some(prop_schema) = props.get(key) {
                        validate_value(
                            prop_schema,
                            val,
                            &format!("{path}.{key}"),
                            violations,
                        );
                    } else if schema.get("additionalProperties").and_then(Value::as_bool) == Some(false) {
                        violations.push(format!("{path}: 不允许额外字段 {key}"));
                    }
                }
            }
        }
        "array" => {
            let Some(arr) = value.as_array() else {
                violations.push(format!("{path}: 应为 array"));
                return;
            };
            if let Some(min) = schema.get("minItems").and_then(Value::as_u64) {
                if (arr.len() as u64) < min {
                    violations.push(format!("{path}: 元素数量少于 {min}"));
                }
            }
            if let Some(max) = schema.get("maxItems").and_then(Value::as_u64) {
                if (arr.len() as u64) > max {
                    violations.push(format!("{path}: 元素数量多于 {max}"));
                }
            }
            if let Some(item_schema) = schema.get("items") {
                for (i, item) in arr.iter().enumerate() {
                    validate_value(item_schema, item, &format!("{path}[{i}]"), violations);
                }
            }
        }
        "string" => {
            let Some(s) = value.as_str() else {
                violations.push(format!("{path}: 应为 string"));
                return;
            };
            let len = s.chars().count() as u64;
            if let Some(min) = schema.get("minLength").and_then(Value::as_u64) {
                if len < min {
                    violations.push(format!("{path}: 字符串长度少于 {min}"));
                }
            }
            if let Some(max) = schema.get("maxLength").and_then(Value::as_u64) {
                if len > max {
                    violations.push(format!("{path}: 字符串长度超过 {max}"));
                }
            }
        }
        "integer" => {
            if !(value.is_i64() || value.is_u64()) {
                violations.push(format!("{path}: 应为 integer"));
            }
        }
        "number" => {
            if !value.is_number() {
                violations.push(format!("{path}: 应为 number"));
            }
        }
        "boolean" => {
            if !value.is_boolean() {
                violations.push(format!("{path}: 应为 boolean"));
            }
        }
        "null" => {
            if !value.is_null() {
                violations.push(format!("{path}: 应为 null"));
            }
        }
        "" => {}
        other => violations.push(format!("{path}: 不支持的 schema 类型 {other}")),
    }
    if value.is_number() {
        if let Some(n) = value.as_f64() {
            if let Some(min) = schema.get("minimum").and_then(Value::as_f64) {
                if n < min {
                    violations.push(format!("{path}: 小于 minimum {min}"));
                }
            }
            if let Some(max) = schema.get("maximum").and_then(Value::as_f64) {
                if n > max {
                    violations.push(format!("{path}: 大于 maximum {max}"));
                }
            }
        }
    }
}

async fn init_db(pool: &SqlitePool) -> Result<(), sqlx::Error> {
    let statements = [
        "CREATE TABLE IF NOT EXISTS settings(key TEXT PRIMARY KEY, value TEXT NOT NULL, updated_at TEXT NOT NULL)",
        "CREATE TABLE IF NOT EXISTS sessions(id TEXT PRIMARY KEY, title TEXT NOT NULL, created_at TEXT NOT NULL, updated_at TEXT NOT NULL)",
        "CREATE TABLE IF NOT EXISTS runs(run_id TEXT PRIMARY KEY, attempt_id TEXT NOT NULL, session_id TEXT NOT NULL, trace_id TEXT, status TEXT NOT NULL, instruction TEXT NOT NULL, step_json TEXT NOT NULL, provisional_text TEXT NOT NULL DEFAULT '', thinking_text TEXT NOT NULL DEFAULT '', output_json TEXT, error_json TEXT, usage_json TEXT, agent_session_id TEXT, lease_until TEXT, cancel_requested INTEGER NOT NULL DEFAULT 0, created_at TEXT NOT NULL, updated_at TEXT NOT NULL)",
        "CREATE INDEX IF NOT EXISTS idx_runs_session ON runs(session_id, created_at)",
        "CREATE INDEX IF NOT EXISTS idx_runs_status ON runs(status)",
        "CREATE UNIQUE INDEX IF NOT EXISTS idx_runs_active_session ON runs(session_id) WHERE status IN ('dispatching','running')",
        "CREATE TABLE IF NOT EXISTS messages(id TEXT PRIMARY KEY, session_id TEXT NOT NULL, run_id TEXT, role TEXT NOT NULL, text TEXT NOT NULL, created_at TEXT NOT NULL, UNIQUE(run_id, role))",
        "CREATE INDEX IF NOT EXISTS idx_messages_session ON messages(session_id, created_at)",
        "CREATE TABLE IF NOT EXISTS callbacks(callback_id TEXT PRIMARY KEY, kind TEXT NOT NULL, body TEXT NOT NULL, response TEXT NOT NULL, created_at TEXT NOT NULL)",
        "CREATE TABLE IF NOT EXISTS run_events(id INTEGER PRIMARY KEY AUTOINCREMENT, session_id TEXT NOT NULL, run_id TEXT NOT NULL, dedupe_key TEXT UNIQUE, kind TEXT NOT NULL, status TEXT NOT NULL, tool_name TEXT, text TEXT, args_json TEXT, result_json TEXT, error_json TEXT, created_at TEXT NOT NULL)",
        "CREATE INDEX IF NOT EXISTS idx_run_events_run ON run_events(run_id, id)",
        "CREATE INDEX IF NOT EXISTS idx_run_events_session ON run_events(session_id, id)",
        "CREATE TRIGGER IF NOT EXISTS trg_runs_terminal_events AFTER UPDATE OF status ON runs \
         WHEN NEW.status IN ('completed','failed','cancelled') BEGIN \
         UPDATE run_events SET status = NEW.status WHERE run_id = NEW.run_id \
         AND kind IN ('status','thinking') AND status IN ('queued','running','suspended'); END",
        "UPDATE run_events SET status = (SELECT runs.status FROM runs WHERE runs.run_id = run_events.run_id) \
         WHERE kind IN ('status','thinking') AND status IN ('queued','running','suspended') \
         AND EXISTS(SELECT 1 FROM runs WHERE runs.run_id = run_events.run_id \
         AND runs.status IN ('completed','failed','cancelled'))",
    ];
    for statement in statements {
        sqlx::query(statement).execute(pool).await?;
    }
    ensure_column(pool, "sessions", "workflow_json", "TEXT").await?;
    ensure_column(pool, "sessions", "task_policy_json", "TEXT").await?;
    ensure_column(pool, "runs", "workflow_json", "TEXT").await?;
    ensure_column(pool, "runs", "step_index", "INTEGER NOT NULL DEFAULT 0").await?;
    ensure_column(pool, "runs", "step_attempt", "INTEGER NOT NULL DEFAULT 0").await?;
    ensure_column(pool, "runs", "step_outputs_json", "TEXT NOT NULL DEFAULT '[]'").await?;
    ensure_column(pool, "runs", "resume_count", "INTEGER NOT NULL DEFAULT 0").await?;
    ensure_column(pool, "runs", "task_deadline_at", "TEXT").await?;
    ensure_column(pool, "runs", "step_executions", "INTEGER NOT NULL DEFAULT 0").await?;
    ensure_column(pool, "runs", "pending_step_json", "TEXT").await?;
    ensure_column(pool, "runs", "provisional_text", "TEXT NOT NULL DEFAULT ''").await?;
    ensure_column(pool, "runs", "thinking_text", "TEXT NOT NULL DEFAULT ''").await?;
    ensure_column(pool, "runs", "routine_id", "TEXT").await?;
    Ok(())
}

pub(crate) async fn ensure_column(
    pool: &SqlitePool,
    table: &str,
    column: &str,
    ddl_type: &str,
) -> Result<(), sqlx::Error> {
    let pragma = format!("PRAGMA table_info({table})");
    let rows = sqlx::query(&pragma).fetch_all(pool).await?;
    let exists = rows.iter().any(|row| {
        row.try_get::<String, _>("name")
            .map(|name| name == column)
            .unwrap_or(false)
    });
    if !exists {
        let statement = format!("ALTER TABLE {table} ADD COLUMN {column} {ddl_type}");
        sqlx::query(&statement).execute(pool).await?;
    }
    Ok(())
}

async fn load_initial_settings(
    pool: &SqlitePool,
    defaults: &MutableSettings,
) -> Result<MutableSettings, String> {
    let defs = tools::build_tools();
    let known: Vec<&str> = defs.iter().map(|d| d.name.as_str()).collect();
    let stored: Option<String> =
        sqlx::query_scalar("SELECT value FROM settings WHERE key = 'settings'")
            .fetch_optional(pool)
            .await
            .map_err(|e| format!("读取本地设置失败: {e}"))?;
    if let Some(text) = stored {
        match serde_json::from_str::<serde_json::Value>(&text) {
            Ok(raw) => {
                let has_vision = raw.get("vision").is_some();
                match serde_json::from_value::<MutableSettings>(raw) {
                    Ok(mut settings) => {
                        if !has_vision {
                            settings.vision = defaults.vision.clone();
                        }
                        let level = permissions::normalize_level(&settings.policy.security_preset);
                        match permissions::apply_preset(&mut settings.policy, &level, &defs) {
                            Ok(()) => match settings
                                .validate(&known)
                                .and_then(|()| vision_models::validate_models(&settings.vision.models))
                            {
                                Ok(()) => return Ok(settings),
                                Err(reason) => {
                                    eprintln!("已保存的设置无效（{reason}），回退到配置默认值")
                                }
                            },
                            Err(reason) => eprintln!("已保存的设置无效（{reason}），回退到配置默认值"),
                        }
                    }
                    Err(error) => eprintln!("已保存的设置无法解析（{error}），回退到配置默认值"),
                }
            }
            Err(error) => eprintln!("已保存的设置无法解析（{error}），回退到配置默认值"),
        }
    }
    let mut fallback = defaults.clone();
    let level = permissions::normalize_level(&fallback.policy.security_preset);
    permissions::apply_preset(&mut fallback.policy, &level, &defs)?;
    fallback
        .validate(&known)
        .and_then(|()| vision_models::validate_models(&fallback.vision.models))?;
    Ok(fallback)
}

async fn start_sidecar_if_configured(
    cfg: &ConfigFile,
    http: &reqwest::Client,
) -> Result<Option<tokio::process::Child>, String> {
    if !cfg.sidecar.spawn {
        return Ok(None);
    }
    let configured_binary = cfg
        .sidecar
        .binary
        .as_ref()
        .ok_or_else(|| "sidecar.spawn=true 但未配置 sidecar.binary".to_string())?;
    let binary = if configured_binary.exists() {
        configured_binary.clone()
    } else {
        platform::find_executable(&configured_binary.to_string_lossy())
            .unwrap_or_else(|| configured_binary.clone())
    };
    let sidecar_config = cfg
        .sidecar
        .config_path
        .as_ref()
        .ok_or_else(|| "sidecar.spawn=true 但未配置 sidecar.configPath".to_string())?;
    let log_path = cfg.data_dir.join("sidecar.log");
    if let Some(parent) = log_path.parent() {
        tokio::fs::create_dir_all(parent)
            .await
            .map_err(|e| format!("无法创建 sidecar 日志目录: {e}"))?;
    }
    let log = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(&log_path)
        .map_err(|e| format!("无法打开 sidecar 日志 {}: {e}", log_path.display()))?;
    let log_err = log
        .try_clone()
        .map_err(|e| format!("无法复制 sidecar 日志句柄: {e}"))?;
    let mut cmd = tokio::process::Command::new(&binary);
    cmd.arg("--config").arg(sidecar_config);
    if let Some(host_port) = cfg
        .sidecar
        .url
        .strip_prefix("http://")
        .and_then(|rest| rest.split('/').next())
    {
        if let Some((host, port)) = host_port.rsplit_once(':') {
            if !host.is_empty() && port.parse::<u16>().is_ok() {
                cmd.arg("--host").arg(host).arg("--port").arg(port);
            }
        }
    }
    if let Some(work_root) = &cfg.sidecar.work_root {
        cmd.arg("--work-root").arg(work_root);
    }
    cmd.stdin(Stdio::null())
        .stdout(Stdio::from(log))
        .stderr(Stdio::from(log_err))
        .kill_on_drop(true);
    let child = cmd
        .spawn()
        .map_err(|e| format!("启动 sidecar {} 失败: {e}", binary.display()))?;
    let health_url = format!("{}/healthz", cfg.sidecar.url.trim_end_matches('/'));
    for _ in 0..50 {
        if let Ok(resp) = http.get(&health_url).timeout(Duration::from_millis(500)).send().await {
            if resp.status().is_success() {
                return Ok(Some(child));
            }
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    Err(format!(
        "sidecar 未在 5 秒内就绪（{health_url}），请查看 {}",
        log_path.display()
    ))
}

const MAX_AUTO_RECOVERIES: i64 = 3;

async fn build_recovery_run_request(
    state: &AppState,
    run_id: &str,
    session_id: &str,
    trace_id: Option<String>,
    attempt_id: String,
    step: StepSpec,
) -> Result<RunRequest, String> {
    let session = fetch_session(&state.inner.pool, session_id)
        .await
        .map_err(|e| format!("读取会话失败: {}", e.message))?
        .ok_or_else(|| "会话不存在".to_string())?;
    let prompt_session = capabilities::PromptSession {
        id: session.id.clone(),
        title: session.title.clone(),
        bot_id: session.bot_id.clone(),
        group_id: session.group_id.clone(),
        kind: session.kind.clone(),
        workdir: session.workdir.clone(),
    };
    let prompt = capabilities::build_prompt(
        &state.inner.pool,
        &prompt_session,
        "",
        &state.inner.cfg.data_dir,
    )
    .await
    .map_err(|e| format!("组装恢复运行提示失败: {e}"))?;
    let settings = state.inner.settings.read().await.clone();
    let task_policy = fetch_task_policy(&state.inner.pool, session_id)
        .await
        .map_err(|error| error.message)?;
    let task_cost_limit = task_policy
        .as_ref()
        .and_then(|policy| policy.max_cost_micros);
    let task_deadline_row = sqlx::query("SELECT task_deadline_at FROM runs WHERE run_id = ?")
        .bind(run_id)
        .fetch_optional(&state.inner.pool)
        .await
        .map_err(|e| format!("读取任务截止时间失败: {e}"))?;
    let task_deadline_at: Option<String> = task_deadline_row
        .and_then(|row| row.try_get("task_deadline_at").ok().flatten());
    let effective_budget_seconds = task_policy
        .as_ref()
        .and_then(|policy| policy.max_budget_seconds)
        .map(|max| max.min(settings.runtime.budget_seconds))
        .unwrap_or(settings.runtime.budget_seconds);
    let resolved = advanced::resolve_runtime(
        &state.inner.pool,
        &settings,
        prompt.engine.clone(),
        prompt.model_id.clone(),
    )
    .await;
    let previous_agent_session: Option<String> = sqlx::query_scalar(
        "SELECT agent_session_id FROM runs WHERE session_id = ? \
         AND agent_session_id IS NOT NULL ORDER BY created_at DESC, rowid DESC LIMIT 1",
    )
    .bind(session_id)
    .fetch_optional(&state.inner.pool)
    .await
    .map_err(|e| format!("读取 agent 会话失败: {e}"))?;
    let now = Utc::now();
    let deadline = match task_deadline_at.as_deref().and_then(parse_iso_time) {
        Some(deadline) => {
            if now >= deadline {
                return Err("任务预算已耗尽".to_string());
            }
            deadline
        }
        None => match task_policy
            .as_ref()
            .and_then(|policy| policy.max_budget_seconds)
        {
            Some(max) => now + ChronoDuration::seconds(max as i64),
            None => now
                + ChronoDuration::seconds((effective_budget_seconds as i64) + 60),
        },
    };
    let runtime_max_cost_micros = match (
        settings.runtime.max_cost_micros.map(|value| value as i64),
        task_cost_limit,
    ) {
        (Some(settings_limit), Some(task_limit)) => Some(settings_limit.min(task_limit)),
        (Some(settings_limit), None) => Some(settings_limit),
        (None, Some(task_limit)) => Some(task_limit),
        (None, None) => None,
    };
    let runtime = Runtime {
        engine: resolved.engine,
        engine_version: None,
        model_id: resolved.model_id,
        base_url: resolved.base_url,
        model_token: resolved.model_token,
        budget_seconds: Some(effective_budget_seconds),
        deadline_at: Some(iso_seconds(deadline)),
        heartbeat_interval_seconds: Some(settings.runtime.heartbeat_interval_seconds),
        max_tokens: None,
        max_cost: runtime_max_cost_micros.map(|v| v as f64 / 1_000_000.0),
        agent_session_id: previous_agent_session,
    };
    Ok(RunRequest {
        protocol_version: PROTOCOL_VERSION,
        run_id: run_id.to_string(),
        attempt_id,
        session_id: session_id.to_string(),
        trace_id,
        runtime,
        agent: None,
        step,
    })
}

async fn resume_interrupted_workflow_run(
    state: &AppState,
    row: &sqlx::sqlite::SqliteRow,
) -> Result<bool, String> {
    let run_id: String = row.try_get("run_id").map_err(|e| e.to_string())?;
    let session_id: String = row.try_get("session_id").map_err(|e| e.to_string())?;
    let trace_id: Option<String> = row.try_get("trace_id").ok().flatten();
    let step_json_raw: String = row.try_get("step_json").map_err(|e| e.to_string())?;
    let workflow_json: Option<String> = row.try_get("workflow_json").ok().flatten();
    let step_index: i64 = row.try_get("step_index").unwrap_or(0);
    let resume_count: i64 = row.try_get("resume_count").unwrap_or(0);
    let cancel_requested: i64 = row.try_get("cancel_requested").unwrap_or(0);
    let output_json: Option<String> = row.try_get("output_json").ok().flatten();
    let workflow = parse_workflow_json(workflow_json.as_deref());
    if workflow.is_empty()
        || cancel_requested != 0
        || resume_count >= MAX_AUTO_RECOVERIES
        || output_json.is_some()
    {
        return Ok(false);
    }
    let mut step: StepSpec = serde_json::from_str(&step_json_raw)
        .map_err(|e| format!("解析中断步骤失败: {e}"))?;
    let attempt_id = new_id("att");
    step.step_run_id = new_id("step");
    let step_json = serde_json::to_string(&step).map_err(|e| e.to_string())?;
    let request = build_recovery_run_request(
        state,
        &run_id,
        &session_id,
        trace_id,
        attempt_id.clone(),
        step.clone(),
    )
    .await?;
    let now = iso_now();
    let updated = sqlx::query(
        "UPDATE runs SET attempt_id = ?, step_json = ?, status = 'dispatching', \
         provisional_text = '', error_json = NULL, lease_until = NULL, cancel_requested = 0, \
         resume_count = resume_count + 1, updated_at = ? \
         WHERE run_id = ? AND status IN ('dispatching','running')",
    )
    .bind(&attempt_id)
    .bind(&step_json)
    .bind(&now)
    .bind(&run_id)
    .execute(&state.inner.pool)
    .await
    .map_err(|e| format!("更新恢复运行失败: {e}"))?;
    if updated.rows_affected() == 0 {
        return Ok(false);
    }
    let _ = approvals::expire_for_run(&state.inner.pool, &run_id, "run_resumed").await;
    let _ = approvals::record_audit(
        &state.inner.pool,
        "run",
        "resumed",
        "platform",
        None,
        Some(&run_id),
        None,
        None,
        json!({
            "stepId": step.step_id,
            "stepIndex": step_index,
            "attemptId": attempt_id,
            "resumeCount": resume_count + 1,
            "workflowSteps": workflow.len(),
        }),
    )
    .await;
    let state_for_dispatch = state.clone();
    let run_id_for_dispatch = run_id;
    tokio::spawn(async move {
        dispatch_to_sidecar(state_for_dispatch, run_id_for_dispatch, request).await;
    });
    Ok(true)
}

async fn recover_lease_expired_run(
    state: &AppState,
    row: &sqlx::sqlite::SqliteRow,
) -> Result<bool, String> {
    let run_id: String = row.try_get("run_id").map_err(|e| e.to_string())?;
    let old_attempt_id: String = row.try_get("attempt_id").map_err(|e| e.to_string())?;
    let session_id: String = row.try_get("session_id").map_err(|e| e.to_string())?;
    let trace_id: Option<String> = row.try_get("trace_id").ok().flatten();
    let step_json_raw: String = row.try_get("step_json").map_err(|e| e.to_string())?;
    let workflow_json: Option<String> = row.try_get("workflow_json").ok().flatten();
    let step_index: i64 = row.try_get("step_index").unwrap_or(0);
    let resume_count: i64 = row.try_get("resume_count").unwrap_or(0);
    let cancel_requested: i64 = row.try_get("cancel_requested").unwrap_or(0);
    let output_json: Option<String> = row.try_get("output_json").ok().flatten();
    if cancel_requested != 0
        || resume_count >= MAX_AUTO_RECOVERIES
        || output_json.is_some()
    {
        return Ok(false);
    }
    let mut step: StepSpec = serde_json::from_str(&step_json_raw)
        .map_err(|e| format!("解析租约过期步骤失败: {e}"))?;
    let attempt_id = new_id("att");
    step.step_run_id = new_id("step");
    let step_json = serde_json::to_string(&step).map_err(|e| e.to_string())?;
    let request = build_recovery_run_request(
        state,
        &run_id,
        &session_id,
        trace_id,
        attempt_id.clone(),
        step.clone(),
    )
    .await?;
    let now = iso_now();
    let updated = sqlx::query(
        "UPDATE runs SET attempt_id = ?, step_json = ?, status = 'dispatching', \
         provisional_text = '', error_json = NULL, lease_until = NULL, \
         resume_count = resume_count + 1, updated_at = ? \
         WHERE run_id = ? AND attempt_id = ? AND status IN ('dispatching','running') \
         AND cancel_requested = 0 AND output_json IS NULL",
    )
    .bind(&attempt_id)
    .bind(&step_json)
    .bind(&now)
    .bind(&run_id)
    .bind(&old_attempt_id)
    .execute(&state.inner.pool)
    .await
    .map_err(|e| format!("更新租约重试运行失败: {e}"))?;
    if updated.rows_affected() == 0 {
        return Ok(false);
    }
    let _ = approvals::expire_for_run(&state.inner.pool, &run_id, "lease_retry").await;
    let _ = approvals::record_audit(
        &state.inner.pool,
        "run",
        "recovered",
        "platform",
        None,
        Some(&run_id),
        None,
        None,
        json!({
            "reason": "lease_expired",
            "stepId": step.step_id,
            "stepIndex": step_index,
            "attemptId": attempt_id,
            "resumeCount": resume_count + 1,
            "workflowSteps": parse_workflow_json(workflow_json.as_deref()).len(),
        }),
    )
    .await;
    let state_for_dispatch = state.clone();
    let run_id_for_dispatch = run_id;
    tokio::spawn(async move {
        dispatch_to_sidecar(state_for_dispatch, run_id_for_dispatch, request).await;
    });
    Ok(true)
}

async fn reconcile_active_runs(state: &AppState) {
    let rows = match sqlx::query(
        "SELECT * FROM runs WHERE status IN ('dispatching','running')",
    )
    .fetch_all(&state.inner.pool)
    .await
    {
        Ok(rows) => rows,
        Err(error) => {
            eprintln!("启动对账查询活动 run 失败: {error}");
            return;
        }
    };
    for row in rows {
        let run_id: String = match row.try_get("run_id") {
            Ok(value) => value,
            Err(_) => continue,
        };
        match resume_interrupted_workflow_run(state, &row).await {
            Ok(true) => continue,
            Ok(false) => {}
            Err(error) => eprintln!("自动恢复 workflow run {run_id} 失败: {error}"),
        }
        let error = Error {
            code: "RUN_INTERRUPTED".into(),
            message: "platformd 重启，运行已中断".into(),
            details: None,
            retryable: Some(false),
        };
        let error_json = serde_json::to_string(&error).ok();
        let now = iso_now();
        let updated = sqlx::query(
            "UPDATE runs SET status = 'failed', error_json = ?, lease_until = NULL, updated_at = ? \
             WHERE run_id = ? AND status IN ('dispatching','running')",
        )
        .bind(&error_json)
        .bind(&now)
        .bind(&run_id)
        .execute(&state.inner.pool)
        .await;
        match updated {
            Ok(done) if done.rows_affected() > 0 => {
                let _ = approvals::expire_for_run(&state.inner.pool, &run_id, "run_interrupted").await;
                let _ = approvals::record_audit(
                    &state.inner.pool,
                    "run",
                    "interrupted",
                    "platform",
                    None,
                    Some(&run_id),
                    None,
                    None,
                    json!({"code": "RUN_INTERRUPTED"}),
                )
                .await;
                if let Ok(Some(run)) = fetch_run(&state.inner.pool, &run_id).await {
                    let text = format!("⚠️ 运行失败（{}）：{}", error.code, error.message);
                    let _ = upsert_assistant_message(state, &run, &text).await;
                }
                let state_for_cancel = state.clone();
                let run_for_cancel = run_id.clone();
                tokio::spawn(async move {
                    let _ = notify_sidecar_cancel(&state_for_cancel, &run_for_cancel).await;
                });
            }
            Ok(_) => {}
            Err(error) => eprintln!("启动对账更新 run {run_id} 失败: {error}"),
        }
    }
    let _ = approvals::expire_stale(&state.inner.pool).await;
}

async fn reap_stale_runs(state: AppState) {
    loop {
        tokio::time::sleep(Duration::from_secs(2)).await;
        if state.inner.shutdown.load(Ordering::Relaxed) {
            return;
        }
        let (lease_seconds, heartbeat_seconds) = {
            let settings = state.inner.settings.read().await;
            (
                settings.runtime.lease_seconds,
                settings.runtime.heartbeat_interval_seconds,
            )
        };
        let grace = ChronoDuration::seconds((lease_seconds + heartbeat_seconds + 10) as i64);
        let rows = match sqlx::query(
            "SELECT * FROM runs WHERE status IN ('dispatching','running')",
        )
        .fetch_all(&state.inner.pool)
        .await
        {
            Ok(rows) => rows,
            Err(error) => {
                eprintln!("租约回收查询失败: {error}");
                continue;
            }
        };
        let now = Utc::now();
        for row in rows {
            let run_id: String = match row.try_get("run_id") {
                Ok(value) => value,
                Err(_) => continue,
            };
            let lease_until: Option<String> = row.try_get("lease_until").ok().flatten();
            let cancel_requested: i64 = row.try_get("cancel_requested").unwrap_or(0);
            let created_at: Option<String> = row.try_get("created_at").ok().flatten();
            let updated_at: Option<String> = row.try_get("updated_at").ok().flatten();
            let expired = match lease_until.as_deref().and_then(parse_iso_time) {
                Some(deadline) => now > deadline,
                None => updated_at
                    .as_deref()
                    .and_then(parse_iso_time)
                    .or_else(|| created_at.as_deref().and_then(parse_iso_time))
                    .map(|ts| now.signed_duration_since(ts) > grace)
                    .unwrap_or(false),
            };
            if !expired {
                continue;
            }
            if cancel_requested == 0 {
                match recover_lease_expired_run(&state, &row).await {
                    Ok(true) => continue,
                    Ok(false) => {}
                    Err(error) => eprintln!("租约过期自动重试 run {run_id} 失败: {error}"),
                }
            }
            let now_iso = iso_now();
            let (final_status, final_error, assistant_text) = if cancel_requested != 0 {
                ("cancelled", None, "（已取消）".to_string())
            } else {
                let error = Error {
                    code: "LEASE_EXPIRED".into(),
                    message: "运行租约已过期（sidecar 可能已退出或失去响应）".into(),
                    details: None,
                    retryable: Some(false),
                };
                let text = format!("⚠️ 运行失败（{}）：{}", error.code, error.message);
                ("failed", Some(error), text)
            };
            let error_json = final_error
                .as_ref()
                .and_then(|error| serde_json::to_string(error).ok());
            let updated = sqlx::query(
                "UPDATE runs SET status = ?, error_json = ?, lease_until = NULL, updated_at = ? \
                 WHERE run_id = ? AND status IN ('dispatching','running')",
            )
            .bind(final_status)
            .bind(&error_json)
            .bind(&now_iso)
            .bind(&run_id)
            .execute(&state.inner.pool)
            .await;
            match updated {
                Ok(done) if done.rows_affected() > 0 => {
                    let _ = approvals::expire_for_run(&state.inner.pool, &run_id, "lease_expired").await;
                    let _ = approvals::record_audit(
                        &state.inner.pool,
                        "run",
                        if final_status == "cancelled" { "cancelled" } else { "lease_expired" },
                        "platform",
                        None,
                        Some(&run_id),
                        None,
                        None,
                        json!({}),
                    )
                    .await;
                    if let Ok(Some(run)) = fetch_run(&state.inner.pool, &run_id).await {
                        let _ = upsert_assistant_message(&state, &run, &assistant_text).await;
                    }
                    let state_for_cancel = state.clone();
                    let run_for_cancel = run_id.clone();
                    tokio::spawn(async move {
                        let _ = notify_sidecar_cancel(&state_for_cancel, &run_for_cancel).await;
                    });
                }
                Ok(_) => {}
                Err(error) => eprintln!("回收过期 run {run_id} 失败: {error}"),
            }
        }
    }
}

fn spawn_sidecar_supervisor(state: AppState) {
    if !state.inner.cfg.sidecar.spawn {
        return;
    }
    tokio::spawn(async move {
        loop {
            tokio::time::sleep(Duration::from_secs(2)).await;
            if state.inner.shutdown.load(Ordering::Relaxed) {
                return;
            }
            let needs_restart = {
                let mut guard = state.inner.sidecar_child.lock().await;
                match guard.as_mut() {
                    Some(child) => match child.try_wait() {
                        Ok(Some(status)) => {
                            eprintln!("sidecar 已退出（{status}），准备重启");
                            *guard = None;
                            true
                        }
                        Ok(None) => false,
                        Err(error) => {
                            eprintln!("检查 sidecar 状态失败: {error}");
                            false
                        }
                    },
                    None => true,
                }
            };
            if !needs_restart || state.inner.shutdown.load(Ordering::Relaxed) {
                continue;
            }
            match start_sidecar_if_configured(&state.inner.cfg, &state.inner.http).await {
                Ok(Some(child)) => {
                    if state.inner.shutdown.load(Ordering::Relaxed) {
                        let mut child = child;
                        let _ = child.kill().await;
                        return;
                    }
                    *state.inner.sidecar_child.lock().await = Some(child);
                    eprintln!("sidecar 已重启");
                }
                Ok(None) => return,
                Err(error) => eprintln!("重启 sidecar 失败: {error}"),
            }
        }
    });
}

async fn wait_for_shutdown_signal() {
    let sigterm = async {
        match tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate()) {
            Ok(mut signal) => {
                signal.recv().await;
            }
            Err(_) => {
                std::future::pending::<()>().await;
            }
        }
    };
    tokio::select! {
        _ = tokio::signal::ctrl_c() => {}
        _ = sigterm => {}
    }
}

#[tokio::main]
async fn main() {
    if let Err(message) = run().await {
        eprintln!("platformd 启动失败: {message}");
        std::process::exit(1);
    }
}

async fn run() -> Result<(), String> {
    let mut args = std::env::args().skip(1);
    let config_path = args
        .next()
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("config.json"));
    let cfg = ConfigFile::load(&config_path)?;
    tokio::fs::create_dir_all(&cfg.data_dir)
        .await
        .map_err(|e| format!("无法创建数据目录 {}: {e}", cfg.data_dir.display()))?;
    let db_path = cfg.data_dir.join("platform.sqlite");
    let options = SqliteConnectOptions::new()
        .filename(&db_path)
        .create_if_missing(true)
        .journal_mode(SqliteJournalMode::Wal)
        .busy_timeout(Duration::from_secs(5))
        .foreign_keys(true);
    let pool = SqlitePoolOptions::new()
        .max_connections(5)
        .connect_with(options)
        .await
        .map_err(|e| format!("打开本地数据库 {} 失败: {e}", db_path.display()))?;
    init_db(&pool)
        .await
        .map_err(|e| format!("初始化数据库失败: {e}"))?;
    capabilities::migrate(&pool)
        .await
        .map_err(|e| format!("初始化能力数据表失败: {e}"))?;
    approvals::migrate(&pool)
        .await
        .map_err(|e| format!("初始化审批/审计表失败: {e}"))?;
    background::migrate(&pool)
        .await
        .map_err(|e| format!("初始化后台任务表失败: {e}"))?;
    memory_ext::migrate(&pool)
        .await
        .map_err(|e| format!("初始化记忆提案表失败: {e}"))?;
    advanced::migrate(&pool)
        .await
        .map_err(|e| format!("初始化扩展能力数据表失败: {e}"))?;
    cua::migrate(&pool)
        .await
        .map_err(|e| format!("初始化电脑操作数据表失败: {e}"))?;
    handoff::migrate(&pool)
        .await
        .map_err(|e| format!("初始化用户提问数据表失败: {e}"))?;
    if let Ok(count) = background::mark_interrupted(&pool).await {
        if count > 0 {
            eprintln!("启动对账：{count} 个后台任务在上次退出时被中断");
        }
    }
    let settings = load_initial_settings(&pool, &cfg.defaults).await?;
    let defs = tools::build_tools();
    let known: Vec<&str> = defs.iter().map(|d| d.name.as_str()).collect();
    settings.validate(&known)?;
    let http = reqwest::Client::builder()
        .no_proxy()
        .connect_timeout(Duration::from_secs(2))
        .timeout(Duration::from_secs(20))
        .build()
        .map_err(|e| format!("创建 HTTP 客户端失败: {e}"))?;
    let sidecar_child = start_sidecar_if_configured(&cfg, &http).await?;
    let listen = cfg.listen.clone();
    let callback_url = cfg.callback_url.clone();
    let browser = Arc::new(browser::BrowserManager::new(cfg.data_dir.clone()));
    let background = Arc::new(background::BackgroundManager::new());
    let vision_models = Arc::new(vision_models::VisionModelManager::new(&cfg, http.clone()));
    let state = AppState {
        inner: Arc::new(Inner {
            cfg,
            settings: RwLock::new(settings),
            pool,
            http,
            callbacks_lock: Mutex::new(()),
            post_lock: Mutex::new(()),
            settings_write_lock: Mutex::new(()),
            shutdown: AtomicBool::new(false),
            sidecar_child: Arc::new(Mutex::new(sidecar_child)),
            browser,
            background,
            vision_models,
        }),
    };
    reconcile_active_runs(&state).await;
    let retention = cua::screenshot_retention_secs();
    match cua::cleanup_screenshots(&state.inner.pool, retention).await {
        Ok(cleaned) if cleaned > 0 => {
            eprintln!("启动清理过期电脑操作截图 {cleaned} 张");
        }
        Ok(_) => {}
        Err(error) => eprintln!("启动清理过期电脑操作截图失败: {error}"),
    }
    tokio::spawn(cua::screenshot_cleanup_loop(state.clone()));
    tokio::spawn(reap_stale_runs(state.clone()));
    tokio::spawn(routine_scheduler(state.clone()));
    tokio::spawn(advanced::startup(state.clone()));
    spawn_sidecar_supervisor(state.clone());
    vision_models::apply_vision_settings(&state, false).await;
    let app = Router::new()
        .route("/healthz", get(health))
        .route("/internal/callbacks", post(handle_callback))
        .route("/api/health", get(health))
        .route("/api/pet/state", get(pet::get_pet_state))
        .route("/api/settings", get(get_settings).put(put_settings))
        .route("/api/vision/models", get(vision_models::list_models_handler))
        .route(
            "/api/vision/models/{id}/install",
            post(vision_models::install_model_handler),
        )
        .route("/api/sessions", get(list_sessions).post(create_session))
        .route(
            "/api/sessions/{id}",
            get(get_session).patch(rename_session).delete(delete_session),
        )
        .route("/api/sessions/{id}/messages", post(post_message))
        .route("/api/runs/{id}", get(get_run))
        .route("/api/runs/{id}/cancel", post(cancel_run))
        .route("/api/tools", get(list_tools))
        .route("/api/bots", get(list_bots_handler).post(create_bot_handler))
        .route(
            "/api/bots/{id}",
            get(get_bot_handler)
                .patch(update_bot_handler)
                .delete(delete_bot_handler),
        )
        .route(
            "/api/groups",
            get(list_groups_handler).post(create_group_handler),
        )
        .route(
            "/api/groups/{id}",
            get(get_group_handler)
                .patch(update_group_handler)
                .delete(delete_group_handler),
        )
        .route(
            "/api/skills",
            get(list_skills_handler).post(create_skill_handler),
        )
        .route("/api/skills/import", post(import_skill_handler))
        .route(
            "/api/skills/{id}",
            get(get_skill_handler)
                .patch(update_skill_handler)
                .delete(delete_skill_handler),
        )
        .route(
            "/api/skill-proposals",
            get(list_skill_proposals_handler),
        )
        .route(
            "/api/skill-proposals/{id}/approve",
            post(approve_skill_proposal_handler),
        )
        .route(
            "/api/skill-proposals/{id}/reject",
            post(reject_skill_proposal_handler),
        )
        .route(
            "/api/memories",
            get(list_memories_handler).post(create_memory_handler),
        )
        .route(
            "/api/memories/{id}",
            axum::routing::patch(update_memory_handler).delete(delete_memory_handler),
        )
        .route(
            "/api/knowledge",
            get(list_knowledge_handler).post(create_knowledge_handler),
        )
        .route(
            "/api/knowledge/{id}",
            get(get_knowledge_handler)
                .patch(update_knowledge_handler)
                .delete(delete_knowledge_handler),
        )
        .route(
            "/api/mcp-servers",
            get(list_mcp_servers_handler).post(create_mcp_server_handler),
        )
        .route(
            "/api/mcp-servers/{id}",
            get(get_mcp_server_handler)
                .patch(update_mcp_server_handler)
                .delete(delete_mcp_server_handler),
        )
        .route("/api/mcp-servers/{id}/tools", get(list_mcp_tools_handler))
        .route(
            "/api/routines",
            get(list_routines_handler).post(create_routine_handler),
        )
        .route(
            "/api/routines/{id}",
            get(get_routine_handler)
                .patch(update_routine_handler)
                .delete(delete_routine_handler),
        )
        .route(
            "/api/routines/{id}/enable",
            post(enable_routine_handler),
        )
        .route(
            "/api/routines/{id}/disable",
            post(disable_routine_handler),
        )
        .route("/api/routines/{id}/run", post(run_routine_handler))
        .route("/api/routines/{id}/runs", get(list_routine_runs_handler))
        .route(
            "/api/todos",
            get(list_todos_handler).post(create_todo_handler),
        )
        .route("/api/todos/{id}", axum::routing::patch(update_todo_handler))
        .route(
            "/api/channels",
            get(list_channels_handler).post(create_channel_handler),
        )
        .route(
            "/api/channels/{id}",
            get(get_channel_handler)
                .patch(update_channel_handler)
                .delete(delete_channel_handler),
        )
        .route("/api/channels/{id}/inbound", post(channel_inbound_handler))
        .route("/api/approvals", get(list_approvals_handler))
        .route(
            "/api/background-tasks",
            get(list_background_tasks_handler),
        )
        .route(
            "/api/background-tasks/{id}",
            get(get_background_task_handler),
        )
        .route("/api/approvals/{id}", get(get_approval_handler))
        .route(
            "/api/approvals/{id}/decide",
            post(decide_approval_handler),
        )
        .route("/api/grants", get(list_grants_handler))
        .route("/api/grants/{id}", axum::routing::delete(delete_grant_handler))
        .route("/api/audit", get(list_audit_handler))
        .route("/api/memory-proposals", get(list_memory_proposals_handler))
        .route(
            "/api/memory-proposals/{id}/approve",
            post(approve_memory_proposal_handler),
        )
        .route(
            "/api/memory-proposals/{id}/reject",
            post(reject_memory_proposal_handler),
        )
        .merge(advanced::routes())
        .merge(cua::routes())
        .merge(handoff::routes())
        .layer(axum::middleware::from_fn_with_state(
            state.clone(),
            api_auth_middleware,
        ))
        .with_state(state.clone());
    let listener = tokio::net::TcpListener::bind(&listen)
        .await
        .map_err(|e| format!("监听 {listen} 失败: {e}"))?;
    let local = listener
        .local_addr()
        .map_err(|e| format!("获取监听地址失败: {e}"))?;
    println!("pibot-platformd listening on http://{local}");
    println!("callback url: {callback_url}");
    let shutdown_state = state.clone();
    let shutdown = async move {
        wait_for_shutdown_signal().await;
        shutdown_state
            .inner
            .shutdown
            .store(true, Ordering::SeqCst);
        if let Some(mut child) = shutdown_state.inner.sidecar_child.lock().await.take() {
            let _ = child.kill().await;
            let _ = child.wait().await;
        }
        crate::vision::shutdown_worker().await;
        let _ = shutdown_state.inner.browser.close().await;
        shutdown_state.inner.background.stop_all().await;
    };
    axum::serve(listener, app)
        .with_graceful_shutdown(shutdown)
        .await
        .map_err(|e| format!("服务异常退出: {e}"))
}

#[cfg(test)]
mod tests {
    use super::{thinking_from_engine_raw, usage_from_engine_raw};

    #[test]
    fn extracts_thinking_deltas_and_message_end_fallback() {
        let raw = concat!(
            "{\"type\":\"message_update\",\"assistantMessageEvent\":{\"type\":\"thinking_start\",\"contentIndex\":0}}\n",
            "{\"type\":\"message_update\",\"assistantMessageEvent\":{\"type\":\"thinking_delta\",\"delta\":\"先检查\"}}\n",
            "{\"type\":\"message_update\",\"assistantMessageEvent\":{\"type\":\"thinking_delta\",\"delta\":\"文件。\"}}\n",
            "{\"type\":\"not-a-json\"}\n"
        );
        assert_eq!(thinking_from_engine_raw(raw), "先检查文件。");

        let fallback = concat!(
            "{\"type\":\"message_end\",\"message\":{\"role\":\"assistant\",\"content\":[{\"type\":\"thinking\",\"thinking\":\"分块思考\"},{\"type\":\"text\",\"text\":\"answer\"}]}}\n"
        );
        assert_eq!(thinking_from_engine_raw(fallback), "分块思考");

        let usage_raw = concat!(
            "{\"type\":\"message_end\",\"message\":{\"role\":\"assistant\",\"usage\":{\"input\":100,\"output\":20,\"cacheRead\":300,\"cacheWrite\":10,\"totalTokens\":430,\"cost\":{\"total\":0.0005}}}}\n",
            "{\"type\":\"message_end\",\"message\":{\"role\":\"assistant\",\"usage\":{\"input\":200,\"output\":30,\"cacheRead\":400,\"cacheWrite\":0,\"major\":1,\"cost\":{\"total\":0.0007}}}}\n",
            "{\"type\":\"message_end\",\"message\":{\"role\":\"user\",\"usage\":{\"input\":999,\"output\":999}}}\n"
        );
        let usage = usage_from_engine_raw(usage_raw).expect("usage");
        assert_eq!(usage["inputTokens"], 1010);
        assert_eq!(usage["outputTokens"], 50);
        assert_eq!(usage["totalTokens"], 1060);
        assert_eq!(usage["cacheReadTokens"], 700);
        assert_eq!(usage["cacheWriteTokens"], 10);
        assert!((usage["cost"].as_f64().unwrap() - 0.0012).abs() < 1e-9);
        assert_eq!(usage["source"], "engine_raw");
        assert!(usage_from_engine_raw("{\"type\":\"message_end\",\"message\":{\"role\":\"assistant\"}}").is_none());
    }
}
