use crate::*;

impl Launcher {
    pub(crate) fn render_user_question_bar(&mut self, cx: &mut Context<Self>) -> Option<Div> {
        let (question, run_active) = {
            let run = self.snapshot.detail.as_ref()?.latest_run.as_ref()?;
            (run.user_question.clone()?, model::run_is_active(run))
        };
        if !run_active {
            return None;
        }
        let qid = question
            .get("id")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();
        let prompt = question
            .get("prompt")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();
        let handoff = question
            .get("handoff")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        let recommended = question
            .get("recommendedId")
            .and_then(Value::as_str)
            .unwrap_or("");
        let options = question
            .get("options")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
        let mut card = div()
            .flex()
            .flex_col()
            .gap_2()
            .flex_none()
            .px_4()
            .py_2()
            .bg(rgb(0x1c1b14))
            .border_b_1()
            .border_color(rgb(ACCENT))
            .child(
                div()
                    .text_xs()
                    .text_color(rgb(ACCENT))
                    .child(if handoff {
                        "需要人工接管电脑 · 登录 / 验证码 / 手动步骤"
                    } else {
                        "需要你的回答"
                    }),
            )
            .child(
                div()
                    .whitespace_normal()
                    .text_sm()
                    .text_color(rgb(TEXT))
                    .child(prompt),
            );
        if !options.is_empty() {
            let mut row = div().flex().flex_row().items_center().flex_wrap().gap_1();
            for option in options {
                let option_id = option
                    .get("id")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_string();
                if option_id.is_empty() {
                    continue;
                }
                let label = option
                    .get("label")
                    .and_then(Value::as_str)
                    .unwrap_or(&option_id)
                    .to_string();
                let description = option
                    .get("description")
                    .and_then(Value::as_str)
                    .filter(|value| !value.is_empty());
                let text = match description {
                    Some(description) => format!("{label} · {description}"),
                    None => label,
                };
                let id_for_click = qid.clone();
                let option_for_click = option_id.clone();
                row = row.child(action_button(
                    format!("question-option-{qid}-{option_id}"),
                    short_text(&one_line(&text), 60),
                    if option_id == recommended {
                        ButtonKind::Primary
                    } else {
                        ButtonKind::Ghost
                    },
                    cx.listener(move |this, _, _, cx| {
                        this.on_question_option(id_for_click.clone(), option_for_click.clone(), cx)
                    }),
                ));
            }
            card = card.child(row);
        }
        let mut input_row = div()
            .flex()
            .flex_row()
            .items_center()
            .gap_2()
            .w_full()
            .child(
                div()
                    .flex_1()
                    .min_w(px(0.))
                    .px(dp(8.))
                    .py(dp(4.))
                    .rounded(dp(5.))
                    .bg(rgb(INPUT_BG))
                    .border_1()
                    .border_color(rgb(BORDER))
                    .child(self.question_input.clone()),
            );
        let submit_id = qid.clone();
        input_row = input_row.child(action_button(
            "question-submit",
            if handoff { "已完成并继续" } else { "发送回答" },
            ButtonKind::Primary,
            cx.listener(move |this, _, _, cx| {
                this.on_question_submit(submit_id.clone(), handoff, cx)
            }),
        ));
        let skip_id = qid.clone();
        input_row = input_row.child(action_button(
            "question-skip",
            "跳过",
            ButtonKind::Ghost,
            cx.listener(move |this, _, _, cx| this.on_question_skip(skip_id.clone(), cx)),
        ));
        Some(card.child(input_row))
    }

    pub(crate) fn render_computer_control_bar(&mut self, cx: &mut Context<Self>) -> Option<Div> {
        let (stopped, paused, activity_state, confirmation, description, run_id, has_events) = {
            let run = self.snapshot.detail.as_ref()?.latest_run.as_ref()?;
            if !model::run_is_active(run) {
                return None;
            }
            let mut last_computer_event: Option<&model::RunEventView> = None;
            for event in &run.events {
                if event
                    .tool_name
                    .as_deref()
                    .map(is_computer_tool_name)
                    .unwrap_or(false)
                {
                    last_computer_event = Some(event);
                }
            }
            let description = if let Some(last) = last_computer_event {
                let tool = last.tool_name.as_deref().unwrap_or("电脑工具");
                let action = last
                    .args
                    .as_ref()
                    .and_then(|args| args.get("action").and_then(Value::as_str))
                    .map(|value| format!(" · {value}"))
                    .unwrap_or_default();
                let status = match last.status.as_str() {
                    "completed" | "ok" => "完成",
                    "failed" | "error" => "失败",
                    "running" | "requested" => "执行中",
                    other => other,
                };
                format!("电脑操作进行中 · {tool}{action} · {status}")
            } else {
                "电脑操作控制".to_string()
            };
            (
                run.computer_stopped,
                run.computer_paused,
                run.computer_activity_state.clone(),
                run.computer_confirmation.clone(),
                description,
                run.run_id.clone(),
                last_computer_event.is_some(),
            )
        };
        if stopped {
            if !has_events && confirmation.is_none() {
                return None;
            }
            return Some(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .justify_between()
                    .gap_2()
                    .flex_none()
                    .px_4()
                    .py_2()
                    .bg(rgb(0x241a1c))
                    .border_b_1()
                    .border_color(rgb(DANGER))
                    .child(
                        div()
                            .flex_1()
                            .min_w(px(0.))
                            .truncate()
                            .text_xs()
                            .text_color(rgb(DANGER))
                            .child("已停止本任务的电脑操作（后续电脑工具调用将被拒绝）"),
                    ),
            );
        }
        let has_control_state = paused || confirmation.is_some() || activity_state.is_some();
        if !has_events && !has_control_state {
            return None;
        }
        if let Some(confirmation) = confirmation {
            let conf_id = confirmation
                .get("id")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string();
            let tool = confirmation
                .get("tool")
                .and_then(Value::as_str)
                .unwrap_or("电脑工具");
            let action = confirmation
                .get("action")
                .and_then(Value::as_str)
                .map(|value| format!(" · {value}"))
                .unwrap_or_default();
            let app_value = confirmation
                .get("app")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|value| !value.is_empty());
            let app = app_value
                .map(|value| format!(" · 应用 {value}"))
                .unwrap_or_default();
            let window = confirmation
                .get("windowTitle")
                .and_then(Value::as_str)
                .filter(|value| !value.is_empty())
                .map(|value| format!(" · 窗口 {value}"))
                .unwrap_or_default();
            let info = format!(
                "等待前台确认 · {tool}{action}{app}{window}（继续前需要将目标窗口带到前台或注入前台输入）"
            );
            let mut buttons = div().flex().flex_row().items_center().flex_wrap().gap_1();
            let mut decisions: Vec<(&str, &'static str, ButtonKind)> = vec![
                ("允许本次", "allow", ButtonKind::Primary),
                ("本次运行允许", "allow_run", ButtonKind::Ghost),
            ];
            if app_value.is_some() {
                decisions.push(("本应用免确认", "allow_app", ButtonKind::Ghost));
            }
            decisions.push(("跳过", "skip", ButtonKind::Ghost));
            for (label, decision, kind) in decisions {
                let id = conf_id.clone();
                buttons = buttons.child(action_button(
                    format!("computer-confirm-{decision}"),
                    label,
                    kind,
                    cx.listener(move |this, _, _, cx| {
                        this.on_computer_confirmation(id.clone(), decision, cx)
                    }),
                ));
            }
            let pause_run_id = run_id.clone();
            buttons = buttons.child(action_button(
                if paused {
                    "computer-resume-pending"
                } else {
                    "computer-pause-pending"
                },
                if paused { "继续" } else { "暂停" },
                ButtonKind::Ghost,
                cx.listener(move |this, _, _, cx| {
                    if paused {
                        this.on_computer_resume(pause_run_id.clone(), cx)
                    } else {
                        this.on_computer_pause(pause_run_id.clone(), cx)
                    }
                }),
            ));
            let stop_run_id = run_id.clone();
            buttons = buttons.child(action_button(
                "computer-stop-pending",
                "停止电脑操作",
                ButtonKind::Danger,
                cx.listener(move |this, _, _, cx| {
                    this.on_computer_stop(stop_run_id.clone(), cx)
                }),
            ));
            buttons = buttons.child(action_button(
                "computer-emergency-stop-pending",
                "急停全部",
                ButtonKind::Danger,
                cx.listener(|this, _, _, cx| this.on_computer_emergency_stop(cx)),
            ));
            return Some(
                div()
                    .flex()
                    .flex_col()
                    .gap_2()
                    .flex_none()
                    .px_4()
                    .py_2()
                    .bg(rgb(0x241a1c))
                    .border_b_1()
                    .border_color(rgb(DANGER))
                    .child(
                        div()
                            .w_full()
                            .whitespace_normal()
                            .text_xs()
                            .text_color(rgb(DANGER))
                            .child(info),
                    )
                    .child(buttons),
            );
        }
        if let Some(activity) = activity_state.as_deref() {
            if !paused {
                let locked = activity == "locked";
                let text = if locked {
                    "屏幕已锁定，等待解锁后继续电脑操作"
                } else {
                    "检测到用户正在操作电脑，自动等待空闲后继续"
                };
                let stop_id = run_id.clone();
                let mut buttons = div().flex().flex_row().items_center().flex_wrap().gap_1();
                buttons = buttons.child(action_button(
                    "computer-stop-activity",
                    "停止电脑操作",
                    ButtonKind::Danger,
                    cx.listener(move |this, _, _, cx| {
                        this.on_computer_stop(stop_id.clone(), cx)
                    }),
                ));
                buttons = buttons.child(action_button(
                    "computer-emergency-stop-activity",
                    "急停全部",
                    ButtonKind::Danger,
                    cx.listener(|this, _, _, cx| this.on_computer_emergency_stop(cx)),
                ));
                return Some(
                    div()
                        .flex()
                        .flex_row()
                        .items_center()
                        .justify_between()
                        .gap_2()
                        .flex_none()
                        .px_4()
                        .py_2()
                        .bg(rgb(if locked { 0x241a1c } else { 0x1c1b14 }))
                        .border_b_1()
                        .border_color(rgb(if locked { DANGER } else { ACCENT }))
                        .child(
                            div()
                                .flex_1()
                                .min_w(px(0.))
                                .truncate()
                                .text_xs()
                                .text_color(rgb(if locked { DANGER } else { ACCENT }))
                                .child(text),
                        )
                        .child(buttons),
                );
            }
        }
        let mut buttons = div().flex().flex_row().items_center().flex_wrap().gap_1();
        if paused {
            let resume_id = run_id.clone();
            buttons = buttons.child(action_button(
                "computer-resume-run",
                "继续电脑操作",
                ButtonKind::Primary,
                cx.listener(move |this, _, _, cx| {
                    this.on_computer_resume(resume_id.clone(), cx)
                }),
            ));
        } else {
            let pause_id = run_id.clone();
            buttons = buttons.child(action_button(
                "computer-pause-run",
                "暂停",
                ButtonKind::Ghost,
                cx.listener(move |this, _, _, cx| {
                    this.on_computer_pause(pause_id.clone(), cx)
                }),
            ));
        }
        let stop_id = run_id.clone();
        buttons = buttons.child(action_button(
            "computer-stop-run",
            "停止电脑操作",
            ButtonKind::Danger,
            cx.listener(move |this, _, _, cx| this.on_computer_stop(stop_id.clone(), cx)),
        ));
        buttons = buttons.child(action_button(
            "computer-emergency-stop-run",
            "急停全部",
            ButtonKind::Danger,
            cx.listener(|this, _, _, cx| this.on_computer_emergency_stop(cx)),
        ));
        let description = if paused {
            "电脑操作已暂停（后续调用等待继续）".to_string()
        } else {
            description
        };
        Some(
            div()
                .flex()
                .flex_row()
                .items_center()
                .justify_between()
                .gap_2()
                .flex_none()
                .px_4()
                .py_2()
                .bg(rgb(if paused { 0x241a1c } else { 0x1c1b14 }))
                .border_b_1()
                .border_color(rgb(if paused { DANGER } else { ACCENT }))
                .child(
                    div()
                        .flex_1()
                        .min_w(px(0.))
                        .truncate()
                        .text_xs()
                        .text_color(rgb(if paused { DANGER } else { ACCENT }))
                        .child(description),
                )
                .child(buttons),
        )
    }
}
