use crate::*;

impl Launcher {
    pub(crate) fn render_settings_runtime(&mut self, cx: &mut Context<Self>) -> Div {
        let engines = self.engines.clone();
        let mut panel = section("运行")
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
                            .child("引擎"),
                    )
                    .child(toggle_chip(
                        "engine-pi",
                        "pi · 真实模型",
                        self.engine == "pi",
                        cx.listener(|this, _, _, cx| {
                            this.engine = "pi".into();
                            this.settings_notice = None;
                            cx.notify();
                        }),
                    ))
                    .child(toggle_chip(
                        "engine-fake",
                        "fake · 本地假引擎",
                        self.engine == "fake",
                        cx.listener(|this, _, _, cx| {
                            this.engine = "fake".into();
                            this.settings_notice = None;
                            cx.notify();
                        }),
                    ))
                    .when(
                        !self.engine.trim().is_empty()
                            && !matches!(self.engine.as_str(), "pi" | "fake"),
                        |row| {
                            row.child(
                                div()
                                    .px_2()
                                    .py(dp(4.))
                                    .rounded(dp(4.))
                                    .border_1()
                                    .border_color(rgb(ACCENT))
                                    .text_xs()
                                    .text_color(rgb(ACCENT))
                                    .child(format!("当前: {}", self.engine)),
                            )
                        },
                    ),
            )
            .child(
                div()
                    .flex()
                    .flex_row()
                    .flex_wrap()
                    .items_end()
                    .gap_2()
                    .w_full()
                    .child(field(
                        "单次运行超时（秒）",
                        self.budget_input.clone(),
                        dp(170.),
                    ))
                    .child(action_button(
                        "budget-60",
                        "60 秒",
                        ButtonKind::Ghost,
                        cx.listener(|this, _, _, cx| {
                            TextInput::set_value(&this.budget_input, "60", cx);
                            this.settings_notice = None;
                            cx.notify();
                        }),
                    ))
                    .child(action_button(
                        "budget-180",
                        "180 秒",
                        ButtonKind::Ghost,
                        cx.listener(|this, _, _, cx| {
                            TextInput::set_value(&this.budget_input, "180", cx);
                            this.settings_notice = None;
                            cx.notify();
                        }),
                    ))
                    .child(action_button(
                        "budget-300",
                        "300 秒",
                        ButtonKind::Ghost,
                        cx.listener(|this, _, _, cx| {
                            TextInput::set_value(&this.budget_input, "300", cx);
                            this.settings_notice = None;
                            cx.notify();
                        }),
                    )),
            )
            .child(
                div()
                    .text_xs()
                    .text_color(rgb(MUTED))
                    .whitespace_normal()
                    .child(
                        "pi 使用本机 pi 配置的模型与凭据；fake 仅用于本地测试。\
                         超时范围 5–86400 秒，超时后自动终止运行。",
                    ),
            )
            .child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap_2()
                    .w_full()
                    .child(action_button(
                        "engine-refresh",
                        "刷新引擎",
                        ButtonKind::Ghost,
                        cx.listener(|this, _, _, cx| this.refresh_engines(cx)),
                    ))
                    .child(
                        div()
                            .text_xs()
                            .text_color(rgb(MUTED))
                            .whitespace_normal()
                            .child("sidecar 本地检测引擎 CLI 可用性与版本"),
                    ),
            );
        if engines.is_empty() {
            panel = panel.child(
                div()
                    .text_xs()
                    .text_color(rgb(MUTED))
                    .whitespace_normal()
                    .child("尚未读取到引擎能力，点击「刷新引擎」重试。"),
            );
        } else {
            for engine in engines {
                let selected = engine.name == self.engine;
                let status_text = if engine.available {
                    match engine.version.as_deref() {
                        Some(version) => format!("可用 · {version}"),
                        None => "可用".into(),
                    }
                } else {
                    format!(
                        "不可用 · {}",
                        engine.unavailable_reason.as_deref().unwrap_or("原因未知")
                    )
                };
                let mut meta_parts = Vec::new();
                if let Some(parser) = engine.parser.as_deref() {
                    meta_parts.push(format!("parser={parser}"));
                }
                if let Some(source) = engine.model_source.as_deref() {
                    meta_parts.push(format!("modelSource={source}"));
                }
                let mut row = div()
                    .flex()
                    .flex_row()
                    .flex_wrap()
                    .items_center()
                    .gap_2()
                    .w_full()
                    .child(
                        div()
                            .min_w(px(74.))
                            .text_xs()
                            .text_color(rgb(if selected { ACCENT } else { TEXT }))
                            .child(if selected {
                                format!("● {}", engine.name)
                            } else {
                                engine.name
                            }),
                    )
                    .child(
                        div()
                            .text_xs()
                            .text_color(rgb(if engine.available { SUCCESS } else { DANGER }))
                            .whitespace_normal()
                            .child(status_text),
                    );
                if !meta_parts.is_empty() {
                    row = row.child(
                        div()
                            .text_xs()
                            .text_color(rgb(MUTED))
                            .child(meta_parts.join(" · ")),
                    );
                }
                panel = panel.child(row);
            }
        }
        panel
    }

    pub(crate) fn refresh_engines(&mut self, cx: &mut Context<Self>) {
        self.settings_notice = Some("正在刷新引擎…".into());
        self.settings_error = None;
        let _ = self.cmd_tx.send(Command::Api {
            tag: "engines_refresh".into(),
            method: "POST".into(),
            path: "/api/engines/refresh".into(),
            body: None,
        });
        cx.notify();
    }
}
