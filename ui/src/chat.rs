use super::*;

impl Launcher {
    pub(crate) fn render_tasks(&mut self, cx: &mut Context<Self>) -> Div {
        let mut view = div()
            .flex()
            .flex_col()
            .flex_1()
            .min_w(px(0.))
            .min_h(px(0.))
            .bg(rgb(BG));
        if let Some(error) = self.action_error.clone() {
            view = view.child(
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
                            .whitespace_normal()
                            .text_xs()
                            .text_color(rgb(DANGER))
                            .child(error),
                    )
                    .child(action_button(
                        "dismiss-error",
                        "知道了",
                        ButtonKind::Ghost,
                        cx.listener(Self::dismiss_error),
                    )),
            );
        }
        if !self.snapshot.pending_approvals.is_empty() {
            view = view.child(self.render_approvals(cx));
        }
        view = view.child(self.render_session_header(cx));
        let mut content = div()
            .id("tasks-scroll")
            .flex()
            .flex_col()
            .gap_3()
            .flex_1()
            .min_h(px(0.))
            .w_full()
            .overflow_y_scroll()
            .px_4()
            .py_4();
        if let Some(detail) = self.snapshot.detail.as_ref() {
            let mut has_any = false;
            if !detail.tasks.is_empty() {
                has_any = true;
                content = content.child(section(&format!("子任务 · {}", detail.tasks.len())));
                for task in &detail.tasks {
                    let id = task.get("id").and_then(Value::as_str).unwrap_or("").to_string();
                    let title = task
                        .get("title")
                        .and_then(Value::as_str)
                        .unwrap_or("子任务")
                        .to_string();
                    let instruction = task
                        .get("instruction")
                        .and_then(Value::as_str)
                        .unwrap_or("")
                        .to_string();
                    let status = task
                        .get("status")
                        .and_then(Value::as_str)
                        .unwrap_or("")
                        .to_string();
                    let assignee = task
                        .get("assigneeBotId")
                        .and_then(Value::as_str)
                        .unwrap_or("")
                        .to_string();
                    let task_session = task
                        .get("sessionId")
                        .and_then(Value::as_str)
                        .unwrap_or("")
                        .to_string();
                    let result = task
                        .get("result")
                        .and_then(Value::as_str)
                        .unwrap_or("")
                        .to_string();
                    let error = task
                        .get("error")
                        .and_then(Value::as_str)
                        .unwrap_or("")
                        .to_string();
                    let created = task
                        .get("createdAt")
                        .and_then(Value::as_str)
                        .unwrap_or("")
                        .to_string();
                    let color = task_status_color(&status);
                    let active = matches!(status.as_str(), "pending" | "running" | "dispatched");
                    let mut card = div()
                        .flex()
                        .flex_col()
                        .gap(dp(5.))
                        .w_full()
                        .p_3()
                        .rounded(dp(8.))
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
                                .w_full()
                                .child(
                                    div()
                                        .flex()
                                        .flex_row()
                                        .items_center()
                                        .gap_2()
                                        .flex_1()
                                        .min_w(px(0.))
                                        .child(
                                            div()
                                                .flex_none()
                                                .size(dp(8.))
                                                .rounded(dp(4.))
                                                .bg(rgb(color)),
                                        )
                                        .child(
                                            div()
                                                .flex_1()
                                                .min_w(px(0.))
                                                .truncate()
                                                .text_sm()
                                                .text_color(rgb(TEXT))
                                                .child(title),
                                        ),
                                )
                                .child(
                                    div()
                                        .flex_none()
                                        .text_xs()
                                        .text_color(rgb(color))
                                        .child(task_status_label(&status)),
                                ),
                        );
                    let meta = if assignee.is_empty() {
                        format!("创建: {}", short_text(&created, 19))
                    } else {
                        format!(
                            "执行 Bot: {} · 创建: {}",
                            assignee,
                            short_text(&created, 19)
                        )
                    };
                    card = card.child(div().text_xs().text_color(rgb(MUTED)).child(meta));
                    if !instruction.trim().is_empty() {
                        card = card.child(
                            div()
                                .whitespace_normal()
                                .text_xs()
                                .text_color(rgb(MUTED))
                                .child(short_text(&instruction.trim(), 220)),
                        );
                    }
                    if !result.trim().is_empty() {
                        card = card.child(
                            div()
                                .whitespace_normal()
                                .text_xs()
                                .text_color(rgb(0xa9c9b8))
                                .child(format!("结果: {}", short_text(&result.trim(), 260))),
                        );
                    }
                    if !error.trim().is_empty() {
                        card = card.child(
                            div()
                                .whitespace_normal()
                                .text_xs()
                                .text_color(rgb(DANGER))
                                .child(format!("错误: {}", short_text(&error.trim(), 260))),
                        );
                    }
                    let mut actions = div().flex().flex_row().items_center().gap_2();
                    let mut has_actions = false;
                    if active {
                        has_actions = true;
                        let cancel_id = id.clone();
                        actions = actions.child(action_button(
                            format!("task-cancel-{id}"),
                            "取消任务",
                            ButtonKind::Danger,
                            cx.listener(move |this, _, _, cx| {
                                this.api_request(
                                    "task_action",
                                    "POST",
                                    format!("/api/tasks/{cancel_id}/cancel"),
                                    None,
                                );
                                cx.notify();
                            }),
                        ));
                    }
                    if !task_session.is_empty() {
                        has_actions = true;
                        let target = task_session.clone();
                        actions = actions.child(action_button(
                            format!("task-open-{id}"),
                            "查看对话",
                            ButtonKind::Primary,
                            cx.listener(move |this, _, window, cx| {
                                this.on_select_session(target.clone(), window, cx);
                            }),
                        ));
                    }
                    if has_actions {
                        card = card.child(actions);
                    }
                    content = content.child(card);
                }
            }
            if !detail.plans.is_empty() {
                has_any = true;
                content = content.child(section(&format!("群计划 · {}", detail.plans.len())));
                for plan in &detail.plans {
                    let id = plan.get("id").and_then(Value::as_str).unwrap_or("").to_string();
                    let title = plan
                        .get("title")
                        .and_then(Value::as_str)
                        .unwrap_or("协作计划")
                        .to_string();
                    let status = plan
                        .get("status")
                        .and_then(Value::as_str)
                        .unwrap_or("")
                        .to_string();
                    let error = plan
                        .get("error")
                        .and_then(Value::as_str)
                        .unwrap_or("")
                        .to_string();
                    let color = task_status_color(&status);
                    let mut card = div()
                        .flex()
                        .flex_col()
                        .gap(dp(5.))
                        .w_full()
                        .p_3()
                        .rounded(dp(8.))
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
                                .w_full()
                                .child(
                                    div()
                                        .flex()
                                        .flex_row()
                                        .items_center()
                                        .gap_2()
                                        .flex_1()
                                        .min_w(px(0.))
                                        .child(
                                            div()
                                                .flex_none()
                                                .size(dp(8.))
                                                .rounded(dp(4.))
                                                .bg(rgb(color)),
                                        )
                                        .child(
                                            div()
                                                .flex_1()
                                                .min_w(px(0.))
                                                .truncate()
                                                .text_sm()
                                                .text_color(rgb(TEXT))
                                                .child(title),
                                        ),
                                )
                                .child(
                                    div()
                                        .flex_none()
                                        .text_xs()
                                        .text_color(rgb(color))
                                        .child(task_status_label(&status)),
                                ),
                        );
                    if !error.trim().is_empty() {
                        card = card.child(
                            div()
                                .whitespace_normal()
                                .text_xs()
                                .text_color(rgb(DANGER))
                                .child(short_text(&error.trim(), 260)),
                        );
                    }
                    let plan_tasks = plan
                        .get("tasks")
                        .and_then(Value::as_array)
                        .cloned()
                        .unwrap_or_default();
                    for step in &plan_tasks {
                        let step_title = step
                            .get("title")
                            .and_then(Value::as_str)
                            .unwrap_or("步骤");
                        let step_status = step
                            .get("status")
                            .and_then(Value::as_str)
                            .unwrap_or("");
                        let step_color = task_status_color(step_status);
                        let detail_text = step
                            .get("error")
                            .and_then(Value::as_str)
                            .or_else(|| step.get("result").and_then(Value::as_str))
                            .map(|text| short_text(&one_line(text), 160))
                            .unwrap_or_default();
                        let mut row = div()
                            .flex()
                            .flex_row()
                            .items_center()
                            .gap_2()
                            .w_full()
                            .child(
                                div()
                                    .flex_none()
                                    .size(dp(6.))
                                    .rounded_full()
                                    .bg(rgb(step_color)),
                            )
                            .child(
                                div()
                                    .flex_1()
                                    .min_w(px(0.))
                                    .truncate()
                                    .text_xs()
                                    .text_color(rgb(TEXT))
                                    .child(step_title.to_string()),
                            );
                        if !detail_text.is_empty() {
                            row = row.child(
                                div()
                                    .max_w(relative(0.35))
                                    .truncate()
                                    .text_xs()
                                    .text_color(rgb(MUTED))
                                    .child(detail_text),
                            );
                        }
                        row = row.child(
                            div()
                                .flex_none()
                                .text_xs()
                                .text_color(rgb(step_color))
                                .child(task_status_label(step_status)),
                        );
                        card = card.child(row);
                    }
                    if let Some(graph) = plan.get("dependencyGraph") {
                        let graph_key = format!("task-plan-graph-{id}");
                        if let Some(widget) = render_dependency_graph_widget(graph, &graph_key) {
                            card = card.child(widget);
                        }
                    }
                    let mut actions = div().flex().flex_row().items_center().gap_2();
                    let mut has_actions = false;
                    if status == "draft" {
                        has_actions = true;
                        let action_id = id.clone();
                        actions = actions.child(action_button(
                            format!("task-plan-run-{id}"),
                            "运行",
                            ButtonKind::Primary,
                            cx.listener(move |this, _, _, cx| {
                                this.api_request(
                                    "task_action",
                                    "POST",
                                    format!("/api/group-plans/{action_id}/run"),
                                    None,
                                );
                                cx.notify();
                            }),
                        ));
                    }
                    if status == "running" {
                        has_actions = true;
                        let action_id = id.clone();
                        actions = actions.child(action_button(
                            format!("task-plan-pause-{id}"),
                            "暂停",
                            ButtonKind::Ghost,
                            cx.listener(move |this, _, _, cx| {
                                this.api_request(
                                    "task_action",
                                    "POST",
                                    format!("/api/group-plans/{action_id}/pause"),
                                    None,
                                );
                                cx.notify();
                            }),
                        ));
                    }
                    if status == "paused" {
                        has_actions = true;
                        let action_id = id.clone();
                        actions = actions.child(action_button(
                            format!("task-plan-resume-{id}"),
                            "继续",
                            ButtonKind::Primary,
                            cx.listener(move |this, _, _, cx| {
                                this.api_request(
                                    "task_action",
                                    "POST",
                                    format!("/api/group-plans/{action_id}/resume"),
                                    None,
                                );
                                cx.notify();
                            }),
                        ));
                    }
                    if matches!(status.as_str(), "running" | "paused" | "draft") {
                        has_actions = true;
                        let action_id = id.clone();
                        actions = actions.child(action_button(
                            format!("task-plan-cancel-{id}"),
                            "取消",
                            ButtonKind::Danger,
                            cx.listener(move |this, _, _, cx| {
                                this.api_request(
                                    "task_action",
                                    "POST",
                                    format!("/api/group-plans/{action_id}/cancel"),
                                    None,
                                );
                                cx.notify();
                            }),
                        ));
                    }
                    if matches!(status.as_str(), "failed" | "cancelled") {
                        has_actions = true;
                        let action_id = id.clone();
                        actions = actions.child(action_button(
                            format!("task-plan-retry-{id}"),
                            "重试",
                            ButtonKind::Primary,
                            cx.listener(move |this, _, _, cx| {
                                this.api_request(
                                    "task_action",
                                    "POST",
                                    format!("/api/group-plans/{action_id}/retry"),
                                    None,
                                );
                                cx.notify();
                            }),
                        ));
                    }
                    if has_actions {
                        card = card.child(actions);
                    }
                    content = content.child(card);
                }
            }
            if let Some(graph) = detail.workflow_graph.as_ref() {
                let step_count = graph
                    .get("nodes")
                    .and_then(Value::as_array)
                    .map(|nodes| nodes.len())
                    .unwrap_or(0);
                if let Some(widget) = render_dependency_graph_widget(graph, "workflow-graph") {
                    has_any = true;
                    content = content.child(
                        div()
                            .flex_none()
                            .w_full()
                            .p_3()
                            .rounded(dp(8.))
                            .bg(rgb(PANEL))
                            .border_1()
                            .border_color(rgb(BORDER))
                            .child(
                                div()
                                    .pb_1()
                                    .text_xs()
                                    .text_color(rgb(MUTED))
                                    .child(format!("工作流计划 · {step_count} 步")),
                            )
                            .child(widget),
                    );
                }
            }
            if !detail.computer_steps.is_empty() {
                has_any = true;
                content = content
                    .child(section("电脑操作步骤"))
                    .child(render_computer_steps(&detail.computer_steps));
            }
            if let Some(run) = detail.latest_run.as_ref() {
                if let Some(details) = self.render_run_details(run) {
                    has_any = true;
                    content = content
                        .child(section("本轮附加信息"))
                        .child(details);
                }
            }
            if !has_any {
                content = content.child(
                    div()
                        .py_8()
                        .text_center()
                        .text_xs()
                        .text_color(rgb(MUTED))
                        .child("发送消息后，可在这里查看计划、子任务与用量。Bot 派发子任务后会动态显示。"),
                );
            }
        } else {
            content = content.child(
                div()
                    .py_8()
                    .text_center()
                    .text_sm()
                    .text_color(rgb(MUTED))
                    .child("选择左侧会话查看任务。"),
            );
        }
        content = content.child(self.render_computer_rules(cx));
        view.child(content)
    }

    pub(crate) fn render_chat(&mut self, cx: &mut Context<Self>) -> Div {
        let mut view = div()
            .flex()
            .flex_col()
            .flex_1()
            .min_w(px(0.))
            .min_h(px(0.))
            .bg(rgb(BG));
        if !self.snapshot.online {
            let reason = self
                .snapshot
                .offline_reason
                .clone()
                .unwrap_or_else(|| "正在连接本地守护进程".into());
            view = view.child(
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
                            .whitespace_normal()
                            .text_xs()
                            .text_color(rgb(DANGER))
                            .child(format!("本地守护进程未连接：{reason}")),
                    )
                    .child(action_button(
                        "retry-offline",
                        "重试",
                        ButtonKind::Ghost,
                        cx.listener(Self::on_reload_settings),
                    )),
            );
        }
        if let Some(error) = self.action_error.clone() {
            view = view.child(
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
                            .whitespace_normal()
                            .text_xs()
                            .text_color(rgb(DANGER))
                            .child(error),
                    )
                    .child(action_button(
                        "dismiss-error",
                        "知道了",
                        ButtonKind::Ghost,
                        cx.listener(Self::dismiss_error),
                    )),
            );
        }
        if !self.snapshot.pending_approvals.is_empty() {
            let count = self.snapshot.pending_approvals.len();
            view = view.child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .justify_between()
                    .gap_2()
                    .flex_none()
                    .px_4()
                    .py_2()
                    .bg(rgb(0x1c1b14))
                    .border_b_1()
                    .border_color(rgb(ACCENT))
                    .child(
                        div()
                            .flex_1()
                            .min_w(px(0.))
                            .text_xs()
                            .text_color(rgb(ACCENT))
                            .child(format!("有 {count} 项工具调用等待审批")),
                    )
                    .child(action_button(
                        "open-approval-tasks",
                        "查看任务",
                        ButtonKind::Primary,
                        cx.listener(Self::on_toggle_tasks),
                    )),
            );
        }
        view = view.child(self.render_session_header(cx));
        if let Some(card) = self.render_user_question_bar(cx) {
            view = view.child(card);
        }
        if let Some(bar) = self.render_computer_control_bar(cx) {
            view = view.child(bar);
        }
        view.child(self.render_messages(cx))
            .child(self.render_composer(cx))
    }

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

    pub(crate) fn approval_card(&mut self, approval: &model::ApprovalView, cx: &mut Context<Self>) -> Div {
        let session_title = self
            .snapshot
            .sessions
            .iter()
            .find(|session| session.id == approval.session_id)
            .map(|session| one_line(&session.title))
            .unwrap_or_else(|| short_text(&approval.session_id, 16));
        let sensitive_config = approval.tool_name == "settings_update"
            && patch_touches_sensitive(&approval.args);
        let args_text = short_text(
            &one_line(&value_display_text(&approval.args)),
            if sensitive_config { 300 } else { 160 },
        );
        let id = approval.id.clone();
        let mut buttons = div()
            .flex()
            .flex_row()
            .items_center()
            .gap_1()
            .flex_wrap();
        if sensitive_config {
            let request_id = id.clone();
            buttons = buttons.child(action_button(
                format!("approval-{}-once", approval.id),
                "允许一次",
                ButtonKind::Primary,
                cx.listener(move |this, _, _, cx| {
                    this.on_approval_decision(request_id.clone(), "approve", Some("once"), cx)
                }),
            ));
        } else {
            for (label, scope, kind) in [
                ("允许一次", "once", ButtonKind::Primary),
                ("本会话", "session", ButtonKind::Ghost),
                ("本Bot", "bot", ButtonKind::Ghost),
                ("始终允许", "global", ButtonKind::Ghost),
            ] {
                let request_id = id.clone();
                buttons = buttons.child(action_button(
                    format!("approval-{}-{scope}", approval.id),
                    label,
                    kind,
                    cx.listener(move |this, _, _, cx| {
                        this.on_approval_decision(
                            request_id.clone(),
                            "approve",
                            Some(scope),
                            cx,
                        )
                    }),
                ));
            }
        }
        let deny_id = id.clone();
        buttons = buttons.child(action_button(
            format!("approval-deny-{}", approval.id),
            "拒绝",
            ButtonKind::Danger,
            cx.listener(move |this, _, _, cx| {
                this.on_approval_decision(deny_id.clone(), "deny", None, cx)
            }),
        ));
        let mut card = div()
            .flex()
            .flex_col()
            .gap_1()
            .w_full()
            .px_3()
            .py_2()
            .rounded(dp(6.))
            .bg(rgb(CARD))
            .border_1()
            .border_color(rgb(ACCENT));
        card = card
            .child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .justify_between()
                    .gap_2()
                    .child(
                        div()
                            .text_sm()
                            .text_color(rgb(ACCENT))
                            .child(format!("待审批 · {}", approval.tool_name)),
                    )
                    .child(
                        div()
                            .text_xs()
                            .text_color(rgb(MUTED))
                            .truncate()
                            .child(session_title),
                    ),
            )
            .child(
                div()
                    .whitespace_normal()
                    .text_xs()
                    .text_color(rgb(TEXT))
                    .child(args_text),
            )
            .child(buttons);
        if sensitive_config {
            card = card.child(
                div()
                    .text_xs()
                    .text_color(rgb(ACCENT))
                    .whitespace_normal()
                    .child("敏感配置变更（policy / sandbox / 模型或 Provider）：每次都需要单独批准，不会记住授权。"),
            );
        }
        card
    }

    pub(crate) fn render_approvals(&mut self, cx: &mut Context<Self>) -> Div {
        let pending = self.snapshot.pending_approvals.clone();
        let mut container = div()
            .flex()
            .flex_col()
            .gap_2()
            .flex_none()
            .px_4()
            .py_2()
            .bg(rgb(0x1c1b14))
            .border_b_1()
            .border_color(rgb(ACCENT));
        for approval in pending.iter().take(3) {
            container = container.child(self.approval_card(approval, cx));
        }
        if pending.len() > 3 {
            container = container.child(
                div()
                    .text_xs()
                    .text_color(rgb(MUTED))
                    .child(format!("另有 {} 项待审批，可在「记录」标签处理", pending.len() - 3)),
            );
        }
        container
    }

    pub(crate) fn dismiss_error(&mut self, _: &ClickEvent, _window: &mut Window, cx: &mut Context<Self>) {
        self.action_error = None;
        cx.notify();
    }

    pub(crate) fn render_composer(&mut self, cx: &mut Context<Self>) -> Div {
        let active_run = self
            .snapshot
            .detail
            .as_ref()
            .and_then(|detail| detail.latest_run.as_ref())
            .filter(|run| model::run_is_active(run) && !run.cancel_requested);
        div()
            .flex()
            .flex_col()
            .gap_2()
            .flex_none()
            .px_4()
            .py_3()
            .bg(rgb(PANEL))
            .border_t_1()
            .border_color(rgb(BORDER))
            .child(
                div()
                    .flex()
                    .flex_row()
                    .items_end()
                    .gap_2()
                    .w_full()
                    .child(
                        div()
                            .flex_1()
                            .min_w(px(0.))
                            .px_3()
                            .py(dp(6.))
                            .rounded(dp(6.))
                            .bg(rgb(INPUT_BG))
                            .border_1()
                            .border_color(rgb(BORDER))
                            .child(self.msg_input.clone()),
                    )
                    .when_some(active_run, |row, _| {
                        row.child(action_button(
                            "cancel-btn",
                            "取消",
                            ButtonKind::Danger,
                            cx.listener(Self::on_cancel_click),
                        ))
                    })
                    .when(active_run.is_none(), |row| {
                        row.child(action_button(
                            "send-btn",
                            "发送",
                            ButtonKind::Primary,
                            cx.listener(Self::on_send_click),
                        ))
                    }),
            )
            .child(
                div()
                    .text_xs()
                    .text_color(rgb(MUTED))
                    .child("Enter 换行 · Ctrl+Enter 发送 · Esc 收起窗口"),
            )
    }
}
