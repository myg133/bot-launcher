use crate::*;

impl Launcher {
    pub(crate) fn load_computer_rules(&self) {
        self.api_request("computer_rules", "GET", "/api/computer/app-rules".into(), None);
    }

    pub(crate) fn render_computer_rules(&self, cx: &mut Context<Self>) -> Div {
        let mut panel = section("电脑操作应用规则");
        if let Some(data) = self.computer_rules.as_ref() {
            let env_blocked: Vec<String> = data
                .pointer("/env/blockedApps")
                .and_then(Value::as_array)
                .map(|items| {
                    items
                        .iter()
                        .filter_map(Value::as_str)
                        .map(str::to_string)
                        .collect()
                })
                .unwrap_or_default();
            let env_allowed: Vec<String> = data
                .pointer("/env/allowedApps")
                .and_then(Value::as_array)
                .map(|items| {
                    items
                        .iter()
                        .filter_map(Value::as_str)
                        .map(str::to_string)
                        .collect()
                })
                .unwrap_or_default();
            if !env_blocked.is_empty() || !env_allowed.is_empty() {
                panel = panel.child(
                    div()
                        .text_xs()
                        .text_color(rgb(MUTED))
                        .whitespace_normal()
                        .child(format!(
                            "环境变量（只读）：禁止 [{}] · 仅允许 [{}]",
                            env_blocked.join(", "),
                            env_allowed.join(", ")
                        )),
                );
            }
            let rules = data
                .get("rules")
                .and_then(Value::as_array)
                .cloned()
                .unwrap_or_default();
            if rules.is_empty() {
                panel = panel.child(
                    div()
                        .text_xs()
                        .text_color(rgb(MUTED))
                        .child("尚未配置持久化应用规则；默认不限制应用（仍受权限与前台确认约束）。"),
                );
            } else {
                for rule in rules {
                    let app_id = rule
                        .get("appId")
                        .and_then(Value::as_str)
                        .unwrap_or("")
                        .to_string();
                    if app_id.is_empty() {
                        continue;
                    }
                    let mode = rule
                        .get("mode")
                        .and_then(Value::as_str)
                        .unwrap_or("")
                        .to_string();
                    let (mode_label, mode_color) = if mode == "blocked" {
                        ("禁止", DANGER)
                    } else {
                        ("仅允许", SUCCESS)
                    };
                    let delete_id = app_id.clone();
                    panel = panel.child(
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
                                    .flex_1()
                                    .min_w(px(0.))
                                    .truncate()
                                    .text_sm()
                                    .text_color(rgb(TEXT))
                                    .child(app_id.clone()),
                            )
                            .child(
                                div()
                                    .flex_none()
                                    .text_xs()
                                    .text_color(rgb(mode_color))
                                    .child(mode_label),
                            )
                            .child(action_button(
                                format!("computer-rule-delete-{app_id}"),
                                "删除",
                                ButtonKind::Danger,
                                cx.listener(move |this, _, _, cx| {
                                    this.api_request(
                                        "computer_rule_mutation",
                                        "DELETE",
                                        format!(
                                            "/api/computer/app-rules/{}",
                                            url_encode_segment(&delete_id)
                                        ),
                                        None,
                                    );
                                    cx.notify();
                                }),
                            )),
                    );
                }
            }
        } else {
            panel = panel.child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap_2()
                    .child(
                        div()
                            .text_xs()
                            .text_color(rgb(MUTED))
                            .child("规则尚未加载或加载中…"),
                    )
                    .child(action_button(
                        "computer-rules-reload",
                        "重试",
                        ButtonKind::Ghost,
                        cx.listener(|this, _, _, cx| {
                            this.load_computer_rules();
                            cx.notify();
                        }),
                    )),
            );
        }
        panel = panel.child(
            div()
                .flex()
                .flex_row()
                .flex_wrap()
                .items_end()
                .gap_2()
                .w_full()
                .child(field(
                    "应用 ID / 包名（如 firefox）",
                    self.computer_rule_app.clone(),
                    dp(230.),
                ))
                .child(action_button(
                    "computer-rule-block",
                    "禁止该应用",
                    ButtonKind::Danger,
                    cx.listener(|this, _, _, cx| {
                        let app_id = TextInput::value(&this.computer_rule_app, cx)
                            .trim()
                            .to_string();
                        if app_id.is_empty() {
                            this.action_error = Some("请输入应用 ID 或包名".into());
                        } else {
                            this.action_error = None;
                            this.api_request(
                                "computer_rule_mutation",
                                "PUT",
                                format!(
                                    "/api/computer/app-rules/{}",
                                    url_encode_segment(&app_id)
                                ),
                                Some(json!({"mode": "blocked"})),
                            );
                        }
                        cx.notify();
                    }),
                ))
                .child(action_button(
                    "computer-rule-allow",
                    "仅允许该应用",
                    ButtonKind::Ghost,
                    cx.listener(|this, _, _, cx| {
                        let app_id = TextInput::value(&this.computer_rule_app, cx)
                            .trim()
                            .to_string();
                        if app_id.is_empty() {
                            this.action_error = Some("请输入应用 ID 或包名".into());
                        } else {
                            this.action_error = None;
                            this.api_request(
                                "computer_rule_mutation",
                                "PUT",
                                format!(
                                    "/api/computer/app-rules/{}",
                                    url_encode_segment(&app_id)
                                ),
                                Some(json!({"mode": "allowed"})),
                            );
                        }
                        cx.notify();
                    }),
                )),
        );
        panel.child(
            div()
                .text_xs()
                .text_color(rgb(MUTED))
                .whitespace_normal()
                .child("禁止规则优先于允许规则；应用规则作用于 open_app、pointer、keys、ui_action 等带目标应用的操作。"),
        )
    }
}
