//! Advanced tool helpers and tool definitions.

use super::*;

// ─────────────────────────── Tool helpers ───────────────────────────

pub(super) fn app_error_to_tool(error: AppError) -> Error {
    Error {
        code: error.code,
        message: error.message,
        details: error.details,
        retryable: Some(false),
    }
}

pub(super) fn tool_string_error(code: &str, message: impl Into<String>) -> Error {
    crate::tools::tool_error(code, message, false)
}

pub(super) fn require_state(ctx: &ToolContext) -> Result<AppState, Error> {
    ctx.app
        .clone()
        .ok_or_else(|| tool_string_error("APP_STATE_UNAVAILABLE", "工具上下文缺少平台状态"))
}

pub(super) fn resolve_ctx_read_path(ctx: &ToolContext, raw: &str) -> Result<PathBuf, Error> {
    crate::tools::resolve_work_read_path(ctx, Some(raw))
}

pub(super) fn resolve_ctx_write_path(ctx: &ToolContext, raw: &str) -> Result<PathBuf, Error> {
    crate::tools::resolve_work_write_path(ctx, Some(raw))
}

pub(super) fn adv_tool(
    name: &str,
    title: &str,
    description: &str,
    properties: Value,
    required: &[&str],
    mutating: bool,
    trust: TrustLevel,
    timeout_ms: u32,
) -> ToolDef {
    crate::tools::tool(
        name,
        title,
        description,
        crate::tools::schema_object(properties, required),
        mutating,
        trust,
        timeout_ms,
    )
}

pub(super) fn code_language(path: &str) -> Option<&'static str> {
    match path.rsplit('.').next().unwrap_or("").to_ascii_lowercase().as_str() {
        "rs" => Some("rust"),
        "js" | "mjs" | "cjs" | "jsx" => Some("javascript"),
        "ts" | "tsx" => Some("typescript"),
        "py" => Some("python"),
        "go" => Some("go"),
        "java" => Some("java"),
        "c" | "h" => Some("c"),
        "cpp" | "cc" | "hpp" => Some("cpp"),
        "rb" => Some("ruby"),
        "php" => Some("php"),
        "sh" => Some("shell"),
        _ => None,
    }
}

pub(super) fn extract_symbols_from_line(line: &str) -> Option<(&'static str, String)> {
    let trimmed = line.trim_start();
    if trimmed.starts_with("//") || trimmed.starts_with('*') || trimmed.starts_with('#') {
        if !trimmed.starts_with("#[") {
            return None;
        }
    }
    let patterns: [(&str, &str); 18] = [
        ("pub async fn ", "function"),
        ("async fn ", "function"),
        ("pub fn ", "function"),
        ("fn ", "function"),
        ("pub struct ", "struct"),
        ("struct ", "struct"),
        ("pub enum ", "enum"),
        ("enum ", "enum"),
        ("trait ", "trait"),
        ("impl ", "impl"),
        ("mod ", "module"),
        ("class ", "class"),
        ("def ", "function"),
        ("function ", "function"),
        ("interface ", "interface"),
        ("type ", "type"),
        ("const ", "const"),
        ("static ", "static"),
    ];
    for (prefix, kind) in patterns {
        if let Some(rest) = trimmed.strip_prefix(prefix) {
            let name: String = rest
                .chars()
                .take_while(|c| c.is_alphanumeric() || *c == '_' || *c == '<' || *c == ':')
                .take(80)
                .collect();
            let name = name.trim_end_matches(':').to_string();
            if !name.is_empty() {
                return Some((kind, name));
            }
        }
    }
    None
}

pub(super) fn scan_code_symbols(root: &FsPath, only_file: Option<&FsPath>) -> Vec<Value> {
    let mut files: Vec<PathBuf> = Vec::new();
    if let Some(file) = only_file {
        files.push(file.to_path_buf());
    } else {
        let mut stack = vec![root.to_path_buf()];
        let mut visited = 0usize;
        while let Some(dir) = stack.pop() {
            visited += 1;
            if visited > 800 || files.len() >= 500 {
                break;
            }
            let Ok(entries) = std::fs::read_dir(&dir) else {
                continue;
            };
            for entry in entries.flatten() {
                let Ok(file_type) = entry.file_type() else { continue };
                if file_type.is_symlink() {
                    continue;
                }
                let path = entry.path();
                let name = entry.file_name().to_string_lossy().to_string();
                if matches!(name.as_str(), ".git" | "target" | "node_modules" | ".cache" | "vendor") {
                    continue;
                }
                if file_type.is_dir() {
                    stack.push(path);
                } else if path
                    .to_str()
                    .map(|p| code_language(p).is_some())
                    .unwrap_or(false)
                    && files.len() < 500
                {
                    files.push(path);
                }
            }
        }
        files.sort();
    }
    let mut symbols = Vec::new();
    for path in files {
        let Ok(text) = std::fs::read_to_string(&path) else {
            continue;
        };
        if text.len() > 2 * 1024 * 1024 {
            continue;
        }
        let rel = path
            .strip_prefix(root)
            .unwrap_or(&path)
            .to_string_lossy()
            .to_string();
        let language = code_language(&rel).unwrap_or("text");
        for (index, line) in text.lines().enumerate() {
            if let Some((kind, name)) = extract_symbols_from_line(line) {
                symbols.push(json!({
                    "path": rel,
                    "language": language,
                    "line": index + 1,
                    "kind": kind,
                    "name": name,
                    "text": line.trim().chars().take(200).collect::<String>(),
                }));
            }
        }
    }
    symbols
}

pub(super) fn apply_unified_patch_text(ctx: &ToolContext, patch: &str) -> Result<Vec<(PathBuf, String)>, Error> {
    let mut results: Vec<(PathBuf, String)> = Vec::new();
    let mut target: Option<PathBuf> = None;
    let mut base_lines: Vec<String> = Vec::new();
    let mut hunks: Vec<(Vec<String>, Vec<String>)> = Vec::new();
    let mut current_old: Vec<String> = Vec::new();
    let mut current_new: Vec<String> = Vec::new();
    let mut in_hunk = false;

    fn flush_hunk(
        hunks: &mut Vec<(Vec<String>, Vec<String>)>,
        current_old: &mut Vec<String>,
        current_new: &mut Vec<String>,
        in_hunk: &mut bool,
    ) {
        if *in_hunk {
            hunks.push((std::mem::take(current_old), std::mem::take(current_new)));
            *in_hunk = false;
        }
    }

    fn apply_hunks(
        ctx: &ToolContext,
        target: PathBuf,
        mut lines: Vec<String>,
        hunks: &[(Vec<String>, Vec<String>)],
    ) -> Result<String, Error> {
        for (old, new) in hunks {
            if old.is_empty() {
                lines.extend(new.iter().cloned());
                continue;
            }
            let position = lines
                .windows(old.len())
                .position(|window| window == old.as_slice());
            let Some(position) = position else {
                return Err(tool_string_error(
                    "PATCH_CONTEXT_NOT_FOUND",
                    format!("补丁上下文不匹配: {}", target.display()),
                ));
            };
            lines.splice(position..position + old.len(), new.iter().cloned());
        }
        let _ = ctx;
        Ok(lines.join("\n"))
    }

    for line in patch.lines() {
        if let Some(rest) = line.strip_prefix("+++ ") {
            flush_hunk(&mut hunks, &mut current_old, &mut current_new, &mut in_hunk);
            if let Some(old_target) = target.take() {
                let content = apply_hunks(ctx, old_target.clone(), base_lines.clone(), &hunks)?;
                results.push((old_target, content));
            }
            let path = rest.split('\t').next().unwrap_or("").trim();
            let path = path.strip_prefix("b/").unwrap_or(path);
            if path.is_empty() || path == "/dev/null" {
                target = None;
                base_lines.clear();
                hunks.clear();
                continue;
            }
            let path_buf = resolve_ctx_write_path(ctx, path)?;
            let content = std::fs::read_to_string(&path_buf).unwrap_or_default();
            base_lines = content.split('\n').map(str::to_string).collect();
            target = Some(path_buf);
            hunks.clear();
            continue;
        }
        if line.starts_with("--- ") || line.starts_with("diff ") {
            continue;
        }
        if line.starts_with("@@") {
            flush_hunk(&mut hunks, &mut current_old, &mut current_new, &mut in_hunk);
            in_hunk = true;
            continue;
        }
        if target.is_none() {
            continue;
        }
        if !in_hunk {
            continue;
        }
        if let Some(rest) = line.strip_prefix(' ') {
            current_old.push(rest.to_string());
            current_new.push(rest.to_string());
        } else if let Some(rest) = line.strip_prefix('-') {
            current_old.push(rest.to_string());
        } else if let Some(rest) = line.strip_prefix('+') {
            current_new.push(rest.to_string());
        } else if line.starts_with("\\ No newline") {
            continue;
        }
    }
    flush_hunk(&mut hunks, &mut current_old, &mut current_new, &mut in_hunk);
    if let Some(old_target) = target.take() {
        let content = apply_hunks(ctx, old_target.clone(), base_lines.clone(), &hunks)?;
        results.push((old_target, content));
    }
    if results.is_empty() {
        return Err(tool_string_error("INVALID_PATCH", "补丁中没有可应用的 +++ 文件段"));
    }
    Ok(results)
}

pub fn build_tools() -> Vec<ToolDef> {
    let mut out = Vec::new();
    let path_prop = |extra: Value| -> Value {
        let mut map = serde_json::Map::new();
        map.insert("path".into(), json!({"type": "string", "description": "工作目录内路径"}));
        if let Some(extra) = extra.as_object() {
            for (k, v) in extra {
                map.insert(k.clone(), v.clone());
            }
        }
        Value::Object(map)
    };
    out.push(adv_tool("apply_patch", "应用补丁", "在工作目录中应用 unified diff 补丁。", path_prop(json!({"patch": {"type": "string"}, "old_text": {"type": "string"}, "new_text": {"type": "string"}, "replace_all": {"type": "boolean"}})), &[], true, TrustLevel::Act, 20_000));
    out.push(adv_tool("code_map", "代码地图", "扫描工作区源码文件与符号数量。", json!({}), &[], false, TrustLevel::Read, 20_000));
    out.push(adv_tool("code_symbols", "代码符号", "列出工作区或指定文件的代码符号。", json!({"path": {"type": "string"}, "query": {"type": "string"}}), &[], false, TrustLevel::Read, 20_000));
    out.push(adv_tool("code_outline", "文件大纲", "列出指定文件的代码符号大纲。", path_prop(json!({})), &["path"], false, TrustLevel::Read, 20_000));
    out.push(adv_tool("code_navigate", "代码导航", "查找符号定义与引用。", json!({"symbol": {"type": "string"}, "kind": {"type": "string"}}), &["symbol"], false, TrustLevel::Read, 20_000));
    out.push(adv_tool("browser_request", "浏览器请求", "发起 HTTP 请求（受域名/私网审批策略约束）。", json!({"method": {"type": "string"}, "url": {"type": "string"}, "headers": {"type": "object"}, "body": {}}), &["url"], true, TrustLevel::Act, 30_000));
    out.push(adv_tool("browser_upload", "浏览器上传", "向页面文件输入框上传工作区文件（CDP）。", json!({"selector": {"type": "string"}, "path": {"type": "string"}}), &["selector", "path"], true, TrustLevel::Submit, 30_000));
    out.push(adv_tool("browser_download", "浏览器下载", "下载 URL 内容到工作区文件。", json!({"url": {"type": "string"}, "path": {"type": "string"}}), &["url"], true, TrustLevel::Act, 30_000));
    out.push(adv_tool("browser_cookies", "浏览器 Cookie", "读取浏览器当前 Cookie 元数据。", json!({}), &[], false, TrustLevel::Read, 15_000));
    out.push(adv_tool("browser_new_tab", "新建标签", "新建浏览器标签并切换过去。", json!({"url": {"type": "string"}}), &["url"], true, TrustLevel::Act, 30_000));
    out.push(adv_tool("browser_switch_tab", "切换标签", "切换到指定浏览器标签。", json!({"tabId": {"type": "string"}}), &["tabId"], true, TrustLevel::Act, 20_000));
    out.push(adv_tool("computer_status", "桌面适配器", "列出可用桌面自动化后端/适配器。", json!({}), &[], false, TrustLevel::Read, 10_000));
    out.push(adv_tool("office_template", "文档模板填充", "用 {{key}} 替换 DOCX/XLSX/PPTX/文本模板变量。", json!({"path": {"type": "string"}, "outputPath": {"type": "string"}, "values": {"type": "object"}}), &["path", "values"], true, TrustLevel::Act, 30_000));
    out.push(adv_tool("office_render_check", "文档渲染检查", "检查 Office/PDF 结构、文本非空与基本可渲染性。", path_prop(json!({})), &["path"], false, TrustLevel::Read, 30_000));
    out.push(adv_tool("office_to_pdf", "生成 PDF", "把文档转换为 PDF（内置 PDF 生成器）。", json!({"path": {"type": "string"}, "outputPath": {"type": "string"}}), &["path"], true, TrustLevel::Act, 30_000));
    out.push(adv_tool("memory_link", "关联记忆", "在两条记忆之间建立关系。", json!({"fromId": {"type": "string"}, "toId": {"type": "string"}, "relation": {"type": "string"}}), &["fromId", "toId"], true, TrustLevel::Act, 10_000));
    out.push(adv_tool("memory_relations", "记忆关系", "列出记忆关系图或指定记忆的关系。", json!({"memoryId": {"type": "string"}}), &[], false, TrustLevel::Read, 10_000));
    out.push(adv_tool("memory_merge", "合并记忆", "合并重复/冲突记忆并归档旧项。", json!({"id": {"type": "string"}, "otherId": {"type": "string"}}), &["id", "otherId"], true, TrustLevel::Act, 10_000));
    out.push(adv_tool("memory_extract", "提炼记忆", "从文本提炼记忆候选（本地或命令适配器；persist=true 会写入记忆）。", json!({"text": {"type": "string"}, "persist": {"type": "boolean"}}), &["text"], true, TrustLevel::Act, 15_000));
    out.push(adv_tool("memory_sync_project", "同步项目记忆", "从 AGENTS.md 双向同步项目记忆。", json!({"workdir": {"type": "string"}}), &[], true, TrustLevel::Act, 15_000));
    out.push(adv_tool("skill_run", "运行技能", "在沙箱工作目录中运行技能 entrypoint。", json!({"skillId": {"type": "string"}, "input": {"type": "string"}, "env": {"type": "object"}}), &["skillId"], true, TrustLevel::Act, 40_000));
    out.push(adv_tool("ask_bot", "询问 Bot", "向其他 Bot 发送消息并触发其运行（需首次联系授权）。", json!({"toBotId": {"type": "string"}, "body": {"type": "string"}}), &["toBotId", "body"], true, TrustLevel::Submit, 30_000));
    out.push(adv_tool("send_to_bot", "发送给 Bot", "向其他 Bot 发送消息（需首次联系授权）。", json!({"toBotId": {"type": "string"}, "body": {"type": "string"}}), &["toBotId", "body"], true, TrustLevel::Submit, 15_000));
    out.push(adv_tool("read_bot_chats", "Bot 消息", "读取当前 Bot 与其他 Bot 的消息。", json!({"targetBotId": {"type": "string"}}), &[], false, TrustLevel::Read, 10_000));
    out.push(adv_tool("group_plan", "创建群计划", "在当前群聊中创建并立即启动协作计划与任务分派。", json!({"title": {"type": "string"}, "tasks": {"type": "array"}, "maxConcurrent": {"type": "integer"}, "timeoutSeconds": {"type": "integer"}}), &["tasks"], true, TrustLevel::Act, 20_000));
    out.push(adv_tool("group_plan_status", "群计划状态", "查询协作计划状态。", json!({"planId": {"type": "string"}}), &["planId"], false, TrustLevel::Read, 10_000));
    out.push(adv_tool("group_pause", "暂停群计划", "暂停协作计划执行。", json!({"planId": {"type": "string"}}), &["planId"], true, TrustLevel::Act, 10_000));
    out.push(adv_tool("task_spawn", "派发子任务", "创建并启动子任务运行。", json!({"title": {"type": "string"}, "instruction": {"type": "string"}, "assigneeBotId": {"type": "string"}}), &["instruction"], true, TrustLevel::Act, 30_000));
    out.push(adv_tool("assign_task", "指派任务", "把任务指派给指定 Bot 并启动。", json!({"title": {"type": "string"}, "instruction": {"type": "string"}, "assigneeBotId": {"type": "string"}}), &["instruction", "assigneeBotId"], true, TrustLevel::Act, 30_000));
    out.push(adv_tool("task_status", "任务状态", "查询子任务状态与结果。", json!({"taskId": {"type": "string"}}), &["taskId"], false, TrustLevel::Read, 10_000));
    out.push(adv_tool("task_message", "任务消息", "向子任务会话发送新消息。", json!({"taskId": {"type": "string"}, "text": {"type": "string"}}), &["taskId", "text"], true, TrustLevel::Act, 30_000));
    out.push(adv_tool("task_cancel", "取消任务", "取消子任务活动运行。", json!({"taskId": {"type": "string"}}), &["taskId"], true, TrustLevel::Act, 15_000));
    out.push(adv_tool("provider_list", "Provider 列表", "列出模型 Provider 目录。", json!({}), &[], false, TrustLevel::Read, 10_000));
    out.push(adv_tool("usage_query", "用量查询", "查询 token/费用统计。", json!({"sessionId": {"type": "string"}}), &[], false, TrustLevel::Read, 10_000));
    out.push(adv_tool("comfyui_workflow", "ComfyUI 工作流", "提交 ComfyUI 工作流并等待或异步轮询。", json!({"workflow": {"type": "object"}, "endpoint": {"type": "string"}, "wait": {"type": "boolean"}, "timeoutSeconds": {"type": "integer"}}), &["workflow"], true, TrustLevel::Act, 130_000));
    out.push(adv_tool("media_job_status", "媒体任务状态", "查询异步媒体任务状态。", json!({"jobId": {"type": "string"}}), &["jobId"], false, TrustLevel::Read, 20_000));
    out.push(adv_tool("auto_check_list", "自动检查", "列出自动检查任务。", json!({}), &[], false, TrustLevel::Read, 10_000));
    out.push(adv_tool("attachment_store", "保存附件", "把工作区文件登记为会话附件并提取文本。", json!({"path": {"type": "string"}, "name": {"type": "string"}, "mime": {"type": "string"}}), &["path"], true, TrustLevel::Act, 30_000));
    out.push(adv_tool("attachments_list", "附件列表", "列出当前会话附件。", json!({}), &[], false, TrustLevel::Read, 10_000));
    out.push(adv_tool("attachment_read", "读取附件", "读取附件元数据与提取文本。", json!({"attachmentId": {"type": "string"}}), &["attachmentId"], false, TrustLevel::Read, 10_000));
    out.push(adv_tool("work_location_add", "添加工作位置", "给当前会话添加额外工作目录。", json!({"path": {"type": "string"}, "label": {"type": "string"}, "readOnly": {"type": "boolean"}}), &["path"], true, TrustLevel::Act, 10_000));
    out.push(adv_tool("work_location_list", "工作位置列表", "列出当前会话工作位置。", json!({}), &[], false, TrustLevel::Read, 10_000));
    out.push(adv_tool("work_location_remove", "移除工作位置", "移除工作位置。", json!({"id": {"type": "string"}}), &["id"], true, TrustLevel::Act, 10_000));
    out.push(adv_tool("folder_lock_acquire", "获取目录锁", "锁定目录防止其他会话写入。", json!({"path": {"type": "string"}, "ttlSeconds": {"type": "integer"}}), &["path"], true, TrustLevel::Act, 10_000));
    out.push(adv_tool("folder_lock_release", "释放目录锁", "释放目录写锁。", json!({"path": {"type": "string"}}), &["path"], true, TrustLevel::Act, 10_000));
    out.push(adv_tool("folder_lock_status", "目录锁状态", "列出目录锁。", json!({}), &[], false, TrustLevel::Read, 10_000));
    out.push(adv_tool("calendar_list", "日程列表", "列出日历事件。", json!({}), &[], false, TrustLevel::Read, 10_000));
    out.push(adv_tool("calendar_add", "新增日程", "创建日历事件。", json!({"title": {"type": "string"}, "startAt": {"type": "string"}, "endAt": {"type": "string"}, "location": {"type": "string"}, "notes": {"type": "string"}}), &["title", "startAt"], true, TrustLevel::Act, 10_000));
    out.push(adv_tool("calendar_delete", "删除日程", "删除日历事件。", json!({"id": {"type": "string"}}), &["id"], true, TrustLevel::Act, 10_000));
    out.push(adv_tool("contacts_list", "通讯录列表", "列出或搜索联系人。", json!({"q": {"type": "string"}}), &[], false, TrustLevel::Read, 10_000));
    out.push(adv_tool("contacts_add", "新增联系人", "创建联系人。", json!({"name": {"type": "string"}, "email": {"type": "string"}, "phone": {"type": "string"}, "notes": {"type": "string"}}), &["name"], true, TrustLevel::Act, 10_000));
    out.push(adv_tool("contacts_search", "搜索联系人", "按关键词搜索联系人。", json!({"q": {"type": "string"}}), &[], false, TrustLevel::Read, 10_000));
    out.push(adv_tool("contacts_delete", "删除联系人", "删除联系人。", json!({"id": {"type": "string"}}), &["id"], true, TrustLevel::Act, 10_000));
    out.push(adv_tool("connector_call", "调用连接器", "调用通用 HTTP 连接器。", json!({"connectorId": {"type": "string"}, "path": {"type": "string"}, "method": {"type": "string"}, "body": {}}), &["connectorId"], true, TrustLevel::Act, 30_000));
    out.push(adv_tool("plugin_list", "插件列表", "列出已安装插件。", json!({}), &[], false, TrustLevel::Read, 10_000));
    out.push(adv_tool("channel_send", "渠道发送", "通过渠道 replyUrl 发送格式化消息。", json!({"channelId": {"type": "string"}, "text": {"type": "string"}}), &["channelId", "text"], true, TrustLevel::Submit, 20_000));
    out.push(adv_tool("remote_status", "远程配对状态", "列出本机回环远程配对与命令能力。", json!({}), &[], false, TrustLevel::Read, 10_000));
    out.push(adv_tool("acp_status", "ACP 状态", "列出外部 Agent 与 ACP 会话。", json!({}), &[], false, TrustLevel::Read, 10_000));
    out.push(adv_tool("chat_search", "搜索聊天", "搜索会话消息历史。", json!({"q": {"type": "string"}, "sessionId": {"type": "string"}, "limit": {"type": "integer"}}), &["q"], false, TrustLevel::Read, 10_000));
    out.push(adv_tool("sandbox_adapters", "沙箱适配器", "列出沙箱/运行环境适配器能力。", json!({}), &[], false, TrustLevel::Read, 10_000));
    out.push(adv_tool("python_run", "运行 Python", "在沙箱中运行 Python 代码片段。", json!({"code": {"type": "string"}, "timeoutSeconds": {"type": "integer"}}), &["code"], true, TrustLevel::Act, 60_000));
    out.push(adv_tool("js_run", "运行 JS", "在沙箱中运行 JavaScript 代码片段。", json!({"code": {"type": "string"}, "timeoutSeconds": {"type": "integer"}}), &["code"], true, TrustLevel::Act, 60_000));
    out.push(adv_tool("background_recover", "恢复后台任务", "以相同命令重新启动已丢失的后台任务。", json!({"taskId": {"type": "string"}}), &["taskId"], true, TrustLevel::Act, 20_000));
    out
}
