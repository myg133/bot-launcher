use crate::*;

impl Launcher {
    pub(crate) fn render_settings_policy(&mut self, cx: &mut Context<Self>) -> Div {
        let tools: Vec<ToolInfo> = self
            .snapshot
            .settings
            .as_ref()
            .map(|payload| payload.tools.clone())
            .unwrap_or_default();
        let total_tools = tools.len();
        let allowed_count = self.allowed_tools.len();
        let auto_count = self.auto_approve_tools.len();
        let denied_count = tools
            .iter()
            .filter(|tool| {
                !self.allowed_tools.contains(&tool.name)
                    && !self.auto_approve_tools.contains(&tool.name)
            })
            .count();
        let mut policy = section("工具权限（逐项覆盖）").child(
            div()
                .text_xs()
                .text_color(rgb(MUTED))
                .child(format!(
                    "当前允许 {allowed_count}/{total_tools} · 自动批准 {auto_count} · 拒绝 {denied_count}；自动批准仅对变更类工具有效，开启会自动加入允许列表；拒绝会从允许和自动批准中移除。"
                )),
        );
        policy = policy.child(
            div()
                .flex()
                .flex_row()
                .flex_wrap()
                .items_center()
                .gap_2()
                .w_full()
                .child(
                    div()
                        .w(dp(72.))
                        .text_xs()
                        .text_color(rgb(MUTED))
                        .child("MCP 工具"),
                )
                .child(toggle_chip(
                    "mcp-permission-never",
                    "禁用",
                    self.mcp_permission == "never",
                    cx.listener(|this, _, _, cx| this.set_mcp_permission("never", cx)),
                ))
                .child(toggle_chip(
                    "mcp-permission-ask",
                    "只读自动 / 变更审批",
                    self.mcp_permission == "ask",
                    cx.listener(|this, _, _, cx| this.set_mcp_permission("ask", cx)),
                ))
                .child(toggle_chip(
                    "mcp-permission-always",
                    "全部自动",
                    self.mcp_permission == "always",
                    cx.listener(|this, _, _, cx| this.set_mcp_permission("always", cx)),
                ))
                .child(action_button(
                    "settings-category-toggle",
                    if self.show_category_permissions {
                        "收起类别覆盖"
                    } else {
                        "展开类别覆盖（8 类）"
                    },
                    ButtonKind::Ghost,
                    cx.listener(|this, _, _, cx| {
                        this.show_category_permissions = !this.show_category_permissions;
                        cx.notify();
                    }),
                )),
        );
        if self.show_category_permissions {
            let mut categories = div().flex().flex_col().gap_1().w_full().child(
                div().text_xs().text_color(rgb(MUTED)).whitespace_normal().child(
                    "类别覆盖优先于逐项允许/自动批准；默认表示沿用逐项策略，自动 = always，询问 = ask（每次确认），拒绝 = never。",
                ),
            );
            for (key, label) in PERMISSION_CATEGORIES {
                let current = self
                    .category_permissions
                    .get(key)
                    .map(String::as_str)
                    .unwrap_or("");
                categories = categories.child(
                    div()
                        .flex()
                        .flex_row()
                        .flex_wrap()
                        .items_center()
                        .gap_2()
                        .w_full()
                        .child(
                            div()
                                .w(dp(128.))
                                .text_xs()
                                .text_color(rgb(TEXT))
                                .child(format!("{label} · {key}")),
                        )
                        .child(toggle_chip(
                            format!("category-{key}-default"),
                            "默认",
                            current.is_empty(),
                            cx.listener(move |this, _, _, cx| {
                                this.set_category_permission(key, "inherit", cx)
                            }),
                        ))
                        .child(toggle_chip(
                            format!("category-{key}-always"),
                            "自动",
                            current == "always",
                            cx.listener(move |this, _, _, cx| {
                                this.set_category_permission(key, "always", cx)
                            }),
                        ))
                        .child(toggle_chip(
                            format!("category-{key}-ask"),
                            "询问",
                            current == "ask",
                            cx.listener(move |this, _, _, cx| {
                                this.set_category_permission(key, "ask", cx)
                            }),
                        ))
                        .child(toggle_chip(
                            format!("category-{key}-never"),
                            "拒绝",
                            current == "never",
                            cx.listener(move |this, _, _, cx| {
                                this.set_category_permission(key, "never", cx)
                            }),
                        )),
                );
            }
            policy = policy.child(categories);
        }
        if tools.is_empty() {
            policy = policy.child(
                div()
                    .text_xs()
                    .text_color(rgb(MUTED))
                    .child("暂无可配置工具（需要先连接守护进程）。"),
            );
        } else {
            policy = policy.child(
                div()
                    .flex()
                    .flex_row()
                    .flex_wrap()
                    .items_center()
                    .gap_2()
                    .w_full()
                    .child(action_button(
                        "settings-all-tools",
                        if self.show_all_tools {
                            "收起逐项工具权限".to_string()
                        } else {
                            format!("展开逐项工具权限（{total_tools} 项）")
                        },
                        ButtonKind::Ghost,
                        cx.listener(|this, _, _, cx| {
                            this.show_all_tools = !this.show_all_tools;
                            cx.notify();
                        }),
                    ))
                    .child(
                        div()
                            .flex_1()
                            .min_w(px(0.))
                            .text_xs()
                            .text_color(rgb(MUTED))
                            .whitespace_normal()
                            .child(if self.show_all_tools {
                                format!("全部 {total_tools} 个工具（逐项编辑会切换为自定义安全等级）")
                            } else {
                                format!("默认收起，避免 100+ 项刷屏；可先用上方安全等级覆盖")
                            }),
                    ),
            );
            if self.show_all_tools {
                for tool in tools {
                let name = tool.name.clone();
                let allowed = self.allowed_tools.contains(&name);
                let auto = self.auto_approve_tools.contains(&name);
                let denied = !allowed && !auto;
                let title = if tool.title.trim().is_empty() {
                    tool.name.clone()
                } else {
                    format!("{} · {}", tool.title, tool.name)
                };
                let deny_name = name.clone();
                let allow_name = name.clone();
                let auto_name = name.clone();
                policy = policy.child(
                    div()
                        .flex()
                        .flex_row()
                        .items_center()
                        .justify_between()
                        .gap_3()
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
                                .child(
                                    div()
                                        .flex()
                                        .flex_row()
                                        .items_center()
                                        .gap_2()
                                        .child(
                                            div()
                                                .text_sm()
                                                .text_color(rgb(TEXT))
                                                .child(title),
                                        )
                                        .when(tool.mutating, |row| {
                                            row.child(
                                                div()
                                                    .px(dp(5.))
                                                    .py(dp(1.))
                                                    .rounded(dp(3.))
                                                    .bg(rgb(0x2b2320))
                                                    .text_size(dp(10.))
                                                    .text_color(rgb(ACCENT))
                                                    .child("变更"),
                                            )
                                        }),
                                )
                                .child(
                                    div()
                                        .whitespace_normal()
                                        .text_xs()
                                        .text_color(rgb(MUTED))
                                        .child(tool.description.clone()),
                                ),
                        )
                        .child(
                            div()
                                .flex()
                                .flex_row()
                                .items_center()
                                .gap_2()
                                .flex_none()
                                .child(policy_chip(
                                    format!("deny-{}", name),
                                    "拒绝",
                                    denied,
                                    true,
                                    cx.listener(move |this, _, _, cx| {
                                        this.set_tool_policy(deny_name.clone(), "deny", cx)
                                    }),
                                ))
                                .child(policy_chip(
                                    format!("allow-{}", name),
                                    "允许",
                                    allowed && !auto,
                                    false,
                                    cx.listener(move |this, _, _, cx| {
                                        this.set_tool_policy(allow_name.clone(), "allow", cx)
                                    }),
                                ))
                                .child(policy_chip(
                                    format!("auto-{}", name),
                                    "自动批准",
                                    auto,
                                    false,
                                    cx.listener(move |this, _, _, cx| {
                                        this.set_tool_policy(auto_name.clone(), "auto", cx)
                                    }),
                                )),
                        ),
                );
                }
            }
        }
        policy
    }
}
