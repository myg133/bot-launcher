use crate::*;

impl Launcher {
    pub(crate) fn render_settings_ui(&mut self, cx: &mut Context<Self>) -> Div {
        section("界面")
            .child(
                div()
                    .flex()
                    .flex_row()
                    .flex_wrap()
                    .items_center()
                    .gap_2()
                    .w_full()
                    .child(
                        div()
                            .w(dp(42.))
                            .text_xs()
                            .text_color(rgb(MUTED))
                            .child("桌宠"),
                    )
                    .child(toggle_chip(
                        "ui-pet-enabled",
                        "显示桌宠",
                        self.pet_enabled,
                        cx.listener(|this, _, _, cx| {
                            this.pet_enabled = true;
                            this.settings_notice = None;
                            cx.notify();
                        }),
                    ))
                    .child(toggle_chip(
                        "ui-pet-disabled",
                        "关闭桌宠",
                        !self.pet_enabled,
                        cx.listener(|this, _, _, cx| {
                            this.pet_enabled = false;
                            this.settings_notice = None;
                            cx.notify();
                        }),
                    ))
                    .child(
                        div()
                            .text_xs()
                            .text_color(rgb(MUTED))
                            .child("保存后生效；也可在完整窗口顶栏直接切换"),
                    ),
            )
            .child(
                div()
                    .flex()
                    .flex_row()
                    .flex_wrap()
                    .items_center()
                    .gap_2()
                    .w_full()
                    .child(
                        div()
                            .w(dp(42.))
                            .text_xs()
                            .text_color(rgb(MUTED))
                            .child("缩放"),
                    )
                    .child(toggle_chip(
                        "ui-scale-090",
                        "紧凑 0.9x",
                        (self.ui_scale - 0.9).abs() < 0.01,
                        cx.listener(|this, _, _, cx| {
                            this.ui_scale = 0.9;
                            this.settings_notice = None;
                            cx.notify();
                        }),
                    ))
                    .child(toggle_chip(
                        "ui-scale-100",
                        "标准 1.0x",
                        (self.ui_scale - 1.0).abs() < 0.01,
                        cx.listener(|this, _, _, cx| {
                            this.ui_scale = 1.0;
                            this.settings_notice = None;
                            cx.notify();
                        }),
                    ))
                    .child(toggle_chip(
                        "ui-scale-115",
                        "舒适 1.15x",
                        (self.ui_scale - 1.15).abs() < 0.01,
                        cx.listener(|this, _, _, cx| {
                            this.ui_scale = 1.15;
                            this.settings_notice = None;
                            cx.notify();
                        }),
                    ))
                    .child(toggle_chip(
                        "ui-scale-130",
                        "大 1.3x",
                        (self.ui_scale - 1.3).abs() < 0.01,
                        cx.listener(|this, _, _, cx| {
                            this.ui_scale = 1.3;
                            this.settings_notice = None;
                            cx.notify();
                        }),
                    )),
            )
            .child(
                div()
                    .flex()
                    .flex_row()
                    .flex_wrap()
                    .items_end()
                    .gap_2()
                    .w_full()
                    .child(field(
                        "窗口宽度（360–2400）",
                        self.width_input.clone(),
                        dp(158.),
                    ))
                    .child(field(
                        "窗口高度（240–1600）",
                        self.height_input.clone(),
                        dp(158.),
                    ))
                    .child(action_button(
                        "size-compact",
                        "紧凑 600×420",
                        ButtonKind::Ghost,
                        cx.listener(|this, _, _, cx| {
                            TextInput::set_value(&this.width_input, "600", cx);
                            TextInput::set_value(&this.height_input, "420", cx);
                            this.settings_notice = None;
                            cx.notify();
                        }),
                    ))
                    .child(action_button(
                        "size-standard",
                        "标准 680×460",
                        ButtonKind::Ghost,
                        cx.listener(|this, _, _, cx| {
                            TextInput::set_value(&this.width_input, "680", cx);
                            TextInput::set_value(&this.height_input, "460", cx);
                            this.settings_notice = None;
                            cx.notify();
                        }),
                    ))
                    .child(action_button(
                        "size-wide",
                        "宽屏 860×560",
                        ButtonKind::Ghost,
                        cx.listener(|this, _, _, cx| {
                            TextInput::set_value(&this.width_input, "860", cx);
                            TextInput::set_value(&this.height_input, "560", cx);
                            this.settings_notice = None;
                            cx.notify();
                        }),
                    )),
            )
            .child(
                div()
                    .flex()
                    .flex_row()
                    .flex_wrap()
                    .items_end()
                    .gap_2()
                    .w_full()
                    .child(field(
                        "临时窗口高度（240–1600）",
                        self.quick_height_input.clone(),
                        dp(188.),
                    ))
                    .child(action_button(
                        "quick-size-compact",
                        "紧凑 360",
                        ButtonKind::Ghost,
                        cx.listener(|this, _, _, cx| {
                            TextInput::set_value(&this.quick_height_input, "360", cx);
                            this.settings_notice = None;
                            cx.notify();
                        }),
                    ))
                    .child(action_button(
                        "quick-size-standard",
                        "标准 500",
                        ButtonKind::Ghost,
                        cx.listener(|this, _, _, cx| {
                            TextInput::set_value(&this.quick_height_input, "500", cx);
                            this.settings_notice = None;
                            cx.notify();
                        }),
                    ))
                    .child(action_button(
                        "quick-size-tall",
                        "宽松 680",
                        ButtonKind::Ghost,
                        cx.listener(|this, _, _, cx| {
                            TextInput::set_value(&this.quick_height_input, "680", cx);
                            this.settings_notice = None;
                            cx.notify();
                        }),
                    )),
            )
            .child(
                div()
                    .text_xs()
                    .text_color(rgb(MUTED))
                    .whitespace_normal()
                    .child(
                        "缩放调整文字、控件与间距；主窗口宽高与临时窗口高度保存后立即应用（临时窗口宽度固定 420），也可拖动窗口边缘调整尺寸。",
                    ),
            )
    }
}
