use super::*;

impl Launcher {
    pub(crate) fn render_quick(&mut self, cx: &mut Context<Self>) -> Div {
        let online = self.snapshot.online;
        let mut body = div()
            .id("quick-scroll")
            .flex()
            .flex_col()
            .flex_1()
            .min_h(px(0.))
            .w_full()
            .overflow_y_scroll()
            .track_scroll(&self.quick_scroll)
            .on_scroll(cx.listener(|this, _: &ScrollEvent, _window, _cx| {
                this.sync_quick_auto_scroll();
            }));
        if !online {
            let reason = self
                .snapshot
                .offline_reason
                .clone()
                .unwrap_or_else(|| "正在连接本地守护进程".into());
            body = body.child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .justify_between()
                    .gap_2()
                    .w_full()
                    .px_3()
                    .py_2()
                    .bg(rgb(0x241a1c))
                    .border_b_1()
                    .border_color(rgb(DANGER))
                    .child(
                        div()
                            .flex_1()
                            .min_w(px(0.))
                            .whitespace_normal()
                            .text_xs()
                            .text_color(rgb(DANGER))
                            .child(format!("守护进程未连接：{reason}")),
                    )
                    .child(action_button(
                        "quick-retry-offline",
                        "重试",
                        ButtonKind::Ghost,
                        cx.listener(Self::on_reload_settings),
                    )),
            );
        }
        if let Some(error) = self.action_error.clone() {
            body = body.child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .justify_between()
                    .gap_2()
                    .w_full()
                    .px_3()
                    .py_2()
                    .bg(rgb(0x241a1c))
                    .border_b_1()
                    .border_color(rgb(DANGER))
                    .child(
                        div()
                            .flex_1()
                            .min_w(px(0.))
                            .whitespace_normal()
                            .text_xs()
                            .text_color(rgb(DANGER))
                            .child(selectable_text("quick-action-error", error)),
                    )
                    .child(action_button(
                        "quick-dismiss-error",
                        "知道了",
                        ButtonKind::Ghost,
                        cx.listener(Self::dismiss_error),
                    )),
            );
        }
        if let Some(card) = self.render_quick_approvals(cx) {
            body = body.child(card);
        }
        if let Some(card) = self.render_user_question_bar(cx) {
            body = body.child(card);
        }
        if let Some(bar) = self.render_computer_control_bar(cx) {
            body = body.child(bar);
        }
        body = body.child(self.render_quick_messages(cx));
        let active_run = self
            .snapshot
            .detail
            .as_ref()
            .and_then(|detail| detail.latest_run.as_ref())
            .filter(|run| model::run_is_active(run))
            .cloned();
        let progress_bar = active_run
            .as_ref()
            .and_then(|run| self.render_run_progress(run, true, cx));
        let switcher = self.render_provider_switcher(cx);
        let mut root = div()
            .relative()
            .flex()
            .flex_col()
            .size_full()
            .bg(rgb(BG))
            .text_color(rgb(TEXT))
            .font_family(FONT_UI)
            .key_context("Launcher")
            .track_focus(&self._focus_handle)
            .on_action(cx.listener(Self::on_submit_action))
            .on_action(cx.listener(Self::on_hide_action))
            .on_action(cx.listener(Self::on_copy_selection))
            .on_action(cx.listener(Self::on_emergency_stop_action))
            .child(self.render_quick_header(cx));
        if let Some(switcher) = switcher {
            root = root.child(switcher);
        }
        if let Some(bar) = progress_bar {
            root = root.child(bar);
        }
        root.child(body)
            .child(self.render_quick_composer(cx))
            .child(
                resize_handle("quick-resize-top", ResizeEdge::Top, CursorStyle::ResizeUpDown)
                    .top(px(0.))
                    .left(px(10.))
                    .right(px(10.))
                    .h(px(5.)),
            )
            .child(
                resize_handle(
                    "quick-resize-bottom",
                    ResizeEdge::Bottom,
                    CursorStyle::ResizeUpDown,
                )
                .bottom(px(0.))
                .left(px(10.))
                .right(px(10.))
                .h(px(5.)),
            )
    }

    pub(crate) fn on_switch_provider_model(
        &mut self,
        provider_id: String,
        model_id: Option<String>,
        cx: &mut Context<Self>,
    ) {
        let Some(base) = self.snapshot.settings.as_ref().map(|p| p.settings.clone()) else {
            self.action_error = Some("设置尚未加载，无法切换模型".into());
            cx.notify();
            return;
        };
        let mut value = base;
        let Some(obj) = value.as_object_mut() else {
            self.action_error = Some("设置格式异常".into());
            cx.notify();
            return;
        };
        let runtime = obj.entry("runtime").or_insert_with(|| json!({}));
        let Some(rt) = runtime.as_object_mut() else {
            self.action_error = Some("设置格式异常".into());
            cx.notify();
            return;
        };
        rt.insert("providerId".into(), json!(provider_id));
        rt.insert(
            "modelId".into(),
            model_id.map(Value::String).unwrap_or(Value::Null),
        );
        rt.insert("baseUrl".into(), Value::Null);
        rt.insert("modelTokenEnv".into(), Value::Null);
        self.provider_picker_open = false;
        self.action_error = None;
        let _ = self.cmd_tx.send(Command::SaveSettings(value));
        cx.notify();
    }

    pub(crate) fn render_provider_switcher(&mut self, cx: &mut Context<Self>) -> Option<Div> {
        let providers: Vec<model::ProviderSummary> = self
            .snapshot
            .providers
            .iter()
            .filter(|provider| provider.enabled && !provider.id.is_empty())
            .cloned()
            .collect();
        if providers.is_empty() {
            return None;
        }
        let runtime = self
            .snapshot
            .settings
            .as_ref()
            .and_then(|payload| model::parse_settings(&payload.settings))
            .map(|settings| settings.runtime);
        let current_provider = runtime
            .as_ref()
            .and_then(|settings| settings.provider_id.clone())
            .unwrap_or_default();
        let current_model = runtime
            .as_ref()
            .and_then(|settings| settings.model_id.clone())
            .filter(|value| !value.is_empty());
        let current = providers
            .iter()
            .find(|provider| provider.id == current_provider)
            .map(|provider| {
                let name = if provider.name.trim().is_empty() {
                    provider.id.clone()
                } else {
                    provider.name.clone()
                };
                let model = current_model
                    .clone()
                    .or_else(|| provider.default_model.clone())
                    .unwrap_or_else(|| "默认模型".into());
                short_text(&format!("{name} / {model}"), 30)
            })
            .unwrap_or_else(|| "未选择模型".into());
        let open = self.provider_picker_open;
        let toggle_row = div()
            .id("model-picker-toggle")
            .flex()
            .flex_row()
            .items_center()
            .gap_2()
            .w_full()
            .px_2()
            .py_1()
            .cursor_pointer()
            .hover(|style| style.opacity(0.88))
            .on_click(cx.listener(|this, _, _, cx| {
                this.provider_picker_open = !this.provider_picker_open;
                cx.notify();
            }))
            .child(
                div()
                    .flex_none()
                    .text_xs()
                    .text_color(rgb(MUTED))
                    .child("模型"),
            )
            .child(
                div()
                    .flex_1()
                    .min_w(px(0.))
                    .truncate()
                    .text_xs()
                    .text_color(rgb(TEXT))
                    .child(current),
            )
            .child(
                div()
                    .flex_none()
                    .text_xs()
                    .text_color(rgb(ACCENT))
                    .child(if open { "收起 ▾" } else { "切换 ▸" }),
            );
        let mut panel = div()
            .flex()
            .flex_col()
            .w_full()
            .flex_none()
            .bg(rgb(0x0d1117))
            .border_b_1()
            .border_color(rgb(BORDER));
        panel = panel.child(toggle_row);
        if open {
            let mut list = div()
                .flex()
                .flex_col()
                .gap_2()
                .w_full()
                .px_2()
                .pb_2();
            for (provider_index, provider) in providers.iter().enumerate() {
                let name = if provider.name.trim().is_empty() {
                    provider.id.clone()
                } else {
                    provider.name.clone()
                };
                let models: Vec<String> = if provider.models.is_empty() {
                    provider.default_model.clone().into_iter().collect()
                } else {
                    provider.models.clone()
                };
                let mut group = div()
                    .flex()
                    .flex_col()
                    .gap_1()
                    .w_full()
                    .child(
                        div()
                            .text_size(dp(10.))
                            .text_color(rgb(MUTED))
                            .child(format!("上游 · {name}")),
                    );
                let mut row = div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .flex_wrap()
                    .gap_1()
                    .w_full();
                if models.is_empty() {
                    let active = current_provider == provider.id && current_model.is_none();
                    let click_provider = provider.id.clone();
                    row = row.child(toggle_chip(
                        format!("model-switch-{provider_index}-default"),
                        name,
                        active,
                        cx.listener(move |this, _, _, cx| {
                            this.on_switch_provider_model(click_provider.clone(), None, cx);
                        }),
                    ));
                } else {
                    let default_model = provider.default_model.as_deref();
                    for (model_index, model) in models.into_iter().enumerate() {
                        let active = current_provider == provider.id
                            && (current_model.as_deref() == Some(model.as_str())
                                || (current_model.is_none()
                                    && default_model == Some(model.as_str())));
                        let click_provider = provider.id.clone();
                        let click_model = Some(model.clone());
                        row = row.child(toggle_chip(
                            format!("model-switch-{provider_index}-{model_index}"),
                            short_text(&model, 26),
                            active,
                            cx.listener(move |this, _, _, cx| {
                                this.on_switch_provider_model(
                                    click_provider.clone(),
                                    click_model.clone(),
                                    cx,
                                );
                            }),
                        ));
                    }
                }
                group = group.child(row);
                list = list.child(group);
            }
            panel = panel.child(list);
        }
        Some(panel)
    }

    fn render_quick_header(&mut self, cx: &mut Context<Self>) -> Div {
        let (status_color, status_label) = quick_status(&self.snapshot);
        div()
            .flex()
            .flex_row()
            .items_center()
            .gap_1()
            .h(dp(32.))
            .flex_none()
            .px_2()
            .bg(rgb(0x0d1117))
            .border_b_1()
            .border_color(rgb(BORDER))
            .child(
                div()
                    .id("quick-drag")
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap_2()
                    .flex_1()
                    .min_w(px(0.))
                    .h_full()
                    .px_1()
                    .cursor_pointer()
                    .on_mouse_down(MouseButton::Left, |_, window, _| {
                        begin_window_move(window);
                    })
                    .child(
                        div()
                            .flex_none()
                            .size(dp(7.))
                            .rounded(dp(4.))
                            .bg(rgb(status_color)),
                    )
                    .child(
                        div()
                            .truncate()
                            .text_xs()
                            .text_color(rgb(MUTED))
                            .child(status_label),
                    ),
            )
            .child(action_button(
                "quick-new",
                "新对话",
                ButtonKind::Ghost,
                cx.listener(Self::on_quick_new_session),
            ))
            .child(action_button(
                "quick-expand",
                "展开",
                ButtonKind::Ghost,
                cx.listener(Self::on_expand_click),
            ))
            .child(action_button(
                "quick-quit",
                "退出",
                ButtonKind::Danger,
                cx.listener(Self::on_quit_click),
            ))
            .child(action_button(
                "quick-hide",
                "×",
                ButtonKind::Ghost,
                cx.listener(Self::on_hide_click),
            ))
    }

    fn render_quick_composer(&mut self, cx: &mut Context<Self>) -> Div {
        let active_run = self
            .snapshot
            .detail
            .as_ref()
            .and_then(|detail| detail.latest_run.as_ref())
            .filter(|run| model::run_is_active(run) && !run.cancel_requested);
        div()
            .flex()
            .flex_col()
            .gap_1()
            .flex_none()
            .px_3()
            .py_2()
            .bg(rgb(PANEL))
            .border_t_1()
            .border_color(rgb(BORDER))
            .child(
                div()
                    .flex()
                    .flex_row()
                    .items_end()
                    .gap_2()
                    .w_full()
                    .child(
                        div()
                            .flex_1()
                            .min_w(px(0.))
                            .px_2()
                            .py(dp(4.))
                            .rounded(dp(6.))
                            .bg(rgb(INPUT_BG))
                            .border_1()
                            .border_color(rgb(BORDER))
                            .child(self.msg_input.clone()),
                    )
                    .when_some(active_run, |row, _| {
                        row.child(action_button(
                            "quick-cancel",
                            "取消",
                            ButtonKind::Danger,
                            cx.listener(Self::on_cancel_click),
                        ))
                    })
                    .when(active_run.is_none(), |row| {
                        row.child(action_button(
                            "quick-send",
                            "发送",
                            ButtonKind::Primary,
                            cx.listener(Self::on_send_click),
                        ))
                    }),
            )
            .child(
                div()
                    .text_xs()
                    .text_color(rgb(MUTED))
                    .child("Enter 发送 · Shift+Enter 换行 · Esc 收起"),
            )
    }

    pub(crate) fn expand_to_full(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.switch_to_full(cx);
        TextInput::focus(&self.msg_input, window, cx);
        cx.notify();
    }

    pub(crate) fn on_expand_click(
        &mut self,
        _: &ClickEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.expand_to_full(window, cx);
    }

    pub(crate) fn on_quick_new_session(
        &mut self,
        _: &ClickEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.action_error = None;
        self.session_menu = None;
        let _ = self.cmd_tx.send(Command::NewSession);
        TextInput::focus(&self.msg_input, window, cx);
        cx.notify();
    }
}
