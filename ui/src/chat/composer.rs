use crate::*;

impl Launcher {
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
                    .flex()
                    .flex_row()
                    .items_center()
                    .justify_between()
                    .gap_2()
                    .w_full()
                    .child(
                        div()
                            .text_xs()
                            .text_color(rgb(MUTED))
                            .child("Enter 换行 · Ctrl+Enter 发送 · Esc 收起窗口"),
                    )
                    .child(action_button(
                        "workspace-open-btn",
                        "工作区",
                        ButtonKind::Ghost,
                        cx.listener(Self::on_workspace_open),
                    )),
            )
    }
}
