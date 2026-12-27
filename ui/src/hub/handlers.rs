use crate::*;

impl Launcher {
    pub(crate) fn hub_item_actions(
        &mut self,
        tab: HubTab,
        id: &str,
        item: &Value,
        enabled: bool,
        cx: &mut Context<Self>,
    ) -> Div {
        let mut actions = div().flex().flex_row().items_center().gap_1().flex_none();
        match tab {
            HubTab::Bots => {
                let chat_id = id.to_string();
                actions = actions.child(action_button(
                    format!("hub-bot-chat-{id}"),
                    "对话",
                    ButtonKind::Primary,
                    cx.listener(move |this, _, window, cx| {
                        this.on_start_bot_chat(Some(chat_id.clone()), None, window, cx)
                    }),
                ));
                if !item
                    .get("builtin")
                    .and_then(Value::as_bool)
                    .unwrap_or(false)
                {
                    let del_id = id.to_string();
                    actions = actions.child(action_button(
                        format!("hub-bot-del-{id}"),
                        "删除",
                        ButtonKind::Danger,
                        cx.listener(move |this, _, _, cx| {
                            this.hub_request(
                                "DELETE",
                                format!("/api/bots/{del_id}"),
                                None,
                                cx,
                            )
                        }),
                    ));
                }
            }
            HubTab::Groups => {
                let chat_id = id.to_string();
                actions = actions.child(action_button(
                    format!("hub-group-chat-{id}"),
                    "群聊",
                    ButtonKind::Primary,
                    cx.listener(move |this, _, window, cx| {
                        this.on_start_bot_chat(None, Some(chat_id.clone()), window, cx)
                    }),
                ));
                let del_id = id.to_string();
                actions = actions.child(action_button(
                    format!("hub-group-del-{id}"),
                    "删除",
                    ButtonKind::Danger,
                    cx.listener(move |this, _, _, cx| {
                        this.hub_request(
                            "DELETE",
                            format!("/api/groups/{del_id}"),
                            None,
                            cx,
                        )
                    }),
                ));
            }
            HubTab::Skills => {
                let toggle_id = id.to_string();
                actions = actions.child(action_button(
                    format!("hub-skill-toggle-{id}"),
                    if enabled { "停用" } else { "启用" },
                    ButtonKind::Ghost,
                    cx.listener(move |this, _, _, cx| {
                        this.hub_request(
                            "PATCH",
                            format!("/api/skills/{toggle_id}"),
                            Some(json!({"enabled": !enabled})),
                            cx,
                        )
                    }),
                ));
                if !item
                    .get("builtin")
                    .and_then(Value::as_bool)
                    .unwrap_or(false)
                {
                    let del_id = id.to_string();
                    actions = actions.child(action_button(
                        format!("hub-skill-del-{id}"),
                        "删除",
                        ButtonKind::Danger,
                        cx.listener(move |this, _, _, cx| {
                            this.hub_request(
                                "DELETE",
                                format!("/api/skills/{del_id}"),
                                None,
                                cx,
                            )
                        }),
                    ));
                }
            }
            HubTab::Memory => {
                let del_id = id.to_string();
                actions = actions.child(action_button(
                    format!("hub-mem-del-{id}"),
                    "删除",
                    ButtonKind::Danger,
                    cx.listener(move |this, _, _, cx| {
                        this.hub_request(
                            "DELETE",
                            format!("/api/memories/{del_id}"),
                            None,
                            cx,
                        )
                    }),
                ));
            }
            HubTab::Knowledge => {
                let del_id = id.to_string();
                actions = actions.child(action_button(
                    format!("hub-know-del-{id}"),
                    "删除",
                    ButtonKind::Danger,
                    cx.listener(move |this, _, _, cx| {
                        this.hub_request(
                            "DELETE",
                            format!("/api/knowledge/{del_id}"),
                            None,
                            cx,
                        )
                    }),
                ));
            }
            HubTab::Routines => {
                let toggle_path = if enabled {
                    format!("/api/routines/{id}/disable")
                } else {
                    format!("/api/routines/{id}/enable")
                };
                actions = actions.child(action_button(
                    format!("hub-routine-toggle-{id}"),
                    if enabled { "停用" } else { "启用" },
                    ButtonKind::Ghost,
                    cx.listener(move |this, _, _, cx| {
                        this.hub_request("POST", toggle_path.clone(), None, cx)
                    }),
                ));
                let run_id = id.to_string();
                actions = actions.child(action_button(
                    format!("hub-routine-run-{id}"),
                    "运行",
                    ButtonKind::Primary,
                    cx.listener(move |this, _, _, cx| {
                        this.hub_request(
                            "POST",
                            format!("/api/routines/{run_id}/run"),
                            None,
                            cx,
                        )
                    }),
                ));
                let del_id = id.to_string();
                actions = actions.child(action_button(
                    format!("hub-routine-del-{id}"),
                    "删除",
                    ButtonKind::Danger,
                    cx.listener(move |this, _, _, cx| {
                        this.hub_request(
                            "DELETE",
                            format!("/api/routines/{del_id}"),
                            None,
                            cx,
                        )
                    }),
                ));
            }
            HubTab::Mcp => {
                let toggle_id = id.to_string();
                actions = actions.child(action_button(
                    format!("hub-mcp-toggle-{id}"),
                    if enabled { "停用" } else { "启用" },
                    ButtonKind::Ghost,
                    cx.listener(move |this, _, _, cx| {
                        this.hub_request(
                            "PATCH",
                            format!("/api/mcp-servers/{toggle_id}"),
                            Some(json!({"enabled": !enabled})),
                            cx,
                        )
                    }),
                ));
                let del_id = id.to_string();
                actions = actions.child(action_button(
                    format!("hub-mcp-del-{id}"),
                    "删除",
                    ButtonKind::Danger,
                    cx.listener(move |this, _, _, cx| {
                        this.hub_request(
                            "DELETE",
                            format!("/api/mcp-servers/{del_id}"),
                            None,
                            cx,
                        )
                    }),
                ));
            }
            HubTab::Channels => {
                let toggle_id = id.to_string();
                actions = actions.child(action_button(
                    format!("hub-channel-toggle-{id}"),
                    if enabled { "停用" } else { "启用" },
                    ButtonKind::Ghost,
                    cx.listener(move |this, _, _, cx| {
                        this.hub_request(
                            "PATCH",
                            format!("/api/channels/{toggle_id}"),
                            Some(json!({"enabled": !enabled})),
                            cx,
                        )
                    }),
                ));
                let del_id = id.to_string();
                actions = actions.child(action_button(
                    format!("hub-channel-del-{id}"),
                    "删除",
                    ButtonKind::Danger,
                    cx.listener(move |this, _, _, cx| {
                        this.hub_request(
                            "DELETE",
                            format!("/api/channels/{del_id}"),
                            None,
                            cx,
                        )
                    }),
                ));
            }
            HubTab::Audit => {}
            HubTab::Collaboration => {}
            HubTab::Agent => {}
            HubTab::Models => {}
        }
        actions
    }
}
