use super::*;

impl Launcher {
    pub(crate) fn render_quick(&mut self, cx: &mut Context<Self>) -> Div {
        let online = self.snapshot.online;
        let mut body = div()
            .id("quick-scroll")
            .flex()
            .flex_col()
            .flex_1()
            .min_h(px(0.))
            .w_full()
            .overflow_y_scroll()
            .track_scroll(&self.quick_scroll);
        if !online {
            let reason = self
                .snapshot
                .offline_reason
                .clone()
                .unwrap_or_else(|| "正在连接本地守护进程".into());
            body = body.child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .justify_between()
                    .gap_2()
                    .w_full()
                    .px_3()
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
                            .child(format!("守护进程未连接：{reason}")),
                    )
                    .child(action_button(
                        "quick-retry-offline",
                        "重试",
                        ButtonKind::Ghost,
                        cx.listener(Self::on_reload_settings),
                    )),
            );
        }
        if let Some(error) = self.action_error.clone() {
            body = body.child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .justify_between()
                    .gap_2()
                    .w_full()
                    .px_3()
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
                            .child(selectable_text("quick-action-error", error)),
                    )
                    .child(action_button(
                        "quick-dismiss-error",
                        "知道了",
                        ButtonKind::Ghost,
                        cx.listener(Self::dismiss_error),
                    )),
            );
        }
        if let Some(card) = self.render_quick_approvals(cx) {
            body = body.child(card);
        }
        if let Some(card) = self.render_user_question_bar(cx) {
            body = body.child(card);
        }
        if let Some(bar) = self.render_computer_control_bar(cx) {
            body = body.child(bar);
        }
        body = body.child(self.render_quick_messages(cx));

        div()
            .relative()
            .flex()
            .flex_col()
            .size_full()
            .bg(rgb(BG))
            .text_color(rgb(TEXT))
            .font_family(FONT_UI)
            .key_context("Launcher")
            .track_focus(&self._focus_handle)
            .on_action(cx.listener(Self::on_submit_action))
            .on_action(cx.listener(Self::on_hide_action))
            .on_action(cx.listener(Self::on_copy_selection))
            .on_action(cx.listener(Self::on_emergency_stop_action))
            .child(self.render_quick_header(cx))
            .child(body)
            .child(self.render_quick_composer(cx))
            .child(
                resize_handle("quick-resize-top", ResizeEdge::Top, CursorStyle::ResizeUpDown)
                    .top(px(0.))
                    .left(px(10.))
                    .right(px(10.))
                    .h(px(5.)),
            )
            .child(
                resize_handle(
                    "quick-resize-bottom",
                    ResizeEdge::Bottom,
                    CursorStyle::ResizeUpDown,
                )
                .bottom(px(0.))
                .left(px(10.))
                .right(px(10.))
                .h(px(5.)),
            )
    }

    fn render_quick_header(&mut self, cx: &mut Context<Self>) -> Div {
        let (status_color, status_label) = quick_status(&self.snapshot);
        div()
            .flex()
            .flex_row()
            .items_center()
            .gap_1()
            .h(dp(32.))
            .flex_none()
            .px_2()
            .bg(rgb(0x0d1117))
            .border_b_1()
            .border_color(rgb(BORDER))
            .child(
                div()
                    .id("quick-drag")
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap_2()
                    .flex_1()
                    .min_w(px(0.))
                    .h_full()
                    .px_1()
                    .cursor_pointer()
                    .on_mouse_down(MouseButton::Left, |_, window, _| {
                        begin_window_move(window);
                    })
                    .child(
                        div()
                            .flex_none()
                            .size(dp(7.))
                            .rounded(dp(4.))
                            .bg(rgb(status_color)),
                    )
                    .child(
                        div()
                            .truncate()
                            .text_xs()
                            .text_color(rgb(MUTED))
                            .child(status_label),
                    ),
            )
            .child(action_button(
                "quick-new",
                "新对话",
                ButtonKind::Ghost,
                cx.listener(Self::on_quick_new_session),
            ))
            .child(action_button(
                "quick-expand",
                "展开",
                ButtonKind::Ghost,
                cx.listener(Self::on_expand_click),
            ))
            .child(action_button(
                "quick-quit",
                "退出",
                ButtonKind::Danger,
                cx.listener(Self::on_quit_click),
            ))
            .child(action_button(
                "quick-hide",
                "×",
                ButtonKind::Ghost,
                cx.listener(Self::on_hide_click),
            ))
    }

    fn render_quick_composer(&mut self, cx: &mut Context<Self>) -> Div {
        let active_run = self
            .snapshot
            .detail
            .as_ref()
            .and_then(|detail| detail.latest_run.as_ref())
            .filter(|run| model::run_is_active(run) && !run.cancel_requested);
        div()
            .flex()
            .flex_col()
            .gap_1()
            .flex_none()
            .px_3()
            .py_2()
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
                            .px_2()
                            .py(dp(4.))
                            .rounded(dp(6.))
                            .bg(rgb(INPUT_BG))
                            .border_1()
                            .border_color(rgb(BORDER))
                            .child(self.msg_input.clone()),
                    )
                    .when_some(active_run, |row, _| {
                        row.child(action_button(
                            "quick-cancel",
                            "取消",
                            ButtonKind::Danger,
                            cx.listener(Self::on_cancel_click),
                        ))
                    })
                    .when(active_run.is_none(), |row| {
                        row.child(action_button(
                            "quick-send",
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
                    .child("Enter 发送 · Shift+Enter 换行 · Esc 收起"),
            )
    }

    pub(crate) fn expand_to_full(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.switch_to_full(cx);
        TextInput::focus(&self.msg_input, window, cx);
        cx.notify();
    }

    pub(crate) fn on_expand_click(
        &mut self,
        _: &ClickEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.expand_to_full(window, cx);
    }

    pub(crate) fn on_quick_new_session(
        &mut self,
        _: &ClickEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.action_error = None;
        self.session_menu = None;
        let _ = self.cmd_tx.send(Command::NewSession);
        TextInput::focus(&self.msg_input, window, cx);
        cx.notify();
    }
}
