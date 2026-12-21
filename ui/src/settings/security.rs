use crate::*;

impl Launcher {
    pub(crate) fn render_security_presets(&self, total_tools: usize, cx: &mut Context<Self>) -> Div {
        let presets = self
            .snapshot
            .settings
            .as_ref()
            .map(|payload| payload.security_presets.clone())
            .unwrap_or_default();
        let active = if self.security_preset.trim().is_empty() {
            "custom"
        } else {
            self.security_preset.trim()
        };
        let mut section_div = section("安全等级").child(
            div()
                .text_xs()
                .text_color(rgb(MUTED))
                .whitespace_normal()
                .child(
                    "一键配置全部能力权限与 MCP 策略；单独修改下方任一工具会切换为「自定义」。危险命令、敏感配置、域名白名单、沙箱与前台确认始终生效。",
                ),
        );
        if active == "custom" {
            section_div = section_div.child(
                div()
                    .px_3()
                    .py_2()
                    .rounded(dp(6.))
                    .bg(rgb(0x2b2320))
                    .border_1()
                    .border_color(rgb(ACCENT))
                    .text_xs()
                    .text_color(rgb(ACCENT))
                    .child("当前：自定义（逐项权限）"),
            );
        }
        for preset in presets {
            let preset_id = preset.id.clone();
            let is_active = active == preset.id;
            let risk_color = match preset.risk.as_str() {
                "高" => DANGER,
                "中高" => ACCENT,
                _ => MUTED,
            };
            let mcp_label = match preset.mcp_permission.as_str() {
                "never" => "MCP 禁用",
                "ask" => "MCP 变更需确认",
                "always" => "MCP 全自动",
                _ => "MCP 默认",
            };
            let title = format!(
                "{}{} · 允许 {}/{} · 自动批准 {}",
                if is_active { "✓ " } else { "" },
                preset.label,
                preset.allowed_count,
                total_tools,
                preset.auto_count
            );
            let meta = format!(
                "风险 {} · {}{}",
                preset.risk,
                mcp_label,
                if preset.recommended { " · 推荐" } else { "" }
            );
            section_div = section_div.child(
                div()
                    .id(format!("security-preset-{}", preset.id))
                    .flex()
                    .flex_col()
                    .gap_1()
                    .w_full()
                    .px_3()
                    .py_2()
                    .rounded(dp(6.))
                    .bg(rgb(if is_active { 0x232c3a } else { CARD }))
                    .border_1()
                    .border_color(rgb(if is_active { ACCENT } else { BORDER }))
                    .cursor_pointer()
                    .hover(|style| style.opacity(0.88))
                    .active(|style| style.opacity(0.72))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.apply_security_preset(preset_id.clone(), cx)
                    }))
                    .child(
                        div()
                            .flex()
                            .flex_row()
                            .items_center()
                            .justify_between()
                            .gap_2()
                            .w_full()
                            .child(
                                div()
                                    .text_sm()
                                    .text_color(rgb(if is_active { ACCENT } else { TEXT }))
                                    .child(title),
                            )
                            .child(
                                div()
                                    .flex_none()
                                    .text_xs()
                                    .text_color(rgb(risk_color))
                                    .child(meta),
                            ),
                    )
                    .child(
                        div()
                            .whitespace_normal()
                            .text_xs()
                            .text_color(rgb(MUTED))
                            .child(preset.description),
                    ),
            );
        }
        section_div
    }
}
