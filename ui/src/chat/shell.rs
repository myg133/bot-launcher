use crate::*;

impl Launcher {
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
}
