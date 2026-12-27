use super::*;

impl Launcher {
    pub(crate) fn reset_hub_choices(&mut self) {
        self.group_coordinator = None;
        self.group_members.clear();
        self.hub_bot_model.clear();
        self.hub_bot_engine.clear();
        self.hub_bot_role = None;
        self.hub_memory_category = "work".into();
        self.hub_memory_scope = "bot".into();
        self.hub_knowledge_scope = "bot".into();
        self.hub_routine_timezone = "local".into();
        self.hub_channel_kind = "webhook".into();
        self.hub_channel_session.clear();
    }

    pub(crate) fn clear_provider_inputs(&mut self, cx: &mut Context<Self>) {
        TextInput::clear(&self.provider_default_model_input, cx);
        TextInput::clear(&self.provider_token_env_input, cx);
        TextInput::clear(&self.provider_api_key_input, cx);
        TextInput::clear(&self.provider_price_in_input, cx);
        TextInput::clear(&self.provider_price_out_input, cx);
    }

    pub(crate) fn apply_agent_form_placeholders(&mut self, cx: &mut Context<Self>) {
        let (title, desc, content, extra) = if self.agent_form_mode == "external" {
            (
                "外部 Agent 名称",
                "启动命令（可执行文件）",
                "参数（每行一个，可选）",
                "环境变量（KEY=VALUE，多项用 ; 分隔）",
            )
        } else {
            (
                "Provider 名称",
                "类型 / 引擎（如 openai、pi、anthropic）",
                "模型列表（逗号或换行分隔，可选）",
                "Base URL（可选）",
            )
        };
        TextInput::set_placeholder(&self.hub_title_input, title, cx);
        TextInput::set_placeholder(&self.hub_desc_input, desc, cx);
        TextInput::set_placeholder(&self.hub_content_input, content, cx);
        TextInput::set_placeholder(&self.hub_extra_input, extra, cx);
    }

    pub(crate) fn switch_agent_form_mode(&mut self, mode: &'static str, cx: &mut Context<Self>) {
        if self.agent_form_mode != mode {
            self.agent_form_mode = mode.into();
            TextInput::clear(&self.hub_title_input, cx);
            TextInput::clear(&self.hub_desc_input, cx);
            TextInput::clear(&self.hub_content_input, cx);
            TextInput::clear(&self.hub_extra_input, cx);
            self.clear_provider_inputs(cx);
            self.apply_agent_form_placeholders(cx);
            self.hub_error = None;
            self.hub_notice = None;
            cx.notify();
        }
    }

    pub(crate) fn apply_provider_preset(&mut self, index: usize, cx: &mut Context<Self>) {
        let presets = provider_form_presets();
        if let Some((_, kind, base_url, token_env)) = presets.get(index).copied() {
            TextInput::set_value(&self.hub_desc_input, kind, cx);
            TextInput::set_value(&self.hub_extra_input, base_url, cx);
            TextInput::set_value(&self.provider_token_env_input, token_env, cx);
            self.hub_error = None;
            self.hub_notice = None;
            cx.notify();
        }
    }

    pub(crate) fn set_default_provider(&mut self, provider_id: String, cx: &mut Context<Self>) {
        let Some(base) = self.snapshot.settings.as_ref().map(|p| p.settings.clone()) else {
            self.hub_error = Some("设置尚未加载，无法切换默认 Provider".into());
            self.hub_notice = None;
            cx.notify();
            return;
        };
        let mut value = base;
        let Some(obj) = value.as_object_mut() else {
            self.hub_error = Some("设置格式异常".into());
            cx.notify();
            return;
        };
        let runtime = obj.entry("runtime").or_insert_with(|| json!({}));
        let Some(rt) = runtime.as_object_mut() else {
            self.hub_error = Some("设置格式异常".into());
            cx.notify();
            return;
        };
        rt.insert("providerId".into(), json!(provider_id));
        rt.insert("modelId".into(), Value::Null);
        rt.insert("baseUrl".into(), Value::Null);
        rt.insert("modelTokenEnv".into(), Value::Null);
        self.hub_error = None;
        self.hub_notice = Some("正在切换默认 Provider…".into());
        let _ = self.cmd_tx.send(Command::SaveSettings(value));
        cx.notify();
    }

    pub(crate) fn on_create_provider(
        &mut self,
        _: &ClickEvent,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let name = TextInput::value(&self.hub_title_input, cx).trim().to_string();
        if name.is_empty() {
            self.hub_error = Some("请填写 Provider 名称".into());
            self.hub_notice = None;
            cx.notify();
            return;
        }
        let kind_raw = TextInput::value(&self.hub_desc_input, cx).trim().to_string();
        let kind = if kind_raw.is_empty() {
            "openai".to_string()
        } else {
            kind_raw
        };
        let base_url = TextInput::value(&self.hub_extra_input, cx).trim().to_string();
        let models = split_model_list(&TextInput::value(&self.hub_content_input, cx));
        let default_model =
            TextInput::value(&self.provider_default_model_input, cx).trim().to_string();
        let token_env = TextInput::value(&self.provider_token_env_input, cx).trim().to_string();
        let api_key = TextInput::value(&self.provider_api_key_input, cx).trim().to_string();
        if !api_key.is_empty() && token_env.is_empty() {
            self.hub_error = Some("填写 API Key 时需同时填写 Token 环境变量名".into());
            self.hub_notice = None;
            cx.notify();
            return;
        }
        if !token_env.is_empty() && !valid_secret_name(&token_env) {
            self.hub_error =
                Some("Token 环境变量名只能包含字母、数字、_、-、.，且长度不超过 128".into());
            self.hub_notice = None;
            cx.notify();
            return;
        }
        let price_in = match parse_price(
            "输入价格",
            TextInput::value(&self.provider_price_in_input, cx).trim().to_string(),
        ) {
            Ok(value) => value,
            Err(error) => {
                self.hub_error = Some(error);
                self.hub_notice = None;
                cx.notify();
                return;
            }
        };
        let price_out = match parse_price(
            "输出价格",
            TextInput::value(&self.provider_price_out_input, cx).trim().to_string(),
        ) {
            Ok(value) => value,
            Err(error) => {
                self.hub_error = Some(error);
                self.hub_notice = None;
                cx.notify();
                return;
            }
        };
        let mut body = serde_json::Map::new();
        body.insert("name".into(), json!(name));
        body.insert("kind".into(), json!(kind));
        if !base_url.is_empty() {
            body.insert("baseUrl".into(), json!(base_url));
        }
        if !token_env.is_empty() {
            body.insert("tokenEnv".into(), json!(token_env));
        }
        body.insert("models".into(), json!(models));
        if !default_model.is_empty() {
            body.insert("defaultModel".into(), json!(default_model));
        }
        body.insert("inputPriceMicrosPer1k".into(), json!(price_in));
        body.insert("outputPriceMicrosPer1k".into(), json!(price_out));
        body.insert("enabled".into(), json!(true));
        let (secret_name, secret_value) = if api_key.is_empty() {
            (None, None)
        } else {
            (Some(token_env), Some(api_key))
        };
        self.hub_error = None;
        self.hub_notice = Some("正在保存 Provider…".into());
        let _ = self.cmd_tx.send(Command::CreateProvider {
            body: Value::Object(body),
            secret_name,
            secret_value,
        });
        cx.notify();
    }

    pub(crate) fn on_create_external_agent(
        &mut self,
        _: &ClickEvent,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let name = TextInput::value(&self.hub_title_input, cx).trim().to_string();
        let command = TextInput::value(&self.hub_desc_input, cx).trim().to_string();
        if name.is_empty() || command.is_empty() {
            self.hub_error = Some("请填写外部 Agent 名称和启动命令".into());
            self.hub_notice = None;
            cx.notify();
            return;
        }
        let args = match parse_mcp_args(&TextInput::value(&self.hub_content_input, cx)) {
            Ok(value) => value,
            Err(error) => {
                self.hub_error = Some(error);
                self.hub_notice = None;
                cx.notify();
                return;
            }
        };
        let env = match parse_mcp_env(&TextInput::value(&self.hub_extra_input, cx)) {
            Ok(value) => value,
            Err(error) => {
                self.hub_error = Some(error);
                self.hub_notice = None;
                cx.notify();
                return;
            }
        };
        let body = json!({
            "name": name,
            "command": command,
            "args": args,
            "env": env,
            "enabled": true,
        });
        self.hub_request(
            "POST",
            "/api/external-agents".into(),
            Some(body),
            cx,
        );
    }

    pub(crate) fn on_add_external_preset(&mut self, index: usize, cx: &mut Context<Self>) {
        let Some(preset) = self
            .hub_data
            .as_ref()
            .and_then(|value| value.get("agentPresets"))
            .and_then(Value::as_array)
            .and_then(|presets| presets.get(index))
            .cloned()
        else {
            self.hub_error = Some("Agent 预设不存在".into());
            cx.notify();
            return;
        };
        let name = preset
            .get("name")
            .and_then(Value::as_str)
            .unwrap_or("External Agent")
            .to_string();
        let Some(command) = preset
            .get("command")
            .and_then(Value::as_str)
            .filter(|value| !value.trim().is_empty())
            .map(str::to_string)
        else {
            self.hub_error = Some("预设缺少启动命令".into());
            cx.notify();
            return;
        };
        let body = json!({
            "name": name,
            "command": command,
            "args": preset.get("args").cloned().unwrap_or_else(|| json!([])),
            "env": preset.get("env").cloned().unwrap_or_else(|| json!({})),
            "enabled": true,
        });
        self.hub_request(
            "POST",
            "/api/external-agents".into(),
            Some(body),
            cx,
        );
    }

    pub(crate) fn on_set_provider_enabled(&mut self, id: String, enabled: bool, cx: &mut Context<Self>) {
        self.hub_request(
            "PATCH",
            format!("/api/providers/{id}"),
            Some(json!({"enabled": enabled})),
            cx,
        );
    }

    pub(crate) fn on_delete_provider(&mut self, id: String, cx: &mut Context<Self>) {
        self.hub_request("DELETE", format!("/api/providers/{id}"), None, cx);
    }

    pub(crate) fn set_default_engine(&mut self, engine: String, cx: &mut Context<Self>) {
        if engine.trim().is_empty() || engine == "fake" {
            self.hub_error = Some("请选择可用的本地引擎".into());
            self.hub_notice = None;
            cx.notify();
            return;
        }
        let Some(base) = self.snapshot.settings.as_ref().map(|p| p.settings.clone()) else {
            self.hub_error = Some("设置尚未加载，无法切换默认引擎".into());
            self.hub_notice = None;
            cx.notify();
            return;
        };
        let mut value = base;
        let Some(obj) = value.as_object_mut() else {
            self.hub_error = Some("设置格式异常".into());
            self.hub_notice = None;
            cx.notify();
            return;
        };
        let runtime = obj.entry("runtime").or_insert_with(|| json!({}));
        let Some(rt) = runtime.as_object_mut() else {
            self.hub_error = Some("设置格式异常".into());
            self.hub_notice = None;
            cx.notify();
            return;
        };
        rt.insert("engine".into(), json!(engine.clone()));
        self.hub_error = None;
        self.hub_notice = Some(format!("正在设置默认引擎为 {engine}…"));
        let _ = self.cmd_tx.send(Command::SaveSettings(value));
        cx.notify();
    }

    pub(crate) fn refresh_hub_engines(&mut self, cx: &mut Context<Self>) {
        self.hub_notice = Some("正在刷新引擎…".into());
        self.hub_error = None;
        self.api_request("engines_refresh", "POST", "/api/engines/refresh".into(), None);
        cx.notify();
    }

    pub(crate) fn on_delete_secret(&mut self, name: String, cx: &mut Context<Self>) {
        self.hub_request("DELETE", format!("/api/secrets/{name}"), None, cx);
    }

    pub(crate) fn begin_update_secret(
        &mut self,
        name: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.secret_edit_name = Some(name);
        self.hub_agent_scroll.scroll_to_item(0);
        TextInput::clear(&self.secret_edit_input, cx);
        TextInput::focus(&self.secret_edit_input, window, cx);
        self.hub_error = None;
        self.hub_notice = None;
        cx.notify();
    }

    pub(crate) fn cancel_update_secret(
        &mut self,
        _: &ClickEvent,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.secret_edit_name = None;
        TextInput::clear(&self.secret_edit_input, cx);
        self.hub_error = None;
        cx.notify();
    }

    pub(crate) fn on_update_secret(
        &mut self,
        _: &ClickEvent,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(name) = self.secret_edit_name.clone() else {
            return;
        };
        let value = TextInput::value(&self.secret_edit_input, cx)
            .trim()
            .to_string();
        if value.is_empty() {
            self.hub_error = Some("API Key 不能为空".into());
            self.hub_notice = None;
            cx.notify();
            return;
        }
        self.hub_error = None;
        self.hub_notice = Some("正在更新 API Key…".into());
        self.api_request(
            "secret_update",
            "PUT",
            format!("/api/secrets/{name}"),
            Some(json!({"value": value})),
        );
        cx.notify();
    }

    pub(crate) fn on_delete_external_agent(&mut self, id: String, cx: &mut Context<Self>) {
        self.hub_request("DELETE", format!("/api/external-agents/{id}"), None, cx);
    }

    pub(crate) fn load_hub_tab(&mut self, cx: &mut Context<Self>) {
        self.hub_data = None;
        self.hub_extra = None;
        self.hub_error = None;
        if self.hub_tab == HubTab::Agent {
            self.hub_agent_scroll.scroll_to_item(0);
        }
        self.api_request("hub", "GET", self.hub_tab.path().to_string(), None);
        if matches!(self.hub_tab, HubTab::Agent | HubTab::Bots) {
            self.api_request("hub_engine_capabilities", "GET", "/api/engines".into(), None);
        }
        if self.hub_tab == HubTab::Bots {
            self.api_request("hub_extra", "GET", "/api/models".into(), None);
            self.api_request("bot_roles", "GET", "/api/bot-roles".into(), None);
        }
        if self.hub_tab == HubTab::Groups {
            self.api_request("hub_extra", "GET", "/api/bots".into(), None);
        }
        if self.hub_tab == HubTab::Skills {
            self.api_request("hub_extra", "GET", "/api/skill-proposals".into(), None);
        }
        if self.hub_tab == HubTab::Memory {
            self.api_request("hub_extra", "GET", "/api/memory-proposals?status=pending".into(), None);
        }
        if self.hub_tab == HubTab::Audit {
            self.api_request("hub_extra", "GET", "/api/grants".into(), None);
        }
        cx.notify();
    }

    pub(crate) fn reload_hub(&mut self, _: &ClickEvent, _window: &mut Window, cx: &mut Context<Self>) {
        self.hub_notice = None;
        self.load_hub_tab(cx);
    }

    pub(crate) fn on_toggle_tasks(
        &mut self,
        _: &ClickEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.session_menu = None;
        if self.show_tasks {
            self.show_tasks = false;
            TextInput::focus(&self.msg_input, window, cx);
        } else {
            self.show_tasks = true;
            self.show_settings = false;
            self.show_hub = false;
            self.workspace_editor_open = false;
            self.renaming = false;
            self.rename_id = None;
            window.focus(&self._focus_handle, cx);
            self.load_computer_rules();
        }
        cx.notify();
    }

    pub(crate) fn on_toggle_hub(
        &mut self,
        _: &ClickEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.session_menu = None;
        if self.show_hub {
            self.show_hub = false;
            self.hub_error = None;
            self.hub_notice = None;
            TextInput::focus(&self.msg_input, window, cx);
        } else {
            self.show_hub = true;
            self.show_hub_form = false;
            self.show_settings = false;
            self.show_tasks = false;
            self.workspace_editor_open = false;
            window.focus(&self._focus_handle, cx);
            self.load_hub_tab(cx);
        }
        cx.notify();
    }

    pub(crate) fn on_switch_hub_tab(&mut self, tab: HubTab, cx: &mut Context<Self>) {
        if self.hub_tab != tab {
            self.hub_tab = tab;
            self.show_hub_form = false;
            self.hub_notice = None;
            self.hub_error = None;
            self.reset_hub_choices();
            TextInput::clear(&self.hub_title_input, cx);
            TextInput::clear(&self.hub_desc_input, cx);
            TextInput::clear(&self.hub_content_input, cx);
            TextInput::clear(&self.hub_extra_input, cx);
            let (title, desc, content, extra) = tab.placeholders();
            TextInput::set_placeholder(&self.hub_title_input, title, cx);
            TextInput::set_placeholder(&self.hub_desc_input, desc, cx);
            TextInput::set_placeholder(&self.hub_content_input, content, cx);
            TextInput::set_placeholder(&self.hub_extra_input, extra, cx);
            if tab == HubTab::Agent {
                self.agent_form_mode = "provider".into();
                self.clear_provider_inputs(cx);
                self.apply_agent_form_placeholders(cx);
            }
            self.load_hub_tab(cx);
        }
    }

    pub(crate) fn on_toggle_hub_form(
        &mut self,
        _: &ClickEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.show_hub_form = !self.show_hub_form;
        if self.show_hub_form {
            if self.hub_tab == HubTab::Agent {
                self.hub_agent_scroll.scroll_to_item(0);
            }
            TextInput::focus(&self.hub_title_input, window, cx);
        } else if self.hub_tab == HubTab::Bots {
            self.hub_bot_role = None;
        }
        cx.notify();
    }

    pub(crate) fn on_approval_decision(
        &mut self,
        id: String,
        decision: &'static str,
        scope: Option<&'static str>,
        cx: &mut Context<Self>,
    ) {
        let mut body = json!({"decision": decision});
        if let Some(scope) = scope {
            body["scope"] = json!(scope);
        }
        self.action_error = None;
        self.api_request(
            "approval",
            "POST",
            format!("/api/approvals/{id}/decide"),
            Some(body),
        );
        cx.notify();
    }

    pub(crate) fn hub_request(
        &mut self,
        method: &str,
        path: String,
        body: Option<Value>,
        cx: &mut Context<Self>,
    ) {
        self.hub_error = None;
        self.hub_notice = None;
        self.api_request("hub_mutation", method, path, body);
        cx.notify();
    }

    pub(crate) fn on_hub_create(
        &mut self,
        _: &ClickEvent,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let title = TextInput::value(&self.hub_title_input, cx).trim().to_string();
        let desc = TextInput::value(&self.hub_desc_input, cx).trim().to_string();
        let content = TextInput::value(&self.hub_content_input, cx).trim().to_string();
        let extra = TextInput::value(&self.hub_extra_input, cx).trim().to_string();
        let mut body = serde_json::Map::new();
        let missing = |field: &str| format!("请填写{field}");
        match self.hub_tab {
            HubTab::Bots => {
                let selected_role_id = self.hub_bot_role.clone().filter(|id| {
                    self.hub_bot_roles
                        .as_ref()
                        .map(|roles| roles.iter().any(|role| &role.id == id))
                        .unwrap_or(false)
                });
                if let Some(role_id) = selected_role_id {
                    let mut role_body = serde_json::Map::new();
                    role_body.insert("roleId".into(), json!(role_id));
                    if !title.is_empty() {
                        role_body.insert("name".into(), json!(title));
                    }
                    if !self.hub_bot_model.is_empty() {
                        role_body.insert("modelId".into(), json!(self.hub_bot_model));
                    }
                    if !self.hub_bot_engine.is_empty() {
                        role_body.insert("engine".into(), json!(self.hub_bot_engine));
                    }
                    self.hub_request(
                        "POST",
                        "/api/bots/from-role".into(),
                        Some(Value::Object(role_body)),
                        cx,
                    );
                    return;
                }
                if title.is_empty() {
                    self.hub_error = Some(missing("名称"));
                    cx.notify();
                    return;
                }
                body.insert("name".into(), json!(title));
                body.insert("description".into(), json!(desc));
                body.insert("systemPrompt".into(), json!(content));
                if !self.hub_bot_model.is_empty() {
                    body.insert("modelId".into(), json!(self.hub_bot_model));
                }
                if !self.hub_bot_engine.is_empty() {
                    body.insert("engine".into(), json!(self.hub_bot_engine));
                }
            }
            HubTab::Groups => {
                if title.is_empty() {
                    self.hub_error = Some(missing("群名"));
                    cx.notify();
                    return;
                }
                let coordinator = self.group_coordinator.clone();
                let mut members = self.group_members.clone();
                if let Some(coordinator_id) = coordinator.as_ref() {
                    if !members.contains(coordinator_id) {
                        members.push(coordinator_id.clone());
                    }
                }
                if coordinator.is_none() && members.is_empty() {
                    self.hub_error = Some("请至少选择一个成员 Bot".into());
                    cx.notify();
                    return;
                }
                body.insert("name".into(), json!(title));
                if let Some(coordinator_id) = coordinator {
                    body.insert("coordinatorBotId".into(), json!(coordinator_id));
                }
                body.insert("memberIds".into(), json!(members));
                body.insert("announcement".into(), json!(extra));
            }
            HubTab::Skills => {
                if !title.is_empty() && !content.is_empty() {
                    self.hub_error = Some(
                        "技能路径和粘贴内容请二选一，避免导入来源不明确".into(),
                    );
                    cx.notify();
                    return;
                }
                if title.is_empty() && content.is_empty() {
                    self.hub_error = Some(
                        "请填写技能目录/SKILL.md 路径，或粘贴 SKILL.md 内容".into(),
                    );
                    cx.notify();
                    return;
                }
                let payload = if !title.is_empty() {
                    json!({"path": expand_home_path(&title)})
                } else {
                    json!({"content": content})
                };
                self.hub_request(
                    "POST",
                    "/api/skills/import".into(),
                    Some(payload),
                    cx,
                );
                return;
            }
            HubTab::Memory => {
                if title.is_empty() {
                    self.hub_error = Some(missing("记忆内容"));
                    cx.notify();
                    return;
                }
                let category = self.hub_memory_category.as_str();
                if !matches!(category, "about_you" | "work" | "how_to") {
                    self.hub_error = Some("请选择有效的记忆类别".into());
                    cx.notify();
                    return;
                }
                let scope = self.hub_memory_scope.as_str();
                if !matches!(scope, "bot" | "global") {
                    self.hub_error = Some("请选择有效的记忆范围".into());
                    cx.notify();
                    return;
                }
                body.insert("text".into(), json!(title));
                body.insert("why".into(), json!(desc));
                body.insert("how".into(), json!(content));
                body.insert("category".into(), json!(category));
                body.insert("scope".into(), json!(scope));
            }
            HubTab::Knowledge => {
                if title.is_empty() {
                    self.hub_error = Some(missing("标题"));
                    cx.notify();
                    return;
                }
                let scope = self.hub_knowledge_scope.as_str();
                if !matches!(scope, "bot" | "group" | "global") {
                    self.hub_error = Some("请选择有效的知识范围".into());
                    cx.notify();
                    return;
                }
                body.insert("title".into(), json!(title));
                body.insert("tags".into(), json!(desc));
                body.insert("content".into(), json!(content));
                body.insert("scope".into(), json!(scope));
            }
            HubTab::Routines => {
                if title.is_empty() || desc.is_empty() || content.is_empty() {
                    self.hub_error = Some("请填写标题、执行计划和任务提示词".into());
                    cx.notify();
                    return;
                }
                body.insert("title".into(), json!(title));
                body.insert("schedule".into(), json!(desc));
                body.insert("prompt".into(), json!(content));
                body.insert("timezone".into(), json!(self.hub_routine_timezone));
            }
            HubTab::Mcp => {
                if title.is_empty() || desc.is_empty() {
                    self.hub_error = Some("请填写 MCP 名称和命令".into());
                    cx.notify();
                    return;
                }
                let args = match parse_mcp_args(&content) {
                    Ok(value) => value,
                    Err(error) => {
                        self.hub_error = Some(error);
                        cx.notify();
                        return;
                    }
                };
                let env = match parse_mcp_env(&extra) {
                    Ok(value) => value,
                    Err(error) => {
                        self.hub_error = Some(error);
                        cx.notify();
                        return;
                    }
                };
                body.insert("name".into(), json!(title));
                body.insert("command".into(), json!(desc));
                body.insert("args".into(), args);
                body.insert("env".into(), env);
            }
            HubTab::Channels => {
                if title.is_empty() {
                    self.hub_error = Some(missing("渠道名称"));
                    cx.notify();
                    return;
                }
                let kind = self.hub_channel_kind.as_str();
                if !matches!(kind, "webhook" | "feishu" | "wecom" | "slack" | "wechat") {
                    self.hub_error = Some("请选择有效的渠道类型".into());
                    cx.notify();
                    return;
                }
                body.insert("name".into(), json!(title));
                if !desc.is_empty() {
                    body.insert("replyUrl".into(), json!(desc));
                }
                if !self.hub_channel_session.is_empty() {
                    body.insert("sessionId".into(), json!(self.hub_channel_session));
                }
                body.insert("kind".into(), json!(kind));
            }
            HubTab::Audit => {
                self.hub_error = Some("记录标签不支持新增".into());
                cx.notify();
                return;
            }
            HubTab::Agent => {
                self.hub_error = Some("请在 Agent 表单内使用对应的添加按钮".into());
                cx.notify();
                return;
            }
            HubTab::Collaboration => {
                self.hub_error = Some("协作标签不支持新增".into());
                cx.notify();
                return;
            }
        }
        self.hub_request(
            "POST",
            self.hub_tab.path().to_string(),
            Some(Value::Object(body)),
            cx,
        );
    }
}
