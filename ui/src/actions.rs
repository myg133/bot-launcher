use super::*;

impl Launcher {
    pub(crate) fn on_copy_selection(
        &mut self,
        _: &CopySelection,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let _ = crate::selectable_text::copy_active_selection(cx);
    }

    pub(crate) fn on_start_bot_chat(
        &mut self,
        bot_id: Option<String>,
        group_id: Option<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let _ = self.cmd_tx.send(Command::NewSessionIn {
            bot_id,
            group_id,
            title: None,
        });
        self.show_hub = false;
        self.show_settings = false;
        self.show_tasks = false;
        self.workspace_editor_open = false;
        self.action_error = None;
        TextInput::focus(&self.msg_input, window, cx);
        cx.notify();
    }

    pub(crate) fn selected_session(&self) -> Option<(String, String)> {
        self.snapshot
            .detail
            .as_ref()
            .map(|detail| (detail.id.clone(), detail.title.clone()))
            .or_else(|| {
                let id = self.snapshot.selected_id.as_ref()?;
                self.snapshot
                    .sessions
                    .iter()
                    .find(|session| &session.id == id)
                    .map(|session| (session.id.clone(), session.title.clone()))
            })
    }

    pub(crate) fn send_message(&mut self, cx: &mut Context<Self>) {
        if !self.snapshot.online {
            self.action_error = Some("本地守护进程未连接".into());
            cx.notify();
            return;
        }
        let active = self
            .snapshot
            .detail
            .as_ref()
            .and_then(|detail| detail.latest_run.as_ref())
            .map(model::run_is_active)
            .unwrap_or(false);
        if active {
            self.action_error = Some("当前会话仍在运行，请等待完成或先取消".into());
            cx.notify();
            return;
        }
        let text = TextInput::value(&self.msg_input, cx).trim().to_string();
        if text.is_empty() {
            self.action_error = Some("消息不能为空".into());
            cx.notify();
            return;
        }
        if text.chars().count() > 32_000 {
            self.action_error = Some("单条消息不能超过 32000 个字符".into());
            cx.notify();
            return;
        }
        self.action_error = None;
        self.messages_auto_scroll = true;
        self.quick_auto_scroll = true;
        self.pending_send = Some(text.clone());
        TextInput::clear(&self.msg_input, cx);
        let _ = self.cmd_tx.send(Command::Send(text));
    }

    pub(crate) fn on_retry_message(&mut self, text: String, cx: &mut Context<Self>) {
        let active = self
            .snapshot
            .detail
            .as_ref()
            .and_then(|detail| detail.latest_run.as_ref())
            .map(model::run_is_active)
            .unwrap_or(false);
        if active {
            self.action_error = Some("当前会话仍在运行，请等待完成或先取消".into());
            cx.notify();
            return;
        }
        let text = text.trim().to_string();
        if text.is_empty() {
            self.action_error = Some("消息不能为空".into());
            cx.notify();
            return;
        }
        if text.chars().count() > 32_000 {
            self.action_error = Some("单条消息不能超过 32000 个字符".into());
            cx.notify();
            return;
        }
        self.action_error = None;
        self.messages_auto_scroll = true;
        self.quick_auto_scroll = true;
        self.pending_send = Some(text.clone());
        let _ = self.cmd_tx.send(Command::Send(text));
        cx.notify();
    }

    pub(crate) fn submit_rename(&mut self, cx: &mut Context<Self>) {
        let Some(id) = self.rename_id.clone() else {
            self.renaming = false;
            return;
        };
        let title = TextInput::value(&self.rename_input, cx).trim().to_string();
        if title.is_empty() || title.chars().count() > 120 {
            self.action_error = Some("会话标题应为 1–120 个字符".into());
            cx.notify();
            return;
        }
        self.action_error = None;
        let _ = self.cmd_tx.send(Command::Rename { id, title });
        cx.notify();
    }

    pub(crate) fn parse_u32_in_range(
        name: &str,
        input: &Entity<TextInput>,
        min: u32,
        max: u32,
        cx: &gpui::App,
    ) -> Result<u32, String> {
        let value = TextInput::value(input, cx).trim().parse::<u32>().map_err(|_| {
            format!("{name} 必须是 {min}–{max} 之间的整数")
        })?;
        if value < min || value > max {
            return Err(format!("{name} 需在 {min}–{max} 之间"));
        }
        Ok(value)
    }

    pub(crate) fn build_settings(&self, cx: &gpui::App) -> Result<Settings, String> {
        let engine = self.engine.trim().to_string();
        if engine.is_empty() {
            return Err("请选择引擎".into());
        }
        let optional = |input: &Entity<TextInput>| {
            let value = TextInput::value(input, cx).trim().to_string();
            if value.is_empty() {
                None
            } else {
                Some(value)
            }
        };
        let budget_seconds =
            Self::parse_u32_in_range("单次运行超时（秒）", &self.budget_input, 5, 86_400, cx)?;
        let heartbeat_interval_seconds = Self::parse_u32_in_range(
            "心跳间隔（秒）",
            &self.heartbeat_input,
            1,
            3_600,
            cx,
        )?;
        let lease_seconds =
            Self::parse_u32_in_range("租约秒数", &self.lease_input, 2, 3_600, cx)?;
        if heartbeat_interval_seconds >= lease_seconds {
            return Err("心跳间隔必须小于租约秒数".into());
        }
        let idle_timeout_seconds = self
            .snapshot
            .settings
            .as_ref()
            .and_then(|payload| payload.settings.get("runtime"))
            .and_then(|runtime| runtime.get("idleTimeoutSeconds"))
            .and_then(Value::as_u64)
            .unwrap_or(300) as u32;
        let width = Self::parse_u32_in_range("窗口宽度", &self.width_input, 360, 2_400, cx)?;
        let height = Self::parse_u32_in_range("窗口高度", &self.height_input, 240, 1_600, cx)?;
        let quick_height =
            Self::parse_u32_in_range("临时窗口高度", &self.quick_height_input, 240, 1_600, cx)?;
        let hotkey = TextInput::value(&self.hotkey_input, cx).trim().to_string();
        if hotkey.is_empty() {
            return Err("热键不能为空（仅在高级设置中修改，需与 i3 配置一致）".into());
        }
        let scale = self.ui_scale;
        if !scale.is_finite() || !(0.75..=1.5).contains(&scale) {
            return Err("界面缩放在 0.75–1.5 之间".into());
        }
        if !matches!(
            self.sandbox_mode.as_str(),
            "off" | "auto" | "bwrap" | "seatbelt" | "adapter"
        ) {
            return Err(
                "请选择有效的沙箱模式（auto / bwrap / seatbelt / adapter / off）".into(),
            );
        }
        let mut auto_approve_tools = self.auto_approve_tools.clone();
        auto_approve_tools.retain(|name| self.allowed_tools.contains(name));
        let provider_id = self
            .snapshot
            .settings
            .as_ref()
            .and_then(|payload| payload.settings.get("runtime"))
            .and_then(|runtime| runtime.get("providerId"))
            .and_then(Value::as_str)
            .map(str::to_string);
        Ok(Settings {
            runtime: model::RuntimeSettings {
                engine,
                model_id: optional(&self.model_id_input),
                base_url: optional(&self.base_url_input),
                model_token_env: optional(&self.token_env_input),
                provider_id,
                budget_seconds,
                heartbeat_interval_seconds,
                lease_seconds,
                idle_timeout_seconds,
            },
            policy: model::PolicySettings {
                security_preset: self.security_preset.clone(),
                allowed_tools: self.allowed_tools.clone(),
                auto_approve_tools,
                category_permissions: self.category_permissions.clone(),
                mcp_permission: self.mcp_permission.clone(),
            },
            ui: model::UiSettings {
                hotkey,
                width,
                height,
                quick_height,
                scale,
                pet_enabled: self.pet_enabled,
            },
            sandbox: model::SandboxSettings {
                mode: self.sandbox_mode.clone(),
                network: if self.sandbox_mode == "off" {
                    false
                } else {
                    self.sandbox_network
                },
                allowed_domains: Vec::new(),
            },
            vision: model::VisionSettings {
                enabled: self.vision_enabled,
                auto_install: self.vision_auto_install,
                models: self.vision_models.clone(),
            },
        })
    }

    pub(crate) fn save_settings(&mut self, cx: &mut Context<Self>) {
        match self.build_settings(cx) {
            Ok(settings) => match serde_json::to_value(settings) {
                Ok(mut value) => {
                    if let Some(base) = self
                        .snapshot
                        .settings
                        .as_ref()
                        .map(|payload| payload.settings.clone())
                    {
                        if let Some(allowed) = base.pointer("/sandbox/allowedDomains") {
                            if let Some(sandbox) = value.get_mut("sandbox").and_then(Value::as_object_mut) {
                                sandbox.insert("allowedDomains".into(), allowed.clone());
                            }
                        }
                        merge_missing_settings(&mut value, &base);
                    }
                    self.settings_error = None;
                    self.settings_notice = Some("正在保存…".into());
                    let _ = self.cmd_tx.send(Command::SaveSettings(value));
                }
                Err(error) => self.settings_error = Some(error.to_string()),
            },
            Err(error) => self.settings_error = Some(error),
        }
        cx.notify();
    }

    pub(crate) fn set_tool_policy(&mut self, name: String, mode: &str, cx: &mut Context<Self>) {
        if apply_tool_policy(
            &mut self.allowed_tools,
            &mut self.auto_approve_tools,
            &name,
            mode,
        ) {
            self.security_preset = "custom".into();
            self.policy_touched.insert(name);
            self.settings_notice = None;
            cx.notify();
        }
    }

    pub(crate) fn set_mcp_permission(&mut self, mode: &str, cx: &mut Context<Self>) {
        if apply_mcp_permission(&mut self.mcp_permission, mode) {
            self.security_preset = "custom".into();
            self.settings_notice = None;
            cx.notify();
        }
    }

    pub(crate) fn set_category_permission(&mut self, category: &str, mode: &str, cx: &mut Context<Self>) {
        if apply_category_permission(&mut self.category_permissions, category, mode) {
            self.security_preset = "custom".into();
            self.settings_notice = None;
            cx.notify();
        }
    }

    pub(crate) fn apply_security_preset(&mut self, level: String, cx: &mut Context<Self>) {
        self.security_preset = level;
        self.settings_notice = Some("正在应用安全等级…".into());
        self.save_settings(cx);
    }

    pub(crate) fn on_hide_action(
        &mut self,
        _: &HideWindow,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.session_menu = None;
        self.hide_window(window, cx);
    }

    pub(crate) fn on_hide_click(
        &mut self,
        _: &ClickEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.session_menu = None;
        self.hide_window(window, cx);
    }

    pub(crate) fn on_quit_click(
        &mut self,
        _: &ClickEvent,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.session_menu = None;
        cx.quit();
    }

    pub(crate) fn on_emergency_stop_action(
        &mut self,
        _: &EmergencyStopComputer,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.action_error = None;
        self.api_request(
            "computer_emergency_stop",
            "POST",
            "/api/computer/emergency-stop".into(),
            Some(json!({"reason": "launcher 急停快捷键"})),
        );
        cx.notify();
    }

    pub(crate) fn on_computer_pause(&mut self, run_id: String, cx: &mut Context<Self>) {
        self.action_error = None;
        self.api_request(
            "computer_pause",
            "POST",
            format!("/api/runs/{run_id}/computer/pause"),
            Some(json!({"reason": "用户从 launcher 暂停电脑操作"})),
        );
        cx.notify();
    }

    pub(crate) fn on_computer_resume(&mut self, run_id: String, cx: &mut Context<Self>) {
        self.action_error = None;
        self.api_request(
            "computer_resume",
            "POST",
            format!("/api/runs/{run_id}/computer/resume"),
            None,
        );
        cx.notify();
    }

    pub(crate) fn on_computer_stop(&mut self, run_id: String, cx: &mut Context<Self>) {
        self.action_error = None;
        self.api_request(
            "computer_stop",
            "POST",
            format!("/api/runs/{run_id}/computer/stop"),
            Some(json!({"reason": "用户从 launcher 停止电脑操作"})),
        );
        cx.notify();
    }

    pub(crate) fn on_computer_emergency_stop(&mut self, cx: &mut Context<Self>) {
        self.action_error = None;
        self.api_request(
            "computer_emergency_stop",
            "POST",
            "/api/computer/emergency-stop".into(),
            Some(json!({"reason": "用户从 launcher 急停全部电脑操作"})),
        );
        cx.notify();
    }

    pub(crate) fn on_computer_confirmation(
        &mut self,
        confirmation_id: String,
        decision: &'static str,
        cx: &mut Context<Self>,
    ) {
        self.action_error = None;
        self.api_request(
            "computer_confirmation",
            "POST",
            format!("/api/computer/confirmations/{confirmation_id}/resolve"),
            Some(json!({"decision": decision})),
        );
        cx.notify();
    }

    pub(crate) fn on_question_option(&mut self, question_id: String, option_id: String, cx: &mut Context<Self>) {
        self.action_error = None;
        let text = TextInput::value(&self.question_input, cx).trim().to_string();
        let mut body = json!({"action": "answer", "optionId": option_id});
        if !text.is_empty() {
            body["text"] = json!(text);
        }
        self.api_request(
            "user_question",
            "POST",
            format!("/api/user-questions/{question_id}/resolve"),
            Some(body),
        );
        cx.notify();
    }

    pub(crate) fn on_question_submit(
        &mut self,
        question_id: String,
        handoff: bool,
        cx: &mut Context<Self>,
    ) {
        let text = TextInput::value(&self.question_input, cx).trim().to_string();
        self.action_error = None;
        if !handoff && text.is_empty() {
            self.action_error = Some("请输入回答内容".into());
            cx.notify();
            return;
        }
        let mut body = json!({"action": if handoff { "continue" } else { "answer" }});
        if !text.is_empty() {
            body["text"] = json!(text);
        }
        self.api_request(
            "user_question",
            "POST",
            format!("/api/user-questions/{question_id}/resolve"),
            Some(body),
        );
        cx.notify();
    }

    pub(crate) fn on_question_skip(&mut self, question_id: String, cx: &mut Context<Self>) {
        self.action_error = None;
        self.api_request(
            "user_question",
            "POST",
            format!("/api/user-questions/{question_id}/resolve"),
            Some(json!({"action": "skip"})),
        );
        cx.notify();
    }

    pub(crate) fn on_toggle_settings(
        &mut self,
        _: &ClickEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.session_menu = None;
        if self.show_hub {
            self.show_hub = false;
            self.show_settings = true;
            self.show_tasks = false;
            self.workspace_editor_open = false;
            window.focus(&self._focus_handle, cx);
            self.reload_settings_on_next_snapshot = true;
            let _ = self.cmd_tx.send(Command::RefreshSettings);
        } else {
            self.show_settings = !self.show_settings;
            self.workspace_editor_open = false;
            if self.show_settings {
                self.show_tasks = false;
                window.focus(&self._focus_handle, cx);
                self.reload_settings_on_next_snapshot = true;
                let _ = self.cmd_tx.send(Command::RefreshSettings);
            } else {
                TextInput::focus(&self.msg_input, window, cx);
            }
        }
        cx.notify();
    }

    pub(crate) fn on_new_session(
        &mut self,
        _: &ClickEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.renaming = false;
        self.rename_id = None;
        self.session_menu = None;
        self.show_settings = false;
        self.show_hub = false;
        self.show_tasks = false;
        self.workspace_editor_open = false;
        self.action_error = None;
        self.settings_notice = None;
        let _ = self.cmd_tx.send(Command::NewSession);
        TextInput::focus(&self.msg_input, window, cx);
        cx.notify();
    }

    pub(crate) fn on_select_session(
        &mut self,
        id: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.snapshot.selected_id.as_deref() == Some(id.as_str()) {
            return;
        }
        self.renaming = false;
        self.rename_id = None;
        self.session_menu = None;
        self.show_settings = false;
        self.show_hub = false;
        self.show_tasks = false;
        self.action_error = None;
        let _ = self.cmd_tx.send(Command::Select(id));
        if !self.workspace_editor_open {
            TextInput::focus(&self.msg_input, window, cx);
        }
        cx.notify();
    }

    pub(crate) fn on_send_click(
        &mut self,
        _: &ClickEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.send_message(cx);
        TextInput::focus(&self.msg_input, window, cx);
    }

    pub(crate) fn on_extend_run(
        &mut self,
        run_id: String,
        seconds: u32,
        cx: &mut Context<Self>,
    ) {
        self.action_error = None;
        let _ = self.cmd_tx.send(Command::ExtendRun { run_id, seconds });
        cx.notify();
    }

    pub(crate) fn on_cancel_click(
        &mut self,
        _: &ClickEvent,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.action_error = None;
        let _ = self.cmd_tx.send(Command::Cancel);
        cx.notify();
    }

    pub(crate) fn session_is_running(&self, id: &str) -> bool {
        let summary_active = self
            .snapshot
            .sessions
            .iter()
            .find(|session| session.id == id)
            .map(|session| session.active)
            .unwrap_or(false);
        let detail_active = self.snapshot.selected_id.as_deref() == Some(id)
            && self
                .snapshot
                .detail
                .as_ref()
                .and_then(|detail| detail.latest_run.as_ref())
                .is_some_and(model::run_is_active);
        summary_active || detail_active
    }

    pub(crate) fn on_session_context_menu(
        &mut self,
        id: String,
        event: &MouseDownEvent,
        cx: &mut Context<Self>,
    ) {
        self.renaming = false;
        self.rename_id = None;
        self.action_error = None;
        self.session_menu = Some(SessionContextMenu {
            session_id: id,
            x: event.position.x.as_f32(),
            y: event.position.y.as_f32(),
            confirm_delete: false,
        });
        cx.notify();
    }

    pub(crate) fn on_session_menu_close(&mut self, cx: &mut Context<Self>) {
        if self.session_menu.take().is_some() {
            cx.notify();
        }
    }

    pub(crate) fn on_session_menu_rename(
        &mut self,
        id: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.session_menu = None;
        let Some(session) = self
            .snapshot
            .sessions
            .iter()
            .find(|session| session.id == id)
            .cloned()
        else {
            self.action_error = Some("会话不存在或已删除".into());
            cx.notify();
            return;
        };
        self.renaming = true;
        self.rename_id = Some(id);
        self.action_error = None;
        TextInput::set_value(&self.rename_input, one_line(&session.title), cx);
        TextInput::focus(&self.rename_input, window, cx);
        cx.notify();
    }

    pub(crate) fn on_session_menu_delete(&mut self, id: String, cx: &mut Context<Self>) {
        if self
            .snapshot
            .sessions
            .iter()
            .all(|session| session.id != id)
        {
            self.session_menu = None;
            self.action_error = Some("会话不存在或已删除".into());
            cx.notify();
            return;
        }
        if self.session_is_running(&id) {
            self.session_menu = None;
            self.action_error = Some("该会话仍在运行，请先取消或等待完成".into());
            cx.notify();
            return;
        }
        if let Some(menu) = self.session_menu.as_mut() {
            if menu.session_id == id {
                menu.confirm_delete = true;
            }
        }
        self.action_error = None;
        cx.notify();
    }

    pub(crate) fn on_session_menu_delete_cancel(&mut self, cx: &mut Context<Self>) {
        self.session_menu = None;
        cx.notify();
    }

    pub(crate) fn on_session_menu_delete_confirm(
        &mut self,
        id: String,
        cx: &mut Context<Self>,
    ) {
        self.session_menu = None;
        if self.session_is_running(&id) {
            self.action_error = Some("该会话仍在运行，请先取消或等待完成".into());
            cx.notify();
            return;
        }
        self.renaming = false;
        self.rename_id = None;
        self.action_error = None;
        let _ = self.cmd_tx.send(Command::DeleteSession { id });
        cx.notify();
    }

    pub(crate) fn on_rename_save(
        &mut self,
        _: &ClickEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.submit_rename(cx);
        if !self.renaming {
            TextInput::focus(&self.msg_input, window, cx);
        }
    }

    pub(crate) fn on_rename_cancel(
        &mut self,
        _: &ClickEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.renaming = false;
        self.rename_id = None;
        self.action_error = None;
        TextInput::focus(&self.msg_input, window, cx);
        cx.notify();
    }

    pub(crate) fn on_save_settings(
        &mut self,
        _: &ClickEvent,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.save_settings(cx);
    }

    pub(crate) fn on_toggle_vision_enabled(
        &mut self,
        _: &ClickEvent,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.vision_enabled = !self.vision_enabled;
        self.settings_notice = Some(if self.vision_enabled {
            "正在启用本地视觉模型并检查下载…".into()
        } else {
            "正在关闭本地视觉模型…".into()
        });
        self.save_settings(cx);
        cx.notify();
    }

    pub(crate) fn on_toggle_vision_auto_install(
        &mut self,
        _: &ClickEvent,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.vision_auto_install = !self.vision_auto_install;
        self.settings_notice = Some("正在保存视觉模型设置…".into());
        self.save_settings(cx);
        cx.notify();
    }

    pub(crate) fn toggle_vision_model(&mut self, id: String, cx: &mut Context<Self>) {
        if let Some(index) = self.vision_models.iter().position(|item| item == &id) {
            self.vision_models.remove(index);
        } else {
            self.vision_models.push(id);
        }
        self.settings_notice = Some("正在保存视觉模型选择…".into());
        self.save_settings(cx);
        cx.notify();
    }

    pub(crate) fn install_vision_model(&mut self, id: String, cx: &mut Context<Self>) {
        self.settings_notice = Some(format!("正在请求安装模型 {id}…"));
        self.settings_error = None;
        self.api_request(
            "vision_install",
            "POST",
            format!("/api/vision/models/{id}/install"),
            None,
        );
        cx.notify();
    }

    pub(crate) fn on_reload_settings(
        &mut self,
        _: &ClickEvent,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.settings_loaded = false;
        self.settings_error = None;
        self.settings_notice = Some("正在重新读取…".into());
        let _ = self.cmd_tx.send(Command::Retry);
        cx.notify();
    }

    pub(crate) fn on_submit_action(
        &mut self,
        _: &input::InputSubmit,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.renaming && TextInput::is_focused(&self.rename_input, window, cx) {
            self.submit_rename(cx);
            return;
        }
        if self.show_settings || self.show_hub || self.show_tasks {
            return;
        }
        if TextInput::is_focused(&self.msg_input, window, cx) {
            self.send_message(cx);
            TextInput::focus(&self.msg_input, window, cx);
        }
    }
}
