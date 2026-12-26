use super::*;

impl Launcher {
    pub(crate) fn render_title_bar(&mut self, cx: &mut Context<Self>) -> Div {
        let online = self.snapshot.online;
        let settings_label = if self.show_settings { "对话" } else { "设置" };
        let hub_label = if self.show_hub { "对话" } else { "功能" };
        div()
            .flex()
            .flex_row()
            .items_center()
            .h(dp(36.))
            .flex_none()
            .gap_2()
            .px_3()
            .bg(rgb(0x0d1117))
            .border_b_1()
            .border_color(rgb(BORDER))
            .child(
                div()
                    .id("title-drag")
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap_2()
                    .flex_1()
                    .min_w(px(0.))
                    .h_full()
                    .cursor_pointer()
                    .on_mouse_down(MouseButton::Left, |_, window, _| {
                        window.start_window_move();
                    })
                    .child(
                        div()
                            .text_sm()
                            .text_color(rgb(ACCENT))
                            .child("Pi Launcher"),
                    )
                    .child(
                        div()
                            .size(dp(8.))
                            .rounded(dp(4.))
                            .bg(rgb(if online { SUCCESS } else { DANGER })),
                    )
                    .child(
                        div()
                            .text_xs()
                            .text_color(rgb(MUTED))
                            .child(if online { "守护进程在线" } else { "守护进程离线" }),
                    ),
            )
            .child(action_button(
                "title-settings",
                settings_label,
                ButtonKind::Ghost,
                cx.listener(Self::on_toggle_settings),
            ))
            .child(action_button(
                "title-hub",
                hub_label,
                ButtonKind::Ghost,
                cx.listener(Self::on_toggle_hub),
            ))
            .child(action_button(
                "title-pet",
                if self.pet_enabled {
                    "关闭桌宠"
                } else {
                    "显示桌宠"
                },
                ButtonKind::Ghost,
                cx.listener(|this, _, _, cx| {
                    let enabled = !this.pet_enabled;
                    this.set_pet_enabled(enabled, cx);
                }),
            ))
            .child(action_button(
                "title-hide",
                "隐藏",
                ButtonKind::Ghost,
                cx.listener(Self::on_hide_click),
            ))
            .child(action_button(
                "title-quit",
                "退出",
                ButtonKind::Danger,
                cx.listener(Self::on_quit_click),
            ))
    }

    pub(crate) fn render_sidebar(&mut self, cx: &mut Context<Self>) -> Div {
        let sessions = self.snapshot.sessions.clone();
        let selected = self.snapshot.selected_id.clone();
        let online = self.snapshot.online;
        let selected_summary = sessions
            .iter()
            .find(|session| selected.as_deref() == Some(session.id.as_str()));
        let task_subtitle = selected_summary
            .map(|session| one_line(&session.title))
            .unwrap_or_else(|| "未选择会话".into());
        let active_tasks = self
            .snapshot
            .detail
            .as_ref()
            .map(|detail| {
                detail
                    .tasks
                    .iter()
                    .filter(|task| {
                        matches!(
                            task.get("status").and_then(Value::as_str),
                            Some("pending" | "running" | "dispatched")
                        )
                    })
                    .count()
            })
            .unwrap_or(0);
        let total_tasks = self
            .snapshot
            .detail
            .as_ref()
            .map(|detail| detail.tasks.len())
            .unwrap_or(0);
        let active_plans = self
            .snapshot
            .detail
            .as_ref()
            .map(|detail| {
                detail
                    .plans
                    .iter()
                    .filter(|plan| {
                        matches!(
                            plan.get("status").and_then(Value::as_str),
                            Some("running" | "paused")
                        )
                    })
                    .count()
            })
            .unwrap_or(0);
        let pending_approvals = self.snapshot.pending_approvals.len();
        let mut task_parts = Vec::new();
        if pending_approvals > 0 {
            task_parts.push(format!("{pending_approvals} 项待审批"));
        }
        if active_tasks > 0 {
            task_parts.push(format!("{active_tasks} 个进行中"));
        } else if active_plans > 0 {
            task_parts.push(format!("{active_plans} 个进行中"));
        } else if total_tasks > 0 && pending_approvals == 0 {
            task_parts.push(format!("{total_tasks} 个任务"));
        }
        let task_status = if task_parts.is_empty() {
            "暂无任务".to_string()
        } else {
            task_parts.join(" · ")
        };
        let task_dot = if pending_approvals > 0 || active_tasks > 0 || active_plans > 0 {
            ACCENT
        } else if self.show_tasks {
            SUCCESS
        } else {
            MUTED
        };
        let task_entry = div()
            .id("task-view-entry")
            .flex()
            .flex_row()
            .items_center()
            .gap_2()
            .w_full()
            .px_3()
            .py_2()
            .cursor_pointer()
            .bg(rgb(if self.show_tasks { 0x22304a } else { 0x111720 }))
            .border_b_1()
            .border_color(rgb(BORDER))
            .hover(|style| style.bg(rgb(0x1c2433)))
            .on_click(cx.listener(Self::on_toggle_tasks))
            .child(
                div()
                    .flex_none()
                    .size(dp(8.))
                    .rounded(dp(4.))
                    .bg(rgb(task_dot)),
            )
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(dp(1.))
                    .flex_1()
                    .min_w(px(0.))
                    .child(
                        div()
                            .text_sm()
                            .text_color(rgb(if self.show_tasks { TEXT } else { 0xc8d1de }))
                            .child("任务"),
                    )
                    .child(
                        div()
                            .w_full()
                            .truncate()
                            .text_xs()
                            .text_color(rgb(MUTED))
                            .child(format!("{task_subtitle} · {task_status}")),
                    ),
            );
        let session_rows: Vec<_> = sessions
            .into_iter()
            .map(|session| {
                let is_selected = selected.as_deref() == Some(session.id.as_str());
                let is_renaming =
                    self.renaming && self.rename_id.as_deref() == Some(session.id.as_str());
                let title = one_line(&session.title);
                let preview = session.preview.as_deref().map(one_line);
                let active = session.active;
                let mut row = div()
                    .id(format!("session-{}", session.id))
                    .flex()
                    .flex_col()
                    .gap(dp(2.))
                    .w_full()
                    .px_3()
                    .py_2()
                    .bg(rgb(if is_selected {
                        0x22304a
                    } else {
                        SIDEBAR
                    }));
                if !is_renaming {
                    let select_id = session.id.clone();
                    let menu_id = session.id;
                    row = row
                        .cursor_pointer()
                        .hover(|style| style.bg(rgb(0x1c2433)))
                        .on_click(cx.listener(move |this, _, window, cx| {
                            this.on_select_session(select_id.clone(), window, cx)
                        }))
                        .on_mouse_down(
                            MouseButton::Right,
                            cx.listener(move |this, event: &MouseDownEvent, _, cx| {
                                this.on_session_context_menu(menu_id.clone(), event, cx)
                            }),
                        )
                        .child(
                            div()
                                .flex()
                                .flex_row()
                                .items_center()
                                .gap_1()
                                .w_full()
                                .child(
                                    div()
                                        .flex_1()
                                        .min_w(px(0.))
                                        .truncate()
                                        .text_sm()
                                        .text_color(rgb(if is_selected { TEXT } else { 0xc8d1de }))
                                        .child(title),
                                )
                                .when(active, |row| {
                                    row.child(
                                        div()
                                            .flex_none()
                                            .text_xs()
                                            .text_color(rgb(ACCENT))
                                            .child("●"),
                                    )
                                }),
                        );
                    if let Some(preview) = preview {
                        row = row.child(
                            div()
                                .w_full()
                                .truncate()
                                .text_xs()
                                .text_color(rgb(MUTED))
                                .child(preview),
                        );
                    }
                    row
                } else {
                    row.child(
                        div()
                            .flex()
                            .flex_col()
                            .gap(dp(4.))
                            .w_full()
                            .child(
                                div()
                                    .w_full()
                                    .px(dp(6.))
                                    .py(dp(4.))
                                    .rounded(dp(5.))
                                    .bg(rgb(INPUT_BG))
                                    .border_1()
                                    .border_color(rgb(ACCENT))
                                    .child(self.rename_input.clone()),
                            )
                            .child(
                                div()
                                    .flex()
                                    .flex_row()
                                    .items_center()
                                    .gap_1()
                                    .child(action_button(
                                        "rename-save",
                                        "保存",
                                        ButtonKind::Primary,
                                        cx.listener(Self::on_rename_save),
                                    ))
                                    .child(action_button(
                                        "rename-cancel",
                                        "取消",
                                        ButtonKind::Ghost,
                                        cx.listener(Self::on_rename_cancel),
                                    )),
                            ),
                    )
                }
            })
            .collect();

        let mut sidebar = div()
            .flex()
            .flex_col()
            .w(dp(190.))
            .flex_none()
            .h_full()
            .bg(rgb(SIDEBAR))
            .border_r_1()
            .border_color(rgb(BORDER))
            .child(task_entry)
            .child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .justify_between()
                    .flex_none()
                    .px_3()
                    .py_2()
                    .border_b_1()
                    .border_color(rgb(BORDER))
                    .child(div().text_sm().text_color(rgb(MUTED)).child("会话"))
                    .child(action_button(
                        "new-session",
                        "+ 新建",
                        ButtonKind::Ghost,
                        cx.listener(Self::on_new_session),
                    )),
            )
            .child(
                div()
                    .id("session-list")
                    .flex()
                    .flex_col()
                    .flex_1()
                    .min_h(px(0.))
                    .overflow_y_scroll()
                    .children(session_rows),
            );
        if !online {
            sidebar = sidebar.child(
                div()
                    .flex_none()
                    .px_3()
                    .py_2()
                    .border_t_1()
                    .border_color(rgb(BORDER))
                    .text_xs()
                    .text_color(rgb(DANGER))
                    .child("守护进程未连接"),
            );
        }
        if let Some(menu) = self.session_menu.clone() {
            let panel = self.render_session_context_menu(menu.clone(), cx);
            sidebar = sidebar.child(
                deferred(
                    anchored()
                        .position(point(px(menu.x), px(menu.y)))
                        .snap_to_window_with_margin(px(6.))
                        .child(panel),
                )
                .with_priority(100),
            );
        }
        sidebar
    }

    pub(crate) fn render_session_context_menu(
        &mut self,
        menu: SessionContextMenu,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        let title = self
            .snapshot
            .sessions
            .iter()
            .find(|session| session.id == menu.session_id)
            .map(|session| one_line(&session.title))
            .unwrap_or_else(|| "会话".into());
        let mut panel = div()
            .id("session-context-menu")
            .flex()
            .flex_col()
            .gap(dp(2.))
            .w(dp(168.))
            .p(dp(4.))
            .rounded(dp(6.))
            .bg(rgb(0x171d27))
            .border_1()
            .border_color(rgb(BORDER))
            .shadow_lg()
            .occlude()
            .on_mouse_down_out(cx.listener(|this, _, _, cx| {
                this.on_session_menu_close(cx)
            }))
            .child(
                div()
                    .px(dp(8.))
                    .py(dp(4.))
                    .text_xs()
                    .text_color(rgb(MUTED))
                    .truncate()
                    .child(short_text(&title, 24)),
            );
        if menu.confirm_delete {
            let confirm_id = menu.session_id.clone();
            panel = panel
                .child(
                    div()
                        .px(dp(8.))
                        .py(dp(5.))
                        .text_xs()
                        .text_color(rgb(DANGER))
                        .whitespace_normal()
                        .child("删除该会话及记录？"),
                )
                .child(context_menu_item(
                    "session-menu-delete-confirm",
                    "确认删除",
                    true,
                    cx.listener(move |this, _, _, cx| {
                        this.on_session_menu_delete_confirm(confirm_id.clone(), cx)
                    }),
                ))
                .child(context_menu_item(
                    "session-menu-delete-cancel",
                    "取消",
                    false,
                    cx.listener(|this, _, _, cx| this.on_session_menu_delete_cancel(cx)),
                ));
        } else {
            let workspace_id = menu.session_id.clone();
            let rename_id = menu.session_id.clone();
            let delete_id = menu.session_id;
            panel = panel
                .child(context_menu_item(
                    "session-menu-workspace",
                    "工作目录与工作位置…",
                    false,
                    cx.listener(move |this, _, _, cx| {
                        this.on_session_menu_workspace(workspace_id.clone(), cx)
                    }),
                ))
                .child(context_menu_item(
                    "session-menu-rename",
                    "重命名",
                    false,
                    cx.listener(move |this, _, window, cx| {
                        this.on_session_menu_rename(rename_id.clone(), window, cx)
                    }),
                ))
                .child(context_menu_item(
                    "session-menu-delete",
                    "删除",
                    true,
                    cx.listener(move |this, _, _, cx| {
                        this.on_session_menu_delete(delete_id.clone(), cx)
                    }),
                ));
        }
        panel
    }

    pub(crate) fn render_session_header(&mut self, _cx: &mut Context<Self>) -> Div {
        let title = self
            .selected_session()
            .map(|(_, title)| one_line(&title))
            .unwrap_or_else(|| "新对话".into());
        let workdir = self
            .snapshot
            .detail
            .as_ref()
            .and_then(|detail| detail.workdir.clone());
        div()
            .flex()
            .flex_row()
            .items_center()
            .gap_2()
            .flex_none()
            .min_h(dp(42.))
            .px_4()
            .py_2()
            .border_b_1()
            .border_color(rgb(BORDER))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(dp(1.))
                    .flex_1()
                    .min_w(px(0.))
                    .child(
                        div()
                            .truncate()
                            .text_size(dp(15.))
                            .text_color(rgb(TEXT))
                            .child(title),
                    )
                    .when_some(workdir, |column, path| {
                        column.child(
                            div()
                                .truncate()
                                .text_size(dp(10.))
                                .text_color(rgb(MUTED))
                                .child(format!("工作区: {path}")),
                        )
                    }),
            )
    }
}
