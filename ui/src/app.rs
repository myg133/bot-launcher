use super::*;

impl Launcher {
    pub(crate) fn new(
        window: &mut Window,
        initial: LaunchOptions,
        control_listener: ipc::ControlListener,
        event_tx: Sender<Event>,
        event_rx: std::sync::mpsc::Receiver<Event>,
        pet_control_tx: mpsc::Sender<pet::PetControl>,
        cx: &mut Context<Self>,
    ) -> Self {
        let resident = initial.resident;
        let (cmd_tx, cmd_rx) = mpsc::channel();
        let base_url =
            std::env::var("BOT_LAUNCHER_URL").unwrap_or_else(|_| worker::DEFAULT_URL.to_string());
        worker::spawn(base_url, cmd_rx, event_tx.clone());
        ipc::spawn_listener(control_listener, event_tx);

        let initial_message_placeholder = "输入消息…";
        let msg_input = cx.new(|cx| {
            TextInput::new_multiline(initial_message_placeholder, "", 4, window, cx)
        });
        msg_input.update(cx, |input, cx| {
            input.set_enter_submits(initial.mode == WindowMode::Quick, cx);
            input.set_max_lines(
                if initial.mode == WindowMode::Quick {
                    3
                } else {
                    4
                },
                cx,
            );
        });
        let question_input = cx.new(|cx| {
            TextInput::new("输入回答或人工接管补充说明（可选）", "", window, cx)
        });
        let rename_input = cx.new(|cx| TextInput::new("会话标题", "", window, cx));
        let workspace_dir_input =
            cx.new(|cx| TextInput::new("会话工作目录（留空使用默认）", "", window, cx));
        let workspace_location_path_input =
            cx.new(|cx| TextInput::new("工作位置目录路径", "", window, cx));
        let workspace_location_label_input =
            cx.new(|cx| TextInput::new("标签（可选）", "", window, cx));
        let model_id_input = cx.new(|cx| TextInput::new("模型 ID（可选）", "", window, cx));
        let base_url_input = cx.new(|cx| TextInput::new("Base URL（可选）", "", window, cx));
        let token_env_input = cx.new(|cx| TextInput::new("Token 环境变量名（可选）", "", window, cx));
        let budget_input = cx.new(|cx| TextInput::new("1800", "", window, cx));
        let heartbeat_input = cx.new(|cx| TextInput::new("5", "", window, cx));
        let lease_input = cx.new(|cx| TextInput::new("30", "", window, cx));
        let hotkey_input = cx.new(|cx| TextInput::new("$mod+Shift+p", "", window, cx));
        let width_input = cx.new(|cx| TextInput::new("680", "", window, cx));
        let height_input = cx.new(|cx| TextInput::new("460", "", window, cx));
        let quick_height_input = cx.new(|cx| TextInput::new("500", "", window, cx));
        let hub_title_input = cx.new(|cx| TextInput::new("Bot 名称", "", window, cx));
        let hub_desc_input = cx.new(|cx| TextInput::new("描述（可选）", "", window, cx));
        let hub_content_input =
            cx.new(|cx| TextInput::new_multiline("系统提示词（可选）", "", 4, window, cx));
        let hub_extra_input = cx.new(|cx| TextInput::new("模型 ID（可选）", "", window, cx));
        let computer_rule_app =
            cx.new(|cx| TextInput::new("应用 ID / 包名（如 firefox）", "", window, cx));
        let provider_default_model_input =
            cx.new(|cx| TextInput::new("默认模型（可选）", "", window, cx));
        let provider_token_env_input =
            cx.new(|cx| TextInput::new("Token 环境变量名（可选）", "", window, cx));
        let provider_api_key_input =
            cx.new(|cx| TextInput::new("API Key（加密保存，可选）", "", window, cx));
        let provider_price_in_input =
            cx.new(|cx| TextInput::new("输入价格（微单位/1K tokens）", "", window, cx));
        let provider_price_out_input =
            cx.new(|cx| TextInput::new("输出价格（微单位/1K tokens）", "", window, cx));
        let secret_edit_input =
            cx.new(|cx| TextInput::new("新的 API Key（加密保存，不回显）", "", window, cx));
        let focus_handle = cx.focus_handle();
        let activation_subscription = cx.observe_window_activation(window, |this, window, cx| {
            let active = window.is_window_active();
            if this.window_active != active {
                this.window_active = active;
                this.sync_worker_window_state();
            }
            if !this.quick_mode || this.hidden {
                return;
            }
            let settled = this.quick_shown_at.elapsed() >= Duration::from_millis(250);
            if window.is_window_active() {
                this.quick_window_active = true;
                this.quick_activation_epoch = this.quick_activation_epoch.wrapping_add(1);
                if settled {
                    this.quick_activation_armed = true;
                }
            } else {
                this.quick_window_active = false;
                if this.quick_activation_armed && settled {
                    this.quick_activation_armed = false;
                    this.schedule_quick_blur_hide(cx);
                }
            }
        });

        let mut launcher = Self {
            cmd_tx,
            pet_control_tx,
            snapshot: Snapshot::default(),
            msg_input,
            question_input,
            rename_input,
            model_id_input,
            base_url_input,
            token_env_input,
            budget_input,
            heartbeat_input,
            lease_input,
            hotkey_input,
            width_input,
            height_input,
            quick_height_input,
            engine: String::new(),
            sandbox_mode: "auto".into(),
            ui_scale: 1.0,
            pet_enabled: true,
            pet_synced: false,
            pet_user_override: None,
            show_advanced_settings: false,
            show_all_tools: false,
            show_category_permissions: false,
            reload_settings_on_next_snapshot: false,
            sandbox_network: false,
            settings_loaded: false,
            allowed_tools: Vec::new(),
            auto_approve_tools: Vec::new(),
            category_permissions: HashMap::new(),
            mcp_permission: "never".into(),
            security_preset: "custom".into(),
            policy_touched: HashSet::new(),
            vision_enabled: false,
            vision_auto_install: true,
            vision_models: vec!["yolo11n".into(), "ppocrv4".into()],
            vision_payload: None,
            engines: Vec::new(),
            quick_mode: initial.mode == WindowMode::Quick,
            hidden: resident,
            full_window_size: (DEFAULT_FULL_WINDOW_W, DEFAULT_FULL_WINDOW_H),
            quick_window_height: QUICK_WINDOW_H,
            full_origin: None,
            pending_window_placement: if initial.mode == WindowMode::Quick {
                Some(WindowMode::Quick)
            } else {
                None
            },
            pending_minimize: resident,
            pending_activate: false,
            quick_scroll: gpui::ScrollHandle::new(),
            quick_auto_scroll: true,
            _activation_subscription: activation_subscription,
            show_settings: initial.show_settings,
            show_tasks: false,
            renaming: false,
            rename_id: None,
            session_menu: None,
            provider_picker_open: false,
            workspace_editor_open: false,
            workspace_loaded_id: None,
            workspace_dir_input,
            workspace_location_path_input,
            workspace_location_label_input,
            workspace_read_only: false,
            workspace_error: None,
            workspace_notice: None,
            window_active: !resident,
            worker_window_state: (false, true),
            settings_error: None,
            settings_notice: None,
            action_error: None,
            pending_send: None,
            thinking_expanded: HashMap::new(),
            tool_expanded: HashSet::new(),
            messages_scroll: gpui::ScrollHandle::new(),
            messages_auto_scroll: true,
            scroll_key: String::new(),
            pending_resize: None,
            pending_scale: None,
            pending_focus_input: initial.mode == WindowMode::Quick
                && !initial.show_settings
                && !resident,
            quick_activation_armed: false,
            quick_window_active: false,
            quick_activation_epoch: 0,
            quick_attention_key: String::new(),
            quick_shown_at: std::time::Instant::now(),
            show_hub: false,
            show_hub_form: false,
            hub_tab: HubTab::Bots,
            hub_data: None,
            hub_extra: None,
            hub_agent_scroll: gpui::ScrollHandle::new(),
            hub_bot_roles: None,
            hub_bot_role: None,
            hub_error: None,
            hub_notice: None,
            hub_title_input,
            hub_desc_input,
            hub_content_input,
            hub_extra_input,
            computer_rules: None,
            computer_rule_app,
            provider_default_model_input,
            provider_token_env_input,
            provider_api_key_input,
            provider_price_in_input,
            provider_price_out_input,
            secret_edit_name: None,
            secret_edit_input,
            group_coordinator: None,
            group_members: Vec::new(),
            hub_bot_model: String::new(),
            hub_bot_engine: String::new(),
            hub_memory_category: "work".into(),
            hub_memory_scope: "bot".into(),
            hub_knowledge_scope: "bot".into(),
            hub_routine_timezone: "local".into(),
            hub_channel_kind: "webhook".into(),
            hub_channel_session: String::new(),
            _focus_handle: focus_handle,
        };
        if resident {
            launcher.sync_worker_window_state();
        }
        launcher.reload_settings_on_next_snapshot = initial.show_settings;
        if let Some(session_id) = initial.session_id.clone() {
            let _ = launcher.cmd_tx.send(Command::Select(session_id));
        }
        if initial.new_session {
            let _ = launcher.cmd_tx.send(Command::NewSession);
        }
        if initial.show_settings {
            let _ = launcher.cmd_tx.send(Command::RefreshSettings);
        }
        if launcher.quick_mode {
            launcher.begin_quick_activation_grace(cx);
        }
        launcher.start_event_loop(cx, event_rx);
        launcher
    }

    fn begin_quick_activation_grace(&mut self, cx: &mut Context<Self>) {
        self.quick_shown_at = std::time::Instant::now();
        self.quick_activation_armed = false;
        self.quick_window_active = false;
        self.quick_activation_epoch = self.quick_activation_epoch.wrapping_add(1);
        cx.spawn(async move |this, cx| {
            cx.background_executor()
                .timer(Duration::from_millis(320))
                .await;
            let _ = this.update(cx, |this, cx| {
                if this.quick_mode && !this.hidden {
                    this.quick_activation_armed = true;
                    cx.notify();
                }
            });
        })
        .detach();
    }

    fn schedule_quick_blur_hide(&mut self, cx: &mut Context<Self>) {
        self.quick_activation_epoch = self.quick_activation_epoch.wrapping_add(1);
        let epoch = self.quick_activation_epoch;
        cx.spawn(async move |this, cx| {
            cx.background_executor()
                .timer(Duration::from_millis(220))
                .await;
            let _ = this.update(cx, |this, cx| {
                if this.quick_mode
                    && !this.hidden
                    && !this.quick_window_active
                    && this.quick_activation_epoch == epoch
                {
                    this.hide_from_control(cx);
                }
            });
        })
        .detach();
    }

    pub(crate) fn start_event_loop(
        &mut self,
        cx: &mut Context<Self>,
        events: mpsc::Receiver<Event>,
    ) {
        cx.spawn(async move |this, cx| {
            loop {
                let delay = match this.update(cx, |launcher, _| launcher.event_loop_delay()) {
                    Ok(delay) => delay,
                    Err(_) => break,
                };
                cx.background_executor().timer(delay).await;
                let mut batch = Vec::new();
                while let Ok(event) = events.try_recv() {
                    batch.push(event);
                }
                if batch.is_empty() {
                    continue;
                }
                if this
                    .update(cx, |launcher, cx| launcher.on_events(batch, cx))
                    .is_err()
                {
                    break;
                }
            }
        })
        .detach();
    }

    pub(crate) fn on_events(&mut self, events: Vec<Event>, cx: &mut Context<Self>) {
        for event in events {
            match event {
                Event::Snapshot(snapshot) => self.apply_snapshot(snapshot, cx),
                Event::SendAccepted => {
                    self.pending_send = None;
                    self.action_error = None;
                }
                Event::RenameDone(Ok(())) => {
                    self.renaming = false;
                    self.rename_id = None;
                    self.action_error = None;
                    self.pending_focus_input = true;
                }
                Event::RenameDone(Err(error)) => {
                    self.action_error = Some(error);
                }
                Event::SessionDeleted(Ok(_)) => {
                    self.session_menu = None;
                    self.action_error = None;
                    self.pending_focus_input = true;
                }
                Event::SessionDeleted(Err(error)) => {
                    self.session_menu = None;
                    self.action_error = Some(error);
                }
                Event::Saved(Ok(payload)) => {
                    self.settings_error = None;
                    self.settings_notice = Some("设置已保存".into());
                    self.pet_user_override = None;
                    self.snapshot.settings = Some(payload.clone());
                    self.apply_settings_payload(&payload, cx);
                    if self.show_hub
                        && matches!(self.hub_tab, HubTab::Agent | HubTab::Models)
                    {
                        self.hub_notice = Some(if self.hub_tab == HubTab::Models {
                            "模型配置已更新".into()
                        } else {
                            "Agent 配置已更新".into()
                        });
                        self.hub_error = None;
                        self.load_hub_tab(cx);
                    }
                }
                Event::Saved(Err(error)) => {
                    if self.show_hub
                        && matches!(self.hub_tab, HubTab::Agent | HubTab::Models)
                    {
                        self.hub_notice = None;
                        self.hub_error = Some(error.clone());
                    }
                    if self.quick_mode {
                        self.action_error = Some(error.clone());
                    }
                    self.settings_notice = None;
                    self.settings_error = Some(error);
                }
                Event::PetSaved(Ok(())) => {
                    self.pet_user_override = None;
                    self.action_error = None;
                }
                Event::PetSaved(Err(error)) => {
                    self.pet_user_override = None;
                    self.action_error = Some(format!("保存桌宠开关失败：{error}"));
                }
                Event::ActionError(error) => {
                    if let Some(text) = self.pending_send.take() {
                        if TextInput::value(&self.msg_input, cx).trim().is_empty() {
                            TextInput::set_value(&self.msg_input, text, cx);
                        }
                    }
                    self.action_error = Some(error);
                }
                Event::Control(request) => self.on_control(request, cx),
                Event::ApiResult { tag, result } => match tag.as_str() {
                    "hub" => match result {
                        Ok(value) => {
                            self.hub_data = Some(value);
                            self.hub_error = None;
                        }
                        Err(error) => {
                            self.hub_error = Some(error);
                        }
                    },
                    "hub_extra" => {
                        if let Ok(value) = result {
                            self.hub_extra = Some(value);
                        }
                    }
                    "computer_rules" => match result {
                        Ok(value) => {
                            self.computer_rules = Some(value);
                        }
                        Err(error) => {
                            self.action_error = Some(format!("读取电脑应用规则失败：{error}"));
                        }
                    },
                    "computer_rule_mutation" => match result {
                        Ok(_) => {
                            self.action_error = None;
                            TextInput::clear(&self.computer_rule_app, cx);
                            self.load_computer_rules();
                            let _ = self.cmd_tx.send(Command::Refresh);
                        }
                        Err(error) => {
                            self.action_error = Some(format!("保存电脑应用规则失败：{error}"));
                        }
                    },
                    "hub_engine_capabilities" => {
                        if let Ok(value) = result {
                            self.engines = model::parse_engine_capabilities(&value);
                        }
                    }
                    "engines_refresh" => match result {
                        Ok(value) => {
                            self.engines = model::parse_engine_capabilities(&value);
                            self.settings_error = None;
                            self.settings_notice = Some("引擎状态已刷新".into());
                            if self.show_hub && self.hub_tab == HubTab::Agent {
                                self.hub_error = None;
                                self.hub_notice = Some("引擎状态已刷新".into());
                            }
                        }
                        Err(error) => {
                            self.settings_notice = None;
                            self.settings_error = Some(format!("刷新引擎失败：{error}"));
                            if self.show_hub && self.hub_tab == HubTab::Agent {
                                self.hub_notice = None;
                                self.hub_error = Some(format!("刷新引擎失败：{error}"));
                            }
                        }
                    },
                    "vision_install" => match result {
                        Ok(value) => {
                            self.settings_error = None;
                            let state = value
                                .get("state")
                                .and_then(Value::as_str)
                                .unwrap_or("downloading");
                            self.settings_notice = Some(format!("模型安装任务已启动（{state}）"));
                            let _ = self.cmd_tx.send(Command::Refresh);
                        }
                        Err(error) => {
                            self.settings_notice = None;
                            self.settings_error = Some(format!("模型安装失败：{error}"));
                        }
                    },
                    "bot_roles" => match result {
                        Ok(value) => {
                            self.hub_bot_roles = Some(parse_bot_roles(&value));
                        }
                        Err(error) => {
                            if self.hub_bot_roles.is_none() {
                                self.hub_bot_roles = Some(Vec::new());
                            }
                            self.hub_error = Some(format!("内置 Bot 模板加载失败：{error}"));
                        }
                    },
                    "secret_update" => match result {
                        Ok(_) => {
                            self.hub_notice = Some("API Key 已更新并加密保存".into());
                            self.hub_error = None;
                            self.secret_edit_name = None;
                            TextInput::clear(&self.secret_edit_input, cx);
                            self.load_hub_tab(cx);
                        }
                        Err(error) => {
                            self.hub_notice = None;
                            self.hub_error = Some(error);
                        }
                    },
                    "hub_mutation" => match result {
                        Ok(value) => {
                            self.hub_notice = Some(
                                value
                                    .get("secret")
                                    .and_then(Value::as_str)
                                    .map(|secret| {
                                        format!(
                                            "渠道已创建 · 密钥仅显示一次: {secret}"
                                        )
                                    })
                                    .unwrap_or_else(|| "操作成功".into()),
                            );
                            self.hub_error = None;
                            self.show_hub_form = false;
                            self.reset_hub_choices();
                            TextInput::clear(&self.hub_title_input, cx);
                            TextInput::clear(&self.hub_desc_input, cx);
                            TextInput::clear(&self.hub_content_input, cx);
                            TextInput::clear(&self.hub_extra_input, cx);
                            self.clear_provider_inputs(cx);
                            self.secret_edit_name = None;
                            TextInput::clear(&self.secret_edit_input, cx);
                            let _ = self.cmd_tx.send(Command::Refresh);
                            self.load_hub_tab(cx);
                        }
                        Err(error) => {
                            self.hub_notice = None;
                            self.hub_error = Some(error);
                        }
                    },
                    "provider_created" => match result {
                        Ok(_) => {
                            self.hub_notice = Some("模型 Provider 已添加".into());
                            self.hub_error = None;
                            self.show_hub_form = false;
                            self.reset_hub_choices();
                            TextInput::clear(&self.hub_title_input, cx);
                            TextInput::clear(&self.hub_desc_input, cx);
                            TextInput::clear(&self.hub_content_input, cx);
                            TextInput::clear(&self.hub_extra_input, cx);
                            self.clear_provider_inputs(cx);
                            self.secret_edit_name = None;
                            TextInput::clear(&self.secret_edit_input, cx);
                            let _ = self.cmd_tx.send(Command::Refresh);
                            self.load_hub_tab(cx);
                        }
                        Err(error) => {
                            self.hub_notice = None;
                            self.hub_error = Some(error);
                        }
                    },
                    "approval" => match result {
                        Ok(_) => {
                            self.action_error = None;
                            let _ = self.cmd_tx.send(Command::Refresh);
                        }
                        Err(error) => {
                            self.action_error = Some(error);
                        }
                    },
                    "task_action" => match result {
                        Ok(_) => {
                            self.action_error = None;
                            let _ = self.cmd_tx.send(Command::Refresh);
                        }
                        Err(error) => {
                            self.action_error = Some(error);
                        }
                    },
                    "user_question" => match result {
                        Ok(_) => {
                            self.action_error = None;
                            TextInput::clear(&self.question_input, cx);
                            let _ = self.cmd_tx.send(Command::Refresh);
                        }
                        Err(error) => {
                            self.action_error = Some(error);
                        }
                    },
                    "workspace_save" | "workspace_location_add" | "workspace_location_remove" => {
                        self.on_workspace_result(tag.as_str(), result, cx);
                    }
                    "computer_stop"
                    | "computer_pause"
                    | "computer_resume"
                    | "computer_foreground"
                    | "computer_confirmation"
                    | "computer_emergency_stop" => match result {
                        Ok(_) => {
                            self.action_error = None;
                            let _ = self.cmd_tx.send(Command::Refresh);
                        }
                        Err(error) => {
                            self.action_error = Some(error);
                        }
                    },
                    _ => {}
                },
            }
        }
        cx.notify();
    }

    pub(crate) fn apply_snapshot(&mut self, snapshot: Snapshot, cx: &mut Context<Self>) {
        let incoming_settings = snapshot
            .settings
            .as_ref()
            .map(|payload| payload.settings.clone());
        let current_settings = self
            .snapshot
            .settings
            .as_ref()
            .map(|payload| payload.settings.clone());
        let settings_changed = incoming_settings != current_settings;
        if !self.settings_loaded
            || self.reload_settings_on_next_snapshot
            || (settings_changed && !self.show_settings)
        {
            if let Some(payload) = snapshot.settings.as_ref() {
                self.apply_settings_payload(payload, cx);
                self.reload_settings_on_next_snapshot = false;
            }
        } else if settings_changed && self.show_settings {
            self.settings_notice =
                Some("检测到配置已更新，可点击「重新读取」载入最新值".into());
        }
        if !self.pet_synced {
            self.apply_pet_enabled(self.pet_enabled);
        }
        if self.snapshot.selected_id != snapshot.selected_id {
            self.renaming = false;
            self.rename_id = None;
            self.session_menu = None;
            self.messages_auto_scroll = true;
            self.quick_auto_scroll = true;
        }
        let scroll_key = snapshot
            .detail
            .as_ref()
            .map(|detail| {
                format!(
                    "{}:{}:{}:{}:{}:{}",
                    detail.id,
                    detail.messages.len(),
                    detail
                        .latest_run
                        .as_ref()
                        .map(|run| run.provisional_text.len())
                        .unwrap_or(0),
                    detail
                        .latest_run
                        .as_ref()
                        .map(|run| run.thinking_text.len())
                        .unwrap_or(0),
                    detail
                        .latest_run
                        .as_ref()
                        .map(|run| run.events.len())
                        .unwrap_or(0),
                    detail
                        .latest_run
                        .as_ref()
                        .map(|run| run.status.as_str())
                        .unwrap_or("")
                )
            })
            .unwrap_or_default();
        let (attention, attention_key) = quick_attention(&snapshot);
        let attention_changed = attention_key != self.quick_attention_key;
        self.quick_attention_key = attention_key;
        let should_scroll = scroll_key != self.scroll_key;
        self.scroll_key = scroll_key;
        self.vision_payload = snapshot.vision.clone();
        self.engines = snapshot.engines.clone();
        self.snapshot = snapshot;
        if self.workspace_editor_open {
            self.sync_workspace_inputs(cx);
        }
        if should_scroll && self.messages_auto_scroll {
            self.messages_scroll.scroll_to_bottom();
        }
        if self.quick_mode {
            if attention && attention_changed {
                self.quick_scroll.scroll_to_top_of_item(0);
            } else if !attention
                && (should_scroll || attention_changed)
                && self.quick_auto_scroll
            {
                self.quick_scroll.scroll_to_bottom();
            }
        }
    }

    pub(crate) fn apply_settings_payload(
        &mut self,
        payload: &SettingsPayload,
        cx: &mut Context<Self>,
    ) {
        let Some(settings) = model::parse_settings(&payload.settings) else {
            return;
        };
        self.engine = settings.runtime.engine;
        TextInput::set_value(
            &self.model_id_input,
            settings.runtime.model_id.unwrap_or_default(),
            cx,
        );
        TextInput::set_value(
            &self.base_url_input,
            settings.runtime.base_url.unwrap_or_default(),
            cx,
        );
        TextInput::set_value(
            &self.token_env_input,
            settings.runtime.model_token_env.unwrap_or_default(),
            cx,
        );
        TextInput::set_value(
            &self.budget_input,
            settings.runtime.budget_seconds.to_string(),
            cx,
        );
        TextInput::set_value(
            &self.heartbeat_input,
            settings.runtime.heartbeat_interval_seconds.to_string(),
            cx,
        );
        TextInput::set_value(
            &self.lease_input,
            settings.runtime.lease_seconds.to_string(),
            cx,
        );
        TextInput::set_value(&self.hotkey_input, settings.ui.hotkey, cx);
        TextInput::set_value(&self.width_input, settings.ui.width.to_string(), cx);
        TextInput::set_value(&self.height_input, settings.ui.height.to_string(), cx);
        TextInput::set_value(
            &self.quick_height_input,
            settings.ui.quick_height.to_string(),
            cx,
        );
        self.sandbox_mode = settings.sandbox.mode;
        self.sandbox_network = settings.sandbox.network;
        self.ui_scale = settings.ui.scale;
        if self.pet_user_override.is_none() {
            self.apply_pet_enabled(settings.ui.pet_enabled);
        }
        if self.ui_scale.is_finite() && (0.75..=1.5).contains(&self.ui_scale) {
            self.pending_scale = Some(self.ui_scale);
        }
        self.allowed_tools = settings.policy.allowed_tools;
        self.auto_approve_tools = settings.policy.auto_approve_tools;
        self.category_permissions = settings.policy.category_permissions;
        self.mcp_permission = if settings.policy.mcp_permission.trim().is_empty() {
            "never".into()
        } else {
            settings.policy.mcp_permission
        };
        self.security_preset = if settings.policy.security_preset.trim().is_empty() {
            "custom".into()
        } else {
            settings.policy.security_preset.clone()
        };
        self.policy_touched.clear();
        self.vision_enabled = settings.vision.enabled;
        self.vision_auto_install = settings.vision.auto_install;
        self.vision_models = settings.vision.models;
        let valid_width = settings.ui.width >= 360 && settings.ui.width <= 2400;
        let valid_height = settings.ui.height >= 240 && settings.ui.height <= 1600;
        if valid_width && valid_height {
            let full_size = (settings.ui.width as f32, settings.ui.height as f32);
            self.full_window_size = full_size;
            if !self.quick_mode {
                self.pending_resize = Some(full_size);
            }
        }
        if settings.ui.quick_height >= 240 && settings.ui.quick_height <= 1600 {
            let quick_height = settings.ui.quick_height as f32;
            if (self.quick_window_height - quick_height).abs() > f32::EPSILON {
                self.quick_window_height = quick_height;
                if self.quick_mode {
                    self.pending_resize = Some((QUICK_WINDOW_W, self.quick_window_height));
                    self.pending_window_placement = Some(WindowMode::Quick);
                }
            }
        }
        self.settings_loaded = true;
    }

    pub(crate) fn apply_pet_enabled(&mut self, enabled: bool) {
        self.pet_enabled = enabled;
        self.pet_synced = true;
        let _ = self
            .pet_control_tx
            .send(pet::PetControl::SetEnabled(enabled));
    }

    pub(crate) fn set_pet_enabled(&mut self, enabled: bool, cx: &mut Context<Self>) {
        self.apply_pet_enabled(enabled);
        self.pet_user_override = Some(enabled);
        let _ = self.cmd_tx.send(Command::SetPetEnabled(enabled));
        cx.notify();
    }

    pub(crate) fn event_loop_delay(&self) -> Duration {
        if self.hidden {
            Duration::from_millis(160)
        } else if self.quick_mode || self.window_active {
            Duration::from_millis(45)
        } else {
            Duration::from_millis(120)
        }
    }

    pub(crate) fn sync_worker_window_state(&mut self) {
        let state = (self.hidden, self.window_active && !self.hidden);
        if self.worker_window_state == state {
            return;
        }
        self.worker_window_state = state;
        let _ = self.cmd_tx.send(Command::SetWindowState {
            hidden: state.0,
            active: state.1,
        });
    }

    pub(crate) fn apply_pending_window_state(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(scale) = self.pending_scale.take() {
            window.set_rem_size(px(16.0 * scale));
        }
        if let Some((width, height)) = self.pending_resize.take() {
            window.resize(size(px(width), px(height)));
        }
        if let Some(mode) = self.pending_window_placement.take() {
            ipc::schedule_window_geometry(
                mode,
                window.scale_factor(),
                self.full_window_size,
                (QUICK_WINDOW_W, self.quick_window_height),
                self.full_origin,
            );
        }
        if self.pending_minimize {
            self.pending_minimize = false;
            if self.hidden {
                window.minimize_window();
            }
        }
        if self.pending_activate {
            self.pending_activate = false;
            if !self.hidden {
                window.activate_window();
            }
        }
        if self.pending_focus_input {
            self.pending_focus_input = false;
            let input = self.msg_input.clone();
            window.defer(cx, move |window, cx| {
                TextInput::focus(&input, window, cx);
            });
        }
    }

    pub(crate) fn hide_window(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.hidden {
            self.quick_activation_armed = false;
            return;
        }
        if !self.hide_externally() {
            window.minimize_window();
        }
        self.pending_activate = false;
        self.hidden = true;
        self.quick_activation_armed = false;
        self.quick_window_active = false;
        self.quick_activation_epoch = self.quick_activation_epoch.wrapping_add(1);
        self.session_menu = None;
        self.window_active = false;
        self.sync_worker_window_state();
        cx.notify();
    }

    fn hide_externally(&self) -> bool {
        #[cfg(target_os = "linux")]
        {
            if !ipc::i3_session() {
                return false;
            }
            std::process::Command::new("i3-msg")
                .args(["-q", "[class=\"bot-launcher-ui\"] move scratchpad"])
                .status()
                .map(|status| status.success())
                .unwrap_or(false)
        }
        #[cfg(not(target_os = "linux"))]
        {
            false
        }
    }

    fn show_externally(&self) -> bool {
        #[cfg(target_os = "linux")]
        {
            ipc::reveal_launcher_x11()
        }
        #[cfg(not(target_os = "linux"))]
        {
            false
        }
    }

    fn reveal_if_hidden(&mut self) {
        self.pending_minimize = false;
        if self.hidden {
            if !self.show_externally() {
                self.pending_activate = true;
            }
            self.hidden = false;
            self.window_active = true;
            self.sync_worker_window_state();
            let _ = self.cmd_tx.send(Command::Refresh);
        }
        self.pending_activate = true;
    }

    fn reveal_from_control(&mut self) {
        self.pending_minimize = false;
        if self.hidden {
            self.reveal_if_hidden();
        } else {
            let _ = self.show_externally();
            self.pending_activate = true;
        }
    }

    fn hide_from_control(&mut self, cx: &mut Context<Self>) {
        if self.hidden {
            return;
        }
        if !self.hide_externally() {
            self.pending_minimize = true;
        }
        self.pending_activate = false;
        self.hidden = true;
        self.quick_activation_armed = false;
        self.quick_window_active = false;
        self.quick_activation_epoch = self.quick_activation_epoch.wrapping_add(1);
        self.session_menu = None;
        self.window_active = false;
        self.sync_worker_window_state();
        cx.notify();
    }

    fn configure_message_input(&mut self, quick: bool, cx: &mut Context<Self>) {
        self.msg_input.update(cx, |input, cx| {
            input.set_enter_submits(quick, cx);
            input.set_max_lines(if quick { 3 } else { 4 }, cx);
        });
        TextInput::set_placeholder(
            &self.msg_input,
            if quick {
                "输入消息，Enter 发送 · Shift+Enter 换行"
            } else {
                "输入消息…（Ctrl+Enter 发送，Enter 换行）"
            },
            cx,
        );
    }

    pub(crate) fn sync_messages_auto_scroll(&mut self) {
        self.messages_auto_scroll = scroll_is_at_bottom(
            self.messages_scroll.offset().y.as_f32(),
            self.messages_scroll.max_offset().y.as_f32(),
        );
    }

    pub(crate) fn sync_quick_auto_scroll(&mut self) {
        self.quick_auto_scroll = scroll_is_at_bottom(
            self.quick_scroll.offset().y.as_f32(),
            self.quick_scroll.max_offset().y.as_f32(),
        );
    }

    pub(crate) fn switch_to_quick(&mut self, cx: &mut Context<Self>) {
        let was_quick = self.quick_mode;
        if !was_quick {
            self.full_origin = ipc::window_origin();
        }
        self.quick_mode = true;
        self.quick_activation_armed = false;
        self.show_settings = false;
        self.show_hub = false;
        self.show_hub_form = false;
        self.show_tasks = false;
        self.workspace_editor_open = false;
        self.renaming = false;
        self.rename_id = None;
        self.session_menu = None;
        if !was_quick {
            self.pending_resize = Some((QUICK_WINDOW_W, self.quick_window_height));
        }
        self.pending_window_placement = Some(WindowMode::Quick);
        self.pending_focus_input = true;
        self.configure_message_input(true, cx);
        self.begin_quick_activation_grace(cx);
        self.quick_auto_scroll = true;
        if quick_attention(&self.snapshot).0 {
            self.quick_scroll.scroll_to_top_of_item(0);
        } else {
            self.quick_scroll.scroll_to_bottom();
        }
    }

    pub(crate) fn switch_to_full(&mut self, cx: &mut Context<Self>) {
        let was_quick = self.quick_mode;
        self.quick_mode = false;
        self.quick_activation_armed = false;
        self.quick_window_active = false;
        self.quick_activation_epoch = self.quick_activation_epoch.wrapping_add(1);
        self.show_hub = false;
        self.show_hub_form = false;
        self.show_tasks = false;
        self.show_settings = false;
        self.workspace_editor_open = false;
        self.renaming = false;
        self.rename_id = None;
        self.session_menu = None;
        if was_quick {
            self.pending_resize = Some(self.full_window_size);
            self.pending_window_placement = Some(WindowMode::Full);
        }
        self.pending_focus_input = true;
        self.messages_auto_scroll = true;
        self.configure_message_input(false, cx);
    }

    pub(crate) fn on_control(&mut self, request: ControlRequest, cx: &mut Context<Self>) {
        if matches!(
            request.action,
            ControlAction::ShowQuick | ControlAction::ShowFull
        ) {
            if let Some(session_id) = request.session_id.clone() {
                let _ = self.cmd_tx.send(Command::Select(session_id));
            }
        }
        match request.action {
            ControlAction::ToggleQuick => {
                if self.hidden {
                    self.switch_to_quick(cx);
                    self.reveal_if_hidden();
                } else {
                    self.hide_from_control(cx);
                }
            }
            ControlAction::ShowQuick => {
                self.switch_to_quick(cx);
                self.reveal_from_control();
            }
            ControlAction::ShowFull => {
                self.switch_to_full(cx);
                self.reveal_from_control();
            }
            ControlAction::NewQuick => {
                self.switch_to_quick(cx);
                self.reveal_from_control();
                self.action_error = None;
                let _ = self.cmd_tx.send(Command::NewSession);
            }
            ControlAction::ShowSettings => {
                self.switch_to_full(cx);
                self.reveal_from_control();
                self.show_settings = true;
                self.pending_focus_input = false;
                self.reload_settings_on_next_snapshot = true;
                let _ = self.cmd_tx.send(Command::RefreshSettings);
            }
            ControlAction::ShowPet => self.set_pet_enabled(true, cx),
            ControlAction::HidePet => self.set_pet_enabled(false, cx),
            ControlAction::TogglePet => {
                let enabled = !self.pet_enabled;
                self.set_pet_enabled(enabled, cx);
            }
            ControlAction::Hide => self.hide_from_control(cx),
            ControlAction::Quit => {
                self.hide_from_control(cx);
                cx.quit();
            }
        }
        cx.notify();
    }

    pub(crate) fn api_request(&self, tag: &str, method: &str, path: String, body: Option<Value>) {
        let _ = self.cmd_tx.send(Command::Api {
            tag: tag.to_string(),
            method: method.to_string(),
            path,
            body,
        });
    }
}

pub(crate) fn scroll_is_at_bottom(offset_y: f32, max_y: f32) -> bool {
    let max = max_y.max(0.0);
    if max <= 0.5 {
        return true;
    }
    let current = (-offset_y).max(0.0);
    max - current <= 8.0
}

fn quick_attention(snapshot: &Snapshot) -> (bool, String) {
    let approvals = snapshot
        .pending_approvals
        .iter()
        .map(|approval| approval.id.as_str())
        .collect::<Vec<_>>()
        .join(",");
    let mut attention = !snapshot.pending_approvals.is_empty();
    let mut prompt_ids = Vec::new();
    if let Some(run) = snapshot
        .detail
        .as_ref()
        .and_then(|detail| detail.latest_run.as_ref())
        .filter(|run| model::run_is_active(run))
    {
        if let Some(question) = run.user_question.as_ref() {
            attention = true;
            prompt_ids.push(
                question
                    .get("id")
                    .and_then(Value::as_str)
                    .unwrap_or("question")
                    .to_string(),
            );
        }
        if let Some(confirmation) = run.computer_confirmation.as_ref() {
            attention = true;
            prompt_ids.push(
                confirmation
                    .get("id")
                    .and_then(Value::as_str)
                    .unwrap_or("computer")
                    .to_string(),
            );
        }
        if run.computer_paused || run.computer_activity_state.is_some() {
            attention = true;
            prompt_ids.push("computer-state".to_string());
        }
    }
    (attention, format!("{approvals}|{}", prompt_ids.join(",")))
}
