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
                            .child(selectable_text("chat-action-error", error)),
                    )
                    .child(action_button(
                        "dismiss-error",
                        "知道了",
                        ButtonKind::Ghost,
                        cx.listener(Self::dismiss_error),
                    )),
            );
        }
        if let Some(card) = self.render_chat_approvals(cx) {
            view = view.child(card);
        }
        if let Some(card) = self.render_user_question_bar(cx) {
            view = view.child(card);
        }
        if let Some(bar) = self.render_computer_control_bar(cx) {
            view = view.child(bar);
        }
        let active_run = self
            .snapshot
            .detail
            .as_ref()
            .and_then(|detail| detail.latest_run.as_ref())
            .filter(|run| model::run_is_active(run))
            .cloned();
        if let Some(run) = active_run {
            if let Some(bar) = self.render_run_progress(&run, false, cx) {
                view = view.child(bar);
            }
        }
        let switcher = self.render_provider_switcher(cx);
        view = view.child(self.render_messages(cx));
        if let Some(switcher) = switcher {
            view = view.child(switcher);
        }
        view.child(self.render_composer(cx))
    }
}
