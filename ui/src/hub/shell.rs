use crate::*;

impl Launcher {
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
        if tab == HubTab::Agent || tab == HubTab::Models {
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
        let platform_engine = if self.engine.trim().is_empty() || self.engine.trim() == "fake" {
            "平台默认".to_string()
        } else {
            format!("平台默认（{}）", self.engine.trim())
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
                HubTab::Models => String::new(),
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
                    let engine = text_field("engine");
                    format!(
                        "{} · 引擎: {} · 模型: {} · 技能: {}",
                        text_field("description"),
                        if engine.is_empty() {
                            platform_engine.clone()
                        } else {
                            engine
                        },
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
                HubTab::Models => String::new(),
            };
            let actions = self.hub_item_actions(tab, &id, &item, enabled, cx);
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
            list = self.append_hub_memory_proposals(list, cx);
        }
        if tab == HubTab::Skills {
            list = self.append_hub_skill_proposals(list, cx);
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
