use gpui::{canvas, div, point, prelude::*, px, rgb, PathBuilder, Window};

use super::motion::{
    crest_feathers, gradient, gradient_along, gradient_fade, push_crest_feather, push_ellipse,
    push_feather, tail_petals, TailPetal, CREST_BASE_Y,
};
use super::state::{Accessory, CrestStyle, TailStyle};

fn paint_feather_gloss(
    window: &mut Window,
    origin: gpui::Point<gpui::Pixels>,
    base: (f32, f32),
    tip: (f32, f32),
    half_width: f32,
    alpha: f32,
) {
    let (dx, dy) = (tip.0 - base.0, tip.1 - base.1);
    let (ux, uy) = {
        let len = (dx * dx + dy * dy).sqrt().max(0.001);
        (dx / len, dy / len)
    };
    let (nx, ny) = (-uy, ux);
    let map = |x: f32, y: f32| point(origin.x + px(x), origin.y + px(y));
    let hl_start = (
        base.0 + dx * 0.16 - nx * half_width * 0.38,
        base.1 + dy * 0.16 - ny * half_width * 0.38,
    );
    let hl_ctrl_a = (
        base.0 + dx * 0.28 - nx * half_width * 0.70,
        base.1 + dy * 0.28 - ny * half_width * 0.70,
    );
    let hl_ctrl_b = (
        base.0 + dx * 0.46 - nx * half_width * 0.72,
        base.1 + dy * 0.46 - ny * half_width * 0.72,
    );
    let hl_end = (
        base.0 + dx * 0.58 - nx * half_width * 0.46,
        base.1 + dy * 0.58 - ny * half_width * 0.46,
    );
    let mut highlight = PathBuilder::stroke(px(1.1));
    highlight.move_to(map(hl_start.0, hl_start.1));
    highlight.cubic_bezier_to(
        map(hl_end.0, hl_end.1),
        map(hl_ctrl_a.0, hl_ctrl_a.1),
        map(hl_ctrl_b.0, hl_ctrl_b.1),
    );
    if let Ok(path) = highlight.build() {
        window.paint_path(path, rgb(0xffffff).alpha(alpha));
    }
}

fn paint_feather(
    window: &mut Window,
    origin: gpui::Point<gpui::Pixels>,
    base: (f32, f32),
    tip: (f32, f32),
    half_width: f32,
    tail_base: u32,
    tail_light: u32,
    accent: u32,
    outline: u32,
) {
    let shadow_origin = point(origin.x + px(0.9), origin.y + px(1.3));
    let mut shadow = PathBuilder::fill();
    push_feather(&mut shadow, shadow_origin, base, tip, half_width, 0.0, 1.0);
    if let Ok(path) = shadow.build() {
        window.paint_path(path, rgb(0x06101c).alpha(0.27));
    }

    let mut fill = PathBuilder::fill();
    push_feather(&mut fill, origin, base, tip, half_width, 0.0, 1.0);
    if let Ok(path) = fill.build() {
        window.paint_path(path, gradient_along(tail_base, tail_light, base, tip));
    }

    let mut accent_fill = PathBuilder::fill();
    push_feather(
        &mut accent_fill,
        origin,
        base,
        tip,
        half_width * 0.66,
        0.58,
        1.0,
    );
    if let Ok(path) = accent_fill.build() {
        window.paint_path(path, gradient_fade(accent, base, tip));
    }

    let (dx, dy) = (tip.0 - base.0, tip.1 - base.1);
    let map = |x: f32, y: f32| point(origin.x + px(x), origin.y + px(y));
    let shaft_start = (base.0 + dx * 0.10, base.1 + dy * 0.10);
    let shaft_end = (base.0 + dx * 0.80, base.1 + dy * 0.80);
    let mut shaft = PathBuilder::stroke(px(0.8));
    shaft.move_to(map(shaft_start.0, shaft_start.1));
    shaft.line_to(map(shaft_end.0, shaft_end.1));
    if let Ok(path) = shaft.build() {
        window.paint_path(path, rgb(0xffffff).alpha(0.28));
    }
    paint_feather_gloss(window, origin, base, tip, half_width, 0.30);

    let mut outline_builder = PathBuilder::stroke(px(1.0));
    push_feather(&mut outline_builder, origin, base, tip, half_width, 0.0, 1.0);
    if let Ok(path) = outline_builder.build() {
        window.paint_path(path, rgb(outline));
    }
}

fn build_petals_path(
    origin: gpui::Point<gpui::Pixels>,
    petals: &[TailPetal],
    t0: f32,
    t1: f32,
    width_scale: f32,
    offset: (f32, f32),
) -> Option<gpui::Path> {
    let shifted = point(origin.x + px(offset.0), origin.y + px(offset.1));
    let mut builder = PathBuilder::fill();
    for petal in petals {
        push_feather(
            &mut builder,
            shifted,
            petal.base,
            petal.tip,
            petal.half_width * width_scale,
            t0,
            t1,
        );
    }
    builder.build().ok()
}

fn paint_fluffy_tail(
    window: &mut Window,
    origin: gpui::Point<gpui::Pixels>,
    petals: &[TailPetal],
    tail_base: u32,
    tail_light: u32,
    accent: u32,
    outline: u32,
) {
    if let Some(path) = build_petals_path(origin, petals, 0.0, 1.0, 1.0, (0.9, 1.3)) {
        window.paint_path(path, rgb(0x06101c).alpha(0.27));
    }
    let mut rim = PathBuilder::stroke(px(2.2));
    for petal in petals {
        push_feather(
            &mut rim,
            origin,
            petal.base,
            petal.tip,
            petal.half_width,
            0.0,
            1.0,
        );
    }
    if let Ok(path) = rim.build() {
        window.paint_path(path, rgb(outline));
    }
    if let Some(path) = build_petals_path(origin, petals, 0.0, 1.0, 1.0, (0.0, 0.0)) {
        let mut sum_x = 0.0;
        let mut sum_y = 0.0;
        for petal in petals {
            sum_x += petal.tip.0;
            sum_y += petal.tip.1;
        }
        let count = petals.len() as f32;
        let avg_tip = (sum_x / count, sum_y / count);
        window.paint_path(
            path,
            gradient_along(tail_base, tail_light, petals[0].base, avg_tip),
        );
    }
    for petal in petals {
        let mut accent_builder = PathBuilder::fill();
        push_feather(
            &mut accent_builder,
            origin,
            petal.base,
            petal.tip,
            petal.half_width * 0.66,
            0.58,
            1.0,
        );
        if let Ok(path) = accent_builder.build() {
            window.paint_path(path, gradient_fade(accent, petal.base, petal.tip));
        }
        paint_feather_gloss(
            window,
            origin,
            petal.base,
            petal.tip,
            petal.half_width,
            0.30,
        );
    }
}

pub(crate) fn paint_tail(
    style: TailStyle,
    origin: gpui::Point<gpui::Pixels>,
    tail_base: u32,
    tail_light: u32,
    accent: u32,
    outline: u32,
    window: &mut Window,
) {
    let (petals, count) = tail_petals(style);
    let petals = &petals[..count];
    match style {
        TailStyle::FluffyCluster | TailStyle::FluffySingle | TailStyle::FluffyPair => {
            paint_fluffy_tail(
                window,
                origin,
                petals,
                tail_base,
                tail_light,
                accent,
                outline,
            );
        }
        TailStyle::LayeredSingle | TailStyle::LayeredPair => {
            for petal in petals {
                paint_feather(
                    window,
                    origin,
                    petal.base,
                    petal.tip,
                    petal.half_width,
                    tail_base,
                    tail_light,
                    accent,
                    outline,
                );
            }
        }
    }
}

pub(crate) fn eye_element(closed: bool, error: bool) -> gpui::Div {
    if error {
        div()
            .text_size(px(10.))
            .line_height(px(10.))
            .text_color(rgb(0x14202d))
            .child("×")
    } else if closed {
        div()
            .w(px(10.))
            .h(px(2.))
            .rounded(px(1.))
            .bg(rgb(0x14202d))
    } else {
        div()
            .size(px(10.))
            .rounded_full()
            .bg(rgb(0x14202d))
            .flex()
            .items_center()
            .justify_center()
            .child(div().size(px(4.)).rounded_full().bg(rgb(0xf5f9ff)))
    }
}

fn paint_crest(
    style: CrestStyle,
    origin: gpui::Point<gpui::Pixels>,
    accent_light: u32,
    accent_dark: u32,
    window: &mut Window,
) {
    // Root underlay: fills the slivers between feather stems with crest color
    // instead of letting the window background show through.
    let mut root = PathBuilder::fill();
    push_ellipse(&mut root, origin, 32.0, 9.5, 7.5, 3.5);
    if let Ok(path) = root.build() {
        window.paint_path(
            path,
            gradient_along(accent_light, accent_dark, (32.0, 6.0), (32.0, 13.0)),
        );
    }
    for feather in crest_feathers(style) {
        let mut builder = PathBuilder::fill();
        push_crest_feather(&mut builder, origin, *feather);
        if let Ok(path) = builder.build() {
            window.paint_path(
                path,
                gradient_along(
                    accent_light,
                    accent_dark,
                    (feather.cx, feather.top),
                    (feather.cx, CREST_BASE_Y),
                ),
            );
        }
    }
}

/// Fills the inner top of the head up to the white body outline. The top
/// boundary follows the inner circle closely, so there is no blue gap between
/// the crest lobes above and the cap inside the head.
pub(crate) fn paint_crest_base(
    origin: gpui::Point<gpui::Pixels>,
    accent_light: u32,
    accent_dark: u32,
    window: &mut Window,
) {
    let map = |x: f32, y: f32| point(origin.x + px(x), origin.y + px(y));
    let mut builder = PathBuilder::fill();
    builder.move_to(map(7.2, 5.44));
    builder.cubic_bezier_to(
        map(21.0, 0.2),
        map(11.01, 2.07),
        map(15.91, 0.2),
    );
    builder.cubic_bezier_to(
        map(34.8, 5.44),
        map(26.09, 0.2),
        map(30.99, 2.07),
    );
    builder.cubic_bezier_to(
        map(27.0, 12.2),
        map(35.2, 8.4),
        map(31.8, 11.4),
    );
    builder.cubic_bezier_to(
        map(15.0, 12.2),
        map(23.5, 12.8),
        map(18.5, 12.8),
    );
    builder.cubic_bezier_to(
        map(7.2, 5.44),
        map(10.2, 11.4),
        map(6.8, 8.4),
    );
    builder.close();
    if let Ok(path) = builder.build() {
        window.paint_path(path, gradient(accent_light, accent_dark, 135.0));
    }
}

pub(crate) fn crest_element(
    style: CrestStyle,
    accent_light: u32,
    accent_dark: u32,
    sway: f32,
) -> gpui::Div {
    let crest_canvas = canvas(
        move |_, _, _| {},
        move |bounds, _, window, _| {
            paint_crest(style, bounds.origin, accent_light, accent_dark, window);
        },
    );
    div()
        .absolute()
        .top(px(0.))
        .left(px(sway))
        .w(px(64.))
        .h(px(20.))
        .child(crest_canvas.size_full())
}

pub(crate) fn accessory_element(
    accessory: Accessory,
    accent: u32,
    accent_soft: u32,
    accent_dark: u32,
    gold: u32,
) -> Option<gpui::Div> {
    let root = div()
        .absolute()
        .top(px(0.))
        .left(px(0.))
        .w(px(64.))
        .h(px(64.));
    match accessory {
        Accessory::None => None,
        Accessory::Scarf => Some(
            root.child(
                div()
                    .absolute()
                    .top(px(43.))
                    .left(px(7.))
                    .w(px(10.))
                    .h(px(11.))
                    .rounded(px(3.))
                    .bg(rgb(accent_dark)),
            )
            .child(
                div()
                    .absolute()
                    .top(px(41.))
                    .left(px(11.))
                    .w(px(42.))
                    .h(px(8.))
                    .rounded(px(4.))
                    .bg(rgb(accent))
                    .child(
                        div()
                            .absolute()
                            .top(px(3.))
                            .left(px(6.))
                            .w(px(24.))
                            .h(px(2.))
                            .rounded(px(1.))
                            .bg(rgb(accent_soft)),
                    ),
            ),
        ),
        Accessory::Bow => Some(
            root.child(
                div()
                    .absolute()
                    .top(px(42.))
                    .left(px(18.))
                    .w(px(12.))
                    .h(px(9.))
                    .rounded(px(4.))
                    .bg(rgb(accent)),
            )
            .child(
                div()
                    .absolute()
                    .top(px(42.))
                    .left(px(34.))
                    .w(px(12.))
                    .h(px(9.))
                    .rounded(px(4.))
                    .bg(rgb(accent)),
            )
            .child(
                div()
                    .absolute()
                    .top(px(43.5))
                    .left(px(29.))
                    .size(px(6.))
                    .rounded_full()
                    .bg(rgb(gold)),
            ),
        ),
        Accessory::Goggles => Some(
            root.child(
                div()
                    .absolute()
                    .top(px(19.))
                    .left(px(16.))
                    .size(px(14.))
                    .rounded_full()
                    .border_2()
                    .border_color(rgb(accent)),
            )
            .child(
                div()
                    .absolute()
                    .top(px(19.))
                    .left(px(34.))
                    .size(px(14.))
                    .rounded_full()
                    .border_2()
                    .border_color(rgb(accent)),
            )
            .child(
                div()
                    .absolute()
                    .top(px(25.))
                    .left(px(28.5))
                    .w(px(7.))
                    .h(px(2.))
                    .rounded(px(1.))
                    .bg(rgb(accent)),
            ),
        ),
        Accessory::Satchel => Some(
            root.child(
                div()
                    .absolute()
                    .top(px(35.))
                    .left(px(10.))
                    .w(px(2.))
                    .h(px(11.))
                    .rounded(px(1.))
                    .bg(rgb(accent_dark)),
            )
            .child(
                div()
                    .absolute()
                    .top(px(44.))
                    .left(px(3.))
                    .w(px(15.))
                    .h(px(12.))
                    .rounded(px(4.))
                    .bg(rgb(accent))
                    .child(
                        div()
                            .absolute()
                            .top(px(0.))
                            .left(px(0.))
                            .w(px(15.))
                            .h(px(5.))
                            .rounded_t(px(4.))
                            .bg(rgb(accent_soft)),
                    )
                    .child(
                        div()
                            .absolute()
                            .top(px(4.))
                            .left(px(5.5))
                            .size(px(4.))
                            .rounded_full()
                            .bg(rgb(gold)),
                    ),
            ),
        ),
        Accessory::Blossom => Some(
            root.child(
                div()
                    .absolute()
                    .top(px(3.))
                    .left(px(9.))
                    .size(px(6.))
                    .rounded_full()
                    .bg(rgb(accent)),
            )
            .child(
                div()
                    .absolute()
                    .top(px(7.1))
                    .left(px(14.7))
                    .size(px(6.))
                    .rounded_full()
                    .bg(rgb(accent)),
            )
            .child(
                div()
                    .absolute()
                    .top(px(13.9))
                    .left(px(12.5))
                    .size(px(6.))
                    .rounded_full()
                    .bg(rgb(accent)),
            )
            .child(
                div()
                    .absolute()
                    .top(px(13.9))
                    .left(px(5.5))
                    .size(px(6.))
                    .rounded_full()
                    .bg(rgb(accent)),
            )
            .child(
                div()
                    .absolute()
                    .top(px(7.1))
                    .left(px(3.3))
                    .size(px(6.))
                    .rounded_full()
                    .bg(rgb(accent)),
            )
            .child(
                div()
                    .absolute()
                    .top(px(9.))
                    .left(px(9.))
                    .size(px(6.))
                    .rounded_full()
                    .bg(rgb(gold)),
            ),
        ),
    }
}
