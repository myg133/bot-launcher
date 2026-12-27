//! JSON shapes exposed by platformd. The daemon owns persistence and
//! validation; the launcher only renders these views.

use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::HashMap;

#[derive(Clone, Debug, Default, PartialEq)]
pub struct SessionSummary {
    pub id: String,
    pub title: String,
    pub preview: Option<String>,
    pub active: bool,
    pub bot_id: Option<String>,
    pub group_id: Option<String>,
    pub kind: String,
    pub updated_at: String,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct MessageView {
    pub id: String,
    pub role: String,
    pub text: String,
    pub thinking_text: String,
    pub run_id: Option<String>,
    pub events: Vec<RunEventView>,
    pub created_at: String,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct RunEventView {
    pub kind: String,
    pub status: String,
    pub tool_name: Option<String>,
    pub text: Option<String>,
    pub args: Option<Value>,
    pub result: Option<Value>,
    pub error: Option<Value>,
    pub created_at: String,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct RunView {
    pub run_id: String,
    pub status: String,
    pub provisional_text: String,
    pub thinking_text: String,
    pub output: Option<Value>,
    pub error: Option<Value>,
    pub usage: Option<Value>,
    pub cancel_requested: bool,
    pub computer_stopped: bool,
    pub computer_paused: bool,
    pub computer_foreground_mode: Option<String>,
    pub computer_activity_state: Option<String>,
    pub computer_activity_at: Option<String>,
    pub computer_confirmation: Option<Value>,
    pub user_question: Option<Value>,
    pub lease_until: Option<String>,
    pub agent_session_id: Option<String>,
    pub budget_seconds: u32,
    pub budget_used_ms: i64,
    pub budget_remaining_seconds: i64,
    pub idle_timeout_seconds: u32,
    pub phase: String,
    pub last_activity_at: Option<String>,
    pub last_activity_kind: Option<String>,
    pub active_tool_count: i64,
    pub active_model_count: i64,
    pub cancel_reason: Option<String>,
    pub events: Vec<RunEventView>,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct WorkLocationInfo {
    pub id: String,
    pub path: String,
    pub label: String,
    pub read_only: bool,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct SessionDetail {
    pub id: String,
    pub title: String,
    pub bot_id: Option<String>,
    pub group_id: Option<String>,
    pub kind: String,
    pub workdir: Option<String>,
    pub work_locations: Vec<WorkLocationInfo>,
    pub workflow_graph: Option<Value>,
    pub computer_steps: Vec<Value>,
    pub messages: Vec<MessageView>,
    pub latest_run: Option<RunView>,
    pub tasks: Vec<Value>,
    pub plans: Vec<Value>,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct ToolInfo {
    pub name: String,
    pub title: String,
    pub description: String,
    pub mutating: bool,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct SecurityPresetInfo {
    pub id: String,
    pub label: String,
    pub description: String,
    pub risk: String,
    pub allowed_count: usize,
    pub auto_count: usize,
    pub mcp_permission: String,
    pub recommended: bool,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct SettingsPayload {
    pub settings: Value,
    pub tools: Vec<ToolInfo>,
    pub security_presets: Vec<SecurityPresetInfo>,
    pub sidecar_url: String,
    pub callback_url: String,
    pub data_dir: String,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct RuntimeSettings {
    #[serde(default)]
    pub engine: String,
    #[serde(default)]
    pub model_id: Option<String>,
    #[serde(default)]
    pub base_url: Option<String>,
    #[serde(default)]
    pub model_token_env: Option<String>,
    #[serde(default)]
    pub provider_id: Option<String>,
    #[serde(default)]
    pub budget_seconds: u32,
    #[serde(default)]
    pub heartbeat_interval_seconds: u32,
    #[serde(default)]
    pub lease_seconds: u32,
    #[serde(default = "default_idle_timeout_seconds")]
    pub idle_timeout_seconds: u32,
}

fn default_idle_timeout_seconds() -> u32 {
    300
}

#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct PolicySettings {
    #[serde(default)]
    pub security_preset: String,
    #[serde(default)]
    pub allowed_tools: Vec<String>,
    #[serde(default)]
    pub auto_approve_tools: Vec<String>,
    #[serde(default)]
    pub category_permissions: HashMap<String, String>,
    #[serde(default)]
    pub mcp_permission: String,
}

fn default_ui_scale() -> f32 {
    1.0
}

fn default_quick_height() -> u32 {
    500
}

fn default_pet_enabled() -> bool {
    true
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct UiSettings {
    #[serde(default)]
    pub hotkey: String,
    #[serde(default)]
    pub width: u32,
    #[serde(default)]
    pub height: u32,
    #[serde(default = "default_quick_height")]
    pub quick_height: u32,
    #[serde(default = "default_ui_scale")]
    pub scale: f32,
    #[serde(default = "default_pet_enabled")]
    pub pet_enabled: bool,
}

impl Default for UiSettings {
    fn default() -> Self {
        Self {
            hotkey: String::new(),
            width: 0,
            height: 0,
            quick_height: default_quick_height(),
            scale: default_ui_scale(),
            pet_enabled: default_pet_enabled(),
        }
    }
}

fn default_sandbox_mode() -> String {
    "auto".to_string()
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct SandboxSettings {
    #[serde(default = "default_sandbox_mode")]
    pub mode: String,
    #[serde(default)]
    pub network: bool,
    #[serde(default)]
    pub allowed_domains: Vec<String>,
}

impl Default for SandboxSettings {
    fn default() -> Self {
        Self {
            mode: default_sandbox_mode(),
            network: false,
            allowed_domains: Vec::new(),
        }
    }
}

fn default_vision_models() -> Vec<String> {
    vec!["yolo11n".to_string(), "ppocrv4".to_string()]
}

fn default_true() -> bool {
    true
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct VisionSettings {
    #[serde(default)]
    pub enabled: bool,
    #[serde(default = "default_true")]
    pub auto_install: bool,
    #[serde(default = "default_vision_models")]
    pub models: Vec<String>,
}

impl Default for VisionSettings {
    fn default() -> Self {
        Self {
            enabled: false,
            auto_install: true,
            models: default_vision_models(),
        }
    }
}

#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct Settings {
    #[serde(default)]
    pub runtime: RuntimeSettings,
    #[serde(default)]
    pub policy: PolicySettings,
    #[serde(default)]
    pub ui: UiSettings,
    #[serde(default)]
    pub sandbox: SandboxSettings,
    #[serde(default)]
    pub vision: VisionSettings,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct VisionModelInfo {
    pub id: String,
    pub title: String,
    pub description: String,
    pub license: String,
    pub size_bytes: u64,
    pub installed: bool,
    pub selected: bool,
    pub state: String,
    pub message: Option<String>,
    pub completed_bytes: u64,
    pub total_bytes: u64,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct VisionPayload {
    pub settings: VisionSettings,
    pub worker_binary: String,
    pub worker_available: bool,
    pub active_ready: bool,
    pub active_error: Option<String>,
    pub models: Vec<VisionModelInfo>,
}

pub fn parse_vision_payload(v: &Value) -> VisionPayload {
    let settings = v
        .get("settings")
        .and_then(|value| serde_json::from_value::<VisionSettings>(value.clone()).ok())
        .unwrap_or_default();
    let worker = v.get("worker").cloned().unwrap_or(Value::Null);
    let active = v.get("active").cloned().unwrap_or(Value::Null);
    let models = v
        .get("models")
        .and_then(Value::as_array)
        .map(|items| {
            items
                .iter()
                .map(|item| VisionModelInfo {
                    id: s(item, "id"),
                    title: s(item, "title"),
                    description: s(item, "description"),
                    license: s(item, "license"),
                    size_bytes: item.get("sizeBytes").and_then(Value::as_u64).unwrap_or(0),
                    installed: bool_or(item, "installed", false),
                    selected: bool_or(item, "selected", false),
                    state: s(item, "state"),
                    message: opt_s(item, "message").filter(|value| !value.is_empty()),
                    completed_bytes: item
                        .get("completedBytes")
                        .and_then(Value::as_u64)
                        .unwrap_or(0),
                    total_bytes: item.get("totalBytes").and_then(Value::as_u64).unwrap_or(0),
                })
                .collect()
        })
        .unwrap_or_default();
    VisionPayload {
        settings,
        worker_binary: s(&worker, "binary"),
        worker_available: bool_or(&worker, "available", false),
        active_ready: bool_or(&active, "ready", false),
        active_error: opt_s(&active, "error").filter(|value| !value.is_empty()),
        models,
    }
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct EngineCapabilityInfo {
    pub name: String,
    pub available: bool,
    pub version: Option<String>,
    pub unavailable_reason: Option<String>,
    pub parser: Option<String>,
    pub model_source: Option<String>,
    pub source: Option<String>,
    pub executable: Option<String>,
    pub supports_attachments: Option<bool>,
    pub supports_mcp: Option<bool>,
}

pub fn parse_engine_capabilities(v: &Value) -> Vec<EngineCapabilityInfo> {
    v.get("engines")
        .and_then(Value::as_array)
        .map(|items| {
            items
                .iter()
                .filter(|item| item.get("name").and_then(Value::as_str) != Some("fake"))
                .map(|item| EngineCapabilityInfo {
                    name: s(item, "name"),
                    available: bool_or(item, "available", false),
                    version: opt_s(item, "version").filter(|value| !value.is_empty()),
                    unavailable_reason: opt_s(item, "unavailableReason")
                        .filter(|value| !value.is_empty()),
                    parser: opt_s(item, "parser").filter(|value| !value.is_empty()),
                    model_source: opt_s(item, "modelSource").filter(|value| !value.is_empty()),
                    source: opt_s(item, "source").filter(|value| !value.is_empty()),
                    executable: opt_s(item, "executable").filter(|value| !value.is_empty()),
                    supports_attachments: item
                        .get("supportsAttachments")
                        .and_then(Value::as_bool),
                    supports_mcp: item.get("supportsMcp").and_then(Value::as_bool),
                })
                .collect()
        })
        .unwrap_or_default()
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct ProviderSummary {
    pub id: String,
    pub name: String,
    pub kind: String,
    pub base_url: Option<String>,
    pub token_env: Option<String>,
    pub models: Vec<String>,
    pub default_model: Option<String>,
    pub enabled: bool,
}

pub fn parse_providers(v: &Value) -> Vec<ProviderSummary> {
    v.get("providers")
        .and_then(Value::as_array)
        .map(|items| {
            items
                .iter()
                .filter_map(|item| {
                    let id = s(item, "id");
                    if id.is_empty() {
                        return None;
                    }
                    let models = item
                        .get("models")
                        .and_then(Value::as_array)
                        .map(|values| {
                            values
                                .iter()
                                .filter_map(Value::as_str)
                                .filter(|value| !value.is_empty())
                                .map(str::to_string)
                                .collect()
                        })
                        .unwrap_or_default();
                    Some(ProviderSummary {
                        id,
                        name: s(item, "name"),
                        kind: s(item, "kind"),
                        base_url: opt_s(item, "baseUrl").filter(|value| !value.is_empty()),
                        token_env: opt_s(item, "tokenEnv").filter(|value| !value.is_empty()),
                        models,
                        default_model: opt_s(item, "defaultModel")
                            .filter(|value| !value.is_empty()),
                        enabled: bool_or(item, "enabled", true),
                    })
                })
                .collect()
        })
        .unwrap_or_default()
}

pub fn parse_settings(value: &Value) -> Option<Settings> {
    serde_json::from_value::<Settings>(value.clone()).ok()
}

pub fn s(v: &Value, key: &str) -> String {
    v.get(key).and_then(Value::as_str).unwrap_or("").to_string()
}
pub fn opt_s(v: &Value, key: &str) -> Option<String> {
    v.get(key).and_then(Value::as_str).map(str::to_string)
}
fn bool_or(v: &Value, key: &str, default: bool) -> bool {
    v.get(key).and_then(Value::as_bool).unwrap_or(default)
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct ApprovalView {
    pub id: String,
    pub session_id: String,
    pub run_id: String,
    pub bot_id: String,
    pub tool_name: String,
    pub args: Value,
    pub status: String,
    pub created_at: String,
}

pub fn parse_approvals(v: &Value) -> Vec<ApprovalView> {
    v.get("approvals")
        .and_then(Value::as_array)
        .map(|items| {
            items
                .iter()
                .map(|item| ApprovalView {
                    id: s(item, "id"),
                    session_id: s(item, "sessionId"),
                    run_id: s(item, "runId"),
                    bot_id: s(item, "botId"),
                    tool_name: s(item, "toolName"),
                    args: item.get("args").cloned().unwrap_or(Value::Null),
                    status: s(item, "status"),
                    created_at: s(item, "createdAt"),
                })
                .collect()
        })
        .unwrap_or_default()
}

pub fn parse_sessions(v: &Value) -> Vec<SessionSummary> {
    v.get("sessions")
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .map(|x| SessionSummary {
                    id: s(x, "id"),
                    title: s(x, "title"),
                    preview: opt_s(x, "preview").filter(|p| !p.is_empty()),
                    active: bool_or(x, "active", false),
                    bot_id: opt_s(x, "botId").filter(|v| !v.is_empty()),
                    group_id: opt_s(x, "groupId").filter(|v| !v.is_empty()),
                    kind: {
                        let value = s(x, "kind");
                        if value.is_empty() { "chat".into() } else { value }
                    },
                    updated_at: s(x, "updatedAt"),
                })
                .collect()
        })
        .unwrap_or_default()
}

pub fn parse_session_detail(v: &Value) -> SessionDetail {
    let session = v.get("session").cloned().unwrap_or(Value::Null);
    let messages = v
        .get("messages")
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .map(|m| MessageView {
                    id: s(m, "id"),
                    role: s(m, "role"),
                    text: s(m, "text"),
                    thinking_text: s(m, "thinkingText"),
                    run_id: opt_s(m, "runId"),
                    events: m
                        .get("events")
                        .and_then(Value::as_array)
                        .map(|items| items.iter().map(parse_run_event).collect())
                        .unwrap_or_default(),
                    created_at: s(m, "createdAt"),
                })
                .collect()
        })
        .unwrap_or_default();
    let tasks = v
        .get("tasks")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    let plans = v
        .get("plans")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    let latest_run = v.get("latestRun").filter(|r| !r.is_null()).map(|r| RunView {
        run_id: s(r, "runId"),
        status: s(r, "status"),
        provisional_text: s(r, "provisionalText"),
        thinking_text: s(r, "thinkingText"),
        output: r.get("output").filter(|o| !o.is_null()).cloned(),
        error: r.get("error").filter(|e| !e.is_null()).cloned(),
        usage: r.get("usage").filter(|u| !u.is_null()).cloned(),
        cancel_requested: bool_or(r, "cancelRequested", false),
        computer_stopped: bool_or(r, "computerStopped", false),
        computer_paused: bool_or(r, "computerPaused", false),
        computer_foreground_mode: opt_s(r, "computerForegroundMode")
            .filter(|value| !value.is_empty()),
        computer_activity_state: opt_s(r, "computerActivityState")
            .filter(|value| !value.is_empty()),
        computer_activity_at: opt_s(r, "computerActivityAt")
            .filter(|value| !value.is_empty()),
        computer_confirmation: r
            .get("computerConfirmation")
            .filter(|value| !value.is_null())
            .cloned(),
        user_question: r
            .get("userQuestion")
            .filter(|value| !value.is_null())
            .cloned(),
        lease_until: opt_s(r, "leaseUntil"),
        agent_session_id: opt_s(r, "agentSessionId"),
        budget_seconds: r.get("budgetSeconds").and_then(Value::as_u64).unwrap_or(0) as u32,
        budget_used_ms: r.get("budgetUsedMs").and_then(Value::as_i64).unwrap_or(0),
        budget_remaining_seconds: r
            .get("budgetRemainingSeconds")
            .and_then(Value::as_i64)
            .unwrap_or(0),
        idle_timeout_seconds: r
            .get("idleTimeoutSeconds")
            .and_then(Value::as_u64)
            .unwrap_or(0) as u32,
        phase: s(r, "phase"),
        last_activity_at: opt_s(r, "lastActivityAt").filter(|v| !v.is_empty()),
        last_activity_kind: opt_s(r, "lastActivityKind").filter(|v| !v.is_empty()),
        active_tool_count: r.get("activeToolCount").and_then(Value::as_i64).unwrap_or(0),
        active_model_count: r.get("activeModelCount").and_then(Value::as_i64).unwrap_or(0),
        cancel_reason: opt_s(r, "cancelReason").filter(|v| !v.is_empty()),
        events: r
            .get("events")
            .and_then(Value::as_array)
            .map(|items| items.iter().map(parse_run_event).collect())
            .unwrap_or_default(),
    });
    SessionDetail {
        id: s(&session, "id"),
        title: s(&session, "title"),
        bot_id: opt_s(&session, "botId").filter(|v| !v.is_empty()),
        group_id: opt_s(&session, "groupId").filter(|v| !v.is_empty()),
        kind: {
            let value = s(&session, "kind");
            if value.is_empty() { "chat".into() } else { value }
        },
        workdir: opt_s(&session, "workdir").filter(|v| !v.is_empty()),
        work_locations: v
            .get("workLocations")
            .and_then(Value::as_array)
            .map(|items| {
                items
                    .iter()
                    .map(|item| WorkLocationInfo {
                        id: s(item, "id"),
                        path: s(item, "path"),
                        label: s(item, "label"),
                        read_only: bool_or(item, "readOnly", false),
                    })
                    .filter(|item| !item.id.is_empty() && !item.path.is_empty())
                    .collect()
            })
            .unwrap_or_default(),
        workflow_graph: v.get("workflowGraph").filter(|g| !g.is_null()).cloned(),
        computer_steps: v
            .get("computerSteps")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default(),
        messages,
        latest_run,
        tasks,
        plans,
    }
}

pub fn parse_run_event(item: &Value) -> RunEventView {
    RunEventView {
        kind: s(item, "kind"),
        status: s(item, "status"),
        tool_name: opt_s(item, "toolName").filter(|value| !value.is_empty()),
        text: opt_s(item, "text").filter(|value| !value.is_empty()),
        args: item.get("args").filter(|value| !value.is_null()).cloned(),
        result: item.get("result").filter(|value| !value.is_null()).cloned(),
        error: item.get("error").filter(|value| !value.is_null()).cloned(),
        created_at: s(item, "createdAt"),
    }
}

pub fn parse_settings_payload(v: &Value) -> SettingsPayload {
    let tools = v
        .get("availableTools")
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .map(|t| ToolInfo {
                    name: s(t, "name"),
                    title: s(t, "title"),
                    description: s(t, "description"),
                    mutating: bool_or(t, "mutating", false),
                })
                .collect()
        })
        .unwrap_or_default();
    let security_presets = v
        .get("securityPresets")
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .map(|p| SecurityPresetInfo {
                    id: s(p, "id"),
                    label: s(p, "label"),
                    description: s(p, "description"),
                    risk: s(p, "risk"),
                    allowed_count: p
                        .get("allowedCount")
                        .and_then(Value::as_u64)
                        .unwrap_or(0) as usize,
                    auto_count: p.get("autoCount").and_then(Value::as_u64).unwrap_or(0) as usize,
                    mcp_permission: s(p, "mcpPermission"),
                    recommended: bool_or(p, "recommended", false),
                })
                .collect()
        })
        .unwrap_or_default();
    SettingsPayload {
        settings: v.get("settings").cloned().unwrap_or(Value::Null),
        tools,
        security_presets,
        sidecar_url: s(v, "sidecarUrl"),
        callback_url: s(v, "callbackUrl"),
        data_dir: s(v, "dataDir"),
    }
}

pub fn run_is_active(run: &RunView) -> bool {
    matches!(run.status.as_str(), "dispatching" | "running")
}

pub fn run_event_status_label(status: &str) -> &'static str {
    match status {
        "queued" => "已提交",
        "running" => "进行中",
        "requested" => "已请求",
        "approval_required" => "等待审批",
        "suspended" => "已暂停",
        "completed" => "完成",
        "failed" => "失败",
        "denied" => "已拒绝",
        "cancelled" => "已取消",
        _ => "处理中",
    }
}

/// Extract the most useful human-readable error line from platformd's
/// structured error JSON, falling back to the raw payload.
pub fn error_text(err: &Value) -> String {
    if let Some(text) = err.as_str() {
        return text.to_string();
    }
    let code = err.get("code").and_then(Value::as_str).unwrap_or("");
    let message = err
        .get("message")
        .and_then(Value::as_str)
        .or_else(|| err.get("detail").and_then(Value::as_str))
        .unwrap_or("");
    match (message.is_empty(), code.is_empty()) {
        (false, false) => format!("{message}（{code}）"),
        (false, true) => message.to_string(),
        (true, false) => code.to_string(),
        (true, true) => err.to_string(),
    }
}
