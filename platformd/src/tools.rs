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

use crate::background;
use crate::browser::BrowserManager;
use crate::capabilities;
use crate::config::SandboxConfig;
use crate::office;

#[derive(Clone, Debug)]
pub struct ToolDef {
    pub name: String,
    pub spec: ToolSpec,
    pub mutating: bool,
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
    pub extra_workdirs: Vec<PathBuf>,
}

pub(crate) fn schema_object(properties: Value, required: &[&str]) -> SchemaDocument {
    let mut schema = json!({
        "type": "object",
        "properties": properties,
        "additionalProperties": false
    });
    if !required.is_empty() {
        schema["required"] = json!(required);
    }
    schema
}

pub(crate) fn simple_output_schema() -> Option<SchemaDocument> {
    Some(json!({
        "type": "object",
        "properties": {"ok": {"type": "boolean"}},
        "required": ["ok"],
        "additionalProperties": true
    }))
}

pub(crate) fn tool(
    name: &str,
    title: &str,
    description: &str,
    input_schema: SchemaDocument,
    mutating: bool,
    min_trust: TrustLevel,
    timeout_ms: u32,
) -> ToolDef {
    ToolDef {
        name: name.to_string(),
        spec: ToolSpec {
            name: name.to_string(),
            title: Some(title.to_string()),
            description: description.to_string(),
            scope: Scope::Platform,
            input_schema,
            output_schema: simple_output_schema(),
            min_trust,
            timeout_ms: Some(timeout_ms),
            annotations: Some(ToolSpecAnnotations {
                read_only_hint: Some(!mutating),
                idempotent_hint: Some(!mutating),
                destructive_hint: Some(false),
            }),
        },
        mutating,
    }
}

pub fn build_tools() -> Vec<ToolDef> {
    let time_input = schema_object(
        json!({
            "timezone": {"type": "string", "description": "可选：Asia/Shanghai、UTC 或 local"}
        }),
        &[],
    );
    let notes_list_input = schema_object(json!({}), &[]);
    let write_note_input = schema_object(
        json!({
            "title": {"type": "string", "description": "笔记标题（1–120 字符）"},
            "body": {"type": "string", "description": "笔记正文（最多 100000 字符）"}
        }),
        &["title", "body"],
    );
    let empty = schema_object(json!({}), &[]);
    let read_file_input = schema_object(
        json!({
            "path": {"type": "string", "description": "相对工作目录的文件路径"},
            "start_line": {"type": "integer", "description": "可选起始行（1 起）"},
            "end_line": {"type": "integer", "description": "可选结束行（含）"}
        }),
        &["path"],
    );
    let write_file_input = schema_object(
        json!({
            "path": {"type": "string", "description": "相对工作目录的文件路径"},
            "content": {"type": "string", "description": "完整文件内容"}
        }),
        &["path", "content"],
    );
    let edit_file_input = schema_object(
        json!({
            "path": {"type": "string", "description": "相对工作目录的文件路径"},
            "old_text": {"type": "string", "description": "要替换的原文本"},
            "new_text": {"type": "string", "description": "替换后的文本"},
            "replace_all": {"type": "boolean", "description": "是否替换全部匹配"}
        }),
        &["path", "old_text", "new_text"],
    );
    let dir_input = schema_object(
        json!({"path": {"type": "string", "description": "可选目录（相对工作目录）"}}),
        &[],
    );
    let find_files_input = schema_object(
        json!({
            "pattern": {"type": "string", "description": "文件名或相对路径匹配（支持 * ?；不含通配符时按子串匹配）"},
            "path": {"type": "string", "description": "可选搜索子目录"}
        }),
        &["pattern"],
    );
    let search_text_input = schema_object(
        json!({
            "query": {"type": "string", "description": "要查找的文本"},
            "path": {"type": "string", "description": "可选搜索子目录"},
            "case_sensitive": {"type": "boolean", "description": "是否区分大小写"}
        }),
        &["query"],
    );
    let trash_input = schema_object(
        json!({"path": {"type": "string", "description": "要移入回收站的文件/目录（相对工作目录）"}}),
        &["path"],
    );
    let run_command_input = schema_object(
        json!({
            "command": {"type": "string", "description": "要执行的 shell 命令"},
            "timeout_seconds": {"type": "integer", "description": "可选超时秒数（1–300，默认 60）"},
            "pty": {"type": "boolean", "description": "可选：通过伪终端运行（Linux/macOS 使用 script，Windows 使用 winpty 或 PIBOT_PTY_WRAPPER）"}
        }),
        &["command"],
    );
    let web_fetch_input = schema_object(
        json!({
            "url": {"type": "string", "description": "公开 http/https URL（禁止本机/内网地址）"},
            "max_chars": {"type": "integer", "description": "可选返回字符上限（默认 20000）"}
        }),
        &["url"],
    );
    let web_search_input = schema_object(
        json!({
            "query": {"type": "string", "description": "搜索关键词"},
            "max_results": {"type": "integer", "description": "可选结果数量（默认 5）"}
        }),
        &["query"],
    );
    let memory_add_input = schema_object(
        json!({
            "text": {"type": "string", "description": "要记住的内容"},
            "category": {"type": "string", "description": "about_you / work / how_to"},
            "why": {"type": "string", "description": "可选原因（最多 300 字符）"},
            "how": {"type": "string", "description": "可选做法（最多 300 字符）"},
            "scope": {"type": "string", "description": "bot / group / global，默认当前 Bot 或群"},
            "owner_id": {"type": "string", "description": "可选 scope 对应的 bot/group id"}
        }),
        &["text"],
    );
    let memory_update_input = schema_object(
        json!({
            "id": {"type": "string"},
            "category": {"type": "string"},
            "text": {"type": "string"},
            "why": {"type": "string"},
            "how": {"type": "string"},
            "archived": {"type": "boolean"}
        }),
        &["id"],
    );
    let id_input = schema_object(json!({"id": {"type": "string"}}), &["id"]);
    let memory_search_input = schema_object(
        json!({
            "query": {"type": "string", "description": "搜索词，可留空列出最近记忆"},
            "category": {"type": "string", "description": "可选按类别过滤"},
            "limit": {"type": "integer", "description": "最多条数（默认 20）"}
        }),
        &[],
    );
    let knowledge_search_input = schema_object(
        json!({
            "query": {"type": "string", "description": "搜索标题/正文/标签"},
            "scope": {"type": "string", "description": "可选 bot/group/global"}
        }),
        &["query"],
    );
    let knowledge_create_input = schema_object(
        json!({
            "title": {"type": "string"},
            "content": {"type": "string"},
            "tags": {"type": "string", "description": "可选逗号分隔标签"},
            "scope": {"type": "string", "description": "可选 bot/group/global"}
        }),
        &["title", "content"],
    );
    let knowledge_update_input = schema_object(
        json!({
            "id": {"type": "string"},
            "title": {"type": "string"},
            "content": {"type": "string"},
            "tags": {"type": "string"}
        }),
        &["id"],
    );
    let skill_read_input = schema_object(
        json!({"name": {"type": "string", "description": "技能名称或 id"}}),
        &["name"],
    );
    let skill_propose_input = schema_object(
        json!({
            "name": {"type": "string"},
            "description": {"type": "string"},
            "content": {"type": "string", "description": "完整 SKILL.md 内容"}
        }),
        &["name", "description", "content"],
    );
    let routine_query_input = schema_object(
        json!({"id": {"type": "string", "description": "可选 routine id"}}),
        &[],
    );
    let routine_propose_input = schema_object(
        json!({
            "title": {"type": "string"},
            "prompt": {"type": "string", "description": "每次运行时发给 Bot 的任务"},
            "schedule": {"type": "string", "description": "5 字段 cron：分 时 日 月 周"}
        }),
        &["title", "prompt", "schedule"],
    );
    let todo_update_input = schema_object(
        json!({
            "id": {"type": "string", "description": "已有待办 id；留空则创建新待办"},
            "title": {"type": "string", "description": "新待办标题"},
            "status": {"type": "string", "description": "open / doing / done / cancelled"},
            "due": {"type": "string", "description": "可选截止时间"},
            "notes": {"type": "string"}
        }),
        &[],
    );
    let browser_open_input = schema_object(
        json!({
            "url": {"type": "string", "description": "可选初始 URL（http/https/data，默认 about:blank）"}
        }),
        &[],
    );
    let browser_navigate_input = schema_object(
        json!({"url": {"type": "string", "description": "要打开的 http/https URL"}}),
        &["url"],
    );
    let browser_click_input = schema_object(
        json!({
            "ref": {"type": "string", "description": "browser_snapshot 返回的元素 ref"},
            "selector": {"type": "string", "description": "CSS 选择器（与 ref 二选一）"}
        }),
        &[],
    );
    let browser_type_input = schema_object(
        json!({
            "ref": {"type": "string", "description": "browser_snapshot 返回的输入元素 ref"},
            "selector": {"type": "string", "description": "CSS 选择器（与 ref 二选一）"},
            "text": {"type": "string", "description": "要输入的文字"}
        }),
        &["text"],
    );
    let browser_screenshot_input = schema_object(
        json!({
            "path": {"type": "string", "description": "可选输出 PNG 路径（相对会话工作目录）"}
        }),
        &[],
    );
    let browser_wait_input = schema_object(
        json!({"milliseconds": {"type": "integer", "description": "等待毫秒数（0–10000）"}}),
        &["milliseconds"],
    );
    let screenshot_input = schema_object(
        json!({
            "path": {"type": "string", "description": "可选输出 PNG 路径（相对会话工作目录）"},
            "window_id": {"type": ["string", "integer"], "description": "可选目标窗口 id（ui_tree/list_apps 返回）"},
            "title": {"type": "string", "description": "可选目标窗口标题片段"},
            "app": {"type": "string", "description": "可选目标应用 id/窗口类名（WM_CLASS）"},
            "region": {
                "type": "object",
                "description": "可选裁剪区域（相对于整屏或目标窗口的左上角）",
                "properties": {
                    "x": {"type": "integer"},
                    "y": {"type": "integer"},
                    "width": {"type": "integer"},
                    "height": {"type": "integer"}
                },
                "required": ["x", "y", "width", "height"],
                "additionalProperties": false
            }
        }),
        &[],
    );
    let screen_detect_input = schema_object(
        json!({
            "path": {"type": "string", "description": "可选输出 PNG 路径（相对会话工作目录）"},
            "window_id": {"type": ["string", "integer"], "description": "可选目标窗口 id（ui_tree/list_apps 返回）"},
            "title": {"type": "string", "description": "可选目标窗口标题片段"},
            "app": {"type": "string", "description": "可选目标应用 id/窗口类名（WM_CLASS）"},
            "region": {
                "type": "object",
                "description": "可选裁剪区域（相对于整屏或目标窗口的左上角）",
                "properties": {
                    "x": {"type": "integer"},
                    "y": {"type": "integer"},
                    "width": {"type": "integer"},
                    "height": {"type": "integer"}
                },
                "required": ["x", "y", "width", "height"],
                "additionalProperties": false
            },
            "min_confidence": {"type": "number", "minimum": 0, "maximum": 1, "description": "可选最低置信度（默认 0）"},
            "max_items": {"type": "integer", "minimum": 1, "maximum": 100, "description": "最多返回检测项（默认 40）"}
        }),
        &[],
    );
    let list_apps_input = schema_object(json!({}), &[]);
    let ask_user_input = schema_object(
        json!({
            "prompt": {"type": "string", "description": "向用户提出的问题或人工接管说明（1–2000 字符）"},
            "options": {
                "type": "array",
                "description": "可选 1–4 个决策选项",
                "items": {
                    "type": "object",
                    "properties": {
                        "id": {"type": "string", "description": "选项 id（1–64 字符，唯一）"},
                        "label": {"type": "string", "description": "选项显示文字（1–120 字符）"},
                        "description": {"type": "string", "description": "可选影响说明（最多 500 字符）"}
                    },
                    "required": ["id", "label"],
                    "additionalProperties": false
                }
            },
            "recommendedId": {"type": "string", "description": "推荐选项 id（必须匹配某个 option.id）"},
            "handoff": {"type": "boolean", "description": "true 表示请求人工接管电脑（登录/验证码/扫码/手动步骤），用户完成后点击继续"}
        }),
        &["prompt"],
    );
    let open_app_input = schema_object(
        json!({
            "command": {"type": "string", "description": "要启动的应用命令（不经过 shell）"},
            "args": {"type": "array", "items": {"type": "string"}, "description": "可选参数列表"},
            "wait_ms": {"type": "integer", "description": "可选等待退出毫秒数（0–30000）"}
        }),
        &["command"],
    );
    let open_file_input = schema_object(
        json!({"path": {"type": "string", "description": "会话工作目录内的文件路径（仅文档/常规文件，拒绝可执行程序与脚本）"}}),
        &["path"],
    );
    let keys_input = schema_object(
        json!({
            "keys": {"type": "string", "description": "xdotool 风格按键组合，如 Return 或 ctrl+l"},
            "combo": {"type": "array", "items": {"type": "string"}, "description": "PiBot 风格组合键数组，如 [\"ctrl\",\"l\"] 或 [\"ctrl\",\"shift\",\"t\"]（最多 5 个）"},
            "text": {"type": "string", "description": "要输入的文字"},
            "delay_ms": {"type": "integer", "description": "按键间隔毫秒（0–1000）"},
            "element_id": {"type": "string", "description": "可选 ui_tree 返回的元素 id；先通过无障碍接口聚焦该元素（密码框拒绝输入）"},
            "app": {"type": "string", "description": "可选先激活的目标应用 id/窗口类名"},
            "window_id": {"type": ["string", "integer"], "description": "可选先激活的目标窗口 id"},
            "title": {"type": "string", "description": "可选先激活的目标窗口标题片段"}
        }),
        &[],
    );
    let pointer_input = schema_object(
        json!({
            "action": {"type": "string", "description": "move / click / double_click / right_click / drag / scroll / get"},
            "x": {"type": "integer"},
            "y": {"type": "integer"},
            "to_x": {"type": "integer", "description": "drag 终点 x"},
            "to_y": {"type": "integer", "description": "drag 终点 y"},
            "duration_ms": {"type": "integer", "description": "drag 持续时间毫秒（0–2000）"},
            "screenshot_id": {"type": "string", "description": "可选 screenshot 返回的 screenshotId；提供时 x/y（及 to_x/to_y）按截图内坐标解释并校验新鲜度"},
            "button": {"type": "integer", "description": "鼠标按钮 1–9，默认 1"},
            "clicks": {"type": "integer", "description": "点击次数 1–10，默认 1"},
            "direction": {"type": "string", "description": "scroll 方向 up / down"},
            "amount": {"type": "integer", "description": "滚动次数 1–50"},
            "app": {"type": "string", "description": "可选操作前激活的目标应用"},
            "window_id": {"type": ["string", "integer"], "description": "可选操作前激活的目标窗口 id"},
            "title": {"type": "string", "description": "可选操作前激活的目标窗口标题片段"}
        }),
        &["action"],
    );
    let ui_tree_input = schema_object(
        json!({
            "filter": {"type": "string", "description": "可选过滤（窗口标题/类名/应用 id 及无障碍元素 role/name/value/description 子串，不区分大小写）"},
            "max_nodes": {"type": "integer", "description": "窗口与无障碍元素最大返回数（1–2000，默认 200）"},
            "app": {"type": "string", "description": "可选目标应用 id/窗口类名（匹配后读取其无障碍元素树）"},
            "window_id": {"type": ["string", "integer"], "description": "可选目标窗口 id"},
            "title": {"type": "string", "description": "可选目标窗口标题片段"},
            "depth": {"type": "integer", "description": "无障碍树遍历深度（1–64，默认 64）"}
        }),
        &[],
    );
    let ui_action_input = schema_object(
        json!({
            "action": {"type": "string", "description": "窗口动作: activate / focus / raise / minimize / close / move / resize；无障碍元素动作: press / setValue / focus / select / scrollTo / showMenu / menu / batch"},
            "window_id": {"type": ["string", "integer"], "description": "窗口 id（与 title/app 四选一）"},
            "element_id": {"type": "string", "description": "ui_tree 返回的无障碍元素 id（或以窗口 id 作为窗口动作别名）"},
            "title": {"type": "string", "description": "窗口标题片段"},
            "app": {"type": "string", "description": "目标应用 id/窗口类名"},
            "value": {"type": "string", "description": "元素动作 setValue 的值（密码/安全输入框拒绝）"},
            "path": {"type": "array", "items": {"type": "string"}, "description": "menu 动作的菜单路径（2–8 段）"},
            "actions": {"type": "array", "items": {"type": "object"}, "description": "batch 动作列表（1–10 项：elementId/action/value），失败即停并返回 completed"},
            "delivery": {"type": "string", "description": "可选 auto / foreground（当前 UI 元素动作为无障碍后台执行）"},
            "x": {"type": "integer"},
            "y": {"type": "integer"},
            "width": {"type": "integer"},
            "height": {"type": "integer"}
        }),
        &["action"],
    );
    let office_path_input = schema_object(
        json!({
            "path": {"type": "string", "description": "会话工作目录内的文档路径"},
            "expectedRevision": {"type": "string", "description": "可选 SHA-256 版本校验"}
        }),
        &["path"],
    );
    let office_read_input = schema_object(
        json!({
            "path": {"type": "string", "description": "会话工作目录内的文档路径"},
            "expectedRevision": {"type": "string", "description": "可选 SHA-256 版本校验"},
            "section": {"type": "string", "description": "content 或 structure（默认 content）"},
            "sheet": {"type": "integer", "description": "XLSX 可选工作表索引"},
            "limit": {"type": "integer", "description": "最多返回条目数（默认 2000）"}
        }),
        &["path"],
    );
    let office_preview_input = schema_object(
        json!({
            "path": {"type": "string"},
            "limit": {"type": "integer", "description": "预览条目数（默认 20）"}
        }),
        &["path"],
    );
    let office_create_input = schema_object(
        json!({
            "path": {"type": "string", "description": "输出路径（相对会话工作目录）"},
            "content": {
                "description": "docx/xlsx/pptx 使用 {kind, blocks|sheets|slides}；md/txt/csv 可用字符串或 {text}"
            },
            "acceptValidationErrors": {"type": "boolean", "description": "兼容字段（当前不跳过校验）"}
        }),
        &["path", "content"],
    );
    let office_edit_input = schema_object(
        json!({
            "path": {"type": "string"},
            "expectedRevision": {"type": "string", "description": "可选 SHA-256 版本校验"},
            "outputPath": {"type": "string", "description": "可选另存路径"},
            "operations": {
                "type": "array",
                "description": "docx: append_paragraph/append_heading/replace_text；xlsx: set_cell；pptx: set_slide_text"
            },
            "acceptValidationErrors": {"type": "boolean"}
        }),
        &["path", "operations"],
    );
    let office_convert_input = schema_object(
        json!({
            "path": {"type": "string"},
            "to": {"type": "string", "description": "markdown / text / csv / docx / xlsx / pptx"},
            "outputPath": {"type": "string", "description": "可选输出路径"},
            "expectedRevision": {"type": "string", "description": "可选 SHA-256 版本校验"}
        }),
        &["path", "to"],
    );
    let image_generation_input = schema_object(
        json!({
            "prompt": {"type": "string", "description": "图片生成提示词"},
            "size": {"type": "string", "description": "可选尺寸，如 1024x1024"},
            "path": {"type": "string", "description": "可选输出 PNG 路径（相对工作目录）"}
        }),
        &["prompt"],
    );
    let video_generation_input = schema_object(
        json!({
            "prompt": {"type": "string", "description": "视频生成提示词"},
            "seconds": {"type": "integer", "description": "可选时长秒数（1–60）"},
            "path": {"type": "string", "description": "可选输出视频路径（相对工作目录）"}
        }),
        &["prompt"],
    );
    let background_command_input = schema_object(
        json!({
            "command": {"type": "string", "description": "在会话工作目录中启动的后台命令"},
            "pty": {"type": "boolean", "description": "可选：通过伪终端运行（Linux/macOS 使用 script，Windows 使用 winpty 或 PIBOT_PTY_WRAPPER）"}
        }),
        &["command"],
    );
    let background_task_input = schema_object(
        json!({"taskId": {"type": "string", "description": "后台任务 id"}}),
        &["taskId"],
    );
    let write_stdin_input = schema_object(
        json!({
            "taskId": {"type": "string", "description": "后台任务 id"},
            "text": {"type": "string", "description": "写入进程 stdin 的文本"},
            "close": {"type": "boolean", "description": "写完后关闭 stdin"}
        }),
        &["taskId"],
    );

    let settings_update_input = schema_object(
        json!({
            "reason": {
                "type": "string",
                "description": "修改配置的原因（1–200 字符），会显示在审批与审计记录中"
            },
            "patch": {
                "type": "object",
                "description": "局部配置补丁：仅包含要修改的字段，字段名使用 camelCase；未提供的字段保持原值；数组/对象字段整体替换；未知字段会被拒绝",
                "properties": {
                    "runtime": {
                        "type": "object",
                        "properties": {
                            "engine": {"type": "string", "description": "引擎名，如 pi / fake"},
                            "modelId": {"type": ["string", "null"], "description": "模型 ID；传 null 可清空"},
                            "baseUrl": {"type": ["string", "null"], "description": "模型 Base URL；传 null 可清空"},
                            "modelTokenEnv": {"type": ["string", "null"], "description": "Token 环境变量名（不暴露 token 值）；传 null 可清空"},
                            "budgetSeconds": {"type": "integer", "description": "单次运行超时秒数，5–86400"},
                            "heartbeatIntervalSeconds": {"type": "integer", "description": "心跳间隔秒数，至少 1 且小于 leaseSeconds"},
                            "leaseSeconds": {"type": "integer", "description": "租约秒数，2–3600"},
                            "providerId": {"type": ["string", "null"], "description": "Provider id；传 null 可清空"},
                            "maxCostMicros": {"type": ["integer", "null"], "description": "单次运行费用上限（微单位）；传 null 可清空"},
                            "inputPriceMicrosPer1k": {"type": "integer", "description": "输入 token 单价（微单位/1k）"},
                            "outputPriceMicrosPer1k": {"type": "integer", "description": "输出 token 单价（微单位/1k）"}
                        },
                        "additionalProperties": false
                    },
                    "policy": {
                        "type": "object",
                        "description": "工具权限策略，属于敏感字段，每次修改都需要用户单独批准",
                        "properties": {
                            "allowedTools": {"type": "array", "items": {"type": "string"}, "description": "允许的工具名完整列表（整体替换）"},
                            "autoApproveTools": {"type": "array", "items": {"type": "string"}, "description": "自动批准的工具名完整列表（整体替换，必须同时在 allowedTools 内）"},
                            "categoryPermissions": {
                                "type": "object",
                                "description": "类别权限映射完整替换，如 {\"read\":\"always\"}",
                                "additionalProperties": {"type": "string", "enum": ["always", "ask", "never"]}
                            }
                        },
                        "additionalProperties": false
                    },
                    "ui": {
                        "type": "object",
                        "properties": {
                            "hotkey": {"type": "string", "description": "保留字段；agent 修改会被拒绝，实际热键需人工修改 i3 配置"},
                            "width": {"type": "integer", "description": "窗口宽度 360–2400"},
                            "height": {"type": "integer", "description": "窗口高度 240–1600"},
                            "scale": {"type": "number", "description": "界面缩放 0.75–1.5"}
                        },
                        "additionalProperties": false
                    },
                    "sandbox": {
                        "type": "object",
                        "description": "命令沙箱，属于敏感字段，每次修改都需要用户单独批准",
                        "properties": {
                            "mode": {"type": "string", "enum": ["off", "auto", "bwrap"], "description": "沙箱模式"},
                            "network": {"type": "boolean", "description": "是否允许沙箱命令联网"},
                            "allowedDomains": {"type": "array", "items": {"type": "string"}, "description": "HTTP 工具域名白名单（整体替换）"}
                        },
                        "additionalProperties": false
                    }
                },
                "additionalProperties": false
            }
        }),
        &["reason", "patch"],
    );

    let mut out = vec![
        tool("get_time", "读取当前时间", "返回本机当前时间和时区；只读，可随时调用。", time_input, false, TrustLevel::Read, 5_000),
        tool("list_notes", "列出本地笔记", "列出 launcher 数据目录中已保存的笔记；只读。", notes_list_input, false, TrustLevel::Read, 5_000),
        tool("settings_get", "读取平台配置", "读取当前平台运行配置（runtime/policy/ui/sandbox，不含密钥与静态守护配置）；用于修改前确认当前值。", empty.clone(), false, TrustLevel::Read, 5_000),
        tool("write_note", "保存本地笔记", "把标题和正文保存成本地 Markdown 笔记；会在数据目录写入文件。", write_note_input, true, TrustLevel::Act, 10_000),
        tool("read_file", "读取文件", "读取会话工作目录中的文件，可按行截取。", read_file_input, false, TrustLevel::Read, 10_000),
        tool("write_file", "写入文件", "在会话工作目录中创建或覆盖文件。", write_file_input, true, TrustLevel::Act, 10_000),
        tool("edit_file", "编辑文件", "在会话工作目录的文件中替换指定文本（默认要求唯一匹配）。", edit_file_input, true, TrustLevel::Act, 10_000),
        tool("list_dir", "列出目录", "列出会话工作目录中指定目录的内容。", dir_input, false, TrustLevel::Read, 10_000),
        tool("find_files", "查找文件", "在会话工作目录中按名称/相对路径查找文件。", find_files_input, false, TrustLevel::Read, 15_000),
        tool("search_text", "搜索文本", "在会话工作目录的文本文件中搜索包含指定文本的行。", search_text_input, false, TrustLevel::Read, 15_000),
        tool("trash_file", "移入回收站", "把会话工作目录中的文件或目录移动到数据目录回收站。", trash_input, true, TrustLevel::Act, 10_000),
        tool("run_command", "运行命令", "在会话工作目录中执行 shell 命令并返回 stdout/stderr/退出码。", run_command_input, true, TrustLevel::Act, 310_000),
        tool("web_search", "搜索网页", "使用公开搜索服务搜索网页并返回标题、链接和摘要。", web_search_input, false, TrustLevel::Read, 20_000),
        tool("web_fetch", "读取网页", "抓取公开 http/https 网页并返回去标签后的文本摘要。", web_fetch_input, false, TrustLevel::Read, 20_000),
        tool("browser_open", "打开浏览器", "启动或复用无头 Chromium 浏览器并打开指定 URL。", browser_open_input, true, TrustLevel::Act, 40_000),
        tool("browser_navigate", "浏览器导航", "在当前浏览器标签中导航到指定 http/https URL。", browser_navigate_input, true, TrustLevel::Act, 40_000),
        tool("browser_back", "浏览器后退", "在当前浏览器标签中返回上一页。", empty.clone(), true, TrustLevel::Act, 25_000),
        tool("browser_snapshot", "浏览器快照", "读取当前页面标题、正文文本和可交互元素 ref，用于后续点击/输入。", empty.clone(), false, TrustLevel::Read, 30_000),
        tool("browser_click", "浏览器点击", "按 snapshot 返回的 ref 或 CSS selector 点击页面元素。", browser_click_input, true, TrustLevel::Act, 30_000),
        tool("browser_type", "浏览器输入", "聚焦页面输入框并输入文本（按 ref 或 CSS selector 定位）。", browser_type_input, true, TrustLevel::Act, 30_000),
        tool("browser_screenshot", "浏览器截图", "截取当前页面为 PNG 并保存到会话工作目录。", browser_screenshot_input, true, TrustLevel::Act, 30_000),
        tool("browser_tabs", "浏览器标签", "列出当前浏览器打开的页面标签。", empty.clone(), false, TrustLevel::Read, 15_000),
        tool("browser_wait", "浏览器等待", "等待指定毫秒数，便于页面异步更新。", browser_wait_input, false, TrustLevel::Read, 15_000),
        tool("browser_close", "关闭浏览器", "关闭无头浏览器并清理临时配置目录。", empty.clone(), true, TrustLevel::Act, 15_000),
        tool("screenshot", "桌面截图", "截取当前桌面、指定窗口或区域为 PNG 并保存到会话工作目录；返回 screenshotId 与截图原点，可配合 pointer 的 screenshot_id 使用（Linux X11/Wayland、macOS、Windows 或外部适配器）。", screenshot_input, true, TrustLevel::Act, 20_000),
        tool("screen_detect", "桌面视觉检测", "截取当前桌面/窗口/区域并调用本地视觉检测器（PIBOT_VISION_DETECTOR_CMD，可接 YOLO/RF-DETR/OmniParser 适配器），返回纯文本结构化检测项（id/label/confidence/box/center/text/clickable）及 screenshotId；center 为截图像素坐标，可直接传 pointer(screenshotId+center.x/y) 点击。未配置检测器返回 VISION_NOT_CONFIGURED。", screen_detect_input, true, TrustLevel::Act, 40_000),
        tool("keys", "发送按键", "通过当前桌面后端发送按键组合/文本；支持 combo 数组和可选先激活目标应用/窗口（X11 原生，macOS/Windows/Wayland 可走适配器）。", keys_input, true, TrustLevel::Act, 20_000),
        tool("pointer", "鼠标操作", "移动鼠标、点击、双击、右键、拖拽或滚动；支持 screenshotId 截图内坐标校验（X11 原生，其他后端走适配器）。", pointer_input, true, TrustLevel::Act, 20_000),
        tool("ui_tree", "无障碍元素树", "列出桌面窗口（id/标题/类名/应用/pid/激活/最小化/位置）并读取目标窗口的 AT-SPI 无障碍元素树（role/name/value/actions/bounds/parent，密码框不返回 value）；支持 filter/max_nodes/app/window_id/title/depth。元素 id 仅在下次 ui_tree/screenshot 前有效。", ui_tree_input, false, TrustLevel::Read, 15_000),
        tool("ui_action", "窗口与元素动作", "窗口动作：激活、置前、最小化、关闭、移动、调整窗口；无障碍元素动作：press/setValue/focus/select/scrollTo/showMenu、menu 路径与 batch 批量动作（失败即停，返回 completed）。", ui_action_input, true, TrustLevel::Act, 15_000),
        tool("list_apps", "应用列表", "列出运行中的应用/窗口与已安装桌面应用，并返回当前前台应用；用于决定目标 app/window（X11 原生，其他后端走适配器）。", list_apps_input, false, TrustLevel::Read, 20_000),
        tool("ask_user", "询问用户/人工接管", "向用户提问或请求人工接管电脑（登录、验证码、扫码或阻塞决策）；阻塞当前调用直到用户在 launcher 回答/继续/跳过，不授予任何操作权限。", ask_user_input, false, TrustLevel::Read, 610_000),
        tool("open_app", "打开应用", "在桌面会话中启动指定应用命令（不经过 shell）；受电脑操作应用规则约束。", open_app_input, true, TrustLevel::Act, 40_000),
        tool("open_file", "打开文件", "使用系统默认程序打开会话工作目录内的文档文件；拒绝可执行程序、脚本与目录（Linux xdg-open / macOS open / Windows start）。", open_file_input, true, TrustLevel::Act, 10_000),
        tool("office_capabilities", "办公能力", "列出支持的 Office/PDF/文本格式与能力。", schema_object(json!({"format": {"type": "string", "description": "可选格式过滤"}}), &[]), false, TrustLevel::Read, 10_000),
        tool("office_inspect", "文档概览", "读取文档大小、SHA-256 版本与结构摘要。", office_path_input.clone(), false, TrustLevel::Read, 20_000),
        tool("office_read", "读取文档", "读取 DOCX/XLSX/PPTX/PDF 或文本内容。", office_read_input, false, TrustLevel::Read, 30_000),
        tool("office_preview", "预览文档", "分页/限条预览文档内容。", office_preview_input, false, TrustLevel::Read, 30_000),
        tool("office_validate", "校验文档", "校验 OOXML/PDF/文本文件结构是否有效。", office_path_input, false, TrustLevel::Read, 20_000),
        tool("office_create", "创建文档", "创建基础 DOCX/XLSX/PPTX 或 Markdown/文本/CSV 文档。", office_create_input, true, TrustLevel::Act, 30_000),
        tool("office_edit", "编辑文档", "对 DOCX/XLSX/PPTX 执行基础段落/单元格/幻灯片修改。", office_edit_input, true, TrustLevel::Act, 30_000),
        tool("office_convert", "转换文档", "在 Markdown/文本/CSV/DOCX/XLSX 之间转换文档。", office_convert_input, true, TrustLevel::Act, 30_000),
        tool("image_generation", "生成图片", "调用已配置的图片生成端点（PIBOT_IMAGE_ENDPOINT）并保存到工作目录。", image_generation_input, true, TrustLevel::Act, 120_000),
        tool("video_generation", "生成视频", "调用已配置的视频生成端点（PIBOT_VIDEO_ENDPOINT）并保存到工作目录。", video_generation_input, true, TrustLevel::Act, 120_000),
        tool("background_command", "后台命令", "在会话工作目录中启动后台 shell 命令并返回 taskId/pid。", background_command_input, true, TrustLevel::Act, 15_000),
        tool("write_stdin", "写入进程输入", "向运行中的后台任务 stdin 写入文本，可同时关闭 stdin。", write_stdin_input, true, TrustLevel::Act, 10_000),
        tool("background_status", "后台任务状态", "读取后台任务状态、退出码和日志尾部。", background_task_input.clone(), false, TrustLevel::Read, 10_000),
        tool("background_list", "列出后台任务", "列出当前会话的后台任务。", empty.clone(), false, TrustLevel::Read, 10_000),
        tool("background_kill", "终止后台任务", "终止运行中的后台任务。", background_task_input, true, TrustLevel::Act, 10_000),
        tool("memory_add", "新增记忆", "记住关于用户、工作或做法的长期信息。", memory_add_input, true, TrustLevel::Act, 10_000),
        tool("memory_update", "更新记忆", "修改或归档已有长期记忆。", memory_update_input, true, TrustLevel::Act, 10_000),
        tool("memory_remove", "删除记忆", "删除一条长期记忆。", id_input.clone(), true, TrustLevel::Act, 10_000),
        tool("memory_search", "搜索记忆", "按关键词搜索当前 Bot/群的长期记忆。", memory_search_input, false, TrustLevel::Read, 10_000),
        tool("memory_get", "读取记忆", "按 id 读取一条长期记忆。", id_input.clone(), false, TrustLevel::Read, 10_000),
        tool("knowledge_search", "搜索知识库", "搜索当前 Bot/群的知识库条目。", knowledge_search_input, false, TrustLevel::Read, 10_000),
        tool("knowledge_read", "读取知识条目", "按 id 读取完整知识库条目。", id_input.clone(), false, TrustLevel::Read, 10_000),
        tool("knowledge_create", "新增知识条目", "向当前 Bot/群知识库添加条目。", knowledge_create_input, true, TrustLevel::Act, 10_000),
        tool("knowledge_update", "更新知识条目", "修改已有知识库条目。", knowledge_update_input, true, TrustLevel::Act, 10_000),
        tool("knowledge_delete", "删除知识条目", "删除一条知识库条目。", id_input.clone(), true, TrustLevel::Act, 10_000),
        tool("skill_list", "列出技能", "列出已启用的技能名称、描述和 id。", empty.clone(), false, TrustLevel::Read, 10_000),
        tool("skill_read", "读取技能", "读取指定技能的完整 SKILL.md 内容。", skill_read_input, false, TrustLevel::Read, 10_000),
        tool("skill_propose", "提议保存技能", "把一套可复用做法提议保存为技能，等待用户确认启用。", skill_propose_input, true, TrustLevel::Act, 10_000),
        tool("routine_query", "查询例行任务", "列出当前 Bot/群的例行任务，或按 id 查询单个任务和最近运行。", routine_query_input, false, TrustLevel::Read, 10_000),
        tool("routine_propose", "提议例行任务", "提议创建一个定时任务（默认停用，等待用户确认启用）。", routine_propose_input, true, TrustLevel::Act, 10_000),
        tool("personal_todo", "添加待办", "添加一条个人待办事项。", schema_object(json!({"title": {"type": "string"}, "due": {"type": "string"}}), &["title"]), true, TrustLevel::Act, 10_000),
        tool("todo_list", "列出待办", "列出当前会话/Bot 相关待办事项。", empty.clone(), false, TrustLevel::Read, 10_000),
        tool("todo_update", "更新或创建待办", "更新已有待办的状态/备注/截止时间，或创建新待办。", todo_update_input, true, TrustLevel::Act, 10_000),
    ];
    let mut settings_update_def = tool(
        "settings_update",
        "修改平台配置",
        "按局部补丁修改平台运行配置（runtime/policy/ui/sandbox）；policy、sandbox 与模型/Provider 等敏感字段每次都需要用户单独批准；ui.hotkey 与静态守护配置不可修改。",
        settings_update_input,
        true,
        TrustLevel::Act,
        10_000,
    );
    if let Some(annotations) = settings_update_def.spec.annotations.as_mut() {
        annotations.destructive_hint = Some(true);
    }
    out.push(settings_update_def);
    out.extend(crate::advanced::build_tools());
    out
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

pub(crate) fn resolve_work_path(ctx: &ToolContext, raw: Option<&str>) -> Result<PathBuf, Error> {
    let raw = raw.unwrap_or(".");
    let path = Path::new(raw);
    if path.is_absolute() {
        let normalized = path
            .components()
            .collect::<PathBuf>();
        let inside = normalized.starts_with(&ctx.workdir)
            || ctx
                .extra_workdirs
                .iter()
                .any(|root| normalized.starts_with(root));
        if inside {
            return Ok(normalized);
        }
        return Err(tool_error(
            "PATH_OUTSIDE_ROOT",
            "绝对路径必须位于会话工作目录或已授权工作位置内",
            true,
        ));
    }
    for component in path.components() {
        if matches!(component, Component::ParentDir | Component::RootDir | Component::Prefix(_)) {
            return Err(tool_error(
                "PATH_OUTSIDE_ROOT",
                "路径不能越出会话工作目录",
                true,
            ));
        }
    }
    Ok(ctx.workdir.join(path))
}

async fn capture_desktop_screenshot(
    args: &Value,
    ctx: &ToolContext,
    prefix: &str,
) -> Result<(Value, std::path::PathBuf), Error> {
    let default_name = format!("{prefix}-{}.png", Utc::now().timestamp_millis());
    let raw = string_arg(args, "path").unwrap_or(&default_name);
    let path = resolve_work_path(ctx, Some(raw))?;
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
        "get_time" => {
            reject_unknown_args(obj, &["timezone"])?;
            let now: chrono::DateTime<FixedOffset> = match string_arg(args, "timezone") {
                None | Some("local") => Local::now().fixed_offset(),
                Some("UTC") => Utc::now().fixed_offset(),
                Some("Asia/Shanghai") => {
                    let offset = FixedOffset::east_opt(8 * 3600)
                        .ok_or_else(|| tool_error("INTERNAL_ERROR", "无法构造时区偏移", false))?;
                    Utc::now().with_timezone(&offset)
                }
                Some(_) => {
                    return Err(tool_error(
                        "UNSUPPORTED_TIMEZONE",
                        "当前仅支持 Asia/Shanghai、UTC 或 local",
                        true,
                    ));
                }
            };
            Ok(json!({
                "ok": true,
                "timezone": string_arg(args, "timezone").unwrap_or("local"),
                "iso": now.to_rfc3339(),
                "unix": now.timestamp()
            }))
        }
        "list_notes" => {
            reject_unknown_args(obj, &[])?;
            tokio::fs::create_dir_all(notes_dir).await.map_err(|e| {
                tool_error("NOTES_IO_ERROR", format!("无法访问笔记目录: {e}"), false)
            })?;
            let mut entries = tokio::fs::read_dir(notes_dir).await.map_err(|e| {
                tool_error("NOTES_IO_ERROR", format!("无法读取笔记目录: {e}"), false)
            })?;
            let mut names = Vec::new();
            while let Some(entry) = entries.next_entry().await.map_err(|e| {
                tool_error("NOTES_IO_ERROR", format!("读取笔记目录失败: {e}"), false)
            })? {
                let file_name = entry.file_name().to_string_lossy().to_string();
                if file_name.ends_with(".md") {
                    names.push(file_name);
                }
            }
            names.sort();
            Ok(json!({ "ok": true, "notes": names }))
        }
        "write_note" => {
            reject_unknown_args(obj, &["title", "body"])?;
            let title = string_arg(args, "title")
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .ok_or_else(|| tool_error("INVALID_TOOL_ARGS", "缺少标题 title", true))?;
            let body = string_arg(args, "body")
                .ok_or_else(|| tool_error("INVALID_TOOL_ARGS", "缺少正文 body", true))?;
            if title.chars().count() > 120 {
                return Err(tool_error("INVALID_TOOL_ARGS", "标题不能超过 120 个字符", true));
            }
            if body.chars().count() > 100_000 {
                return Err(tool_error("INVALID_TOOL_ARGS", "正文不能超过 100000 个字符", true));
            }
            tokio::fs::create_dir_all(notes_dir).await.map_err(|e| {
                tool_error("NOTES_IO_ERROR", format!("无法创建笔记目录: {e}"), false)
            })?;
            let note_id = format!("note-{}", Uuid::new_v4().simple());
            let path = notes_dir.join(format!("{note_id}.md"));
            let content = format!("# {title}\n\n{body}\n");
            tokio::fs::write(&path, content.as_bytes()).await.map_err(|e| {
                tool_error("NOTES_IO_ERROR", format!("保存笔记失败: {e}"), false)
            })?;
            Ok(json!({
                "ok": true,
                "noteId": note_id,
                "title": title,
                "bytes": content.len()
            }))
        }
        "read_file" => {
            reject_unknown_args(obj, &["path", "start_line", "end_line"])?;
            let raw = string_arg(args, "path")
                .ok_or_else(|| tool_error("INVALID_TOOL_ARGS", "缺少 path", true))?;
            let path = resolve_work_path(ctx, Some(raw))?;
            let metadata = tokio::fs::metadata(&path)
                .await
                .map_err(|e| tool_error("FILE_NOT_FOUND", format!("无法读取文件: {e}"), true))?;
            if metadata.len() > 5 * 1024 * 1024 {
                return Err(tool_error("FILE_TOO_LARGE", "文件超过 5MB 上限", false));
            }
            let bytes = tokio::fs::read(&path)
                .await
                .map_err(|e| tool_error("FILE_READ_FAILED", format!("读取文件失败: {e}"), true))?;
            let content = String::from_utf8_lossy(&bytes);
            let lines: Vec<&str> = content.split('\n').collect();
            let total = lines.len();
            let start = int_arg(args, "start_line").unwrap_or(1).max(1) as usize;
            let end = int_arg(args, "end_line").unwrap_or(total as i64).max(start as i64) as usize;
            let end = end.min(total);
            let selected = if start <= total {
                lines[start - 1..end].join("\n")
            } else {
                String::new()
            };
            let text: String = selected.chars().take(200_000).collect();
            let truncated = text.len() < selected.len() || start > 1 || end < total;
            Ok(json!({
                "ok": true,
                "path": raw,
                "text": text,
                "startLine": start,
                "endLine": end,
                "totalLines": total,
                "truncated": truncated
            }))
        }
        "write_file" => {
            reject_unknown_args(obj, &["path", "content"])?;
            let raw = string_arg(args, "path")
                .ok_or_else(|| tool_error("INVALID_TOOL_ARGS", "缺少 path", true))?;
            let content = string_arg(args, "content")
                .ok_or_else(|| tool_error("INVALID_TOOL_ARGS", "缺少 content", true))?;
            let path = resolve_work_path(ctx, Some(raw))?;
            crate::advanced::check_folder_lock(ctx, &path).await?;
            if let Some(parent) = path.parent() {
                tokio::fs::create_dir_all(parent).await.map_err(|e| {
                    tool_error("FILE_WRITE_FAILED", format!("创建目录失败: {e}"), false)
                })?;
            }
            tokio::fs::write(&path, content.as_bytes())
                .await
                .map_err(|e| tool_error("FILE_WRITE_FAILED", format!("写入文件失败: {e}"), false))?;
            Ok(json!({"ok": true, "path": raw, "bytes": content.len()}))
        }
        "edit_file" => {
            reject_unknown_args(obj, &["path", "old_text", "new_text", "replace_all"])?;
            let raw = string_arg(args, "path")
                .ok_or_else(|| tool_error("INVALID_TOOL_ARGS", "缺少 path", true))?;
            let old_text = string_arg(args, "old_text")
                .filter(|s| !s.is_empty())
                .ok_or_else(|| tool_error("INVALID_TOOL_ARGS", "old_text 不能为空", true))?;
            let new_text = string_arg(args, "new_text")
                .ok_or_else(|| tool_error("INVALID_TOOL_ARGS", "缺少 new_text", true))?;
            let replace_all = bool_arg(args, "replace_all").unwrap_or(false);
            let path = resolve_work_path(ctx, Some(raw))?;
            crate::advanced::check_folder_lock(ctx, &path).await?;
            let content = tokio::fs::read_to_string(&path)
                .await
                .map_err(|e| tool_error("FILE_READ_FAILED", format!("读取文件失败: {e}"), true))?;
            let count = content.matches(old_text).count();
            if count == 0 {
                return Err(tool_error("EDIT_NOT_FOUND", "文件中找不到 old_text", true));
            }
            if count > 1 && !replace_all {
                return Err(tool_error(
                    "EDIT_NOT_UNIQUE",
                    format!("old_text 匹配到 {count} 处；请提供更多上下文或设置 replace_all=true"),
                    true,
                ));
            }
            let updated = if replace_all {
                content.replace(old_text, new_text)
            } else {
                content.replacen(old_text, new_text, 1)
            };
            tokio::fs::write(&path, updated.as_bytes())
                .await
                .map_err(|e| tool_error("FILE_WRITE_FAILED", format!("写入文件失败: {e}"), false))?;
            Ok(json!({"ok": true, "path": raw, "replaced": if replace_all { count } else { 1 }}))
        }
        "list_dir" => {
            reject_unknown_args(obj, &["path"])?;
            let raw = string_arg(args, "path").unwrap_or(".");
            let path = resolve_work_path(ctx, Some(raw))?;
            let mut dir = tokio::fs::read_dir(&path)
                .await
                .map_err(|e| tool_error("DIR_READ_FAILED", format!("读取目录失败: {e}"), true))?;
            let mut entries = Vec::new();
            while let Some(entry) = dir
                .next_entry()
                .await
                .map_err(|e| tool_error("DIR_READ_FAILED", format!("读取目录失败: {e}"), true))?
            {
                let metadata = entry.metadata().await.ok();
                entries.push(json!({
                    "name": entry.file_name().to_string_lossy(),
                    "isDir": metadata.as_ref().map(|m| m.is_dir()).unwrap_or(false),
                    "size": metadata.as_ref().map(|m| m.len()).unwrap_or(0),
                }));
            }
            entries.sort_by(|a, b| a["name"].as_str().cmp(&b["name"].as_str()));
            Ok(json!({"ok": true, "path": raw, "entries": entries}))
        }
        "find_files" => {
            reject_unknown_args(obj, &["pattern", "path"])?;
            let pattern = string_arg(args, "pattern")
                .filter(|s| !s.is_empty())
                .ok_or_else(|| tool_error("INVALID_TOOL_ARGS", "缺少 pattern", true))?;
            let root = resolve_work_path(ctx, string_arg(args, "path"))?;
            let mut matches = Vec::new();
            let mut stack = vec![root.clone()];
            let mut visited = 0usize;
            while let Some(dir) = stack.pop() {
                visited += 1;
                if visited > 500 {
                    break;
                }
                let Ok(mut entries) = tokio::fs::read_dir(&dir).await else {
                    continue;
                };
                while let Ok(Some(entry)) = entries.next_entry().await {
                    let name = entry.file_name().to_string_lossy().to_string();
                    if name == ".git" || name == "target" || name == "node_modules" {
                        continue;
                    }
                    let path = entry.path();
                    let Ok(meta) = entry.metadata().await else { continue };
                    if meta.is_dir() {
                        stack.push(path);
                    } else {
                        let rel = path
                            .strip_prefix(&ctx.workdir)
                            .unwrap_or(&path)
                            .to_string_lossy()
                            .to_string();
                        if simple_glob_match(pattern, &rel) || simple_glob_match(pattern, &name) {
                            matches.push(rel);
                            if matches.len() >= 500 {
                                break;
                            }
                        }
                    }
                }
                if matches.len() >= 500 {
                    break;
                }
            }
            matches.sort();
            Ok(json!({"ok": true, "pattern": pattern, "matches": matches, "truncated": matches.len() >= 500}))
        }
        "search_text" => {
            reject_unknown_args(obj, &["query", "path", "case_sensitive"])?;
            let query = string_arg(args, "query")
                .filter(|s| !s.is_empty())
                .ok_or_else(|| tool_error("INVALID_TOOL_ARGS", "缺少 query", true))?;
            let case_sensitive = bool_arg(args, "case_sensitive").unwrap_or(false);
            let needle = if case_sensitive {
                query.to_string()
            } else {
                query.to_lowercase()
            };
            let root = resolve_work_path(ctx, string_arg(args, "path"))?;
            let mut results = Vec::new();
            let mut stack = vec![root];
            let mut visited = 0usize;
            while let Some(dir) = stack.pop() {
                visited += 1;
                if visited > 500 || results.len() >= 100 {
                    break;
                }
                let Ok(mut entries) = tokio::fs::read_dir(&dir).await else {
                    continue;
                };
                while let Ok(Some(entry)) = entries.next_entry().await {
                    let name = entry.file_name().to_string_lossy().to_string();
                    if name == ".git" || name == "target" || name == "node_modules" {
                        continue;
                    }
                    let path = entry.path();
                    let Ok(meta) = entry.metadata().await else { continue };
                    if meta.is_dir() {
                        stack.push(path);
                        continue;
                    }
                    if meta.is_file() && meta.len() <= 1024 * 1024 && is_probably_text(&path) {
                        if let Ok(content) = tokio::fs::read_to_string(&path).await {
                            for (index, line) in content.lines().enumerate() {
                                let hit = if case_sensitive {
                                    line.contains(&needle)
                                } else {
                                    line.to_lowercase().contains(&needle)
                                };
                                if hit {
                                    let rel = path
                                        .strip_prefix(&ctx.workdir)
                                        .unwrap_or(&path)
                                        .to_string_lossy()
                                        .to_string();
                                    results.push(json!({
                                        "path": rel,
                                        "line": index + 1,
                                        "text": line.chars().take(400).collect::<String>()
                                    }));
                                    if results.len() >= 100 {
                                        break;
                                    }
                                }
                            }
                        }
                    }
                }
            }
            Ok(json!({"ok": true, "query": query, "matches": results, "truncated": results.len() >= 100}))
        }
        "trash_file" => {
            reject_unknown_args(obj, &["path"])?;
            let raw = string_arg(args, "path")
                .ok_or_else(|| tool_error("INVALID_TOOL_ARGS", "缺少 path", true))?;
            if raw == "." || raw.is_empty() {
                return Err(tool_error("INVALID_TOOL_ARGS", "不能移动工作目录根目录", true));
            }
            let path = resolve_work_path(ctx, Some(raw))?;
            if !path.exists() {
                return Err(tool_error("FILE_NOT_FOUND", "目标不存在", true));
            }
            let trash_dir = ctx.data_dir.join("trash");
            tokio::fs::create_dir_all(&trash_dir)
                .await
                .map_err(|e| tool_error("TRASH_FAILED", format!("创建回收站失败: {e}"), false))?;
            let name = path
                .file_name()
                .map(|n| n.to_string_lossy().to_string())
                .unwrap_or_else(|| "item".into());
            let dest = trash_dir.join(format!("{}_{}", Uuid::new_v4().simple(), name));
            tokio::fs::rename(&path, &dest)
                .await
                .map_err(|e| tool_error("TRASH_FAILED", format!("移入回收站失败: {e}"), false))?;
            Ok(json!({"ok": true, "path": raw, "trashPath": dest.to_string_lossy()}))
        }
        "run_command" => {
            reject_unknown_args(obj, &["command", "timeout_seconds", "pty"])?;
            let command = string_arg(args, "command")
                .filter(|s| !s.trim().is_empty())
                .ok_or_else(|| tool_error("INVALID_TOOL_ARGS", "缺少 command", true))?;
            let timeout_secs = int_arg(args, "timeout_seconds").unwrap_or(60).clamp(1, 300) as u64;
            let pty = bool_arg(args, "pty").unwrap_or(false);
            tokio::fs::create_dir_all(&ctx.workdir)
                .await
                .map_err(|e| tool_error("WORKDIR_FAILED", format!("创建工作目录失败: {e}"), false))?;
            let mut prepared = crate::sandbox::prepare_shell_command(
                &ctx.sandbox,
                &ctx.workdir,
                command,
                pty,
            )
            .map_err(|message| tool_error("SANDBOX_FAILED", message, false))?;
            let sandboxed = prepared.sandboxed;
            let future = prepared
                .command
                .stdin(Stdio::null())
                .stdout(Stdio::piped())
                .stderr(Stdio::piped())
                .kill_on_drop(true)
                .output();
            let output = tokio::time::timeout(Duration::from_secs(timeout_secs), future).await;
            match output {
                Ok(Ok(output)) => {
                    let stdout: String = truncate_text(&String::from_utf8_lossy(&output.stdout), 65_536);
                    let stderr: String = truncate_text(&String::from_utf8_lossy(&output.stderr), 65_536);
                    let exit_code = output.status.code();
                    Ok(json!({
                        "ok": output.status.success(),
                        "exitCode": exit_code,
                        "stdout": stdout,
                        "stderr": stderr,
                        "timedOut": false,
                        "sandboxed": sandboxed,
                        "pty": pty
                    }))
                }
                Ok(Err(error)) => Err(tool_error(
                    "COMMAND_FAILED",
                    format!("无法启动命令: {error}"),
                    false,
                )),
                Err(_) => Ok(json!({
                    "ok": false,
                    "timedOut": true,
                    "stdout": "",
                    "stderr": format!("命令超过 {timeout_secs} 秒未结束，已终止"),
                    "exitCode": null,
                    "sandboxed": sandboxed,
                    "pty": pty
                })),
            }
        }
        "web_fetch" => {
            reject_unknown_args(obj, &["url", "max_chars"])?;
            let url = string_arg(args, "url")
                .filter(|s| !s.is_empty())
                .ok_or_else(|| tool_error("INVALID_TOOL_ARGS", "缺少 url", true))?;
            let parsed = reqwest::Url::parse(url)
                .map_err(|_| tool_error("INVALID_URL", "URL 格式无效", true))?;
            if !matches!(parsed.scheme(), "http" | "https") {
                return Err(tool_error("INVALID_URL", "只支持 http/https", true));
            }
            if let Some(host) = parsed.host_str() {
                if is_private_host(host) {
                    return Err(tool_error(
                        "WEB_PRIVATE_BLOCKED",
                        "出于安全原因禁止访问本机或内网地址",
                        false,
                    ));
                }
            }
            let max_chars = int_arg(args, "max_chars").unwrap_or(20_000).clamp(100, 200_000) as usize;
            let response = ctx
                .http
                .get(parsed)
                .timeout(Duration::from_secs(20))
                .send()
                .await
                .map_err(|e| tool_error("WEB_FETCH_FAILED", format!("请求失败: {e}"), true))?;
            let status = response.status();
            let content_type = response
                .headers()
                .get(reqwest::header::CONTENT_TYPE)
                .and_then(|v| v.to_str().ok())
                .unwrap_or("")
                .to_string();
            let body = response
                .text()
                .await
                .map_err(|e| tool_error("WEB_FETCH_FAILED", format!("读取响应失败: {e}"), true))?;
            let body: String = body.chars().take(1_000_000).collect();
            let text = if content_type.contains("html") || body.trim_start().starts_with('<') {
                strip_html(&body)
            } else {
                body
            };
            Ok(json!({
                "ok": status.is_success(),
                "status": status.as_u16(),
                "contentType": content_type,
                "url": url,
                "text": truncate_text(text.trim(), max_chars)
            }))
        }
        "web_search" => {
            reject_unknown_args(obj, &["query", "max_results"])?;
            let query = string_arg(args, "query")
                .filter(|s| !s.trim().is_empty())
                .ok_or_else(|| tool_error("INVALID_TOOL_ARGS", "缺少 query", true))?;
            let max_results = int_arg(args, "max_results").unwrap_or(5).clamp(1, 20) as usize;
            let encoded = percent_encode(query);
            let url = format!("https://html.duckduckgo.com/html/?q={encoded}");
            let response = ctx
                .http
                .get(&url)
                .header("User-Agent", "Mozilla/5.0 (X11; Linux x86_64) AppleWebKit/537.36")
                .timeout(Duration::from_secs(20))
                .send()
                .await
                .map_err(|e| tool_error("WEB_SEARCH_FAILED", format!("搜索请求失败: {e}"), true))?;
            if !response.status().is_success() {
                return Err(tool_error(
                    "WEB_SEARCH_FAILED",
                    format!("搜索服务返回 HTTP {}", response.status().as_u16()),
                    true,
                ));
            }
            let html = response
                .text()
                .await
                .map_err(|e| tool_error("WEB_SEARCH_FAILED", format!("读取搜索结果失败: {e}"), true))?;
            let results = parse_duckduckgo_results(&html, max_results);
            if results.is_empty() {
                return Err(tool_error(
                    "WEB_SEARCH_EMPTY",
                    "搜索服务未返回可解析结果（可能被限流或网络受限）",
                    true,
                ));
            }
            Ok(json!({"ok": true, "query": query, "results": results}))
        }
        "browser_open" => {
            reject_unknown_args(obj, &["url"])?;
            ctx.browser
                .open(string_arg(args, "url"))
                .await
                .map_err(|message| tool_error("BROWSER_OPEN_FAILED", message, true))
        }
        "browser_navigate" => {
            reject_unknown_args(obj, &["url"])?;
            let url = string_arg(args, "url")
                .filter(|value| !value.trim().is_empty())
                .ok_or_else(|| tool_error("INVALID_TOOL_ARGS", "缺少 url", true))?;
            ctx.browser
                .navigate(url)
                .await
                .map_err(|message| tool_error("BROWSER_NAVIGATE_FAILED", message, true))
        }
        "browser_back" => {
            reject_unknown_args(obj, &[])?;
            ctx.browser
                .back()
                .await
                .map_err(|message| tool_error("BROWSER_BACK_FAILED", message, true))
        }
        "browser_snapshot" => {
            reject_unknown_args(obj, &[])?;
            ctx.browser
                .snapshot()
                .await
                .map_err(|message| tool_error("BROWSER_SNAPSHOT_FAILED", message, true))
        }
        "browser_click" => {
            reject_unknown_args(obj, &["ref", "selector"])?;
            ctx.browser
                .click(string_arg(args, "ref"), string_arg(args, "selector"))
                .await
                .map_err(|message| tool_error("BROWSER_CLICK_FAILED", message, true))
        }
        "browser_type" => {
            reject_unknown_args(obj, &["ref", "selector", "text"])?;
            let text = string_arg(args, "text")
                .ok_or_else(|| tool_error("INVALID_TOOL_ARGS", "缺少 text", true))?;
            ctx.browser
                .type_text(string_arg(args, "ref"), string_arg(args, "selector"), text)
                .await
                .map_err(|message| tool_error("BROWSER_TYPE_FAILED", message, true))
        }
        "browser_screenshot" => {
            reject_unknown_args(obj, &["path"])?;
            let default_name = format!(
                "browser-screenshot-{}.png",
                Utc::now().timestamp_millis()
            );
            let raw = string_arg(args, "path").unwrap_or(&default_name);
            let path = resolve_work_path(ctx, Some(raw))?;
            let result = ctx
                .browser
                .screenshot(&path)
                .await
                .map_err(|message| tool_error("BROWSER_SCREENSHOT_FAILED", message, true))?;
            Ok(json!({
                "ok": true,
                "path": raw,
                "bytes": result.get("bytes").cloned().unwrap_or(json!(0))
            }))
        }
        "browser_tabs" => {
            reject_unknown_args(obj, &[])?;
            ctx.browser
                .tabs()
                .await
                .map_err(|message| tool_error("BROWSER_TABS_FAILED", message, true))
        }
        "browser_wait" => {
            reject_unknown_args(obj, &["milliseconds"])?;
            let milliseconds = int_arg(args, "milliseconds")
                .ok_or_else(|| tool_error("INVALID_TOOL_ARGS", "缺少 milliseconds", true))?
                .clamp(0, 10_000) as u64;
            tokio::time::sleep(Duration::from_millis(milliseconds)).await;
            Ok(json!({"ok": true, "waitedMs": milliseconds}))
        }
        "browser_close" => {
            reject_unknown_args(obj, &[])?;
            ctx.browser
                .close()
                .await
                .map_err(|message| tool_error("BROWSER_CLOSE_FAILED", message, true))
        }
        "screenshot" => {
            reject_unknown_args(
                obj,
                &["path", "window_id", "title", "app", "region"],
            )?;
            let (out, _) = capture_desktop_screenshot(args, ctx, "screenshot").await?;
            Ok(out)
        }
        "screen_detect" => {
            reject_unknown_args(
                obj,
                &[
                    "path",
                    "window_id",
                    "title",
                    "app",
                    "region",
                    "min_confidence",
                    "max_items",
                ],
            )?;
            if !crate::vision::is_configured() {
                return Err(tool_error(
                    "VISION_NOT_CONFIGURED",
                    "未配置本地视觉检测器：设置 PIBOT_VISION_DETECTOR_CMD 为支持 stdin JSON → stdout JSON 的检测适配器（YOLO/RF-DETR/OmniParser 等）",
                    false,
                ));
            }
            let min_confidence = match args.get("min_confidence") {
                None | Some(Value::Null) => 0.0,
                Some(value) => value
                    .as_f64()
                    .filter(|value| value.is_finite() && (0.0..=1.0).contains(value))
                    .ok_or_else(|| {
                        tool_error("INVALID_TOOL_ARGS", "min_confidence 需在 0–1 之间", true)
                    })?,
            };
            let max_items = match args.get("max_items") {
                None | Some(Value::Null) => 40usize,
                Some(value) => value
                    .as_u64()
                    .filter(|value| (1..=100).contains(value))
                    .ok_or_else(|| {
                        tool_error("INVALID_TOOL_ARGS", "max_items 需为 1–100 的整数", true)
                    })? as usize,
            };
            let (mut out, image_path) =
                capture_desktop_screenshot(args, ctx, "vision").await?;
            let width = out.get("width").and_then(Value::as_u64).unwrap_or(0) as u32;
            let height = out.get("height").and_then(Value::as_u64).unwrap_or(0) as u32;
            let detected = crate::vision::detect(
                &image_path,
                width,
                height,
                min_confidence,
                max_items,
            )
            .await
            .map_err(|error| tool_error(error.code, error.message, error.retryable))?;
            if let Some(target) = out.as_object_mut() {
                for key in [
                    "protocolVersion",
                    "model",
                    "version",
                    "modelHash",
                    "backend",
                    "device",
                    "detections",
                    "detectionCount",
                    "totalDetections",
                    "truncated",
                    "fullText",
                ] {
                    if let Some(value) = detected.get(key) {
                        target.insert(key.to_string(), value.clone());
                    }
                }
                target.insert("coordinateSpace".into(), json!("screenshot"));
            }
            Ok(out)
        }
        "ask_user" => crate::handoff::ask_user_tool(ctx, args).await,
        "open_app" => {
            reject_unknown_args(obj, &["command", "args", "wait_ms"])?;
            let command = string_arg(args, "command")
                .map(str::trim)
                .filter(|value| !value.is_empty())
                .ok_or_else(|| tool_error("INVALID_TOOL_ARGS", "缺少 command", true))?;
            let child_args: Vec<String> = match args.get("args") {
                None | Some(Value::Null) => Vec::new(),
                Some(Value::Array(items)) => {
                    if items.len() > 64 {
                        return Err(tool_error(
                            "INVALID_TOOL_ARGS",
                            "args 最多 64 项",
                            true,
                        ));
                    }
                    items
                        .iter()
                        .map(|item| {
                            item.as_str().map(str::to_string).ok_or_else(|| {
                                tool_error("INVALID_TOOL_ARGS", "args 必须是字符串数组", true)
                            })
                        })
                        .collect::<Result<Vec<_>, _>>()?
                }
                Some(_) => {
                    return Err(tool_error(
                        "INVALID_TOOL_ARGS",
                        "args 必须是字符串数组",
                        true,
                    ))
                }
            };
            let wait_ms = int_arg(args, "wait_ms").map(|value| value.clamp(0, 30_000) as u64);
            crate::computer::open_app(command, &child_args, wait_ms)
                .await
                .map_err(|message| tool_error("OPEN_APP_FAILED", message, true))
        }
        "open_file" => {
            reject_unknown_args(obj, &["path"])?;
            let raw = string_arg(args, "path")
                .filter(|value| !value.trim().is_empty())
                .ok_or_else(|| tool_error("INVALID_TOOL_ARGS", "缺少 path", true))?;
            let path = resolve_work_path(ctx, Some(raw))?;
            validate_open_file_target(&path)?;
            crate::computer::open_file(&path)
                .await
                .map_err(|message| tool_error("OPEN_FILE_FAILED", message, true))
        }
        "keys" => {
            reject_unknown_args(
                obj,
                &[
                    "keys",
                    "combo",
                    "text",
                    "delay_ms",
                    "element_id",
                    "app",
                    "window_id",
                    "title",
                ],
            )?;
            let keys_raw = string_arg(args, "keys")
                .map(str::trim)
                .filter(|v| !v.is_empty())
                .map(str::to_string);
            let combo_keys = combo_arg_to_keys(args)?;
            if keys_raw.is_some() && combo_keys.is_some() {
                return Err(tool_error(
                    "INVALID_TOOL_ARGS",
                    "keys 与 combo 只能提供一个",
                    true,
                ));
            }
            let keys_owned = keys_raw.or(combo_keys);
            let text = string_arg(args, "text");
            if keys_owned.is_none() && text.filter(|v| !v.is_empty()).is_none() {
                return Err(tool_error(
                    "INVALID_TOOL_ARGS",
                    "keys/combo 和 text 至少提供一个",
                    true,
                ));
            }
            let element_id = string_arg(args, "element_id")
                .map(str::trim)
                .filter(|value| !value.is_empty())
                .map(str::to_string);
            if let Some(element_id) = element_id.as_deref() {
                if element_id.starts_with("a11y_") {
                    crate::a11y::focus_element_for_keys(element_id)
                        .await
                        .map_err(map_a11y_error)?;
                }
            }
            let focused = focus_window_from_args(args).await?;
            let delay_ms = int_arg(args, "delay_ms")
                .unwrap_or(12)
                .clamp(0, 1000) as u64;
            let mut out = crate::computer::keys(
                keys_owned.as_deref(),
                text,
                delay_ms,
                element_id.as_deref(),
            )
            .await
            .map_err(|message| tool_error("KEYS_FAILED", message, true))?;
            if let Some(window) = focused {
                if let Some(map) = out.as_object_mut() {
                    map.insert("focusedWindow".into(), window);
                }
            }
            Ok(out)
        }
        "pointer" => {
            reject_unknown_args(
                obj,
                &[
                    "action",
                    "x",
                    "y",
                    "to_x",
                    "to_y",
                    "duration_ms",
                    "screenshot_id",
                    "button",
                    "clicks",
                    "direction",
                    "amount",
                    "app",
                    "window_id",
                    "title",
                ],
            )?;
            let action = string_arg(args, "action")
                .ok_or_else(|| tool_error("INVALID_TOOL_ARGS", "缺少 action", true))?;
            let screenshot_id = string_arg(args, "screenshot_id");
            match action {
                "move" => {
                    let x = int_arg(args, "x")
                        .ok_or_else(|| tool_error("INVALID_TOOL_ARGS", "move 需要 x", true))?;
                    let y = int_arg(args, "y")
                        .ok_or_else(|| tool_error("INVALID_TOOL_ARGS", "move 需要 y", true))?;
                    let resolved = crate::computer::resolve_pointer(
                        &ctx.run_id,
                        screenshot_id,
                        x,
                        y,
                        None,
                    )
                    .map_err(|message| tool_error("STALE_SCREENSHOT", message, true))?;
                    focus_window_from_args(args).await?;
                    let mut out = crate::computer::pointer_move(resolved.x, resolved.y)
                        .await
                        .map_err(|message| tool_error("POINTER_FAILED", message, true))?;
                    annotate_pointer_result(&mut out, &resolved);
                    Ok(out)
                }
                "click" | "double_click" | "right_click" => {
                    let (default_button, default_clicks) = match action {
                        "double_click" => (1u32, 2u32),
                        "right_click" => (3u32, 1u32),
                        _ => (
                            int_arg(args, "button").unwrap_or(1).clamp(1, 9) as u32,
                            int_arg(args, "clicks").unwrap_or(1).clamp(1, 10) as u32,
                        ),
                    };
                    let x = int_arg(args, "x");
                    let y = int_arg(args, "y");
                    if screenshot_id.is_some() && (x.is_none() || y.is_none()) {
                        return Err(tool_error(
                            "INVALID_TOOL_ARGS",
                            "提供 screenshot_id 时必须同时提供 x 和 y",
                            true,
                        ));
                    }
                    let resolved = if let (Some(x), Some(y)) = (x, y) {
                        Some(
                            crate::computer::resolve_pointer(
                                &ctx.run_id,
                                screenshot_id,
                                x,
                                y,
                                None,
                            )
                            .map_err(|message| tool_error("STALE_SCREENSHOT", message, true))?,
                        )
                    } else {
                        None
                    };
                    focus_window_from_args(args).await?;
                    let (click_x, click_y) = resolved
                        .as_ref()
                        .map(|item| (Some(item.x), Some(item.y)))
                        .unwrap_or((x, y));
                    let mut out = crate::computer::pointer_click(
                        click_x,
                        click_y,
                        default_button,
                        default_clicks,
                    )
                    .await
                    .map_err(|message| tool_error("POINTER_FAILED", message, true))?;
                    if let Some(resolved) = resolved.as_ref() {
                        annotate_pointer_result(&mut out, resolved);
                    }
                    Ok(out)
                }
                "drag" => {
                    let x = int_arg(args, "x")
                        .ok_or_else(|| tool_error("INVALID_TOOL_ARGS", "drag 需要 x", true))?;
                    let y = int_arg(args, "y")
                        .ok_or_else(|| tool_error("INVALID_TOOL_ARGS", "drag 需要 y", true))?;
                    let to_x = int_arg(args, "to_x")
                        .ok_or_else(|| tool_error("INVALID_TOOL_ARGS", "drag 需要 to_x", true))?;
                    let to_y = int_arg(args, "to_y")
                        .ok_or_else(|| tool_error("INVALID_TOOL_ARGS", "drag 需要 to_y", true))?;
                    let duration_ms = int_arg(args, "duration_ms")
                        .unwrap_or(300)
                        .clamp(0, 2_000) as u64;
                    let resolved = crate::computer::resolve_pointer(
                        &ctx.run_id,
                        screenshot_id,
                        x,
                        y,
                        Some((to_x, to_y)),
                    )
                    .map_err(|message| tool_error("STALE_SCREENSHOT", message, true))?;
                    focus_window_from_args(args).await?;
                    let (to_x, to_y) = resolved.to.unwrap_or((to_x, to_y));
                    let mut out = crate::computer::pointer_drag(
                        resolved.x,
                        resolved.y,
                        to_x,
                        to_y,
                        duration_ms,
                    )
                    .await
                    .map_err(|message| tool_error("POINTER_FAILED", message, true))?;
                    annotate_pointer_result(&mut out, &resolved);
                    Ok(out)
                }
                "scroll" => {
                    if screenshot_id.is_some() {
                        let _ = crate::computer::resolve_pointer(
                            &ctx.run_id,
                            screenshot_id,
                            0,
                            0,
                            None,
                        )
                        .map_err(|message| tool_error("STALE_SCREENSHOT", message, true))?;
                    }
                    focus_window_from_args(args).await?;
                    let direction = string_arg(args, "direction").unwrap_or("down");
                    let amount = int_arg(args, "amount").unwrap_or(1).clamp(1, 50) as u32;
                    crate::computer::pointer_scroll(direction, amount)
                        .await
                        .map_err(|message| tool_error("POINTER_FAILED", message, true))
                }
                "get" => crate::computer::mouse_location()
                    .await
                    .map_err(|message| tool_error("POINTER_FAILED", message, true)),
                other => Err(tool_error(
                    "INVALID_TOOL_ARGS",
                    format!("不支持的 pointer action: {other}"),
                    true,
                )),
            }
        }
        "ui_tree" => {
            reject_unknown_args(
                obj,
                &["filter", "max_nodes", "app", "window_id", "title", "depth"],
            )?;
            let window_id = window_id_arg(args, "window_id");
            let query = crate::computer::UiTreeQuery {
                filter: string_arg(args, "filter"),
                max_nodes: int_arg(args, "max_nodes").map(|value| value.clamp(1, 2000) as usize),
                app: string_arg(args, "app"),
                window_id: window_id.as_deref(),
                title: string_arg(args, "title"),
                depth: int_arg(args, "depth").map(|value| value.clamp(1, 64) as usize),
            };
            let out = crate::computer::ui_tree(query)
                .await
                .map_err(|message| map_computer_error("UI_TREE_FAILED", message, true))?;
            crate::computer::invalidate_screenshots(&ctx.run_id);
            Ok(out)
        }
        "ui_action" => {
            reject_unknown_args(
                obj,
                &[
                    "action",
                    "window_id",
                    "element_id",
                    "title",
                    "app",
                    "value",
                    "path",
                    "actions",
                    "delivery",
                    "x",
                    "y",
                    "width",
                    "height",
                ],
            )?;
            let action = string_arg(args, "action")
                .filter(|value| !value.trim().is_empty())
                .ok_or_else(|| tool_error("INVALID_TOOL_ARGS", "缺少 action", true))?;
            let action_lower = action.trim().to_ascii_lowercase();
            let element_id_raw = string_arg(args, "element_id")
                .map(str::trim)
                .filter(|value| !value.is_empty())
                .map(str::to_string);
            let is_element_action = matches!(
                action_lower.as_str(),
                "press"
                    | "setvalue"
                    | "set_value"
                    | "select"
                    | "scrollto"
                    | "scroll_to"
                    | "showmenu"
                    | "show_menu"
                    | "menu"
                    | "batch"
            ) || (action_lower == "focus"
                && element_id_raw
                    .as_deref()
                    .map(|id| id.starts_with("a11y_"))
                    .unwrap_or(false));
            if is_element_action {
                if let Some(delivery) = string_arg(args, "delivery") {
                    if !matches!(delivery.trim().to_ascii_lowercase().as_str(), "auto" | "foreground") {
                        return Err(tool_error(
                            "INVALID_TOOL_ARGS",
                            "delivery 只能是 auto 或 foreground",
                            true,
                        ));
                    }
                }
                let value = string_arg(args, "value");
                let path: Option<Vec<String>> = match args.get("path") {
                    None | Some(Value::Null) => None,
                    Some(Value::Array(items)) => {
                        if items.len() < 2 || items.len() > 8 {
                            return Err(tool_error(
                                "INVALID_TOOL_ARGS",
                                "menu path 需要 2–8 段字符串",
                                true,
                            ));
                        }
                        Some(
                            items
                                .iter()
                                .map(|item| {
                                    item.as_str()
                                        .map(str::trim)
                                        .filter(|text| !text.is_empty())
                                        .map(str::to_string)
                                        .ok_or_else(|| {
                                            tool_error(
                                                "INVALID_TOOL_ARGS",
                                                "menu path 每段必须是非空字符串",
                                                true,
                                            )
                                        })
                                })
                                .collect::<Result<Vec<_>, _>>()?,
                        )
                    }
                    Some(_) => {
                        return Err(tool_error(
                            "INVALID_TOOL_ARGS",
                            "menu path 必须是字符串数组",
                            true,
                        ))
                    }
                };
                let actions: Option<Vec<Value>> = match args.get("actions") {
                    None | Some(Value::Null) => None,
                    Some(Value::Array(items)) => {
                        if items.is_empty() || items.len() > 10 {
                            return Err(tool_error(
                                "INVALID_TOOL_ARGS",
                                "batch actions 需要 1–10 项",
                                true,
                            ));
                        }
                        for item in items {
                            let Some(map) = item.as_object() else {
                                return Err(tool_error(
                                    "INVALID_TOOL_ARGS",
                                    "batch actions 项必须是对象",
                                    true,
                                ));
                            };
                            let has_id = map
                                .get("elementId")
                                .or_else(|| map.get("element_id"))
                                .and_then(Value::as_str)
                                .map(|text| !text.trim().is_empty())
                                .unwrap_or(false);
                            let has_action = map
                                .get("action")
                                .and_then(Value::as_str)
                                .map(|text| !text.trim().is_empty())
                                .unwrap_or(false);
                            if !has_id || !has_action {
                                return Err(tool_error(
                                    "INVALID_TOOL_ARGS",
                                    "batch actions 项需要 elementId 和 action",
                                    true,
                                ));
                            }
                            if let Some(value) = map.get("value") {
                                if !value.is_string() && !value.is_null() {
                                    return Err(tool_error(
                                        "INVALID_TOOL_ARGS",
                                        "batch actions 的 value 必须是字符串",
                                        true,
                                    ));
                                }
                            }
                        }
                        Some(items.clone())
                    }
                    Some(_) => {
                        return Err(tool_error(
                            "INVALID_TOOL_ARGS",
                            "batch actions 必须是数组",
                            true,
                        ))
                    }
                };
                if action_lower == "menu" && path.is_none() {
                    return Err(tool_error(
                        "INVALID_TOOL_ARGS",
                        "menu 动作需要 path",
                        true,
                    ));
                }
                if action_lower == "batch" && actions.is_none() {
                    return Err(tool_error(
                        "INVALID_TOOL_ARGS",
                        "batch 动作需要 actions",
                        true,
                    ));
                }
                let window_id = window_id_arg(args, "window_id");
                let request = crate::a11y::ElementActionRequest {
                    app: string_arg(args, "app"),
                    window_id: window_id.as_deref(),
                    title: string_arg(args, "title"),
                    element_id: element_id_raw.as_deref(),
                    action,
                    value,
                    path: path.as_deref(),
                    actions: actions.as_deref(),
                };
                return crate::a11y::element_action(&request)
                    .await
                    .map_err(map_a11y_error);
            }
            let window_id = window_id_arg(args, "window_id")
                .or_else(|| window_id_arg(args, "element_id"));
            let target = crate::computer::WindowTarget {
                window_id: window_id.as_deref(),
                title: string_arg(args, "title"),
                app: string_arg(args, "app"),
            };
            crate::computer::ui_action(
                action,
                target,
                int_arg(args, "x"),
                int_arg(args, "y"),
                int_arg(args, "width"),
                int_arg(args, "height"),
            )
            .await
            .map_err(|message| map_computer_error("UI_ACTION_FAILED", message, true))
        }
        "list_apps" => {
            reject_unknown_args(obj, &[])?;
            crate::computer::list_apps()
                .await
                .map_err(|message| tool_error("LIST_APPS_FAILED", message, true))
        }
        "office_capabilities" => {
            reject_unknown_args(obj, &["format"])?;
            office::capabilities(string_arg(args, "format"))
                .map_err(|err| tool_error(err.code, err.message, err.retryable))
        }
        "office_inspect" => {
            reject_unknown_args(obj, &["path", "expectedRevision"])?;
            let raw = string_arg(args, "path")
                .filter(|value| !value.trim().is_empty())
                .ok_or_else(|| tool_error("INVALID_TOOL_ARGS", "缺少 path", true))?;
            let path = resolve_work_path(ctx, Some(raw))?;
            office::inspect(&path, string_arg(args, "expectedRevision"))
                .await
                .map_err(|err| tool_error(err.code, err.message, err.retryable))
        }
        "office_read" => {
            reject_unknown_args(
                obj,
                &["path", "expectedRevision", "section", "sheet", "limit"],
            )?;
            let raw = string_arg(args, "path")
                .filter(|value| !value.trim().is_empty())
                .ok_or_else(|| tool_error("INVALID_TOOL_ARGS", "缺少 path", true))?;
            let path = resolve_work_path(ctx, Some(raw))?;
            let sheet = int_arg(args, "sheet").map(|value| value.max(0) as usize);
            let limit = int_arg(args, "limit").map(|value| value as usize);
            office::read(
                &path,
                string_arg(args, "expectedRevision"),
                string_arg(args, "section"),
                sheet,
                limit,
            )
            .await
            .map_err(|err| tool_error(err.code, err.message, err.retryable))
        }
        "office_preview" => {
            reject_unknown_args(obj, &["path", "limit"])?;
            let raw = string_arg(args, "path")
                .filter(|value| !value.trim().is_empty())
                .ok_or_else(|| tool_error("INVALID_TOOL_ARGS", "缺少 path", true))?;
            let path = resolve_work_path(ctx, Some(raw))?;
            let limit = int_arg(args, "limit").map(|value| value as usize);
            office::preview(&path, limit)
                .await
                .map_err(|err| tool_error(err.code, err.message, err.retryable))
        }
        "office_validate" => {
            reject_unknown_args(obj, &["path", "expectedRevision"])?;
            let raw = string_arg(args, "path")
                .filter(|value| !value.trim().is_empty())
                .ok_or_else(|| tool_error("INVALID_TOOL_ARGS", "缺少 path", true))?;
            let path = resolve_work_path(ctx, Some(raw))?;
            office::validate(&path, string_arg(args, "expectedRevision"))
                .await
                .map_err(|err| tool_error(err.code, err.message, err.retryable))
        }
        "office_create" => {
            reject_unknown_args(obj, &["path", "content", "acceptValidationErrors"])?;
            let raw = string_arg(args, "path")
                .filter(|value| !value.trim().is_empty())
                .ok_or_else(|| tool_error("INVALID_TOOL_ARGS", "缺少 path", true))?;
            let content = args
                .get("content")
                .ok_or_else(|| tool_error("INVALID_TOOL_ARGS", "缺少 content", true))?;
            let path = resolve_work_path(ctx, Some(raw))?;
            office::create(&path, content)
                .await
                .map_err(|err| tool_error(err.code, err.message, err.retryable))
        }
        "office_edit" => {
            reject_unknown_args(
                obj,
                &[
                    "path",
                    "expectedRevision",
                    "outputPath",
                    "operations",
                    "acceptValidationErrors",
                ],
            )?;
            let raw = string_arg(args, "path")
                .filter(|value| !value.trim().is_empty())
                .ok_or_else(|| tool_error("INVALID_TOOL_ARGS", "缺少 path", true))?;
            let operations = args
                .get("operations")
                .ok_or_else(|| tool_error("INVALID_TOOL_ARGS", "缺少 operations", true))?;
            let path = resolve_work_path(ctx, Some(raw))?;
            let output_path = match string_arg(args, "outputPath").filter(|v| !v.trim().is_empty()) {
                Some(output) => Some(resolve_work_path(ctx, Some(output))?),
                None => None,
            };
            office::edit(
                &path,
                output_path.as_deref(),
                string_arg(args, "expectedRevision"),
                operations,
            )
            .await
            .map_err(|err| tool_error(err.code, err.message, err.retryable))
        }
        "office_convert" => {
            reject_unknown_args(obj, &["path", "to", "outputPath", "expectedRevision"])?;
            let raw = string_arg(args, "path")
                .filter(|value| !value.trim().is_empty())
                .ok_or_else(|| tool_error("INVALID_TOOL_ARGS", "缺少 path", true))?;
            let to = string_arg(args, "to")
                .filter(|value| !value.trim().is_empty())
                .ok_or_else(|| tool_error("INVALID_TOOL_ARGS", "缺少 to", true))?;
            let path = resolve_work_path(ctx, Some(raw))?;
            let output_path = match string_arg(args, "outputPath").filter(|v| !v.trim().is_empty()) {
                Some(output) => Some(resolve_work_path(ctx, Some(output))?),
                None => None,
            };
            office::convert(
                &path,
                to,
                output_path.as_deref(),
                string_arg(args, "expectedRevision"),
            )
            .await
            .map_err(|err| tool_error(err.code, err.message, err.retryable))
        }
        "image_generation" => {
            reject_unknown_args(obj, &["prompt", "size", "path"])?;
            let prompt = string_arg(args, "prompt")
                .map(str::trim)
                .filter(|value| !value.is_empty())
                .ok_or_else(|| tool_error("INVALID_TOOL_ARGS", "缺少 prompt", true))?;
            if prompt.chars().count() > 4000 {
                return Err(tool_error("INVALID_TOOL_ARGS", "prompt 不能超过 4000 字符", true));
            }
            let endpoint = std::env::var("PIBOT_IMAGE_ENDPOINT")
                .ok()
                .filter(|value| !value.trim().is_empty())
                .ok_or_else(|| {
                    tool_error(
                        "MEDIA_NOT_CONFIGURED",
                        "未配置图片生成端点（设置环境变量 PIBOT_IMAGE_ENDPOINT 后重启 platformd）",
                        false,
                    )
                })?;
            let model = std::env::var("PIBOT_IMAGE_MODEL")
                .ok()
                .filter(|value| !value.trim().is_empty())
                .unwrap_or_else(|| "gpt-image-1".into());
            let token = media_token("PIBOT_IMAGE_TOKEN_ENV", "PIBOT_IMAGE_TOKEN")
                .or_else(|| std::env::var("OPENAI_API_KEY").ok().filter(|v| !v.is_empty()));
            let mut payload = json!({"model": model, "prompt": prompt, "n": 1});
            if let Some(size) = string_arg(args, "size").filter(|value| !value.trim().is_empty()) {
                payload["size"] = json!(size);
            }
            let bytes = media_request(
                &ctx.http,
                &endpoint,
                token.as_deref(),
                &payload,
                "IMAGE_GENERATION_FAILED",
            )
            .await?;
            let default_name = format!(
                "images/generated-{}.png",
                Utc::now().timestamp_millis()
            );
            let raw = string_arg(args, "path").unwrap_or(&default_name);
            let path = resolve_work_path(ctx, Some(raw))?;
            if let Some(parent) = path.parent() {
                tokio::fs::create_dir_all(parent).await.map_err(|error| {
                    tool_error("FILE_WRITE_FAILED", format!("创建目录失败: {error}"), false)
                })?;
            }
            tokio::fs::write(&path, &bytes)
                .await
                .map_err(|error| tool_error("FILE_WRITE_FAILED", format!("保存图片失败: {error}"), false))?;
            Ok(json!({
                "ok": true,
                "path": raw,
                "bytes": bytes.len(),
                "model": model
            }))
        }
        "video_generation" => {
            reject_unknown_args(obj, &["prompt", "seconds", "path"])?;
            let prompt = string_arg(args, "prompt")
                .map(str::trim)
                .filter(|value| !value.is_empty())
                .ok_or_else(|| tool_error("INVALID_TOOL_ARGS", "缺少 prompt", true))?;
            if prompt.chars().count() > 4000 {
                return Err(tool_error("INVALID_TOOL_ARGS", "prompt 不能超过 4000 字符", true));
            }
            let endpoint = std::env::var("PIBOT_VIDEO_ENDPOINT")
                .ok()
                .filter(|value| !value.trim().is_empty())
                .ok_or_else(|| {
                    tool_error(
                        "MEDIA_NOT_CONFIGURED",
                        "未配置视频生成端点（设置环境变量 PIBOT_VIDEO_ENDPOINT 后重启 platformd）",
                        false,
                    )
                })?;
            let model = std::env::var("PIBOT_VIDEO_MODEL")
                .ok()
                .filter(|value| !value.trim().is_empty())
                .unwrap_or_else(|| "video-model".into());
            let token = media_token("PIBOT_VIDEO_TOKEN_ENV", "PIBOT_VIDEO_TOKEN");
            let seconds = int_arg(args, "seconds").map(|value| value.clamp(1, 60));
            let mut payload = json!({"model": model, "prompt": prompt});
            if let Some(seconds) = seconds {
                payload["seconds"] = json!(seconds);
            }
            let bytes = media_request(
                &ctx.http,
                &endpoint,
                token.as_deref(),
                &payload,
                "VIDEO_GENERATION_FAILED",
            )
            .await?;
            let default_name = format!(
                "videos/generated-{}.mp4",
                Utc::now().timestamp_millis()
            );
            let raw = string_arg(args, "path").unwrap_or(&default_name);
            let path = resolve_work_path(ctx, Some(raw))?;
            if let Some(parent) = path.parent() {
                tokio::fs::create_dir_all(parent).await.map_err(|error| {
                    tool_error("FILE_WRITE_FAILED", format!("创建目录失败: {error}"), false)
                })?;
            }
            tokio::fs::write(&path, &bytes)
                .await
                .map_err(|error| tool_error("FILE_WRITE_FAILED", format!("保存视频失败: {error}"), false))?;
            Ok(json!({
                "ok": true,
                "path": raw,
                "bytes": bytes.len(),
                "model": model,
                "seconds": seconds
            }))
        }
        "background_command" => {
            reject_unknown_args(obj, &["command", "pty"])?;
            let command = string_arg(args, "command")
                .map(str::trim)
                .filter(|value| !value.is_empty())
                .ok_or_else(|| tool_error("INVALID_TOOL_ARGS", "缺少 command", true))?;
            let pty = bool_arg(args, "pty").unwrap_or(false);
            ctx.background
                .spawn_task(
                    &ctx.pool,
                    &ctx.data_dir,
                    &ctx.workdir,
                    &ctx.session_id,
                    ctx.bot_id.as_deref(),
                    command,
                    &ctx.sandbox,
                    pty,
                )
                .await
                .map_err(|message| tool_error("BACKGROUND_COMMAND_FAILED", message, true))
        }
        "write_stdin" => {
            reject_unknown_args(obj, &["taskId", "text", "close"])?;
            let task_id = string_arg(args, "taskId")
                .filter(|value| !value.trim().is_empty())
                .ok_or_else(|| tool_error("INVALID_TOOL_ARGS", "缺少 taskId", true))?;
            let task = background::get_task(&ctx.pool, task_id)
                .await
                .map_err(db_err)?
                .filter(|task| task.session_id == ctx.session_id)
                .ok_or_else(|| tool_error("BACKGROUND_TASK_NOT_FOUND", "后台任务不存在", false))?;
            if task.status != "running" {
                return Err(tool_error(
                    "BACKGROUND_TASK_NOT_RUNNING",
                    format!("后台任务已结束（{}）", task.status),
                    false,
                ));
            }
            let text = string_arg(args, "text").unwrap_or("");
            if text.len() > 100_000 {
                return Err(tool_error(
                    "INVALID_TOOL_ARGS",
                    "text 不能超过 100KB",
                    true,
                ));
            }
            let close = bool_arg(args, "close").unwrap_or(false);
            ctx.background
                .write_stdin(task_id, text, close)
                .await
                .map_err(|message| tool_error("BACKGROUND_STDIN_FAILED", message, true))?;
            Ok(json!({
                "ok": true,
                "taskId": task_id,
                "bytes": text.len(),
                "closed": close
            }))
        }
        "background_status" => {
            reject_unknown_args(obj, &["taskId"])?;
            let task_id = string_arg(args, "taskId")
                .filter(|value| !value.trim().is_empty())
                .ok_or_else(|| tool_error("INVALID_TOOL_ARGS", "缺少 taskId", true))?;
            let mut view = background::task_view(&ctx.pool, task_id, true)
                .await
                .map_err(db_err)?
                .filter(|view| {
                    view.get("sessionId")
                        .and_then(Value::as_str)
                        .map(|session| session == ctx.session_id)
                        .unwrap_or(false)
                })
                .ok_or_else(|| tool_error("BACKGROUND_TASK_NOT_FOUND", "后台任务不存在", false))?;
            if let Some(object) = view.as_object_mut() {
                object.insert("ok".into(), json!(true));
            }
            Ok(view)
        }
        "background_list" => {
            reject_unknown_args(obj, &[])?;
            let tasks = background::list_tasks(&ctx.pool, Some(&ctx.session_id), 100)
                .await
                .map_err(db_err)?;
            Ok(json!({"ok": true, "tasks": tasks}))
        }
        "background_kill" => {
            reject_unknown_args(obj, &["taskId"])?;
            let task_id = string_arg(args, "taskId")
                .filter(|value| !value.trim().is_empty())
                .ok_or_else(|| tool_error("INVALID_TOOL_ARGS", "缺少 taskId", true))?;
            let task = background::get_task(&ctx.pool, task_id)
                .await
                .map_err(db_err)?
                .filter(|task| task.session_id == ctx.session_id)
                .ok_or_else(|| tool_error("BACKGROUND_TASK_NOT_FOUND", "后台任务不存在", false))?;
            if task.status != "running" {
                return Err(tool_error(
                    "BACKGROUND_TASK_NOT_RUNNING",
                    format!("后台任务已结束（{}）", task.status),
                    false,
                ));
            }
            let sent = ctx
                .background
                .kill(task_id)
                .await
                .map_err(|message| tool_error("BACKGROUND_KILL_FAILED", message, true))?;
            if !sent {
                return Err(tool_error(
                    "BACKGROUND_TASK_NOT_RUNNING",
                    "后台任务已不在运行",
                    false,
                ));
            }
            Ok(json!({"ok": true, "taskId": task_id, "killRequested": true}))
        }
        "memory_add" => {
            reject_unknown_args(obj, &["text", "category", "why", "how", "scope", "owner_id"])?;
            let text = string_arg(args, "text")
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .ok_or_else(|| tool_error("INVALID_TOOL_ARGS", "缺少 text", true))?;
            let category = string_arg(args, "category").unwrap_or("work");
            if !matches!(category, "about_you" | "work" | "how_to") {
                return Err(tool_error(
                    "INVALID_TOOL_ARGS",
                    "category 只能是 about_you / work / how_to",
                    true,
                ));
            }
            let why = string_arg(args, "why").unwrap_or("");
            let how = string_arg(args, "how").unwrap_or("");
            if why.chars().count() > 300 || how.chars().count() > 300 {
                return Err(tool_error("INVALID_TOOL_ARGS", "why/how 各限 300 字符", true));
            }
            let group = ctx.group_id.clone();
            let bot = ctx.bot_id.clone();
            let default_scope = if group.is_some() { "group" } else { "bot" };
            let scope = string_arg(args, "scope").unwrap_or(default_scope).to_string();
            let owner_id = string_arg(args, "owner_id")
                .map(str::to_string)
                .or_else(|| {
                    if scope == "group" {
                        group.clone()
                    } else if scope == "bot" {
                        bot.clone()
                    } else if scope == "project" {
                        Some(ctx.workdir.to_string_lossy().to_string())
                    } else {
                        None
                    }
                });
            let memory = capabilities::add_memory(
                &ctx.pool,
                &capabilities::MemoryInput {
                    scope: Some(scope),
                    owner_id,
                    category: Some(category.to_string()),
                    text: Some(text.to_string()),
                    why: Some(why.to_string()),
                    how: Some(how.to_string()),
                    source: Some(format!("session:{}", ctx.session_id)),
                    archived: None,
                },
            )
            .await
            .map_err(db_err)?;
            if memory.scope == "project" {
                if let Some(owner) = memory.owner_id.as_deref() {
                    capabilities::sync_project_memory_file(&ctx.pool, owner)
                        .await
                        .map_err(|message| {
                            tool_error("PROJECT_MEMORY_SYNC_FAILED", message, false)
                        })?;
                }
            }
            Ok(json!({"ok": true, "memory": memory}))
        }
        "memory_update" => {
            reject_unknown_args(obj, &["id", "category", "text", "why", "how", "archived"])?;
            let id = string_arg(args, "id")
                .ok_or_else(|| tool_error("INVALID_TOOL_ARGS", "缺少 id", true))?;
            if let Some(category) = string_arg(args, "category") {
                if !matches!(category, "about_you" | "work" | "how_to") {
                    return Err(tool_error(
                        "INVALID_TOOL_ARGS",
                        "category 只能是 about_you / work / how_to",
                        true,
                    ));
                }
            }
            let old_owner = capabilities::get_memory(&ctx.pool, id)
                .await
                .map_err(db_err)?
                .filter(|memory| memory.scope == "project")
                .and_then(|memory| memory.owner_id);
            let updated = capabilities::update_memory(
                &ctx.pool,
                id,
                &capabilities::MemoryInput {
                    category: string_arg(args, "category").map(str::to_string),
                    text: string_arg(args, "text").map(str::to_string),
                    why: string_arg(args, "why").map(str::to_string),
                    how: string_arg(args, "how").map(str::to_string),
                    archived: bool_arg(args, "archived"),
                    ..Default::default()
                },
            )
            .await
            .map_err(db_err)?;
            let memory = updated.ok_or_else(|| tool_error("MEMORY_NOT_FOUND", "记忆不存在", false))?;
            let mut owners = Vec::new();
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
                capabilities::sync_project_memory_file(&ctx.pool, &owner)
                    .await
                    .map_err(|message| {
                        tool_error("PROJECT_MEMORY_SYNC_FAILED", message, false)
                    })?;
            }
            Ok(json!({"ok": true, "memory": memory}))
        }
        "memory_remove" => {
            reject_unknown_args(obj, &["id"])?;
            let id = string_arg(args, "id")
                .ok_or_else(|| tool_error("INVALID_TOOL_ARGS", "缺少 id", true))?;
            let old_owner = capabilities::get_memory(&ctx.pool, id)
                .await
                .map_err(db_err)?
                .filter(|memory| memory.scope == "project")
                .and_then(|memory| memory.owner_id);
            let removed = capabilities::delete_memory(&ctx.pool, id)
                .await
                .map_err(db_err)?;
            if let Some(owner) = old_owner {
                capabilities::sync_project_memory_file(&ctx.pool, &owner)
                    .await
                    .map_err(|message| {
                        tool_error("PROJECT_MEMORY_SYNC_FAILED", message, false)
                    })?;
            }
            Ok(json!({"ok": removed, "id": id}))
        }
        "memory_search" => {
            reject_unknown_args(obj, &["query", "category", "limit"])?;
            let query = string_arg(args, "query").unwrap_or("");
            let limit = int_arg(args, "limit").unwrap_or(20).clamp(1, 100);
            let (scope, owner) = if ctx.group_id.is_some() {
                (Some("group"), ctx.group_id.clone())
            } else {
                (Some("bot"), ctx.bot_id.clone())
            };
            let mut memories = capabilities::search_memories(&ctx.pool, query, scope, owner.as_deref(), limit)
                .await
                .map_err(db_err)?;
            if let Some(category) = string_arg(args, "category") {
                memories.retain(|memory| memory.category == category);
            }
            Ok(json!({"ok": true, "memories": memories}))
        }
        "memory_get" => {
            reject_unknown_args(obj, &["id"])?;
            let id = string_arg(args, "id")
                .ok_or_else(|| tool_error("INVALID_TOOL_ARGS", "缺少 id", true))?;
            capabilities::get_memory(&ctx.pool, id)
                .await
                .map_err(db_err)?
                .map(|memory| json!({"ok": true, "memory": memory}))
                .ok_or_else(|| tool_error("MEMORY_NOT_FOUND", "记忆不存在", false))
        }
        "knowledge_search" => {
            reject_unknown_args(obj, &["query", "scope"])?;
            let query = string_arg(args, "query").unwrap_or("");
            let scope = string_arg(args, "scope").unwrap_or(if ctx.group_id.is_some() {
                "group"
            } else {
                "bot"
            });
            let owner = if scope == "group" {
                ctx.group_id.as_deref()
            } else {
                ctx.bot_id.as_deref()
            };
            let items = crate::advanced::semantic_knowledge_search(
                &ctx.pool,
                query,
                Some(scope),
                owner,
                20,
            )
            .await
            .map_err(db_err)?;
            let summary: Vec<Value> = items
                .into_iter()
                .map(|item| {
                    json!({
                        "id": item.id,
                        "title": item.title,
                        "tags": item.tags,
                        "snippet": truncate_text(item.content.trim(), 500)
                    })
                })
                .collect();
            Ok(json!({"ok": true, "items": summary}))
        }
        "knowledge_read" => {
            reject_unknown_args(obj, &["id"])?;
            let id = string_arg(args, "id")
                .ok_or_else(|| tool_error("INVALID_TOOL_ARGS", "缺少 id", true))?;
            capabilities::get_knowledge(&ctx.pool, id)
                .await
                .map_err(db_err)?
                .map(|item| json!({"ok": true, "item": item}))
                .ok_or_else(|| tool_error("KNOWLEDGE_NOT_FOUND", "知识条目不存在", false))
        }
        "knowledge_create" => {
            reject_unknown_args(obj, &["title", "content", "tags", "scope"])?;
            let title = string_arg(args, "title")
                .filter(|s| !s.trim().is_empty())
                .ok_or_else(|| tool_error("INVALID_TOOL_ARGS", "缺少 title", true))?;
            let content = string_arg(args, "content")
                .ok_or_else(|| tool_error("INVALID_TOOL_ARGS", "缺少 content", true))?;
            let scope = string_arg(args, "scope").unwrap_or(if ctx.group_id.is_some() {
                "group"
            } else {
                "bot"
            });
            let owner = if scope == "group" {
                ctx.group_id.clone()
            } else if scope == "bot" {
                ctx.bot_id.clone()
            } else {
                None
            };
            let item = capabilities::create_knowledge(
                &ctx.pool,
                &capabilities::KnowledgeInput {
                    scope: Some(scope.to_string()),
                    owner_id: owner,
                    title: Some(title.to_string()),
                    content: Some(content.to_string()),
                    tags: string_arg(args, "tags").map(str::to_string),
                },
            )
            .await
            .map_err(db_err)?;
            Ok(json!({"ok": true, "item": item}))
        }
        "knowledge_update" => {
            reject_unknown_args(obj, &["id", "title", "content", "tags"])?;
            let id = string_arg(args, "id")
                .ok_or_else(|| tool_error("INVALID_TOOL_ARGS", "缺少 id", true))?;
            capabilities::update_knowledge(
                &ctx.pool,
                id,
                &capabilities::KnowledgeInput {
                    title: string_arg(args, "title").map(str::to_string),
                    content: string_arg(args, "content").map(str::to_string),
                    tags: string_arg(args, "tags").map(str::to_string),
                    ..Default::default()
                },
            )
            .await
            .map_err(db_err)?
            .map(|item| json!({"ok": true, "item": item}))
            .ok_or_else(|| tool_error("KNOWLEDGE_NOT_FOUND", "知识条目不存在", false))
        }
        "knowledge_delete" => {
            reject_unknown_args(obj, &["id"])?;
            let id = string_arg(args, "id")
                .ok_or_else(|| tool_error("INVALID_TOOL_ARGS", "缺少 id", true))?;
            let removed = capabilities::delete_knowledge(&ctx.pool, id)
                .await
                .map_err(db_err)?;
            Ok(json!({"ok": removed, "id": id}))
        }
        "skill_list" => {
            reject_unknown_args(obj, &[])?;
            let skills = capabilities::list_skills(&ctx.pool).await.map_err(db_err)?;
            let list: Vec<Value> = skills
                .into_iter()
                .filter(|skill| skill.enabled)
                .map(|skill| {
                    json!({
                        "id": skill.id,
                        "name": skill.name,
                        "description": skill.description
                    })
                })
                .collect();
            Ok(json!({"ok": true, "skills": list}))
        }
        "skill_read" => {
            reject_unknown_args(obj, &["name"])?;
            let name = string_arg(args, "name")
                .ok_or_else(|| tool_error("INVALID_TOOL_ARGS", "缺少 name", true))?;
            capabilities::get_skill(&ctx.pool, name)
                .await
                .map_err(db_err)?
                .map(|skill| {
                    json!({
                        "ok": true,
                        "skill": {
                            "id": skill.id,
                            "name": skill.name,
                            "description": skill.description,
                            "content": truncate_text(&skill.content, 100_000),
                            "enabled": skill.enabled
                        }
                    })
                })
                .ok_or_else(|| tool_error("SKILL_NOT_FOUND", "技能不存在", false))
        }
        "skill_propose" => {
            reject_unknown_args(obj, &["name", "description", "content"])?;
            let content = string_arg(args, "content")
                .filter(|s| !s.trim().is_empty())
                .ok_or_else(|| tool_error("INVALID_TOOL_ARGS", "缺少 content", true))?;
            let result = capabilities::propose_skill(
                &ctx.pool,
                ctx.bot_id.as_deref(),
                &capabilities::SkillInput {
                    name: string_arg(args, "name").map(str::to_string),
                    description: string_arg(args, "description").map(str::to_string),
                    content: Some(content.to_string()),
                    source: Some("agent_proposal".into()),
                    enabled: Some(false),
                },
            )
            .await
            .map_err(db_err)?;
            Ok(json!({"ok": true, "proposal": result}))
        }
        "routine_query" => {
            reject_unknown_args(obj, &["id"])?;
            if let Some(id) = string_arg(args, "id") {
                let routine = capabilities::get_routine(&ctx.pool, id)
                    .await
                    .map_err(db_err)?
                    .ok_or_else(|| tool_error("ROUTINE_NOT_FOUND", "例行任务不存在", false))?;
                let runs = capabilities::list_routine_runs(&ctx.pool, id)
                    .await
                    .map_err(db_err)?;
                Ok(json!({"ok": true, "routine": routine, "runs": runs}))
            } else {
                let routines = capabilities::list_routines(&ctx.pool).await.map_err(db_err)?;
                let filtered: Vec<_> = routines
                    .into_iter()
                    .filter(|routine| {
                        if ctx.group_id.is_some() {
                            routine.group_id == ctx.group_id
                        } else {
                            routine.bot_id == ctx.bot_id
                        }
                    })
                    .collect();
                Ok(json!({"ok": true, "routines": filtered}))
            }
        }
        "routine_propose" => {
            reject_unknown_args(obj, &["title", "prompt", "schedule"])?;
            let title = string_arg(args, "title")
                .filter(|s| !s.trim().is_empty())
                .ok_or_else(|| tool_error("INVALID_TOOL_ARGS", "缺少 title", true))?;
            let prompt = string_arg(args, "prompt")
                .filter(|s| !s.trim().is_empty())
                .ok_or_else(|| tool_error("INVALID_TOOL_ARGS", "缺少 prompt", true))?;
            let schedule = string_arg(args, "schedule")
                .filter(|s| !s.trim().is_empty())
                .ok_or_else(|| tool_error("INVALID_TOOL_ARGS", "缺少 schedule", true))?;
            let routine = capabilities::create_routine(
                &ctx.pool,
                &capabilities::RoutineInput {
                    bot_id: ctx.bot_id.clone(),
                    group_id: ctx.group_id.clone(),
                    title: Some(title.to_string()),
                    prompt: Some(prompt.to_string()),
                    schedule: Some(schedule.to_string()),
                    timezone: Some("local".into()),
                    enabled: Some(false),
                    ..Default::default()
                },
            )
            .await
            .map_err(|message| tool_error("INVALID_ROUTINE", message, true))?;
            Ok(json!({"ok": true, "routine": routine, "message": "例行任务已创建为停用状态，等待用户确认启用"}))
        }
        "personal_todo" => {
            reject_unknown_args(obj, &["title", "due"])?;
            let title = string_arg(args, "title")
                .filter(|s| !s.trim().is_empty())
                .ok_or_else(|| tool_error("INVALID_TOOL_ARGS", "缺少 title", true))?;
            let todo = capabilities::add_todo(
                &ctx.pool,
                Some(&ctx.session_id),
                ctx.bot_id.as_deref(),
                title,
                string_arg(args, "due"),
            )
            .await
            .map_err(db_err)?;
            Ok(json!({"ok": true, "todo": todo}))
        }
        "todo_list" => {
            reject_unknown_args(obj, &[])?;
            let todos = capabilities::list_todos(
                &ctx.pool,
                Some(&ctx.session_id),
                ctx.bot_id.as_deref(),
            )
            .await
            .map_err(db_err)?;
            Ok(json!({"ok": true, "todos": todos}))
        }
        "todo_update" => {
            reject_unknown_args(obj, &["id", "title", "status", "due", "notes"])?;
            if let Some(id) = string_arg(args, "id") {
                let todo = capabilities::update_todo(
                    &ctx.pool,
                    id,
                    string_arg(args, "status"),
                    string_arg(args, "notes"),
                )
                .await
                .map_err(db_err)?
                .ok_or_else(|| tool_error("TODO_NOT_FOUND", "待办不存在", false))?;
                Ok(json!({"ok": true, "todo": todo}))
            } else {
                let title = string_arg(args, "title")
                    .filter(|s| !s.trim().is_empty())
                    .ok_or_else(|| tool_error("INVALID_TOOL_ARGS", "缺少 id 或 title", true))?;
                let todo = capabilities::add_todo(
                    &ctx.pool,
                    Some(&ctx.session_id),
                    ctx.bot_id.as_deref(),
                    title,
                    string_arg(args, "due"),
                )
                .await
                .map_err(db_err)?;
                if let Some(status) = string_arg(args, "status") {
                    if let Some(id) = todo.get("id").and_then(Value::as_str) {
                        let _ = capabilities::update_todo(&ctx.pool, id, Some(status), None).await;
                    }
                }
                Ok(json!({"ok": true, "todo": todo}))
            }
        }
        "settings_get" => {
            reject_unknown_args(obj, &[])?;
            let state = require_app_state(ctx)?;
            let settings = state.inner.settings.read().await.clone();
            Ok(json!({
                "ok": true,
                "settings": settings,
                "sensitiveFields": [
                    "policy",
                    "sandbox",
                    "runtime.engine",
                    "runtime.modelId",
                    "runtime.baseUrl",
                    "runtime.modelTokenEnv",
                    "runtime.providerId",
                    "runtime.maxCostMicros",
                    "runtime.inputPriceMicrosPer1k",
                    "runtime.outputPriceMicrosPer1k"
                ],
                "readOnly": [
                    "ui.hotkey 仅用于 i3 配置参考，不能通过该工具修改",
                    "config.json 中的 listen/dataDir/sidecar/api/callback 密钥不会暴露或修改"
                ],
                "notes": "敏感字段每次修改都需要用户单独批准；普通字段遵循工具审批策略。"
            }))
        }
        "settings_update" => {
            reject_unknown_args(obj, &["reason", "patch"])?;
            let reason = string_arg(args, "reason")
                .map(str::trim)
                .filter(|value| !value.is_empty())
                .ok_or_else(|| {
                    tool_error("INVALID_TOOL_ARGS", "reason 不能为空", true)
                })?;
            if reason.chars().count() > 200 {
                return Err(tool_error(
                    "INVALID_TOOL_ARGS",
                    "reason 不能超过 200 个字符",
                    true,
                ));
            }
            let patch_value = obj.get("patch").ok_or_else(|| {
                tool_error("INVALID_TOOL_ARGS", "缺少配置补丁 patch", true)
            })?;
            if !patch_value.is_object() {
                return Err(tool_error(
                    "INVALID_TOOL_ARGS",
                    "patch 必须是 JSON 对象",
                    true,
                ));
            }
            let patch: crate::config::SettingsPatch =
                serde_json::from_value(patch_value.clone()).map_err(|error| {
                    tool_error(
                        "INVALID_TOOL_ARGS",
                        format!("配置补丁格式错误: {error}"),
                        true,
                    )
                })?;
            if patch.is_empty() {
                return Err(tool_error(
                    "INVALID_TOOL_ARGS",
                    "配置补丁不能为空",
                    true,
                ));
            }
            let state = require_app_state(ctx)?;
            match crate::apply_settings_patch(
                &state,
                &patch,
                reason,
                "agent",
                Some(ctx.session_id.as_str()),
                Some(ctx.run_id.as_str()),
            )
            .await
            {
                Ok((settings, changed)) => {
                    let mut response = json!({
                        "ok": true,
                        "changed": changed,
                        "noChange": changed.is_empty(),
                        "settings": settings,
                    });
                    if changed.is_empty() {
                        response["note"] = json!("配置未发生变化");
                    }
                    Ok(response)
                }
                Err(error) => Err(tool_error(
                    error.code.as_str(),
                    error.message,
                    false,
                )),
            }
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

pub(crate) fn truncate_text(text: &str, max_chars: usize) -> String {
    if text.chars().count() <= max_chars {
        return text.to_string();
    }
    let mut out: String = text.chars().take(max_chars).collect();
    out.push_str("\n…（已截断）");
    out
}

fn media_token(env_name_var: &str, direct_var: &str) -> Option<String> {
    let env_name = std::env::var(env_name_var)
        .ok()
        .filter(|value| !value.trim().is_empty());
    if let Some(env_name) = env_name {
        if let Ok(token) = std::env::var(env_name) {
            if !token.is_empty() {
                return Some(token);
            }
        }
    }
    std::env::var(direct_var).ok().filter(|value| !value.is_empty())
}

async fn media_request(
    http: &reqwest::Client,
    endpoint: &str,
    token: Option<&str>,
    payload: &Value,
    error_code: &str,
) -> Result<Vec<u8>, Error> {
    let parsed = reqwest::Url::parse(endpoint)
        .map_err(|_| tool_error("INVALID_TOOL_ARGS", "媒体端点 URL 无效", false))?;
    if !matches!(parsed.scheme(), "http" | "https") {
        return Err(tool_error(
            "INVALID_TOOL_ARGS",
            "媒体端点只支持 http/https",
            false,
        ));
    }
    let mut request = http
        .post(parsed)
        .timeout(Duration::from_secs(90))
        .json(payload);
    if let Some(token) = token {
        request = request.bearer_auth(token);
    }
    let response = request
        .send()
        .await
        .map_err(|error| tool_error(error_code, format!("媒体端点请求失败: {error}"), true))?;
    let status = response.status();
    if !status.is_success() {
        let body = response.text().await.unwrap_or_default();
        let snippet: String = body.chars().take(600).collect();
        return Err(tool_error(
            error_code,
            format!("媒体端点返回 HTTP {}: {snippet}", status.as_u16()),
            status.is_server_error(),
        ));
    }
    let value: Value = response
        .json()
        .await
        .map_err(|error| tool_error(error_code, format!("解析媒体响应失败: {error}"), true))?;
    extract_media_bytes(http, &value, error_code).await
}

async fn extract_media_bytes(
    http: &reqwest::Client,
    value: &Value,
    error_code: &str,
) -> Result<Vec<u8>, Error> {
    let first = value
        .get("data")
        .and_then(Value::as_array)
        .and_then(|items| items.first());
    let candidates = [first.unwrap_or(value), value];
    for candidate in candidates {
        for key in ["b64_json", "videoBase64", "video_base64", "base64", "imageBase64"] {
            if let Some(encoded) = candidate.get(key).and_then(Value::as_str) {
                if !encoded.trim().is_empty() {
                    let bytes = base64::engine::general_purpose::STANDARD
                        .decode(encoded.trim())
                        .map_err(|error| {
                            tool_error(
                                error_code,
                                format!("媒体响应 base64 解码失败: {error}"),
                                true,
                            )
                        })?;
                    return Ok(bytes);
                }
            }
        }
    }
    for candidate in candidates {
        for key in ["url", "videoUrl", "video_url", "imageUrl"] {
            if let Some(url) = candidate.get(key).and_then(Value::as_str) {
                if url.trim().is_empty() {
                    continue;
                }
                let parsed = reqwest::Url::parse(url)
                    .map_err(|_| tool_error(error_code, "媒体下载 URL 无效", true))?;
                if !matches!(parsed.scheme(), "http" | "https") {
                    return Err(tool_error(error_code, "媒体下载只支持 http/https", false));
                }
                let response = http
                    .get(parsed)
                    .timeout(Duration::from_secs(90))
                    .send()
                    .await
                    .map_err(|error| {
                        tool_error(error_code, format!("下载媒体失败: {error}"), true)
                    })?;
                if !response.status().is_success() {
                    return Err(tool_error(
                        error_code,
                        format!("下载媒体返回 HTTP {}", response.status().as_u16()),
                        true,
                    ));
                }
                let bytes = response
                    .bytes()
                    .await
                    .map_err(|error| tool_error(error_code, format!("读取媒体失败: {error}"), true))?;
                if bytes.is_empty() || bytes.len() > 50 * 1024 * 1024 {
                    return Err(tool_error(
                        error_code,
                        format!("媒体文件大小超出范围: {} 字节", bytes.len()),
                        false,
                    ));
                }
                return Ok(bytes.to_vec());
            }
        }
    }
    Err(tool_error(
        error_code,
        "媒体响应中没有 data[0].b64_json 或可下载 URL",
        true,
    ))
}

fn is_probably_text(path: &Path) -> bool {
    let Some(ext) = path.extension().and_then(|e| e.to_str()) else {
        return true;
    };
    !matches!(
        ext.to_ascii_lowercase().as_str(),
        "png" | "jpg" | "jpeg" | "gif" | "webp" | "pdf" | "zip" | "gz" | "xz" | "7z"
            | "tar" | "wasm" | "so" | "bin" | "mp3" | "mp4" | "mov" | "avi" | "ico" | "woff"
            | "woff2" | "ttf" | "otf"
    )
}

fn simple_glob_match(pattern: &str, text: &str) -> bool {
    if !pattern.contains('*') && !pattern.contains('?') {
        return text.to_lowercase().contains(&pattern.to_lowercase());
    }
    let p: Vec<char> = pattern.to_lowercase().chars().collect();
    let t: Vec<char> = text.to_lowercase().chars().collect();
    let (mut pi, mut ti) = (0usize, 0usize);
    let (mut star, mut mark) = (None, 0usize);
    while ti < t.len() {
        if pi < p.len() && (p[pi] == '?' || p[pi] == t[ti]) {
            pi += 1;
            ti += 1;
        } else if pi < p.len() && p[pi] == '*' {
            star = Some(pi);
            mark = ti;
            pi += 1;
        } else if let Some(star_pos) = star {
            pi = star_pos + 1;
            mark += 1;
            ti = mark;
        } else {
            return false;
        }
    }
    while pi < p.len() && p[pi] == '*' {
        pi += 1;
    }
    pi == p.len()
}

pub(crate) fn is_private_host(host: &str) -> bool {
    let host = host.trim_matches(['[', ']']).to_ascii_lowercase();
    if host == "localhost" || host.ends_with(".local") || host == "::1" || host == "0.0.0.0" {
        return true;
    }
    let parts: Vec<&str> = host.split('.').collect();
    if parts.len() == 4 && parts.iter().all(|p| p.parse::<u8>().is_ok()) {
        let a: u8 = parts[0].parse().unwrap_or(255);
        let b: u8 = parts[1].parse().unwrap_or(255);
        return a == 10
            || a == 127
            || (a == 172 && (16..=31).contains(&b))
            || (a == 192 && b == 168)
            || (a == 169 && b == 254);
    }
    false
}

fn strip_html(html: &str) -> String {
    let mut out = String::with_capacity(html.len() / 2);
    let mut in_tag = false;
    let mut in_script = false;
    let mut tag = String::new();
    let mut chars = html.chars().peekable();
    while let Some(ch) = chars.next() {
        if in_tag {
            if ch == '>' {
                in_tag = false;
                let lower = tag.to_ascii_lowercase();
                if lower.starts_with("script") {
                    in_script = true;
                } else if lower.starts_with("/script") {
                    in_script = false;
                } else if lower.starts_with("br") || lower.starts_with("p") || lower.starts_with("/p") {
                    out.push('\n');
                }
                tag.clear();
            } else {
                tag.push(ch);
            }
        } else if ch == '<' {
            in_tag = true;
        } else if !in_script {
            out.push(ch);
        }
    }
    let decoded = out
        .replace("&nbsp;", " ")
        .replace("&amp;", "&")
        .replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&quot;", "\"")
        .replace("&#39;", "'");
    decoded
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty())
        .collect::<Vec<_>>()
        .join("\n")
}

fn percent_encode(text: &str) -> String {
    let mut out = String::new();
    for byte in text.as_bytes() {
        match *byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                out.push(*byte as char)
            }
            b' ' => out.push('+'),
            other => out.push_str(&format!("%{other:02X}")),
        }
    }
    out
}

fn parse_duckduckgo_results(html: &str, limit: usize) -> Vec<Value> {
    let mut results = Vec::new();
    let mut rest = html;
    while results.len() < limit {
        let Some(pos) = rest.find("class=\"result__a\"") else {
            break;
        };
        let segment = &rest[pos..];
        let Some(href_pos) = segment.find("href=\"") else {
            rest = &segment[1..];
            continue;
        };
        let after_href = &segment[href_pos + 6..];
        let Some(end_href) = after_href.find('"') else {
            break;
        };
        let href = decode_ddg_url(&after_href[..end_href]);
        let after = &after_href[end_href..];
        let title = after
            .find('>')
            .and_then(|start| {
                let title_rest = &after[start + 1..];
                title_rest
                    .find("</a>")
                    .map(|end| strip_html(&title_rest[..end]))
            })
            .unwrap_or_default();
        let snippet = segment
            .find("class=\"result__snippet\"")
            .and_then(|snippet_pos| {
                let snippet_rest = &segment[snippet_pos..];
                let start = snippet_rest.find('>')?;
                let body = &snippet_rest[start + 1..];
                let end = body.find("</a>").or_else(|| body.find("</div>"))?;
                Some(strip_html(&body[..end]))
            })
            .unwrap_or_default();
        if !href.is_empty() {
            results.push(json!({
                "title": title,
                "url": href,
                "snippet": truncate_text(&snippet, 300)
            }));
        }
        rest = &segment[1..];
    }
    results
}

fn decode_ddg_url(url: &str) -> String {
    let url = url.replace("&amp;", "&");
    if let Some(pos) = url.find("uddg=") {
        let rest = &url[pos + 5..];
        let encoded = rest.split('&').next().unwrap_or(rest);
        let mut out = Vec::new();
        let bytes = encoded.as_bytes();
        let mut i = 0;
        while i < bytes.len() {
            if bytes[i] == b'%' && i + 2 < bytes.len() {
                if let Ok(value) = u8::from_str_radix(&encoded[i + 1..i + 3], 16) {
                    out.push(value);
                    i += 3;
                    continue;
                }
            }
            out.push(bytes[i]);
            i += 1;
        }
        return String::from_utf8_lossy(&out).to_string();
    }
    if url.starts_with("//") {
        format!("https:{url}")
    } else {
        url.to_string()
    }
}
