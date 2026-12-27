use super::*;

fn tool_event_color(status: &str) -> u32 {
    match status {
        "completed" => SUCCESS,
        "failed" | "denied" => DANGER,
        "approval_required" | "suspended" | "running" | "requested" => ACCENT,
        _ => MUTED,
    }
}

impl Launcher {
    pub(crate) fn toggle_tool_detail(&mut self, key: String, cx: &mut Context<Self>) {
        if !self.tool_expanded.remove(&key) {
            self.tool_expanded.insert(key);
        }
        cx.notify();
    }
}

fn tool_detail_section(id: String, title: &str, text: &str) -> Div {
    div()
        .flex()
        .flex_col()
        .gap_1()
        .w_full()
        .child(
            div()
                .text_size(dp(10.))
                .text_color(rgb(MUTED))
                .child(title.to_string()),
        )
        .child(
            div()
                .w_full()
                .px_2()
                .py_2()
                .rounded(dp(4.))
                .bg(rgb(0x0d1219))
                .border_1()
                .border_color(rgb(BORDER))
                .child(
                    div()
                        .font_family(FONT_MONO)
                        .text_size(dp(11.))
                        .line_height(dp(16.))
                        .whitespace_normal()
                        .text_color(rgb(0xc8d1de))
                        .child(selectable_text(id, text.to_string())),
                ),
        )
}

fn pretty_json(value: &Value) -> String {
    serde_json::to_string_pretty(value).unwrap_or_else(|_| value.to_string())
}

fn tool_detail_panel(event: &model::RunEventView, key: &str) -> Div {
    let mut panel = div()
        .flex()
        .flex_col()
        .gap_2()
        .w_full()
        .px_3()
        .py_2()
        .rounded(dp(6.))
        .bg(rgb(0x10161f))
        .border_1()
        .border_color(rgb(BORDER));
    let mut has_detail = false;
    if let Some(args) = event.args.as_ref().filter(|value| !value.is_null()) {
        has_detail = true;
        if let Some(command) = args.get("command").and_then(Value::as_str) {
            panel = panel.child(tool_detail_section(
                format!("{key}:command"),
                "执行命令",
                command,
            ));
        }
        panel = panel.child(tool_detail_section(
            format!("{key}:args"),
            if args.get("command").is_some() {
                "完整参数"
            } else {
                "调用参数"
            },
            &pretty_json(args),
        ));
    }
    if let Some(result) = event.result.as_ref().filter(|value| !value.is_null()) {
        has_detail = true;
        let text = if let Some(obj) = result.as_object() {
            let stdout = obj.get("stdout").and_then(Value::as_str).unwrap_or("");
            let stderr = obj.get("stderr").and_then(Value::as_str).unwrap_or("");
            if !stdout.is_empty() || !stderr.is_empty() || obj.contains_key("exitCode") {
                let mut out = String::new();
                if !stdout.is_empty() {
                    out.push_str(stdout);
                    if !out.ends_with('\n') {
                        out.push('\n');
                    }
                }
                if !stderr.is_empty() {
                    if !out.is_empty() {
                        out.push_str("\n[stderr]\n");
                    }
                    out.push_str(stderr);
                    if !out.ends_with('\n') {
                        out.push('\n');
                    }
                }
                if let Some(code) = obj.get("exitCode") {
                    out.push_str(&format!("[exitCode] {code}"));
                }
                if obj.get("timedOut").and_then(Value::as_bool) == Some(true) {
                    out.push_str(" [timedOut]");
                }
                out
            } else {
                pretty_json(result)
            }
        } else {
            pretty_json(result)
        };
        panel = panel.child(tool_detail_section(
            format!("{key}:result"),
            "执行结果",
            &text,
        ));
    }
    if let Some(error) = event.error.as_ref().filter(|value| !value.is_null()) {
        has_detail = true;
        panel = panel.child(tool_detail_section(
            format!("{key}:error"),
            "错误",
            &pretty_json(error),
        ));
    }
    if !has_detail {
        panel = panel.child(
            div()
                .text_size(dp(11.))
                .text_color(rgb(MUTED))
                .child("该工具调用没有返回详情"),
        );
    }
    panel
}

fn attach_double_click_detail(
    element: Div,
    event: &model::RunEventView,
    key: String,
    expanded: bool,
    cx: &mut Context<Launcher>,
) -> Div {
    let click_key = key.clone();
    let row = element
        .id(format!("tool-row-{key}"))
        .cursor_pointer()
        .on_click(cx.listener(move |this, click: &ClickEvent, _, cx| {
            if click.click_count() >= 2 {
                this.toggle_tool_detail(click_key.clone(), cx);
            }
        }));
    if expanded {
        div()
            .flex()
            .flex_col()
            .gap_1()
            .w_full()
            .child(row)
            .child(tool_detail_panel(event, &key))
    } else {
        div().w_full().child(row)
    }
}

pub(crate) fn tool_call_block(
    event: &model::RunEventView,
    key: String,
    expanded: bool,
    cx: &mut Context<Launcher>,
) -> Div {
    let color = tool_event_color(&event.status);
    let status = model::run_event_status_label(&event.status);
    let title = format!(
        "工具调用 · {}",
        event.tool_name.as_deref().unwrap_or("未知工具")
    );
    let mut block = div()
        .flex()
        .flex_col()
        .gap(dp(4.))
        .w_full()
        .px_3()
        .py_2()
        .rounded(dp(8.))
        .bg(rgb(0x121821))
        .border_1()
        .border_color(rgb(BORDER))
        .child(
            div()
                .flex()
                .flex_row()
                .items_center()
                .gap_2()
                .w_full()
                .child(div().flex_none().size(dp(7.)).rounded_full().bg(rgb(color)))
                .child(
                    div()
                        .flex_1()
                        .min_w(px(0.))
                        .truncate()
                        .text_xs()
                        .text_color(rgb(TEXT))
                        .child(title),
                )
                .child(
                    div()
                        .flex_none()
                        .text_xs()
                        .text_color(rgb(color))
                        .child(status),
                )
                .child(
                    div()
                        .flex_none()
                        .text_xs()
                        .text_color(rgb(MUTED))
                        .child(if expanded { "▾" } else { "▸" }),
                ),
        );
    if let Some(args) = event.args.as_ref() {
        let preview = if let Some(command) = args.get("command").and_then(Value::as_str) {
            format!("命令: {}", short_text(&one_line(command), 220))
        } else {
            format!("参数: {}", trace_value_preview(args))
        };
        block = block.child(
            div()
                .whitespace_normal()
                .text_xs()
                .text_color(rgb(0xb8c4d6))
                .child(preview),
        );
    }
    if let Some(result) = event.result.as_ref() {
        block = block.child(
            div()
                .whitespace_normal()
                .text_xs()
                .text_color(rgb(0xa9c9b8))
                .child(format!("结果: {}", trace_value_preview(result))),
        );
    }
    if let Some(error) = event.error.as_ref() {
        block = block.child(
            div()
                .whitespace_normal()
                .text_xs()
                .text_color(rgb(DANGER))
                .child(format!(
                    "错误: {}",
                    short_text(&model::error_text(error), 220)
                )),
        );
    }
    attach_double_click_detail(block, event, key, expanded, cx)
}

pub(crate) fn compact_tool_detail(event: &model::RunEventView) -> (String, bool) {
    if let Some(error) = event.error.as_ref() {
        return (
            format!(
                "错误: {}",
                short_text(&one_line(&model::error_text(error)), 96)
            ),
            true,
        );
    }
    if let Some(command) = event
        .args
        .as_ref()
        .and_then(|args| args.get("command"))
        .and_then(Value::as_str)
    {
        return (short_text(&one_line(command), 96), false);
    }
    if let Some(result) = event.result.as_ref().filter(|value| !value.is_null()) {
        return (
            short_text(&one_line(&trace_value_preview(result)), 96),
            false,
        );
    }
    if let Some(args) = event.args.as_ref().filter(|value| !value.is_null()) {
        return (short_text(&one_line(&trace_value_preview(args)), 96), false);
    }
    (String::new(), false)
}

pub(crate) fn compact_tool_call_block(
    event: &model::RunEventView,
    key: String,
    expanded: bool,
    cx: &mut Context<Launcher>,
) -> Div {
    let color = tool_event_color(&event.status);
    let status = model::run_event_status_label(&event.status);
    let tool = event.tool_name.as_deref().unwrap_or("未知工具");
    let (detail, is_error) = compact_tool_detail(event);
    let mut row = div()
        .flex()
        .flex_row()
        .items_center()
        .gap(dp(6.))
        .w_full()
        .min_w(px(0.))
        .px_2()
        .py(dp(3.))
        .rounded(dp(5.))
        .bg(rgb(0x121821))
        .border_1()
        .border_color(rgb(if is_error { DANGER } else { BORDER }))
        .child(div().flex_none().size(dp(6.)).rounded_full().bg(rgb(color)))
        .child(
            div()
                .flex_none()
                .max_w(relative(0.38))
                .truncate()
                .text_size(dp(11.))
                .text_color(rgb(TEXT))
                .child(tool.to_string()),
        )
        .child(
            div()
                .flex_none()
                .px(dp(4.))
                .py(dp(1.))
                .rounded(dp(3.))
                .bg(rgb(0x1b2431))
                .text_size(dp(10.))
                .text_color(rgb(color))
                .child(status),
        );
    if !detail.is_empty() {
        row = row.child(
            div()
                .flex_1()
                .min_w(px(0.))
                .truncate()
                .text_size(dp(10.))
                .text_color(rgb(if is_error { DANGER } else { MUTED }))
                .child(detail),
        );
    }
    row = row.child(
        div()
            .flex_none()
            .text_size(dp(10.))
            .text_color(rgb(MUTED))
            .child(if expanded { "▾" } else { "▸" }),
    );
    attach_double_click_detail(row, event, key, expanded, cx)
}

pub(crate) fn quick_status(snapshot: &Snapshot) -> (u32, String) {
    if !snapshot.online {
        return (DANGER, "守护进程离线".to_string());
    }
    if !snapshot.pending_approvals.is_empty() {
        return (ACCENT, "快捷对话 · 待审批".to_string());
    }
    if let Some(run) = snapshot
        .detail
        .as_ref()
        .and_then(|detail| detail.latest_run.as_ref())
        .filter(|run| model::run_is_active(run))
    {
        if run.cancel_requested {
            return (MUTED, "快捷对话 · 取消中".to_string());
        }
        if run.computer_paused {
            return (ACCENT, "快捷对话 · 电脑已暂停".to_string());
        }
        if run.user_question.is_some() {
            return (ACCENT, "快捷对话 · 待回答".to_string());
        }
        if run.computer_confirmation.is_some() {
            return (ACCENT, "快捷对话 · 前台确认".to_string());
        }
        if let Some(tool) = run.events.iter().rev().find_map(|event| {
            matches!(
                event.status.as_str(),
                "running" | "requested" | "approval_required" | "suspended"
            )
            .then(|| event.tool_name.as_deref())
            .flatten()
        }) {
            return (ACCENT, format!("快捷对话 · 执行 {tool}"));
        }
        if !run.provisional_text.trim().is_empty() || !run.thinking_text.trim().is_empty() {
            return (ACCENT, "快捷对话 · 生成中".to_string());
        }
        return (ACCENT, "快捷对话 · 运行中".to_string());
    }
    (SUCCESS, "快捷对话".to_string())
}

pub(crate) fn task_status_label(status: &str) -> &'static str {
    match status {
        "pending" => "等待",
        "running" | "dispatched" => "运行中",
        "completed" => "已完成",
        "failed" => "失败",
        "cancelled" => "已取消",
        "paused" => "已暂停",
        "draft" => "草稿",
        _ => "处理中",
    }
}

pub(crate) fn task_status_color(status: &str) -> u32 {
    match status {
        "completed" => SUCCESS,
        "failed" => DANGER,
        "cancelled" => MUTED,
        "running" | "dispatched" | "pending" | "paused" => ACCENT,
        _ => MUTED,
    }
}

pub(crate) fn answer_bubble(key: String, text: String, streaming: bool) -> Div {
    let rendered = if streaming {
        format!("{text}▍")
    } else {
        text
    };
    div()
        .w_full()
        .px_3()
        .py_2()
        .rounded(dp(8.))
        .bg(rgb(ASSISTANT_BUBBLE))
        .border_1()
        .border_color(rgb(BORDER))
        .child(
            div()
                .whitespace_normal()
                .text_size(dp(13.))
                .line_height(dp(19.))
                .text_color(rgb(TEXT))
                .child(selectable_text(key, rendered)),
        )
}

/// Primary answer text from a structured JSON output value.
pub(crate) fn value_primary_text(value: &Value) -> Option<String> {
    match value {
        Value::String(text) if !text.trim().is_empty() => Some(text.clone()),
        Value::Object(map) => {
            for key in ["text", "summary"] {
                if let Some(text) = map
                    .get(key)
                    .and_then(Value::as_str)
                    .filter(|text| !text.trim().is_empty())
                {
                    return Some(text.to_string());
                }
            }
            None
        }
        _ => None,
    }
}

/// Extract human-readable answer text from streamed model output. Real pi
/// streams JSON (`{"text":"..."}`) because the step has an output schema, so
/// complete or partial JSON must be decoded before it reaches the bubble.
pub(crate) fn streaming_text(raw: &str) -> Option<String> {
    let trimmed = raw.trim_start();
    if trimmed.is_empty() {
        return None;
    }
    if let Ok(value) = serde_json::from_str::<Value>(trimmed) {
        return value_primary_text(&value);
    }
    if trimmed.starts_with('{') {
        return ["text", "summary"]
            .iter()
            .find_map(|key| find_json_string_field(trimmed, key));
    }
    if trimmed.starts_with('[') {
        return None;
    }
    Some(trimmed.to_string())
}

pub(crate) fn find_json_string_field(source: &str, key: &str) -> Option<String> {
    let needle = format!("\"{key}\"");
    let mut offset = 0;
    while let Some(relative) = source[offset..].find(&needle) {
        let after_key = offset + relative + needle.len();
        let rest = source[after_key..].trim_start();
        if let Some(rest) = rest.strip_prefix(':') {
            let rest = rest.trim_start();
            if rest.starts_with('"') {
                return parse_partial_json_string(rest);
            }
        }
        offset = after_key;
    }
    None
}

pub(crate) fn parse_partial_json_string(source: &str) -> Option<String> {
    let mut chars = source.strip_prefix('"')?.chars();
    let mut out = String::new();
    while let Some(ch) = chars.next() {
        match ch {
            '"' => return Some(out),
            '\\' => {
                let Some(escape) = chars.next() else {
                    return Some(out);
                };
                match escape {
                    '"' => out.push('"'),
                    '\\' => out.push('\\'),
                    '/' => out.push('/'),
                    'n' => out.push('\n'),
                    'r' => out.push('\r'),
                    't' => out.push('\t'),
                    'b' => out.push('\u{0008}'),
                    'f' => out.push('\u{000c}'),
                    'u' => {
                        let mut hex = String::new();
                        for _ in 0..4 {
                            let Some(next) = chars.next() else {
                                return Some(out);
                            };
                            hex.push(next);
                        }
                        if let Ok(code) = u32::from_str_radix(&hex, 16) {
                            if let Some(decoded) = char::from_u32(code) {
                                out.push(decoded);
                            }
                        }
                    }
                    other => {
                        out.push('\\');
                        out.push(other);
                    }
                }
            }
            '\n' | '\r' => return Some(out),
            other => out.push(other),
        }
    }
    Some(out)
}

/// Extra fields beyond the normal chat answer (`text` / `summary`). These are
/// rendered as readable key/value rows instead of a raw JSON dump.
pub(crate) fn structured_extra(output: &Value) -> Option<Value> {
    match output {
        Value::Object(map) => {
            let rest: serde_json::Map<String, Value> = map
                .iter()
                .filter(|(key, _)| !matches!(key.as_str(), "text" | "summary"))
                .map(|(key, value)| (key.clone(), value.clone()))
                .collect();
            if rest.is_empty() {
                None
            } else {
                Some(Value::Object(rest))
            }
        }
        Value::String(_) | Value::Null => None,
        other => Some(other.clone()),
    }
}

pub(crate) fn structured_key_label(key: &str) -> &str {
    match key {
        "inputTokens" => "输入 tokens",
        "outputTokens" => "输出 tokens",
        "totalTokens" => "总计 tokens",
        "cachedTokens" | "cachedInputTokens" => "缓存 tokens",
        "cost" => "费用",
        "toolResult" => "工具结果",
        "details" => "详情",
        other => other,
    }
}

pub(crate) fn value_display_text(value: &Value) -> String {
    match value {
        Value::String(text) => text.clone(),
        Value::Null => "无".to_string(),
        Value::Bool(flag) => yes_no(*flag).to_string(),
        Value::Number(number) => number.to_string(),
        Value::Object(map) => map
            .iter()
            .map(|(key, value)| {
                format!(
                    "{}: {}",
                    structured_key_label(key),
                    value_display_text(value)
                )
            })
            .collect::<Vec<_>>()
            .join(" · "),
        Value::Array(items) => items
            .iter()
            .map(value_display_text)
            .collect::<Vec<_>>()
            .join("、"),
    }
}

pub(crate) fn structured_block(title: &str, value: &Value) -> Div {
    let mut body = div()
        .flex()
        .flex_col()
        .gap(dp(5.))
        .w_full()
        .px_3()
        .py_2()
        .rounded(dp(6.))
        .bg(rgb(0x0d1219))
        .border_1()
        .border_color(rgb(BORDER));
    if let Value::Object(map) = value {
        for (key, item) in map {
            body = body.child(
                div()
                    .flex()
                    .flex_col()
                    .gap(dp(1.))
                    .child(
                        div()
                            .text_size(dp(10.))
                            .text_color(rgb(MUTED))
                            .child(structured_key_label(key).to_string()),
                    )
                    .child(
                        div()
                            .whitespace_normal()
                            .text_size(dp(12.))
                            .line_height(dp(17.))
                            .text_color(rgb(0xc8d1de))
                            .child(value_display_text(item)),
                    ),
            );
        }
    } else {
        body = body.child(
            div()
                .whitespace_normal()
                .text_size(dp(12.))
                .line_height(dp(17.))
                .text_color(rgb(0xc8d1de))
                .child(value_display_text(value)),
        );
    }
    div()
        .flex()
        .flex_col()
        .gap(dp(3.))
        .w_full()
        .child(
            div()
                .text_size(dp(11.))
                .text_color(rgb(MUTED))
                .child(title.to_string()),
        )
        .child(body)
}

pub(crate) fn usage_has_content(usage: &Value) -> bool {
    match usage {
        Value::Null => false,
        Value::String(text) => !text.trim().is_empty(),
        Value::Object(map) => !map.is_empty(),
        Value::Array(items) => !items.is_empty(),
        _ => true,
    }
}

pub(crate) fn usage_block(usage: &Value) -> Div {
    structured_block("用量", usage)
}

pub(crate) fn json_block(id: &str, title: &str, value: &Value) -> Div {
    let pretty = serde_json::to_string_pretty(value).unwrap_or_else(|_| value.to_string());
    div()
        .flex()
        .flex_col()
        .gap_1()
        .w_full()
        .child(
            div()
                .text_size(dp(11.))
                .text_color(rgb(MUTED))
                .child(title.to_string()),
        )
        .child(
            div()
                .w_full()
                .px_2()
                .py_2()
                .rounded(dp(4.))
                .bg(rgb(0x0d1219))
                .border_1()
                .border_color(rgb(BORDER))
                .child(
                    div()
                        .font_family(FONT_MONO)
                        .text_size(dp(11.))
                        .line_height(dp(16.))
                        .whitespace_normal()
                        .text_color(rgb(0xc8d1de))
                        .child(selectable_text(id, pretty)),
                ),
        )
}

pub(crate) fn trace_value_preview(value: &Value) -> String {
    let text = if let Some(text) = value.get("text").and_then(Value::as_str) {
        text.to_string()
    } else {
        serde_json::to_string(value).unwrap_or_else(|_| value.to_string())
    };
    short_text(&text, 220)
}

pub(crate) fn short_text(text: &str, max_chars: usize) -> String {
    let mut result = String::new();
    for (index, ch) in text.chars().enumerate() {
        if index >= max_chars {
            result.push('…');
            break;
        }
        result.push(ch);
    }
    result
}

pub(crate) fn yes_no(value: bool) -> &'static str {
    if value {
        "是"
    } else {
        "否"
    }
}

pub(crate) fn run_phase_label(run: &model::RunView) -> &'static str {
    if run.cancel_requested {
        return "取消中";
    }
    match run.phase.as_str() {
        "dispatching" => "提交中",
        "model" => "模型生成中",
        "tool" => "执行工具",
        "waiting_approval" => "等待审批",
        "waiting_user" => "等待回答",
        "running" => "运行中",
        "suspended" => "已暂停",
        "completed" => "已完成",
        "failed" => "失败",
        "cancelled" => "已取消",
        _ => "运行中",
    }
}

pub(crate) fn last_activity_label(kind: Option<&str>) -> String {
    let Some(kind) = kind else {
        return "等待活动".into();
    };
    if let Some(tool) = kind.strip_prefix("tool:") {
        return format!("工具 {tool}");
    }
    match kind {
        "turn" | "model_chunk" => "模型输出".into(),
        "step_completed" => "步骤完成".into(),
        "tool_call" => "工具调用".into(),
        "tool_result" => "工具返回".into(),
        "model_request" => "模型请求".into(),
        "model_response" => "模型响应".into(),
        "model_end" => "模型结束".into(),
        "model_first_byte_timeout" => "模型首包超时".into(),
        "waiting_approval" => "等待审批".into(),
        "waiting_user" => "等待回答".into(),
        "extended" => "已延长预算".into(),
        "recovered" => "已恢复".into(),
        "queued" => "已提交".into(),
        other => other.to_string(),
    }
}

pub(crate) fn format_seconds(total: i64) -> String {
    let total = total.max(0);
    let hours = total / 3600;
    let minutes = (total % 3600) / 60;
    let seconds = total % 60;
    if hours > 0 {
        format!("{hours}:{minutes:02}:{seconds:02}")
    } else {
        format!("{minutes:02}:{seconds:02}")
    }
}

pub(crate) fn activity_clock(iso: Option<&str>) -> Option<String> {
    let bytes = iso?.as_bytes();
    if bytes.len() < 16 || bytes[10] != b'T' {
        return None;
    }
    let hh: u32 = iso?[11..13].parse().ok()?;
    let mm: u32 = iso?[14..16].parse().ok()?;
    let local = (hh * 60 + mm + 8 * 60) % (24 * 60);
    Some(format!("{:02}:{:02}", local / 60, local % 60))
}

impl Launcher {
    pub(crate) fn render_run_progress(
        &self,
        run: &model::RunView,
        compact: bool,
        cx: &mut Context<Self>,
    ) -> Option<Div> {
        if !model::run_is_active(run) {
            return None;
        }
        let phase = run_phase_label(run);
        let used = format_seconds(run.budget_used_ms / 1000);
        let remaining = if run.budget_seconds > 0 {
            format_seconds(run.budget_remaining_seconds)
        } else {
            "不限".into()
        };
        let activity = last_activity_label(run.last_activity_kind.as_deref());
        let clock = activity_clock(run.last_activity_at.as_deref());
        let summary = if compact {
            format!(
                "{phase} · 剩余 {remaining} · {activity}{}",
                clock.map(|value| format!(" {value}")).unwrap_or_default()
            )
        } else {
            format!(
                "{phase} · 已用 {used} · 剩余 {remaining} · 最近活动 {activity}{}",
                clock.map(|value| format!(" {value}")).unwrap_or_default()
            )
        };
        let mut row = div()
            .flex()
            .flex_row()
            .items_center()
            .gap_2()
            .w_full()
            .flex_none()
            .px_3()
            .py_1()
            .bg(rgb(0x0d1117))
            .border_b_1()
            .border_color(rgb(BORDER))
            .child(div().flex_none().size(dp(6.)).rounded_full().bg(rgb(ACCENT)))
            .child(
                div()
                    .flex_1()
                    .min_w(px(0.))
                    .truncate()
                    .text_xs()
                    .text_color(rgb(MUTED))
                    .child(summary),
            );
        if run.budget_seconds > 0 && !run.cancel_requested {
            let run_id = run.run_id.clone();
            row = row.child(action_button(
                format!("extend-run-{}", run.run_id),
                if compact { "+10分" } else { "延长 +10 分钟" },
                ButtonKind::Ghost,
                cx.listener(move |this, _, _, cx| {
                    this.on_extend_run(run_id.clone(), 600, cx);
                }),
            ));
        }
        Some(row)
    }
}
