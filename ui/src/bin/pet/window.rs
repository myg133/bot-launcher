use gpui::{
    point, prelude::*, px, size, App, AsyncApp, Bounds, WindowBackgroundAppearance, WindowBounds,
    WindowDecorations, WindowHandle, WindowOptions,
};
use gpui_platform::application;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::process::{Command, Stdio};
use std::sync::mpsc;
use std::time::{Duration, Instant};

use super::state::{
    error_signature, spawn_poller, PetEvent, PetInfo, TrackedPet, VisualState,
    ACTIVE_DISAPPEAR_GRACE_SECS, CANCELLED_LINGER_SECS, DONE_LINGER_SECS, PET_GAP, PET_MARGIN,
    PET_WINDOW_H, PET_WINDOW_W, UI_TICK_MS,
};
use super::view::PetView;

pub(crate) fn control_launcher(action: &str, session_id: Option<&str>) {
    let launcher = std::env::var("PIBOT_LAUNCHER_BIN")
        .ok()
        .filter(|value| !value.trim().is_empty())
        .map(std::path::PathBuf::from)
        .or_else(|| {
            std::env::current_exe()
                .ok()
                .and_then(|exe| exe.parent().map(std::path::Path::to_path_buf))
                .map(|dir| dir.join(format!("pibot-launcher{}", std::env::consts::EXE_SUFFIX)))
        });
    let Some(launcher) = launcher else {
        eprintln!("pibot-pet: 无法定位 pibot-launcher");
        return;
    };
    let mut command = Command::new(launcher);
    command.arg("--toggle").arg(action);
    if let Some(session_id) = session_id.filter(|value| !value.trim().is_empty()) {
        command.arg("--session").arg(session_id);
    }
    command
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        command.creation_flags(0x0800_0000);
    }
    if let Err(error) = command.spawn() {
        eprintln!("pibot-pet: 无法启动 launcher 控制: {error}");
    }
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

pub(crate) fn register_xfce_pet_window(
    target: (f32, f32),
    screen: (f32, f32, f32, f32),
) {
    #[cfg(target_os = "linux")]
    {
        if !xfce_desktop() || std::env::var_os("DISPLAY").is_none() {
            return;
        }
        let pid = std::process::id().to_string();
        let _ = std::thread::Builder::new()
            .name("pibot-pet-wm".into())
            .spawn(move || {
                let mut chosen = None;
                for _ in 0..30 {
                    let Ok(output) = Command::new("xdotool")
                        .args(["search", "--onlyvisible", "--pid", &pid, "--class", "^pibot-pet$"])
                        .output()
                    else {
                        return;
                    };
                    let candidates: Vec<String> = String::from_utf8_lossy(&output.stdout)
                        .lines()
                        .map(str::trim)
                        .filter(|line| !line.is_empty())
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
            });
    }
    #[cfg(not(target_os = "linux"))]
    {
        let _ = (target, screen);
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

pub(crate) fn run_pet_app() {
    prepare_xfce_desktop();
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
            register_xfce_pet_window(default_position, screen);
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
                    let target = (x, y);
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
                            register_xfce_pet_window(target, screen);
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
