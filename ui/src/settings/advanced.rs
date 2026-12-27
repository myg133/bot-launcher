use crate::*;

impl Launcher {
    pub(crate) fn render_settings_advanced(&mut self, cx: &mut Context<Self>) -> Div {
        let mut advanced = div()
            .flex()
            .flex_col()
            .gap_3()
            .w_full()
            .child(toggle_chip(
                "settings-advanced",
                "高级设置（心跳/热键/连接）",
                self.show_advanced_settings,
                cx.listener(|this, _, _, cx| {
                    this.show_advanced_settings = !this.show_advanced_settings;
                    cx.notify();
                }),
            ));
        if self.show_advanced_settings {
            advanced = advanced
                .child(
                    section("心跳与租约").child(
                        div()
                            .flex()
                            .flex_row()
                            .flex_wrap()
                            .gap_3()
                            .w_full()
                            .child(field(
                                "心跳间隔（秒）",
                                self.heartbeat_input.clone(),
                                dp(120.),
                            ))
                            .child(field(
                                "租约秒数（秒）",
                                self.lease_input.clone(),
                                dp(120.),
                            )),
                    )
                    .child(
                        div()
                            .text_xs()
                            .text_color(rgb(MUTED))
                            .whitespace_normal()
                            .child(
                                "心跳至少 1 秒且必须小于租约，租约不超过 3600 秒。模型、Provider 与 API Key 请在「功能中心 → Agent」管理。",
                            ),
                    ),
                )
                .child(
                    section("界面高级").child(
                        div()
                            .flex()
                            .flex_row()
                            .gap_3()
                            .w_full()
                            .child(field(
                                "i3 热键（仅参考，需同步 i3 配置）",
                                self.hotkey_input.clone(),
                                dp(280.),
                            )),
                    ),
                );
            if let Some(payload) = self.snapshot.settings.as_ref() {
                advanced = advanced.child(
                    section("服务信息").child(
                        div()
                            .flex()
                            .flex_col()
                            .gap(dp(2.))
                            .text_xs()
                            .text_color(rgb(MUTED))
                            .child(format!("sidecar: {}", payload.sidecar_url))
                            .child(format!("callback: {}", payload.callback_url))
                            .child(format!("dataDir: {}", payload.data_dir)),
                    ),
                );
            }
        }
        advanced
    }
}
