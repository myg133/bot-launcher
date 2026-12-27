use gpui::{
    point, prelude::*, px, size, App, AsyncApp, Bounds, WindowBackgroundAppearance, WindowBounds,
    WindowDecorations, WindowHandle, WindowOptions,
};
use std::collections::{BTreeMap, HashMap, HashSet};
#[cfg(target_os = "linux")]
use std::process::{Command, Stdio};
use std::sync::mpsc;
use std::time::{Duration, Instant};

use super::state::{
    error_signature, spawn_poller, PetEvent, PetInfo, TrackedPet, VisualState,
    ACTIVE_DISAPPEAR_GRACE_SECS, CANCELLED_LINGER_SECS, DONE_LINGER_SECS, PET_GAP, PET_MARGIN,
    PET_WINDOW_H, PET_WINDOW_W, UI_TICK_MS,
};
use super::view::PetView;
use crate::worker::Event as LauncherEvent;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum PetControl {
    SetEnabled(bool),
}

#[cfg(target_os = "linux")]
fn xfce_desktop() -> bool {
    ["XDG_CURRENT_DESKTOP", "DESKTOP_SESSION"]
        .iter()
        .any(|key| {
            std::env::var(key)
                .map(|value| value.to_ascii_lowercase().contains("xfce"))
                .unwrap_or(false)
        })
}

pub(crate) fn prepare_xfce_desktop() {
    #[cfg(target_os = "linux")]
    {
        if !xfce_desktop() || std::env::var_os("DISPLAY").is_none() {
            return;
        }
        let mut query = Command::new("xfconf-query");
        query.args(["-c", "xfwm4", "-p", "/general/use_compositing"]);
        let current = query.output().ok();
        let already_enabled = current
            .as_ref()
            .map(|output| {
                output.status.success()
                    && String::from_utf8_lossy(&output.stdout).trim() == "true"
            })
            .unwrap_or(false);
        if already_enabled {
            return;
        }
        let mut setter = Command::new("xfconf-query");
        setter.args(["-c", "xfwm4", "-p", "/general/use_compositing"]);
        if current
            .as_ref()
            .map(|output| output.status.success())
            .unwrap_or(false)
        {
            setter.args(["-s", "true"]);
        } else {
            setter.args(["-n", "-t", "bool", "-s", "true"]);
        }
        if setter
            .status()
            .ok()
            .is_some_and(|status| status.success())
        {
            std::thread::sleep(Duration::from_millis(900));
        }
    }
}

#[cfg(target_os = "linux")]
static XFCE_PET_WINDOWS: std::sync::LazyLock<std::sync::Mutex<HashSet<String>>> =
    std::sync::LazyLock::new(|| std::sync::Mutex::new(HashSet::new()));

#[cfg(target_os = "linux")]
fn active_window_id() -> Option<String> {
    let output = Command::new("xdotool").arg("getactivewindow").output().ok()?;
    if !output.status.success() {
        return None;
    }
    let id = String::from_utf8_lossy(&output.stdout).trim().to_string();
    (!id.is_empty()).then_some(id)
}

#[cfg(not(target_os = "linux"))]
fn active_window_id() -> Option<String> {
    None
}

#[cfg(target_os = "linux")]
fn visible_launcher_window_id() -> Option<String> {
    let output = Command::new("xdotool")
        .args(["search", "--onlyvisible", "--class", "^bot-launcher-ui$"])
        .output()
        .ok()?;
    if !output.status.success() {
        return None;
    }
    String::from_utf8_lossy(&output.stdout)
        .lines()
        .map(str::trim)
        .find(|line| !line.is_empty())
        .map(str::to_string)
}

pub(crate) fn register_xfce_pet_window(
    target: (f32, f32),
    screen: (f32, f32, f32, f32),
    previous_active: Option<String>,
) {
    #[cfg(target_os = "linux")]
    {
        if !xfce_desktop() || std::env::var_os("DISPLAY").is_none() {
            return;
        }
        let pid = std::process::id().to_string();
        let _ = std::thread::Builder::new()
            .name("bot-launcher-pet-wm".into())
            .spawn(move || {
                let mut chosen = None;
                for _ in 0..30 {
                    let Ok(output) = Command::new("xdotool")
                        .args(["search", "--onlyvisible", "--class", "^bot-launcher-pet$"])
                        .output()
                    else {
                        return;
                    };
                    let candidates: Vec<String> = String::from_utf8_lossy(&output.stdout)
                        .lines()
                        .map(str::trim)
                        .filter(|line| !line.is_empty())
                        .filter(|id| {
                            Command::new("xdotool")
                                .args(["getwindowpid", id])
                                .output()
                                .ok()
                                .is_some_and(|result| {
                                    result.status.success()
                                        && String::from_utf8_lossy(&result.stdout).trim() == pid
                                })
                        })
                        .map(str::to_string)
                        .collect();
                    let mut seen = XFCE_PET_WINDOWS
                        .lock()
                        .unwrap_or_else(|error| error.into_inner());
                    if let Some(id) = candidates.into_iter().find(|id| !seen.contains(id)) {
                        seen.insert(id.clone());
                        chosen = Some(id);
                        break;
                    }
                    drop(seen);
                    std::thread::sleep(Duration::from_millis(100));
                }
                let Some(id) = chosen else {
                    return;
                };
                for property in ["ABOVE", "STICKY", "SKIP_TASKBAR", "SKIP_PAGER"] {
                    let _ = Command::new("xdotool")
                        .args(["windowstate", "--add", property, &id])
                        .stdin(Stdio::null())
                        .stdout(Stdio::null())
                        .stderr(Stdio::null())
                        .status();
                }
                let geometry = Command::new("xdotool")
                    .arg("getdisplaygeometry")
                    .output()
                    .ok()
                    .map(|output| String::from_utf8_lossy(&output.stdout).to_string())
                    .unwrap_or_default();
                let mut values = geometry
                    .split_whitespace()
                    .filter_map(|part| part.parse::<f32>().ok());
                let physical_w = values.next().unwrap_or(0.0);
                let physical_h = values.next().unwrap_or(0.0);
                let scale_x = if screen.2 > 0.0 { physical_w / screen.2 } else { 1.0 };
                let scale_y = if screen.3 > 0.0 { physical_h / screen.3 } else { 1.0 };
                let x = (target.0 * scale_x).round() as i32;
                let y = (target.1 * scale_y).round() as i32;
                let _ = Command::new("xdotool")
                    .args([
                        "windowmove",
                        &id,
                        &x.to_string(),
                        &y.to_string(),
                    ])
                    .stdin(Stdio::null())
                    .stdout(Stdio::null())
                    .stderr(Stdio::null())
                    .status();
                for _ in 0..4 {
                    std::thread::sleep(Duration::from_millis(40));
                    if active_window_id().as_deref() != Some(id.as_str()) {
                        return;
                    }
                    if let Some(launcher) = visible_launcher_window_id() {
                        let _ = Command::new("xdotool")
                            .args(["windowactivate", &launcher])
                            .stdin(Stdio::null())
                            .stdout(Stdio::null())
                            .stderr(Stdio::null())
                            .status();
                        return;
                    }
                    let Some(previous) = previous_active
                        .as_deref()
                        .filter(|previous| *previous != id.as_str())
                    else {
                        return;
                    };
                    let _ = Command::new("xdotool")
                        .args(["windowactivate", previous])
                        .stdin(Stdio::null())
                        .stdout(Stdio::null())
                        .stderr(Stdio::null())
                        .status();
                }
            });
    }
    #[cfg(not(target_os = "linux"))]
    {
        let _ = (target, screen, previous_active);
    }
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

pub(crate) fn default_pet_position(screen: (f32, f32, f32, f32)) -> (f32, f32) {
    let (left, top, width, height) = screen;
    (
        left + (width - PET_WINDOW_W - PET_MARGIN).max(0.0),
        top + (height - PET_WINDOW_H - PET_MARGIN).max(0.0),
    )
}

pub(crate) fn custom_pet_position(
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
        app_id: Some("bot-launcher-pet".into()),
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

pub(crate) fn spawn_in_app(
    cx: &mut App,
    control_tx: mpsc::Sender<LauncherEvent>,
    control_rx: mpsc::Receiver<PetControl>,
) {
        let (events_tx, events_rx) = mpsc::channel();
        spawn_poller(events_tx.clone());
        let screen = primary_screen_bounds(cx);
        let default_position = default_pet_position(screen);

        cx.spawn(async move |cx| {
            let mut enabled = false;
            let mut default_open_pending = false;
            let mut default_handle: Option<WindowHandle<PetView>> = None;
            let mut default_info = PetInfo::default_bot();
            let mut tracked: BTreeMap<String, TrackedPet> = BTreeMap::new();
            let mut dismissed_signatures: HashMap<String, String> = HashMap::new();
            let mut dirty = true;

            loop {
                cx.background_executor()
                    .timer(Duration::from_millis(UI_TICK_MS))
                    .await;
                let now = Instant::now();
                let mut processed_event = false;
                while let Ok(control) = control_rx.try_recv() {
                    match control {
                        PetControl::SetEnabled(next) => {
                            if enabled == next {
                                if next && default_handle.is_none() && !default_open_pending {
                                    default_open_pending = true;
                                }
                                continue;
                            }
                            enabled = next;
                            if enabled {
                                default_open_pending = true;
                                dirty = true;
                            } else {
                                default_open_pending = false;
                                if let Some(handle) = default_handle.take() {
                                    close_pet_window(Some(handle), cx);
                                }
                                for entry in tracked.values_mut() {
                                    if let Some(handle) = entry.window.take() {
                                        close_pet_window(Some(handle), cx);
                                    }
                                }
                            }
                        }
                    }
                }
                while let Ok(event) = events_rx.try_recv() {
                    processed_event = true;
                    match event {
                        PetEvent::Snapshot(snapshot) => {
                            if !snapshot.online {
                                if default_info.state != "offline" {
                                    default_info.state = "offline".into();
                                }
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
                            let next_default = snapshot
                                .default_bot
                                .unwrap_or_else(PetInfo::default_bot);
                            if default_info != next_default {
                                default_info = next_default;
                                if let Some(handle) = default_handle {
                                    apply_view_info(handle, default_info.clone(), cx);
                                }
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

                if enabled && default_open_pending && default_handle.is_none() {
                    default_open_pending = false;
                    let events = events_tx.clone();
                    let control = control_tx.clone();
                    let info = default_info.clone();
                    let previous_active = active_window_id();
                    let opening = cx.open_window(
                        pet_window_options(default_position.0, default_position.1),
                        move |_, cx| {
                            cx.new(|cx| {
                                PetView::new(info.clone(), true, events.clone(), control.clone(), cx)
                            })
                        },
                    );
                    match opening.await {
                        Ok(handle) => {
                            default_handle = Some(handle);
                            apply_view_info(handle, default_info.clone(), cx);
                            register_xfce_pet_window(default_position, screen, previous_active);
                        }
                        Err(error) => {
                            eprintln!("bot-launcher-pet: 无法创建默认桌宠窗口: {error:#}");
                        }
                    }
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
                let pending_open: Vec<(String, PetInfo, usize)> = if enabled {
                    tracked
                        .iter()
                        .enumerate()
                        .filter(|(_, (_, entry))| entry.window.is_none())
                        .map(|(slot, (bot_id, entry))| {
                            (bot_id.clone(), entry.info.clone(), slot)
                        })
                        .collect()
                } else {
                    Vec::new()
                };
                for (bot_id, info, slot) in pending_open {
                    let (x, y) = custom_pet_position(screen, anchor, slot);
                    let target = (x, y);
                    let events = events_tx.clone();
                    let control = control_tx.clone();
                    let previous_active = active_window_id();
                    let opening = cx.open_window(pet_window_options(x, y), move |_, cx| {
                        cx.new(|cx| {
                            PetView::new(
                                info.clone(),
                                false,
                                events.clone(),
                                control.clone(),
                                cx,
                            )
                        })
                    });
                    match opening.await {
                        Ok(handle) => {
                            if let Some(entry) = tracked.get_mut(&bot_id) {
                                entry.window = Some(handle);
                                apply_view_info(handle, entry.info.clone(), cx);
                            }
                            register_xfce_pet_window(target, screen, previous_active);
                        }
                        Err(error) => {
                            eprintln!("bot-launcher-pet: 无法创建 {bot_id} 的桌宠窗口: {error:#}");
                            tracked.remove(&bot_id);
                        }
                    }
                }
            }
        })
        .detach();
}
