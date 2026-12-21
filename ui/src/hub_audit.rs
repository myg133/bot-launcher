use super::*;

impl Launcher {
    pub(crate) fn render_hub_audit(&mut self, cx: &mut Context<Self>) -> Stateful<Div> {
        let mut list = div().flex().flex_col().gap_2().w_full().px_4().py_3();
        let pending = self.snapshot.pending_approvals.clone();
        list = list.child(
            div()
                .text_sm()
                .text_color(rgb(ACCENT))
                .child(format!("待审批（{}）", pending.len())),
        );
        if pending.is_empty() {
            list = list.child(
                div()
                    .text_xs()
                    .text_color(rgb(MUTED))
                    .child("暂无待审批工具调用"),
            );
        }
        for approval in pending.iter().take(20) {
            list = list.child(self.approval_card(approval, cx));
        }

        list = list.child(
            div()
                .pt_1()
                .text_sm()
                .text_color(rgb(ACCENT))
                .child("已记住的工具授权"),
        );
        let grants: Vec<Value> = self
            .hub_extra
            .as_ref()
            .and_then(|value| value.get("grants"))
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
        if self.hub_extra.is_none() {
            list = list.child(div().text_xs().text_color(rgb(MUTED)).child("加载中…"));
        } else if grants.is_empty() {
            list = list.child(div().text_xs().text_color(rgb(MUTED)).child("暂无授权"));
        } else {
            for grant in grants {
                let id = grant
                    .get("id")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_string();
                let tool_name = grant
                    .get("toolName")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_string();
                let scope = grant
                    .get("scope")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_string();
                let scope_id = grant
                    .get("scopeId")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_string();
                let created = grant
                    .get("createdAt")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_string();
                let del_id = id.clone();
                list = list.child(
                    div()
                        .flex()
                        .flex_row()
                        .items_center()
                        .justify_between()
                        .gap_2()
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
                                .flex_col()
                                .gap_1()
                                .flex_1()
                                .min_w(px(0.))
                                .child(
                                    div()
                                        .truncate()
                                        .text_sm()
                                        .text_color(rgb(TEXT))
                                        .child(tool_name.clone()),
                                )
                                .child(
                                    div()
                                        .text_xs()
                                        .text_color(rgb(MUTED))
                                        .child(format!(
                                            "{}: {} · {}",
                                            scope,
                                            if scope_id.is_empty() { "*" } else { &scope_id },
                                            short_text(&created, 19)
                                        )),
                                ),
                        )
                        .child(action_button(
                            format!("grant-revoke-{id}"),
                            "撤销",
                            ButtonKind::Danger,
                            cx.listener(move |this, _, _, cx| {
                                this.hub_request(
                                    "DELETE",
                                    format!("/api/grants/{del_id}"),
                                    None,
                                    cx,
                                )
                            }),
                        )),
                );
            }
        }

        list = list.child(
            div()
                .pt_1()
                .text_sm()
                .text_color(rgb(ACCENT))
                .child("审计记录"),
        );
        let entries: Vec<Value> = self
            .hub_data
            .as_ref()
            .and_then(|value| value.get("entries"))
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
        if self.hub_data.is_none() {
            list = list.child(div().text_xs().text_color(rgb(MUTED)).child("加载中…"));
        } else if entries.is_empty() {
            list = list.child(div().text_xs().text_color(rgb(MUTED)).child("暂无记录"));
        } else {
            for entry in entries {
                let created = entry
                    .get("createdAt")
                    .and_then(Value::as_str)
                    .unwrap_or("");
                let category = entry
                    .get("category")
                    .and_then(Value::as_str)
                    .unwrap_or("");
                let action = entry
                    .get("action")
                    .and_then(Value::as_str)
                    .unwrap_or("");
                let tool = entry
                    .get("toolName")
                    .and_then(Value::as_str)
                    .unwrap_or("");
                let session = entry
                    .get("sessionId")
                    .and_then(Value::as_str)
                    .unwrap_or("");
                let run = entry.get("runId").and_then(Value::as_str).unwrap_or("");
                let detail = entry
                    .get("detail")
                    .and_then(|value| {
                        if value.is_null() {
                            None
                        } else {
                            Some(value.to_string())
                        }
                    })
                    .unwrap_or_default();
                let title = format!(
                    "{} · {} / {}",
                    short_text(created, 19),
                    category,
                    action
                );
                let meta = format!(
                    "工具: {} · 会话: {} · run: {}",
                    if tool.is_empty() { "-" } else { tool },
                    if session.is_empty() { "-" } else { session },
                    if run.is_empty() { "-" } else { run }
                );
                list = list.child(
                    div()
                        .flex()
                        .flex_col()
                        .gap_1()
                        .w_full()
                        .px_3()
                        .py_2()
                        .rounded(dp(6.))
                        .bg(rgb(CARD))
                        .border_1()
                        .border_color(rgb(BORDER))
                        .child(div().text_sm().text_color(rgb(TEXT)).child(title))
                        .child(div().text_xs().text_color(rgb(MUTED)).child(meta))
                        .child(
                            div()
                                .whitespace_normal()
                                .text_xs()
                                .text_color(rgb(MUTED))
                                .child(short_text(&one_line(&detail), 180)),
                        ),
                );
            }
        }
        div()
            .id("hub-audit-scroll")
            .flex()
            .flex_col()
            .flex_1()
            .min_h(px(0.))
            .overflow_y_scroll()
            .child(list)
    }

    pub(crate) fn render_hub_collaboration(&mut self, cx: &mut Context<Self>) -> Stateful<Div> {
        let mut list = div().flex().flex_col().gap_2().w_full().px_4().py_3();
        if self.hub_data.is_none() {
            list = list.child(
                div()
                    .py_4()
                    .text_xs()
                    .text_color(rgb(MUTED))
                    .child("加载协作数据…"),
            );
            return div()
                .id("hub-collab-scroll")
                .flex()
                .flex_col()
                .flex_1()
                .min_h(px(0.))
                .overflow_y_scroll()
                .child(list);
        }
        let data = self.hub_data.clone().unwrap_or_else(|| json!({}));

        // Group plans with status-dependent actions.
        list = list.child(div().text_sm().text_color(rgb(ACCENT)).child("群计划"));
        let plans = data
            .get("plans")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
        if plans.is_empty() {
            list = list.child(
                div()
                    .text_xs()
                    .text_color(rgb(MUTED))
                    .child("暂无群计划"),
            );
        }
        for plan in plans {
            let id = plan
                .get("id")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string();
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
            let max_concurrent = plan
                .get("maxConcurrent")
                .and_then(Value::as_i64)
                .unwrap_or(0);
            let timeout_seconds = plan
                .get("timeoutSeconds")
                .and_then(Value::as_i64)
                .unwrap_or(0);
            let deadline_at = plan
                .get("deadlineAt")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string();
            let plan_error = plan
                .get("error")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string();
            let tasks = plan
                .get("tasks")
                .and_then(Value::as_array)
                .cloned()
                .unwrap_or_default();
            let mut plan_meta = vec![
                if max_concurrent > 0 {
                    format!("并发上限: {max_concurrent}")
                } else {
                    "并发上限: 不限".to_string()
                },
                if timeout_seconds > 0 {
                    format!("超时: {timeout_seconds}s")
                } else {
                    "超时: 未设置".to_string()
                },
            ];
            if !deadline_at.is_empty() {
                plan_meta.push(format!("截止: {}", short_text(&deadline_at, 24)));
            }
            plan_meta.push(format!("任务数: {}", tasks.len()));
            let plan_meta = plan_meta.join(" · ");
            let task_text: String = tasks
                .iter()
                .map(|task| {
                    let task_title = task
                        .get("title")
                        .and_then(Value::as_str)
                        .unwrap_or("");
                    let task_status = task
                        .get("status")
                        .and_then(Value::as_str)
                        .unwrap_or("");
                    let detail = task
                        .get("error")
                        .and_then(Value::as_str)
                        .or_else(|| task.get("result").and_then(Value::as_str))
                        .map(|raw| short_text(&one_line(raw), 90))
                        .unwrap_or_default();
                    if detail.is_empty() {
                        format!("- {task_title} [{task_status}]")
                    } else {
                        format!("- {task_title} [{task_status}] {detail}")
                    }
                })
                .collect::<Vec<_>>()
                .join("\n");
            let mut actions = div().flex().flex_row().items_center().gap_1().flex_none();
            if status == "draft" {
                let action_id = id.clone();
                actions = actions.child(action_button(
                    format!("collab-plan-run-{id}"),
                    "运行",
                    ButtonKind::Primary,
                    cx.listener(move |this, _, _, cx| {
                        this.hub_request(
                            "POST",
                            format!("/api/group-plans/{action_id}/run"),
                            None,
                            cx,
                        )
                    }),
                ));
            }
            if status == "paused" {
                let action_id = id.clone();
                actions = actions.child(action_button(
                    format!("collab-plan-resume-{id}"),
                    "继续",
                    ButtonKind::Primary,
                    cx.listener(move |this, _, _, cx| {
                        this.hub_request(
                            "POST",
                            format!("/api/group-plans/{action_id}/resume"),
                            None,
                            cx,
                        )
                    }),
                ));
            }
            if matches!(status.as_str(), "draft" | "running" | "paused") {
                let action_id = id.clone();
                actions = actions.child(action_button(
                    format!("collab-plan-cancel-{id}"),
                    "取消",
                    ButtonKind::Danger,
                    cx.listener(move |this, _, _, cx| {
                        this.hub_request(
                            "POST",
                            format!("/api/group-plans/{action_id}/cancel"),
                            None,
                            cx,
                        )
                    }),
                ));
            }
            if matches!(status.as_str(), "failed" | "cancelled") {
                let action_id = id.clone();
                actions = actions.child(action_button(
                    format!("collab-plan-retry-{id}"),
                    "重试",
                    ButtonKind::Primary,
                    cx.listener(move |this, _, _, cx| {
                        this.hub_request(
                            "POST",
                            format!("/api/group-plans/{action_id}/retry"),
                            None,
                            cx,
                        )
                    }),
                ));
            }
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
                                .flex_1()
                                .min_w(px(0.))
                                .truncate()
                                .text_sm()
                                .text_color(rgb(TEXT))
                                .child(format!("{title} · {status}")),
                        )
                        .child(actions),
                )
                .child(
                    div()
                        .text_xs()
                        .text_color(rgb(MUTED))
                        .child(plan_meta),
                );
            if !plan_error.is_empty() {
                card = card.child(
                    div()
                        .whitespace_normal()
                        .text_xs()
                        .text_color(rgb(DANGER))
                        .child(format!(
                            "错误: {}",
                            short_text(&one_line(&plan_error), 180)
                        )),
                );
            }
            if let Some(graph_value) = plan.get("dependencyGraph") {
                card = card.child(
                    div()
                        .pt_1()
                        .text_xs()
                        .text_color(rgb(MUTED))
                        .child("依赖图"),
                );
                if let Some(widget) =
                    render_dependency_graph_widget(graph_value, &format!("collab-plan-graph-{id}"))
                {
                    card = card.child(widget);
                }
            }
            if !task_text.is_empty() {
                card = card.child(
                    div()
                        .whitespace_normal()
                        .text_xs()
                        .text_color(rgb(MUTED))
                        .child(task_text),
                );
            }
            list = list.child(card);
        }

        // Subtasks.
        list = list.child(
            div()
                .pt_1()
                .text_sm()
                .text_color(rgb(ACCENT))
                .child("子任务"),
        );
        let tasks = data
            .get("tasks")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
        if tasks.is_empty() {
            list = list.child(
                div()
                    .text_xs()
                    .text_color(rgb(MUTED))
                    .child("暂无子任务"),
            );
        }
        for task in tasks.into_iter().take(30) {
            let id = task
                .get("id")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string();
            let title = task
                .get("title")
                .and_then(Value::as_str)
                .unwrap_or("子任务")
                .to_string();
            let status = task
                .get("status")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string();
            let detail = task
                .get("error")
                .and_then(Value::as_str)
                .or_else(|| task.get("result").and_then(Value::as_str))
                .map(|raw| short_text(&one_line(raw), 110))
                .unwrap_or_default();
            let mut actions = div().flex().flex_row().items_center().gap_1().flex_none();
            if !matches!(status.as_str(), "completed" | "failed" | "cancelled") {
                let action_id = id.clone();
                actions = actions.child(action_button(
                    format!("collab-task-cancel-{id}"),
                    "取消",
                    ButtonKind::Danger,
                    cx.listener(move |this, _, _, cx| {
                        this.hub_request(
                            "POST",
                            format!("/api/tasks/{action_id}/cancel"),
                            None,
                            cx,
                        )
                    }),
                ));
            }
            list = list.child(
                div()
                    .flex()
                    .flex_col()
                    .gap_1()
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
                            .w_full()
                            .child(
                                div()
                                    .flex_1()
                                    .min_w(px(0.))
                                    .truncate()
                                    .text_sm()
                                    .text_color(rgb(TEXT))
                                    .child(format!("{title} · {status}")),
                            )
                            .child(actions),
                    )
                    .when(!detail.is_empty(), |row| {
                        row.child(
                            div()
                                .whitespace_normal()
                                .text_xs()
                                .text_color(rgb(MUTED))
                                .child(detail),
                        )
                    }),
            );
        }

        // Bot contact authorization requests.
        list = list.child(
            div()
                .pt_1()
                .text_sm()
                .text_color(rgb(ACCENT))
                .child("Bot 联系人授权"),
        );
        let bot_contacts = data
            .get("botContacts")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
        if bot_contacts.is_empty() {
            list = list.child(
                div()
                    .text_xs()
                    .text_color(rgb(MUTED))
                    .child("暂无 Bot 联系请求"),
            );
        }
        for contact in bot_contacts.into_iter().take(30) {
            let id = contact
                .get("id")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string();
            let bot_id = contact
                .get("botId")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string();
            let target_id = contact
                .get("targetBotId")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string();
            let status = contact
                .get("status")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string();
            let mut actions = div().flex().flex_row().items_center().gap_1().flex_none();
            if status == "pending" {
                let approve_id = id.clone();
                actions = actions.child(action_button(
                    format!("collab-contact-approve-{id}"),
                    "允许",
                    ButtonKind::Primary,
                    cx.listener(move |this, _, _, cx| {
                        this.hub_request(
                            "POST",
                            format!("/api/bot-contacts/{approve_id}/approve"),
                            Some(json!({})),
                            cx,
                        )
                    }),
                ));
                let reject_id = id.clone();
                actions = actions.child(action_button(
                    format!("collab-contact-reject-{id}"),
                    "拒绝",
                    ButtonKind::Danger,
                    cx.listener(move |this, _, _, cx| {
                        this.hub_request(
                            "POST",
                            format!("/api/bot-contacts/{reject_id}/reject"),
                            Some(json!({})),
                            cx,
                        )
                    }),
                ));
            }
            list = list.child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .justify_between()
                    .gap_2()
                    .w_full()
                    .px_3()
                    .py_2()
                    .rounded(dp(6.))
                    .bg(rgb(CARD))
                    .border_1()
                    .border_color(rgb(BORDER))
                    .child(
                        div()
                            .flex_1()
                            .min_w(px(0.))
                            .truncate()
                            .text_sm()
                            .text_color(rgb(TEXT))
                            .child(format!("{bot_id} → {target_id} · {status}")),
                    )
                    .child(actions),
            );
        }

        // Address book contacts (read-only).
        list = list.child(
            div()
                .pt_1()
                .text_sm()
                .text_color(rgb(ACCENT))
                .child("通讯录"),
        );
        let contacts = data
            .get("contacts")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
        if contacts.is_empty() {
            list = list.child(
                div()
                    .text_xs()
                    .text_color(rgb(MUTED))
                    .child("暂无通讯录联系人"),
            );
        }
        for contact in contacts.into_iter().take(30) {
            let name = contact
                .get("name")
                .and_then(Value::as_str)
                .unwrap_or("");
            let email = contact
                .get("email")
                .and_then(Value::as_str)
                .unwrap_or("");
            let phone = contact
                .get("phone")
                .and_then(Value::as_str)
                .unwrap_or("");
            let mut meta_parts = Vec::new();
            if !email.is_empty() {
                meta_parts.push(email.to_string());
            }
            if !phone.is_empty() {
                meta_parts.push(phone.to_string());
            }
            list = list.child(
                div()
                    .flex()
                    .flex_col()
                    .gap_1()
                    .w_full()
                    .px_3()
                    .py_2()
                    .rounded(dp(6.))
                    .bg(rgb(CARD))
                    .border_1()
                    .border_color(rgb(BORDER))
                    .child(
                        div()
                            .truncate()
                            .text_sm()
                            .text_color(rgb(TEXT))
                            .child(short_text(name, 80)),
                    )
                    .when(!meta_parts.is_empty(), |row| {
                        row.child(
                            div()
                                .text_xs()
                                .text_color(rgb(MUTED))
                                .child(meta_parts.join(" · ")),
                        )
                    }),
            );
        }

        div()
            .id("hub-collab-scroll")
            .flex()
            .flex_col()
            .flex_1()
            .min_h(px(0.))
            .overflow_y_scroll()
            .child(list)
    }
}
