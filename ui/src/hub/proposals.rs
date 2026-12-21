use crate::*;

impl Launcher {
    pub(crate) fn append_hub_memory_proposals(
        &mut self,
        mut list: Div,
        cx: &mut Context<Self>,
    ) -> Div {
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
        list
    }

    pub(crate) fn append_hub_skill_proposals(
        &mut self,
        mut list: Div,
        cx: &mut Context<Self>,
    ) -> Div {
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
        list
    }
}
