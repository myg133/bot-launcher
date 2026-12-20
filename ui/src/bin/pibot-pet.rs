//! Desktop pet companion for Pi Launcher.
//!
//! One process hosts the persistent default-bot pet window (`pi`) plus a
//! dynamic pet window for each custom bot woken by the default bot. State is
//! polled from platformd's `GET /api/pet/state`.

#[allow(dead_code)]
#[path = "../http.rs"]
mod http;

use gpui::{
    canvas, div, linear_color_stop, linear_gradient, point, prelude::*, px, rgb, size, App,
    AsyncApp, Bounds, BoxShadow, Context, CursorStyle, MouseButton, MouseDownEvent,
    MouseMoveEvent, MouseUpEvent, PathBuilder, Render, SharedString, Window,
    WindowBackgroundAppearance, WindowBounds, WindowDecorations, WindowHandle, WindowOptions,
};
use gpui_platform::application;
use serde_json::Value;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::process::{Command, Stdio};
use std::sync::mpsc::{self, Sender};
use std::thread;
use std::time::{Duration, Instant};

const DEFAULT_BOT_ID: &str = "pi";
const DEFAULT_BOT_NAME: &str = "Pi";
const DEFAULT_BOT_COLOR: &str = "blue";
const DEFAULT_URL: &str = "http://127.0.0.1:9300";
const POLL_INTERVAL_MS: u64 = 800;
const UI_TICK_MS: u64 = 100;
const ANIMATION_TICK_MS: u64 = 80;
const PET_WINDOW_W: f32 = 140.0;
const PET_WINDOW_H: f32 = 132.0;
const PET_MARGIN: f32 = 22.0;
const PET_GAP: f32 = 10.0;
const DONE_LINGER_SECS: u64 = 4;
const CANCELLED_LINGER_SECS: u64 = 2;
const ACTIVE_DISAPPEAR_GRACE_SECS: u64 = 2;
const FONT_UI: &str = "WenQuanYi Zen Hei";

#[derive(Clone, Debug, PartialEq, Default)]
struct PetInfo {
    bot_id: String,
    name: String,
    color: String,
    state: String,
    title: Option<String>,
    session_id: Option<String>,
    run_id: Option<String>,
    task_id: Option<String>,
    source: Option<String>,
    woken_by: Option<String>,
    pending_approvals: i64,
    active_runs: i64,
    updated_at: Option<String>,
}

impl PetInfo {
    fn default_bot() -> Self {
        Self {
            bot_id: DEFAULT_BOT_ID.into(),
            name: DEFAULT_BOT_NAME.into(),
            color: DEFAULT_BOT_COLOR.into(),
            state: "waking".into(),
            ..Default::default()
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq)]
struct PetSnapshot {
    online: bool,
    default_bot: Option<PetInfo>,
    custom_bots: Vec<PetInfo>,
}

impl PetSnapshot {
    fn offline() -> Self {
        Self::default()
    }

    fn from_value(value: Value) -> Self {
        let default_bot = value
            .get("defaultBot")
            .and_then(parse_pet_info);
        let custom_bots = value
            .get("customBots")
            .and_then(Value::as_array)
            .map(|items| items.iter().filter_map(parse_pet_info).collect())
            .unwrap_or_default();
        Self {
            online: true,
            default_bot,
            custom_bots,
        }
    }
}

fn string_field(value: &Value, key: &str) -> String {
    value
        .get(key)
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string()
}

fn optional_string(value: &Value, key: &str) -> Option<String> {
    value
        .get(key)
        .and_then(Value::as_str)
        .map(str::to_string)
        .filter(|text| !text.is_empty())
}

fn parse_pet_info(value: &Value) -> Option<PetInfo> {
    let bot_id = string_field(value, "botId");
    if bot_id.is_empty() {
        return None;
    }
    Some(PetInfo {
        bot_id,
        name: string_field(value, "name"),
        color: string_field(value, "color"),
        state: string_field(value, "state"),
        title: optional_string(value, "title"),
        session_id: optional_string(value, "sessionId"),
        run_id: optional_string(value, "runId"),
        task_id: optional_string(value, "taskId"),
        source: optional_string(value, "source"),
        woken_by: optional_string(value, "wokenBy"),
        pending_approvals: value
            .get("pendingApprovals")
            .and_then(Value::as_i64)
            .unwrap_or(0),
        active_runs: value.get("activeRuns").and_then(Value::as_i64).unwrap_or(0),
        updated_at: optional_string(value, "updatedAt"),
    })
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum VisualState {
    Idle,
    Waking,
    Running,
    Approval,
    Done,
    Error,
    Cancelled,
    Offline,
}

impl VisualState {
    fn from_raw(raw: &str) -> Self {
        match raw {
            "thinking" | "running" => Self::Running,
            "waking" | "connecting" => Self::Waking,
            "waiting_approval" => Self::Approval,
            "done" => Self::Done,
            "error" => Self::Error,
            "cancelled" => Self::Cancelled,
            "offline" => Self::Offline,
            _ => Self::Idle,
        }
    }

    fn is_active(self) -> bool {
        matches!(self, Self::Waking | Self::Running | Self::Approval)
    }

    fn label(self) -> &'static str {
        match self {
            Self::Idle => "空闲",
            Self::Waking => "准备中",
            Self::Running => "工作中",
            Self::Approval => "待审批",
            Self::Done => "完成",
            Self::Error => "出错",
            Self::Cancelled => "已取消",
            Self::Offline => "离线",
        }
    }
}

fn bot_color(raw: &str) -> u32 {
    let normalized = raw.trim().to_ascii_lowercase();
    if let Some(hex) = normalized.strip_prefix('#') {
        if hex.len() == 6 {
            if let Ok(value) = u32::from_str_radix(hex, 16) {
                return value;
            }
        }
    }
    match normalized.as_str() {
        "blue" => 0x4c8dff,
        "indigo" => 0x6366f1,
        "green" => 0x4cc38a,
        "emerald" => 0x34d399,
        "lime" => 0x84cc16,
        "teal" => 0x2dd4bf,
        "sky" => 0x7dd3fc,
        "cyan" => 0x38bdf8,
        "orange" => 0xf6a14c,
        "amber" => 0xf59e0b,
        "yellow" => 0xf6d365,
        "brown" => 0xb98762,
        "red" => 0xef6b6b,
        "pink" => 0xf472b6,
        "purple" | "violet" => 0xa78bfa,
        "gray" | "grey" | "slate" => 0x8a96a8,
        _ => 0x5b8ff9,
    }
}

const CREST_RED: u32 = 0xe8584a;
const ACCENT_PALETTE: [u32; 8] = [
    0xe8584a, 0xf2c14e, 0x55c98a, 0x4cc9e0, 0x5b8cff, 0xa77bfa, 0xf27aae, 0xf59a45,
];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum CrestStyle {
    Flame,
    Twin,
    Swept,
    Crown,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Accessory {
    None,
    Scarf,
    Bow,
    Goggles,
    Satchel,
    Blossom,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum TailStyle {
    FluffyCluster,
    FluffySingle,
    FluffyPair,
    LayeredSingle,
    LayeredPair,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct BotIdentity {
    body: u32,
    accent: u32,
    crest: CrestStyle,
    accessory: Accessory,
    tail: TailStyle,
}

fn identity_hash(bot_id: &str) -> u64 {
    let mut hash = 0xcbf29ce484222325u64;
    for byte in bot_id.as_bytes() {
        hash ^= u64::from(*byte);
        hash = hash.wrapping_mul(0x100000001b3);
    }
    hash ^= hash >> 30;
    hash = hash.wrapping_mul(0xbf58476d1ce4e5b9);
    hash ^= hash >> 27;
    hash = hash.wrapping_mul(0x94d049bb133111eb);
    hash ^ (hash >> 31)
}

fn rgb_channels(color: u32) -> (f32, f32, f32) {
    (
        ((color >> 16) & 0xff) as f32,
        ((color >> 8) & 0xff) as f32,
        (color & 0xff) as f32,
    )
}

fn mix_color(from: u32, to: u32, amount: f32) -> u32 {
    let amount = amount.clamp(0.0, 1.0);
    let (fr, fg, fb) = rgb_channels(from);
    let (tr, tg, tb) = rgb_channels(to);
    let blend = |a: f32, b: f32| ((a + (b - a) * amount).round() as u32).min(255);
    (blend(fr, tr) << 16) | (blend(fg, tg) << 8) | blend(fb, tb)
}

fn color_distance_sq(left: u32, right: u32) -> f32 {
    let (lr, lg, lb) = rgb_channels(left);
    let (rr, rg, rb) = rgb_channels(right);
    let dr = lr - rr;
    let dg = lg - rg;
    let db = lb - rb;
    dr * dr + dg * dg + db * db
}

fn color_luminance(color: u32) -> f32 {
    let (r, g, b) = rgb_channels(color);
    (0.2126 * r + 0.7152 * g + 0.0722 * b) / 255.0
}

fn gradient(from: u32, to: u32, angle: f32) -> gpui::Background {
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

fn gradient_along(from: u32, to: u32, base: (f32, f32), tip: (f32, f32)) -> gpui::Background {
    gradient(from, to, feather_gradient_angle(base, tip))
}

fn gradient_fade(color: u32, base: (f32, f32), tip: (f32, f32)) -> gpui::Background {
    linear_gradient(
        feather_gradient_angle(base, tip),
        linear_color_stop(rgb(color).alpha(0.0), 0.0),
        linear_color_stop(rgb(color), 1.0),
    )
}

fn depth_shadow(dy: f32, blur: f32, alpha: f32) -> Vec<BoxShadow> {
    vec![
        BoxShadow::new(px(0.), px(dy), rgb(0x06101c).alpha(alpha).into())
            .blur_radius(px(blur)),
    ]
}

fn push_feather(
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

#[derive(Clone, Copy)]
struct TailPetal {
    base: (f32, f32),
    tip: (f32, f32),
    half_width: f32,
}

const EMPTY_PETAL: TailPetal = TailPetal {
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

fn tail_petals(style: TailStyle) -> ([TailPetal; 3], usize) {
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

fn paint_tail(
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

impl BotIdentity {
    fn for_bot(bot_id: &str, raw_color: &str, is_default: bool) -> Self {
        let body = bot_color(raw_color);
        if is_default || bot_id == DEFAULT_BOT_ID {
            return Self {
                body,
                accent: CREST_RED,
                crest: CrestStyle::Flame,
                accessory: Accessory::None,
                tail: TailStyle::FluffyCluster,
            };
        }
        let hash = identity_hash(bot_id);
        let crest = match (hash >> 8) % 4 {
            0 => CrestStyle::Flame,
            1 => CrestStyle::Twin,
            2 => CrestStyle::Swept,
            _ => CrestStyle::Crown,
        };
        let accessory = match (hash >> 16) % 5 {
            0 => Accessory::Scarf,
            1 => Accessory::Bow,
            2 => Accessory::Goggles,
            3 => Accessory::Satchel,
            _ => Accessory::Blossom,
        };
        let tail = match (hash >> 32) % 4 {
            0 => TailStyle::FluffySingle,
            1 => TailStyle::FluffyPair,
            2 => TailStyle::LayeredSingle,
            _ => TailStyle::LayeredPair,
        };
        let start = ((hash >> 24) % ACCENT_PALETTE.len() as u64) as usize;
        let accent = (0..ACCENT_PALETTE.len())
            .map(|offset| ACCENT_PALETTE[(start + offset) % ACCENT_PALETTE.len()])
            .find(|candidate| color_distance_sq(*candidate, body) >= 150.0 * 150.0)
            .unwrap_or(ACCENT_PALETTE[start]);
        Self {
            body,
            accent,
            crest,
            accessory,
            tail,
        }
    }
}

fn state_accent(state: VisualState) -> u32 {
    match state {
        VisualState::Approval => 0xf6b24c,
        VisualState::Error => 0xef6b6b,
        VisualState::Done => 0x6ccf8e,
        VisualState::Offline => 0x8a96a8,
        VisualState::Cancelled => 0x8a96a8,
        VisualState::Idle => 0x5c6c80,
        VisualState::Waking | VisualState::Running => 0x6ea8fe,
    }
}

fn display_title(info: &PetInfo, max_chars: usize) -> Option<String> {
    let raw = info.title.as_deref()?.trim();
    if raw.is_empty() {
        return None;
    }
    let plain: String = raw
        .chars()
        .map(|ch| match ch {
            '\n' | '\r' => ' ',
            other => other,
        })
        .collect();
    Some(short_label(&plain, max_chars))
}

fn action_message(info: &PetInfo, is_default: bool) -> String {
    let visual = VisualState::from_raw(&info.state);
    let source = info.source.as_deref().unwrap_or("");
    let title = display_title(info, 10);
    match visual {
        VisualState::Idle => {
            if is_default {
                "待命中".to_string()
            } else {
                VisualState::Idle.label().to_string()
            }
        }
        VisualState::Waking => match source {
            "ask_bot" => "收到消息，准备回复…".to_string(),
            "task" => "收到新任务，准备中…".to_string(),
            "group_plan" => "收到协作任务，准备中…".to_string(),
            _ => "准备中…".to_string(),
        },
        VisualState::Running => {
            if is_default {
                "正在思考…".to_string()
            } else if source == "ask_bot" {
                "正在回复 pi 的消息…".to_string()
            } else if let Some(title) = title {
                format!("正在处理：{title}")
            } else {
                "正在执行任务…".to_string()
            }
        }
        VisualState::Approval => {
            if let Some(title) = title {
                format!("等待批准：{title}")
            } else if is_default {
                "需要你批准一下".to_string()
            } else {
                "需要你批准后才能继续".to_string()
            }
        }
        VisualState::Done => {
            if is_default {
                "完成啦 ✓".to_string()
            } else if source == "ask_bot" {
                "已回复 pi".to_string()
            } else if let Some(title) = title {
                format!("完成：{title}")
            } else {
                "任务完成啦".to_string()
            }
        }
        VisualState::Error => {
            if is_default {
                "出错了，点击查看".to_string()
            } else {
                "任务出错，点击查看".to_string()
            }
        }
        VisualState::Cancelled => {
            if is_default {
                VisualState::Cancelled.label().to_string()
            } else {
                "任务已取消".to_string()
            }
        }
        VisualState::Offline => "暂时联系不上平台".to_string(),
    }
}

/// Returns `(bob_y, shake_x, crest_sway, ring_opacity)` for the current
/// state/frame. Keeping this pure makes it easy to tune the mascot animations.
fn motion_profile(state: VisualState, frame: u64) -> (f32, f32, f32, f32) {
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
struct LimbMotion {
    wing_left_dy: f32,
    wing_right_dy: f32,
    tail_dx: f32,
    tail_dy: f32,
    foot_left_dy: f32,
    foot_right_dy: f32,
}

fn limb_motion(state: VisualState, frame: u64) -> LimbMotion {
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

fn eye_element(closed: bool, error: bool) -> gpui::Div {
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

#[derive(Clone, Copy)]
struct CrestFeather {
    cx: f32,
    top: f32,
    half_top: f32,
    half_base: f32,
}

const CREST_BASE_Y: f32 = 13.0;

fn crest_feathers(style: CrestStyle) -> &'static [CrestFeather] {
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

fn push_ellipse(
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
fn push_crest_feather(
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
fn paint_crest_base(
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

fn crest_element(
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

fn accessory_element(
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

fn badge_content(state: VisualState, frame: u64) -> Option<(String, u32, u32)> {
    match state {
        VisualState::Idle => None,
        VisualState::Waking | VisualState::Running => {
            let dots = match frame % 4 {
                0 => "·",
                1 => "··",
                2 => "···",
                _ => "··",
            };
            Some((dots.to_string(), 0x24364d, 0xbcd7ff))
        }
        VisualState::Approval => Some(("!".into(), 0x5a3a12, 0xffd99a)),
        VisualState::Done => Some(("✓".into(), 0x173d2a, 0x9ae3b5)),
        VisualState::Error => Some(("×".into(), 0x4d1e24, 0xffb2b2)),
        VisualState::Cancelled => Some(("-".into(), 0x2b3442, 0xc2cbd8)),
        VisualState::Offline => Some(("!".into(), 0x2b3442, 0xc2cbd8)),
    }
}

fn short_label(text: &str, max_chars: usize) -> String {
    let trimmed = text.trim();
    let mut out = String::new();
    for (index, ch) in trimmed.chars().enumerate() {
        if index >= max_chars {
            out.push('…');
            break;
        }
        out.push(ch);
    }
    if out.is_empty() {
        "Bot".to_string()
    } else {
        out
    }
}

fn error_signature(info: &PetInfo) -> String {
    format!(
        "{}|{}|{}|{}",
        info.updated_at.as_deref().unwrap_or(""),
        info.run_id.as_deref().unwrap_or(""),
        info.session_id.as_deref().unwrap_or(""),
        info.task_id.as_deref().unwrap_or("")
    )
}

enum PetEvent {
    Snapshot(PetSnapshot),
    Dismiss(String),
}

struct TrackedPet {
    info: PetInfo,
    hide_at: Option<Instant>,
    window: Option<WindowHandle<PetView>>,
}

struct PetView {
    info: PetInfo,
    is_default: bool,
    events: Sender<PetEvent>,
    frame: u64,
    press_origin: Option<gpui::Point<gpui::Pixels>>,
    drag_handled: bool,
}

impl PetView {
    fn new(
        info: PetInfo,
        is_default: bool,
        events: Sender<PetEvent>,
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
            frame: 0,
            press_origin: None,
            drag_handled: false,
        }
    }

    fn start_click_or_drag(
        &mut self,
        event: &MouseDownEvent,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) {
        if event.button == MouseButton::Left {
            self.press_origin = Some(event.position);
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
            self.drag_handled = true;
            window.start_window_move();
        }
    }

    fn finish_click_or_drag(
        &mut self,
        event: &MouseUpEvent,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let clicked = self.press_origin.take().is_some() && !self.drag_handled;
        self.drag_handled = false;
        if !clicked || event.button != MouseButton::Left {
            return;
        }
        toggle_launcher();
        if !self.is_default
            && VisualState::from_raw(&self.info.state) == VisualState::Error
        {
            let _ = self.events.send(PetEvent::Dismiss(self.info.bot_id.clone()));
        }
        cx.notify();
    }
}

impl Render for PetView {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let visual = VisualState::from_raw(&self.info.state);
        let identity = BotIdentity::for_bot(&self.info.bot_id, &self.info.color, self.is_default);
        let (bob, shake, sway, _ring_opacity) = motion_profile(visual, self.frame);
        let limbs = limb_motion(visual, self.frame);
        let status_accent = state_accent(visual);
        let bubble_text = short_label(&action_message(&self.info, self.is_default), 24);
        let name = short_label(
            if self.info.name.trim().is_empty() {
                &self.info.bot_id
            } else {
                &self.info.name
            },
            10,
        );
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

        let bubble = div()
            .w_full()
            .h(px(40.))
            .flex()
            .flex_col()
            .items_center()
            .justify_end()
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

        div()
            .id("pet-surface")
            .size_full()
            .flex()
            .flex_col()
            .items_center()
            .justify_center()
            .gap(px(1.))
            .font_family(FONT_UI)
            .cursor(CursorStyle::PointingHand)
            .on_mouse_down(MouseButton::Left, cx.listener(Self::start_click_or_drag))
            .on_mouse_move(cx.listener(Self::move_click_or_drag))
            .on_mouse_up(MouseButton::Left, cx.listener(Self::finish_click_or_drag))
            .child(bubble)
            .child(avatar_slot)
            .child(
                div()
                    .px(px(6.))
                    .py(px(1.))
                    .rounded(px(6.))
                    .bg(rgb(0x10161f))
                    .border_1()
                    .border_color(rgb(0x2a3645))
                    .max_w(px(112.))
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(px(4.))
                    .child(
                        div()
                            .size(px(5.))
                            .rounded_full()
                            .bg(rgb(accent)),
                    )
                    .child(
                        div()
                            .max_w(px(86.))
                            .truncate()
                            .text_size(px(9.5))
                            .line_height(px(12.))
                            .text_color(rgb(0xdbe4ef))
                            .child(SharedString::from(name)),
                    ),
            )
    }
}

fn toggle_launcher() {
    let script = std::env::var("PIBOT_TOGGLE_SCRIPT").unwrap_or_else(|_| {
        format!(
            "{}/../scripts/pibot-toggle.sh",
            env!("CARGO_MANIFEST_DIR")
        )
    });
    let _ = Command::new(script)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn();
}

fn spawn_poller(events: Sender<PetEvent>) {
    let base = std::env::var("PIBOT_URL").unwrap_or_else(|_| DEFAULT_URL.to_string());
    let _ = thread::Builder::new()
        .name("pibot-pet-http".into())
        .spawn(move || loop {
            let snapshot = match http::request(&base, "GET", "/api/pet/state", None) {
                Ok(value) => PetSnapshot::from_value(value),
                Err(_) => PetSnapshot::offline(),
            };
            if events.send(PetEvent::Snapshot(snapshot)).is_err() {
                break;
            }
            thread::sleep(Duration::from_millis(POLL_INTERVAL_MS));
        });
}

fn primary_screen_bounds(cx: &App) -> (f32, f32, f32, f32) {
    if let Some(display) = cx.primary_display() {
        let bounds = display.visible_bounds();
        (
            f32::from(bounds.origin.x),
            f32::from(bounds.origin.y),
            f32::from(bounds.size.width),
            f32::from(bounds.size.height),
        )
    } else {
        (0.0, 0.0, 1280.0, 800.0)
    }
}

fn default_pet_position(screen: (f32, f32, f32, f32)) -> (f32, f32) {
    let (left, top, width, height) = screen;
    (
        left + (width - PET_WINDOW_W - PET_MARGIN).max(0.0),
        top + (height - PET_WINDOW_H - PET_MARGIN).max(0.0),
    )
}

fn custom_pet_position(
    screen: (f32, f32, f32, f32),
    default_position: (f32, f32),
    slot: usize,
) -> (f32, f32) {
    let (left, _, _, _) = screen;
    let step_x = PET_WINDOW_W + PET_GAP;
    let available = (default_position.0 - left - PET_GAP).max(step_x);
    let max_cols = ((available / step_x).floor() as usize).max(1);
    let col = slot % max_cols;
    let row = slot / max_cols;
    let x = (default_position.0 - (col as f32 + 1.0) * step_x).max(left + PET_GAP);
    let y = default_position.1 - row as f32 * (PET_WINDOW_H + PET_GAP);
    (x, y.max(12.0))
}

fn pet_window_options(x: f32, y: f32) -> WindowOptions {
    let bounds = Bounds::new(
        point(px(x), px(y)),
        size(px(PET_WINDOW_W), px(PET_WINDOW_H)),
    );
    WindowOptions {
        window_bounds: Some(WindowBounds::Windowed(bounds)),
        titlebar: None,
        focus: false,
        show: true,
        is_resizable: false,
        is_movable: true,
        window_background: WindowBackgroundAppearance::Transparent,
        app_id: Some("pibot-pet".into()),
        window_decorations: Some(WindowDecorations::Client),
        ..Default::default()
    }
}

fn apply_view_info(
    handle: WindowHandle<PetView>,
    info: PetInfo,
    cx: &mut AsyncApp,
) {
    let _ = handle.update(cx, |view, _, cx| {
        if view.info != info {
            view.info = info;
            cx.notify();
        }
    });
}

fn close_pet_window(handle: Option<WindowHandle<PetView>>, cx: &mut AsyncApp) {
    if let Some(handle) = handle {
        let _ = handle.update(cx, |_, window, _| {
            window.remove_window();
        });
    }
}

fn run_pet_app() {
    application().run(|cx: &mut App| {
        let (events_tx, events_rx) = mpsc::channel();
        spawn_poller(events_tx.clone());
        let screen = primary_screen_bounds(cx);
        let default_position = default_pet_position(screen);
        let default_events = events_tx.clone();
        let default_opening = cx.open_window(
            pet_window_options(default_position.0, default_position.1),
            move |_, cx| {
                cx.new(|cx| {
                    PetView::new(
                        PetInfo::default_bot(),
                        true,
                        default_events.clone(),
                        cx,
                    )
                })
            },
        );

        cx.spawn(async move |cx| {
            let default_handle = match default_opening.await {
                Ok(handle) => Some(handle),
                Err(error) => {
                    eprintln!("pibot-pet: 无法创建默认桌宠窗口: {error:#}");
                    None
                }
            };
            let mut tracked: BTreeMap<String, TrackedPet> = BTreeMap::new();
            let mut dismissed_signatures: HashMap<String, String> = HashMap::new();
            let mut dirty = true;

            loop {
                cx.background_executor()
                    .timer(Duration::from_millis(UI_TICK_MS))
                    .await;
                let now = Instant::now();
                let mut processed_event = false;
                while let Ok(event) = events_rx.try_recv() {
                    processed_event = true;
                    match event {
                        PetEvent::Snapshot(snapshot) => {
                            if !snapshot.online {
                                if let Some(handle) = default_handle {
                                    let _ = handle.update(cx, |view, _, cx| {
                                        if view.info.state != "offline" {
                                            view.info.state = "offline".into();
                                            view.frame = 0;
                                            cx.notify();
                                        }
                                    });
                                }
                                continue;
                            }
                            let default_info = snapshot
                                .default_bot
                                .unwrap_or_else(PetInfo::default_bot);
                            if let Some(handle) = default_handle {
                                apply_view_info(handle, default_info, cx);
                            }

                            let incoming = snapshot.custom_bots;
                            let incoming_ids: HashSet<String> = incoming
                                .iter()
                                .map(|info| info.bot_id.clone())
                                .collect();
                            for (bot_id, entry) in tracked.iter_mut() {
                                if incoming_ids.contains(bot_id) {
                                    continue;
                                }
                                let visual = VisualState::from_raw(&entry.info.state);
                                if visual.is_active() {
                                    entry.info.state = "done".into();
                                    entry.hide_at = Some(
                                        now + Duration::from_secs(ACTIVE_DISAPPEAR_GRACE_SECS),
                                    );
                                } else if !matches!(visual, VisualState::Error)
                                    && entry.hide_at.is_none()
                                {
                                    entry.hide_at = Some(
                                        now + Duration::from_secs(ACTIVE_DISAPPEAR_GRACE_SECS),
                                    );
                                }
                            }

                            for info in incoming {
                                let visual = VisualState::from_raw(&info.state);
                                if !matches!(
                                    visual,
                                    VisualState::Waking
                                        | VisualState::Running
                                        | VisualState::Approval
                                        | VisualState::Done
                                        | VisualState::Error
                                        | VisualState::Cancelled
                                ) {
                                    continue;
                                }
                                let signature = error_signature(&info);
                                if matches!(
                                    visual,
                                    VisualState::Done
                                        | VisualState::Cancelled
                                        | VisualState::Error
                                ) && dismissed_signatures.get(&info.bot_id) == Some(&signature)
                                {
                                    continue;
                                }
                                if visual.is_active() {
                                    dismissed_signatures.remove(&info.bot_id);
                                }
                                let bot_id = info.bot_id.clone();
                                match tracked.get_mut(&bot_id) {
                                    Some(entry) => {
                                        let previous = VisualState::from_raw(&entry.info.state);
                                        entry.info = info;
                                        match visual {
                                            VisualState::Done => {
                                                if previous != VisualState::Done
                                                    || entry.hide_at.is_none()
                                                {
                                                    entry.hide_at = Some(
                                                        now + Duration::from_secs(DONE_LINGER_SECS),
                                                    );
                                                }
                                            }
                                            VisualState::Cancelled => {
                                                if previous != VisualState::Cancelled
                                                    || entry.hide_at.is_none()
                                                {
                                                    entry.hide_at = Some(
                                                        now
                                                            + Duration::from_secs(
                                                                CANCELLED_LINGER_SECS,
                                                            ),
                                                    );
                                                }
                                            }
                                            _ => {
                                                entry.hide_at = None;
                                            }
                                        }
                                    }
                                    None => {
                                        let hide_at = match visual {
                                            VisualState::Done => {
                                                Some(now + Duration::from_secs(DONE_LINGER_SECS))
                                            }
                                            VisualState::Cancelled => Some(
                                                now
                                                    + Duration::from_secs(
                                                        CANCELLED_LINGER_SECS,
                                                    ),
                                            ),
                                            _ => None,
                                        };
                                        tracked.insert(
                                            bot_id,
                                            TrackedPet {
                                                info,
                                                hide_at,
                                                window: None,
                                            },
                                        );
                                    }
                                }
                            }
                            dirty = true;
                        }
                        PetEvent::Dismiss(bot_id) => {
                            if let Some(entry) = tracked.remove(&bot_id) {
                                dismissed_signatures
                                    .insert(bot_id.clone(), error_signature(&entry.info));
                                close_pet_window(entry.window, cx);
                            }
                            dirty = true;
                        }
                    }
                }

                let mut expired: Vec<String> = Vec::new();
                for (bot_id, entry) in tracked.iter() {
                    if let Some(deadline) = entry.hide_at {
                        if now >= deadline {
                            expired.push(bot_id.clone());
                        }
                    }
                }
                for bot_id in expired {
                    if let Some(entry) = tracked.remove(&bot_id) {
                        dismissed_signatures
                            .insert(bot_id.clone(), error_signature(&entry.info));
                        close_pet_window(entry.window, cx);
                        dirty = true;
                    }
                }

                if dirty || processed_event {
                    for entry in tracked.values() {
                        if let Some(handle) = entry.window {
                            apply_view_info(handle, entry.info.clone(), cx);
                        }
                    }
                    dirty = false;
                }

                let mut anchor = default_position;
                if let Some(handle) = default_handle {
                    if let Ok(origin) = handle.update(cx, |_, window, _| {
                        let bounds = window.bounds();
                        (f32::from(bounds.origin.x), f32::from(bounds.origin.y))
                    }) {
                        anchor = origin;
                    }
                }
                let pending_open: Vec<(String, PetInfo, usize)> = tracked
                    .iter()
                    .enumerate()
                    .filter(|(_, (_, entry))| entry.window.is_none())
                    .map(|(slot, (bot_id, entry))| {
                        (bot_id.clone(), entry.info.clone(), slot)
                    })
                    .collect();
                for (bot_id, info, slot) in pending_open {
                    let (x, y) = custom_pet_position(screen, anchor, slot);
                    let events = events_tx.clone();
                    let opening = cx.open_window(pet_window_options(x, y), move |_, cx| {
                        cx.new(|cx| PetView::new(info.clone(), false, events.clone(), cx))
                    });
                    match opening.await {
                        Ok(handle) => {
                            if let Some(entry) = tracked.get_mut(&bot_id) {
                                entry.window = Some(handle);
                                apply_view_info(handle, entry.info.clone(), cx);
                            }
                        }
                        Err(error) => {
                            eprintln!("pibot-pet: 无法创建 {bot_id} 的桌宠窗口: {error:#}");
                            tracked.remove(&bot_id);
                        }
                    }
                }
            }
        })
        .detach();
    });
}

fn main() {
    run_pet_app();
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn parses_pet_state_payload() {
        let value = json!({
            "defaultBot": {
                "botId": "pi",
                "name": "Pi",
                "color": "blue",
                "state": "thinking",
                "activeRuns": 2,
                "pendingApprovals": 0
            },
            "customBots": [{
                "botId": "bot_1",
                "name": "Helper",
                "color": "#ff8800",
                "state": "waiting_approval",
                "wokenBy": "pi",
                "source": "ask_bot",
                "title": "do work",
                "sessionId": "sess_1",
                "runId": "run_1",
                "pendingApprovals": 1,
                "updatedAt": "2026-12-20T00:00:00.000Z"
            }]
        });
        let snapshot = PetSnapshot::from_value(value);
        assert!(snapshot.online);
        let default_bot = snapshot.default_bot.expect("default bot");
        assert_eq!(default_bot.bot_id, "pi");
        assert_eq!(default_bot.active_runs, 2);
        assert_eq!(snapshot.custom_bots.len(), 1);
        let custom = &snapshot.custom_bots[0];
        assert_eq!(custom.name, "Helper");
        assert_eq!(custom.state, "waiting_approval");
        assert_eq!(custom.pending_approvals, 1);
        assert_eq!(custom.source.as_deref(), Some("ask_bot"));
    }

    #[test]
    fn maps_visual_states_and_colors() {
        assert_eq!(VisualState::from_raw("thinking"), VisualState::Running);
        assert_eq!(
            VisualState::from_raw("waiting_approval"),
            VisualState::Approval
        );
        assert_eq!(VisualState::from_raw("done"), VisualState::Done);
        assert_eq!(bot_color("blue"), 0x4c8dff);
        assert_eq!(bot_color("#ff8800"), 0xff8800);
        assert_eq!(bot_color("unknown"), 0x5b8ff9);
        assert!(badge_content(VisualState::Idle, 0).is_none());
        assert_eq!(
            badge_content(VisualState::Approval, 0).map(|item| item.0),
            Some("!".to_string())
        );
    }

    #[test]
    fn positions_stack_custom_pets_left_and_wrap() {
        let screen = (0.58, 0.0, 1280.0, 720.0);
        let default_pos = default_pet_position(screen);
        let first = custom_pet_position(screen, default_pos, 1);
        assert!(first.0 < default_pos.0);
        assert_eq!(first.1, default_pos.1);
        let wrapped = custom_pet_position(screen, default_pos, 20);
        assert!(wrapped.1 < default_pos.1);
    }

    #[test]
    fn action_messages_describe_current_state() {
        let mut info = PetInfo::default_bot();
        info.state = "idle".into();
        assert_eq!(action_message(&info, true), "待命中");
        info.state = "thinking".into();
        assert_eq!(action_message(&info, true), "正在思考…");
        info.state = "waiting_approval".into();
        assert_eq!(action_message(&info, true), "需要你批准一下");
        info.state = "done".into();
        assert_eq!(action_message(&info, true), "完成啦 ✓");
        info.state = "error".into();
        assert_eq!(action_message(&info, true), "出错了，点击查看");
        info.state = "offline".into();
        assert_eq!(action_message(&info, true), "暂时联系不上平台");

        let task = PetInfo {
            bot_id: "bot_1".into(),
            name: "Helper".into(),
            state: "running".into(),
            source: Some("task".into()),
            title: Some("生成周报".into()),
            ..Default::default()
        };
        assert_eq!(action_message(&task, false), "正在处理：生成周报");
        let mut approval = task.clone();
        approval.state = "waiting_approval".into();
        assert_eq!(action_message(&approval, false), "等待批准：生成周报");
        let mut done = task.clone();
        done.state = "done".into();
        assert_eq!(action_message(&done, false), "完成：生成周报");
        let ask = PetInfo {
            state: "thinking".into(),
            source: Some("ask_bot".into()),
            title: Some("来自 pi 的消息".into()),
            ..Default::default()
        };
        assert_eq!(action_message(&ask, false), "正在回复 pi 的消息…");
    }

    #[test]
    fn bot_identities_are_stable_and_distinct() {
        assert_eq!(bot_color("indigo"), 0x6366f1);
        assert_eq!(bot_color("teal"), 0x2dd4bf);
        assert_eq!(bot_color("amber"), 0xf59e0b);
        assert_eq!(bot_color("emerald"), 0x34d399);
        assert_eq!(bot_color("violet"), 0xa78bfa);
        assert_eq!(bot_color("slate"), 0x8a96a8);

        let default_identity = BotIdentity::for_bot("pi", "blue", true);
        assert_eq!(default_identity.body, 0x4c8dff);
        assert_eq!(default_identity.accent, CREST_RED);
        assert_eq!(default_identity.crest, CrestStyle::Flame);
        assert_eq!(default_identity.accessory, Accessory::None);
        assert_eq!(default_identity.tail, TailStyle::FluffyCluster);
        assert!(color_distance_sq(default_identity.body, default_identity.accent) >= 150.0 * 150.0);

        let coder = BotIdentity::for_bot("bot_coder", "indigo", false);
        assert_eq!(coder, BotIdentity::for_bot("bot_coder", "indigo", false));
        assert_ne!(coder.body, default_identity.body);
        assert_ne!(coder.accessory, Accessory::None);

        let blue_a = BotIdentity::for_bot("worker_alpha", "blue", false);
        let blue_b = BotIdentity::for_bot("worker_beta", "blue", false);
        assert_ne!(blue_a, blue_b);

        let mut profiles = std::collections::HashSet::new();
        let mut tail_styles = std::collections::HashSet::new();
        for index in 0..12 {
            let bot_id = format!("worker_{index}");
            let identity = BotIdentity::for_bot(&bot_id, "blue", false);
            assert_ne!(identity.accessory, Accessory::None);
            assert_ne!(identity.tail, TailStyle::FluffyCluster);
            assert!(color_distance_sq(identity.body, identity.accent) >= 150.0 * 150.0);
            profiles.insert((
                identity.crest as u8,
                identity.accessory as u8,
                identity.tail as u8,
                identity.accent,
            ));
            tail_styles.insert(identity.tail as u8);
        }
        assert!(profiles.len() >= 6, "expected varied bot profiles, got {profiles:?}");
        assert!(
            tail_styles.len() >= 3,
            "expected varied tail combinations, got {tail_styles:?}"
        );
    }

    #[test]
    fn motion_profiles_animate_each_state() {
        let (error_bob, error_shake, _, _) = motion_profile(VisualState::Error, 1);
        assert_eq!(error_bob, 0.0);
        assert_ne!(error_shake, 0.0);
        let (_, _, _, approval_ring) = motion_profile(VisualState::Approval, 1);
        assert_eq!(approval_ring, 1.0);
        let (done_rest, _, _, _) = motion_profile(VisualState::Done, 0);
        let (done_peak, _, _, _) = motion_profile(VisualState::Done, 2);
        assert!(done_peak < done_rest);
        let (running_a, _, sway_a, _) = motion_profile(VisualState::Running, 1);
        let (running_b, _, sway_b, _) = motion_profile(VisualState::Running, 2);
        assert_ne!((running_a, sway_a), (running_b, sway_b));

        let run_limb_a = limb_motion(VisualState::Running, 0);
        let run_limb_b = limb_motion(VisualState::Running, 1);
        assert_ne!(run_limb_a, run_limb_b);
        let approval_limb = limb_motion(VisualState::Approval, 0);
        assert!(approval_limb.wing_right_dy < approval_limb.wing_left_dy);
        let done_limb = limb_motion(VisualState::Done, 2);
        assert!(done_limb.wing_left_dy < 0.0);
        let idle_twitch = limb_motion(VisualState::Idle, 0);
        assert!(idle_twitch.wing_left_dy < 0.0);
        assert_eq!(idle_twitch.wing_right_dy, 0.0);
        let idle_right_twitch = limb_motion(VisualState::Idle, 6 * 4);
        assert_eq!(idle_right_twitch.wing_left_dy, 0.0);
        assert!(idle_right_twitch.wing_right_dy < 0.0);
        let idle_rest = limb_motion(VisualState::Idle, 8);
        assert_eq!(idle_rest.wing_left_dy, 0.0);
        assert_eq!(idle_rest.wing_right_dy, 0.0);
    }
}
