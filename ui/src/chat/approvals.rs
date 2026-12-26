use crate::*;

impl Launcher {
    pub(crate) fn approval_card(&mut self, approval: &model::ApprovalView, cx: &mut Context<Self>) -> Div {
        let session_title = self
            .snapshot
            .sessions
            .iter()
            .find(|session| session.id == approval.session_id)
            .map(|session| one_line(&session.title))
            .unwrap_or_else(|| short_text(&approval.session_id, 16));
        let foreground_tool = approval
            .tool_name
            .strip_prefix("foreground:")
            .map(str::to_string);
        let sensitive_config = foreground_tool.is_none()
            && approval.tool_name == "settings_update"
            && patch_touches_sensitive(&approval.args);
        let args_text = if let Some(original_tool) = foreground_tool.as_deref() {
            let target = approval
                .args
                .get("target")
                .and_then(Value::as_str)
                .unwrap_or("当前前台窗口");
            let original_args = approval.args.get("args").cloned().unwrap_or(Value::Null);
            short_text(
                &one_line(&format!(
                    "{original_tool} · 目标 {target} · {}",
                    value_display_text(&original_args)
                )),
                300,
            )
        } else {
            short_text(
                &one_line(&value_display_text(&approval.args)),
                if sensitive_config { 300 } else { 160 },
            )
        };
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
        } else if foreground_tool.is_some() {
            for (label, scope, kind) in [
                ("允许一次", "once", ButtonKind::Primary),
                ("本会话允许", "session", ButtonKind::Ghost),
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
            .flex_none()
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
                            .child(match foreground_tool.as_deref() {
                                Some(tool) => format!("待审批 · 前台确认 · {tool}"),
                                None => format!("待审批 · {}", approval.tool_name),
                            }),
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
                    .child(selectable_text(
                        format!("approval-args-{}", approval.id),
                        args_text,
                    )),
            )
            .child(buttons);
        if let Some(tool) = foreground_tool.as_deref() {
            card = card.child(
                div()
                    .text_xs()
                    .text_color(rgb(ACCENT))
                    .whitespace_normal()
                    .child(format!(
                        "{tool} 需要将目标窗口带到前台或发送桌面输入；本会话允许后，该工具的后续前台操作免确认。"
                    )),
            );
        } else if sensitive_config {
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

    pub(crate) fn render_quick_approvals(&mut self, cx: &mut Context<Self>) -> Option<Div> {
        let pending = self.snapshot.pending_approvals.clone();
        if pending.is_empty() {
            return None;
        }
        let approval = pending.first()?;
        let mut container = div()
            .flex()
            .flex_col()
            .gap_1()
            .flex_none()
            .w_full()
            .px_2()
            .py_2()
            .bg(rgb(0x1c1b14))
            .border_b_1()
            .border_color(rgb(ACCENT));
        if pending.len() > 1 {
            container = container.child(
                div()
                    .px_1()
                    .text_xs()
                    .text_color(rgb(ACCENT))
                    .child(format!(
                        "等待审批 · {} 项（处理当前后自动显示下一项）",
                        pending.len()
                    )),
            );
        }
        container = container.child(self.approval_card(approval, cx));
        Some(container)
    }

    pub(crate) fn render_chat_approvals(&mut self, cx: &mut Context<Self>) -> Option<Div> {
        let pending = self.snapshot.pending_approvals.clone();
        let approval = pending.first()?;
        let mut container = div()
            .flex()
            .flex_col()
            .gap_2()
            .flex_none()
            .w_full()
            .px_4()
            .py_2()
            .bg(rgb(0x1c1b14))
            .border_b_1()
            .border_color(rgb(ACCENT));
        if pending.len() > 1 {
            container = container.child(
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
                            .text_color(rgb(ACCENT))
                            .child(format!(
                                "等待审批 · {} 项（处理当前后自动显示下一项）",
                                pending.len()
                            )),
                    )
                    .child(action_button(
                        "open-approval-tasks",
                        "任务",
                        ButtonKind::Ghost,
                        cx.listener(Self::on_toggle_tasks),
                    )),
            );
        }
        container = container.child(self.approval_card(approval, cx));
        Some(container)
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
}
