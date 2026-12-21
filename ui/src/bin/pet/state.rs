use gpui::WindowHandle;
use serde_json::Value;
use std::sync::mpsc::Sender;
use std::thread;
use std::time::Duration;

use super::view::PetView;

pub(crate) const DEFAULT_BOT_ID: &str = "pi";
pub(crate) const DEFAULT_BOT_NAME: &str = "Pi";
pub(crate) const DEFAULT_BOT_COLOR: &str = "blue";
pub(crate) const DEFAULT_URL: &str = "http://127.0.0.1:9300";
pub(crate) const POLL_INTERVAL_MS: u64 = 800;
pub(crate) const UI_TICK_MS: u64 = 100;
pub(crate) const ANIMATION_TICK_MS: u64 = 80;
pub(crate) const PET_WINDOW_W: f32 = 140.0;
pub(crate) const PET_WINDOW_H: f32 = 132.0;
pub(crate) const PET_MARGIN: f32 = 22.0;
pub(crate) const PET_GAP: f32 = 10.0;
pub(crate) const DONE_LINGER_SECS: u64 = 4;
pub(crate) const CANCELLED_LINGER_SECS: u64 = 2;
pub(crate) const ACTIVE_DISAPPEAR_GRACE_SECS: u64 = 2;
pub(crate) const FONT_UI: &str = "WenQuanYi Zen Hei";

#[derive(Clone, Debug, PartialEq, Default)]
pub(crate) struct PetInfo {
    pub(crate) bot_id: String,
    pub(crate) name: String,
    pub(crate) color: String,
    pub(crate) state: String,
    pub(crate) title: Option<String>,
    pub(crate) session_id: Option<String>,
    pub(crate) run_id: Option<String>,
    pub(crate) task_id: Option<String>,
    pub(crate) source: Option<String>,
    pub(crate) woken_by: Option<String>,
    pub(crate) pending_approvals: i64,
    pub(crate) active_runs: i64,
    pub(crate) updated_at: Option<String>,
}

impl PetInfo {
    pub(crate) fn default_bot() -> Self {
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
pub(crate) struct PetSnapshot {
    pub(crate) online: bool,
    pub(crate) default_bot: Option<PetInfo>,
    pub(crate) custom_bots: Vec<PetInfo>,
}

impl PetSnapshot {
    pub(crate) fn offline() -> Self {
        Self::default()
    }

    pub(crate) fn from_value(value: Value) -> Self {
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
pub(crate) enum VisualState {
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
    pub(crate) fn from_raw(raw: &str) -> Self {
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

    pub(crate) fn is_active(self) -> bool {
        matches!(self, Self::Waking | Self::Running | Self::Approval)
    }

    pub(crate) fn label(self) -> &'static str {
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

pub(crate) fn bot_color(raw: &str) -> u32 {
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

pub(crate) const CREST_RED: u32 = 0xe8584a;
pub(crate) const ACCENT_PALETTE: [u32; 8] = [
    0xe8584a, 0xf2c14e, 0x55c98a, 0x4cc9e0, 0x5b8cff, 0xa77bfa, 0xf27aae, 0xf59a45,
];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum CrestStyle {
    Flame,
    Twin,
    Swept,
    Crown,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Accessory {
    None,
    Scarf,
    Bow,
    Goggles,
    Satchel,
    Blossom,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum TailStyle {
    FluffyCluster,
    FluffySingle,
    FluffyPair,
    LayeredSingle,
    LayeredPair,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct BotIdentity {
    pub(crate) body: u32,
    pub(crate) accent: u32,
    pub(crate) crest: CrestStyle,
    pub(crate) accessory: Accessory,
    pub(crate) tail: TailStyle,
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

pub(crate) fn mix_color(from: u32, to: u32, amount: f32) -> u32 {
    let amount = amount.clamp(0.0, 1.0);
    let (fr, fg, fb) = rgb_channels(from);
    let (tr, tg, tb) = rgb_channels(to);
    let blend = |a: f32, b: f32| ((a + (b - a) * amount).round() as u32).min(255);
    (blend(fr, tr) << 16) | (blend(fg, tg) << 8) | blend(fb, tb)
}

pub(crate) fn color_distance_sq(left: u32, right: u32) -> f32 {
    let (lr, lg, lb) = rgb_channels(left);
    let (rr, rg, rb) = rgb_channels(right);
    let dr = lr - rr;
    let dg = lg - rg;
    let db = lb - rb;
    dr * dr + dg * dg + db * db
}

pub(crate) fn color_luminance(color: u32) -> f32 {
    let (r, g, b) = rgb_channels(color);
    (0.2126 * r + 0.7152 * g + 0.0722 * b) / 255.0
}

impl BotIdentity {
    pub(crate) fn for_bot(bot_id: &str, raw_color: &str, is_default: bool) -> Self {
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

pub(crate) fn state_accent(state: VisualState) -> u32 {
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

pub(crate) fn action_message(info: &PetInfo, is_default: bool) -> String {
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

pub(crate) fn badge_content(state: VisualState, frame: u64) -> Option<(String, u32, u32)> {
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

pub(crate) fn short_label(text: &str, max_chars: usize) -> String {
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

pub(crate) fn error_signature(info: &PetInfo) -> String {
    format!(
        "{}|{}|{}|{}",
        info.updated_at.as_deref().unwrap_or(""),
        info.run_id.as_deref().unwrap_or(""),
        info.session_id.as_deref().unwrap_or(""),
        info.task_id.as_deref().unwrap_or("")
    )
}

pub(crate) enum PetEvent {
    Snapshot(PetSnapshot),
    Dismiss(String),
}

pub(crate) struct TrackedPet {
    pub(crate) info: PetInfo,
    pub(crate) hide_at: Option<std::time::Instant>,
    pub(crate) window: Option<WindowHandle<PetView>>,
}

pub(crate) fn spawn_poller(events: Sender<PetEvent>) {
    let base = std::env::var("PIBOT_URL").unwrap_or_else(|_| DEFAULT_URL.to_string());
    let _ = thread::Builder::new()
        .name("pibot-pet-http".into())
        .spawn(move || loop {
            let snapshot = match crate::http::request(&base, "GET", "/api/pet/state", None) {
                Ok(value) => PetSnapshot::from_value(value),
                Err(_) => PetSnapshot::offline(),
            };
            if events.send(PetEvent::Snapshot(snapshot)).is_err() {
                break;
            }
            thread::sleep(Duration::from_millis(POLL_INTERVAL_MS));
        });
}
