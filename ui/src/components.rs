use super::*;

pub(crate) fn action_button(
    id: impl Into<ElementId>,
    label: impl Into<SharedString>,
    kind: ButtonKind,
    on_click: impl Fn(&ClickEvent, &mut Window, &mut gpui::App) + 'static,
) -> Stateful<Div> {
    let (bg, fg, border) = match kind {
        ButtonKind::Primary => (0x3a2f1c, ACCENT, 0x6b5228),
        ButtonKind::Ghost => (0x1a212d, 0xc8d1de, BORDER),
        ButtonKind::Danger => (0x2e1c1f, DANGER, 0x6b3038),
    };
    div()
        .id(id)
        .flex_none()
        .px(dp(10.))
        .py(dp(5.))
        .rounded(dp(5.))
        .bg(rgb(bg))
        .border_1()
        .border_color(rgb(border))
        .text_size(dp(12.))
        .line_height(dp(16.))
        .text_color(rgb(fg))
        .cursor_pointer()
        .hover(|style| style.opacity(0.86))
        .active(|style| style.opacity(0.7))
        .on_click(on_click)
        .child(label.into())
}

pub(crate) fn chip_label(active: bool, label: &str) -> String {
    if active {
        format!("✓ {label}")
    } else {
        label.to_string()
    }
}

pub(crate) fn toggle_chip(
    id: impl Into<ElementId>,
    label: impl Into<SharedString>,
    active: bool,
    on_click: impl Fn(&ClickEvent, &mut Window, &mut gpui::App) + 'static,
) -> Stateful<Div> {
    let label = label.into();
    let label_text = chip_label(active, &label);
    div()
        .id(id)
        .flex_none()
        .px(dp(8.))
        .py(dp(4.))
        .rounded(dp(4.))
        .border_1()
        .border_color(rgb(if active { ACCENT } else { BORDER }))
        .bg(rgb(if active { 0x3a2f1c } else { 0x171d27 }))
        .text_size(dp(11.))
        .line_height(dp(14.))
        .text_color(rgb(if active { ACCENT } else { MUTED }))
        .cursor_pointer()
        .hover(|style| style.opacity(0.86))
        .on_click(on_click)
        .child(label_text)
}

pub(crate) fn policy_chip(
    id: impl Into<ElementId>,
    label: impl Into<SharedString>,
    active: bool,
    danger: bool,
    on_click: impl Fn(&ClickEvent, &mut Window, &mut gpui::App) + 'static,
) -> Stateful<Div> {
    let label = label.into();
    let label_text = chip_label(active, &label);
    let (border, bg, fg) = if active {
        if danger {
            (0x6b3038, 0x2e1c1f, DANGER)
        } else {
            (ACCENT, 0x3a2f1c, ACCENT)
        }
    } else {
        (BORDER, 0x171d27, MUTED)
    };
    div()
        .id(id)
        .flex_none()
        .px(dp(8.))
        .py(dp(4.))
        .rounded(dp(4.))
        .border_1()
        .border_color(rgb(border))
        .bg(rgb(bg))
        .text_size(dp(11.))
        .line_height(dp(14.))
        .text_color(rgb(fg))
        .cursor_pointer()
        .hover(|style| style.opacity(0.86))
        .on_click(on_click)
        .child(label_text)
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) struct BotRoleTemplate {
    pub(crate) id: String,
    pub(crate) name: String,
    pub(crate) description: String,
    pub(crate) category: String,
    pub(crate) thinking_level: String,
    pub(crate) avatar_color: String,
    pub(crate) system_prompt: String,
    pub(crate) quick_prompts: Vec<String>,
}

pub(crate) fn parse_bot_roles(value: &Value) -> Vec<BotRoleTemplate> {
    let Some(items) = value.get("roles").and_then(Value::as_array) else {
        return Vec::new();
    };
    items
        .iter()
        .filter_map(|role| {
            let id = role
                .get("id")
                .and_then(Value::as_str)
                .unwrap_or("")
                .trim()
                .to_string();
            if id.is_empty() {
                return None;
            }
            let text = |key: &str| {
                role.get(key)
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .trim()
                    .to_string()
            };
            let name = {
                let raw = text("name");
                if raw.is_empty() {
                    id.clone()
                } else {
                    raw
                }
            };
            let quick_prompts = role
                .get("quickPrompts")
                .and_then(Value::as_array)
                .map(|items| {
                    items
                        .iter()
                        .filter_map(Value::as_str)
                        .map(str::to_string)
                        .collect()
                })
                .unwrap_or_default();
            Some(BotRoleTemplate {
                id,
                name,
                description: text("description"),
                category: text("category"),
                thinking_level: text("thinkingLevel"),
                avatar_color: text("avatarColor"),
                system_prompt: text("systemPrompt"),
                quick_prompts,
            })
        })
        .collect()
}

pub(crate) fn role_color(raw: &str) -> u32 {
    let normalized = raw.trim().to_ascii_lowercase();
    if let Some(hex) = normalized.strip_prefix('#') {
        if hex.len() == 6 {
            if let Ok(value) = u32::from_str_radix(hex, 16) {
                return value;
            }
        }
    }
    match normalized.as_str() {
        "blue" => 0x4c8dff,
        "indigo" => 0x6366f1,
        "green" => 0x4cc38a,
        "emerald" => 0x34d399,
        "lime" => 0x84cc16,
        "teal" => 0x2dd4bf,
        "sky" => 0x7dd3fc,
        "cyan" => 0x38bdf8,
        "orange" => 0xf6a14c,
        "amber" => 0xf59e0b,
        "yellow" => 0xf6d365,
        "brown" => 0xb98762,
        "red" => 0xef6b6b,
        "pink" => 0xf472b6,
        "purple" | "violet" => 0xa78bfa,
        "gray" | "grey" | "slate" => 0x8a96a8,
        _ => 0x5b8ff9,
    }
}

pub(crate) fn role_chip(
    id: impl Into<ElementId>,
    label: impl Into<SharedString>,
    color: &str,
    active: bool,
    on_click: impl Fn(&ClickEvent, &mut Window, &mut gpui::App) + 'static,
) -> Stateful<Div> {
    let label = label.into();
    div()
        .id(id)
        .flex_none()
        .flex()
        .flex_row()
        .items_center()
        .gap(dp(5.))
        .px(dp(8.))
        .py(dp(4.))
        .rounded(dp(4.))
        .border_1()
        .border_color(rgb(if active { ACCENT } else { BORDER }))
        .bg(rgb(if active { 0x3a2f1c } else { 0x171d27 }))
        .cursor_pointer()
        .hover(|style| style.opacity(0.86))
        .on_click(on_click)
        .child(
            div()
                .size(dp(7.))
                .rounded_full()
                .bg(rgb(role_color(color))),
        )
        .child(
            div()
                .text_size(dp(11.))
                .line_height(dp(14.))
                .text_color(rgb(if active { ACCENT } else { MUTED }))
                .child(chip_label(active, &label)),
        )
}

pub(crate) fn form_panel() -> Div {
    div()
        .flex()
        .flex_col()
        .gap_2()
        .w_full()
        .px_4()
        .py_2()
        .border_b_1()
        .border_color(rgb(BORDER))
}

pub(crate) fn is_computer_tool_name(name: &str) -> bool {
    matches!(
        name,
        "screenshot"
            | "screen_detect"
            | "keys"
            | "pointer"
            | "ui_tree"
            | "ui_action"
            | "open_app"
            | "open_file"
            | "list_apps"
    )
}

pub(crate) fn render_computer_steps(steps: &[Value]) -> Div {
    let mut list = div().flex().flex_col().gap_1().w_full();
    for step in steps.iter().rev().take(20) {
        let text = |key: &str| {
            step.get(key)
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string()
        };
        let tool = text("tool");
        if tool.is_empty() {
            continue;
        }
        let action = text("action");
        let app = text("app");
        let window_title = text("windowTitle");
        let status = text("status");
        let error_code = text("errorCode");
        let screenshot_path = text("screenshotPath");
        let created_at = text("createdAt");
        let duration_ms = step
            .get("durationMs")
            .and_then(Value::as_i64)
            .unwrap_or(0);
        let (status_label, color) = match status.as_str() {
            "ok" => ("完成", SUCCESS),
            "blocked" => ("已阻止", DANGER),
            "failed" => ("失败", DANGER),
            other => (other, MUTED),
        };
        let time = created_at.chars().skip(11).take(8).collect::<String>();
        let title = if action.is_empty() {
            tool.clone()
        } else {
            format!("{tool} · {action}")
        };
        let mut meta_parts = Vec::new();
        if !app.is_empty() {
            meta_parts.push(format!("应用: {app}"));
        }
        if !window_title.is_empty() {
            meta_parts.push(format!("窗口: {window_title}"));
        }
        if duration_ms > 0 {
            meta_parts.push(format!("{duration_ms} ms"));
        }
        if !time.is_empty() {
            meta_parts.push(time);
        }
        if !error_code.is_empty() {
            meta_parts.push(format!("错误: {error_code}"));
        }
        let mut card = div()
            .flex()
            .flex_col()
            .gap(dp(2.))
            .w_full()
            .px_3()
            .py_2()
            .rounded(dp(6.))
            .bg(rgb(CARD))
            .border_1()
            .border_color(rgb(BORDER))
            .child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .justify_between()
                    .gap_2()
                    .child(
                        div()
                            .flex_1()
                            .min_w(px(0.))
                            .truncate()
                            .text_xs()
                            .text_color(rgb(TEXT))
                            .child(short_text(&one_line(&title), 160)),
                    )
                    .child(
                        div()
                            .flex_none()
                            .text_xs()
                            .text_color(rgb(color))
                            .child(status_label.to_string()),
                    ),
            );
        if !meta_parts.is_empty() {
            card = card.child(
                div()
                    .text_xs()
                    .text_color(rgb(if status == "ok" { MUTED } else { DANGER }))
                    .whitespace_normal()
                    .child(short_text(&one_line(&meta_parts.join(" · ")), 220)),
            );
        }
        if !screenshot_path.is_empty() {
            card = card.child(
                div()
                    .text_xs()
                    .text_color(rgb(MUTED))
                    .whitespace_normal()
                    .child(short_text(&format!("截图: {screenshot_path}"), 180)),
            );
        }
        list = list.child(card);
    }
    list
}

pub(crate) fn agent_badge(text: impl Into<SharedString>, color: u32) -> Div {
    div()
        .flex_none()
        .px(dp(6.))
        .py(dp(1.))
        .rounded(dp(4.))
        .border_1()
        .border_color(rgb(color))
        .text_size(dp(10.))
        .line_height(dp(12.))
        .text_color(rgb(color))
        .child(text.into())
}

pub(crate) fn agent_section(title: &str, hint: &str) -> Div {
    div()
        .flex()
        .flex_col()
        .gap(dp(2.))
        .w_full()
        .child(
            div()
                .text_sm()
                .text_color(rgb(ACCENT))
                .child(title.to_string()),
        )
        .when(!hint.is_empty(), |column| {
            column.child(
                div()
                    .text_xs()
                    .text_color(rgb(MUTED))
                    .whitespace_normal()
                    .child(hint.to_string()),
            )
        })
}

pub(crate) fn field_stretch(label: &str, input: Entity<TextInput>) -> Div {
    div()
        .flex()
        .flex_col()
        .gap(dp(3.))
        .w_full()
        .child(
            div()
                .text_size(dp(11.))
                .text_color(rgb(MUTED))
                .child(label.to_string()),
        )
        .child(
            div()
                .px(dp(8.))
                .py(dp(4.))
                .rounded(dp(5.))
                .bg(rgb(INPUT_BG))
                .border_1()
                .border_color(rgb(BORDER))
                .child(input),
        )
}

pub(crate) fn choice_chips() -> Div {
    div()
        .flex()
        .flex_row()
        .flex_wrap()
        .items_center()
        .gap_1()
        .w_full()
}

pub(crate) fn choice_group(label: &str, chips: Div) -> Div {
    div()
        .flex()
        .flex_col()
        .gap(dp(3.))
        .w_full()
        .child(
            div()
                .text_size(dp(11.))
                .text_color(rgb(MUTED))
                .child(label.to_string()),
        )
        .child(chips)
}

pub(crate) fn form_actions(
    label: &str,
    hint: &str,
    on_click: impl Fn(&ClickEvent, &mut Window, &mut gpui::App) + 'static,
) -> Div {
    div()
        .flex()
        .flex_row()
        .items_center()
        .flex_wrap()
        .gap_2()
        .child(action_button(
            "hub-create",
            label,
            ButtonKind::Primary,
            on_click,
        ))
        .child(
            div()
                .text_xs()
                .text_color(rgb(MUTED))
                .child(hint.to_string()),
        )
}

pub(crate) fn dp(value: f32) -> gpui::Rems {
    gpui::rems(value / 16.0)
}

pub(crate) fn field(label: &str, input: Entity<TextInput>, width: gpui::Rems) -> Div {
    div()
        .flex()
        .flex_col()
        .gap(dp(3.))
        .w(width)
        .child(
            div()
                .text_size(dp(11.))
                .text_color(rgb(MUTED))
                .child(label.to_string()),
        )
        .child(
            div()
                .px(dp(8.))
                .py(dp(4.))
                .rounded(dp(5.))
                .bg(rgb(INPUT_BG))
                .border_1()
                .border_color(rgb(BORDER))
                .child(input),
        )
}

pub(crate) fn section(title: &str) -> Div {
    div()
        .flex()
        .flex_col()
        .gap_2()
        .w_full()
        .child(
            div()
                .text_sm()
                .text_color(rgb(ACCENT))
                .child(title.to_string()),
        )
}

pub(crate) fn banner(text: impl Into<SharedString>, color: u32) -> Div {
    div()
        .w_full()
        .px_3()
        .py_2()
        .rounded(dp(5.))
        .bg(rgb(0x151b24))
        .border_1()
        .border_color(rgb(color))
        .text_size(dp(12.))
        .line_height(dp(17.))
        .text_color(rgb(color))
        .whitespace_normal()
        .child(text.into())
}
