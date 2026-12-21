use crate::*;

impl Launcher {
    pub(crate) fn render_settings_vision(&mut self, cx: &mut Context<Self>) -> Div {
        let vision_payload = self.vision_payload.clone();
        let mut vision_section = section("本地视觉模型")
            .child(
                div()
                    .flex()
                    .flex_row()
                    .flex_wrap()
                    .items_center()
                    .gap_2()
                    .w_full()
                    .child(toggle_chip(
                        "vision-enabled",
                        "启用本地视觉模型",
                        self.vision_enabled,
                        cx.listener(Self::on_toggle_vision_enabled),
                    ))
                    .child(toggle_chip(
                        "vision-auto-install",
                        "打开时自动安装已选模型",
                        self.vision_auto_install,
                        cx.listener(Self::on_toggle_vision_auto_install),
                    )),
            )
            .child(
                div()
                    .text_xs()
                    .text_color(rgb(MUTED))
                    .whitespace_normal()
                    .child(
                        "打开开关后会保存设置并自动下载/安装已勾选的模型（单项权重 <500MiB）；\
                         也可以直接点击「安装」。模型由 Rust ONNX worker 在本机 CPU 运行，密钥与权重不离开本机。",
                    ),
            );
        if let Some(payload) = vision_payload {
            let worker_state = if payload.worker_available {
                "worker 可用"
            } else {
                "worker 缺失（请构建 visiond/）"
            };
            vision_section = vision_section
                .child(
                    div()
                        .text_xs()
                        .text_color(rgb(MUTED))
                        .whitespace_normal()
                        .child(format!(
                            "{} · {}",
                            worker_state, payload.worker_binary
                        )),
                );
            if let Some(error) = payload.active_error.as_ref() {
                if self.vision_enabled {
                    vision_section = vision_section.child(
                        div()
                            .text_xs()
                            .text_color(rgb(if payload.active_ready { SUCCESS } else { DANGER }))
                            .whitespace_normal()
                            .child(format!("当前检测器：{error}")),
                    );
                }
            } else if self.vision_enabled && payload.active_ready {
                vision_section = vision_section.child(
                    div()
                        .text_xs()
                        .text_color(rgb(SUCCESS))
                        .child("当前检测器已就绪（推理状态在「任务」或 /api/computer/status 查看）"),
                );
            }
            for model in payload.models {
                let selected = self.vision_models.iter().any(|id| id == &model.id);
                let status_text = match model.state.as_str() {
                    "installed" => "已安装",
                    "downloading" => "下载中…",
                    "installing" => "安装中…",
                    "failed" => "安装失败",
                    _ => "未安装",
                };
                let status_color = match model.state.as_str() {
                    "installed" => SUCCESS,
                    "failed" => DANGER,
                    _ => MUTED,
                };
                let select_id = model.id.clone();
                let install_id = model.id.clone();
                let size_mib = model.size_bytes as f64 / 1_048_576.0;
                let mut row = div()
                    .flex()
                    .flex_col()
                    .gap(dp(2.))
                    .w_full()
                    .px(dp(8.))
                    .py(dp(6.))
                    .rounded(dp(6.))
                    .border_1()
                    .border_color(rgb(BORDER))
                    .bg(rgb(CARD))
                    .child(
                        div()
                            .flex()
                            .flex_row()
                            .flex_wrap()
                            .items_center()
                            .gap_2()
                            .w_full()
                            .child(toggle_chip(
                                format!("vision-model-select-{}", model.id),
                                model.title.clone(),
                                selected,
                                cx.listener(move |this, _, _, cx| {
                                    this.toggle_vision_model(select_id.clone(), cx)
                                }),
                            ))
                            .child(
                                div()
                                    .text_xs()
                                    .text_color(rgb(MUTED))
                                    .child(format!("{size_mib:.1} MiB · {}", model.license)),
                            )
                            .child(
                                div()
                                    .text_xs()
                                    .text_color(rgb(status_color))
                                    .child(status_text),
                            )
                            .when(
                                !model.installed
                                    && !matches!(model.state.as_str(), "downloading" | "installing"),
                                |row| {
                                    row.child(action_button(
                                        format!("vision-install-{}", model.id),
                                        if model.state == "failed" { "重试安装" } else { "安装" },
                                        ButtonKind::Primary,
                                        cx.listener(move |this, _, _, cx| {
                                            this.install_vision_model(install_id.clone(), cx)
                                        }),
                                    ))
                                },
                            ),
                    )
                    .child(
                        div()
                            .text_xs()
                            .text_color(rgb(MUTED))
                            .whitespace_normal()
                            .child(model.description.clone()),
                    );
                if let Some(message) = model.message.as_ref() {
                    row = row.child(
                        div()
                            .text_xs()
                            .text_color(rgb(status_color))
                            .whitespace_normal()
                            .child(message.clone()),
                    );
                }
                vision_section = vision_section.child(row);
            }
        } else {
            vision_section = vision_section.child(
                div()
                    .text_xs()
                    .text_color(rgb(MUTED))
                    .child("正在读取本地模型目录…"),
            );
        }
        vision_section
    }
}
