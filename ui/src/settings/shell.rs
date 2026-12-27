use crate::*;

impl Launcher {
    pub(crate) fn render_settings(&mut self, cx: &mut Context<Self>) -> Div {
        let mut body = div().flex().flex_col().gap_4().w_full().px_4().py_4();
        if !self.snapshot.online {
            body = body.child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .justify_between()
                    .gap_2()
                    .child(
                        div()
                            .flex_1()
                            .text_xs()
                            .text_color(rgb(DANGER))
                            .child("本地守护进程未连接，设置不可用。"),
                    )
                    .child(action_button(
                        "settings-retry",
                        "重试",
                        ButtonKind::Ghost,
                        cx.listener(Self::on_reload_settings),
                    )),
            );
        }
        if let Some(error) = self.settings_error.clone() {
            body = body.child(banner(error, DANGER));
        }
        if let Some(notice) = self.settings_notice.clone() {
            body = body.child(banner(notice, SUCCESS));
        }

        body = body.child(
            div()
                .text_xs()
                .text_color(rgb(MUTED))
                .whitespace_normal()
                .child("模型、Provider 与 API Key 统一在「功能中心 → Agent」管理；模型切换也可在对话顶部完成。本页只保留运行引擎、安全、界面、视觉与高级运行参数。"),
        );
        body = body.child(self.render_settings_runtime(cx));

        let total_available = self
            .snapshot
            .settings
            .as_ref()
            .map(|payload| payload.tools.len())
            .unwrap_or(0);
        body = body.child(self.render_security_presets(total_available, cx));
        body = body.child(self.render_settings_sandbox(cx));
        body = body.child(self.render_settings_policy(cx));
        body = body.child(self.render_settings_ui(cx));
        body = body.child(self.render_settings_vision(cx));
        body = body.child(self.render_settings_advanced(cx));

        body = body.child(
            div()
                .flex()
                .flex_row()
                .items_center()
                .gap_2()
                .child(action_button(
                    "settings-save",
                    "保存设置",
                    ButtonKind::Primary,
                    cx.listener(Self::on_save_settings),
                ))
                .child(action_button(
                    "settings-reload",
                    "重新读取",
                    ButtonKind::Ghost,
                    cx.listener(Self::on_reload_settings),
                )),
        );

        div()
            .flex()
            .flex_col()
            .flex_1()
            .min_w(px(0.))
            .min_h(px(0.))
            .child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .justify_between()
                    .flex_none()
                    .px_4()
                    .py_3()
                    .border_b_1()
                    .border_color(rgb(BORDER))
                    .child(div().text_size(dp(15.)).text_color(rgb(TEXT)).child("设置")),
            )
            .child(
                div()
                    .id("settings-scroll")
                    .flex_1()
                    .min_h(px(0.))
                    .overflow_y_scroll()
                    .child(body),
            )
    }
}
