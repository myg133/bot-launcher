use agent_sidecar_contracts::{
    Error, SchemaDocument, Scope, ToolSpec, ToolSpecAnnotations, TrustLevel,
};
use base64::Engine;
use chrono::{FixedOffset, Local, Utc};
use serde_json::{json, Value};
use sqlx::sqlite::SqlitePool;
use std::path::{Component, Path, PathBuf};
use std::process::Stdio;
use std::sync::Arc;
use std::time::{Duration, Instant};
use uuid::Uuid;

mod capabilities_tools;
mod computer;
mod definitions;
mod fs_web;
mod media;
mod office_media;
mod schema;
mod settings;
mod tasks;

pub use definitions::build_tools;
pub(crate) use schema::{schema_object, tool};
use media::*;

use crate::background;
use crate::browser::BrowserManager;
use crate::capabilities;
use crate::config::SandboxConfig;
use crate::office;
use crate::text::truncate_text;

#[derive(Clone, Debug)]
pub struct ToolDef {
    pub name: String,
    pub spec: ToolSpec,
    pub mutating: bool,
}

#[derive(Clone, Debug)]
pub struct WorkRoot {
    pub path: PathBuf,
    pub read_only: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum WorkPathAccess {
    Read,
    Write,
}

pub struct ToolContext {
    pub pool: SqlitePool,
    pub data_dir: PathBuf,
    pub workdir: PathBuf,
    pub session_id: String,
    pub run_id: String,
    pub bot_id: Option<String>,
    pub group_id: Option<String>,
    pub http: reqwest::Client,
    pub browser: Arc<BrowserManager>,
    pub background: Arc<background::BackgroundManager>,
    pub sandbox: SandboxConfig,
    pub app: Option<crate::AppState>,
    pub extra_workdirs: Vec<WorkRoot>,
}

pub fn tool_error(code: &str, message: impl Into<String>, retryable: bool) -> Error {
    Error {
        code: code.into(),
        message: message.into(),
        details: None,
        retryable: Some(retryable),
    }
}

pub(crate) fn string_arg<'a>(args: &'a Value, key: &str) -> Option<&'a str> {
    args.get(key).and_then(Value::as_str)
}

pub(crate) fn int_arg(args: &Value, key: &str) -> Option<i64> {
    args.get(key).and_then(|value| {
        value.as_i64().or_else(|| {
            value
                .as_f64()
                .filter(|number| number.is_finite() && number.fract() == 0.0)
                .map(|number| number as i64)
        })
    })
}

pub(crate) fn bool_arg(args: &Value, key: &str) -> Option<bool> {
    args.get(key).and_then(Value::as_bool)
}

fn window_id_arg(args: &Value, key: &str) -> Option<String> {
    args.get(key).and_then(|value| {
        value
            .as_str()
            .map(str::trim)
            .filter(|text| !text.is_empty())
            .map(str::to_string)
            .or_else(|| value.as_i64().map(|id| id.to_string()))
    })
}

fn combo_arg_to_keys(args: &Value) -> Result<Option<String>, Error> {
    let Some(value) = args.get("combo").filter(|value| !value.is_null()) else {
        return Ok(None);
    };
    let items = value
        .as_array()
        .ok_or_else(|| tool_error("INVALID_TOOL_ARGS", "combo 必须是字符串数组", true))?;
    if items.is_empty() || items.len() > 5 {
        return Err(tool_error(
            "INVALID_TOOL_ARGS",
            "combo 需要 1–5 个按键",
            true,
        ));
    }
    let mut parts = Vec::with_capacity(items.len());
    for item in items {
        let raw = item
            .as_str()
            .map(str::trim)
            .filter(|text| !text.is_empty())
            .ok_or_else(|| tool_error("INVALID_TOOL_ARGS", "combo 项必须是字符串", true))?;
        let lower = raw.to_ascii_lowercase();
        let mapped = match lower.as_str() {
            "cmd" | "command" | "meta" => {
                if cfg!(target_os = "macos") {
                    "cmd".to_string()
                } else if cfg!(target_os = "windows") {
                    return Err(tool_error(
                        "INVALID_TOOL_ARGS",
                        "Windows 原生按键不支持 cmd 修饰键，请使用 ctrl/alt/shift",
                        true,
                    ));
                } else {
                    "super".to_string()
                }
            }
            "control" => "ctrl".to_string(),
            "option" => "alt".to_string(),
            "enter" => "Return".to_string(),
            "esc" => "Escape".to_string(),
            "delete" | "backspace" => "BackSpace".to_string(),
            _ => raw.to_string(),
        };
        parts.push(mapped);
    }
    Ok(Some(parts.join("+")))
}

async fn focus_window_from_args(args: &Value) -> Result<Option<Value>, Error> {
    let window_id = window_id_arg(args, "window_id");
    let title = string_arg(args, "title");
    let app = string_arg(args, "app");
    let target = crate::computer::WindowTarget {
        window_id: window_id.as_deref(),
        title,
        app,
    };
    if target.is_empty() {
        return Ok(None);
    }
    crate::computer::focus_window_target(target)
        .await
        .map_err(|message| map_computer_error("WINDOW_TARGET_FAILED", message, true))
}

fn annotate_pointer_result(out: &mut Value, resolved: &crate::computer::ResolvedPointer) {
    let Some(map) = out.as_object_mut() else {
        return;
    };
    if let Some(screenshot_id) = &resolved.screenshot_id {
        map.insert("screenshotId".into(), json!(screenshot_id));
        map.insert("coordinateSpace".into(), json!("screenshot"));
        if let Some((origin_x, origin_y)) = resolved.origin {
            map.insert("screenshotOrigin".into(), json!({"x": origin_x, "y": origin_y}));
        }
        if let (Some(width), Some(height)) = (resolved.width, resolved.height) {
            map.insert("screenshotSize".into(), json!({"width": width, "height": height}));
        }
    }
}

fn validate_open_file_target(path: &Path) -> Result<(), Error> {
    let Ok(metadata) = std::fs::metadata(path) else {
        return Ok(());
    };
    if metadata.is_dir() {
        return Err(tool_error(
            "INVALID_FILE_TARGET",
            "open_file 仅用于打开文档文件；目录请在文件管理器中查看或用 list_dir",
            true,
        ));
    }
    let name = path
        .file_name()
        .map(|value| value.to_string_lossy().to_ascii_lowercase())
        .unwrap_or_default();
    let ext = path
        .extension()
        .map(|value| value.to_string_lossy().to_ascii_lowercase())
        .unwrap_or_default();
    let blocked_extensions = [
        "exe", "com", "bat", "cmd", "ps1", "msi", "appimage", "desktop", "sh", "bash",
        "zsh", "fish", "py", "pyw", "js", "mjs", "cjs", "ts", "vbs", "vbe", "scr",
        "jar", "run", "bin", "out",
    ];
    if blocked_extensions.contains(&ext.as_str()) {
        return Err(tool_error(
            "INVALID_FILE_TARGET",
            format!("不能通过 open_file 打开程序或脚本: {name}"),
            true,
        ));
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        if metadata.permissions().mode() & 0o111 != 0 {
            return Err(tool_error(
                "INVALID_FILE_TARGET",
                format!("不能通过 open_file 打开可执行文件: {name}"),
                true,
            ));
        }
    }
    Ok(())
}

fn map_computer_error(default_code: &str, message: String, retryable: bool) -> Error {
    if let Some(rest) = message.strip_prefix("WINDOW_TARGET_HIDDEN:") {
        return tool_error("WINDOW_TARGET_HIDDEN", rest.trim(), true);
    }
    if let Some(rest) = message.strip_prefix("WINDOW_TARGET_NOT_FOUND:") {
        return tool_error("WINDOW_TARGET_NOT_FOUND", rest.trim(), retryable);
    }
    tool_error(default_code, message, retryable)
}

fn map_a11y_error(message: String) -> Error {
    let (code, rest) = match message.split_once(':') {
        Some((prefix, rest))
            if !prefix.is_empty()
                && prefix
                    .chars()
                    .all(|ch| ch.is_ascii_uppercase() || ch == '_') =>
        {
            (prefix, rest.trim())
        }
        _ => ("A11Y_FAILED", message.as_str()),
    };
    let retryable = matches!(
        code,
        "STALE_ELEMENT" | "ELEMENT_ACTION_FAILED" | "A11Y_TIMEOUT" | "A11Y_TARGET_NOT_FOUND"
    );
    tool_error(code, rest, retryable)
}

pub(crate) fn reject_unknown_args(
    obj: &serde_json::Map<String, Value>,
    allowed: &[&str],
) -> Result<(), Error> {
    if let Some(key) = obj.keys().find(|key| !allowed.contains(&key.as_str())) {
        return Err(tool_error(
            "INVALID_TOOL_ARGS",
            format!("工具入参包含未声明字段: {key}"),
            true,
        ));
    }
    Ok(())
}

pub(crate) fn db_err(error: sqlx::Error) -> Error {
    tool_error("DATABASE_ERROR", format!("本地数据操作失败: {error}"), false)
}

fn canonicalize_work_candidate(candidate: &Path) -> Result<PathBuf, Error> {
    let mut current = candidate.to_path_buf();
    let mut tail: Vec<std::ffi::OsString> = Vec::new();
    loop {
        match std::fs::symlink_metadata(&current) {
            Ok(_) => {
                let resolved = std::fs::canonicalize(&current).map_err(|error| {
                    tool_error(
                        "PATH_RESOLUTION_FAILED",
                        format!("无法解析路径 {}: {error}", current.display()),
                        false,
                    )
                })?;
                let mut complete = resolved;
                for part in tail.iter().rev() {
                    complete.push(part);
                }
                return Ok(complete);
            }
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                let Some(name) = current.file_name() else {
                    return Err(tool_error(
                        "PATH_OUTSIDE_ROOT",
                        "路径不能越出会话工作目录",
                        true,
                    ));
                };
                tail.push(name.to_os_string());
                if !current.pop() {
                    return Err(tool_error(
                        "PATH_OUTSIDE_ROOT",
                        "路径不能越出会话工作目录",
                        true,
                    ));
                }
            }
            Err(error) => {
                return Err(tool_error(
                    "PATH_RESOLUTION_FAILED",
                    format!("无法检查路径 {}: {error}", current.display()),
                    false,
                ));
            }
        }
    }
}

pub(crate) fn resolve_work_path(
    ctx: &ToolContext,
    raw: Option<&str>,
    access: WorkPathAccess,
) -> Result<PathBuf, Error> {
    let raw = raw.unwrap_or(".");
    let path = Path::new(raw);
    if path
        .components()
        .any(|component| matches!(component, Component::ParentDir))
    {
        return Err(tool_error(
            "PATH_OUTSIDE_ROOT",
            "路径不能越出会话工作目录",
            true,
        ));
    }
    if !path.is_absolute()
        && path
            .components()
            .any(|component| matches!(component, Component::RootDir | Component::Prefix(_)))
    {
        return Err(tool_error(
            "PATH_OUTSIDE_ROOT",
            "路径不能越出会话工作目录",
            true,
        ));
    }
    let candidate = if path.is_absolute() {
        path.to_path_buf()
    } else {
        ctx.workdir.join(path)
    };
    let resolved = canonicalize_work_candidate(&candidate)?;
    let workdir_root = std::fs::canonicalize(&ctx.workdir).unwrap_or_else(|_| ctx.workdir.clone());
    if resolved == workdir_root || resolved.starts_with(&workdir_root) {
        return Ok(resolved);
    }
    let mut chosen: Option<(&WorkRoot, PathBuf, usize)> = None;
    for root in &ctx.extra_workdirs {
        let root_path = std::fs::canonicalize(&root.path).unwrap_or_else(|_| root.path.clone());
        if resolved == root_path || resolved.starts_with(&root_path) {
            let depth = root_path.components().count();
            if chosen
                .as_ref()
                .map(|(_, _, current)| depth > *current)
                .unwrap_or(true)
            {
                chosen = Some((root, root_path, depth));
            }
        }
    }
    let Some((root, root_path, _)) = chosen else {
        return Err(tool_error(
            "PATH_OUTSIDE_ROOT",
            "绝对路径必须位于会话工作目录或已授权工作位置内",
            true,
        ));
    };
    if access == WorkPathAccess::Write && root.read_only {
        return Err(tool_error(
            "PATH_READ_ONLY",
            format!("工作位置为只读，不能写入: {}", root_path.display()),
            false,
        ));
    }
    Ok(resolved)
}

pub(crate) fn resolve_work_read_path(ctx: &ToolContext, raw: Option<&str>) -> Result<PathBuf, Error> {
    resolve_work_path(ctx, raw, WorkPathAccess::Read)
}

pub(crate) fn resolve_work_write_path(ctx: &ToolContext, raw: Option<&str>) -> Result<PathBuf, Error> {
    resolve_work_path(ctx, raw, WorkPathAccess::Write)
}

async fn capture_desktop_screenshot(
    args: &Value,
    ctx: &ToolContext,
    prefix: &str,
) -> Result<(Value, std::path::PathBuf), Error> {
    let default_name = format!("{prefix}-{}.png", Utc::now().timestamp_millis());
    let raw = string_arg(args, "path").unwrap_or(&default_name);
    let path = resolve_work_write_path(ctx, Some(raw))?;
    let region = match args.get("region") {
        None | Some(Value::Null) => None,
        Some(Value::Object(map)) => {
            let x = map.get("x").and_then(Value::as_i64).ok_or_else(|| {
                tool_error("INVALID_TOOL_ARGS", "region.x 必须是整数", true)
            })?;
            let y = map.get("y").and_then(Value::as_i64).ok_or_else(|| {
                tool_error("INVALID_TOOL_ARGS", "region.y 必须是整数", true)
            })?;
            let width = map
                .get("width")
                .and_then(Value::as_u64)
                .filter(|value| *value > 0 && *value <= 100_000)
                .ok_or_else(|| {
                    tool_error("INVALID_TOOL_ARGS", "region.width 必须是 1–100000 的整数", true)
                })? as u32;
            let height = map
                .get("height")
                .and_then(Value::as_u64)
                .filter(|value| *value > 0 && *value <= 100_000)
                .ok_or_else(|| {
                    tool_error("INVALID_TOOL_ARGS", "region.height 必须是 1–100000 的整数", true)
                })? as u32;
            Some((x, y, width, height))
        }
        Some(_) => {
            return Err(tool_error("INVALID_TOOL_ARGS", "region 必须是对象", true))
        }
    };
    let window_id = window_id_arg(args, "window_id");
    let result = crate::computer::screenshot_with_options(crate::computer::ScreenshotRequest {
        path: &path,
        window_id: window_id.as_deref(),
        title: string_arg(args, "title"),
        app: string_arg(args, "app"),
        region,
        run_id: Some(&ctx.run_id),
    })
    .await
    .map_err(|message| map_computer_error("SCREENSHOT_FAILED", message, true))?;
    let mut out = result;
    crate::a11y::invalidate_elements();
    if let Some(map) = out.as_object_mut() {
        map.insert("path".into(), json!(raw));
        map.entry("width".to_string()).or_insert(Value::Null);
        map.entry("height".to_string()).or_insert(Value::Null);
        map.entry("bytes".to_string()).or_insert(json!(0));
        map.entry("ok".to_string()).or_insert(json!(true));
    }
    Ok((out, path))
}

pub async fn execute_tool(
    def: &ToolDef,
    args: &Value,
    notes_dir: &Path,
    ctx: &ToolContext,
) -> Result<Value, Error> {
    if !crate::cua::is_cua_tool(&def.name) {
        return execute_tool_inner(def, args, notes_dir, ctx).await;
    }
    let started = Instant::now();
    let mut result = run_cua_once(def, args, notes_dir, ctx).await;
    if matches!(
        &result,
        Err(error) if error.code == "WINDOW_TARGET_HIDDEN"
    ) {
        match crate::cua::handle_visibility_handoff(ctx, &def.name, args).await {
            Ok(true) => result = run_cua_retry(def, args, notes_dir, ctx).await,
            Ok(false) => {}
            Err(error) => result = Err(error),
        }
    }
    if matches!(&result, Err(error) if error.code == "APPROVAL_REQUIRED") {
        return result;
    }
    crate::cua::record_step(ctx, &def.name, args, &result, started).await;
    result
}

async fn run_cua_once(
    def: &ToolDef,
    args: &Value,
    notes_dir: &Path,
    ctx: &ToolContext,
) -> Result<Value, Error> {
    crate::cua::pre_execute(ctx, &def.name, args).await?;
    let foreground = crate::cua::requires_foreground_tool(&def.name, args);
    if foreground {
        crate::cua::wait_for_user_idle(ctx).await?;
    }
    let lease = crate::cua::acquire_foreground_lease(ctx, &def.name, args).await?;
    let result = execute_tool_inner(def, args, notes_dir, ctx).await;
    drop(lease);
    if foreground {
        crate::cua::note_automation_activity();
    }
    result
}

async fn run_cua_retry(
    def: &ToolDef,
    args: &Value,
    notes_dir: &Path,
    ctx: &ToolContext,
) -> Result<Value, Error> {
    crate::cua::wait_for_control(ctx).await?;
    let foreground = crate::cua::requires_foreground_tool(&def.name, args);
    let lease = crate::cua::acquire_foreground_lease(ctx, &def.name, args).await?;
    let result = execute_tool_inner(def, args, notes_dir, ctx).await;
    drop(lease);
    if foreground {
        crate::cua::note_automation_activity();
    }
    result
}

async fn execute_tool_inner(
    def: &ToolDef,
    args: &Value,
    notes_dir: &Path,
    ctx: &ToolContext,
) -> Result<Value, Error> {
    let Some(obj) = args.as_object() else {
        return Err(tool_error(
            "INVALID_TOOL_ARGS",
            "工具参数必须是 JSON 对象",
            true,
        ));
    };
    match def.name.as_str() {
        "get_time" | "list_notes" | "write_note" | "read_file" | "write_file" | "edit_file"
        | "list_dir" | "find_files" | "search_text" | "trash_file" | "run_command"
        | "web_fetch" | "web_search" | "browser_open" | "browser_navigate" | "browser_back"
        | "browser_snapshot" | "browser_click" | "browser_type" | "browser_screenshot"
        | "browser_tabs" | "browser_wait" | "browser_close" => {
            fs_web::execute(&def.name, obj, args, notes_dir, ctx).await
        }
        "screenshot" | "screen_detect" | "ask_user" | "open_app" | "open_file" | "keys"
        | "pointer" | "ui_tree" | "ui_action" | "list_apps" => {
            computer::execute(&def.name, obj, args, notes_dir, ctx).await
        }
        "office_capabilities" | "office_inspect" | "office_read" | "office_preview"
        | "office_validate" | "office_create" | "office_edit" | "office_convert"
        | "image_generation" | "video_generation" => {
            office_media::execute(&def.name, obj, args, notes_dir, ctx).await
        }
        "background_command" | "write_stdin" | "background_status" | "background_list"
        | "background_kill" => {
            tasks::execute(&def.name, obj, args, notes_dir, ctx).await
        }
        "memory_add" | "memory_update" | "memory_remove" | "memory_search" | "memory_get"
        | "knowledge_search" | "knowledge_read" | "knowledge_create" | "knowledge_update"
        | "knowledge_delete" | "skill_list" | "skill_read" | "skill_propose" | "routine_query"
        | "routine_propose" | "personal_todo" | "todo_list" | "todo_update" => {
            capabilities_tools::execute(&def.name, obj, args, notes_dir, ctx).await
        }
        "settings_get" | "settings_update" => {
            settings::execute(&def.name, obj, args, notes_dir, ctx).await
        }
        _ => crate::advanced::execute_tool(def, args, ctx).await,
    }
}

fn require_app_state(ctx: &ToolContext) -> Result<crate::AppState, Error> {
    ctx.app
        .clone()
        .ok_or_else(|| tool_error("APP_STATE_UNAVAILABLE", "工具上下文缺少平台状态", false))
}

/// Capability category used by the policy matrix.
pub(crate) fn tool_category(name: &str) -> &'static str {
    if name.starts_with("mcp__") {
        return "connector";
    }
    if name == "settings_update" {
        return "config";
    }
    if name == "settings_get" {
        return "read";
    }
    match name {
        "run_command" | "background_command" | "write_stdin" | "background_kill"
        | "background_recover" | "python_run" | "js_run" => "command",
        "web_search" | "web_fetch" | "browser_open" | "browser_navigate" | "browser_back"
        | "browser_click" | "browser_type" | "browser_screenshot" | "browser_tabs"
        | "browser_wait" | "browser_close" | "browser_request"
        | "browser_download" | "browser_cookies" | "image_generation" | "video_generation"
        | "comfyui_workflow" | "media_job_status" => "web",
        "screenshot" | "keys" | "pointer" | "ui_tree" | "ui_action" | "open_app" | "open_file"
        | "list_apps" | "computer_status" | "screen_detect" => "computer",
        "calendar_list" | "calendar_add" | "calendar_update" | "calendar_delete" | "contacts_list"
        | "contacts_add" | "contacts_search" | "contacts_delete" | "connector_call"
        | "knowledge_search" | "knowledge_read" | "memory_search" | "memory_get"
        | "mcp_server_tools" => "connector",
        "ask_bot" | "send_to_bot" | "read_bot_chats" | "channel_send" => "send_out",
        "get_time" | "list_notes" | "read_file" | "list_dir" | "find_files" | "search_text"
        | "office_capabilities" | "office_inspect" | "office_read" | "office_preview"
        | "office_validate" | "background_status" | "background_list" | "skill_list"
        | "skill_read" | "skill_propose" | "routine_query" | "routine_propose" | "todo_list"
        | "browser_snapshot" | "code_map" | "code_navigate" | "code_outline" | "code_symbols"
        | "attachments_list" | "attachment_read" | "memory_relations" | "work_location_list"
        | "folder_lock_status" | "sandbox_adapters" | "plugin_list" | "provider_list"
        | "usage_query" | "chat_search" | "auto_check_list" | "task_status" | "group_plan_status"
        | "remote_status" | "acp_status" | "ask_user" => "read",
        "write_note" | "write_file" | "edit_file" | "apply_patch" | "trash_file"
        | "office_create" | "office_edit" | "office_convert" | "office_template"
        | "office_render_check" | "office_to_pdf" | "attachment_store" | "memory_add"
        | "memory_update" | "memory_remove" | "memory_link" | "knowledge_create"
        | "knowledge_update" | "knowledge_delete" | "skill_run" | "personal_todo"
        | "todo_update" | "work_location_add" | "work_location_remove" | "folder_lock_acquire"
        | "folder_lock_release" | "memory_extract" | "memory_sync_project"
        | "project_memory_sync" => "write",
        "browser_upload" => "send_out",
        _ => "write",
    }
}
