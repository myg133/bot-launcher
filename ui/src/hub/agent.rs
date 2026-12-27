use crate::*;

impl Launcher {
    pub(crate) fn render_agent_engines(&mut self, cx: &mut Context<Self>) -> Div {
        let engines = self.engines.clone();
        let raw_default = self.engine.trim().to_string();
        let current_default = if raw_default.is_empty() || raw_default == "fake" {
            None
        } else {
            Some(raw_default)
        };
        let available_count = engines.iter().filter(|engine| engine.available).count();
        let default_label = current_default.as_deref().unwrap_or("未设置");
        let mut section = div()
            .flex()
            .flex_col()
            .gap_2()
            .w_full()
            .child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .justify_between()
                    .gap_2()
                    .w_full()
                    .child(
                        div().flex_1().min_w(px(0.)).child(agent_section(
                            "本地引擎（sidecar）",
                            &format!(
                                "当前默认: {} · 可用 {} / 共 {} · 与设置页引擎探测一致",
                                default_label,
                                available_count,
                                engines.len()
                            ),
                        )),
                    )
                    .child(action_button(
                        "agent-engine-refresh",
                        "刷新引擎",
                        ButtonKind::Ghost,
                        cx.listener(|this, _, _, cx| this.refresh_hub_engines(cx)),
                    )),
            );
        if engines.is_empty() {
            section = section.child(
                div()
                    .text_xs()
                    .text_color(rgb(MUTED))
                    .whitespace_normal()
                    .child("尚未读取到引擎能力；点击「刷新引擎」探测本机 pi / omp / mcode 等 CLI。"),
            );
            return section;
        }
        for engine in engines {
            let name = engine.name.clone();
            let is_default = current_default.as_deref() == Some(name.as_str());
            let mut title_row = div()
                .flex()
                .flex_row()
                .items_center()
                .gap_2()
                .w_full()
                .child(
                    div()
                        .flex_1()
                        .min_w(px(0.))
                        .truncate()
                        .text_sm()
                        .text_color(rgb(TEXT))
                        .child(short_text(&one_line(&name), 80)),
                );
            if is_default {
                title_row = title_row.child(agent_badge("默认", ACCENT));
            }
            title_row = title_row.child(if engine.available {
                agent_badge("可用", SUCCESS)
            } else {
                agent_badge("不可用", DANGER)
            });
            let mut meta_parts = Vec::new();
            if let Some(version) = engine.version.as_deref() {
                meta_parts.push(format!("version={version}"));
            }
            if let Some(parser) = engine.parser.as_deref() {
                meta_parts.push(format!("parser={parser}"));
            }
            if let Some(model_source) = engine.model_source.as_deref() {
                meta_parts.push(format!("modelSource={model_source}"));
            }
            if let Some(source) = engine.source.as_deref() {
                meta_parts.push(format!("source={source}"));
            }
            let mut capabilities = Vec::new();
            if engine.supports_attachments == Some(true) {
                capabilities.push("attachments".to_string());
            }
            if engine.supports_mcp == Some(true) {
                capabilities.push("mcp".to_string());
            }
            if !capabilities.is_empty() {
                meta_parts.push(format!("支持: {}", capabilities.join(", ")));
            }
            if let Some(executable) = engine.executable.as_deref() {
                meta_parts.push(format!("executable={executable}"));
            }
            let mut card = div()
                .flex()
                .flex_col()
                .gap_1()
                .w_full()
                .px_3()
                .py_2()
                .rounded(dp(6.))
                .bg(rgb(CARD))
                .border_1()
                .border_color(rgb(BORDER))
                .child(title_row);
            if !meta_parts.is_empty() {
                card = card.child(
                    div()
                        .text_xs()
                        .text_color(rgb(MUTED))
                        .whitespace_normal()
                        .child(short_text(&one_line(&meta_parts.join(" · ")), 220)),
                );
            }
            if !engine.available {
                card = card.child(
                    div()
                        .text_xs()
                        .text_color(rgb(DANGER))
                        .whitespace_normal()
                        .child(short_text(
                            &one_line(
                                engine
                                    .unavailable_reason
                                    .as_deref()
                                    .unwrap_or("不可用原因未知"),
                            ),
                            200,
                        )),
                );
            } else if !is_default {
                let target = name.clone();
                card = card.child(div().flex().flex_row().gap_1().child(action_button(
                    format!("agent-engine-default-{name}"),
                    "设为默认",
                    ButtonKind::Ghost,
                    cx.listener(move |this, _, _, cx| {
                        this.set_default_engine(target.clone(), cx)
                    }),
                )));
            }
            section = section.child(card);
        }
        section
    }

    pub(crate) fn render_hub_agent(&mut self, cx: &mut Context<Self>) -> Stateful<Div> {
        let mut list = div().flex().flex_col().gap_3().w_full().px_4().py_3();
        if self.show_hub_form {
            let form = self.render_agent_form(self.hub_tab == HubTab::Models, cx);
            list = list.child(form);
        }
        if self.hub_data.is_none() {
            list = list.child(
                div()
                    .py_4()
                    .text_sm()
                    .text_color(rgb(MUTED))
                    .child(if self.hub_tab == HubTab::Models {
                        "加载模型配置…"
                    } else {
                        "加载 Agent Provider 数据…"
                    }),
            );
            return div()
                .id("hub-agent-scroll")
                .flex()
                .flex_col()
                .flex_1()
                .min_h(px(0.))
                .track_scroll(&self.hub_agent_scroll)
                .overflow_y_scroll()
                .child(list);
        }
        let data = self.hub_data.clone().unwrap_or_else(|| json!({}));
        let text_of = |value: &Value, key: &str| {
            value
                .get(key)
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string()
        };
        let selected_id = data
            .get("selectedProviderId")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();
        let default_model = data
            .get("defaultModel")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();

        if self.hub_tab == HubTab::Models {
            if let Some(edit_name) = self.secret_edit_name.clone() {
                list = list.child(
                    form_panel()
                        .child(
                            div()
                                .text_xs()
                                .text_color(rgb(MUTED))
                                .child(format!("更新 API Key：{edit_name}")),
                        )
                        .child(field_stretch(
                            "新的 API Key（加密保存，不回显）",
                            self.secret_edit_input.clone(),
                        ))
                        .child(
                            div()
                                .flex()
                                .flex_row()
                                .items_center()
                                .gap_2()
                                .child(action_button(
                                    "secret-update-save",
                                    "保存",
                                    ButtonKind::Primary,
                                    cx.listener(Self::on_update_secret),
                                ))
                                .child(action_button(
                                    "secret-update-cancel",
                                    "取消",
                                    ButtonKind::Ghost,
                                    cx.listener(Self::cancel_update_secret),
                                )),
                        ),
                );
            }
        }

        if self.hub_tab == HubTab::Agent {
            list = list.child(self.render_agent_engines(cx));
        }

        // ── 模型 Provider ──
        if self.hub_tab == HubTab::Models {
        let providers = data
            .get("providers")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
        let selected_name = providers
            .iter()
            .find(|provider| text_of(provider, "id") == selected_id)
            .map(|provider| text_of(provider, "name"))
            .filter(|name| !name.is_empty())
            .unwrap_or_else(|| {
                if selected_id.is_empty() {
                    "未设置".to_string()
                } else {
                    selected_id.clone()
                }
            });
        list = list.child(agent_section(
            "模型 Provider",
            &format!(
                "当前默认: {} · 默认模型: {} · 共 {} 个",
                selected_name,
                if default_model.is_empty() {
                    "跟随 Provider"
                } else {
                    default_model.as_str()
                },
                providers.len()
            ),
        ));
        if providers.is_empty() {
            list = list.child(
                div()
                    .text_xs()
                    .text_color(rgb(MUTED))
                    .whitespace_normal()
                    .child("暂无模型 Provider。点击右上角「新增」选择 OpenAI / Anthropic / DeepSeek / OpenRouter / Ollama 等预设，或填写自定义兼容服务。"),
            );
        }
        let secret_entries = data
            .pointer("/secrets/entries")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
        let secret_names: Vec<String> = secret_entries
            .iter()
            .filter_map(|secret| secret.get("name").and_then(Value::as_str))
            .map(str::to_string)
            .collect();
        for provider in providers {
            let id = text_of(&provider, "id");
            let name = text_of(&provider, "name");
            let kind = text_of(&provider, "kind");
            let base_url = text_of(&provider, "baseUrl");
            let token_env = text_of(&provider, "tokenEnv");
            let provider_default_model = text_of(&provider, "defaultModel");
            let key_missing = !token_env.is_empty()
                && !secret_names.iter().any(|name| name == &token_env);
            let enabled = provider
                .get("enabled")
                .and_then(Value::as_bool)
                .unwrap_or(true);
            let price_in = provider
                .get("inputPriceMicrosPer1k")
                .and_then(Value::as_i64)
                .unwrap_or(0);
            let price_out = provider
                .get("outputPriceMicrosPer1k")
                .and_then(Value::as_i64)
                .unwrap_or(0);
            let models: Vec<String> = provider
                .get("models")
                .and_then(Value::as_array)
                .map(|values| {
                    values
                        .iter()
                        .filter_map(Value::as_str)
                        .map(str::to_string)
                        .collect()
                })
                .unwrap_or_default();
            let is_default = !selected_id.is_empty() && selected_id == id;
            let mut title_row = div()
                .flex()
                .flex_row()
                .items_center()
                .gap_2()
                .w_full()
                .child(
                    div()
                        .flex_1()
                        .min_w(px(0.))
                        .truncate()
                        .text_sm()
                        .text_color(rgb(TEXT))
                        .child(short_text(&one_line(&name), 80)),
                );
            if is_default {
                title_row = title_row.child(agent_badge("默认", ACCENT));
            }
            if !kind.is_empty() {
                title_row = title_row.child(agent_badge(kind, MUTED));
            }
            if !enabled {
                title_row = title_row.child(agent_badge("已停用", DANGER));
            }
            if key_missing {
                title_row = title_row.child(agent_badge("缺少密钥", DANGER));
            }
            let mut meta_parts = Vec::new();
            if !base_url.is_empty() {
                meta_parts.push(format!("Base URL: {base_url}"));
            }
            if !token_env.is_empty() {
                meta_parts.push(format!("密钥名称: {token_env}"));
            }
            if !provider_default_model.is_empty() {
                meta_parts.push(format!("默认模型: {provider_default_model}"));
            }
            if price_in > 0 || price_out > 0 {
                meta_parts.push(format!("价格(微单位/1K): 入 {price_in} / 出 {price_out}"));
            }
            let mut card = div()
                .flex()
                .flex_col()
                .gap_1()
                .w_full()
                .px_3()
                .py_2()
                .rounded(dp(6.))
                .bg(rgb(CARD))
                .border_1()
                .border_color(rgb(BORDER))
                .child(title_row);
            if !meta_parts.is_empty() {
                card = card.child(
                    div()
                        .text_xs()
                        .text_color(rgb(MUTED))
                        .whitespace_normal()
                        .child(short_text(&one_line(&meta_parts.join(" · ")), 220)),
                );
            }
            if !models.is_empty() {
                card = card.child(
                    div()
                        .text_xs()
                        .text_color(rgb(MUTED))
                        .whitespace_normal()
                        .child(short_text(&format!("模型: {}", models.join(", ")), 220)),
                );
            }
            let mut actions = div()
                .flex()
                .flex_row()
                .items_center()
                .flex_wrap()
                .gap_1();
            if !is_default {
                let provider_id = id.clone();
                actions = actions.child(action_button(
                    format!("agent-provider-default-{id}"),
                    "设为默认",
                    ButtonKind::Ghost,
                    cx.listener(move |this, _, _, cx| {
                        this.set_default_provider(provider_id.clone(), cx)
                    }),
                ));
            }
            let provider_id = id.clone();
            let next_enabled = !enabled;
            actions = actions.child(action_button(
                format!("agent-provider-toggle-{id}"),
                if enabled { "停用" } else { "启用" },
                if enabled {
                    ButtonKind::Ghost
                } else {
                    ButtonKind::Primary
                },
                cx.listener(move |this, _, _, cx| {
                    this.on_set_provider_enabled(provider_id.clone(), next_enabled, cx)
                }),
            ));
            if !token_env.is_empty() {
                let key_name = token_env.clone();
                actions = actions.child(action_button(
                    format!("agent-provider-key-{id}"),
                    "更新 API Key",
                    ButtonKind::Ghost,
                    cx.listener(move |this, _, window, cx| {
                        this.begin_update_secret(key_name.clone(), window, cx)
                    }),
                ));
            }
            let provider_id = id.clone();
            actions = actions.child(action_button(
                format!("agent-provider-delete-{id}"),
                "删除",
                ButtonKind::Danger,
                cx.listener(move |this, _, _, cx| {
                    this.on_delete_provider(provider_id.clone(), cx)
                }),
            ));
            card = card.child(actions);
            list = list.child(card);
        }

        list = list.child(agent_section(
            "API 密钥（本地加密存储）",
            "已加密保存到本地密钥库，重启保留；不回显、不写日志，也不会下发到 sidecar。",
        ));
        if secret_entries.is_empty() {
            list = list.child(
                div()
                    .text_xs()
                    .text_color(rgb(MUTED))
                    .child("暂无密钥；在 Provider 卡片中点击「更新 API Key」即可加密保存到本地密钥库。"),
            );
        }
        for secret in secret_entries {
            let name = text_of(&secret, "name");
            if name.is_empty() {
                continue;
            }
            let delete_name = name.clone();
            let edit_name = name.clone();
            list = list.child(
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
                            .child(format!("{name} · ********")),
                    )
                    .child(
                        div()
                            .flex()
                            .flex_row()
                            .items_center()
                            .gap_1()
                            .child(action_button(
                                format!("agent-secret-update-{name}"),
                                "更新",
                                ButtonKind::Ghost,
                                cx.listener(move |this, _, window, cx| {
                                    this.begin_update_secret(edit_name.clone(), window, cx)
                                }),
                            ))
                            .child(action_button(
                                format!("agent-secret-delete-{name}"),
                                "删除",
                                ButtonKind::Danger,
                                cx.listener(move |this, _, _, cx| {
                                    this.on_delete_secret(delete_name.clone(), cx)
                                }),
                            )),
                    ),
            );
        }

        }

        if self.hub_tab == HubTab::Agent {
        // ── 外部 Agent Provider ──
        let external_agents = data
            .get("externalAgents")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
        list = list.child(agent_section(
            "外部 Agent Provider（ACP）",
            "独立于上方本地引擎：通过 stdio ACP 接入外部 Agent CLI；配置后可由 /api/external-agents 调用。",
        ));
        if external_agents.is_empty() {
            list = list.child(
                div()
                    .text_xs()
                    .text_color(rgb(MUTED))
                    .child("暂无已配置的外部 Agent；可从下方检测到的预设添加，或点击右上角「新增」手动填写。"),
            );
        }
        for agent in &external_agents {
            let id = text_of(agent, "id");
            let name = text_of(agent, "name");
            let command = text_of(agent, "command");
            let args = match agent.get("args") {
                Some(Value::Array(values)) => values
                    .iter()
                    .filter_map(Value::as_str)
                    .collect::<Vec<_>>()
                    .join(" "),
                Some(Value::String(text)) => text.clone(),
                _ => String::new(),
            };
            let enabled = agent
                .get("enabled")
                .and_then(Value::as_bool)
                .unwrap_or(true);
            let command_line = if args.is_empty() {
                command
            } else {
                format!("{command} {args}")
            };
            let mut title_row = div()
                .flex()
                .flex_row()
                .items_center()
                .gap_2()
                .w_full()
                .child(
                    div()
                        .flex_1()
                        .min_w(px(0.))
                        .truncate()
                        .text_sm()
                        .text_color(rgb(TEXT))
                        .child(short_text(&one_line(&name), 80)),
                );
            if !enabled {
                title_row = title_row.child(agent_badge("已停用", DANGER));
            }
            let delete_id = id.clone();
            list = list.child(
                div()
                    .flex()
                    .flex_col()
                    .gap_1()
                    .w_full()
                    .px_3()
                    .py_2()
                    .rounded(dp(6.))
                    .bg(rgb(CARD))
                    .border_1()
                    .border_color(rgb(BORDER))
                    .child(title_row)
                    .child(
                        div()
                            .text_xs()
                            .text_color(rgb(MUTED))
                            .whitespace_normal()
                            .child(short_text(&one_line(&command_line), 220)),
                    )
                    .child(
                        div().flex().flex_row().items_center().gap_1().child(action_button(
                            format!("agent-external-delete-{id}"),
                            "删除",
                            ButtonKind::Danger,
                            cx.listener(move |this, _, _, cx| {
                                this.on_delete_external_agent(delete_id.clone(), cx)
                            }),
                        )),
                    ),
            );
        }

        // ── 可用 Agent 预设 ──
        let presets = data
            .get("agentPresets")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
        if !presets.is_empty() {
            list = list.child(agent_section(
                "可用 Agent 预设",
                "每次刷新都会检测本机命令；未检测到也可添加，安装后生效。",
            ));
            for (index, preset) in presets.iter().enumerate() {
                let name = text_of(preset, "name");
                let vendor = text_of(preset, "vendor");
                let command = text_of(preset, "command");
                let args = match preset.get("args") {
                    Some(Value::Array(values)) => values
                        .iter()
                        .filter_map(Value::as_str)
                        .collect::<Vec<_>>()
                        .join(" "),
                    _ => String::new(),
                };
                let note = text_of(preset, "note");
                let path = text_of(preset, "path");
                let installed = preset
                    .get("installed")
                    .and_then(Value::as_bool)
                    .unwrap_or(false);
                let configured = external_agents.iter().any(|agent| {
                    text_of(agent, "name") == name && text_of(agent, "command") == command
                });
                let command_line = if args.is_empty() {
                    command.clone()
                } else {
                    format!("{command} {args}")
                };
                let mut title_row = div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap_2()
                    .w_full()
                    .child(
                        div()
                            .flex_1()
                            .min_w(px(0.))
                            .truncate()
                            .text_sm()
                            .text_color(rgb(TEXT))
                            .child(short_text(&one_line(&name), 80)),
                    );
                if !vendor.is_empty() {
                    title_row = title_row.child(agent_badge(vendor, MUTED));
                }
                title_row = title_row.child(if installed {
                    agent_badge("已检测", SUCCESS)
                } else {
                    agent_badge("未找到命令", 0x8a96a8)
                });
                if configured {
                    title_row = title_row.child(agent_badge("已配置", ACCENT));
                }
                let mut card = div()
                    .flex()
                    .flex_col()
                    .gap_1()
                    .w_full()
                    .px_3()
                    .py_2()
                    .rounded(dp(6.))
                    .bg(rgb(CARD))
                    .border_1()
                    .border_color(rgb(BORDER))
                    .child(title_row)
                    .child(
                        div()
                            .text_xs()
                            .text_color(rgb(MUTED))
                            .whitespace_normal()
                            .child(short_text(&one_line(&command_line), 180)),
                    );
                if !note.is_empty() {
                    card = card.child(
                        div()
                            .text_xs()
                            .text_color(rgb(MUTED))
                            .whitespace_normal()
                            .child(short_text(&one_line(&note), 180)),
                    );
                }
                if !path.is_empty() {
                    card = card.child(
                        div()
                            .text_xs()
                            .text_color(rgb(SUCCESS))
                            .whitespace_normal()
                            .child(short_text(&one_line(&path), 180)),
                    );
                }
                if !configured {
                    card = card.child(div().flex().flex_row().items_center().gap_1().child(
                        action_button(
                            format!("agent-preset-add-{index}"),
                            if installed { "添加" } else { "添加（未检测）" },
                            if installed {
                                ButtonKind::Primary
                            } else {
                                ButtonKind::Ghost
                            },
                            cx.listener(move |this, _, _, cx| {
                                this.on_add_external_preset(index, cx)
                            }),
                        ),
                    ));
                }
                list = list.child(card);
            }
        }

        }

        div()
            .id("hub-agent-scroll")
            .flex()
            .flex_col()
            .flex_1()
            .min_h(px(0.))
            .track_scroll(&self.hub_agent_scroll)
            .overflow_y_scroll()
            .child(list)
    }
}
