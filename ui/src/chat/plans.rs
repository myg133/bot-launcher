use crate::*;

impl Launcher {
    pub(crate) fn append_task_plans(
        &self,
        mut content: gpui::Stateful<Div>,
        plans: &[Value],
        cx: &mut Context<Self>,
    ) -> gpui::Stateful<Div> {
        if !plans.is_empty() {
            content = content.child(section(&format!("群计划 · {}", plans.len())));
            for plan in plans {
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
        content
    }
}
