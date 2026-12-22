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

    pub(crate) fn render_quick_approvals(&mut self, cx: &mut Context<Self>) -> Option<Div> {
        let pending = self.snapshot.pending_approvals.clone();
        let approval = pending.first()?;
        let args_text = short_text(&one_line(&value_display_text(&approval.args)), 120);
        let allow_id = approval.id.clone();
        let deny_id = approval.id.clone();
        let mut buttons = div().flex().flex_row().items_center().flex_wrap().gap_1();
        buttons = buttons.child(action_button(
            format!("quick-approval-allow-{}", approval.id),
            "允许一次",
            ButtonKind::Primary,
            cx.listener(move |this, _, _, cx| {
                this.on_approval_decision(allow_id.clone(), "approve", Some("once"), cx)
            }),
        ));
        buttons = buttons.child(action_button(
            format!("quick-approval-deny-{}", approval.id),
            "拒绝",
            ButtonKind::Danger,
            cx.listener(move |this, _, _, cx| {
                this.on_approval_decision(deny_id.clone(), "deny", None, cx)
            }),
        ));
        buttons = buttons.child(action_button(
            "quick-approval-expand",
            "展开处理",
            ButtonKind::Ghost,
            cx.listener(|this, _, window, cx| this.expand_to_full(window, cx)),
        ));
        let title = if pending.len() > 1 {
            format!("待审批 · {} · 另有 {} 项", approval.tool_name, pending.len() - 1)
        } else {
            format!("待审批 · {}", approval.tool_name)
        };
        Some(
            div()
                .flex()
                .flex_col()
                .gap_1()
                .w_full()
                .px_3()
                .py_2()
                .bg(rgb(0x1c1b14))
                .border_b_1()
                .border_color(rgb(ACCENT))
                .child(
                    div()
                        .text_xs()
                        .text_color(rgb(ACCENT))
                        .child(title),
                )
                .child(
                    div()
                        .whitespace_normal()
                        .text_xs()
                        .text_color(rgb(TEXT))
                        .child(args_text),
                )
                .child(buttons),
        )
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
