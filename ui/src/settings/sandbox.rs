use crate::*;

impl Launcher {
    pub(crate) fn render_settings_sandbox(&mut self, cx: &mut Context<Self>) -> Div {
        section("命令沙箱")
            .child(
                div()
                    .flex()
                    .flex_row()
                    .flex_wrap()
                    .items_center()
                    .gap_2()
                    .w_full()
                    .child(
                        div()
                            .w(dp(42.))
                            .text_xs()
                            .text_color(rgb(MUTED))
                            .child("模式"),
                    )
                    .child(toggle_chip(
                        "sandbox-auto",
                        "auto · 自动",
                        self.sandbox_mode == "auto",
                        cx.listener(|this, _, _, cx| {
                            this.sandbox_mode = "auto".into();
                            this.settings_notice = None;
                            cx.notify();
                        }),
                    ))
                    .child(toggle_chip(
                        "sandbox-bwrap",
                        "bwrap · 强制",
                        self.sandbox_mode == "bwrap",
                        cx.listener(|this, _, _, cx| {
                            this.sandbox_mode = "bwrap".into();
                            this.settings_notice = None;
                            cx.notify();
                        }),
                    ))
                    .child(toggle_chip(
                        "sandbox-seatbelt",
                        "seatbelt · macOS",
                        self.sandbox_mode == "seatbelt",
                        cx.listener(|this, _, _, cx| {
                            this.sandbox_mode = "seatbelt".into();
                            this.settings_notice = None;
                            cx.notify();
                        }),
                    ))
                    .child(toggle_chip(
                        "sandbox-adapter",
                        "adapter · 外部",
                        self.sandbox_mode == "adapter",
                        cx.listener(|this, _, _, cx| {
                            this.sandbox_mode = "adapter".into();
                            this.settings_notice = None;
                            cx.notify();
                        }),
                    ))
                    .child(toggle_chip(
                        "sandbox-off",
                        "off · 关闭",
                        self.sandbox_mode == "off",
                        cx.listener(|this, _, _, cx| {
                            this.sandbox_mode = "off".into();
                            this.sandbox_network = false;
                            this.settings_notice = None;
                            cx.notify();
                        }),
                    )),
            )
            .child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .flex_wrap()
                    .gap_3()
                    .w_full()
                    .when(self.sandbox_mode != "off", |row| {
                        row.child(toggle_chip(
                            "sandbox-network",
                            "允许网络（谨慎）",
                            self.sandbox_network,
                            cx.listener(|this, _, _, cx| {
                                this.sandbox_network = !this.sandbox_network;
                                this.settings_notice = None;
                                cx.notify();
                            }),
                        ))
                        .child(
                            div().text_xs().text_color(rgb(MUTED)).child(
                                if self.sandbox_network {
                                    "已允许沙箱内命令访问网络"
                                } else {
                                    "默认禁用网络"
                                },
                            ),
                        )
                    })
                    .when(self.sandbox_mode == "off", |row| {
                        row.child(
                            div()
                                .text_xs()
                                .text_color(rgb(DANGER))
                                .child("沙箱已关闭：命令直接在主机执行，无法限制网络"),
                        )
                    }),
            )
            .child(
                div()
                    .text_xs()
                    .text_color(rgb(MUTED))
                    .whitespace_normal()
                    .child(
                        "auto：按当前系统自动选择（Linux bwrap / macOS sandbox-exec / 适配器），无可用隔离时直接执行；\
                         bwrap：Linux 强制 bubblewrap；seatbelt：macOS 强制 sandbox-exec；\
                         adapter：使用 BOT_LAUNCHER_SANDBOX_ADAPTER_CMD 或平台适配器命令；off：关闭沙箱，风险最高。",
                    ),
            )
    }
}
