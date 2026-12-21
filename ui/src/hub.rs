use super::*;

impl Launcher {
    pub(crate) fn render_hub_agent(&mut self, cx: &mut Context<Self>) -> Stateful<Div> {
        let mut list = div().flex().flex_col().gap_3().w_full().px_4().py_3();
        if self.show_hub_form {
            let form = self.render_agent_form(cx);
            list = list.child(form);
        }
        if self.hub_data.is_none() {
            list = list.child(
                div()
                    .py_4()
                    .text_sm()
                    .text_color(rgb(MUTED))
                    .child("加载 Agent Provider 数据…"),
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

        // ── 模型 Provider ──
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
        for provider in providers {
            let id = text_of(&provider, "id");
            let name = text_of(&provider, "name");
            let kind = text_of(&provider, "kind");
            let base_url = text_of(&provider, "baseUrl");
            let token_env = text_of(&provider, "tokenEnv");
            let provider_default_model = text_of(&provider, "defaultModel");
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
            let mut meta_parts = Vec::new();
            if !base_url.is_empty() {
                meta_parts.push(format!("Base URL: {base_url}"));
            }
            if !token_env.is_empty() {
                meta_parts.push(format!("Token 环境变量: {token_env}"));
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

        // ── 内存密钥 ──
        let secret_entries = data
            .pointer("/secrets/entries")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
        list = list.child(agent_section(
            "API 密钥（内存）",
            "仅存内存、重启清空；不落盘。也可直接使用同名进程环境变量。",
        ));
        if secret_entries.is_empty() {
            list = list.child(
                div()
                    .text_xs()
                    .text_color(rgb(MUTED))
                    .child("暂无内存密钥；创建 Provider 时填写 API Key 会自动写入这里。"),
            );
        }
        for secret in secret_entries {
            let name = text_of(&secret, "name");
            if name.is_empty() {
                continue;
            }
            let delete_name = name.clone();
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
                    .child(action_button(
                        format!("agent-secret-delete-{name}"),
                        "删除",
                        ButtonKind::Danger,
                        cx.listener(move |this, _, _, cx| {
                            this.on_delete_secret(delete_name.clone(), cx)
                        }),
                    )),
            );
        }

        // ── 外部 Agent Provider ──
        let external_agents = data
            .get("externalAgents")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
        list = list.child(agent_section(
            "外部 Agent Provider（ACP）",
            "通过 stdio ACP 接入本机 Agent CLI；配置后可由 /api/external-agents 调用。",
        ));
        if external_agents.is_empty() {
            list = list.child(
                div()
                    .text_xs()
                    .text_color(rgb(MUTED))
                    .child("暂无已配置的外部 Agent；可从下方检测到的预设添加，或切换到外部表单手动填写。"),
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

    pub(crate) fn render_hub(&mut self, cx: &mut Context<Self>) -> Div {
        let tab = self.hub_tab;
        let mut view = div()
            .flex()
            .flex_col()
            .flex_1()
            .min_w(px(0.))
            .min_h(px(0.))
            .bg(rgb(BG));
        view = view.child(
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
                .child(
                    div()
                        .text_size(dp(15.))
                        .text_color(rgb(TEXT))
                        .child(format!("功能中心 · {}", tab.label())),
                )
                .child(
                    div()
                        .flex()
                        .flex_row()
                        .items_center()
                        .gap_1()
                        .when(tab != HubTab::Audit && tab != HubTab::Collaboration, |row| {
                            let show_form = self.show_hub_form;
                            let toggle_label = if show_form {
                                "收起"
                            } else if tab == HubTab::Skills {
                                "导入"
                            } else {
                                "新增"
                            };
                            row.child(action_button(
                                "hub-toggle-form",
                                toggle_label,
                                if show_form {
                                    ButtonKind::Primary
                                } else {
                                    ButtonKind::Ghost
                                },
                                cx.listener(Self::on_toggle_hub_form),
                            ))
                        })
                        .child(action_button(
                            "hub-refresh",
                            "刷新",
                            ButtonKind::Ghost,
                            cx.listener(Self::reload_hub),
                        )),
                ),
        );
        let mut tab_row = div()
            .flex()
            .flex_row()
            .gap_1()
            .flex_wrap()
            .flex_none()
            .px_4()
            .py_2()
            .border_b_1()
            .border_color(rgb(BORDER));
        for candidate in HubTab::all() {
            let active = candidate == tab;
            tab_row = tab_row.child(action_button(
                format!("hub-tab-{}", candidate.label()),
                candidate.label(),
                if active {
                    ButtonKind::Primary
                } else {
                    ButtonKind::Ghost
                },
                cx.listener(move |this, _, _, cx| this.on_switch_hub_tab(candidate, cx)),
            ));
        }
        view = view.child(tab_row);
        if let Some(error) = self.hub_error.clone() {
            view = view.child(div().px_4().pt_2().child(banner(error, DANGER)));
        }
        if let Some(notice) = self.hub_notice.clone() {
            view = view.child(div().px_4().pt_2().child(banner(notice, SUCCESS)));
        }

        if tab == HubTab::Audit {
            return view.child(self.render_hub_audit(cx));
        }
        if tab == HubTab::Collaboration {
            return view.child(self.render_hub_collaboration(cx));
        }
        if tab == HubTab::Agent {
            return view.child(self.render_hub_agent(cx));
        }

        let form_view = if self.show_hub_form {
            Some(self.render_hub_form(tab, cx))
        } else {
            None
        };

        let mut list = div().flex().flex_col().gap_2().w_full().px_4().py_3();
        let items: Vec<Value> = self
            .hub_data
            .as_ref()
            .and_then(|value| value.get(tab.list_key()))
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
        if items.is_empty() {
            list = list.child(
                div()
                    .py_4()
                    .text_sm()
                    .text_color(rgb(MUTED))
                    .child(if self.hub_data.is_some() {
                        "暂无数据"
                    } else {
                        "加载中…"
                    }),
            );
        }
        let bot_names = if tab == HubTab::Groups {
            bot_choices(self.hub_extra.as_ref())
        } else {
            Vec::new()
        };
        let resolve_bot = |id: &str| -> String {
            bot_names
                .iter()
                .find(|(bot_id, _)| bot_id == id)
                .map(|(_, name)| name.clone())
                .unwrap_or_else(|| id.to_string())
        };
        let session_titles: Vec<(String, String)> = self
            .snapshot
            .sessions
            .iter()
            .map(|session| (session.id.clone(), one_line(&session.title)))
            .collect();
        let resolve_session = |id: &str| -> String {
            session_titles
                .iter()
                .find(|(session_id, _)| session_id == id)
                .map(|(_, title)| title.clone())
                .unwrap_or_else(|| id.to_string())
        };
        for item in items {
            let id = item
                .get("id")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string();
            let enabled = item
                .get("enabled")
                .and_then(Value::as_bool)
                .unwrap_or(true);
            let name_raw = match tab {
                HubTab::Bots | HubTab::Groups | HubTab::Skills | HubTab::Mcp | HubTab::Channels => item
                    .get("name")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_string(),
                HubTab::Memory => item
                    .get("text")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_string(),
                HubTab::Knowledge | HubTab::Routines => item
                    .get("title")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_string(),
                HubTab::Collaboration => String::new(),
                HubTab::Audit => String::new(),
                HubTab::Agent => String::new(),
            };
            let name = short_text(&one_line(&name_raw), 80);
            let text_field = |key: &str| {
                item.get(key)
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_string()
            };
            let meta = match tab {
                HubTab::Bots => {
                    let skills = item
                        .get("skills")
                        .and_then(Value::as_array)
                        .map(|values| {
                            values
                                .iter()
                                .filter_map(Value::as_str)
                                .collect::<Vec<_>>()
                                .join(", ")
                        })
                        .unwrap_or_default();
                    format!(
                        "{} · 模型: {} · 技能: {}",
                        text_field("description"),
                        if text_field("modelId").is_empty() {
                            "-".into()
                        } else {
                            text_field("modelId")
                        },
                        if skills.is_empty() { "-".into() } else { skills }
                    )
                }
                HubTab::Groups => {
                    let members = item
                        .get("memberIds")
                        .and_then(Value::as_array)
                        .map(|values| {
                            values
                                .iter()
                                .filter_map(Value::as_str)
                                .map(|member_id| resolve_bot(member_id))
                                .collect::<Vec<_>>()
                                .join("、")
                        })
                        .unwrap_or_default();
                    let coordinator = text_field("coordinatorBotId");
                    format!(
                        "统筹: {} · 成员: {} · 公告: {}",
                        if coordinator.is_empty() {
                            "未设置".into()
                        } else {
                            resolve_bot(&coordinator)
                        },
                        if members.is_empty() {
                            "未选择".into()
                        } else {
                            members
                        },
                        short_text(&one_line(&text_field("announcement")), 120)
                    )
                }
                HubTab::Skills => {
                    let source = text_field("source");
                    let source_label = match source.as_str() {
                        "" => "-",
                        "import" => "导入",
                        other => other,
                    };
                    format!(
                        "{} · 启用: {} · 来源: {}",
                        text_field("description"),
                        yes_no(enabled),
                        source_label
                    )
                }
                HubTab::Memory => {
                    let category = text_field("category");
                    let category_label = match category.as_str() {
                        "about_you" => "关于你",
                        "work" => "工作",
                        "how_to" => "方法 / 习惯",
                        other => other,
                    };
                    let scope = text_field("scope");
                    let scope_label = match scope.as_str() {
                        "bot" => "当前 Bot",
                        "group" => "群组",
                        "global" => "全局",
                        "project" => "项目",
                        other => other,
                    };
                    format!(
                        "{} · 范围: {} · why: {} · how: {}",
                        category_label,
                        scope_label,
                        short_text(&one_line(&text_field("why")), 60),
                        short_text(&one_line(&text_field("how")), 60)
                    )
                }
                HubTab::Knowledge => {
                    let scope = text_field("scope");
                    let scope_label = match scope.as_str() {
                        "bot" => "当前 Bot / 群",
                        "group" => "群组",
                        "global" => "全局",
                        other => other,
                    };
                    format!(
                        "标签: {} · 范围: {}",
                        if text_field("tags").is_empty() {
                            "-".into()
                        } else {
                            text_field("tags")
                        },
                        scope_label
                    )
                }
                HubTab::Routines => format!(
                    "cron: {} · 启用: {} · 上次: {} · 下次: {}",
                    text_field("schedule"),
                    yes_no(enabled),
                    if text_field("lastStatus").is_empty() {
                        "-".into()
                    } else {
                        text_field("lastStatus")
                    },
                    if text_field("nextRunAt").is_empty() {
                        "-".into()
                    } else {
                        text_field("nextRunAt")
                    }
                ),
                HubTab::Mcp => {
                    let args = item
                        .get("args")
                        .and_then(Value::as_array)
                        .map(|items| {
                            items
                                .iter()
                                .filter_map(Value::as_str)
                                .collect::<Vec<_>>()
                                .join(" ")
                        })
                        .unwrap_or_default();
                    format!(
                        "命令: {} {} · 启用: {} · 自动批准: {}",
                        text_field("command"),
                        args,
                        yes_no(enabled),
                        yes_no(
                            item.get("autoApprove")
                                .and_then(Value::as_bool)
                                .unwrap_or(false)
                        )
                    )
                }
                HubTab::Channels => {
                    let kind = text_field("kind");
                    let kind_label = match kind.as_str() {
                        "webhook" => "Webhook",
                        "feishu" => "飞书",
                        "wecom" => "企业微信",
                        "slack" => "Slack",
                        "wechat" => "微信",
                        other => other,
                    };
                    let session_id = text_field("sessionId");
                    format!(
                        "类型: {} · 回复 URL: {} · 会话: {} · 启用: {}",
                        kind_label,
                        if text_field("replyUrl").is_empty() {
                            "-".into()
                        } else {
                            short_text(&one_line(&text_field("replyUrl")), 70)
                        },
                        if session_id.is_empty() {
                            "自动创建".into()
                        } else {
                            short_text(&resolve_session(&session_id), 24)
                        },
                        yes_no(enabled)
                    )
                }
                HubTab::Collaboration => String::new(),
                HubTab::Audit => String::new(),
                HubTab::Agent => String::new(),
            };
            let mut actions = div().flex().flex_row().items_center().gap_1().flex_none();
            match tab {
                HubTab::Bots => {
                    let chat_id = id.clone();
                    actions = actions.child(action_button(
                        format!("hub-bot-chat-{id}"),
                        "对话",
                        ButtonKind::Primary,
                        cx.listener(move |this, _, window, cx| {
                            this.on_start_bot_chat(Some(chat_id.clone()), None, window, cx)
                        }),
                    ));
                    if !item
                        .get("builtin")
                        .and_then(Value::as_bool)
                        .unwrap_or(false)
                    {
                        let del_id = id.clone();
                        actions = actions.child(action_button(
                            format!("hub-bot-del-{id}"),
                            "删除",
                            ButtonKind::Danger,
                            cx.listener(move |this, _, _, cx| {
                                this.hub_request(
                                    "DELETE",
                                    format!("/api/bots/{del_id}"),
                                    None,
                                    cx,
                                )
                            }),
                        ));
                    }
                }
                HubTab::Groups => {
                    let chat_id = id.clone();
                    actions = actions.child(action_button(
                        format!("hub-group-chat-{id}"),
                        "群聊",
                        ButtonKind::Primary,
                        cx.listener(move |this, _, window, cx| {
                            this.on_start_bot_chat(None, Some(chat_id.clone()), window, cx)
                        }),
                    ));
                    let del_id = id.clone();
                    actions = actions.child(action_button(
                        format!("hub-group-del-{id}"),
                        "删除",
                        ButtonKind::Danger,
                        cx.listener(move |this, _, _, cx| {
                            this.hub_request(
                                "DELETE",
                                format!("/api/groups/{del_id}"),
                                None,
                                cx,
                            )
                        }),
                    ));
                }
                HubTab::Skills => {
                    let toggle_id = id.clone();
                    actions = actions.child(action_button(
                        format!("hub-skill-toggle-{id}"),
                        if enabled { "停用" } else { "启用" },
                        ButtonKind::Ghost,
                        cx.listener(move |this, _, _, cx| {
                            this.hub_request(
                                "PATCH",
                                format!("/api/skills/{toggle_id}"),
                                Some(json!({"enabled": !enabled})),
                                cx,
                            )
                        }),
                    ));
                    if !item
                        .get("builtin")
                        .and_then(Value::as_bool)
                        .unwrap_or(false)
                    {
                        let del_id = id.clone();
                        actions = actions.child(action_button(
                            format!("hub-skill-del-{id}"),
                            "删除",
                            ButtonKind::Danger,
                            cx.listener(move |this, _, _, cx| {
                                this.hub_request(
                                    "DELETE",
                                    format!("/api/skills/{del_id}"),
                                    None,
                                    cx,
                                )
                            }),
                        ));
                    }
                }
                HubTab::Memory => {
                    let del_id = id.clone();
                    actions = actions.child(action_button(
                        format!("hub-mem-del-{id}"),
                        "删除",
                        ButtonKind::Danger,
                        cx.listener(move |this, _, _, cx| {
                            this.hub_request(
                                "DELETE",
                                format!("/api/memories/{del_id}"),
                                None,
                                cx,
                            )
                        }),
                    ));
                }
                HubTab::Knowledge => {
                    let del_id = id.clone();
                    actions = actions.child(action_button(
                        format!("hub-know-del-{id}"),
                        "删除",
                        ButtonKind::Danger,
                        cx.listener(move |this, _, _, cx| {
                            this.hub_request(
                                "DELETE",
                                format!("/api/knowledge/{del_id}"),
                                None,
                                cx,
                            )
                        }),
                    ));
                }
                HubTab::Routines => {
                    let toggle_path = if enabled {
                        format!("/api/routines/{id}/disable")
                    } else {
                        format!("/api/routines/{id}/enable")
                    };
                    actions = actions.child(action_button(
                        format!("hub-routine-toggle-{id}"),
                        if enabled { "停用" } else { "启用" },
                        ButtonKind::Ghost,
                        cx.listener(move |this, _, _, cx| {
                            this.hub_request("POST", toggle_path.clone(), None, cx)
                        }),
                    ));
                    let run_id = id.clone();
                    actions = actions.child(action_button(
                        format!("hub-routine-run-{id}"),
                        "运行",
                        ButtonKind::Primary,
                        cx.listener(move |this, _, _, cx| {
                            this.hub_request(
                                "POST",
                                format!("/api/routines/{run_id}/run"),
                                None,
                                cx,
                            )
                        }),
                    ));
                    let del_id = id.clone();
                    actions = actions.child(action_button(
                        format!("hub-routine-del-{id}"),
                        "删除",
                        ButtonKind::Danger,
                        cx.listener(move |this, _, _, cx| {
                            this.hub_request(
                                "DELETE",
                                format!("/api/routines/{del_id}"),
                                None,
                                cx,
                            )
                        }),
                    ));
                }
                HubTab::Mcp => {
                    let toggle_id = id.clone();
                    actions = actions.child(action_button(
                        format!("hub-mcp-toggle-{id}"),
                        if enabled { "停用" } else { "启用" },
                        ButtonKind::Ghost,
                        cx.listener(move |this, _, _, cx| {
                            this.hub_request(
                                "PATCH",
                                format!("/api/mcp-servers/{toggle_id}"),
                                Some(json!({"enabled": !enabled})),
                                cx,
                            )
                        }),
                    ));
                    let del_id = id.clone();
                    actions = actions.child(action_button(
                        format!("hub-mcp-del-{id}"),
                        "删除",
                        ButtonKind::Danger,
                        cx.listener(move |this, _, _, cx| {
                            this.hub_request(
                                "DELETE",
                                format!("/api/mcp-servers/{del_id}"),
                                None,
                                cx,
                            )
                        }),
                    ));
                }
                HubTab::Channels => {
                    let toggle_id = id.clone();
                    actions = actions.child(action_button(
                        format!("hub-channel-toggle-{id}"),
                        if enabled { "停用" } else { "启用" },
                        ButtonKind::Ghost,
                        cx.listener(move |this, _, _, cx| {
                            this.hub_request(
                                "PATCH",
                                format!("/api/channels/{toggle_id}"),
                                Some(json!({"enabled": !enabled})),
                                cx,
                            )
                        }),
                    ));
                    let del_id = id.clone();
                    actions = actions.child(action_button(
                        format!("hub-channel-del-{id}"),
                        "删除",
                        ButtonKind::Danger,
                        cx.listener(move |this, _, _, cx| {
                            this.hub_request(
                                "DELETE",
                                format!("/api/channels/{del_id}"),
                                None,
                                cx,
                            )
                        }),
                    ));
                }
                HubTab::Audit => {}
                HubTab::Collaboration => {}
                HubTab::Agent => {}
            }
            let card = div()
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
                                .flex_1()
                                .min_w(px(0.))
                                .truncate()
                                .text_sm()
                                .text_color(rgb(TEXT))
                                .child(name),
                        )
                        .child(actions),
                )
                .child(
                    div()
                        .whitespace_normal()
                        .text_xs()
                        .text_color(rgb(MUTED))
                        .child(meta),
                );
            list = list.child(card);
        }

        if tab == HubTab::Memory {
            if let Some(extra) = self.hub_extra.clone() {
                let proposals: Vec<Value> = extra
                    .get("proposals")
                    .and_then(Value::as_array)
                    .cloned()
                    .unwrap_or_default();
                if !proposals.is_empty() {
                    list = list.child(
                        div()
                            .pt_2()
                            .text_sm()
                            .text_color(rgb(ACCENT))
                            .child(format!("待确认记忆提议（{}）", proposals.len())),
                    );
                    for proposal in proposals.into_iter().take(20) {
                        let id = proposal
                            .get("id")
                            .and_then(Value::as_str)
                            .unwrap_or("")
                            .to_string();
                        let text = short_text(
                            &one_line(
                                proposal
                                    .get("text")
                                    .and_then(Value::as_str)
                                    .unwrap_or(""),
                            ),
                            120,
                        );
                        let category = proposal
                            .get("category")
                            .and_then(Value::as_str)
                            .unwrap_or("work")
                            .to_string();
                        let source = short_text(
                            &one_line(
                                proposal
                                    .get("sourceText")
                                    .and_then(Value::as_str)
                                    .unwrap_or(""),
                            ),
                            90,
                        );
                        let approve_id = id.clone();
                        let reject_id = id.clone();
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
                                .border_color(rgb(ACCENT))
                                .child(
                                    div()
                                        .flex()
                                        .flex_col()
                                        .gap_1()
                                        .flex_1()
                                        .min_w(px(0.))
                                        .child(
                                            div()
                                                .whitespace_normal()
                                                .text_sm()
                                                .text_color(rgb(TEXT))
                                                .child(text),
                                        )
                                        .child(
                                            div()
                                                .whitespace_normal()
                                                .text_xs()
                                                .text_color(rgb(MUTED))
                                                .child(format!(
                                                    "类别: {category} · 来源: {source}"
                                                )),
                                        ),
                                )
                                .child(
                                    div()
                                        .flex()
                                        .flex_row()
                                        .gap_1()
                                        .flex_none()
                                        .child(action_button(
                                            format!("hub-memprop-ok-{id}"),
                                            "确认",
                                            ButtonKind::Primary,
                                            cx.listener(move |this, _, _, cx| {
                                                this.hub_request(
                                                    "POST",
                                                    format!(
                                                        "/api/memory-proposals/{approve_id}/approve"
                                                    ),
                                                    None,
                                                    cx,
                                                )
                                            }),
                                        ))
                                        .child(action_button(
                                            format!("hub-memprop-no-{id}"),
                                            "忽略",
                                            ButtonKind::Ghost,
                                            cx.listener(move |this, _, _, cx| {
                                                this.hub_request(
                                                    "POST",
                                                    format!(
                                                        "/api/memory-proposals/{reject_id}/reject"
                                                    ),
                                                    None,
                                                    cx,
                                                )
                                            }),
                                        )),
                                ),
                        );
                    }
                }
            }
        }

        if tab == HubTab::Skills {
            if let Some(extra) = self.hub_extra.clone() {
                let proposals: Vec<Value> = extra
                    .get("proposals")
                    .and_then(Value::as_array)
                    .cloned()
                    .unwrap_or_default();
                let pending: Vec<Value> = proposals
                    .into_iter()
                    .filter(|proposal| {
                        proposal.get("status").and_then(Value::as_str) == Some("pending")
                    })
                    .collect();
                if !pending.is_empty() {
                    list = list.child(
                        div()
                            .pt_2()
                            .text_sm()
                            .text_color(rgb(ACCENT))
                            .child("待确认技能提议"),
                    );
                    for proposal in pending {
                        let id = proposal
                            .get("id")
                            .and_then(Value::as_str)
                            .unwrap_or("")
                            .to_string();
                        let name = short_text(
                            &one_line(
                                proposal
                                    .get("name")
                                    .and_then(Value::as_str)
                                    .unwrap_or(""),
                            ),
                            80,
                        );
                        let desc = one_line(
                            proposal
                                .get("description")
                                .and_then(Value::as_str)
                                .unwrap_or(""),
                        );
                        let approve_id = id.clone();
                        let reject_id = id.clone();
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
                                        .flex()
                                        .flex_col()
                                        .gap_1()
                                        .flex_1()
                                        .min_w(px(0.))
                                        .child(div().text_sm().text_color(rgb(TEXT)).child(name))
                                        .child(div().text_xs().text_color(rgb(MUTED)).child(desc)),
                                )
                                .child(
                                    div()
                                        .flex()
                                        .flex_row()
                                        .gap_1()
                                        .flex_none()
                                        .child(action_button(
                                            format!("hub-prop-ok-{id}"),
                                            "确认",
                                            ButtonKind::Primary,
                                            cx.listener(move |this, _, _, cx| {
                                                this.hub_request(
                                                    "POST",
                                                    format!(
                                                        "/api/skill-proposals/{approve_id}/approve"
                                                    ),
                                                    None,
                                                    cx,
                                                )
                                            }),
                                        ))
                                        .child(action_button(
                                            format!("hub-prop-no-{id}"),
                                            "忽略",
                                            ButtonKind::Ghost,
                                            cx.listener(move |this, _, _, cx| {
                                                this.hub_request(
                                                    "POST",
                                                    format!(
                                                        "/api/skill-proposals/{reject_id}/reject"
                                                    ),
                                                    None,
                                                    cx,
                                                )
                                            }),
                                        )),
                                ),
                        );
                    }
                }
            }
        }

        let mut scroll_content = div().flex().flex_col().w_full();
        if let Some(form) = form_view {
            scroll_content = scroll_content.child(form);
        }
        scroll_content = scroll_content.child(list);
        view.child(
            div()
                .id("hub-scroll")
                .flex_1()
                .min_h(px(0.))
                .w_full()
                .overflow_y_scroll()
                .child(scroll_content),
        )
    }
}
