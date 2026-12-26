use gpui::{
    canvas, div, prelude::*, px, rgb, ClickEvent, Context, CursorStyle, MouseButton,
    MouseDownEvent, MouseMoveEvent, MouseUpEvent, Render, SharedString, Window,
};
use std::sync::mpsc::Sender;
use std::time::Duration;

use super::motion::{depth_shadow, gradient, limb_motion, motion_profile};
use super::paint::{
    accessory_element, crest_element, eye_element, paint_crest_base, paint_tail,
};
use super::state::{
    badge_content, bubble_message, color_luminance, mix_color, state_accent, BotIdentity,
    PetEvent, PetInfo, VisualState, ANIMATION_TICK_MS, FONT_UI,
};
use crate::types::{ControlAction, ControlRequest};
use crate::worker::Event as LauncherEvent;

pub(crate) struct PetView {
    pub(crate) info: PetInfo,
    pub(crate) is_default: bool,
    events: Sender<PetEvent>,
    control_tx: Sender<LauncherEvent>,
    pub(crate) frame: u64,
    press_origin: Option<gpui::Point<gpui::Pixels>>,
    press_click_count: usize,
    drag_handled: bool,
    menu_open: bool,
    menu_until_frame: u64,
}

impl PetView {
    pub(crate) fn new(
        info: PetInfo,
        is_default: bool,
        events: Sender<PetEvent>,
        control_tx: Sender<LauncherEvent>,
        cx: &mut Context<Self>,
    ) -> Self {
        cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor()
                    .timer(Duration::from_millis(ANIMATION_TICK_MS))
                    .await;
                let updated = this.update(cx, |view, cx| {
                    view.frame = view.frame.wrapping_add(1);
                    cx.notify();
                });
                if updated.is_err() {
                    break;
                }
            }
        })
        .detach();
        Self {
            info,
            is_default,
            events,
            control_tx,
            frame: 0,
            press_origin: None,
            press_click_count: 0,
            drag_handled: false,
            menu_open: false,
            menu_until_frame: 0,
        }
    }

    fn start_click_or_drag(
        &mut self,
        event: &MouseDownEvent,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) {
        if event.button == MouseButton::Left {
            if self.menu_open {
                self.press_origin = None;
                return;
            }
            self.press_origin = Some(event.position);
            self.press_click_count = event.click_count;
            self.drag_handled = false;
        }
    }

    fn move_click_or_drag(
        &mut self,
        event: &MouseMoveEvent,
        window: &mut Window,
        _cx: &mut Context<Self>,
    ) {
        if !event.dragging() {
            return;
        }
        let Some(origin) = self.press_origin else {
            return;
        };
        let dx = (f32::from(event.position.x) - f32::from(origin.x)).abs();
        let dy = (f32::from(event.position.y) - f32::from(origin.y)).abs();
        if dx > 4.0 || dy > 4.0 {
            self.press_origin = None;
            self.menu_open = false;
            self.drag_handled = true;
            crate::window_helpers::begin_pet_move(window);
        }
    }

    fn finish_click_or_drag(
        &mut self,
        event: &MouseUpEvent,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let clicked = self.press_origin.take().is_some() && !self.drag_handled;
        let click_count = self.press_click_count;
        self.drag_handled = false;
        self.press_click_count = 0;
        if !clicked || event.button != MouseButton::Left {
            return;
        }
        if self.menu_open {
            self.menu_open = false;
            cx.notify();
            return;
        }
        let session_id = if self.is_default {
            None
        } else {
            self.info.session_id.clone()
        };
        if click_count >= 2 {
            self.send_control(ControlAction::ShowFull, session_id.clone());
        } else {
            self.send_control(ControlAction::ShowQuick, session_id.clone());
        }
        if !self.is_default
            && VisualState::from_raw(&self.info.state) == VisualState::Error
        {
            let _ = self.events.send(PetEvent::Dismiss(self.info.bot_id.clone()));
        }
        cx.notify();
    }

    fn open_pet_menu(
        &mut self,
        _event: &MouseDownEvent,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.press_origin = None;
        self.drag_handled = false;
        if self.menu_open {
            self.menu_open = false;
        } else {
            self.menu_open = true;
            self.menu_until_frame = self.frame.saturating_add(50);
        }
        cx.notify();
    }

    fn send_control(&self, action: ControlAction, session_id: Option<String>) {
        let _ = self.control_tx.send(LauncherEvent::Control(ControlRequest {
            action,
            session_id,
        }));
    }

    fn pet_menu_item(
        id: &'static str,
        label: &'static str,
        cx: &mut Context<Self>,
        on_click: impl Fn(&mut Self, &ClickEvent, &mut Window, &mut Context<Self>) + 'static,
    ) -> gpui::Stateful<gpui::Div> {
        div()
            .id(id)
            .flex()
            .flex_row()
            .items_center()
            .w_full()
            .h(px(23.))
            .px(px(7.))
            .rounded(px(4.))
            .cursor_pointer()
            .text_size(px(11.))
            .text_color(rgb(0xe7edf5))
            .hover(|style| style.bg(rgb(0x22304a)))
            .on_click(cx.listener(on_click))
            .child(label)
    }

    fn render_pet_menu(&mut self, cx: &mut Context<Self>) -> gpui::Stateful<gpui::Div> {
        let session_id = if self.is_default {
            None
        } else {
            self.info.session_id.clone()
        };
        let session_full = session_id.clone();
        let menu = div()
            .id("pet-context-menu")
            .absolute()
            .left(px(0.))
            .top(px(0.))
            .w_full()
            .h_full()
            .occlude()
            .flex()
            .flex_col()
            .justify_center()
            .gap(px(1.))
            .p(px(4.))
            .rounded(px(6.))
            .bg(rgb(0x171d27))
            .border_1()
            .border_color(rgb(0x334155))
            .on_mouse_exit(cx.listener(|this, _, _, cx| {
                if this.menu_open {
                    this.menu_open = false;
                    cx.notify();
                }
            }))
            .child(Self::pet_menu_item(
                "pet-menu-new",
                "新对话",
                cx,
                |this, _, _, cx| {
                    this.menu_open = false;
                    this.send_control(ControlAction::NewQuick, None);
                    cx.notify();
                },
            ))
            .child(Self::pet_menu_item(
                "pet-menu-full",
                "完整窗口",
                cx,
                move |this, _, _, cx| {
                    this.menu_open = false;
                    this.send_control(ControlAction::ShowFull, session_full.clone());
                    cx.notify();
                },
            ))
            .child(Self::pet_menu_item(
                "pet-menu-settings",
                "设置",
                cx,
                |this, _, _, cx| {
                    this.menu_open = false;
                    this.send_control(ControlAction::ShowSettings, None);
                    cx.notify();
                },
            ))
            .child(Self::pet_menu_item(
                "pet-menu-hide",
                "关闭桌宠",
                cx,
                |this, _, _, cx| {
                    this.menu_open = false;
                    this.send_control(ControlAction::HidePet, None);
                    cx.notify();
                },
            ));
        menu
    }
}

impl Render for PetView {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let visual = VisualState::from_raw(&self.info.state);
        let identity = BotIdentity::for_bot(&self.info.bot_id, &self.info.color, self.is_default);
        let (bob, shake, sway, _ring_opacity) = motion_profile(visual, self.frame);
        let limbs = limb_motion(visual, self.frame);
        let status_accent = state_accent(visual);
        let bubble_text = bubble_message(&self.info, self.is_default);
        let badge = badge_content(visual, self.frame);
        let eyes_closed = matches!(visual, VisualState::Offline)
            || (visual == VisualState::Idle && self.frame % 28 < 2)
            || (visual == VisualState::Done && self.frame % 10 < 2);
        let is_error = visual == VisualState::Error;
        let body_color = identity.body;
        let accent = identity.accent;
        let belly_color = mix_color(body_color, 0xffffff, 0.58);
        let belly_light = mix_color(belly_color, 0xffffff, 0.55);
        let belly_dark = mix_color(belly_color, body_color, 0.30);
        let body_light = mix_color(body_color, 0xffffff, 0.36);
        let body_dark = mix_color(body_color, 0x101828, 0.38);
        let tail_base = mix_color(body_color, 0x0b1730, 0.28);
        let tail_light = mix_color(body_color, 0xffffff, 0.48);
        let wing_light = mix_color(body_color, 0xffffff, 0.24);
        let wing_dark = mix_color(body_color, 0x0e1728, 0.44);
        let accent_soft = mix_color(accent, 0xffffff, 0.45);
        let accent_light = mix_color(accent, 0xffffff, 0.40);
        let accent_dark = mix_color(accent, 0x18202c, 0.40);
        let outline = if color_luminance(body_color) > 0.72 {
            0x36414f
        } else {
            0xf4f8ff
        };
        let beak_color = 0xffb347;
        let feet_color = 0xf0a23a;
        let feet_light = mix_color(feet_color, 0xffffff, 0.42);
        let feet_dark = mix_color(feet_color, 0x7a3c0c, 0.38);

        let mut avatar = div()
            .absolute()
            .top(px(4.0 + bob))
            .left(px(9.0 + shake))
            .w(px(64.))
            .h(px(64.));
        avatar = avatar.child(crest_element(
            identity.crest,
            accent_light,
            accent_dark,
            sway,
        ));

        let tail_canvas = canvas(
            move |_, _, _| {},
            move |bounds, _, window, _| {
                paint_tail(
                    identity.tail,
                    bounds.origin,
                    tail_base,
                    tail_light,
                    accent,
                    outline,
                    window,
                );
            },
        );
        avatar = avatar.child(
            div()
                .absolute()
                .left(px(limbs.tail_dx))
                .top(px(limbs.tail_dy))
                .w(px(78.))
                .h(px(66.))
                .child(tail_canvas.size_full()),
        );

        let wing = |left: f32, top: f32| {
            div()
                .absolute()
                .left(px(left))
                .top(px(top))
                .w(px(13.4))
                .h(px(20.0))
                .rounded(px(6.7))
                .bg(gradient(wing_light, wing_dark, 135.0))
                .border_1()
                .border_color(rgb(outline))
                .shadow(depth_shadow(2.0, 3.5, 0.30))
                .child(
                    div()
                        .absolute()
                        .top(px(2.5))
                        .left(px(3.0))
                        .w(px(3.2))
                        .h(px(9.5))
                        .rounded_full()
                        .bg(rgb(0xffffff).alpha(0.24)),
                )
        };
        avatar = avatar.child(wing(1.5, 20.0 + limbs.wing_left_dy));
        avatar = avatar.child(wing(49.2, 20.0 + limbs.wing_right_dy));

        let crest_base_canvas = canvas(
            move |_, _, _| {},
            move |bounds, _, window, _| {
                paint_crest_base(bounds.origin, accent_light, accent_dark, window);
            },
        );
        let bird_body = div()
            .absolute()
            .top(px(9.))
            .left(px(10.))
            .w(px(44.))
            .h(px(44.))
            .rounded_full()
            .overflow_hidden()
            .bg(gradient(body_light, body_dark, 135.0))
            .border_1()
            .border_color(rgb(outline))
            .shadow(depth_shadow(3.0, 5.5, 0.42))
            .child(
                div()
                    .absolute()
                    .top(px(0.))
                    .left(px(0.))
                    .w(px(42.))
                    .h(px(42.))
                    .child(crest_base_canvas.size_full()),
            )
            .child(
                div()
                    .absolute()
                    .top(px(2.8))
                    .left(px(9.))
                    .w(px(11.))
                    .h(px(2.4))
                    .rounded(px(2.))
                    .bg(rgb(0xffffff).alpha(0.34)),
            )
            .child(
                div()
                    .absolute()
                    .top(px(23.))
                    .left(px(3.))
                    .w(px(36.))
                    .h(px(26.))
                    .rounded(px(18.))
                    .bg(gradient(belly_light, belly_dark, 135.0)),
            )
            .child(
                div()
                    .absolute()
                    .top(px(12.))
                    .left(px(7.))
                    .size(px(10.))
                    .flex()
                    .items_center()
                    .justify_center()
                    .child(eye_element(eyes_closed, is_error)),
            )
            .child(
                div()
                    .absolute()
                    .top(px(12.))
                    .left(px(25.))
                    .size(px(10.))
                    .flex()
                    .items_center()
                    .justify_center()
                    .child(eye_element(eyes_closed, is_error)),
            )
            .child(
                div()
                    .absolute()
                    .top(px(23.))
                    .left(px(17.))
                    .w(px(8.))
                    .text_center()
                    .text_size(px(9.))
                    .line_height(px(8.))
                    .text_color(rgb(beak_color))
                    .child("▼"),
            );
        avatar = avatar.child(bird_body);

        avatar = avatar.child(
            div()
                .absolute()
                .top(px(51.0 + limbs.foot_left_dy))
                .left(px(19.0))
                .w(px(8.))
                .h(px(4.))
                .rounded(px(2.))
                .bg(gradient(feet_light, feet_dark, 135.0)),
        );
        avatar = avatar.child(
            div()
                .absolute()
                .top(px(51.0 + limbs.foot_right_dy))
                .left(px(37.0))
                .w(px(8.))
                .h(px(4.))
                .rounded(px(2.))
                .bg(gradient(feet_light, feet_dark, 135.0)),
        );

        if let Some(accessory) = accessory_element(
            identity.accessory,
            accent,
            accent_soft,
            accent_dark,
            0xf5cf5a,
        ) {
            avatar = avatar.child(accessory);
        }

        if matches!(visual, VisualState::Waking | VisualState::Running) {
            let angle = self.frame as f32 * 4.6;
            let orbit_x = 31.0 + angle.sin() * 26.62;
            let orbit_y = 31.2 + angle.cos() * 26.62;
            avatar = avatar.child(
                div()
                    .absolute()
                    .top(px(orbit_y - 2.5))
                    .left(px(orbit_x - 2.5))
                    .size(px(5.))
                    .rounded_full()
                    .bg(rgb(0xbcd7ff)),
            );
        }
        if let Some((text, bg, fg)) = badge {
            avatar = avatar.child(
                div()
                    .absolute()
                    .top(px(2.))
                    .right(px(0.))
                    .min_w(px(20.))
                    .h(px(20.))
                    .px(px(4.))
                    .rounded_full()
                    .bg(rgb(bg))
                    .border_1()
                    .border_color(rgb(0x0d131b))
                    .flex()
                    .items_center()
                    .justify_center()
                    .text_size(px(10.))
                    .line_height(px(12.))
                    .text_color(rgb(fg))
                    .child(text),
            );
        }
        let avatar_slot = div()
            .relative()
            .w(px(88.))
            .h(px(70.))
            .flex()
            .items_center()
            .justify_center()
            .child(avatar);

        let mut bubble = div()
            .w_full()
            .h(px(40.))
            .flex()
            .flex_col()
            .items_center()
            .justify_end();
        if let Some(bubble_text) = bubble_text {
            bubble = bubble
                .child(
                    div()
                        .max_w(px(132.))
                        .min_w(px(64.))
                        .px(px(8.))
                        .py(px(3.))
                        .rounded(px(9.))
                        .bg(rgb(0x111925))
                        .border_1()
                        .border_color(rgb(status_accent))
                        .child(
                            div()
                                .max_w(px(116.))
                                .whitespace_normal()
                                .line_clamp(2)
                                .text_center()
                                .text_size(px(9.5))
                                .line_height(px(11.))
                                .text_color(rgb(0xe7edf5))
                                .child(SharedString::from(bubble_text)),
                        ),
                )
                .child(
                    div()
                        .mt(px(-2.))
                        .text_size(px(8.))
                        .line_height(px(8.))
                        .text_color(rgb(status_accent))
                        .child("▼"),
                );
        }

        if self.menu_open && self.frame >= self.menu_until_frame {
            self.menu_open = false;
        }
        let mut surface = div()
            .id("pet-surface")
            .relative()
            .size_full()
            .flex()
            .flex_col()
            .items_center()
            .justify_center()
            .gap(px(1.))
            .font_family(FONT_UI)
            .cursor(CursorStyle::PointingHand)
            .on_mouse_down(MouseButton::Left, cx.listener(Self::start_click_or_drag))
            .on_mouse_down(MouseButton::Right, cx.listener(Self::open_pet_menu))
            .on_mouse_move(cx.listener(Self::move_click_or_drag))
            .on_mouse_up(MouseButton::Left, cx.listener(Self::finish_click_or_drag))
            .child(bubble)
            .child(avatar_slot);
        if self.menu_open {
            surface = surface.child(self.render_pet_menu(cx));
        }
        surface
    }
}
