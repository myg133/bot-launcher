use super::*;

impl Launcher {
    pub(crate) fn render_hub_form(&mut self, tab: HubTab, cx: &mut Context<Self>) -> Div {
        match tab {
            HubTab::Bots => self.render_bot_form(cx),
            HubTab::Groups => self.render_group_form(cx),
            HubTab::Skills => self.render_skill_import_form(cx),
            HubTab::Memory => self.render_memory_form(cx),
            HubTab::Knowledge => self.render_knowledge_form(cx),
            HubTab::Routines => self.render_routine_form(cx),
            HubTab::Channels => self.render_channel_form(cx),
            _ => {
                let (label1, label2, label3, label4) = tab.fields();
                form_panel()
                    .child(
                        div()
                            .flex()
                            .flex_row()
                            .flex_wrap()
                            .gap_2()
                            .w_full()
                            .child(field(label1, self.hub_title_input.clone(), dp(214.)))
                            .child(field(label2, self.hub_desc_input.clone(), dp(218.))),
                    )
                    .child(
                        div()
                            .flex()
                            .flex_row()
                            .flex_wrap()
                            .gap_2()
                            .w_full()
                            .child(field(label4, self.hub_extra_input.clone(), dp(214.)))
                            .child(field(label3, self.hub_content_input.clone(), dp(218.))),
                    )
                    .child(form_actions(
                        "新增",
                        "创建后可继续管理",
                        cx.listener(Self::on_hub_create),
                    ))
            }
        }
    }

    pub(crate) fn render_agent_form(&mut self, cx: &mut Context<Self>) -> Div {
        let provider_mode = self.agent_form_mode != "external";
        let mut panel = div()
            .flex()
            .flex_col()
            .gap_2()
            .w_full()
            .p_3()
            .rounded(dp(6.))
            .bg(rgb(CARD))
            .border_1()
            .border_color(rgb(BORDER))
            .child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .flex_wrap()
                    .gap_1()
                    .child(toggle_chip(
                        "agent-form-mode-provider",
                        "模型 Provider",
                        provider_mode,
                        cx.listener(|this, _, _, cx| {
                            this.switch_agent_form_mode("provider", cx)
                        }),
                    ))
                    .child(toggle_chip(
                        "agent-form-mode-external",
                        "外部 Agent（ACP）",
                        !provider_mode,
                        cx.listener(|this, _, _, cx| {
                            this.switch_agent_form_mode("external", cx)
                        }),
                    )),
            );
        if provider_mode {
            let mut preset_chips = choice_chips();
            for (index, (label, _, _, _)) in provider_form_presets().iter().enumerate() {
                preset_chips = preset_chips.child(toggle_chip(
                    format!("agent-provider-preset-{index}"),
                    *label,
                    false,
                    cx.listener(move |this, _, _, cx| {
                        this.apply_provider_preset(index, cx)
                    }),
                ));
            }
            panel = panel
                .child(
                    div()
                        .text_xs()
                        .text_color(rgb(MUTED))
                        .child("快速预设（填充类型 / Base URL / Token 环境变量名，可再修改）"),
                )
                .child(preset_chips)
                .child(
                    div()
                        .flex()
                        .flex_row()
                        .flex_wrap()
                        .gap_2()
                        .w_full()
                        .child(field("名称", self.hub_title_input.clone(), dp(214.)))
                        .child(field("类型 / 引擎", self.hub_desc_input.clone(), dp(214.))),
                )
                .child(
                    div()
                        .flex()
                        .flex_row()
                        .flex_wrap()
                        .gap_2()
                        .w_full()
                        .child(field("Base URL（可选）", self.hub_extra_input.clone(), dp(214.)))
                        .child(field(
                            "Token 环境变量名（如 TOKENPLAN_A，不要填密钥）",
                            self.provider_token_env_input.clone(),
                            dp(214.),
                        )),
                )
                .child(
                    div()
                        .flex()
                        .flex_row()
                        .flex_wrap()
                        .gap_2()
                        .w_full()
                        .child(field(
                            "模型列表（逗号或换行分隔，可选）",
                            self.hub_content_input.clone(),
                            dp(214.),
                        ))
                        .child(field(
                            "默认模型（可选）",
                            self.provider_default_model_input.clone(),
                            dp(214.),
                        )),
                )
                .child(
                    div()
                        .flex()
                        .flex_row()
                        .flex_wrap()
                        .gap_2()
                        .w_full()
                        .child(field(
                            "输入价格（微单位/1K tokens，可选）",
                            self.provider_price_in_input.clone(),
                            dp(214.),
                        ))
                        .child(field(
                            "输出价格（微单位/1K tokens，可选）",
                            self.provider_price_out_input.clone(),
                            dp(214.),
                        )),
                )
                .child(field_stretch(
                    "API Key（可选，加密保存到本地密钥库；填写时需同时填写 Token 环境变量名）",
                    self.provider_api_key_input.clone(),
                ))
                .child(
                    div()
                        .flex()
                        .flex_row()
                        .items_center()
                        .flex_wrap()
                        .gap_2()
                        .child(action_button(
                            "agent-create-provider",
                            "添加 Provider",
                            ButtonKind::Primary,
                            cx.listener(Self::on_create_provider),
                        ))
                        .child(
                            div()
                                .text_xs()
                                .text_color(rgb(MUTED))
                                .child("Provider 会出现在 Bot 模型选择和默认 Provider 列表中"),
                        ),
                );
        } else {
            panel = panel
                .child(
                    div()
                        .flex()
                        .flex_row()
                        .flex_wrap()
                        .gap_2()
                        .w_full()
                        .child(field("Agent 名称", self.hub_title_input.clone(), dp(214.)))
                        .child(field("启动命令（可执行文件）", self.hub_desc_input.clone(), dp(214.))),
                )
                .child(field_stretch(
                    "参数（每行一个，可选）",
                    self.hub_content_input.clone(),
                ))
                .child(field_stretch(
                    "环境变量（KEY=VALUE，多项用 ; 分隔，可选）",
                    self.hub_extra_input.clone(),
                ))
                .child(
                    div()
                        .flex()
                        .flex_row()
                        .items_center()
                        .flex_wrap()
                        .gap_2()
                        .child(action_button(
                            "agent-create-external",
                            "添加外部 Agent",
                            ButtonKind::Primary,
                            cx.listener(Self::on_create_external_agent),
                        ))
                        .child(
                            div()
                                .text_xs()
                                .text_color(rgb(MUTED))
                                .child("将写入外部 Agent 列表，供 /api/external-agents 与 ACP 工具调用"),
                        ),
                );
        }
        panel
    }

    pub(crate) fn render_bot_form(&mut self, cx: &mut Context<Self>) -> Div {
        let roles = self.hub_bot_roles.clone();
        let selected_id = self.hub_bot_role.clone();
        let selected_role = roles.as_ref().and_then(|items| {
            let id = selected_id.as_ref()?;
            items.iter().find(|role| &role.id == id).cloned()
        });

        let mut template_chips = choice_chips();
        template_chips = template_chips.child(toggle_chip(
            "hub-bot-template-custom",
            "自定义手填",
            selected_role.is_none(),
            cx.listener(|this, _, _, cx| {
                if this.hub_bot_role.take().is_some() {
                    TextInput::clear(&this.hub_title_input, cx);
                }
                this.hub_error = None;
                this.hub_notice = None;
                cx.notify();
            }),
        ));
        if let Some(items) = roles.as_ref() {
            for role in items {
                let active = selected_id.as_deref() == Some(role.id.as_str());
                let role_id = role.id.clone();
                let role_name = role.name.clone();
                let role_color_raw = role.avatar_color.clone();
                template_chips = template_chips.child(role_chip(
                    format!("hub-bot-template-{}", role.id),
                    role.name.clone(),
                    &role_color_raw,
                    active,
                    cx.listener(move |this, _, _, cx| {
                        this.hub_bot_role = Some(role_id.clone());
                        this.hub_error = None;
                        this.hub_notice = None;
                        TextInput::set_value(&this.hub_title_input, role_name.clone(), cx);
                        cx.notify();
                    }),
                ));
            }
        }
        let template_heading = match &self.hub_bot_roles {
            None => "从内置模板快速创建 · 正在加载模板…".to_string(),
            Some(items) if items.is_empty() => "从内置模板快速创建 · 未获取到模板".to_string(),
            Some(items) => format!("从内置模板快速创建 · 共 {} 个角色", items.len()),
        };
        let template_section = div()
            .flex()
            .flex_col()
            .gap(dp(4.))
            .w_full()
            .child(
                div()
                    .text_size(dp(11.))
                    .text_color(rgb(MUTED))
                    .child(template_heading),
            )
            .child(template_chips);

        let models = model_choices(self.hub_extra.as_ref());
        let mut model_chips = choice_chips();
        model_chips = model_chips.child(toggle_chip(
            "hub-bot-model-default",
            "跟随平台默认",
            self.hub_bot_model.is_empty(),
            cx.listener(|this, _, _, cx| {
                this.hub_bot_model.clear();
                this.hub_error = None;
                cx.notify();
            }),
        ));
        for (model_id, label) in models {
            let selected = self.hub_bot_model == model_id;
            let value = model_id.clone();
            model_chips = model_chips.child(toggle_chip(
                format!("hub-bot-model-{model_id}"),
                label,
                selected,
                cx.listener(move |this, _, _, cx| {
                    this.hub_bot_model = value.clone();
                    this.hub_error = None;
                    cx.notify();
                }),
            ));
        }
        let model_hint = if self.hub_bot_model.is_empty() {
            "当前跟随平台默认模型；配置 Provider 后可直接点选模型。"
        } else {
            "已选择自定义模型。"
        };

        let mut form = form_panel().child(template_section);
        if let Some(role) = selected_role {
            let engine_choice = self.render_bot_engine_choice(cx);
            let quick_prompts = role.quick_prompts.join(" / ");
            let mut preview = div()
                .flex()
                .flex_col()
                .gap(dp(3.))
                .w_full()
                .px(dp(10.))
                .py(dp(8.))
                .rounded(dp(6.))
                .bg(rgb(0x0d1219))
                .border_1()
                .border_color(rgb(BORDER))
                .child(
                    div()
                        .flex()
                        .flex_row()
                        .items_center()
                        .flex_wrap()
                        .gap(dp(6.))
                        .child(
                            div()
                                .size(dp(9.))
                                .rounded_full()
                                .bg(rgb(role_color(&role.avatar_color))),
                        )
                        .child(
                            div()
                                .text_size(dp(13.))
                                .text_color(rgb(TEXT))
                                .child(role.name.clone()),
                        )
                        .child(
                            div()
                                .text_size(dp(10.))
                                .text_color(rgb(MUTED))
                                .child(format!(
                                    "分类 {} · 思考 {} · 颜色 {}",
                                    role.category, role.thinking_level, role.avatar_color
                                )),
                        ),
                )
                .child(
                    div()
                        .text_size(dp(11.))
                        .line_height(dp(16.))
                        .text_color(rgb(0xc8d1de))
                        .whitespace_normal()
                        .child(role.description.clone()),
                )
                .child(
                    div()
                        .text_size(dp(10.))
                        .line_height(dp(14.))
                        .text_color(rgb(MUTED))
                        .whitespace_normal()
                        .child(format!("系统提示词：{}", role.system_prompt)),
                );
            if !quick_prompts.is_empty() {
                preview = preview.child(
                    div()
                        .text_size(dp(10.))
                        .line_height(dp(14.))
                        .text_color(rgb(ACCENT))
                        .whitespace_normal()
                        .child(format!("快捷语：{quick_prompts}")),
                );
            }
            form = form
                .child(preview)
                .child(field(
                    "名称（默认模板名，可修改）",
                    self.hub_title_input.clone(),
                    dp(320.),
                ))
                .child(engine_choice)
                .child(choice_group("模型（可选）", model_chips))
                .child(
                    div()
                        .text_xs()
                        .text_color(rgb(MUTED))
                        .whitespace_normal()
                        .child(model_hint),
                )
                .child(form_actions(
                    "按模板创建 Bot",
                    "一键创建独立 Bot，提示词、思考级别与 Bot 颜色自动带入",
                    cx.listener(Self::on_hub_create),
                ));
        } else {
            let engine_choice = self.render_bot_engine_choice(cx);
            form = form
                .child(
                    div()
                        .flex()
                        .flex_row()
                        .flex_wrap()
                        .gap_2()
                        .w_full()
                        .child(field("名称", self.hub_title_input.clone(), dp(214.)))
                        .child(field("描述（可选）", self.hub_desc_input.clone(), dp(218.))),
                )
                .child(field_stretch(
                    "系统提示词（可选）",
                    self.hub_content_input.clone(),
                ))
                .child(engine_choice)
                .child(choice_group("模型（可选）", model_chips))
                .child(
                    div()
                        .text_xs()
                        .text_color(rgb(MUTED))
                        .whitespace_normal()
                        .child(model_hint),
                )
                .child(form_actions(
                    "创建 Bot",
                    "创建后可点「对话」直接开始会话",
                    cx.listener(Self::on_hub_create),
                ));
        }
        form
    }

    pub(crate) fn render_bot_engine_choice(&mut self, cx: &mut Context<Self>) -> Div {
        let engines = self.engines.clone();
        let mut chips = choice_chips();
        let default_engine = self.engine.trim();
        let default_label = if default_engine.is_empty() || default_engine == "fake" {
            "跟随平台默认".to_string()
        } else {
            format!("跟随平台默认（{default_engine}）")
        };
        chips = chips.child(toggle_chip(
            "hub-bot-engine-default",
            default_label,
            self.hub_bot_engine.is_empty(),
            cx.listener(|this, _, _, cx| {
                this.hub_bot_engine.clear();
                this.hub_error = None;
                cx.notify();
            }),
        ));
        let available: Vec<_> = engines
            .iter()
            .filter(|engine| engine.available)
            .cloned()
            .collect();
        for engine in &available {
            let name = engine.name.clone();
            let label = match engine.version.as_deref() {
                Some(version) => format!("{name} · {version}"),
                None => name.clone(),
            };
            let selected = self.hub_bot_engine == name;
            let value = name.clone();
            chips = chips.child(toggle_chip(
                format!("hub-bot-engine-{name}"),
                label,
                selected,
                cx.listener(move |this, _, _, cx| {
                    this.hub_bot_engine = value.clone();
                    this.hub_error = None;
                    cx.notify();
                }),
            ));
        }
        let hint = if available.is_empty() {
            "未读取到可用引擎；跟随平台默认，可在设置页点击「刷新引擎」重试。"
        } else {
            "Bot 默认跟随平台引擎；选择可用引擎可按 Bot 覆盖运行引擎。"
        };
        div()
            .flex()
            .flex_col()
            .gap(dp(3.))
            .w_full()
            .child(choice_group("引擎（可选）", chips))
            .child(
                div()
                    .text_xs()
                    .text_color(rgb(MUTED))
                    .whitespace_normal()
                    .child(hint),
            )
    }

    pub(crate) fn render_group_form(&mut self, cx: &mut Context<Self>) -> Div {
        let bots = bot_choices(self.hub_extra.as_ref());
        let empty_text = if self.hub_extra.is_some() {
            "暂无可用 Bot，请先到「Bot」标签创建"
        } else {
            "正在加载 Bot 列表…"
        };
        let mut coordinator_chips = choice_chips();
        if bots.is_empty() {
            coordinator_chips = coordinator_chips.child(
                div()
                    .text_xs()
                    .text_color(rgb(MUTED))
                    .child(empty_text),
            );
        }
        for (bot_id, label) in &bots {
            let active = self.group_coordinator.as_deref() == Some(bot_id.as_str());
            let value = bot_id.clone();
            coordinator_chips = coordinator_chips.child(toggle_chip(
                format!("group-coord-{bot_id}"),
                label.clone(),
                active,
                cx.listener(move |this, _, _, cx| {
                    let selected =
                        this.group_coordinator.as_deref() == Some(value.as_str());
                    if selected {
                        this.group_coordinator = None;
                    } else {
                        this.group_coordinator = Some(value.clone());
                        if !this.group_members.contains(&value) {
                            this.group_members.push(value.clone());
                        }
                    }
                    this.hub_error = None;
                    cx.notify();
                }),
            ));
        }
        let mut member_chips = choice_chips();
        if bots.is_empty() {
            member_chips = member_chips.child(
                div()
                    .text_xs()
                    .text_color(rgb(MUTED))
                    .child(empty_text),
            );
        }
        for (bot_id, label) in &bots {
            let active = self.group_members.iter().any(|member| member == bot_id);
            let value = bot_id.clone();
            member_chips = member_chips.child(toggle_chip(
                format!("group-member-{bot_id}"),
                label.clone(),
                active,
                cx.listener(move |this, _, _, cx| {
                    if let Some(index) = this
                        .group_members
                        .iter()
                        .position(|member| member == &value)
                    {
                        this.group_members.remove(index);
                    } else {
                        this.group_members.push(value.clone());
                    }
                    this.hub_error = None;
                    cx.notify();
                }),
            ));
        }
        form_panel()
            .child(
                div()
                    .flex()
                    .flex_row()
                    .flex_wrap()
                    .gap_2()
                    .w_full()
                    .child(field("群名", self.hub_title_input.clone(), dp(214.)))
                    .child(field("群公告（可选）", self.hub_extra_input.clone(), dp(218.))),
            )
            .child(choice_group("统筹 Bot（单选，可选）", coordinator_chips))
            .child(choice_group("成员 Bot（多选）", member_chips))
            .child(
                div()
                    .text_xs()
                    .text_color(rgb(MUTED))
                    .whitespace_normal()
                    .child("从现有 Bot 中直接选择，无需手填 Bot ID；选择统筹会自动加入成员，再次点击可取消。"),
            )
            .child(form_actions(
                "创建群聊",
                "创建后可点「群聊」直接进入群会话",
                cx.listener(Self::on_hub_create),
            ))
    }

    pub(crate) fn render_skill_import_form(&mut self, cx: &mut Context<Self>) -> Div {
        form_panel()
            .child(field_stretch(
                "本地技能路径（SKILL.md 文件或目录，支持 ~/）",
                self.hub_title_input.clone(),
            ))
            .child(field_stretch(
                "或粘贴 SKILL.md 内容（含 --- front matter ---，与路径二选一）",
                self.hub_content_input.clone(),
            ))
            .child(
                div()
                    .text_xs()
                    .text_color(rgb(MUTED))
                    .whitespace_normal()
                    .child("导入会自动解析 SKILL.md front matter 中的 name / description；目录会读取其中 SKILL.md，重名会被拒绝。"),
            )
            .child(form_actions(
                "导入技能",
                "导入后可在列表中启用/停用或删除",
                cx.listener(Self::on_hub_create),
            ))
    }

    pub(crate) fn render_memory_form(&mut self, cx: &mut Context<Self>) -> Div {
        let mut category_chips = choice_chips();
        for (value, label) in [
            ("about_you", "关于你"),
            ("work", "工作"),
            ("how_to", "方法 / 习惯"),
        ] {
            let active = self.hub_memory_category == value;
            let value = value.to_string();
            category_chips = category_chips.child(toggle_chip(
                format!("memory-category-{value}"),
                label,
                active,
                cx.listener(move |this, _, _, cx| {
                    this.hub_memory_category = value.clone();
                    this.hub_error = None;
                    cx.notify();
                }),
            ));
        }
        let mut scope_chips = choice_chips();
        for (value, label) in [("bot", "当前 Bot"), ("global", "全局")] {
            let active = self.hub_memory_scope == value;
            let value = value.to_string();
            scope_chips = scope_chips.child(toggle_chip(
                format!("memory-scope-{value}"),
                label,
                active,
                cx.listener(move |this, _, _, cx| {
                    this.hub_memory_scope = value.clone();
                    this.hub_error = None;
                    cx.notify();
                }),
            ));
        }
        form_panel()
            .child(field_stretch("记忆内容", self.hub_title_input.clone()))
            .child(
                div()
                    .flex()
                    .flex_row()
                    .flex_wrap()
                    .gap_2()
                    .w_full()
                    .child(field("原因 why（可选）", self.hub_desc_input.clone(), dp(214.)))
                    .child(field(
                        "做法 how（可选）",
                        self.hub_content_input.clone(),
                        dp(218.),
                    )),
            )
            .child(choice_group("类别", category_chips))
            .child(choice_group("范围", scope_chips))
            .child(form_actions(
                "保存记忆",
                "记忆会在该 Bot 后续会话中生效",
                cx.listener(Self::on_hub_create),
            ))
    }

    pub(crate) fn render_knowledge_form(&mut self, cx: &mut Context<Self>) -> Div {
        let mut scope_chips = choice_chips();
        for (value, label) in [
            ("bot", "当前 Bot / 群"),
            ("group", "群组"),
            ("global", "全局"),
        ] {
            let active = self.hub_knowledge_scope == value;
            let value = value.to_string();
            scope_chips = scope_chips.child(toggle_chip(
                format!("knowledge-scope-{value}"),
                label,
                active,
                cx.listener(move |this, _, _, cx| {
                    this.hub_knowledge_scope = value.clone();
                    this.hub_error = None;
                    cx.notify();
                }),
            ));
        }
        form_panel()
            .child(
                div()
                    .flex()
                    .flex_row()
                    .flex_wrap()
                    .gap_2()
                    .w_full()
                    .child(field("标题", self.hub_title_input.clone(), dp(214.)))
                    .child(field(
                        "标签（逗号分隔，可选）",
                        self.hub_desc_input.clone(),
                        dp(218.),
                    )),
            )
            .child(field_stretch("正文", self.hub_content_input.clone()))
            .child(choice_group("范围", scope_chips))
            .child(form_actions(
                "保存知识条目",
                "保存后会参与相关会话的知识检索",
                cx.listener(Self::on_hub_create),
            ))
    }

    pub(crate) fn render_routine_form(&mut self, cx: &mut Context<Self>) -> Div {
        let mut schedule_chips = choice_chips();
        for (index, (expression, label)) in [
            ("0 9 * * *", "每天 09:00"),
            ("0 * * * *", "每小时"),
            ("*/30 * * * *", "每 30 分钟"),
            ("0 9 * * 1", "每周一 09:00"),
        ]
        .into_iter()
        .enumerate()
        {
            let expression = expression.to_string();
            schedule_chips = schedule_chips.child(action_button(
                format!("routine-preset-{index}"),
                label,
                ButtonKind::Ghost,
                cx.listener(move |this, _, _, cx| {
                    TextInput::set_value(&this.hub_desc_input, expression.clone(), cx);
                    this.hub_error = None;
                    cx.notify();
                }),
            ));
        }
        let mut timezone_chips = choice_chips();
        for (value, label) in [
            ("local", "本地时区"),
            ("UTC", "UTC"),
            ("Asia/Shanghai", "北京时间"),
        ] {
            let active = self.hub_routine_timezone == value;
            let value = value.to_string();
            timezone_chips = timezone_chips.child(toggle_chip(
                format!("routine-timezone-{value}"),
                label,
                active,
                cx.listener(move |this, _, _, cx| {
                    this.hub_routine_timezone = value.clone();
                    this.hub_error = None;
                    cx.notify();
                }),
            ));
        }
        form_panel()
            .child(field_stretch("标题", self.hub_title_input.clone()))
            .child(field_stretch(
                "任务提示词",
                self.hub_content_input.clone(),
            ))
            .child(field_stretch(
                "执行计划（Cron：分 时 日 月 周）",
                self.hub_desc_input.clone(),
            ))
            .child(choice_group("快捷计划（点击填入 Cron）", schedule_chips))
            .child(choice_group("时区", timezone_chips))
            .child(
                div()
                    .text_xs()
                    .text_color(rgb(MUTED))
                    .whitespace_normal()
                    .child("例如 0 9 * * * 表示每天 09:00；可用快捷计划填入后再微调。"),
            )
            .child(form_actions(
                "创建例行任务",
                "创建后可按需启用或立即运行",
                cx.listener(Self::on_hub_create),
            ))
    }

    pub(crate) fn render_channel_form(&mut self, cx: &mut Context<Self>) -> Div {
        let mut kind_chips = choice_chips();
        for (value, label) in [
            ("webhook", "Webhook"),
            ("feishu", "飞书"),
            ("wecom", "企业微信"),
            ("slack", "Slack"),
            ("wechat", "微信"),
        ] {
            let active = self.hub_channel_kind == value;
            let value = value.to_string();
            kind_chips = kind_chips.child(toggle_chip(
                format!("channel-kind-{value}"),
                label,
                active,
                cx.listener(move |this, _, _, cx| {
                    this.hub_channel_kind = value.clone();
                    this.hub_error = None;
                    cx.notify();
                }),
            ));
        }
        let sessions = self.snapshot.sessions.clone();
        let mut session_chips = choice_chips();
        session_chips = session_chips.child(toggle_chip(
            "channel-session-auto",
            "自动创建新会话",
            self.hub_channel_session.is_empty(),
            cx.listener(|this, _, _, cx| {
                this.hub_channel_session.clear();
                this.hub_error = None;
                cx.notify();
            }),
        ));
        for session in sessions.into_iter().take(12) {
            let session_id = session.id.clone();
            let active = self.hub_channel_session == session_id;
            let label = short_text(&one_line(&session.title), 18);
            let value = session_id.clone();
            session_chips = session_chips.child(toggle_chip(
                format!("channel-session-{session_id}"),
                label,
                active,
                cx.listener(move |this, _, _, cx| {
                    if this.hub_channel_session == value {
                        this.hub_channel_session.clear();
                    } else {
                        this.hub_channel_session = value.clone();
                    }
                    this.hub_error = None;
                    cx.notify();
                }),
            ));
        }
        form_panel()
            .child(
                div()
                    .flex()
                    .flex_row()
                    .flex_wrap()
                    .items_end()
                    .gap_2()
                    .w_full()
                    .child(field("渠道名称", self.hub_title_input.clone(), dp(214.)))
                    .child(field("回复 URL（可选）", self.hub_desc_input.clone(), dp(218.))),
            )
            .child(choice_group("渠道类型", kind_chips))
            .child(choice_group("绑定会话（可选）", session_chips))
            .child(
                div()
                    .text_xs()
                    .text_color(rgb(MUTED))
                    .whitespace_normal()
                    .child("未选择会话时自动创建新会话；创建后会一次性显示渠道密钥。"),
            )
            .child(form_actions(
                "创建渠道",
                "可在列表中启用/停用或删除",
                cx.listener(Self::on_hub_create),
            ))
    }
}
