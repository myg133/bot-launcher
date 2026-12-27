use super::*;

impl Launcher {
    pub(crate) fn render_thinking_block(
        &self,
        key: &str,
        text: &str,
        streaming: bool,
        cx: &mut Context<Self>,
    ) -> Div {
        let open = self.thinking_expanded.get(key).copied().unwrap_or(streaming);
        let toggle_key = key.to_string();
        let header = div()
            .id(format!("thinking-toggle-{key}"))
            .flex()
            .flex_row()
            .items_center()
            .gap_2()
            .w_full()
            .cursor_pointer()
            .hover(|style| style.opacity(0.86))
            .on_click(cx.listener(move |this, _, _, cx| {
                let current = this
                    .thinking_expanded
                    .get(&toggle_key)
                    .copied()
                    .unwrap_or(streaming);
                this.thinking_expanded
                    .insert(toggle_key.clone(), !current);
                cx.notify();
            }))
            .child(
                div()
                    .flex_none()
                    .text_xs()
                    .text_color(rgb(MUTED))
                    .child(if open { "▾" } else { "▸" }),
            )
            .child(
                div()
                    .flex_1()
                    .min_w(px(0.))
                    .text_xs()
                    .text_color(rgb(MUTED))
                    .child(if streaming {
                        format!("思考过程 · 生成中 · {} 字", text.chars().count())
                    } else {
                        format!("思考过程 · {} 字", text.chars().count())
                    }),
            );
        let mut block = div()
            .flex()
            .flex_col()
            .gap(dp(4.))
            .w_full()
            .px_3()
            .py_2()
            .rounded(dp(8.))
            .bg(rgb(0x111720))
            .border_1()
            .border_color(rgb(0x253041))
            .child(header);
        if open {
            let rendered = if streaming {
                format!("{}▍", text.trim_end())
            } else {
                text.to_string()
            };
            block = block                    .child(
                        div()
                            .whitespace_normal()
                            .text_size(dp(12.))
                            .line_height(dp(18.))
                            .text_color(rgb(0x9aa7b8))
                            .child(selectable_text(format!("thinking-{key}"), rendered)),
                    );
        }
        block
    }

    pub(crate) fn render_messages(&mut self, cx: &mut Context<Self>) -> Stateful<Div> {
        let list = self.render_message_body(false, cx);
        div()
            .id("messages-scroll")
            .flex_1()
            .min_h(px(0.))
            .w_full()
            .overflow_y_scroll()
            .track_scroll(&self.messages_scroll)
            .on_scroll(cx.listener(|this, _: &ScrollEvent, _window, _cx| {
                this.sync_messages_auto_scroll();
            }))
            .child(list)
    }

    pub(crate) fn render_quick_messages(&mut self, cx: &mut Context<Self>) -> Div {
        self.render_message_body(true, cx)
    }

    fn render_message_body(&mut self, recent_only: bool, cx: &mut Context<Self>) -> Div {
        let base = if recent_only {
            div().gap_2().px_3().py_2()
        } else {
            div().gap_3().px_4().py_3()
        };
        let mut list = base.flex().flex_col().w_full();

        if let Some(detail) = self.snapshot.detail.as_ref() {
            if detail.messages.is_empty() {
                list = list.child(
                    div()
                        .w_full()
                        .py_8()
                        .text_center()
                        .text_sm()
                        .text_color(rgb(MUTED))
                        .child(if recent_only {
                            "直接说一句话，结果会显示在这里。"
                        } else {
                            "还没有消息。输入内容后按 Ctrl+Enter 发送。"
                        }),
                );
            }
            let start = if recent_only {
                detail
                    .messages
                    .iter()
                    .rposition(|message| message.role == "user")
                    .unwrap_or_else(|| detail.messages.len().saturating_sub(2))
            } else {
                0
            };
            let latest_failed_run = detail
                .latest_run
                .as_ref()
                .filter(|run| run.status == "failed" && !model::run_is_active(run))
                .map(|run| run.run_id.clone());
            let mut user_text_by_run: HashMap<String, String> = HashMap::new();
            for message in &detail.messages {
                if message.role == "user" {
                    if let Some(run_id) = message.run_id.as_ref() {
                        user_text_by_run
                            .entry(run_id.clone())
                            .or_insert_with(|| message.text.clone());
                    }
                }
            }
            for message in &detail.messages[start..] {
                let hidden_raw_structured = detail.latest_run.as_ref().is_some_and(|run| {
                    message.role == "assistant"
                        && message.run_id.as_deref() == Some(run.run_id.as_str())
                        && run.output.as_ref().and_then(value_primary_text).is_none()
                        && run.output.as_ref().and_then(structured_extra).is_some()
                });
                let message_key = message
                    .run_id
                    .clone()
                    .unwrap_or_else(|| format!("msg:{}", message.id));
                let tool_events: Vec<&model::RunEventView> = message
                    .events
                    .iter()
                    .filter(|event| event.kind == "tool")
                    .collect();
                if hidden_raw_structured {
                    let mut column = div()
                        .flex()
                        .flex_col()
                        .gap_2()
                        .w_full()
                        .max_w(relative(0.9));
                    if message.role == "assistant" && !message.thinking_text.trim().is_empty() {
                        column = column.child(self.render_thinking_block(
                            &message_key,
                            &message.thinking_text,
                            false,
                            cx,
                        ));
                    }
                    for (event_index, event) in tool_events.into_iter().enumerate() {
                        let event_key = format!("msg:{}:tool:{event_index}", message.id);
                        let expanded = self.tool_expanded.contains(&event_key);
                        column = column.child(if recent_only {
                            compact_tool_call_block(event, event_key, expanded, cx)
                        } else {
                            tool_call_block(event, event_key, expanded, cx)
                        });
                    }
                    column = column.child(
                        div()
                            .px_3()
                            .py_2()
                            .rounded(dp(8.))
                            .bg(rgb(ASSISTANT_BUBBLE))
                            .border_1()
                            .border_color(rgb(BORDER))
                            .text_sm()
                            .text_color(rgb(MUTED))
                            .child("结构化结果已生成，请在「任务」中查看。"),
                    );
                    list = list
                        .child(div().flex().w_full().justify_start().child(column));
                    continue;
                }
                let is_user = message.role == "user";
                let is_warning = !is_user && message.text.starts_with("⚠️");
                let is_muted = message.text == "（已取消）" || message.text == "（已完成）";
                let retry_text = if is_warning
                    && latest_failed_run.as_deref() == message.run_id.as_deref()
                {
                    message
                        .run_id
                        .as_deref()
                        .and_then(|run_id| user_text_by_run.get(run_id))
                        .cloned()
                } else {
                    None
                };
                let text_color = if is_warning {
                    DANGER
                } else if is_muted {
                    MUTED
                } else {
                    TEXT
                };
                let message_text = if recent_only && is_warning {
                    short_text(&one_line(&message.text), 240)
                } else {
                    message.text.clone()
                };
                let bubble = div()
                    .px_3()
                    .py_2()
                    .rounded(dp(8.))
                    .bg(rgb(if is_user {
                        USER_BUBBLE
                    } else {
                        ASSISTANT_BUBBLE
                    }))
                    .border_1()
                    .border_color(rgb(if is_user { 0x33415c } else { BORDER }))
                    .child(
                        div()
                            .whitespace_normal()
                            .text_size(dp(13.))
                            .line_height(dp(19.))
                            .text_color(rgb(text_color))
                            .child(selectable_text(
                                format!("msg-text-{}", message.id),
                                message_text,
                            )),
                    );
                if is_user {
                    list = list.child(
                        div()
                            .flex()
                            .w_full()
                            .justify_end()
                            .child(div().max_w(relative(0.9)).child(bubble)),
                    );
                } else {
                    let mut column = div()
                        .flex()
                        .flex_col()
                        .gap_2()
                        .w_full()
                        .max_w(relative(0.9));
                    if !message.thinking_text.trim().is_empty() {
                        column = column.child(self.render_thinking_block(
                            &message_key,
                            &message.thinking_text,
                            false,
                            cx,
                        ));
                    }
                    for (event_index, event) in tool_events.into_iter().enumerate() {
                        let event_key = format!("msg:{}:tool:{event_index}", message.id);
                        let expanded = self.tool_expanded.contains(&event_key);
                        column = column.child(if recent_only {
                            compact_tool_call_block(event, event_key, expanded, cx)
                        } else {
                            tool_call_block(event, event_key, expanded, cx)
                        });
                    }
                    column = column.child(bubble);
                    if let Some(retry_text) = retry_text {
                        let retry_text = retry_text.clone();
                        column = column.child(
                            div()
                                .flex()
                                .flex_row()
                                .items_center()
                                .w_full()
                                .child(action_button(
                                    format!("retry-message-{}", message.id),
                                    "重试",
                                    ButtonKind::Ghost,
                                    cx.listener(move |this, _, _, cx| {
                                        this.on_retry_message(retry_text.clone(), cx)
                                    }),
                                )),
                        );
                    }
                    list = list
                        .child(div().flex().w_full().justify_start().child(column));
                }
            }
            if let Some(run) = detail.latest_run.as_ref() {
                let has_run_message = detail.messages.iter().any(|message| {
                    message.role == "assistant"
                        && message.run_id.as_deref() == Some(run.run_id.as_str())
                });
                if !has_run_message {
                    let active = model::run_is_active(run);
                    let thinking = run.thinking_text.trim();
                    let answer = if active {
                        streaming_text(&run.provisional_text)
                            .filter(|text| !text.trim().is_empty())
                    } else {
                        run.output
                            .as_ref()
                            .and_then(value_primary_text)
                            .filter(|text| !text.trim().is_empty())
                    };
                    let tool_events: Vec<&model::RunEventView> = run
                        .events
                        .iter()
                        .filter(|event| event.kind == "tool")
                        .collect();
                    if !thinking.is_empty() || answer.is_some() || !tool_events.is_empty() {
                        let mut column = div()
                            .flex()
                            .flex_col()
                            .gap_2()
                            .w_full()
                            .max_w(relative(0.9));
                        if !thinking.is_empty() {
                            column = column.child(self.render_thinking_block(
                                &run.run_id,
                                &run.thinking_text,
                                active,
                                cx,
                            ));
                        }
                        for (event_index, event) in tool_events.into_iter().enumerate() {
                            let event_key = format!("{}:tool:{event_index}", run.run_id);
                            let expanded = self.tool_expanded.contains(&event_key);
                            column = column.child(if recent_only {
                                compact_tool_call_block(event, event_key, expanded, cx)
                            } else {
                                tool_call_block(event, event_key, expanded, cx)
                            });
                        }
                        if let Some(text) = answer {
                            column = column.child(answer_bubble(
                                format!("run-answer-{}", run.run_id),
                                text,
                                active,
                            ));
                        }
                        list = list
                            .child(div().flex().w_full().justify_start().child(column));
                    }
                }
            }
        } else if self.snapshot.online {
            list = list.child(
                div()
                    .w_full()
                    .py_8()
                    .text_center()
                    .text_sm()
                    .text_color(rgb(MUTED))
                    .child(if recent_only {
                        "直接说一句话，结果会显示在这里。"
                    } else {
                        "选择左侧会话，或直接输入消息开始新对话。"
                    }),
            );
        }

        list
    }

    pub(crate) fn render_run_details(&self, run: &model::RunView) -> Option<Div> {
        let mut has_content = false;
        let mut card = div()
            .flex()
            .flex_col()
            .gap_2()
            .w_full()
            .p_3()
            .rounded(dp(8.))
            .bg(rgb(CARD))
            .border_1()
            .border_color(rgb(BORDER));
        if let Some(extra) = run.output.as_ref().and_then(structured_extra) {
            card = card.child(structured_block("结构化结果", &extra));
            has_content = true;
        }
        if let Some(details) = run
            .error
            .as_ref()
            .and_then(|error| error.get("details"))
            .filter(|details| !details.is_null())
        {
            card = card.child(json_block(
                &format!("error-details-{}", run.run_id),
                "错误详情",
                details,
            ));
            has_content = true;
        }
        if let Some(usage) = run.usage.as_ref().filter(|usage| usage_has_content(usage)) {
            card = card.child(usage_block(usage));
            has_content = true;
        }
        has_content.then_some(card)
    }
}
