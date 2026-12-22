use crate::*;

impl Launcher {
    pub(crate) fn open_workspace_editor(&mut self, cx: &mut Context<Self>) {
        if self.snapshot.selected_id.is_none() {
            self.action_error = Some("请先选择或新建一个会话".into());
            cx.notify();
            return;
        }
        self.workspace_editor_open = true;
        self.workspace_loaded_id = None;
        self.workspace_error = None;
        self.workspace_notice = None;
        self.show_settings = false;
        self.show_hub = false;
        self.show_tasks = false;
        self.session_menu = None;
        self.sync_workspace_inputs(cx);
        cx.notify();
    }

    pub(crate) fn sync_workspace_inputs(&mut self, cx: &mut Context<Self>) {
        let Some(selected) = self.snapshot.selected_id.clone() else {
            return;
        };
        if self.workspace_loaded_id.as_deref() == Some(selected.as_str()) {
            return;
        }
        let Some(detail) = self
            .snapshot
            .detail
            .as_ref()
            .filter(|detail| detail.id == selected)
        else {
            return;
        };
        TextInput::set_value(
            &self.workspace_dir_input,
            detail.workdir.as_deref().unwrap_or(""),
            cx,
        );
        TextInput::clear(&self.workspace_location_path_input, cx);
        TextInput::clear(&self.workspace_location_label_input, cx);
        self.workspace_read_only = false;
        self.workspace_loaded_id = Some(selected);
    }

    pub(crate) fn on_workspace_open(
        &mut self,
        _: &ClickEvent,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.open_workspace_editor(cx);
    }

    pub(crate) fn on_session_menu_workspace(
        &mut self,
        id: String,
        cx: &mut Context<Self>,
    ) {
        self.session_menu = None;
        if self.snapshot.selected_id.as_deref() != Some(id.as_str()) {
            let _ = self.cmd_tx.send(Command::Select(id));
        }
        self.open_workspace_editor(cx);
    }

    pub(crate) fn on_workspace_close(
        &mut self,
        _: &ClickEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.workspace_editor_open = false;
        self.workspace_error = None;
        self.workspace_notice = None;
        TextInput::focus(&self.msg_input, window, cx);
        cx.notify();
    }

    pub(crate) fn on_workspace_save(
        &mut self,
        _: &ClickEvent,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(id) = self.snapshot.selected_id.clone() else {
            self.workspace_error = Some("请先选择会话".into());
            cx.notify();
            return;
        };
        let workdir = TextInput::value(&self.workspace_dir_input, cx).trim().to_string();
        self.workspace_error = None;
        self.workspace_notice = Some("正在保存工作目录…".into());
        self.api_request(
            "workspace_save",
            "PATCH",
            format!("/api/sessions/{id}"),
            Some(json!({ "workdir": workdir })),
        );
        cx.notify();
    }

    pub(crate) fn on_workspace_reset(
        &mut self,
        _: &ClickEvent,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(id) = self.snapshot.selected_id.clone() else {
            self.workspace_error = Some("请先选择会话".into());
            cx.notify();
            return;
        };
        self.workspace_error = None;
        self.workspace_notice = Some("正在恢复默认工作目录…".into());
        self.api_request(
            "workspace_save",
            "PATCH",
            format!("/api/sessions/{id}"),
            Some(json!({ "workdir": "" })),
        );
        cx.notify();
    }

    pub(crate) fn on_workspace_add_location(
        &mut self,
        _: &ClickEvent,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(id) = self.snapshot.selected_id.clone() else {
            self.workspace_error = Some("请先选择会话".into());
            cx.notify();
            return;
        };
        let path = TextInput::value(&self.workspace_location_path_input, cx)
            .trim()
            .to_string();
        if path.is_empty() {
            self.workspace_error = Some("请输入工作位置路径".into());
            self.workspace_notice = None;
            cx.notify();
            return;
        }
        let label = TextInput::value(&self.workspace_location_label_input, cx)
            .trim()
            .to_string();
        self.workspace_error = None;
        self.workspace_notice = Some("正在添加工作位置…".into());
        self.api_request(
            "workspace_location_add",
            "POST",
            format!("/api/sessions/{id}/work-locations"),
            Some(json!({
                "path": path,
                "label": label,
                "readOnly": self.workspace_read_only,
            })),
        );
        cx.notify();
    }

    pub(crate) fn on_workspace_remove_location(
        &mut self,
        location_id: String,
        cx: &mut Context<Self>,
    ) {
        self.workspace_error = None;
        self.workspace_notice = Some("正在移除工作位置…".into());
        self.api_request(
            "workspace_location_remove",
            "DELETE",
            format!("/api/work-locations/{location_id}"),
            None,
        );
        cx.notify();
    }

    pub(crate) fn on_workspace_toggle_readonly(
        &mut self,
        _: &ClickEvent,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.workspace_read_only = !self.workspace_read_only;
        cx.notify();
    }

    pub(crate) fn on_workspace_result(
        &mut self,
        tag: &str,
        result: Result<Value, String>,
        cx: &mut Context<Self>,
    ) {
        match result {
            Ok(_) => {
                self.workspace_error = None;
                match tag {
                    "workspace_save" => {
                        self.workspace_notice = Some("工作目录已保存，刷新后生效".into());
                        self.workspace_loaded_id = None;
                    }
                    "workspace_location_add" => {
                        self.workspace_notice = Some("工作位置已添加".into());
                        TextInput::clear(&self.workspace_location_path_input, cx);
                        TextInput::clear(&self.workspace_location_label_input, cx);
                        self.workspace_read_only = false;
                    }
                    "workspace_location_remove" => {
                        self.workspace_notice = Some("工作位置已移除".into());
                    }
                    _ => {}
                }
                let _ = self.cmd_tx.send(Command::Refresh);
            }
            Err(error) => {
                self.workspace_notice = None;
                self.workspace_error = Some(error);
            }
        }
    }

    pub(crate) fn render_workspace_editor(&mut self, cx: &mut Context<Self>) -> Div {
        let detail = self
            .snapshot
            .detail
            .clone()
            .filter(|detail| self.snapshot.selected_id.as_deref() == Some(detail.id.as_str()));
        let title = detail
            .as_ref()
            .map(|detail| one_line(&detail.title))
            .or_else(|| {
                self.snapshot.selected_id.as_ref().and_then(|id| {
                    self.snapshot
                        .sessions
                        .iter()
                        .find(|session| &session.id == id)
                        .map(|session| one_line(&session.title))
                })
            })
            .unwrap_or_else(|| "当前会话".into());
        let current_workdir = detail
            .as_ref()
            .and_then(|detail| detail.workdir.clone())
            .unwrap_or_default();
        let locations = detail
            .as_ref()
            .map(|detail| detail.work_locations.clone())
            .unwrap_or_default();
        let mut content = div()
            .id("workspace-scroll")
            .flex()
            .flex_col()
            .gap_3()
            .flex_1()
            .min_h(px(0.))
            .w_full()
            .overflow_y_scroll()
            .px_4()
            .py_3()
            .child(section("主工作目录"))
            .child(
                div()
                    .text_xs()
                    .text_color(rgb(MUTED))
                    .whitespace_normal()
                    .child(format!(
                        "路径为绝对路径；相对路径按数据目录解析。留空并保存会恢复该会话的默认目录。当前：{}",
                        if current_workdir.trim().is_empty() {
                            "默认目录"
                        } else {
                            current_workdir.as_str()
                        }
                    )),
            )
            .child(field_stretch(
                "会话工作目录（可写）",
                self.workspace_dir_input.clone(),
            ))
            .child(
                div()
                    .flex()
                    .flex_row()
                    .flex_wrap()
                    .items_center()
                    .gap_2()
                    .child(action_button(
                        "workspace-save-btn",
                        "保存工作目录",
                        ButtonKind::Primary,
                        cx.listener(Self::on_workspace_save),
                    ))
                    .child(action_button(
                        "workspace-reset-btn",
                        "恢复默认",
                        ButtonKind::Ghost,
                        cx.listener(Self::on_workspace_reset),
                    )),
            )
            .child(section(&format!("附加工作位置 · {}", locations.len())))
            .child(
                div()
                    .text_xs()
                    .text_color(rgb(MUTED))
                    .whitespace_normal()
                    .child("工作位置会被会话中的文件工具访问；只读位置可用于读取参考目录，但拒绝写入和修改。"),
            );
        if locations.is_empty() {
            content = content.child(
                div()
                    .text_xs()
                    .text_color(rgb(MUTED))
                    .child("尚未添加附加工作位置"),
            );
        }
        for location in locations {
            let remove_id = location.id.clone();
            let card = div()
                .flex()
                .flex_col()
                .gap(dp(3.))
                .w_full()
                .p_2()
                .rounded(dp(6.))
                .bg(rgb(CARD))
                .border_1()
                .border_color(rgb(BORDER))
                .child(
                    div()
                        .flex()
                        .flex_row()
                        .items_center()
                        .gap_2()
                        .child(
                            div()
                                .flex_1()
                                .min_w(px(0.))
                                .truncate()
                                .text_xs()
                                .text_color(rgb(TEXT))
                                .child(if location.label.trim().is_empty() {
                                    one_line(&location.path)
                                } else {
                                    format!("{} · {}", one_line(&location.label), one_line(&location.path))
                                }),
                        )
                        .child(
                            div()
                                .flex_none()
                                .text_xs()
                                .text_color(rgb(if location.read_only { ACCENT } else { SUCCESS }))
                                .child(if location.read_only { "只读" } else { "可写" }),
                        )
                        .child(action_button(
                            format!("workspace-remove-{}", location.id),
                            "移除",
                            ButtonKind::Ghost,
                            cx.listener(move |this, _, _, cx| {
                                this.on_workspace_remove_location(remove_id.clone(), cx)
                            }),
                        )),
                )
                .child(
                    div()
                        .w_full()
                        .truncate()
                        .text_xs()
                        .text_color(rgb(MUTED))
                        .child(location.path),
                );
            content = content.child(card);
        }
        content = content
            .child(section("添加工作位置"))
            .child(field_stretch(
                "目录路径（绝对路径或相对数据目录）",
                self.workspace_location_path_input.clone(),
            ))
            .child(
                div()
                    .flex()
                    .flex_row()
                    .flex_wrap()
                    .items_end()
                    .gap_2()
                    .w_full()
                    .child(field("标签（可选）", self.workspace_location_label_input.clone(), dp(208.)))
                    .child(toggle_chip(
                        "workspace-readonly-chip",
                        if self.workspace_read_only { "只读（禁止写入）" } else { "可写" },
                        self.workspace_read_only,
                        cx.listener(Self::on_workspace_toggle_readonly),
                    ))
                    .child(action_button(
                        "workspace-add-location-btn",
                        "添加工作位置",
                        ButtonKind::Primary,
                        cx.listener(Self::on_workspace_add_location),
                    )),
            );
        if let Some(error) = self.workspace_error.clone() {
            content = content.child(banner(error, DANGER));
        } else if let Some(notice) = self.workspace_notice.clone() {
            content = content.child(banner(notice, SUCCESS));
        }
        div()
            .flex()
            .flex_col()
            .flex_1()
            .min_w(px(0.))
            .min_h(px(0.))
            .bg(rgb(BG))
            .child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .justify_between()
                    .gap_2()
                    .flex_none()
                    .px_4()
                    .py_2()
                    .border_b_1()
                    .border_color(rgb(BORDER))
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .gap(dp(1.))
                            .min_w(px(0.))
                            .child(
                                div()
                                    .text_sm()
                                    .text_color(rgb(TEXT))
                                    .child("会话工作区"),
                            )
                            .child(
                                div()
                                    .text_xs()
                                    .text_color(rgb(MUTED))
                                    .truncate()
                                    .child(title),
                            ),
                    )
                    .child(action_button(
                        "workspace-close-btn",
                        "返回对话",
                        ButtonKind::Ghost,
                        cx.listener(Self::on_workspace_close),
                    )),
            )
            .child(content)
    }
}
