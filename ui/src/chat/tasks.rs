use crate::*;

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
                            .child(selectable_text("tasks-action-error", error)),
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
                content = self.append_task_plans(content, &detail.plans, cx);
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
}
