//! Built-in tool definitions and JSON input schemas.

use super::*;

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
            "pty": {"type": "boolean", "description": "可选：通过伪终端运行（Linux/macOS 使用 script，Windows 使用 winpty 或 BOT_LAUNCHER_PTY_WRAPPER）"}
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
            "combo": {"type": "array", "items": {"type": "string"}, "description": "BotLauncher 风格组合键数组，如 [\"ctrl\",\"l\"] 或 [\"ctrl\",\"shift\",\"t\"]（最多 5 个）"},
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
            "pty": {"type": "boolean", "description": "可选：通过伪终端运行（Linux/macOS 使用 script，Windows 使用 winpty 或 BOT_LAUNCHER_PTY_WRAPPER）"}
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
                            "engine": {"type": "string", "description": "引擎名，如 pi / omp / mcode"},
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
                            "quickHeight": {"type": "integer", "description": "临时窗口高度 240–1600"},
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
        tool("screen_detect", "桌面视觉检测", "截取当前桌面/窗口/区域并调用本地视觉检测器（BOT_LAUNCHER_VISION_DETECTOR_CMD，可接 YOLO/RF-DETR/OmniParser 适配器），返回纯文本结构化检测项（id/label/confidence/box/center/text/clickable）及 screenshotId；center 为截图像素坐标，可直接传 pointer(screenshotId+center.x/y) 点击。未配置检测器返回 VISION_NOT_CONFIGURED。", screen_detect_input, true, TrustLevel::Act, 40_000),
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
        tool("image_generation", "生成图片", "调用已配置的图片生成端点（BOT_LAUNCHER_IMAGE_ENDPOINT）并保存到工作目录。", image_generation_input, true, TrustLevel::Act, 120_000),
        tool("video_generation", "生成视频", "调用已配置的视频生成端点（BOT_LAUNCHER_VIDEO_ENDPOINT）并保存到工作目录。", video_generation_input, true, TrustLevel::Act, 120_000),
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
