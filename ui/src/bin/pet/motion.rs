use gpui::{linear_color_stop, linear_gradient, point, px, rgb, BoxShadow, PathBuilder};

use super::state::{CrestStyle, TailStyle, VisualState};

pub(crate) fn gradient(from: u32, to: u32, angle: f32) -> gpui::Background {
    linear_gradient(
        angle,
        linear_color_stop(rgb(from), 0.0),
        linear_color_stop(rgb(to), 1.0),
    )
}

fn feather_gradient_angle(base: (f32, f32), tip: (f32, f32)) -> f32 {
    let dx = tip.0 - base.0;
    let dy = tip.1 - base.1;
    dx.atan2(-dy).to_degrees().rem_euclid(360.0)
}

pub(crate) fn gradient_along(from: u32, to: u32, base: (f32, f32), tip: (f32, f32)) -> gpui::Background {
    gradient(from, to, feather_gradient_angle(base, tip))
}

pub(crate) fn gradient_fade(color: u32, base: (f32, f32), tip: (f32, f32)) -> gpui::Background {
    linear_gradient(
        feather_gradient_angle(base, tip),
        linear_color_stop(rgb(color).alpha(0.0), 0.0),
        linear_color_stop(rgb(color), 1.0),
    )
}

pub(crate) fn depth_shadow(dy: f32, blur: f32, alpha: f32) -> Vec<BoxShadow> {
    vec![
        BoxShadow::new(px(0.), px(dy), rgb(0x06101c).alpha(alpha).into())
            .blur_radius(px(blur)),
    ]
}

pub(crate) fn push_feather(
    builder: &mut PathBuilder,
    origin: gpui::Point<gpui::Pixels>,
    base: (f32, f32),
    tip: (f32, f32),
    half_width: f32,
    t0: f32,
    t1: f32,
) {
    let (dx, dy) = (tip.0 - base.0, tip.1 - base.1);
    let total_len = (dx * dx + dy * dy).sqrt().max(0.001);
    let (ux, uy) = (dx / total_len, dy / total_len);
    let (nx, ny) = (-uy, ux);
    let bx = base.0 + dx * t0;
    let by = base.1 + dy * t0;
    let tx = base.0 + dx * t1;
    let ty = base.1 + dy * t1;
    let len = total_len * (t1 - t0);
    let w = half_width;
    let base_factor = if t0 > 0.005 { 0.0 } else { 0.34 };
    let cap_len = (w * 0.95).min(len * 0.45);
    let cap_w = w * 0.86;
    let bulge = 1.05;
    let k = 0.5523;
    let map = |x: f32, y: f32| point(origin.x + px(x), origin.y + px(y));

    let start_top = (bx - nx * w * base_factor, by - ny * w * base_factor);
    let start_bottom = (bx + nx * w * base_factor, by + ny * w * base_factor);
    let pre_top = (
        tx - ux * cap_len - nx * cap_w,
        ty - uy * cap_len - ny * cap_w,
    );
    let pre_bottom = (
        tx - ux * cap_len + nx * cap_w,
        ty - uy * cap_len + ny * cap_w,
    );
    let top_c1 = (
        bx + ux * len * 0.28 - nx * w * bulge,
        by + uy * len * 0.28 - ny * w * bulge,
    );
    let top_c2 = (
        pre_top.0 - ux * (len - cap_len) * 0.34,
        pre_top.1 - uy * (len - cap_len) * 0.34,
    );
    let cap_top_c1 = (pre_top.0 + ux * cap_len * k, pre_top.1 + uy * cap_len * k);
    let cap_top_c2 = (tx - nx * cap_w * k, ty - ny * cap_w * k);
    let cap_bottom_c1 = (tx + nx * cap_w * k, ty + ny * cap_w * k);
    let cap_bottom_c2 = (
        pre_bottom.0 + ux * cap_len * k,
        pre_bottom.1 + uy * cap_len * k,
    );
    let bottom_c1 = (
        pre_bottom.0 - ux * (len - cap_len) * 0.34,
        pre_bottom.1 - uy * (len - cap_len) * 0.34,
    );
    let bottom_c2 = (
        bx + ux * len * 0.28 + nx * w * bulge,
        by + uy * len * 0.28 + ny * w * bulge,
    );

    builder.move_to(map(start_top.0, start_top.1));
    builder.cubic_bezier_to(map(pre_top.0, pre_top.1), map(top_c1.0, top_c1.1), map(top_c2.0, top_c2.1));
    builder.cubic_bezier_to(map(tx, ty), map(cap_top_c1.0, cap_top_c1.1), map(cap_top_c2.0, cap_top_c2.1));
    builder.cubic_bezier_to(map(pre_bottom.0, pre_bottom.1), map(cap_bottom_c1.0, cap_bottom_c1.1), map(cap_bottom_c2.0, cap_bottom_c2.1));
    builder.cubic_bezier_to(map(start_bottom.0, start_bottom.1), map(bottom_c1.0, bottom_c1.1), map(bottom_c2.0, bottom_c2.1));
    builder.close();
}

#[derive(Clone, Copy)]
pub(crate) struct TailPetal {
    pub(crate) base: (f32, f32),
    pub(crate) tip: (f32, f32),
    pub(crate) half_width: f32,
}

pub(crate) const EMPTY_PETAL: TailPetal = TailPetal {
    base: (0.0, 0.0),
    tip: (0.0, 0.0),
    half_width: 0.0,
};

fn tail_petal(base: (f32, f32), angle_deg: f32, length: f32, half_width: f32) -> TailPetal {
    let angle = angle_deg.to_radians();
    TailPetal {
        base,
        tip: (
            base.0 + length * angle.cos(),
            base.1 + length * angle.sin(),
        ),
        half_width,
    }
}

pub(crate) fn tail_petals(style: TailStyle) -> ([TailPetal; 3], usize) {
    let base = (46.8, 42.4);
    match style {
        TailStyle::FluffyCluster => (
            [
                tail_petal(base, -22.8, 14.4, 4.9),
                tail_petal(base, 2.8, 17.3, 5.3),
                tail_petal(base, 30.9, 13.5, 4.9),
            ],
            3,
        ),
        TailStyle::FluffySingle => (
            [
                tail_petal(base, 18.0, 15.5, 5.4),
                EMPTY_PETAL,
                EMPTY_PETAL,
            ],
            1,
        ),
        TailStyle::FluffyPair => (
            [
                tail_petal(base, 0.0, 15.5, 5.0),
                tail_petal(base, 30.0, 13.4, 4.9),
                EMPTY_PETAL,
            ],
            2,
        ),
        TailStyle::LayeredSingle => (
            [
                tail_petal(base, 10.3, 20.4, 4.5),
                EMPTY_PETAL,
                EMPTY_PETAL,
            ],
            1,
        ),
        TailStyle::LayeredPair => (
            [
                tail_petal(base, 24.1, 17.1, 4.0),
                tail_petal(base, -3.7, 20.0, 4.1),
                EMPTY_PETAL,
            ],
            2,
        ),
    }
}

/// Returns `(bob_y, shake_x, crest_sway, ring_opacity)` for the current
/// state/frame. Keeping this pure makes it easy to tune the mascot animations.
pub(crate) fn motion_profile(state: VisualState, frame: u64) -> (f32, f32, f32, f32) {
    let f = frame as usize;
    let bob = match state {
        VisualState::Idle => [0.0, -1.0, 0.0, 1.0][(f / 4) % 4],
        VisualState::Waking => [0.0, -2.0, 0.0, 2.0][f % 4],
        VisualState::Running => [0.0, -2.0, -4.0, -2.0, 0.0, 1.0, 2.0, 1.0][f % 8],
        VisualState::Approval => [0.0, -3.0, 0.0, 0.0][f % 4],
        VisualState::Done => [0.0, -4.0, -6.0, -4.0, -1.0, 0.0][f % 6],
        VisualState::Error => 0.0,
        VisualState::Cancelled => [1.0, 2.0, 2.0, 1.0][f % 4],
        VisualState::Offline => [0.0, 1.0, 0.0, 1.0][(f / 5) % 4],
    };
    let shake = match state {
        VisualState::Error => [-3.0, 3.0, -2.0, 2.0, 0.0, 0.0][f % 6],
        _ => 0.0,
    };
    let sway = match state {
        VisualState::Idle => [0.0, 1.0, 0.0, -1.0][(f / 4) % 4],
        VisualState::Waking | VisualState::Running => [0.0, 2.0, 0.0, -2.0][f % 4],
        VisualState::Approval => [0.0, 1.5, 0.0, -1.5][f % 4],
        VisualState::Error => [3.0, -3.0, 3.0, -3.0][f % 4],
        VisualState::Done => [0.0, 1.5, 0.0, -1.5][f % 4],
        VisualState::Cancelled | VisualState::Offline => 0.0,
    };
    let ring = match state {
        VisualState::Waking | VisualState::Running => [0.25, 0.5, 0.9, 0.5][f % 4],
        VisualState::Approval => [0.55, 1.0][f % 2],
        VisualState::Error => 0.9,
        VisualState::Idle => [0.2, 0.32, 0.28, 0.22][(f / 4) % 4],
        VisualState::Done => [0.55, 0.85, 0.6][f % 3],
        VisualState::Cancelled => 0.3,
        VisualState::Offline => [0.2, 0.3][(f / 5) % 2],
    };
    (bob, shake, sway, ring)
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct LimbMotion {
    pub(crate) wing_left_dy: f32,
    pub(crate) wing_right_dy: f32,
    pub(crate) tail_dx: f32,
    pub(crate) tail_dy: f32,
    pub(crate) foot_left_dy: f32,
    pub(crate) foot_right_dy: f32,
}

pub(crate) fn limb_motion(state: VisualState, frame: u64) -> LimbMotion {
    let f = frame as usize;
    match state {
        VisualState::Idle => {
            let cycle = (f / 4) % 12;
            LimbMotion {
                wing_left_dy: if cycle == 0 { -2.0 } else { 0.0 },
                wing_right_dy: if cycle == 6 { -2.0 } else { 0.0 },
                tail_dx: if (f / 6) % 2 == 0 { 0.0 } else { 1.0 },
                tail_dy: 0.0,
                foot_left_dy: 0.0,
                foot_right_dy: 0.0,
            }
        }
        VisualState::Waking => {
            let flap = [0.0, -3.0, 0.0, 2.0][f % 4];
            LimbMotion {
                wing_left_dy: flap,
                wing_right_dy: flap,
                tail_dx: [0.0, 1.0, 0.0, -1.0][f % 4],
                tail_dy: 0.0,
                foot_left_dy: if f % 2 == 0 { -1.0 } else { 0.0 },
                foot_right_dy: if f % 2 == 0 { 0.0 } else { -1.0 },
            }
        }
        VisualState::Running => LimbMotion {
            wing_left_dy: [0.0, -4.0, 0.0, 3.0][f % 4],
            wing_right_dy: [3.0, 0.0, -4.0, 0.0][f % 4],
            tail_dx: [0.0, 2.0, 0.0, -2.0][f % 4],
            tail_dy: [0.0, -1.0, 0.0, 1.0][f % 4],
            foot_left_dy: if f % 2 == 0 { -1.5 } else { 0.5 },
            foot_right_dy: if f % 2 == 0 { 0.5 } else { -1.5 },
        },
        VisualState::Approval => LimbMotion {
            wing_left_dy: 1.0,
            wing_right_dy: -6.0,
            tail_dx: [0.0, 1.5, 0.0, -1.5][(f / 2) % 4],
            tail_dy: 0.0,
            foot_left_dy: 0.0,
            foot_right_dy: 0.0,
        },
        VisualState::Done => {
            let wing = [0.0, -4.0, -5.0, -4.0, -1.0, 0.0][f % 6];
            LimbMotion {
                wing_left_dy: wing,
                wing_right_dy: wing,
                tail_dx: [-1.0, -3.0, -2.0, 0.0, 1.0, 0.0][f % 6],
                tail_dy: [0.0, -1.0, -1.0, 0.0, 0.0, 0.0][f % 6],
                foot_left_dy: -1.0,
                foot_right_dy: -0.5,
            }
        }
        VisualState::Error => LimbMotion {
            wing_left_dy: 2.0,
            wing_right_dy: 2.0,
            tail_dx: [0.0, 1.0, 0.0, -1.0, 0.0, 0.0][f % 6],
            tail_dy: 1.0,
            foot_left_dy: 0.0,
            foot_right_dy: 0.0,
        },
        VisualState::Cancelled | VisualState::Offline => LimbMotion {
            wing_left_dy: 3.0,
            wing_right_dy: 3.0,
            tail_dx: 0.0,
            tail_dy: 2.0,
            foot_left_dy: 0.0,
            foot_right_dy: 0.0,
        },
    }
}

#[derive(Clone, Copy)]
pub(crate) struct CrestFeather {
    pub(crate) cx: f32,
    pub(crate) top: f32,
    pub(crate) half_top: f32,
    pub(crate) half_base: f32,
}

pub(crate) const CREST_BASE_Y: f32 = 13.0;

pub(crate) fn crest_feathers(style: CrestStyle) -> &'static [CrestFeather] {
    const FLAME: &[CrestFeather] = &[
        CrestFeather { cx: 24.8, top: 3.6, half_top: 3.6, half_base: 0.9 },
        CrestFeather { cx: 32.0, top: 0.6, half_top: 4.0, half_base: 1.0 },
        CrestFeather { cx: 39.2, top: 3.6, half_top: 3.6, half_base: 0.9 },
    ];
    const TWIN: &[CrestFeather] = &[
        CrestFeather { cx: 24.0, top: 1.2, half_top: 4.0, half_base: 0.9 },
        CrestFeather { cx: 32.0, top: 4.4, half_top: 3.3, half_base: 0.8 },
        CrestFeather { cx: 40.0, top: 1.2, half_top: 4.0, half_base: 0.9 },
    ];
    const SWEPT: &[CrestFeather] = &[
        CrestFeather { cx: 27.5, top: 5.5, half_top: 3.2, half_base: 0.8 },
        CrestFeather { cx: 33.5, top: 3.0, half_top: 3.4, half_base: 0.9 },
        CrestFeather { cx: 39.5, top: 0.6, half_top: 3.6, half_base: 0.9 },
    ];
    const CROWN: &[CrestFeather] = &[
        CrestFeather { cx: 26.2, top: 4.0, half_top: 4.0, half_base: 0.9 },
        CrestFeather { cx: 32.0, top: 0.8, half_top: 4.2, half_base: 1.0 },
        CrestFeather { cx: 38.8, top: 3.6, half_top: 3.8, half_base: 0.9 },
    ];
    match style {
        CrestStyle::Flame => FLAME,
        CrestStyle::Twin => TWIN,
        CrestStyle::Swept => SWEPT,
        CrestStyle::Crown => CROWN,
    }
}

pub(crate) fn push_ellipse(
    builder: &mut PathBuilder,
    origin: gpui::Point<gpui::Pixels>,
    cx: f32,
    cy: f32,
    rx: f32,
    ry: f32,
) {
    let k = 0.552_284_8;
    let map = |x: f32, y: f32| point(origin.x + px(x), origin.y + px(y));
    builder.move_to(map(cx + rx, cy));
    builder.cubic_bezier_to(
        map(cx, cy + ry),
        map(cx + rx, cy + ry * k),
        map(cx + rx * k, cy + ry),
    );
    builder.cubic_bezier_to(
        map(cx - rx, cy),
        map(cx - rx * k, cy + ry),
        map(cx - rx, cy + ry * k),
    );
    builder.cubic_bezier_to(
        map(cx, cy - ry),
        map(cx - rx, cy - ry * k),
        map(cx - rx * k, cy - ry),
    );
    builder.cubic_bezier_to(
        map(cx + rx, cy),
        map(cx + rx * k, cy - ry),
        map(cx + rx, cy - ry * k),
    );
    builder.close();
}

/// Narrow rounded stem at the root, flaring into a broad rounded plume on top.
pub(crate) fn push_crest_feather(
    builder: &mut PathBuilder,
    origin: gpui::Point<gpui::Pixels>,
    feather: CrestFeather,
) {
    let map = |x: f32, y: f32| point(origin.x + px(x), origin.y + px(y));
    let base = CREST_BASE_Y;
    let shoulder = feather.top + feather.half_top;
    let stem = (base - shoulder).max(1.0);
    let top_ctrl_y = feather.top - feather.half_top / 3.0;

    builder.move_to(map(feather.cx - feather.half_base, base));
    builder.cubic_bezier_to(
        map(feather.cx - feather.half_top, shoulder),
        map(feather.cx - feather.half_base, shoulder + stem * 0.55),
        map(feather.cx - feather.half_top * 0.92, shoulder + stem * 0.25),
    );
    builder.cubic_bezier_to(
        map(feather.cx + feather.half_top, shoulder),
        map(feather.cx - feather.half_top, top_ctrl_y),
        map(feather.cx + feather.half_top, top_ctrl_y),
    );
    builder.cubic_bezier_to(
        map(feather.cx + feather.half_base, base),
        map(feather.cx + feather.half_top * 0.92, shoulder + stem * 0.25),
        map(feather.cx + feather.half_base, shoulder + stem * 0.55),
    );
    builder.cubic_bezier_to(
        map(feather.cx - feather.half_base, base),
        map(feather.cx + feather.half_base, base + feather.half_base * 1.2),
        map(feather.cx - feather.half_base, base + feather.half_base * 1.2),
    );
    builder.close();
}
