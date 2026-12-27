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
                "高级设置（模型/心跳/热键/连接）",
                self.show_advanced_settings,
                cx.listener(|this, _, _, cx| {
                    this.show_advanced_settings = !this.show_advanced_settings;
                    cx.notify();
                }),
            ));
        if self.show_advanced_settings {
            advanced = advanced
                .child(
                    section("高级运行设置").child(
                        div()
                            .flex()
                            .flex_row()
                            .flex_wrap()
                            .gap_3()
                            .w_full()
                            .child(field(
                                "模型 ID（可选）",
                                self.model_id_input.clone(),
                                dp(180.),
                            ))
                            .child(field(
                                "Base URL（可选）",
                                self.base_url_input.clone(),
                                dp(220.),
                            ))
                            .child(field(
                                "Token 环境变量名（可选）",
                                self.token_env_input.clone(),
                                dp(180.),
                            ))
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
                                "模型 ID 留空时由本机 pi 配置提供；可填 provider/model 覆盖当前会话模型，也可在「功能中心 → Agent」配置多个 Provider 后在聊天顶部切换。Token 名称从本地加密密钥库或环境变量读取；真实 API Key 只在 platformd 内部使用，不下发给 sidecar，也不写日志。\
                                 心跳至少 1 秒且必须小于租约，租约不超过 3600 秒。",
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
