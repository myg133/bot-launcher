use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::path::{Path, PathBuf};

fn default_listen() -> String {
    "127.0.0.1:9300".to_string()
}

fn default_callback_url() -> String {
    "http://127.0.0.1:9300/internal/callbacks".to_string()
}

fn default_width() -> u32 {
    680
}

fn default_height() -> u32 {
    460
}

fn default_quick_height() -> u32 {
    500
}

fn default_ui_scale() -> f32 {
    1.0
}

fn default_budget() -> u32 {
    1800
}

fn default_heartbeat() -> u32 {
    5
}

fn default_lease() -> u32 {
    30
}

fn default_idle_timeout() -> u32 {
    300
}

fn default_hotkey() -> String {
    "$mod+Shift+space".to_string()
}

fn default_engine() -> String {
    "pi".to_string()
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SidecarConfig {
    #[serde(default = "default_sidecar_url")]
    pub url: String,
    #[serde(default)]
    pub token: Option<String>,
    /// Spawn the sidecar child when the daemon starts.
    #[serde(default)]
    pub spawn: bool,
    #[serde(default)]
    pub binary: Option<PathBuf>,
    #[serde(default)]
    pub config_path: Option<PathBuf>,
    #[serde(default)]
    pub work_root: Option<PathBuf>,
    /// `callback`（默认）或 `sse`：必须与 sidecar 的 `platform.delivery` 保持一致。
    #[serde(default = "default_delivery")]
    pub delivery: String,
}

fn default_delivery() -> String {
    "callback".to_string()
}

fn default_model_proxy_grace() -> u32 {
    300
}

fn default_model_first_byte_timeout() -> u32 {
    120
}

fn default_model_stream_idle_timeout() -> u32 {
    120
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ModelProxyConfig {
    #[serde(default = "default_model_proxy_grace")]
    pub token_grace_seconds: u32,
    #[serde(default = "default_model_first_byte_timeout")]
    pub first_byte_timeout_seconds: u32,
    #[serde(default = "default_model_stream_idle_timeout")]
    pub stream_idle_timeout_seconds: u32,
    #[serde(default)]
    pub advertise_url: Option<String>,
}

impl Default for ModelProxyConfig {
    fn default() -> Self {
        Self {
            token_grace_seconds: default_model_proxy_grace(),
            first_byte_timeout_seconds: default_model_first_byte_timeout(),
            stream_idle_timeout_seconds: default_model_stream_idle_timeout(),
            advertise_url: None,
        }
    }
}

fn default_sidecar_url() -> String {
    "http://127.0.0.1:9100".to_string()
}

impl Default for SidecarConfig {
    fn default() -> Self {
        Self {
            url: default_sidecar_url(),
            token: None,
            spawn: false,
            binary: None,
            config_path: None,
            work_root: None,
            delivery: default_delivery(),
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RuntimeSettings {
    #[serde(default = "default_engine")]
    pub engine: String,
    #[serde(default)]
    pub model_id: Option<String>,
    #[serde(default)]
    pub base_url: Option<String>,
    /// Name of an environment variable holding the model token. The token itself
    /// is never stored in the config file, the database, or API responses.
    #[serde(default)]
    pub model_token_env: Option<String>,
    #[serde(default = "default_budget")]
    pub budget_seconds: u32,
    #[serde(default = "default_heartbeat")]
    pub heartbeat_interval_seconds: u32,
    #[serde(default = "default_lease")]
    pub lease_seconds: u32,
    #[serde(default = "default_idle_timeout")]
    pub idle_timeout_seconds: u32,
    /// Optional provider id from the provider catalog.
    #[serde(default)]
    pub provider_id: Option<String>,
    /// Optional per-run cost cap in micro-units (1e-6 currency).
    #[serde(default)]
    pub max_cost_micros: Option<u64>,
    /// Cost rates used for local accounting.
    #[serde(default)]
    pub input_price_micros_per_1k: u64,
    #[serde(default)]
    pub output_price_micros_per_1k: u64,
}

impl Default for RuntimeSettings {
    fn default() -> Self {
        Self {
            engine: default_engine(),
            model_id: None,
            base_url: None,
            model_token_env: None,
            budget_seconds: default_budget(),
            heartbeat_interval_seconds: default_heartbeat(),
            lease_seconds: default_lease(),
            idle_timeout_seconds: default_idle_timeout(),
            provider_id: None,
            max_cost_micros: None,
            input_price_micros_per_1k: 0,
            output_price_micros_per_1k: 0,
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PolicySettings {
    /// Preset that generated the lists below, or `custom` when edited per tool.
    /// Missing in older configs (empty string) is treated as `custom` so upgrades
    /// never silently widen or narrow existing permissions.
    #[serde(default)]
    pub security_preset: String,
    /// Tools visible to a run and executable by the platform callback.
    #[serde(default = "default_allowed_tools")]
    pub allowed_tools: Vec<String>,
    /// Mutating tools in this list execute without per-call approval.
    #[serde(default)]
    pub auto_approve_tools: Vec<String>,
    /// Category-level policy: read/write/command/web/computer/connector/send_out
    /// mapped to always / ask / never.
    #[serde(default)]
    pub category_permissions: HashMap<String, String>,
    /// External MCP tool policy: never / ask (read-only auto, mutating gated) / always.
    /// Missing in older configs defaults to `never`, so MCP tools are no longer an
    /// allowlist bypass.
    #[serde(default = "default_mcp_permission")]
    pub mcp_permission: String,
}

fn default_mcp_permission() -> String {
    "never".to_string()
}

fn default_allowed_tools() -> Vec<String> {
    [
        "get_time",
        "list_notes",
        "read_file",
        "write_file",
        "edit_file",
        "list_dir",
        "find_files",
        "search_text",
        "trash_file",
        "run_command",
        "web_search",
        "web_fetch",
        "memory_add",
        "memory_update",
        "memory_remove",
        "memory_search",
        "memory_get",
        "knowledge_search",
        "knowledge_read",
        "knowledge_create",
        "knowledge_update",
        "knowledge_delete",
        "skill_list",
        "skill_read",
        "skill_propose",
        "routine_query",
        "routine_propose",
        "personal_todo",
        "todo_list",
        "todo_update",
    ]
    .into_iter()
    .map(str::to_string)
    .collect()
}

impl Default for PolicySettings {
    fn default() -> Self {
        Self {
            security_preset: "standard".to_string(),
            allowed_tools: Vec::new(),
            auto_approve_tools: Vec::new(),
            category_permissions: HashMap::new(),
            mcp_permission: default_mcp_permission(),
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UiSettings {
    #[serde(default = "default_hotkey")]
    pub hotkey: String,
    #[serde(default = "default_width")]
    pub width: u32,
    #[serde(default = "default_height")]
    pub height: u32,
    #[serde(default = "default_quick_height")]
    pub quick_height: u32,
    /// Content scale for the GPUI launcher (0.75–1.5, 1.0 = default).
    #[serde(default = "default_ui_scale")]
    pub scale: f32,
    #[serde(default = "default_pet_enabled")]
    pub pet_enabled: bool,
}

impl Default for UiSettings {
    fn default() -> Self {
        Self {
            hotkey: default_hotkey(),
            width: default_width(),
            height: default_height(),
            quick_height: default_quick_height(),
            scale: default_ui_scale(),
            pet_enabled: default_pet_enabled(),
        }
    }
}

fn default_pet_enabled() -> bool {
    true
}

fn default_true() -> bool {
    true
}

fn default_vision_models() -> Vec<String> {
    vec!["yolo11n".to_string(), "ppocrv4".to_string()]
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct VisionSettings {
    /// Master switch: when enabled, platformd configures the managed local
    /// vision worker from installed/selected models and auto-installs missing
    /// selected models if `autoInstall` is true.
    #[serde(default)]
    pub enabled: bool,
    /// Automatically download/install selected models when enabled.
    #[serde(default = "default_true")]
    pub auto_install: bool,
    /// Model ids from the built-in catalog selected for installation/use.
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

#[derive(Clone, Debug, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct VisionRuntimeConfig {
    #[serde(default)]
    pub worker_binary: Option<PathBuf>,
    #[serde(default)]
    pub model_dir: Option<PathBuf>,
    #[serde(default)]
    pub cache_dir: Option<PathBuf>,
}

#[derive(Clone, Debug, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct MutableSettings {
    #[serde(default)]
    pub runtime: RuntimeSettings,
    #[serde(default)]
    pub policy: PolicySettings,
    #[serde(default)]
    pub ui: UiSettings,
    #[serde(default)]
    pub sandbox: SandboxConfig,
    #[serde(default)]
    pub vision: VisionSettings,
}

impl MutableSettings {
    pub fn validate(&self, known_tools: &[&str]) -> Result<(), String> {
        if self.runtime.engine.trim().is_empty() {
            return Err("runtime.engine 不能为空".into());
        }
        if let Some(name) = self
            .runtime
            .model_token_env
            .as_deref()
            .map(str::trim)
            .filter(|value| !value.is_empty())
        {
            let mut chars = name.chars();
            let starts_ok = chars
                .next()
                .is_some_and(|ch| ch.is_ascii_alphabetic() || ch == '_');
            if !starts_ok
                || name.len() > 128
                || !chars.all(|ch| ch.is_ascii_alphanumeric() || ch == '_')
            {
                return Err(
                    "runtime.modelTokenEnv 必须是环境变量名（如 TOKENPLAN_A），不能填写真实密钥"
                        .into(),
                );
            }
        }
        if let Some(url) = self
            .runtime
            .base_url
            .as_deref()
            .map(str::trim)
            .filter(|value| !value.is_empty())
        {
            if !(url.starts_with("http://") || url.starts_with("https://")) {
                return Err("runtime.baseUrl 必须以 http:// 或 https:// 开头".into());
            }
        }
        if self.runtime.budget_seconds < 5 || self.runtime.budget_seconds > 86_400 {
            return Err("runtime.budgetSeconds 需在 5–86400 之间".into());
        }
        if self.runtime.heartbeat_interval_seconds < 1
            || self.runtime.heartbeat_interval_seconds >= self.runtime.lease_seconds
        {
            return Err("心跳间隔必须小于租期且至少为 1 秒".into());
        }
        if self.runtime.lease_seconds > 3600 {
            return Err("runtime.leaseSeconds 不能超过 3600".into());
        }
        if self.runtime.idle_timeout_seconds < 15 || self.runtime.idle_timeout_seconds > 3600 {
            return Err("runtime.idleTimeoutSeconds 需在 15–3600 之间".into());
        }
        if self.ui.width < 360
            || self.ui.width > 2400
            || self.ui.height < 240
            || self.ui.height > 1600
            || self.ui.quick_height < 240
            || self.ui.quick_height > 1600
        {
            return Err("窗口尺寸超出允许范围".into());
        }
        if !(0.75..=1.5).contains(&self.ui.scale) {
            return Err("ui.scale 需在 0.75–1.5 之间".into());
        }
        if self.ui.hotkey.trim().is_empty() {
            return Err("ui.hotkey 不能为空".into());
        }
        for name in self
            .policy
            .allowed_tools
            .iter()
            .chain(self.policy.auto_approve_tools.iter())
        {
            if !known_tools.contains(&name.as_str()) {
                return Err(format!("未知工具: {name}"));
            }
        }
        if self
            .policy
            .auto_approve_tools
            .iter()
            .any(|t| !self.policy.allowed_tools.contains(t))
        {
            return Err("自动批准的工具必须同时在允许列表内".into());
        }
        if !matches!(
            self.policy.security_preset.as_str(),
            "" | "custom" | "readonly" | "standard" | "workspace" | "full"
        ) {
            return Err("policy.securityPreset 只能是 custom/readonly/standard/workspace/full".into());
        }
        if !matches!(
            self.policy.mcp_permission.as_str(),
            "never" | "ask" | "always"
        ) {
            return Err("policy.mcpPermission 只能是 never/ask/always".into());
        }
        for (category, mode) in &self.policy.category_permissions {
            if !matches!(
                category.as_str(),
                "read" | "write" | "command" | "web" | "computer" | "connector" | "send_out"
                    | "config"
            ) {
                return Err(format!("未知工具权限分类: {category}"));
            }
            if !matches!(mode.as_str(), "always" | "ask" | "never") {
                return Err(format!("权限分类 {category} 只能是 always/ask/never"));
            }
        }
        if !matches!(
            self.sandbox.mode.as_str(),
            "off" | "auto" | "bwrap" | "seatbelt" | "adapter"
        ) {
            return Err(
                "sandbox.mode 只能是 off / auto / bwrap / seatbelt / adapter".into(),
            );
        }
        if self.vision.models.len() > 32 {
            return Err("vision.models 最多 32 项".into());
        }
        let mut seen = std::collections::HashSet::new();
        for id in &self.vision.models {
            if id.trim().is_empty() || !seen.insert(id.clone()) {
                return Err("vision.models 包含空值或重复模型 id".into());
            }
        }
        Ok(())
    }
}

fn double_option<'de, D, T>(deserializer: D) -> Result<Option<Option<T>>, D::Error>
where
    D: serde::Deserializer<'de>,
    T: serde::Deserialize<'de>,
{
    Option::<T>::deserialize(deserializer).map(Some)
}

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct RuntimeSettingsPatch {
    pub engine: Option<String>,
    #[serde(default, deserialize_with = "double_option")]
    pub model_id: Option<Option<String>>,
    #[serde(default, deserialize_with = "double_option")]
    pub base_url: Option<Option<String>>,
    #[serde(default, deserialize_with = "double_option")]
    pub model_token_env: Option<Option<String>>,
    pub budget_seconds: Option<u32>,
    pub heartbeat_interval_seconds: Option<u32>,
    pub lease_seconds: Option<u32>,
    pub idle_timeout_seconds: Option<u32>,
    #[serde(default, deserialize_with = "double_option")]
    pub provider_id: Option<Option<String>>,
    #[serde(default, deserialize_with = "double_option")]
    pub max_cost_micros: Option<Option<u64>>,
    pub input_price_micros_per_1k: Option<u64>,
    pub output_price_micros_per_1k: Option<u64>,
}

impl RuntimeSettingsPatch {
    fn is_empty(&self) -> bool {
        self.engine.is_none()
            && self.model_id.is_none()
            && self.base_url.is_none()
            && self.model_token_env.is_none()
            && self.budget_seconds.is_none()
            && self.heartbeat_interval_seconds.is_none()
            && self.lease_seconds.is_none()
            && self.idle_timeout_seconds.is_none()
            && self.provider_id.is_none()
            && self.max_cost_micros.is_none()
            && self.input_price_micros_per_1k.is_none()
            && self.output_price_micros_per_1k.is_none()
    }

    fn touches_sensitive(&self) -> bool {
        self.engine.is_some()
            || self.model_id.is_some()
            || self.base_url.is_some()
            || self.model_token_env.is_some()
            || self.provider_id.is_some()
            || self.max_cost_micros.is_some()
            || self.input_price_micros_per_1k.is_some()
            || self.output_price_micros_per_1k.is_some()
    }
}

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct PolicySettingsPatch {
    pub security_preset: Option<String>,
    pub allowed_tools: Option<Vec<String>>,
    pub auto_approve_tools: Option<Vec<String>>,
    pub category_permissions: Option<HashMap<String, String>>,
    pub mcp_permission: Option<String>,
}

impl PolicySettingsPatch {
    fn is_empty(&self) -> bool {
        self.security_preset.is_none()
            && self.allowed_tools.is_none()
            && self.auto_approve_tools.is_none()
            && self.category_permissions.is_none()
            && self.mcp_permission.is_none()
    }
}

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct UiSettingsPatch {
    pub hotkey: Option<String>,
    pub width: Option<u32>,
    pub height: Option<u32>,
    pub quick_height: Option<u32>,
    pub scale: Option<f32>,
    pub pet_enabled: Option<bool>,
}

impl UiSettingsPatch {
    fn is_empty(&self) -> bool {
        self.hotkey.is_none()
            && self.width.is_none()
            && self.height.is_none()
            && self.quick_height.is_none()
            && self.scale.is_none()
            && self.pet_enabled.is_none()
    }
}

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct SandboxSettingsPatch {
    pub mode: Option<String>,
    pub network: Option<bool>,
    pub allowed_domains: Option<Vec<String>>,
}

impl SandboxSettingsPatch {
    fn is_empty(&self) -> bool {
        self.mode.is_none() && self.network.is_none() && self.allowed_domains.is_none()
    }
}

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct VisionSettingsPatch {
    pub enabled: Option<bool>,
    pub auto_install: Option<bool>,
    pub models: Option<Vec<String>>,
}

impl VisionSettingsPatch {
    fn is_empty(&self) -> bool {
        self.enabled.is_none() && self.auto_install.is_none() && self.models.is_none()
    }
}

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct SettingsPatch {
    #[serde(default)]
    pub runtime: Option<RuntimeSettingsPatch>,
    #[serde(default)]
    pub policy: Option<PolicySettingsPatch>,
    #[serde(default)]
    pub ui: Option<UiSettingsPatch>,
    #[serde(default)]
    pub sandbox: Option<SandboxSettingsPatch>,
    #[serde(default)]
    pub vision: Option<VisionSettingsPatch>,
}

impl SettingsPatch {
    pub(crate) fn is_empty(&self) -> bool {
        self.runtime.as_ref().map(RuntimeSettingsPatch::is_empty).unwrap_or(true)
            && self.policy.as_ref().map(PolicySettingsPatch::is_empty).unwrap_or(true)
            && self.ui.as_ref().map(UiSettingsPatch::is_empty).unwrap_or(true)
            && self.sandbox
                .as_ref()
                .map(SandboxSettingsPatch::is_empty)
                .unwrap_or(true)
            && self
                .vision
                .as_ref()
                .map(VisionSettingsPatch::is_empty)
                .unwrap_or(true)
    }

    /// Policy, sandbox, and provider/model endpoint changes always require a
    /// fresh per-patch human approval, even when settings_update is
    /// auto-approved or a persistent grant exists.
    pub(crate) fn touches_sensitive(&self) -> bool {
        self.policy
            .as_ref()
            .is_some_and(|patch| !patch.is_empty())
            || self
                .sandbox
                .as_ref()
                .is_some_and(|patch| !patch.is_empty())
            || self
                .runtime
                .as_ref()
                .is_some_and(RuntimeSettingsPatch::touches_sensitive)
            || self
                .vision
                .as_ref()
                .is_some_and(|patch| !patch.is_empty())
    }

    pub(crate) fn apply(&self, mut current: MutableSettings) -> Result<MutableSettings, String> {
        if let Some(patch) = &self.runtime {
            if let Some(value) = &patch.engine {
                current.runtime.engine = value.clone();
            }
            if let Some(value) = &patch.model_id {
                current.runtime.model_id = value.clone();
            }
            if let Some(value) = &patch.base_url {
                current.runtime.base_url = value.clone();
            }
            if let Some(value) = &patch.model_token_env {
                current.runtime.model_token_env = value.clone();
            }
            if let Some(value) = patch.budget_seconds {
                current.runtime.budget_seconds = value;
            }
            if let Some(value) = patch.heartbeat_interval_seconds {
                current.runtime.heartbeat_interval_seconds = value;
            }
            if let Some(value) = patch.lease_seconds {
                current.runtime.lease_seconds = value;
            }
            if let Some(value) = patch.idle_timeout_seconds {
                current.runtime.idle_timeout_seconds = value;
            }
            if let Some(value) = &patch.provider_id {
                current.runtime.provider_id = value.clone();
            }
            if let Some(value) = patch.max_cost_micros {
                current.runtime.max_cost_micros = value;
            }
            if let Some(value) = patch.input_price_micros_per_1k {
                current.runtime.input_price_micros_per_1k = value;
            }
            if let Some(value) = patch.output_price_micros_per_1k {
                current.runtime.output_price_micros_per_1k = value;
            }
        }
        if let Some(patch) = &self.policy {
            if let Some(value) = &patch.security_preset {
                current.policy.security_preset = value.trim().to_string();
            }
            if let Some(value) = &patch.allowed_tools {
                current.policy.allowed_tools = value.clone();
            }
            if let Some(value) = &patch.auto_approve_tools {
                current.policy.auto_approve_tools = value.clone();
            }
            if let Some(value) = &patch.category_permissions {
                current.policy.category_permissions = value.clone();
            }
            if let Some(value) = &patch.mcp_permission {
                current.policy.mcp_permission = value.trim().to_string();
            }
            let manual_edit = patch.allowed_tools.is_some()
                || patch.auto_approve_tools.is_some()
                || patch.category_permissions.is_some()
                || patch.mcp_permission.is_some();
            if manual_edit && patch.security_preset.is_none() {
                current.policy.security_preset = "custom".to_string();
            }
        }
        if let Some(patch) = &self.ui {
            if patch.hotkey.is_some() {
                return Err(
                    "ui.hotkey 仅用于 i3 配置参考，不能通过 agent 工具修改；请人工修改 i3 配置并同步"
                        .to_string(),
                );
            }
            if let Some(value) = patch.width {
                current.ui.width = value;
            }
            if let Some(value) = patch.height {
                current.ui.height = value;
            }
            if let Some(value) = patch.quick_height {
                current.ui.quick_height = value;
            }
            if let Some(value) = patch.scale {
                current.ui.scale = value;
            }
            if let Some(value) = patch.pet_enabled {
                current.ui.pet_enabled = value;
            }
        }
        if let Some(patch) = &self.sandbox {
            if let Some(value) = &patch.mode {
                current.sandbox.mode = value.clone();
            }
            if let Some(value) = patch.network {
                current.sandbox.network = value;
            }
            if let Some(value) = &patch.allowed_domains {
                current.sandbox.allowed_domains = value.clone();
            }
        }
        if let Some(patch) = &self.vision {
            if let Some(value) = patch.enabled {
                current.vision.enabled = value;
            }
            if let Some(value) = patch.auto_install {
                current.vision.auto_install = value;
            }
            if let Some(value) = &patch.models {
                current.vision.models = value.clone();
            }
        }
        Ok(current)
    }
}

fn diff_settings_values(
    path: &str,
    before: &serde_json::Value,
    after: &serde_json::Value,
    changed: &mut Vec<String>,
) {
    if before == after {
        return;
    }
    match (before, after) {
        (serde_json::Value::Object(left), serde_json::Value::Object(right)) => {
            let mut keys: Vec<&String> = left.keys().chain(right.keys()).collect();
            keys.sort();
            keys.dedup();
            for key in keys {
                let next = if path.is_empty() {
                    key.clone()
                } else {
                    format!("{path}.{key}")
                };
                match (left.get(key), right.get(key)) {
                    (Some(left_value), Some(right_value)) => {
                        diff_settings_values(&next, left_value, right_value, changed)
                    }
                    _ => changed.push(next),
                }
            }
        }
        _ => changed.push(path.to_string()),
    }
}

pub(crate) fn settings_update_requires_fresh_approval(args: &serde_json::Value) -> bool {
    let Some(patch_value) = args.get("patch") else {
        return false;
    };
    serde_json::from_value::<SettingsPatch>(patch_value.clone())
        .map(|patch| patch.touches_sensitive())
        .unwrap_or(false)
}

pub(crate) fn changed_settings_paths(
    before: &MutableSettings,
    after: &MutableSettings,
) -> Vec<String> {
    let before_value = serde_json::to_value(before).unwrap_or(serde_json::Value::Null);
    let after_value = serde_json::to_value(after).unwrap_or(serde_json::Value::Null);
    let mut changed = Vec::new();
    diff_settings_values("", &before_value, &after_value, &mut changed);
    changed
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SandboxConfig {
    /// `off` | `auto`（按当前系统自动选择 bwrap/sandbox-exec/adapter，缺省直接执行）| `bwrap`（Linux 强制）| `seatbelt`（macOS 强制）| `adapter`（外部适配器）
    #[serde(default = "default_sandbox_mode")]
    pub mode: String,
    /// 是否允许沙箱命令访问网络（默认 false）。
    #[serde(default)]
    pub network: bool,
    /// 允许访问的 HTTP 域名白名单（web_fetch/browser_request 等平台 HTTP 工具）。
    #[serde(default)]
    pub allowed_domains: Vec<String>,
}

fn default_sandbox_mode() -> String {
    "auto".to_string()
}

impl Default for SandboxConfig {
    fn default() -> Self {
        Self {
            mode: default_sandbox_mode(),
            network: false,
            allowed_domains: Vec::new(),
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BackgroundConfig {
    /// Restart lost tasks with a saved command when the daemon starts.
    #[serde(default)]
    pub recover_on_start: bool,
    #[serde(default = "default_max_recover")]
    pub max_recover: u32,
}

fn default_max_recover() -> u32 {
    10
}

impl Default for BackgroundConfig {
    fn default() -> Self {
        Self {
            recover_on_start: false,
            max_recover: default_max_recover(),
        }
    }
}

fn default_cleanup_interval() -> u64 {
    21_600
}

fn default_callback_retention_days() -> u32 {
    7
}

fn default_audit_retention_days() -> u32 {
    90
}

fn default_run_event_retention_days() -> u32 {
    30
}

fn default_background_task_retention_days() -> u32 {
    30
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RetentionConfig {
    #[serde(default = "default_cleanup_interval")]
    pub cleanup_interval_seconds: u64,
    #[serde(default = "default_callback_retention_days")]
    pub callbacks_days: u32,
    #[serde(default = "default_audit_retention_days")]
    pub audit_days: u32,
    #[serde(default = "default_run_event_retention_days")]
    pub run_events_days: u32,
    #[serde(default = "default_background_task_retention_days")]
    pub background_tasks_days: u32,
}

impl Default for RetentionConfig {
    fn default() -> Self {
        Self {
            cleanup_interval_seconds: default_cleanup_interval(),
            callbacks_days: default_callback_retention_days(),
            audit_days: default_audit_retention_days(),
            run_events_days: default_run_event_retention_days(),
            background_tasks_days: default_background_task_retention_days(),
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ConfigFile {
    #[serde(default = "default_listen")]
    pub listen: String,
    pub data_dir: PathBuf,
    #[serde(default = "default_callback_url")]
    pub callback_url: String,
    /// Optional bearer token required from sidecar callbacks.
    #[serde(default)]
    pub callback_token: Option<String>,
    /// Optional bearer token required for `/api/*` management routes.
    #[serde(default)]
    pub api_token: Option<String>,
    #[serde(default)]
    pub sidecar: SidecarConfig,
    #[serde(default)]
    pub model_proxy: ModelProxyConfig,
    #[serde(default)]
    pub sandbox: SandboxConfig,
    #[serde(default)]
    pub background: BackgroundConfig,
    #[serde(default)]
    pub vision: VisionRuntimeConfig,
    #[serde(default)]
    pub retention: RetentionConfig,
    #[serde(default)]
    pub defaults: MutableSettings,
    #[serde(skip)]
    pub config_dir: PathBuf,
}

fn validate_loopback_listen(listen: &str) -> Result<(), String> {
    let listen = listen.trim();
    let host = if let Some(rest) = listen.strip_prefix('[') {
        rest.split(']').next().unwrap_or("")
    } else {
        listen.rsplit_once(':').map(|(host, _)| host).unwrap_or(listen)
    };
    if matches!(host, "127.0.0.1" | "localhost" | "::1") {
        Ok(())
    } else {
        Err(format!(
            "listen 必须绑定回环地址（127.0.0.1 / localhost / ::1），当前: {listen}"
        ))
    }
}

impl ConfigFile {
    pub fn load(path: &Path) -> Result<Self, String> {
        let text = std::fs::read_to_string(path)
            .map_err(|e| format!("读取配置 {} 失败: {e}", path.display()))?;
        let mut cfg: ConfigFile =
            serde_json::from_str(&text).map_err(|e| format!("解析配置 {} 失败: {e}", path.display()))?;
        validate_loopback_listen(&cfg.listen)?;
        if !matches!(cfg.sidecar.delivery.as_str(), "callback" | "sse") {
            return Err(format!(
                "sidecar.delivery 只能是 callback 或 sse（当前 {}）",
                cfg.sidecar.delivery
            ));
        }
        if cfg.model_proxy.token_grace_seconds > 3600 {
            return Err("modelProxy.tokenGraceSeconds 不能超过 3600".into());
        }
        if cfg.model_proxy.first_byte_timeout_seconds < 5
            || cfg.model_proxy.first_byte_timeout_seconds > 3600
        {
            return Err("modelProxy.firstByteTimeoutSeconds 需在 5–3600 之间".into());
        }
        if cfg.model_proxy.stream_idle_timeout_seconds < 5
            || cfg.model_proxy.stream_idle_timeout_seconds > 3600
        {
            return Err("modelProxy.streamIdleTimeoutSeconds 需在 5–3600 之间".into());
        }
        if let Some(url) = cfg
            .model_proxy
            .advertise_url
            .as_deref()
            .map(str::trim)
            .filter(|value| !value.is_empty())
        {
            if !(url.starts_with("http://") || url.starts_with("https://")) {
                return Err("modelProxy.advertiseUrl 必须以 http:// 或 https:// 开头".into());
            }
        }
        if !matches!(
            cfg.sandbox.mode.as_str(),
            "off" | "auto" | "bwrap" | "seatbelt" | "adapter"
        ) {
            return Err(format!(
                "sandbox.mode 只能是 off / auto / bwrap / seatbelt / adapter（当前 {}）",
                cfg.sandbox.mode
            ));
        }
        if cfg.retention.cleanup_interval_seconds > 604_800 {
            return Err("retention.cleanupIntervalSeconds 不能超过 604800".into());
        }
        for (name, days) in [
            ("callbacksDays", cfg.retention.callbacks_days),
            ("auditDays", cfg.retention.audit_days),
            ("runEventsDays", cfg.retention.run_events_days),
            ("backgroundTasksDays", cfg.retention.background_tasks_days),
        ] {
            if days > 3650 {
                return Err(format!("retention.{name} 不能超过 3650"));
            }
        }
        let base = path
            .parent()
            .filter(|p| !p.as_os_str().is_empty())
            .unwrap_or_else(|| Path::new("."));
        if cfg.data_dir.is_relative() {
            cfg.data_dir = base.join(&cfg.data_dir);
        }
        if let Some(p) = &cfg.sidecar.binary {
            if p.is_relative() {
                cfg.sidecar.binary = Some(base.join(p));
            }
        }
        if let Some(p) = &cfg.sidecar.config_path {
            if p.is_relative() {
                cfg.sidecar.config_path = Some(base.join(p));
            }
        }
        if let Some(p) = &cfg.sidecar.work_root {
            if p.is_relative() {
                cfg.sidecar.work_root = Some(base.join(p));
            }
        }
        cfg.config_dir = base.to_path_buf();
        if let Some(p) = &cfg.vision.worker_binary {
            if p.is_relative() {
                cfg.vision.worker_binary = Some(base.join(p));
            }
        }
        if let Some(p) = &cfg.vision.model_dir {
            if p.is_relative() {
                cfg.vision.model_dir = Some(base.join(p));
            }
        }
        if let Some(p) = &cfg.vision.cache_dir {
            if p.is_relative() {
                cfg.vision.cache_dir = Some(base.join(p));
            }
        }
        Ok(cfg)
    }
}
