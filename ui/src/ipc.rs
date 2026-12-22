use super::*;
use std::path::PathBuf;

pub(crate) fn socket_path() -> PathBuf {
    if let Ok(path) = std::env::var("PIBOT_LAUNCHER_SOCKET") {
        if !path.trim().is_empty() {
            return PathBuf::from(path);
        }
    }
    let base = std::env::var("HOME")
        .ok()
        .filter(|value| !value.trim().is_empty())
        .map(|home| PathBuf::from(home).join(".cache"))
        .unwrap_or_else(std::env::temp_dir);
    base.join("pibot-launcher.sock")
}

pub(crate) fn parse_control_action(raw: &str) -> Result<ControlAction, String> {
    match raw.trim() {
        "toggle-quick" | "toggle" => Ok(ControlAction::ToggleQuick),
        "show-quick" | "quick" => Ok(ControlAction::ShowQuick),
        "show-full" | "full" => Ok(ControlAction::ShowFull),
        "new-quick" | "new" => Ok(ControlAction::NewQuick),
        "show-settings" | "settings" => Ok(ControlAction::ShowSettings),
        "hide" => Ok(ControlAction::Hide),
        other => Err(format!("未知控制命令: {other}")),
    }
}

pub(crate) fn control_request(action: &str, session_id: Option<String>) -> Result<ControlRequest, String> {
    Ok(ControlRequest {
        action: parse_control_action(action)?,
        session_id: session_id.filter(|value| !value.trim().is_empty()),
    })
}

fn encode_request(request: &ControlRequest) -> String {
    let action = match request.action {
        ControlAction::ToggleQuick => "toggle-quick",
        ControlAction::ShowQuick => "show-quick",
        ControlAction::ShowFull => "show-full",
        ControlAction::NewQuick => "new-quick",
        ControlAction::ShowSettings => "show-settings",
        ControlAction::Hide => "hide",
    };
    match request.session_id.as_deref() {
        Some(session) if !session.trim().is_empty() => format!("{action}\t{session}\n"),
        _ => format!("{action}\n"),
    }
}

fn decode_request(line: &str) -> Option<ControlRequest> {
    let line = line.trim();
    if line.is_empty() {
        return None;
    }
    let (action, session) = match line.split_once('\t') {
        Some((action, session)) => (action, Some(session.trim().to_string())),
        None => (line, None),
    };
    let action = parse_control_action(action).ok()?;
    Some(ControlRequest {
        action,
        session_id: session.filter(|value| !value.is_empty()),
    })
}

#[cfg(unix)]
pub(crate) fn send_control(request: &ControlRequest) -> Result<(), String> {
    use std::io::Write;
    use std::os::unix::net::UnixStream;

    let path = socket_path();
    let mut stream = UnixStream::connect(&path)
        .map_err(|error| format!("无法连接 launcher 控制 socket {}: {error}", path.display()))?;
    stream
        .write_all(encode_request(request).as_bytes())
        .map_err(|error| format!("写入控制命令失败: {error}"))?;
    stream.flush().map_err(|error| format!("刷新控制命令失败: {error}"))
}

#[cfg(not(unix))]
pub(crate) fn send_control(_request: &ControlRequest) -> Result<(), String> {
    Err("当前平台未启用 launcher 控制 socket".into())
}

#[cfg(unix)]
pub(crate) fn spawn_listener(events: Sender<Event>) {
    use std::io::{BufRead, BufReader};
    use std::os::unix::fs::PermissionsExt;
    use std::os::unix::net::{UnixListener, UnixStream};

    let path = socket_path();
    if let Some(parent) = path.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    if path.exists() {
        if UnixStream::connect(&path).is_ok() {
            eprintln!(
                "pibot-launcher: 已有实例监听控制 socket {}，跳过新监听",
                path.display()
            );
            return;
        }
        let _ = std::fs::remove_file(&path);
    }
    let listener = match UnixListener::bind(&path) {
        Ok(listener) => listener,
        Err(error) => {
            eprintln!(
                "pibot-launcher: 无法绑定控制 socket {}: {error}",
                path.display()
            );
            return;
        }
    };
    let _ = std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600));
    let _ = std::thread::Builder::new()
        .name("pibot-ctl".into())
        .spawn(move || {
            for stream in listener.incoming() {
                let Ok(stream) = stream else {
                    continue;
                };
                let mut reader = BufReader::new(stream);
                let mut line = String::new();
                if reader.read_line(&mut line).is_err() {
                    continue;
                }
                if let Some(request) = decode_request(&line) {
                    let _ = events.send(Event::Control(request));
                }
            }
        });
}

#[cfg(not(unix))]
pub(crate) fn spawn_listener(_events: Sender<Event>) {}

#[cfg(target_os = "linux")]
fn xdotool_output(args: &[&str]) -> Option<String> {
    let output = std::process::Command::new("xdotool")
        .args(args)
        .output()
        .ok()?;
    if !output.status.success() {
        return None;
    }
    Some(String::from_utf8_lossy(&output.stdout).to_string())
}

#[cfg(target_os = "linux")]
fn launcher_window_id_visible() -> Option<String> {
    xdotool_output(&["search", "--onlyvisible", "--class", "^pibot-launcher$"])?
        .lines()
        .map(str::trim)
        .find(|line| !line.is_empty())
        .map(str::to_string)
}

#[cfg(target_os = "linux")]
fn launcher_window_id_any() -> Option<String> {
    xdotool_output(&["search", "--class", "^pibot-launcher$"])?
        .lines()
        .map(str::trim)
        .find(|line| !line.is_empty())
        .map(str::to_string)
}

#[cfg(target_os = "linux")]
fn parse_xdotool_shell(output: &str) -> std::collections::HashMap<String, i32> {
    let mut values = std::collections::HashMap::new();
    for line in output.lines() {
        if let Some((key, value)) = line.split_once('=') {
            if let Ok(parsed) = value.trim().parse::<i32>() {
                values.insert(key.trim().to_string(), parsed);
            }
        }
    }
    values
}

#[cfg(target_os = "linux")]
pub(crate) fn window_origin() -> Option<(i32, i32)> {
    let id = launcher_window_id_any()?;
    let output = xdotool_output(&["getwindowgeometry", "--shell", &id])?;
    let values = parse_xdotool_shell(&output);
    Some((*values.get("X")?, *values.get("Y")?))
}

#[cfg(not(target_os = "linux"))]
pub(crate) fn window_origin() -> Option<(i32, i32)> {
    None
}

#[cfg(target_os = "linux")]
pub(crate) fn reveal_launcher_x11() -> bool {
    if launcher_window_id_visible().is_some() {
        return true;
    }
    let _ = std::process::Command::new("i3-msg")
        .args(["-q", "[class=\"pibot-launcher\"] scratchpad show"])
        .status();
    for _ in 0..12 {
        std::thread::sleep(std::time::Duration::from_millis(25));
        if launcher_window_id_visible().is_some() {
            return true;
        }
    }
    if let Some(id) = launcher_window_id_any() {
        let _ = std::process::Command::new("xdotool")
            .args(["windowmap", &id])
            .status();
        let _ = std::process::Command::new("xdotool")
            .args(["windowraise", &id])
            .status();
        let _ = std::process::Command::new("xdotool")
            .args(["windowactivate", &id])
            .status();
        for _ in 0..12 {
            std::thread::sleep(std::time::Duration::from_millis(25));
            if launcher_window_id_visible().is_some() {
                return true;
            }
        }
    }
    false
}

#[cfg(not(target_os = "linux"))]
pub(crate) fn reveal_launcher_x11() -> bool {
    false
}

#[cfg(target_os = "linux")]
fn pet_bounds_at(cursor_x: i32, cursor_y: i32) -> Option<(i32, i32, i32, i32)> {
    let output = xdotool_output(&[
        "search",
        "--onlyvisible",
        "--class",
        "^pibot-pet$",
    ])?;
    let mut fallback: Option<(i32, i32, i32, i32)> = None;
    for id in output.lines().map(str::trim).filter(|line| !line.is_empty()) {
        let Some(geometry) = xdotool_output(&["getwindowgeometry", "--shell", id]) else {
            continue;
        };
        let values = parse_xdotool_shell(&geometry);
        let (Some(x), Some(y), Some(w), Some(h)) = (
            values.get("X").copied(),
            values.get("Y").copied(),
            values.get("WIDTH").copied(),
            values.get("HEIGHT").copied(),
        ) else {
            continue;
        };
        if cursor_x >= x && cursor_x <= x + w && cursor_y >= y && cursor_y <= y + h {
            return Some((x, y, w, h));
        }
        if fallback
            .as_ref()
            .map(|(fx, _, fw, _)| x + w > fx + fw)
            .unwrap_or(true)
        {
            fallback = Some((x, y, w, h));
        }
    }
    fallback
}

#[cfg(target_os = "linux")]
fn place_window_x11(
    id: String,
    quick: bool,
    scale: f32,
    full_size: (f32, f32),
    full_origin: Option<(i32, i32)>,
) {
    let Some(display) = xdotool_output(&["getdisplaygeometry"]) else {
        return;
    };
    let mut dims = display.split_whitespace().filter_map(|part| part.parse::<i32>().ok());
    let (Some(screen_w), Some(screen_h)) = (dims.next(), dims.next()) else {
        return;
    };
    let scale = if scale.is_finite() && scale > 0.0 {
        scale
    } else {
        1.0
    };
    let geometry = xdotool_output(&["getwindowgeometry", "--shell", &id])
        .map(|output| parse_xdotool_shell(&output))
        .unwrap_or_default();
    let expected_w = if quick {
        (QUICK_WINDOW_W * scale).round() as i32
    } else {
        (full_size.0 * scale).round() as i32
    };
    let expected_h = if quick {
        (QUICK_WINDOW_H * scale).round() as i32
    } else {
        (full_size.1 * scale).round() as i32
    };
    let window_w = geometry.get("WIDTH").copied().filter(|v| *v > 0).unwrap_or(expected_w);
    let window_h = geometry.get("HEIGHT").copied().filter(|v| *v > 0).unwrap_or(expected_h);
    let clamp_x = |x: i32| x.clamp(8, (screen_w - window_w - 8).max(8));
    let clamp_y = |y: i32| y.clamp(8, (screen_h - window_h - 8).max(8));
    let (x, y) = if quick {
        let cursor = xdotool_output(&["getmouselocation", "--shell"])
            .map(|output| parse_xdotool_shell(&output))
            .unwrap_or_default();
        let cursor_x = cursor.get("X").copied().unwrap_or(screen_w - 120);
        let cursor_y = cursor.get("Y").copied().unwrap_or(screen_h - 120);
        let pet = pet_bounds_at(cursor_x, cursor_y);
        let anchor_x = match pet {
            Some((x, _, w, _)) => x + w / 2,
            None => cursor_x,
        };
        let x = clamp_x(anchor_x - window_w / 2);
        let y = clamp_y(match pet {
            Some((_, pet_y, _, pet_h)) => {
                let above = pet_y - window_h - 8;
                if above >= 8 {
                    above
                } else {
                    pet_y + pet_h + 8
                }
            }
            None => {
                let above = cursor_y - window_h - 18;
                if above >= 8 {
                    above
                } else {
                    cursor_y + 24
                }
            }
        });
        (x, y)
    } else if let Some((ox, oy)) = full_origin {
        (clamp_x(ox), clamp_y(oy))
    } else {
        (
            ((screen_w - window_w) / 2).max(8),
            ((screen_h - window_h) / 2).max(8),
        )
    };
    let id_text = id.as_str();
    let x_text = x.to_string();
    let y_text = y.to_string();
    let _ = std::process::Command::new("xdotool")
        .args(["windowmove", id_text, &x_text, &y_text])
        .status();
    let _ = std::process::Command::new("xdotool")
        .args(["windowraise", id_text])
        .status();
}

pub(crate) fn schedule_window_geometry(
    mode: WindowMode,
    scale: f32,
    full_size: (f32, f32),
    full_origin: Option<(i32, i32)>,
) {
    #[cfg(target_os = "linux")]
    {
        let quick = mode == WindowMode::Quick;
        let _ = std::thread::Builder::new()
            .name("pibot-geometry".into())
            .spawn(move || {
                for _ in 0..20 {
                    std::thread::sleep(std::time::Duration::from_millis(40));
                    if let Some(id) = launcher_window_id_visible() {
                        place_window_x11(id, quick, scale, full_size, full_origin);
                        break;
                    }
                }
            });
    }
    #[cfg(not(target_os = "linux"))]
    {
        let _ = (mode, scale, full_size, full_origin);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn control_protocol_roundtrip_parses_modes_and_sessions() {
        assert_eq!(parse_control_action("toggle").unwrap(), ControlAction::ToggleQuick);
        assert_eq!(parse_control_action("show-quick").unwrap(), ControlAction::ShowQuick);
        assert_eq!(parse_control_action("show-full").unwrap(), ControlAction::ShowFull);
        assert_eq!(parse_control_action("new").unwrap(), ControlAction::NewQuick);
        assert_eq!(parse_control_action("settings").unwrap(), ControlAction::ShowSettings);
        assert_eq!(parse_control_action("hide").unwrap(), ControlAction::Hide);
        assert!(parse_control_action("unknown").is_err());

        let request = control_request("show-quick", Some("sess_abc".into())).unwrap();
        assert_eq!(decode_request(&encode_request(&request)), Some(request));

        let request = control_request("show-full", Some("  ".into())).unwrap();
        assert_eq!(request.session_id, None);
        assert_eq!(
            decode_request(&encode_request(&request)),
            Some(ControlRequest {
                action: ControlAction::ShowFull,
                session_id: None,
            })
        );
        assert_eq!(decode_request("\n"), None);
        assert_eq!(decode_request("bogus"), None);
    }
}

pub(crate) fn ensure_launcher_visible_on_start() {
    #[cfg(target_os = "linux")]
    {
        let _ = std::thread::Builder::new()
            .name("pibot-reveal".into())
            .spawn(|| {
                std::thread::sleep(std::time::Duration::from_millis(250));
                for _ in 0..10 {
                    let visible = xdotool_output(&[
                        "search",
                        "--onlyvisible",
                        "--class",
                        "^pibot-launcher$",
                    ])
                    .is_some_and(|output| output.lines().any(|line| !line.trim().is_empty()));
                    if visible {
                        return;
                    }
                    let shown = std::process::Command::new("i3-msg")
                        .args(["-q", "[class=\"pibot-launcher\"] scratchpad show"])
                        .status()
                        .map(|status| status.success())
                        .unwrap_or(false);
                    if shown {
                        for _ in 0..10 {
                            std::thread::sleep(std::time::Duration::from_millis(30));
                            if let Some(id) = launcher_window_id_visible() {
                                let _ = std::process::Command::new("xdotool")
                                    .args(["windowactivate", &id])
                                    .status();
                                break;
                            }
                        }
                    }
                    std::thread::sleep(std::time::Duration::from_millis(100));
                }
            });
    }
}
