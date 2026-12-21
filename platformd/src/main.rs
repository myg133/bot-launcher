mod advanced;
mod a11y;
mod app;
mod approvals;
mod approvals_api;
mod background;
mod browser;
mod callback;
mod capabilities;
mod capabilities_api;
mod channels_api;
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
mod recovery;
mod routines_api;
mod run_dispatch;
mod run_events;
mod run_start;
mod sandbox;
mod settings_api;
mod sessions_api;
mod step_lifecycle;
mod tools;
mod tool_calls;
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
use callback::{callback_id_for, handle_callback, handle_turn};
use capabilities_api::{
    approve_skill_proposal_handler, create_bot_handler, create_group_handler,
    create_knowledge_handler, create_mcp_server_handler, create_memory_handler,
    create_skill_handler, delete_bot_handler, delete_group_handler,
    delete_knowledge_handler, delete_mcp_server_handler, delete_memory_handler,
    delete_skill_handler, get_bot_handler, get_group_handler,
    get_knowledge_handler, get_mcp_server_handler, get_skill_handler, import_skill_handler,
    list_bots_handler, list_groups_handler, list_knowledge_handler, list_mcp_servers_handler,
    list_mcp_tools_handler, list_memories_handler, list_skill_proposals_handler,
    list_skills_handler, reject_skill_proposal_handler, update_bot_handler,
    update_group_handler, update_knowledge_handler,
    update_mcp_server_handler, update_memory_handler, update_skill_handler,
};
use routines_api::{
    create_routine_handler, create_todo_handler, delete_routine_handler,
    disable_routine_handler, enable_routine_handler, get_routine_handler,
    list_routine_runs_handler, list_routines_handler, list_todos_handler,
    run_routine_handler, run_routine_once, update_routine_handler, update_todo_handler,
};
use channels_api::{
    channel_inbound_handler, create_channel_handler, delete_channel_handler,
    deliver_channel_reply, get_channel_handler, list_channels_handler,
    update_channel_handler,
};
use approvals_api::{
    approve_memory_proposal_handler, decide_approval_handler, delete_grant_handler,
    get_approval_handler, get_background_task_handler, list_approvals_handler,
    list_audit_handler, list_background_tasks_handler, list_grants_handler,
    list_memory_proposals_handler, reject_memory_proposal_handler,
};
use recovery::{
    build_recovery_run_request, init_db, load_initial_settings, reap_stale_runs,
    reconcile_active_runs, spawn_sidecar_supervisor, start_sidecar_if_configured,
    wait_for_shutdown_signal,
};
use run_dispatch::{cancel_run, dispatch_to_sidecar, get_run, notify_sidecar_cancel};
pub(crate) use run_dispatch::cancel_run_internal;
pub(crate) use run_start::{
    build_workflow_step, danger_reason_for_tool, effective_mcp_mode, parse_workflow_json,
    start_run_for_session, start_run_for_session_with_attachments,
};
pub(crate) use recovery::ensure_column;
use settings_api::{get_settings, put_settings};
pub(crate) use settings_api::{apply_settings_patch, write_settings_db_and_memory};
use sessions_api::{
    create_session, delete_session, ensure_scope_exists, get_session, list_sessions, post_message,
    rename_session, resolve_session_workdir,
};
pub(crate) use sessions_api::fetch_session;
use step_lifecycle::{
    handle_step_completed, record_run_usage, step_action_receipt,
};
use run_events::{
    handle_heartbeat, handle_settled, preview_json, record_run_event,
    upsert_assistant_message,
};
pub(crate) use run_events::output_to_text;
use tokio::sync::{Mutex, RwLock};
use tool_calls::handle_tool_call_traced;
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







/// Apply a partial settings patch for the agent tool. Serializes writes with
/// HTTP PUT, validates against known tools, persists to SQLite/in-memory state,
/// and records a redacted audit diff (MutableSettings contains no secrets).




fn validate_permission_overrides(overrides: &Option<Value>) -> Result<(), AppError> {
    let Some(value) = overrides else {
        return Ok(());
    };
    let defs = tools::build_tools();
    let known: Vec<&str> = defs.iter().map(|d| d.name.as_str()).collect();
    permissions::validate_overrides(value, &known)
        .map_err(|message| AppError::bad_request("INVALID_PERMISSION_OVERRIDES", message))
}





























/// Returns `(mode, from_explicit_override)` for an MCP tool.
/// explicit layers: bot/group tool/category overrides and categoryPermissions.
/// fallback: global policy.mcpPermission (missing/empty -> never).






















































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



























enum ApprovalCheck {
    Allowed(Option<&'static str>),
    Blocked(Error),
}





#[allow(clippy::too_many_arguments)]
























const MAX_AUTO_RECOVERIES: i64 = 3;















#[tokio::main]
async fn main() {
    if let Err(message) = app::run().await {
        eprintln!("platformd 启动失败: {message}");
        std::process::exit(1);
    }
}



#[cfg(test)]
mod tests {
    use crate::run_dispatch::{thinking_from_engine_raw, usage_from_engine_raw};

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
