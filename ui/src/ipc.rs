use super::*;
#[cfg(unix)]
use std::path::PathBuf;

#[cfg(unix)]
pub(crate) fn socket_path() -> PathBuf {
    if let Ok(path) = std::env::var("BOT_LAUNCHER_SOCKET") {
        if !path.trim().is_empty() {
            return PathBuf::from(path);
        }
    }
    let base = std::env::var("HOME")
        .ok()
        .filter(|value| !value.trim().is_empty())
        .map(|home| PathBuf::from(home).join(".cache"))
        .unwrap_or_else(std::env::temp_dir);
    base.join("bot-launcher.sock")
}

#[cfg(unix)]
pub(crate) struct ControlListener {
    listener: std::os::unix::net::UnixListener,
}

#[cfg(windows)]
mod win32 {
    use std::ffi::c_void;

    pub type Handle = *mut c_void;
    pub const INVALID_HANDLE_VALUE: Handle = -1isize as Handle;
    pub const PIPE_ACCESS_DUPLEX: u32 = 0x0000_0003;
    pub const PIPE_TYPE_BYTE: u32 = 0x0000_0000;
    pub const PIPE_READMODE_BYTE: u32 = 0x0000_0000;
    pub const PIPE_WAIT: u32 = 0x0000_0000;
    pub const PIPE_REJECT_REMOTE_CLIENTS: u32 = 0x0000_0008;
    pub const PIPE_UNLIMITED_INSTANCES: u32 = 255;
    pub const GENERIC_WRITE: u32 = 0x4000_0000;
    pub const OPEN_EXISTING: u32 = 3;
    pub const ERROR_FILE_NOT_FOUND: u32 = 2;
    pub const ERROR_ALREADY_EXISTS: u32 = 183;
    pub const ERROR_PIPE_CONNECTED: u32 = 535;

    #[link(name = "kernel32")]
    unsafe extern "system" {
        pub fn GetCurrentProcessId() -> u32;
        pub fn ProcessIdToSessionId(dwProcessId: u32, pSessionId: *mut u32) -> i32;
        pub fn CreateMutexW(
            lpMutexAttributes: *mut c_void,
            bInitialOwner: i32,
            lpName: *const u16,
        ) -> Handle;
        pub fn CloseHandle(hObject: Handle) -> i32;
        pub fn GetLastError() -> u32;
        pub fn CreateNamedPipeW(
            lpName: *const u16,
            dwOpenMode: u32,
            dwPipeMode: u32,
            nMaxInstances: u32,
            nOutBufferSize: u32,
            nInBufferSize: u32,
            nDefaultTimeOut: u32,
            lpSecurityAttributes: *mut c_void,
        ) -> Handle;
        pub fn ConnectNamedPipe(hNamedPipe: Handle, lpOverlapped: *mut c_void) -> i32;
        pub fn DisconnectNamedPipe(hNamedPipe: Handle) -> i32;
        pub fn ReadFile(
            hFile: Handle,
            lpBuffer: *mut u8,
            nNumberOfBytesToRead: u32,
            lpNumberOfBytesRead: *mut u32,
            lpOverlapped: *mut c_void,
        ) -> i32;
        pub fn WriteFile(
            hFile: Handle,
            lpBuffer: *const u8,
            nNumberOfBytesToWrite: u32,
            lpNumberOfBytesWritten: *mut u32,
            lpOverlapped: *mut c_void,
        ) -> i32;
        pub fn CreateFileW(
            lpFileName: *const u16,
            dwDesiredAccess: u32,
            dwShareMode: u32,
            lpSecurityAttributes: *mut c_void,
            dwCreationDisposition: u32,
            dwFlagsAndAttributes: u32,
            hTemplateFile: Handle,
        ) -> Handle;
        pub fn WaitNamedPipeW(lpNamedPipeName: *const u16, nTimeOut: u32) -> i32;
    }

    pub fn wide(value: &str) -> Vec<u16> {
        value.encode_utf16().chain(std::iter::once(0)).collect()
    }

    pub fn session_id() -> u32 {
        let mut sid = 0u32;
        let ok = unsafe { ProcessIdToSessionId(GetCurrentProcessId(), &mut sid) };
        if ok == 0 {
            0
        } else {
            sid
        }
    }

    pub fn pipe_name(sid: u32) -> Vec<u16> {
        if let Ok(custom) = std::env::var("BOT_LAUNCHER_SOCKET") {
            if !custom.trim().is_empty() {
                return wide(custom.trim());
            }
        }
        wide(&format!(r"\\.\pipe\bot-launcher-ui-{sid}"))
    }
}

#[cfg(windows)]
pub(crate) struct ControlListener {
    mutex: win32::Handle,
    pipe_name: Vec<u16>,
}

#[cfg(windows)]
unsafe impl Send for ControlListener {}

#[cfg(windows)]
impl Drop for ControlListener {
    fn drop(&mut self) {
        unsafe {
            win32::CloseHandle(self.mutex);
        }
    }
}

#[cfg(not(any(unix, windows)))]
pub(crate) struct ControlListener;

pub(crate) fn claim_control_listener() -> Result<Option<ControlListener>, String> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        use std::os::unix::net::{UnixListener, UnixStream};
        let path = socket_path();
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)
                .map_err(|error| format!("无法创建 launcher 控制目录: {error}"))?;
        }
        if path.exists() {
            if UnixStream::connect(&path).is_ok() {
                return Ok(None);
            }
            let _ = std::fs::remove_file(&path);
        }
        let listener = match UnixListener::bind(&path) {
            Ok(listener) => listener,
            Err(error) if error.kind() == std::io::ErrorKind::AddrInUse => return Ok(None),
            Err(error) => {
                return Err(format!(
                    "无法绑定 launcher 控制 socket {}: {error}",
                    path.display()
                ))
            }
        };
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600))
            .map_err(|error| format!("设置 launcher 控制 socket 权限失败: {error}"))?;
        Ok(Some(ControlListener { listener }))
    }
    #[cfg(windows)]
    {
        let sid = win32::session_id();
        let mutex_name = win32::wide(&format!("Local\\bot-launcher-ui-{sid}"));
        let handle = unsafe {
            win32::CreateMutexW(std::ptr::null_mut(), 0, mutex_name.as_ptr())
        };
        if handle.is_null() {
            return Err(format!(
                "创建 launcher 单实例锁失败 (error {})",
                unsafe { win32::GetLastError() }
            ));
        }
        if unsafe { win32::GetLastError() } == win32::ERROR_ALREADY_EXISTS {
            unsafe {
                win32::CloseHandle(handle);
            }
            return Ok(None);
        }
        Ok(Some(ControlListener {
            mutex: handle,
            pipe_name: win32::pipe_name(sid),
        }))
    }
    #[cfg(not(any(unix, windows)))]
    {
        Ok(Some(ControlListener))
    }
}

pub(crate) fn parse_control_action(raw: &str) -> Result<ControlAction, String> {
    match raw.trim() {
        "toggle-quick" | "toggle" => Ok(ControlAction::ToggleQuick),
        "show-quick" | "quick" => Ok(ControlAction::ShowQuick),
        "show-full" | "full" => Ok(ControlAction::ShowFull),
        "new-quick" | "new" => Ok(ControlAction::NewQuick),
        "show-settings" | "settings" => Ok(ControlAction::ShowSettings),
        "show-pet" | "pet-show" => Ok(ControlAction::ShowPet),
        "hide-pet" | "pet-hide" => Ok(ControlAction::HidePet),
        "toggle-pet" | "pet" => Ok(ControlAction::TogglePet),
        "hide" => Ok(ControlAction::Hide),
        "quit" | "exit" => Ok(ControlAction::Quit),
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
        ControlAction::ShowPet => "show-pet",
        ControlAction::HidePet => "hide-pet",
        ControlAction::TogglePet => "toggle-pet",
        ControlAction::Hide => "hide",
        ControlAction::Quit => "quit",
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

#[cfg(windows)]
pub(crate) fn send_control(request: &ControlRequest) -> Result<(), String> {
    let name = win32::pipe_name(win32::session_id());
    let line = encode_request(request);
    unsafe {
        let _ = win32::WaitNamedPipeW(name.as_ptr(), 200);
        let handle = win32::CreateFileW(
            name.as_ptr(),
            win32::GENERIC_WRITE,
            0,
            std::ptr::null_mut(),
            win32::OPEN_EXISTING,
            0,
            std::ptr::null_mut(),
        );
        if handle == win32::INVALID_HANDLE_VALUE {
            let error = win32::GetLastError();
            return Err(format!("无法连接 launcher 控制管道 (error {error})"));
        }
        let mut written = 0u32;
        let ok = win32::WriteFile(
            handle,
            line.as_ptr(),
            line.len() as u32,
            &mut written,
            std::ptr::null_mut(),
        );
        win32::CloseHandle(handle);
        if ok == 0 || written as usize != line.len() {
            return Err("写入控制命令失败".into());
        }
    }
    Ok(())
}

#[cfg(not(any(unix, windows)))]
pub(crate) fn send_control(_request: &ControlRequest) -> Result<(), String> {
    Err("当前平台未启用 launcher 控制通道".into())
}

#[cfg(unix)]
pub(crate) fn spawn_listener(listener: ControlListener, events: Sender<Event>) {
    use std::io::{BufRead, BufReader};

    let _ = std::thread::Builder::new()
        .name("bot-launcher-ctl".into())
        .spawn(move || {
            for stream in listener.listener.incoming() {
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

#[cfg(windows)]
pub(crate) fn spawn_listener(listener: ControlListener, events: Sender<Event>) {
    use std::ffi::c_void;

    let _ = std::thread::Builder::new()
        .name("bot-launcher-ctl".into())
        .spawn(move || {
            loop {
                let handle = unsafe {
                    win32::CreateNamedPipeW(
                        listener.pipe_name.as_ptr(),
                        win32::PIPE_ACCESS_DUPLEX,
                        win32::PIPE_TYPE_BYTE
                            | win32::PIPE_READMODE_BYTE
                            | win32::PIPE_WAIT
                            | win32::PIPE_REJECT_REMOTE_CLIENTS,
                        win32::PIPE_UNLIMITED_INSTANCES,
                        1024,
                        1024,
                        0,
                        std::ptr::null_mut(),
                    )
                };
                if handle == win32::INVALID_HANDLE_VALUE {
                    let error = unsafe { win32::GetLastError() };
                    if error == win32::ERROR_FILE_NOT_FOUND {
                        std::thread::sleep(std::time::Duration::from_millis(20));
                        continue;
                    }
                    eprintln!("bot-launcher-ui: 创建控制管道失败 (error {error})");
                    break;
                }
                let connected = unsafe {
                    win32::ConnectNamedPipe(handle, std::ptr::null_mut::<c_void>())
                };
                let connected = connected != 0
                    || unsafe { win32::GetLastError() } == win32::ERROR_PIPE_CONNECTED;
                if !connected {
                    unsafe {
                        win32::CloseHandle(handle);
                    }
                    continue;
                }
                let mut buffer = [0u8; 1024];
                let mut read = 0u32;
                let _ = unsafe {
                    win32::ReadFile(
                        handle,
                        buffer.as_mut_ptr(),
                        buffer.len() as u32,
                        &mut read,
                        std::ptr::null_mut(),
                    )
                };
                unsafe {
                    win32::DisconnectNamedPipe(handle);
                    win32::CloseHandle(handle);
                }
                if read > 0 {
                    let line = String::from_utf8_lossy(&buffer[..read as usize]);
                    if let Some(request) = decode_request(&line) {
                        let _ = events.send(Event::Control(request));
                    }
                }
            }
        });
}

#[cfg(not(any(unix, windows)))]
pub(crate) fn spawn_listener(_listener: ControlListener, _events: Sender<Event>) {}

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
pub(crate) fn i3_session() -> bool {
    std::env::var("XDG_CURRENT_DESKTOP")
        .map(|value| value.to_ascii_lowercase().contains("i3"))
        .unwrap_or(false)
        || std::env::var_os("I3SOCK").is_some_and(|value| !value.is_empty())
}

#[cfg(target_os = "linux")]
fn launcher_window_id_visible() -> Option<String> {
    xdotool_output(&["search", "--onlyvisible", "--class", "^bot-launcher-ui$"])?
        .lines()
        .map(str::trim)
        .find(|line| !line.is_empty())
        .map(str::to_string)
}

#[cfg(target_os = "linux")]
fn launcher_window_id_any() -> Option<String> {
    xdotool_output(&["search", "--class", "^bot-launcher-ui$"])?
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
    if let Some(id) = launcher_window_id_visible() {
        let _ = std::process::Command::new("xdotool")
            .args(["windowraise", &id])
            .status();
        let _ = std::process::Command::new("xdotool")
            .args(["windowactivate", &id])
            .status();
        return true;
    }
    if i3_session() {
        let _ = std::process::Command::new("i3-msg")
            .args(["-q", "[class=\"bot-launcher-ui\"] scratchpad show"])
            .status();
        for _ in 0..12 {
            std::thread::sleep(std::time::Duration::from_millis(25));
            if launcher_window_id_visible().is_some() {
                return true;
            }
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

#[cfg(target_os = "linux")]
fn pet_bounds_at(cursor_x: i32, cursor_y: i32) -> Option<(i32, i32, i32, i32)> {
    let output = xdotool_output(&[
        "search",
        "--onlyvisible",
        "--class",
        "^bot-launcher-pet$",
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

#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
fn fallback_pet_rect(screen_w: i32, screen_h: i32, scale: f32) -> (i32, i32, i32, i32) {
    let width = (crate::pet::state::PET_WINDOW_W * scale).round() as i32;
    let height = (crate::pet::state::PET_WINDOW_H * scale).round() as i32;
    let margin = (crate::pet::state::PET_MARGIN * scale).round() as i32;
    (
        screen_w - margin - width,
        screen_h - margin - height,
        width,
        height,
    )
}

#[cfg(target_os = "linux")]
fn place_window_x11(
    id: String,
    quick: bool,
    scale: f32,
    full_size: (f32, f32),
    quick_size: (f32, f32),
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
        (quick_size.0 * scale).round() as i32
    } else {
        (full_size.0 * scale).round() as i32
    };
    let expected_h = if quick {
        (quick_size.1 * scale).round() as i32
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
        let pet = pet_bounds_at(cursor_x, cursor_y)
            .or_else(|| Some(fallback_pet_rect(screen_w, screen_h, scale)));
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
    quick_size: (f32, f32),
    full_origin: Option<(i32, i32)>,
) {
    #[cfg(target_os = "linux")]
    {
        let quick = mode == WindowMode::Quick;
        let _ = std::thread::Builder::new()
            .name("bot-launcher-geometry".into())
            .spawn(move || {
                for _ in 0..20 {
                    std::thread::sleep(std::time::Duration::from_millis(40));
                    if let Some(id) = launcher_window_id_visible() {
                        place_window_x11(id, quick, scale, full_size, quick_size, full_origin);
                        break;
                    }
                }
            });
    }
    #[cfg(not(target_os = "linux"))]
    {
        let _ = (mode, scale, full_size, quick_size, full_origin);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fallback_pet_rect_stays_in_bottom_right() {
        let (x, y, w, h) = fallback_pet_rect(1280, 800, 1.0);
        assert_eq!((w, h), (140, 112));
        assert_eq!((x, y), (1118, 666));
    }

    #[test]
    fn control_protocol_roundtrip_parses_modes_and_sessions() {
        assert_eq!(parse_control_action("toggle").unwrap(), ControlAction::ToggleQuick);
        assert_eq!(parse_control_action("show-quick").unwrap(), ControlAction::ShowQuick);
        assert_eq!(parse_control_action("show-full").unwrap(), ControlAction::ShowFull);
        assert_eq!(parse_control_action("new").unwrap(), ControlAction::NewQuick);
        assert_eq!(parse_control_action("settings").unwrap(), ControlAction::ShowSettings);
        assert_eq!(parse_control_action("show-pet").unwrap(), ControlAction::ShowPet);
        assert_eq!(parse_control_action("hide-pet").unwrap(), ControlAction::HidePet);
        assert_eq!(parse_control_action("toggle-pet").unwrap(), ControlAction::TogglePet);
        assert_eq!(parse_control_action("hide").unwrap(), ControlAction::Hide);
        assert_eq!(parse_control_action("quit").unwrap(), ControlAction::Quit);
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
            .name("bot-launcher-reveal".into())
            .spawn(|| {
                std::thread::sleep(std::time::Duration::from_millis(250));
                for _ in 0..10 {
                    let visible = xdotool_output(&[
                        "search",
                        "--onlyvisible",
                        "--class",
                        "^bot-launcher-ui$",
                    ])
                    .is_some_and(|output| output.lines().any(|line| !line.trim().is_empty()));
                    if visible {
                        return;
                    }
                    let shown = i3_session()
                        && std::process::Command::new("i3-msg")
                            .args(["-q", "[class=\"bot-launcher-ui\"] scratchpad show"])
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
                    } else if !i3_session() && reveal_launcher_x11() {
                        return;
                    }
                    std::thread::sleep(std::time::Duration::from_millis(100));
                }
            });
    }
}
