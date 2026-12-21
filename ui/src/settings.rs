use super::*;

impl Launcher {
    pub(crate) fn load_computer_rules(&self) {
        self.api_request("computer_rules", "GET", "/api/computer/app-rules".into(), None);
    }

    pub(crate) fn render_computer_rules(&self, cx: &mut Context<Self>) -> Div {
        let mut panel = section("电脑操作应用规则");
        if let Some(data) = self.computer_rules.as_ref() {
            let env_blocked: Vec<String> = data
                .pointer("/env/blockedApps")
                .and_then(Value::as_array)
                .map(|items| {
                    items
                        .iter()
                        .filter_map(Value::as_str)
                        .map(str::to_string)
                        .collect()
                })
                .unwrap_or_default();
            let env_allowed: Vec<String> = data
                .pointer("/env/allowedApps")
                .and_then(Value::as_array)
                .map(|items| {
                    items
                        .iter()
                        .filter_map(Value::as_str)
                        .map(str::to_string)
                        .collect()
                })
                .unwrap_or_default();
            if !env_blocked.is_empty() || !env_allowed.is_empty() {
                panel = panel.child(
                    div()
                        .text_xs()
                        .text_color(rgb(MUTED))
                        .whitespace_normal()
                        .child(format!(
                            "环境变量（只读）：禁止 [{}] · 仅允许 [{}]",
                            env_blocked.join(", "),
                            env_allowed.join(", ")
                        )),
                );
            }
            let rules = data
                .get("rules")
                .and_then(Value::as_array)
                .cloned()
                .unwrap_or_default();
            if rules.is_empty() {
                panel = panel.child(
                    div()
                        .text_xs()
                        .text_color(rgb(MUTED))
                        .child("尚未配置持久化应用规则；默认不限制应用（仍受权限与前台确认约束）。"),
                );
            } else {
                for rule in rules {
                    let app_id = rule
                        .get("appId")
                        .and_then(Value::as_str)
                        .unwrap_or("")
                        .to_string();
                    if app_id.is_empty() {
                        continue;
                    }
                    let mode = rule
                        .get("mode")
                        .and_then(Value::as_str)
                        .unwrap_or("")
                        .to_string();
                    let (mode_label, mode_color) = if mode == "blocked" {
                        ("禁止", DANGER)
                    } else {
                        ("仅允许", SUCCESS)
                    };
                    let delete_id = app_id.clone();
                    panel = panel.child(
                        div()
                            .flex()
                            .flex_row()
                            .items_center()
                            .justify_between()
                            .gap_2()
                            .w_full()
                            .px_3()
                            .py_2()
                            .rounded(dp(6.))
                            .bg(rgb(CARD))
                            .border_1()
                            .border_color(rgb(BORDER))
                            .child(
                                div()
                                    .flex_1()
                                    .min_w(px(0.))
                                    .truncate()
                                    .text_sm()
                                    .text_color(rgb(TEXT))
                                    .child(app_id.clone()),
                            )
                            .child(
                                div()
                                    .flex_none()
                                    .text_xs()
                                    .text_color(rgb(mode_color))
                                    .child(mode_label),
                            )
                            .child(action_button(
                                format!("computer-rule-delete-{app_id}"),
                                "删除",
                                ButtonKind::Danger,
                                cx.listener(move |this, _, _, cx| {
                                    this.api_request(
                                        "computer_rule_mutation",
                                        "DELETE",
                                        format!(
                                            "/api/computer/app-rules/{}",
                                            url_encode_segment(&delete_id)
                                        ),
                                        None,
                                    );
                                    cx.notify();
                                }),
                            )),
                    );
                }
            }
        } else {
            panel = panel.child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap_2()
                    .child(
                        div()
                            .text_xs()
                            .text_color(rgb(MUTED))
                            .child("规则尚未加载或加载中…"),
                    )
                    .child(action_button(
                        "computer-rules-reload",
                        "重试",
                        ButtonKind::Ghost,
                        cx.listener(|this, _, _, cx| {
                            this.load_computer_rules();
                            cx.notify();
                        }),
                    )),
            );
        }
        panel = panel.child(
            div()
                .flex()
                .flex_row()
                .flex_wrap()
                .items_end()
                .gap_2()
                .w_full()
                .child(field(
                    "应用 ID / 包名（如 firefox）",
                    self.computer_rule_app.clone(),
                    dp(230.),
                ))
                .child(action_button(
                    "computer-rule-block",
                    "禁止该应用",
                    ButtonKind::Danger,
                    cx.listener(|this, _, _, cx| {
                        let app_id = TextInput::value(&this.computer_rule_app, cx)
                            .trim()
                            .to_string();
                        if app_id.is_empty() {
                            this.action_error = Some("请输入应用 ID 或包名".into());
                        } else {
                            this.action_error = None;
                            this.api_request(
                                "computer_rule_mutation",
                                "PUT",
                                format!(
                                    "/api/computer/app-rules/{}",
                                    url_encode_segment(&app_id)
                                ),
                                Some(json!({"mode": "blocked"})),
                            );
                        }
                        cx.notify();
                    }),
                ))
                .child(action_button(
                    "computer-rule-allow",
                    "仅允许该应用",
                    ButtonKind::Ghost,
                    cx.listener(|this, _, _, cx| {
                        let app_id = TextInput::value(&this.computer_rule_app, cx)
                            .trim()
                            .to_string();
                        if app_id.is_empty() {
                            this.action_error = Some("请输入应用 ID 或包名".into());
                        } else {
                            this.action_error = None;
                            this.api_request(
                                "computer_rule_mutation",
                                "PUT",
                                format!(
                                    "/api/computer/app-rules/{}",
                                    url_encode_segment(&app_id)
                                ),
                                Some(json!({"mode": "allowed"})),
                            );
                        }
                        cx.notify();
                    }),
                )),
        );
        panel.child(
            div()
                .text_xs()
                .text_color(rgb(MUTED))
                .whitespace_normal()
                .child("禁止规则优先于允许规则；应用规则作用于 open_app、pointer、keys、ui_action 等带目标应用的操作。"),
        )
    }

    pub(crate) fn render_security_presets(&self, total_tools: usize, cx: &mut Context<Self>) -> Div {
        let presets = self
            .snapshot
            .settings
            .as_ref()
            .map(|payload| payload.security_presets.clone())
            .unwrap_or_default();
        let active = if self.security_preset.trim().is_empty() {
            "custom"
        } else {
            self.security_preset.trim()
        };
        let mut section_div = section("安全等级").child(
            div()
                .text_xs()
                .text_color(rgb(MUTED))
                .whitespace_normal()
                .child(
                    "一键配置全部能力权限与 MCP 策略；单独修改下方任一工具会切换为「自定义」。危险命令、敏感配置、域名白名单、沙箱与前台确认始终生效。",
                ),
        );
        if active == "custom" {
            section_div = section_div.child(
                div()
                    .px_3()
                    .py_2()
                    .rounded(dp(6.))
                    .bg(rgb(0x2b2320))
                    .border_1()
                    .border_color(rgb(ACCENT))
                    .text_xs()
                    .text_color(rgb(ACCENT))
                    .child("当前：自定义（逐项权限）"),
            );
        }
        for preset in presets {
            let preset_id = preset.id.clone();
            let is_active = active == preset.id;
            let risk_color = match preset.risk.as_str() {
                "高" => DANGER,
                "中高" => ACCENT,
                _ => MUTED,
            };
            let mcp_label = match preset.mcp_permission.as_str() {
                "never" => "MCP 禁用",
                "ask" => "MCP 变更需确认",
                "always" => "MCP 全自动",
                _ => "MCP 默认",
            };
            let title = format!(
                "{}{} · 允许 {}/{} · 自动批准 {}",
                if is_active { "✓ " } else { "" },
                preset.label,
                preset.allowed_count,
                total_tools,
                preset.auto_count
            );
            let meta = format!(
                "风险 {} · {}{}",
                preset.risk,
                mcp_label,
                if preset.recommended { " · 推荐" } else { "" }
            );
            section_div = section_div.child(
                div()
                    .id(format!("security-preset-{}", preset.id))
                    .flex()
                    .flex_col()
                    .gap_1()
                    .w_full()
                    .px_3()
                    .py_2()
                    .rounded(dp(6.))
                    .bg(rgb(if is_active { 0x232c3a } else { CARD }))
                    .border_1()
                    .border_color(rgb(if is_active { ACCENT } else { BORDER }))
                    .cursor_pointer()
                    .hover(|style| style.opacity(0.88))
                    .active(|style| style.opacity(0.72))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.apply_security_preset(preset_id.clone(), cx)
                    }))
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
                                    .text_sm()
                                    .text_color(rgb(if is_active { ACCENT } else { TEXT }))
                                    .child(title),
                            )
                            .child(
                                div()
                                    .flex_none()
                                    .text_xs()
                                    .text_color(rgb(risk_color))
                                    .child(meta),
                            ),
                    )
                    .child(
                        div()
                            .whitespace_normal()
                            .text_xs()
                            .text_color(rgb(MUTED))
                            .child(preset.description),
                    ),
            );
        }
        section_div
    }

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
            section("运行")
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
                ),
        );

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
        body = body.child(vision_section);

        body = body.child(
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
                             adapter：使用 PIBOT_SANDBOX_ADAPTER_CMD 或平台适配器命令；off：关闭沙箱，风险最高。",
                        ),
                ),
        );

        let total_available = self
            .snapshot
            .settings
            .as_ref()
            .map(|payload| payload.tools.len())
            .unwrap_or(0);
        body = body.child(self.render_security_presets(total_available, cx));

        let tools: Vec<ToolInfo> = self
            .snapshot
            .settings
            .as_ref()
            .map(|payload| payload.tools.clone())
            .unwrap_or_default();
        let total_tools = tools.len();
        let allowed_count = self.allowed_tools.len();
        let auto_count = self.auto_approve_tools.len();
        let denied_count = tools
            .iter()
            .filter(|tool| {
                !self.allowed_tools.contains(&tool.name)
                    && !self.auto_approve_tools.contains(&tool.name)
            })
            .count();
        let mut policy = section("工具权限（逐项覆盖）").child(
            div()
                .text_xs()
                .text_color(rgb(MUTED))
                .child(format!(
                    "当前允许 {allowed_count}/{total_tools} · 自动批准 {auto_count} · 拒绝 {denied_count}；自动批准仅对变更类工具有效，开启会自动加入允许列表；拒绝会从允许和自动批准中移除。"
                )),
        );
        policy = policy.child(
            div()
                .flex()
                .flex_row()
                .flex_wrap()
                .items_center()
                .gap_2()
                .w_full()
                .child(
                    div()
                        .w(dp(72.))
                        .text_xs()
                        .text_color(rgb(MUTED))
                        .child("MCP 工具"),
                )
                .child(toggle_chip(
                    "mcp-permission-never",
                    "禁用",
                    self.mcp_permission == "never",
                    cx.listener(|this, _, _, cx| this.set_mcp_permission("never", cx)),
                ))
                .child(toggle_chip(
                    "mcp-permission-ask",
                    "只读自动 / 变更审批",
                    self.mcp_permission == "ask",
                    cx.listener(|this, _, _, cx| this.set_mcp_permission("ask", cx)),
                ))
                .child(toggle_chip(
                    "mcp-permission-always",
                    "全部自动",
                    self.mcp_permission == "always",
                    cx.listener(|this, _, _, cx| this.set_mcp_permission("always", cx)),
                ))
                .child(action_button(
                    "settings-category-toggle",
                    if self.show_category_permissions {
                        "收起类别覆盖"
                    } else {
                        "展开类别覆盖（8 类）"
                    },
                    ButtonKind::Ghost,
                    cx.listener(|this, _, _, cx| {
                        this.show_category_permissions = !this.show_category_permissions;
                        cx.notify();
                    }),
                )),
        );
        if self.show_category_permissions {
            let mut categories = div().flex().flex_col().gap_1().w_full().child(
                div().text_xs().text_color(rgb(MUTED)).whitespace_normal().child(
                    "类别覆盖优先于逐项允许/自动批准；默认表示沿用逐项策略，自动 = always，询问 = ask（每次确认），拒绝 = never。",
                ),
            );
            for (key, label) in PERMISSION_CATEGORIES {
                let current = self
                    .category_permissions
                    .get(key)
                    .map(String::as_str)
                    .unwrap_or("");
                categories = categories.child(
                    div()
                        .flex()
                        .flex_row()
                        .flex_wrap()
                        .items_center()
                        .gap_2()
                        .w_full()
                        .child(
                            div()
                                .w(dp(128.))
                                .text_xs()
                                .text_color(rgb(TEXT))
                                .child(format!("{label} · {key}")),
                        )
                        .child(toggle_chip(
                            format!("category-{key}-default"),
                            "默认",
                            current.is_empty(),
                            cx.listener(move |this, _, _, cx| {
                                this.set_category_permission(key, "inherit", cx)
                            }),
                        ))
                        .child(toggle_chip(
                            format!("category-{key}-always"),
                            "自动",
                            current == "always",
                            cx.listener(move |this, _, _, cx| {
                                this.set_category_permission(key, "always", cx)
                            }),
                        ))
                        .child(toggle_chip(
                            format!("category-{key}-ask"),
                            "询问",
                            current == "ask",
                            cx.listener(move |this, _, _, cx| {
                                this.set_category_permission(key, "ask", cx)
                            }),
                        ))
                        .child(toggle_chip(
                            format!("category-{key}-never"),
                            "拒绝",
                            current == "never",
                            cx.listener(move |this, _, _, cx| {
                                this.set_category_permission(key, "never", cx)
                            }),
                        )),
                );
            }
            policy = policy.child(categories);
        }
        if tools.is_empty() {
            policy = policy.child(
                div()
                    .text_xs()
                    .text_color(rgb(MUTED))
                    .child("暂无可配置工具（需要先连接守护进程）。"),
            );
        } else {
            policy = policy.child(
                div()
                    .flex()
                    .flex_row()
                    .flex_wrap()
                    .items_center()
                    .gap_2()
                    .w_full()
                    .child(action_button(
                        "settings-all-tools",
                        if self.show_all_tools {
                            "收起逐项工具权限".to_string()
                        } else {
                            format!("展开逐项工具权限（{total_tools} 项）")
                        },
                        ButtonKind::Ghost,
                        cx.listener(|this, _, _, cx| {
                            this.show_all_tools = !this.show_all_tools;
                            cx.notify();
                        }),
                    ))
                    .child(
                        div()
                            .flex_1()
                            .min_w(px(0.))
                            .text_xs()
                            .text_color(rgb(MUTED))
                            .whitespace_normal()
                            .child(if self.show_all_tools {
                                format!("全部 {total_tools} 个工具（逐项编辑会切换为自定义安全等级）")
                            } else {
                                format!("默认收起，避免 100+ 项刷屏；可先用上方安全等级覆盖")
                            }),
                    ),
            );
            if self.show_all_tools {
                for tool in tools {
                let name = tool.name.clone();
                let allowed = self.allowed_tools.contains(&name);
                let auto = self.auto_approve_tools.contains(&name);
                let denied = !allowed && !auto;
                let title = if tool.title.trim().is_empty() {
                    tool.name.clone()
                } else {
                    format!("{} · {}", tool.title, tool.name)
                };
                let deny_name = name.clone();
                let allow_name = name.clone();
                let auto_name = name.clone();
                policy = policy.child(
                    div()
                        .flex()
                        .flex_row()
                        .items_center()
                        .justify_between()
                        .gap_3()
                        .w_full()
                        .px_3()
                        .py_2()
                        .rounded(dp(6.))
                        .bg(rgb(CARD))
                        .border_1()
                        .border_color(rgb(BORDER))
                        .child(
                            div()
                                .flex()
                                .flex_col()
                                .gap_1()
                                .flex_1()
                                .min_w(px(0.))
                                .child(
                                    div()
                                        .flex()
                                        .flex_row()
                                        .items_center()
                                        .gap_2()
                                        .child(
                                            div()
                                                .text_sm()
                                                .text_color(rgb(TEXT))
                                                .child(title),
                                        )
                                        .when(tool.mutating, |row| {
                                            row.child(
                                                div()
                                                    .px(dp(5.))
                                                    .py(dp(1.))
                                                    .rounded(dp(3.))
                                                    .bg(rgb(0x2b2320))
                                                    .text_size(dp(10.))
                                                    .text_color(rgb(ACCENT))
                                                    .child("变更"),
                                            )
                                        }),
                                )
                                .child(
                                    div()
                                        .whitespace_normal()
                                        .text_xs()
                                        .text_color(rgb(MUTED))
                                        .child(tool.description.clone()),
                                ),
                        )
                        .child(
                            div()
                                .flex()
                                .flex_row()
                                .items_center()
                                .gap_2()
                                .flex_none()
                                .child(policy_chip(
                                    format!("deny-{}", name),
                                    "拒绝",
                                    denied,
                                    true,
                                    cx.listener(move |this, _, _, cx| {
                                        this.set_tool_policy(deny_name.clone(), "deny", cx)
                                    }),
                                ))
                                .child(policy_chip(
                                    format!("allow-{}", name),
                                    "允许",
                                    allowed && !auto,
                                    false,
                                    cx.listener(move |this, _, _, cx| {
                                        this.set_tool_policy(allow_name.clone(), "allow", cx)
                                    }),
                                ))
                                .child(policy_chip(
                                    format!("auto-{}", name),
                                    "自动批准",
                                    auto,
                                    false,
                                    cx.listener(move |this, _, _, cx| {
                                        this.set_tool_policy(auto_name.clone(), "auto", cx)
                                    }),
                                )),
                        ),
                );
                }
            }
        }
        body = body.child(policy);

        body = body.child(
            section("界面")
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
                                .child("缩放"),
                        )
                        .child(toggle_chip(
                            "ui-scale-090",
                            "紧凑 0.9x",
                            (self.ui_scale - 0.9).abs() < 0.01,
                            cx.listener(|this, _, _, cx| {
                                this.ui_scale = 0.9;
                                this.settings_notice = None;
                                cx.notify();
                            }),
                        ))
                        .child(toggle_chip(
                            "ui-scale-100",
                            "标准 1.0x",
                            (self.ui_scale - 1.0).abs() < 0.01,
                            cx.listener(|this, _, _, cx| {
                                this.ui_scale = 1.0;
                                this.settings_notice = None;
                                cx.notify();
                            }),
                        ))
                        .child(toggle_chip(
                            "ui-scale-115",
                            "舒适 1.15x",
                            (self.ui_scale - 1.15).abs() < 0.01,
                            cx.listener(|this, _, _, cx| {
                                this.ui_scale = 1.15;
                                this.settings_notice = None;
                                cx.notify();
                            }),
                        ))
                        .child(toggle_chip(
                            "ui-scale-130",
                            "大 1.3x",
                            (self.ui_scale - 1.3).abs() < 0.01,
                            cx.listener(|this, _, _, cx| {
                                this.ui_scale = 1.3;
                                this.settings_notice = None;
                                cx.notify();
                            }),
                        )),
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
                            "窗口宽度（360–2400）",
                            self.width_input.clone(),
                            dp(158.),
                        ))
                        .child(field(
                            "窗口高度（240–1600）",
                            self.height_input.clone(),
                            dp(158.),
                        ))
                        .child(action_button(
                            "size-compact",
                            "紧凑 600×420",
                            ButtonKind::Ghost,
                            cx.listener(|this, _, _, cx| {
                                TextInput::set_value(&this.width_input, "600", cx);
                                TextInput::set_value(&this.height_input, "420", cx);
                                this.settings_notice = None;
                                cx.notify();
                            }),
                        ))
                        .child(action_button(
                            "size-standard",
                            "标准 680×460",
                            ButtonKind::Ghost,
                            cx.listener(|this, _, _, cx| {
                                TextInput::set_value(&this.width_input, "680", cx);
                                TextInput::set_value(&this.height_input, "460", cx);
                                this.settings_notice = None;
                                cx.notify();
                            }),
                        ))
                        .child(action_button(
                            "size-wide",
                            "宽屏 860×560",
                            ButtonKind::Ghost,
                            cx.listener(|this, _, _, cx| {
                                TextInput::set_value(&this.width_input, "860", cx);
                                TextInput::set_value(&this.height_input, "560", cx);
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
                            "缩放调整文字、控件与间距；窗口宽高保存后立即应用，也可在 i3 中手动调整尺寸。",
                        ),
                ),
        );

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
                                "通常留空模型字段，由本机 pi 配置提供；Token 仅从环境变量读取，不落盘、不写日志。\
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
        body = body.child(advanced);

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
