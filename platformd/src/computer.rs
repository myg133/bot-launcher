//! X11 desktop automation helpers backed by xdotool/xwininfo/ImageMagick.
//!
//! All commands are executed as direct child processes (never through a shell)
//! with bounded timeouts.

use crate::platform::{self, PlatformKind};
use serde_json::{json, Value};
use std::collections::HashMap;
use std::path::Path;
use std::process::Stdio;
use std::sync::{LazyLock, Mutex};
use std::time::{Duration, Instant};

#[derive(Clone, Debug)]
pub struct WindowInfo {
    pub id: String,
    pub name: String,
    pub wm_class: String,
    pub wm_instance: String,
    pub app_id: String,
    pub pid: Option<i64>,
    pub active: bool,
    pub minimized: bool,
    pub x: i64,
    pub y: i64,
    pub width: i64,
    pub height: i64,
}

impl WindowInfo {
    pub fn geometry(&self) -> Value {
        json!({"x": self.x, "y": self.y, "width": self.width, "height": self.height})
    }

    pub fn to_json(&self) -> Value {
        json!({
            "id": self.id,
            "name": self.name,
            "class": self.wm_class,
            "appId": self.app_id,
            "pid": self.pid,
            "active": self.active,
            "minimized": self.minimized,
            "geometry": self.geometry(),
        })
    }

    /// Identifiers accepted for app rules and app targeting (all lowercase).
    pub fn target_keys(&self) -> Vec<String> {
        let mut keys = Vec::new();
        for value in [
            &self.app_id,
            &self.wm_class,
            &self.wm_instance,
            &self.name,
            &self.id,
        ] {
            let normalized = value.trim().to_ascii_lowercase();
            if !normalized.is_empty() && !keys.contains(&normalized) {
                keys.push(normalized);
            }
        }
        keys
    }
}

#[derive(Clone, Copy)]
pub struct WindowTarget<'a> {
    pub window_id: Option<&'a str>,
    pub title: Option<&'a str>,
    pub app: Option<&'a str>,
}

impl<'a> WindowTarget<'a> {
    pub fn is_empty(&self) -> bool {
        self.window_id
            .map(str::trim)
            .filter(|value| !value.is_empty())
            .is_none()
            && self
                .title
                .map(str::trim)
                .filter(|value| !value.is_empty())
                .is_none()
            && self
                .app
                .map(str::trim)
                .filter(|value| !value.is_empty())
                .is_none()
    }
}

pub struct UiTreeQuery<'a> {
    pub filter: Option<&'a str>,
    pub max_nodes: Option<usize>,
    pub app: Option<&'a str>,
    pub window_id: Option<&'a str>,
    pub title: Option<&'a str>,
    pub depth: Option<usize>,
}

pub struct ScreenshotRequest<'a> {
    pub path: &'a Path,
    pub window_id: Option<&'a str>,
    pub title: Option<&'a str>,
    pub app: Option<&'a str>,
    pub region: Option<(i64, i64, u32, u32)>,
    pub run_id: Option<&'a str>,
}

#[derive(Clone, Debug)]
pub struct ResolvedPointer {
    pub x: i64,
    pub y: i64,
    pub to: Option<(i64, i64)>,
    pub screenshot_id: Option<String>,
    pub origin: Option<(i64, i64)>,
    pub width: Option<u32>,
    pub height: Option<u32>,
}

#[derive(Clone, Debug)]
struct ScreenshotRecord {
    run_id: String,
    width: u32,
    height: u32,
    origin_x: i64,
    origin_y: i64,
    created_at: Instant,
}

static SCREENSHOT_REGISTRY: LazyLock<Mutex<HashMap<String, ScreenshotRecord>>> =
    LazyLock::new(|| Mutex::new(HashMap::new()));

const SCREENSHOT_TTL_SECS: u64 = 300;

fn register_screenshot(
    run_id: Option<&str>,
    width: u32,
    height: u32,
    origin_x: i64,
    origin_y: i64,
) -> String {
    let id = format!("shot_{}", uuid::Uuid::new_v4().simple());
    let run_key = run_id.unwrap_or("").trim().to_string();
    let record = ScreenshotRecord {
        run_id: run_key.clone(),
        width,
        height,
        origin_x,
        origin_y,
        created_at: Instant::now(),
    };
    if let Ok(mut registry) = SCREENSHOT_REGISTRY.lock() {
        let now = Instant::now();
        registry.retain(|_, item| now.duration_since(item.created_at).as_secs() <= SCREENSHOT_TTL_SECS);
        if !run_key.is_empty() {
            registry.retain(|_, item| item.run_id != run_key);
        }
        if registry.len() >= 128 {
            if let Some(oldest) = registry
                .iter()
                .min_by_key(|(_, item)| item.created_at)
                .map(|(key, _)| key.clone())
            {
                registry.remove(&oldest);
            }
        }
        registry.insert(id.clone(), record);
    }
    id
}

pub fn invalidate_screenshots(run_id: &str) {
    let run_key = run_id.trim();
    if run_key.is_empty() {
        return;
    }
    if let Ok(mut registry) = SCREENSHOT_REGISTRY.lock() {
        registry.retain(|_, item| item.run_id != run_key);
    }
}

pub fn resolve_pointer(
    run_id: &str,
    screenshot_id: Option<&str>,
    x: i64,
    y: i64,
    to: Option<(i64, i64)>,
) -> Result<ResolvedPointer, String> {
    let Some(raw_id) = screenshot_id.map(str::trim).filter(|value| !value.is_empty()) else {
        if x < 0 || y < 0 || x > 100_000 || y > 100_000 {
            return Err("鼠标坐标超出允许范围（0–100000）".into());
        }
        if let Some((to_x, to_y)) = to {
            if to_x < 0 || to_y < 0 || to_x > 100_000 || to_y > 100_000 {
                return Err("拖拽终点坐标超出允许范围（0–100000）".into());
            }
        }
        return Ok(ResolvedPointer {
            x,
            y,
            to,
            screenshot_id: None,
            origin: None,
            width: None,
            height: None,
        });
    };
    let record = {
        let Ok(registry) = SCREENSHOT_REGISTRY.lock() else {
            return Err("截图状态不可用，请重新截图".into());
        };
        registry.get(raw_id).cloned()
    };
    let Some(record) = record else {
        return Err("截图已失效或不存在，请重新调用 screenshot".into());
    };
    if record.created_at.elapsed().as_secs() > SCREENSHOT_TTL_SECS {
        return Err("截图已过期，请重新调用 screenshot".into());
    }
    if !record.run_id.is_empty() && record.run_id != run_id.trim() {
        return Err("该截图不属于当前运行，请重新截图".into());
    }
    if x < 0 || y < 0 || x >= record.width as i64 || y >= record.height as i64 {
        return Err(format!(
            "坐标 ({x}, {y}) 超出截图范围（{}x{}），请使用 screenshot 返回的截图内坐标",
            record.width, record.height
        ));
    }
    let translated_to = if let Some((to_x, to_y)) = to {
        if to_x < 0 || to_y < 0 || to_x >= record.width as i64 || to_y >= record.height as i64 {
            return Err(format!(
                "拖拽终点 ({to_x}, {to_y}) 超出截图范围（{}x{}）",
                record.width, record.height
            ));
        }
        Some((record.origin_x + to_x, record.origin_y + to_y))
    } else {
        None
    };
    Ok(ResolvedPointer {
        x: record.origin_x + x,
        y: record.origin_y + y,
        to: translated_to,
        screenshot_id: Some(raw_id.to_string()),
        origin: Some((record.origin_x, record.origin_y)),
        width: Some(record.width),
        height: Some(record.height),
    })
}

fn require_display() -> Result<String, String> {
    std::env::var("DISPLAY")
        .ok()
        .filter(|value| !value.trim().is_empty())
        .ok_or_else(|| "当前环境没有可用的 X11 DISPLAY".to_string())
}

fn require_x11_backend(action: &str) -> Result<(), String> {
    if platform::current() != PlatformKind::Linux {
        return Err(format!(
            "当前平台不支持原生 X11 桌面操作（{action}）；请在 macOS/Windows/Wayland 配置 PIBOT_COMPUTER_ADAPTER_CMD 桌面适配器"
        ));
    }
    if std::env::var("DISPLAY")
        .map(|value| value.trim().is_empty())
        .unwrap_or(true)
        || !platform::command_exists("xdotool")
    {
        return Err(format!(
            "当前 Linux 桌面没有可用 X11/xdotool（{action}）；Wayland 或其他后端请配置 PIBOT_COMPUTER_ADAPTER_CMD"
        ));
    }
    Ok(())
}

pub fn stub_backend_name() -> Option<String> {
    stub_backend()
}

pub async fn adapter_raw_call(
    action: &str,
    args: Value,
    timeout: Duration,
) -> Result<Option<Value>, String> {
    computer_adapter_call(action, args, timeout).await
}

fn adapter_command() -> Option<Vec<String>> {
    let raw = std::env::var("PIBOT_COMPUTER_ADAPTER_CMD").ok()?;
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    let tokens = platform::split_command_line(trimmed).ok()?;
    if tokens.is_empty() {
        None
    } else {
        Some(tokens)
    }
}

async fn computer_adapter_call(
    action: &str,
    args: Value,
    timeout: Duration,
) -> Result<Option<Value>, String> {
    let Some(tokens) = adapter_command() else {
        return Ok(None);
    };
    let mut payload = match args {
        Value::Object(map) => Value::Object(map),
        other => json!({ "value": other }),
    };
    if let Some(object) = payload.as_object_mut() {
        object.insert("action".into(), json!(action));
    }
    let mut command = tokio::process::Command::new(&tokens[0]);
    command
        .args(&tokens[1..])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    let mut child = command
        .spawn()
        .map_err(|error| format!("无法启动桌面适配器 {}: {error}", tokens[0]))?;
    if let Some(mut stdin) = child.stdin.take() {
        use tokio::io::AsyncWriteExt;
        let bytes = serde_json::to_vec(&payload)
            .map_err(|error| format!("序列化桌面适配器请求失败: {error}"))?;
        let _ = stdin.write_all(&bytes).await;
        let _ = stdin.shutdown().await;
    }
    let output = tokio::time::timeout(timeout, child.wait_with_output())
        .await
        .map_err(|_| "桌面适配器执行超时".to_string())?
        .map_err(|error| format!("等待桌面适配器失败: {error}"))?;
    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        let message = stderr.trim();
        return Err(if message.is_empty() {
            format!("桌面适配器退出码 {:?}", output.status.code())
        } else {
            format!("桌面适配器失败: {message}")
        });
    }
    let stdout = String::from_utf8_lossy(&output.stdout);
    let mut parsed = serde_json::from_str::<Value>(stdout.trim()).ok();
    if parsed.is_none() {
        for line in stdout.lines().rev() {
            let line = line.trim();
            if line.is_empty() {
                continue;
            }
            if let Ok(value) = serde_json::from_str::<Value>(line) {
                parsed = Some(value);
                break;
            }
        }
    }
    let Some(value) = parsed else {
        return Err("桌面适配器未返回合法 JSON".into());
    };
    if value.get("ok").and_then(Value::as_bool) == Some(false) {
        let message = value
            .get("error")
            .and_then(Value::as_str)
            .unwrap_or("桌面适配器返回失败");
        return Err(message.to_string());
    }
    Ok(Some(value))
}

fn powershell_quote(value: &str) -> String {
    format!("'{}'", value.replace('\'', "''"))
}

fn windows_screenshot_script(path: &Path) -> String {
    format!(
        "Add-Type -AssemblyName System.Windows.Forms; \
         Add-Type -AssemblyName System.Drawing; \
         $b=[System.Windows.Forms.Screen]::PrimaryScreen.Bounds; \
         $bmp=New-Object System.Drawing.Bitmap $b.Width,$b.Height; \
         $g=[System.Drawing.Graphics]::FromImage($bmp); \
         $g.CopyFromScreen($b.Location,[System.Drawing.Point]::Empty,$b.Size); \
         $bmp.Save({}, [System.Drawing.Imaging.ImageFormat]::Png); \
         $g.Dispose(); $bmp.Dispose()",
        powershell_quote(&path.to_string_lossy())
    )
}

fn macos_keys_script(keys: Option<&str>, text: Option<&str>) -> Result<String, String> {
    let mut statements = Vec::new();
    if let Some(text) = text.filter(|value| !value.is_empty()) {
        let escaped = text.replace('\\', "\\\\").replace('"', "\\\"");
        statements.push(format!(
            "tell application \"System Events\" to keystroke \"{escaped}\""
        ));
    }
    if let Some(sequence) = keys.map(str::trim).filter(|value| !value.is_empty()) {
        let tokens: Vec<&str> = sequence.split_whitespace().collect();
        if tokens.is_empty() || tokens.len() > 32 {
            return Err("keys 应为 1–32 个按键组合".into());
        }
        for token in tokens {
            let parts: Vec<&str> = token.split('+').filter(|part| !part.is_empty()).collect();
            let key = parts.last().copied().unwrap_or("");
            let mut modifiers: Vec<&str> = Vec::new();
            for part in parts.iter().take(parts.len().saturating_sub(1)) {
                match part.to_ascii_lowercase().as_str() {
                    "ctrl" | "control" => modifiers.push("control down"),
                    "alt" | "option" => modifiers.push("option down"),
                    "cmd" | "command" | "meta" => modifiers.push("command down"),
                    "shift" => modifiers.push("shift down"),
                    other => return Err(format!("不支持的 macOS 修饰键: {other}")),
                }
            }
            let using = if modifiers.is_empty() {
                String::new()
            } else {
                format!(" using {{{}}}", modifiers.join(", "))
            };
            let lower = key.to_ascii_lowercase();
            let key_code = match lower.as_str() {
                "return" | "enter" => Some(36),
                "tab" => Some(48),
                "space" => Some(49),
                "delete" | "backspace" => Some(51),
                "escape" | "esc" => Some(53),
                "left" => Some(123),
                "right" => Some(124),
                "down" => Some(125),
                "up" => Some(126),
                _ => None,
            };
            if let Some(code) = key_code {
                if using.is_empty() {
                    statements.push(format!(
                        "tell application \"System Events\" to key code {code}"
                    ));
                } else {
                    statements.push(format!(
                        "tell application \"System Events\" to key code {code}{using}"
                    ));
                }
            } else if key.chars().count() == 1 {
                let escaped = key.replace('\\', "\\\\").replace('"', "\\\"");
                statements.push(format!(
                    "tell application \"System Events\" to keystroke \"{escaped}\"{using}"
                ));
            } else {
                return Err(format!("不支持的 macOS 按键: {key}"));
            }
        }
    }
    if statements.is_empty() {
        return Err("keys 和 text 至少提供一个".into());
    }
    Ok(statements.join("\n"))
}

fn windows_sendkeys_sequence(keys: Option<&str>, text: Option<&str>) -> Result<String, String> {
    let mut out = String::new();
    if let Some(text) = text.filter(|value| !value.is_empty()) {
        for ch in text.chars() {
            match ch {
                '+' => out.push_str("{+}"),
                '^' => out.push_str("{^}"),
                '%' => out.push_str("{%}"),
                '~' => out.push_str("{~}"),
                '(' => out.push_str("{()}"),
                ')' => out.push_str("{)}"),
                '{' => out.push_str("{{}"),
                '}' => out.push_str("{}}"),
                _ => out.push(ch),
            }
        }
    }
    if let Some(sequence) = keys.map(str::trim).filter(|value| !value.is_empty()) {
        let tokens: Vec<&str> = sequence.split_whitespace().collect();
        if tokens.is_empty() || tokens.len() > 32 {
            return Err("keys 应为 1–32 个按键组合".into());
        }
        for token in tokens {
            let parts: Vec<&str> = token.split('+').filter(|part| !part.is_empty()).collect();
            let key = parts.last().copied().unwrap_or("");
            let mut modifier_prefix = String::new();
            for part in parts.iter().take(parts.len().saturating_sub(1)) {
                match part.to_ascii_lowercase().as_str() {
                    "ctrl" | "control" => modifier_prefix.push('^'),
                    "alt" | "option" => modifier_prefix.push('%'),
                    "shift" => modifier_prefix.push('+'),
                    other => return Err(format!("不支持的 Windows 修饰键: {other}")),
                }
            }
            let lower = key.to_ascii_lowercase();
            let mapped = match lower.as_str() {
                "return" | "enter" => "{ENTER}",
                "tab" => "{TAB}",
                "space" => " ",
                "delete" | "backspace" => "{BACKSPACE}",
                "escape" | "esc" => "{ESC}",
                "left" => "{LEFT}",
                "right" => "{RIGHT}",
                "up" => "{UP}",
                "down" => "{DOWN}",
                "home" => "{HOME}",
                "end" => "{END}",
                other if other.chars().count() == 1 => key,
                _ => return Err(format!("不支持的 Windows 按键: {key}")),
            };
            out.push_str(&modifier_prefix);
            out.push_str(mapped);
        }
    }
    if out.is_empty() {
        return Err("keys 和 text 至少提供一个".into());
    }
    Ok(out)
}

fn stub_backend() -> Option<String> {
    std::env::var("PIBOT_COMPUTER_BACKEND")
        .ok()
        .filter(|value| {
            matches!(
                value.as_str(),
                "stub" | "wayland-stub" | "macos-stub" | "windows-stub"
            )
        })
}

fn binary_exists(name: &str) -> bool {
    platform::command_exists(name)
}

pub fn detect_backends() -> Value {
    let platform = platform::current();
    let adapter_configured = adapter_command().is_some();
    let x11_available = platform == PlatformKind::Linux
        && std::env::var("DISPLAY").map(|v| !v.trim().is_empty()).unwrap_or(false)
        && binary_exists("xdotool");
    let wayland_available = platform == PlatformKind::Linux
        && std::env::var("WAYLAND_DISPLAY").map(|v| !v.trim().is_empty()).unwrap_or(false)
        && (binary_exists("grim") || adapter_configured);
    let stub = stub_backend();
    let backend_override = std::env::var("PIBOT_COMPUTER_BACKEND")
        .ok()
        .filter(|value| !value.trim().is_empty());
    let active = stub.unwrap_or_else(|| {
        if adapter_configured || backend_override.as_deref() == Some("adapter") {
            return "adapter".to_string();
        }
        match platform {
            PlatformKind::Linux if x11_available => "x11".into(),
            PlatformKind::Linux if wayland_available => "wayland".into(),
            PlatformKind::MacOs => "macos".into(),
            PlatformKind::Windows => "windows".into(),
            _ => "unavailable".into(),
        }
    });
    json!({
        "platform": platform.as_str(),
        "backends": [
            {"id": "x11", "platform": "linux-x11", "available": x11_available, "tools": ["xdotool", "import"]},
            {"id": "wayland", "platform": "linux-wayland", "available": wayland_available, "tools": ["grim", "ydotool"], "adapterAvailable": adapter_configured},
            {"id": "macos", "platform": "macos", "available": platform == PlatformKind::MacOs, "adapter": "osascript", "nativeActions": ["screenshot", "keys", "open_app", "open_file"], "adapterAvailable": adapter_configured},
            {"id": "windows", "platform": "windows", "available": platform == PlatformKind::Windows, "adapter": "powershell", "nativeActions": ["screenshot", "keys", "open_app", "open_file"], "adapterAvailable": adapter_configured},
            {"id": "adapter", "platform": platform.as_str(), "available": adapter_configured, "env": "PIBOT_COMPUTER_ADAPTER_CMD", "contract": "stdin JSON {action,...} → stdout JSON {ok,...}"},
            {"id": "stub", "platform": "local-test", "available": true, "env": "PIBOT_COMPUTER_BACKEND=stub"},
        ],
        "active": active
    })
}

async fn run_command(
    program: &str,
    args: &[String],
    timeout: Duration,
) -> Result<std::process::Output, String> {
    let mut command = tokio::process::Command::new(program);
    command
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    let output = tokio::time::timeout(timeout, command.output())
        .await
        .map_err(|_| format!("{program} 执行超时"))?
        .map_err(|error| format!("无法启动 {program}: {error}"))?;
    Ok(output)
}

fn output_error(program: &str, output: &std::process::Output) -> String {
    let stderr = String::from_utf8_lossy(&output.stderr);
    let message = stderr.trim();
    if message.is_empty() {
        format!("{program} 退出码 {:?}", output.status.code())
    } else {
        format!("{program} 执行失败: {message}")
    }
}

async fn active_window_id() -> Option<String> {
    let output = run_command("xdotool", &["getactivewindow".to_string()], Duration::from_secs(3)).await.ok()?;
    if !output.status.success() {
        return None;
    }
    let id = String::from_utf8_lossy(&output.stdout).trim().to_string();
    if id.is_empty() { None } else { Some(id) }
}

fn extract_quoted_values(line: &str) -> Vec<String> {
    line.split('"')
        .enumerate()
        .filter(|(index, _)| index % 2 == 1)
        .map(|(_, value)| value.replace("\\\"", "\"").replace("\\\\", "\\"))
        .collect()
}

async fn window_info_for_id(id: &str, active_id: Option<&str>) -> WindowInfo {
    let name_output = run_command(
        "xdotool",
        &["getwindowname".to_string(), id.to_string()],
        Duration::from_secs(3),
    )
    .await;
    let name = name_output
        .ok()
        .filter(|output| output.status.success())
        .map(|output| String::from_utf8_lossy(&output.stdout).trim().to_string())
        .unwrap_or_default();
    let geometry_output = run_command(
        "xdotool",
        &[
            "getwindowgeometry".to_string(),
            "--shell".to_string(),
            id.to_string(),
        ],
        Duration::from_secs(3),
    )
    .await;
    let mut x = 0i64;
    let mut y = 0i64;
    let mut width = 0i64;
    let mut height = 0i64;
    if let Ok(output) = geometry_output {
        if output.status.success() {
            let text = String::from_utf8_lossy(&output.stdout);
            for line in text.lines() {
                if let Some(value) = line.strip_prefix("X=") {
                    x = value.trim().parse().unwrap_or(0);
                } else if let Some(value) = line.strip_prefix("Y=") {
                    y = value.trim().parse().unwrap_or(0);
                } else if let Some(value) = line.strip_prefix("WIDTH=") {
                    width = value.trim().parse().unwrap_or(0);
                } else if let Some(value) = line.strip_prefix("HEIGHT=") {
                    height = value.trim().parse().unwrap_or(0);
                }
            }
        }
    }
    let mut wm_instance = String::new();
    let mut wm_class = String::new();
    let mut pid: Option<i64> = None;
    let mut minimized = false;
    if platform::command_exists("xprop") {
        let xprop_output = run_command(
            "xprop",
            &[
                "-id".to_string(),
                id.to_string(),
                "WM_CLASS".to_string(),
                "_NET_WM_PID".to_string(),
                "_NET_WM_STATE".to_string(),
            ],
            Duration::from_secs(3),
        )
        .await;
        if let Ok(output) = xprop_output {
            if output.status.success() {
                let text = String::from_utf8_lossy(&output.stdout);
                for line in text.lines() {
                    if line.starts_with("WM_CLASS") {
                        let values = extract_quoted_values(line);
                        if let Some(first) = values.first() {
                            wm_instance = first.trim().to_string();
                        }
                        if let Some(last) = values.last() {
                            wm_class = last.trim().to_string();
                        }
                    } else if line.starts_with("_NET_WM_PID") {
                        if let Some((_, value)) = line.split_once('=') {
                            pid = value.trim().parse::<i64>().ok();
                        }
                    } else if line.starts_with("_NET_WM_STATE") {
                        minimized = line.contains("_NET_WM_STATE_HIDDEN");
                    }
                }
            }
        }
    }
    let app_id = {
        let class_lower = wm_class.trim().to_ascii_lowercase();
        let instance_lower = wm_instance.trim().to_ascii_lowercase();
        if !class_lower.is_empty() {
            class_lower
        } else if !instance_lower.is_empty() {
            instance_lower
        } else {
            name.trim().to_ascii_lowercase()
        }
    };
    WindowInfo {
        id: id.to_string(),
        name,
        wm_class,
        wm_instance,
        app_id,
        pid,
        active: active_id == Some(id),
        minimized,
        x,
        y,
        width,
        height,
    }
}

pub async fn enumerate_windows() -> Result<Vec<WindowInfo>, String> {
    if stub_backend().is_some() {
        return Ok(Vec::new());
    }
    require_x11_backend("ui_tree")?;
    let args = vec![
        "search".to_string(),
        "--onlyvisible".to_string(),
        "--name".to_string(),
        ".*".to_string(),
    ];
    let output = run_command("xdotool", &args, Duration::from_secs(10)).await?;
    if !output.status.success() && output.stdout.is_empty() {
        return Err(output_error("xdotool", &output));
    }
    let stdout = String::from_utf8_lossy(&output.stdout);
    let ids: Vec<String> = stdout
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty())
        .take(200)
        .map(str::to_string)
        .collect();
    let active = active_window_id().await;
    let mut windows = Vec::with_capacity(ids.len());
    for id in ids {
        let info = window_info_for_id(&id, active.as_deref()).await;
        windows.push(info);
    }
    Ok(windows)
}

fn select_window_from(
    windows: &[WindowInfo],
    target: WindowTarget<'_>,
) -> Result<Option<WindowInfo>, String> {
    if target.is_empty() {
        return Ok(None);
    }
    if let Some(raw_id) = target.window_id.map(str::trim).filter(|value| !value.is_empty()) {
        if let Some(found) = windows.iter().find(|window| window.id == raw_id) {
            return Ok(Some(found.clone()));
        }
        return Err(format!("未找到窗口 id: {raw_id}"));
    }
    let app = target
        .app
        .map(|value| value.trim().to_ascii_lowercase())
        .filter(|value| !value.is_empty());
    let title = target
        .title
        .map(|value| value.trim().to_ascii_lowercase())
        .filter(|value| !value.is_empty());
    let mut matches: Vec<WindowInfo> = windows
        .iter()
        .filter(|window| {
            let app_ok = app.as_ref().is_none_or(|wanted| {
                window.app_id.eq_ignore_ascii_case(wanted)
                    || window.wm_class.eq_ignore_ascii_case(wanted)
                    || window.wm_instance.eq_ignore_ascii_case(wanted)
                    || window.name.to_ascii_lowercase().contains(wanted)
            });
            let title_ok = title
                .as_ref()
                .is_none_or(|wanted| window.name.to_ascii_lowercase().contains(wanted));
            app_ok && title_ok
        })
        .cloned()
        .collect();
    matches.sort_by_key(|window| if window.active { 0 } else { 1 });
    if let Some(found) = matches.into_iter().next() {
        return Ok(Some(found));
    }
    Err(format!(
        "未找到匹配的窗口（app={:?} title={:?}）",
        target.app, target.title
    ))
}

async fn window_target_is_hidden(target: WindowTarget<'_>) -> bool {
    if platform::current() != PlatformKind::Linux
        || std::env::var("DISPLAY").map(|value| value.trim().is_empty()).unwrap_or(true)
        || !platform::command_exists("xdotool")
    {
        return false;
    }
    if let Some(id) = target.window_id.map(str::trim).filter(|value| !value.is_empty()) {
        let output = run_command(
            "xdotool",
            &["getwindowname".to_string(), id.to_string()],
            Duration::from_secs(2),
        )
        .await;
        if let Ok(output) = output {
            if output.status.success() {
                return true;
            }
        }
    }
    if let Some(title) = target.title.map(str::trim).filter(|value| !value.is_empty()) {
        let output = run_command(
            "xdotool",
            &["search".to_string(), "--name".to_string(), title.to_string()],
            Duration::from_secs(2),
        )
        .await;
        if let Ok(output) = output {
            if output.status.success() && !output.stdout.is_empty() {
                return true;
            }
        }
    }
    if let Some(app) = target.app.map(str::trim).filter(|value| !value.is_empty()) {
        for flag in ["--class", "--name"] {
            let output = run_command(
                "xdotool",
                &["search".to_string(), flag.to_string(), app.to_string()],
                Duration::from_secs(2),
            )
            .await;
            if let Ok(output) = output {
                if output.status.success() && !output.stdout.is_empty() {
                    return true;
                }
            }
        }
    }
    false
}

pub async fn resolve_window_target(target: WindowTarget<'_>) -> Result<Option<WindowInfo>, String> {
    if target.is_empty() {
        return Ok(None);
    }
    if stub_backend().is_some() {
        return Ok(None);
    }
    require_x11_backend("window_target")?;
    let windows = enumerate_windows().await?;
    match select_window_from(&windows, target) {
        Ok(found) => Ok(found),
        Err(message) => {
            if window_target_is_hidden(target).await {
                Err(format!("WINDOW_TARGET_HIDDEN: {message}"))
            } else {
                Err(message)
            }
        }
    }
}

pub async fn focus_window_target(target: WindowTarget<'_>) -> Result<Option<Value>, String> {
    if target.is_empty() {
        return Ok(None);
    }
    if stub_backend().is_some() {
        return Ok(None);
    }
    if adapter_command().is_some() {
        let result = computer_adapter_call(
            "ui_action",
            json!({
                "windowAction": "activate",
                "action": "activate",
                "windowId": target.window_id,
                "title": target.title,
                "app": target.app,
            }),
            Duration::from_secs(15),
        )
        .await?;
        return Ok(result);
    }
    let Some(info) = resolve_window_target(target).await? else {
        return Ok(None);
    };
    let output = run_command(
        "xdotool",
        &[
            "windowactivate".to_string(),
            "--sync".to_string(),
            info.id.clone(),
        ],
        Duration::from_secs(5),
    )
    .await?;
    if !output.status.success() {
        let fallback = run_command(
            "xdotool",
            &["windowfocus".to_string(), info.id.clone()],
            Duration::from_secs(5),
        )
        .await?;
        if !fallback.status.success() {
            return Err(output_error("xdotool", &output));
        }
    }
    Ok(Some(json!({"ok": true, "backend": "x11", "action": "activate", "window": info.to_json()})))
}

fn parse_desktop_entry(path: &Path, running_keys: &[String]) -> Option<Value> {
    let text = std::fs::read_to_string(path).ok()?;
    let mut in_entry = false;
    let mut name = String::new();
    let mut exec = String::new();
    let mut startup_wm_class = String::new();
    let mut terminal = false;
    let mut no_display = false;
    let mut hidden = false;
    for raw in text.lines() {
        let line = raw.trim();
        if line.starts_with('[') {
            in_entry = line == "[Desktop Entry]";
            continue;
        }
        if !in_entry {
            continue;
        }
        let Some((key, value)) = line.split_once('=') else {
            continue;
        };
        match key.trim() {
            "Name" if name.is_empty() => name = value.trim().to_string(),
            "Exec" if exec.is_empty() => exec = value.trim().to_string(),
            "StartupWMClass" => startup_wm_class = value.trim().to_string(),
            "Terminal" => terminal = value.trim().eq_ignore_ascii_case("true"),
            "NoDisplay" => no_display = value.trim().eq_ignore_ascii_case("true"),
            "Hidden" => hidden = value.trim().eq_ignore_ascii_case("true"),
            _ => {}
        }
    }
    if name.is_empty() || exec.is_empty() || no_display || hidden {
        return None;
    }
    let id = path
        .file_stem()
        .map(|stem| stem.to_string_lossy().to_string())
        .unwrap_or_default();
    if id.is_empty() {
        return None;
    }
    let exec_tokens = platform::split_command_line(&exec).unwrap_or_default();
    let command_token = exec_tokens.first().cloned().unwrap_or_default();
    let command_name = Path::new(&command_token)
        .file_name()
        .map(|value| value.to_string_lossy().to_ascii_lowercase())
        .unwrap_or_else(|| command_token.to_ascii_lowercase());
    let running = running_keys.iter().any(|key| {
        key == &id.to_ascii_lowercase()
            || (!startup_wm_class.is_empty() && key == &startup_wm_class.to_ascii_lowercase())
            || (!command_name.is_empty() && key == &command_name)
            || key == &name.to_ascii_lowercase()
    });
    Some(json!({
        "id": id,
        "name": name,
        "command": command_token,
        "terminal": terminal,
        "running": running,
        "startupWmClass": startup_wm_class,
    }))
}

fn list_desktop_applications(running_keys: &[String]) -> Vec<Value> {
    if platform::current() != PlatformKind::Linux {
        return Vec::new();
    }
    let mut dirs = vec![
        std::path::PathBuf::from("/usr/share/applications"),
        std::path::PathBuf::from("/usr/local/share/applications"),
    ];
    if let Ok(home) = std::env::var("HOME") {
        if !home.trim().is_empty() {
            dirs.push(Path::new(&home).join(".local/share/applications"));
        }
    }
    let mut apps = Vec::new();
    for dir in dirs {
        let Ok(entries) = std::fs::read_dir(&dir) else {
            continue;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            if path.extension().and_then(|ext| ext.to_str()) != Some("desktop") {
                continue;
            }
            if let Some(app) = parse_desktop_entry(&path, running_keys) {
                if !apps.iter().any(|existing: &Value| {
                    existing.get("id") == app.get("id")
                }) {
                    apps.push(app);
                }
            }
            if apps.len() >= 200 {
                break;
            }
        }
        if apps.len() >= 200 {
            break;
        }
    }
    apps.sort_by(|left, right| {
        left.get("name")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_lowercase()
            .cmp(
                &right
                    .get("name")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_lowercase(),
            )
    });
    apps
}

pub async fn list_apps() -> Result<Value, String> {
    if let Some(backend) = stub_backend() {
        return Ok(json!({
            "ok": true,
            "backend": backend,
            "frontmost": {"id": "stub-app", "name": "Stub App"},
            "apps": [{
                "id": "stub-app",
                "name": "Stub App",
                "running": true,
                "active": true,
                "windows": [{"id": "1", "name": "Stub Window"}]
            }],
            "applications": [{
                "id": "stub-app",
                "name": "Stub App",
                "command": "stub-app",
                "running": true
            }],
            "windows": []
        }));
    }
    if let Some(result) = computer_adapter_call("list_apps", json!({}), Duration::from_secs(20)).await? {
        return Ok(result);
    }
    let mut running_apps: Vec<Value> = Vec::new();
    let mut windows_json: Vec<Value> = Vec::new();
    let mut frontmost: Value = Value::Null;
    let mut backend = platform::current().as_str().to_string();
    if platform::current() == PlatformKind::Linux
        && std::env::var("DISPLAY").map(|value| !value.trim().is_empty()).unwrap_or(false)
        && platform::command_exists("xdotool")
    {
        backend = "x11".into();
        let active_id = active_window_id().await;
        let windows = enumerate_windows().await?;
        let active_info = windows.iter().find(|window| window.id == active_id.clone().unwrap_or_default());
        if let Some(active_info) = active_info {
            frontmost = json!({"id": active_info.app_id, "name": active_info.name});
        }
        let mut grouped: Vec<(String, Value)> = Vec::new();
        for window in &windows {
            windows_json.push(window.to_json());
            let app_id = if window.app_id.is_empty() {
                window.id.clone()
            } else {
                window.app_id.clone()
            };
            let entry = json!({
                "id": window.id,
                "name": window.name,
                "minimized": window.minimized,
                "pid": window.pid,
            });
            if let Some((_, app)) = grouped.iter_mut().find(|(id, _)| id == &app_id) {
                if let Some(array) = app.get_mut("windows").and_then(Value::as_array_mut) {
                    array.push(entry);
                }
                if window.active {
                    app["active"] = json!(true);
                    app["name"] = json!(window.name);
                }
            } else {
                grouped.push((
                    app_id.clone(),
                    json!({
                        "id": app_id,
                        "name": if window.name.is_empty() { app_id.clone() } else { window.name.clone() },
                        "class": window.wm_class,
                        "running": true,
                        "active": window.active,
                        "windows": [entry],
                    }),
                ));
            }
        }
        grouped.sort_by_key(|(_, app)| if app.get("active").and_then(Value::as_bool) == Some(true) { 0 } else { 1 });
        running_apps = grouped.into_iter().map(|(_, app)| app).collect();
    }
    let running_keys: Vec<String> = {
        let mut keys = Vec::new();
        for app in &running_apps {
            for key in ["id", "name", "class"] {
                if let Some(value) = app.get(key).and_then(Value::as_str) {
                    let normalized = value.trim().to_ascii_lowercase();
                    if !normalized.is_empty() && !keys.contains(&normalized) {
                        keys.push(normalized);
                    }
                }
            }
        }
        keys
    };
    let applications = list_desktop_applications(&running_keys);
    Ok(json!({
        "ok": true,
        "backend": backend,
        "frontmost": frontmost,
        "apps": running_apps,
        "applications": applications,
        "windows": windows_json,
    }))
}

pub struct UserActivity {
    pub idle_ms: u64,
    pub locked: bool,
}

/// Query X11 user idle time and whether the screen saver / lock is active.
pub fn query_user_activity() -> Option<UserActivity> {
    if cfg!(not(target_os = "linux")) {
        return None;
    }
    if std::env::var("DISPLAY")
        .map(|value| value.trim().is_empty())
        .unwrap_or(true)
    {
        return None;
    }
    if std::env::var("WAYLAND_DISPLAY")
        .map(|value| !value.trim().is_empty())
        .unwrap_or(false)
        && std::env::var("DISPLAY")
            .map(|value| value.trim().is_empty())
            .unwrap_or(true)
    {
        return None;
    }
    use x11rb::connection::Connection as _;
    let (connection, screen_num) = x11rb::connect(None).ok()?;
    let root = connection.setup().roots.get(screen_num)?.root;
    let reply = x11rb::protocol::screensaver::query_info(&connection, root)
        .ok()?
        .reply()
        .ok()?;
    let locked = matches!(reply.state, 1 | 2);
    Some(UserActivity {
        idle_ms: reply.ms_since_user_input as u64,
        locked,
    })
}

pub async fn active_window_identity() -> Option<WindowInfo> {
    if stub_backend().is_some() || adapter_command().is_some() {
        return None;
    }
    let active_id = active_window_id().await?;
    let windows = enumerate_windows().await.ok()?;
    windows.into_iter().find(|window| window.id == active_id)
}

async fn crop_screenshot_file(
    path: &Path,
    region: (i64, i64, u32, u32),
    current_width: u32,
    current_height: u32,
) -> Result<(u32, u32), String> {
    let (x, y, width, height) = region;
    if x < 0 || y < 0 || width == 0 || height == 0 {
        return Err("region 需要非负 x/y 和正的 width/height".into());
    }
    if current_width > 0 && current_height > 0 {
        let right = x + width as i64;
        let bottom = y + height as i64;
        if right > current_width as i64 || bottom > current_height as i64 {
            return Err(format!(
                "region ({x},{y},{width}x{height}) 超出截图范围（{current_width}x{current_height}）"
            ));
        }
    }
    let program = if platform::command_exists("magick") {
        "magick"
    } else if platform::command_exists("convert") {
        "convert"
    } else {
        return Err("区域截图需要 ImageMagick（magick 或 convert）".into());
    };
    let temp = path.with_file_name(format!(
        ".{}.crop-{}.png",
        path.file_name()
            .map(|name| name.to_string_lossy().to_string())
            .unwrap_or_else(|| "screenshot".into()),
        uuid::Uuid::new_v4().simple()
    ));
    let args = vec![
        path.to_string_lossy().to_string(),
        "-crop".to_string(),
        format!("{width}x{height}+{x}+{y}"),
        "+repage".to_string(),
        temp.to_string_lossy().to_string(),
    ];
    let output = run_command(program, &args, Duration::from_secs(15)).await?;
    if !output.status.success() {
        let _ = tokio::fs::remove_file(&temp).await;
        return Err(output_error(program, &output));
    }
    tokio::fs::rename(&temp, path)
        .await
        .map_err(|error| format!("写入裁剪后截图失败: {error}"))?;
    let bytes = tokio::fs::read(path)
        .await
        .map_err(|error| format!("读取裁剪后截图失败: {error}"))?;
    let (cropped_width, cropped_height) = png_dimensions(&bytes);
    Ok((
        cropped_width.unwrap_or(width),
        cropped_height.unwrap_or(height),
    ))
}

pub async fn screenshot_with_options(req: ScreenshotRequest<'_>) -> Result<Value, String> {
    let path = req.path;
    let target = WindowTarget {
        window_id: req.window_id,
        title: req.title,
        app: req.app,
    };
    let target_supplied = !target.is_empty();
    if let Some(backend) = stub_backend() {
        if let Some(parent) = path.parent() {
            let _ = tokio::fs::create_dir_all(parent).await;
        }
        let minimal_png: &[u8] = &[
            0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a, 0x00, 0x00, 0x00, 0x0d, 0x49, 0x48,
            0x44, 0x52, 0x00, 0x00, 0x00, 0x01, 0x00, 0x00, 0x00, 0x01, 0x08, 0x06, 0x00, 0x00,
            0x00, 0x1f, 0x15, 0xc4, 0x89, 0x00, 0x00, 0x00, 0x0a, 0x49, 0x44, 0x41, 0x54, 0x78,
            0x9c, 0x63, 0x00, 0x01, 0x00, 0x00, 0x05, 0x00, 0x01, 0x0d, 0x0a, 0x2d, 0xb4, 0x00,
            0x00, 0x00, 0x00, 0x49, 0x45, 0x4e, 0x44, 0xae, 0x42, 0x60, 0x82,
        ];
        let _ = tokio::fs::write(path, minimal_png).await;
        let origin = req
            .region
            .map(|(x, y, _, _)| (x, y))
            .unwrap_or((0, 0));
        let screenshot_id = register_screenshot(req.run_id, 1, 1, origin.0, origin.1);
        return Ok(json!({
            "ok": true,
            "backend": backend,
            "bytes": minimal_png.len(),
            "width": 1,
            "height": 1,
            "path": path.to_string_lossy(),
            "screenshotId": screenshot_id,
            "origin": {"x": origin.0, "y": origin.1},
            "coordinateSpace": "screenshot",
            "targeted": target_supplied,
        }));
    }
    if let Some(result) = computer_adapter_call(
        "screenshot",
        json!({
            "path": path.to_string_lossy(),
            "windowId": req.window_id,
            "title": req.title,
            "app": req.app,
            "region": req.region.map(|(x, y, width, height)| {
                json!({"x": x, "y": y, "width": width, "height": height})
            }),
        }),
        Duration::from_secs(20),
    )
    .await?
    {
        let width = result.get("width").and_then(Value::as_u64).unwrap_or(0) as u32;
        let height = result.get("height").and_then(Value::as_u64).unwrap_or(0) as u32;
        let origin_x = result
            .pointer("/origin/x")
            .and_then(Value::as_i64)
            .or_else(|| req.region.map(|(x, _, _, _)| x))
            .unwrap_or(0);
        let origin_y = result
            .pointer("/origin/y")
            .and_then(Value::as_i64)
            .or_else(|| req.region.map(|(_, y, _, _)| y))
            .unwrap_or(0);
        let screenshot_id = result
            .get("screenshotId")
            .and_then(Value::as_str)
            .map(str::to_string)
            .unwrap_or_else(|| register_screenshot(req.run_id, width, height, origin_x, origin_y));
        let mut value = result;
        if let Some(object) = value.as_object_mut() {
            object.insert("screenshotId".into(), json!(screenshot_id));
            object
                .entry("origin".to_string())
                .or_insert_with(|| json!({"x": origin_x, "y": origin_y}));
            object.insert("coordinateSpace".into(), json!("screenshot"));
        }
        return Ok(value);
    }
    let platform = platform::current();
    if let Some(parent) = path.parent() {
        tokio::fs::create_dir_all(parent)
            .await
            .map_err(|error| format!("无法创建截图目录: {error}"))?;
    }
    if target_supplied && platform != PlatformKind::Linux {
        return Err("指定窗口截图需要配置 PIBOT_COMPUTER_ADAPTER_CMD 桌面适配器".into());
    }
    let mut origin = (0i64, 0i64);
    let mut window_json: Option<Value> = None;
    let backend: String;
    if platform == PlatformKind::MacOs {
        let program = platform::find_executable("screencapture")
            .map(|value| value.to_string_lossy().to_string())
            .unwrap_or_else(|| "/usr/sbin/screencapture".to_string());
        let args = vec!["-x".to_string(), path.to_string_lossy().to_string()];
        let output = run_command(&program, &args, Duration::from_secs(15)).await?;
        if !output.status.success() {
            return Err(output_error(&program, &output));
        }
        backend = "macos".into();
    } else if platform == PlatformKind::Windows {
        let script = windows_screenshot_script(path);
        let args = vec![
            "-NoProfile".to_string(),
            "-NonInteractive".to_string(),
            "-Command".to_string(),
            script,
        ];
        let output = run_command("powershell.exe", &args, Duration::from_secs(20)).await?;
        if !output.status.success() {
            return Err(output_error("powershell.exe", &output));
        }
        backend = "windows".into();
    } else if platform == PlatformKind::Linux
        && std::env::var("DISPLAY")
            .map(|value| value.trim().is_empty())
            .unwrap_or(true)
        && std::env::var("WAYLAND_DISPLAY")
            .map(|value| !value.trim().is_empty())
            .unwrap_or(false)
    {
        if !platform::command_exists("grim") {
            return Err(
                "Wayland 截图需要安装 grim，或配置 PIBOT_COMPUTER_ADAPTER_CMD 桌面适配器"
                    .to_string(),
            );
        }
        let args = vec![path.to_string_lossy().to_string()];
        let output = run_command("grim", &args, Duration::from_secs(15)).await?;
        if !output.status.success() {
            return Err(output_error("grim", &output));
        }
        backend = "wayland".into();
    } else {
        require_display()?;
        if target_supplied {
            let Some(info) = resolve_window_target(target).await? else {
                return Err("未找到目标窗口".into());
            };
            let args = vec![
                "-window".to_string(),
                info.id.clone(),
                path.to_string_lossy().to_string(),
            ];
            let output = run_command("import", &args, Duration::from_secs(15)).await?;
            if !output.status.success() {
                return Err(output_error("import", &output));
            }
            origin = (info.x, info.y);
            window_json = Some(info.to_json());
        } else {
            let args = vec![
                "-window".to_string(),
                "root".to_string(),
                path.to_string_lossy().to_string(),
            ];
            let output = run_command("import", &args, Duration::from_secs(15)).await?;
            if !output.status.success() {
                return Err(output_error("import", &output));
            }
        }
        backend = "x11".into();
    }
    let initial_bytes = tokio::fs::read(path)
        .await
        .map_err(|error| format!("读取截图文件失败: {error}"))?;
    let (initial_width, initial_height) = png_dimensions(&initial_bytes);
    let mut width = initial_width;
    let mut height = initial_height;
    if let Some(region) = req.region {
        let (cropped_width, cropped_height) = crop_screenshot_file(
            path,
            region,
            initial_width.unwrap_or(0),
            initial_height.unwrap_or(0),
        )
        .await?;
        width = Some(cropped_width);
        height = Some(cropped_height);
        origin.0 += region.0;
        origin.1 += region.1;
    }
    let bytes = tokio::fs::read(path)
        .await
        .map_err(|error| format!("读取截图文件失败: {error}"))?;
    let screenshot_id = register_screenshot(
        req.run_id,
        width.unwrap_or(0),
        height.unwrap_or(0),
        origin.0,
        origin.1,
    );
    let mut value = json!({
        "ok": true,
        "backend": backend,
        "bytes": bytes.len(),
        "width": width,
        "height": height,
        "path": path.to_string_lossy(),
        "screenshotId": screenshot_id,
        "origin": {"x": origin.0, "y": origin.1},
        "coordinateSpace": "screenshot",
    });
    if let Some(window) = window_json {
        if let Some(object) = value.as_object_mut() {
            object.insert("window".into(), window);
        }
    }
    Ok(value)
}

fn png_dimensions(bytes: &[u8]) -> (Option<u32>, Option<u32>) {
    if bytes.len() >= 24 && &bytes[..8] == b"\x89PNG\r\n\x1a\n" {
        let width = u32::from_be_bytes([bytes[16], bytes[17], bytes[18], bytes[19]]);
        let height = u32::from_be_bytes([bytes[20], bytes[21], bytes[22], bytes[23]]);
        (Some(width), Some(height))
    } else {
        (None, None)
    }
}

pub async fn open_app(
    command: &str,
    args: &[String],
    wait_ms: Option<u64>,
) -> Result<Value, String> {
    if let Some(backend) = stub_backend() {
        return Ok(json!({"ok": true, "backend": backend, "command": command, "args": args, "exited": true, "exitCode": 0}));
    }
    if let Some(result) = computer_adapter_call(
        "open_app",
        json!({"command": command, "args": args, "waitMs": wait_ms}),
        Duration::from_secs(40),
    )
    .await?
    {
        return Ok(result);
    }
    if platform::current() == PlatformKind::Linux {
        require_display()?;
    }
    if command.trim().is_empty() {
        return Err("command 不能为空".into());
    }
    let mut child = tokio::process::Command::new(command)
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|error| format!("无法启动应用 {command}: {error}"))?;
    let pid = child.id();
    if let Some(wait_ms) = wait_ms {
        let wait_duration = Duration::from_millis(wait_ms.min(30_000));
        match tokio::time::timeout(wait_duration, child.wait()).await {
            Ok(Ok(status)) => {
                return Ok(json!({
                    "ok": status.success(),
                    "pid": pid,
                    "exited": true,
                    "exitCode": status.code()
                }));
            }
            Ok(Err(error)) => return Err(format!("等待应用退出失败: {error}")),
            Err(_) => {
                return Ok(json!({"ok": true, "pid": pid, "exited": false}));
            }
        }
    }
    Ok(json!({"ok": true, "pid": pid, "exited": false}))
}

pub async fn open_file(path: &Path) -> Result<Value, String> {
    if let Some(backend) = stub_backend() {
        return Ok(json!({"ok": true, "backend": backend, "path": path.to_string_lossy()}));
    }
    if let Some(result) = computer_adapter_call(
        "open_file",
        json!({"path": path.to_string_lossy()}),
        Duration::from_secs(15),
    )
    .await?
    {
        return Ok(result);
    }
    if !path.exists() {
        return Err(format!("文件不存在: {}", path.display()));
    }
    let platform = platform::current();
    let (program, args): (String, Vec<String>) = match platform {
        PlatformKind::Linux | PlatformKind::Other => {
            require_display()?;
            (
                "xdg-open".to_string(),
                vec![path.to_string_lossy().to_string()],
            )
        }
        PlatformKind::MacOs => (
            "open".to_string(),
            vec![path.to_string_lossy().to_string()],
        ),
        PlatformKind::Windows => (
            "cmd.exe".to_string(),
            vec![
                "/C".to_string(),
                "start".to_string(),
                String::new(),
                path.to_string_lossy().to_string(),
            ],
        ),
    };
    let child = tokio::process::Command::new(&program)
        .args(&args)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|error| format!("无法启动 {program}: {error}"))?;
    let pid = child.id();
    Ok(json!({
        "ok": true,
        "backend": platform.as_str(),
        "pid": pid,
        "path": path.to_string_lossy()
    }))
}

pub async fn keys(
    keys: Option<&str>,
    text: Option<&str>,
    delay_ms: u64,
    element_id: Option<&str>,
) -> Result<Value, String> {
    if let Some(backend) = stub_backend() {
        return Ok(json!({"ok": true, "backend": backend, "keys": keys, "elementId": element_id, "chars": text.map(|v| v.chars().count()).unwrap_or(0)}));
    }
    if let Some(result) = computer_adapter_call(
        "keys",
        json!({"keys": keys, "text": text, "delayMs": delay_ms, "elementId": element_id}),
        Duration::from_secs(20),
    )
    .await?
    {
        return Ok(result);
    }
    let keys = keys.map(str::trim).filter(|value| !value.is_empty());
    let text = text.filter(|value| !value.is_empty());
    if keys.is_none() && text.is_none() {
        return Err("keys 和 text 至少提供一个".into());
    }
    let platform = platform::current();
    if platform == PlatformKind::MacOs {
        let script = macos_keys_script(keys, text)?;
        let output = run_command(
            "osascript",
            &["-e".to_string(), script],
            Duration::from_secs(15),
        )
        .await?;
        if !output.status.success() {
            return Err(output_error("osascript", &output));
        }
        return Ok(json!({
            "ok": true,
            "backend": "macos",
            "keys": keys,
            "chars": text.map(|value| value.chars().count()).unwrap_or(0)
        }));
    }
    if platform == PlatformKind::Windows {
        let sequence = windows_sendkeys_sequence(keys, text)?;
        let script = format!(
            "Add-Type -AssemblyName System.Windows.Forms; [System.Windows.Forms.SendKeys]::SendWait({})",
            powershell_quote(&sequence)
        );
        let args = vec![
            "-NoProfile".to_string(),
            "-NonInteractive".to_string(),
            "-Command".to_string(),
            script,
        ];
        let output = run_command("powershell.exe", &args, Duration::from_secs(15)).await?;
        if !output.status.success() {
            return Err(output_error("powershell.exe", &output));
        }
        return Ok(json!({
            "ok": true,
            "backend": "windows",
            "keys": keys,
            "chars": text.map(|value| value.chars().count()).unwrap_or(0)
        }));
    }
    require_display()?;
    let delay = delay_ms.min(1000).to_string();
    if let Some(sequence) = keys {
        let tokens: Vec<&str> = sequence.split_whitespace().collect();
        if tokens.is_empty() || tokens.len() > 32 {
            return Err("keys 应为 1–32 个按键组合".into());
        }
        let mut args = vec!["key".to_string(), "--delay".to_string(), delay.clone()];
        args.extend(tokens.iter().map(|token| token.to_string()));
        let output = run_command("xdotool", &args, Duration::from_secs(10)).await?;
        if !output.status.success() {
            return Err(output_error("xdotool", &output));
        }
    }
    if let Some(text) = text {
        let args = vec![
            "type".to_string(),
            "--delay".to_string(),
            delay,
            "--".to_string(),
            text.to_string(),
        ];
        let output = run_command("xdotool", &args, Duration::from_secs(15)).await?;
        if !output.status.success() {
            return Err(output_error("xdotool", &output));
        }
    }
    Ok(json!({
        "ok": true,
        "keys": keys,
        "chars": text.map(|value| value.chars().count()).unwrap_or(0)
    }))
}

pub async fn pointer_move(x: i64, y: i64) -> Result<Value, String> {
    if let Some(backend) = stub_backend() {
        return Ok(json!({"ok": true, "backend": backend, "x": x, "y": y}));
    }
    if let Some(result) = computer_adapter_call(
        "pointer_move",
        json!({"x": x, "y": y}),
        Duration::from_secs(10),
    )
    .await?
    {
        return Ok(result);
    }
    require_x11_backend("pointer_move")?;
    let args = vec!["mousemove".to_string(), x.to_string(), y.to_string()];
    let output = run_command("xdotool", &args, Duration::from_secs(5)).await?;
    if !output.status.success() {
        return Err(output_error("xdotool", &output));
    }
    mouse_location().await
}

pub async fn pointer_click(
    x: Option<i64>,
    y: Option<i64>,
    button: u32,
    clicks: u32,
) -> Result<Value, String> {
    if let Some(backend) = stub_backend() {
        return Ok(json!({"ok": true, "backend": backend, "x": x, "y": y, "button": button, "clicks": clicks}));
    }
    if let Some(result) = computer_adapter_call(
        "pointer_click",
        json!({"x": x, "y": y, "button": button, "clicks": clicks}),
        Duration::from_secs(10),
    )
    .await?
    {
        return Ok(result);
    }
    require_x11_backend("pointer_click")?;
    if let (Some(x), Some(y)) = (x, y) {
        pointer_move(x, y).await?;
    }
    let args = vec![
        "click".to_string(),
        "--repeat".to_string(),
        clicks.clamp(1, 10).to_string(),
        button.clamp(1, 9).to_string(),
    ];
    let output = run_command("xdotool", &args, Duration::from_secs(10)).await?;
    if !output.status.success() {
        return Err(output_error("xdotool", &output));
    }
    mouse_location().await
}

pub async fn pointer_scroll(direction: &str, amount: u32) -> Result<Value, String> {
    if let Some(backend) = stub_backend() {
        return Ok(json!({"ok": true, "backend": backend, "direction": direction, "amount": amount}));
    }
    if let Some(result) = computer_adapter_call(
        "pointer_scroll",
        json!({"direction": direction, "amount": amount}),
        Duration::from_secs(10),
    )
    .await?
    {
        return Ok(result);
    }
    require_x11_backend("pointer_scroll")?;
    let button = match direction {
        "up" => 4,
        "down" => 5,
        _ => return Err("direction 只能是 up 或 down".into()),
    };
    let args = vec![
        "click".to_string(),
        "--repeat".to_string(),
        amount.clamp(1, 50).to_string(),
        button.to_string(),
    ];
    let output = run_command("xdotool", &args, Duration::from_secs(10)).await?;
    if !output.status.success() {
        return Err(output_error("xdotool", &output));
    }
    mouse_location().await
}

pub async fn mouse_location() -> Result<Value, String> {
    if let Some(backend) = stub_backend() {
        return Ok(json!({"ok": true, "backend": backend, "x": 0, "y": 0}));
    }
    if let Some(result) = computer_adapter_call(
        "mouse_location",
        json!({}),
        Duration::from_secs(10),
    )
    .await?
    {
        return Ok(result);
    }
    require_x11_backend("mouse_location")?;
    let args = vec!["getmouselocation".to_string(), "--shell".to_string()];
    let output = run_command("xdotool", &args, Duration::from_secs(5)).await?;
    if !output.status.success() {
        return Err(output_error("xdotool", &output));
    }
    let stdout = String::from_utf8_lossy(&output.stdout);
    let mut x = None;
    let mut y = None;
    for line in stdout.lines() {
        if let Some(value) = line.strip_prefix("X=") {
            x = value.trim().parse::<i64>().ok();
        } else if let Some(value) = line.strip_prefix("Y=") {
            y = value.trim().parse::<i64>().ok();
        }
    }
    Ok(json!({"ok": true, "x": x, "y": y}))
}

pub async fn pointer_drag(
    from_x: i64,
    from_y: i64,
    to_x: i64,
    to_y: i64,
    duration_ms: u64,
) -> Result<Value, String> {
    if let Some(backend) = stub_backend() {
        return Ok(json!({
            "ok": true,
            "backend": backend,
            "x": from_x,
            "y": from_y,
            "to": {"x": to_x, "y": to_y},
            "durationMs": duration_ms
        }));
    }
    if let Some(result) = computer_adapter_call(
        "pointer_drag",
        json!({
            "fromX": from_x,
            "fromY": from_y,
            "toX": to_x,
            "toY": to_y,
            "durationMs": duration_ms,
        }),
        Duration::from_secs(15),
    )
    .await?
    {
        return Ok(result);
    }
    require_x11_backend("pointer_drag")?;
    let move_to = |x: i64, y: i64| {
        let args = vec!["mousemove".to_string(), x.to_string(), y.to_string()];
        async move { run_command("xdotool", &args, Duration::from_secs(5)).await }
    };
    let output = move_to(from_x, from_y).await?;
    if !output.status.success() {
        return Err(output_error("xdotool", &output));
    }
    let down = run_command(
        "xdotool",
        &[
            "mousedown".to_string(),
            "1".to_string(),
        ],
        Duration::from_secs(5),
    )
    .await?;
    if !down.status.success() {
        return Err(output_error("xdotool", &down));
    }
    let steps = 8u32;
    let duration = duration_ms.clamp(0, 2_000);
    let delay = duration / steps as u64;
    let mut drag_error: Option<String> = None;
    for index in 1..=steps {
        let ratio = index as f64 / steps as f64;
        let x = from_x + ((to_x - from_x) as f64 * ratio).round() as i64;
        let y = from_y + ((to_y - from_y) as f64 * ratio).round() as i64;
        match move_to(x, y).await {
            Ok(output) if output.status.success() => {}
            Ok(output) => {
                drag_error = Some(output_error("xdotool", &output));
                break;
            }
            Err(error) => {
                drag_error = Some(error);
                break;
            }
        }
        if delay > 0 {
            tokio::time::sleep(Duration::from_millis(delay)).await;
        }
    }
    let up = run_command(
        "xdotool",
        &[
            "mouseup".to_string(),
            "1".to_string(),
        ],
        Duration::from_secs(5),
    )
    .await;
    match (&drag_error, up) {
        (Some(error), _) => return Err(error.clone()),
        (None, Ok(output)) if !output.status.success() => return Err(output_error("xdotool", &output)),
        (None, Err(error)) => return Err(error),
        _ => {}
    }
    Ok(json!({
        "ok": true,
        "x": to_x,
        "y": to_y,
        "from": {"x": from_x, "y": from_y},
        "to": {"x": to_x, "y": to_y},
        "durationMs": duration
    }))
}

pub async fn ui_tree(query: UiTreeQuery<'_>) -> Result<Value, String> {
    crate::a11y::invalidate_elements();
    if let Some(backend) = stub_backend() {
        return Ok(json!({
            "ok": true,
            "backend": backend,
            "windows": [],
            "activeWindowId": null,
            "total": 0,
            "truncated": false
        }));
    }
    let filter = query
        .filter
        .map(|value| value.trim().to_ascii_lowercase())
        .filter(|value| !value.is_empty());
    let app = query
        .app
        .map(|value| value.trim().to_ascii_lowercase())
        .filter(|value| !value.is_empty());
    let max_nodes = query.max_nodes.unwrap_or(200).clamp(1, 2000);
    let depth = query.depth.unwrap_or(64).clamp(1, 64);
    if let Some(result) = computer_adapter_call(
        "ui_tree",
        json!({
            "filter": query.filter,
            "maxNodes": max_nodes,
            "app": query.app,
            "windowId": query.window_id,
            "title": query.title,
            "depth": depth,
        }),
        Duration::from_secs(20),
    )
    .await?
    {
        return Ok(result);
    }
    require_x11_backend("ui_tree")?;
    let all = enumerate_windows().await?;
    let active_id = all
        .iter()
        .find(|window| window.active)
        .map(|window| window.id.clone());
    let target_window = if query.window_id.is_some() || query.title.is_some() || query.app.is_some() {
        select_window_from(
            &all,
            WindowTarget {
                window_id: query.window_id,
                title: query.title,
                app: query.app,
            },
        )?
    } else {
        all.iter().find(|window| window.active).cloned()
    };
    let matched: Vec<WindowInfo> = all
        .iter()
        .filter(|window| {
            let app_ok = app.as_ref().is_none_or(|wanted| {
                window.app_id.eq_ignore_ascii_case(wanted)
                    || window.wm_class.eq_ignore_ascii_case(wanted)
                    || window.wm_instance.eq_ignore_ascii_case(wanted)
                    || window.name.to_ascii_lowercase().contains(wanted)
            });
            let filter_ok = filter.as_ref().is_none_or(|wanted| {
                window.name.to_ascii_lowercase().contains(wanted)
                    || window.app_id.to_ascii_lowercase().contains(wanted)
                    || window.wm_class.to_ascii_lowercase().contains(wanted)
            });
            app_ok && filter_ok
        })
        .cloned()
        .collect();
    let total = matched.len();
    let truncated = total > max_nodes;
    let windows_json: Vec<Value> = matched
        .into_iter()
        .take(max_nodes)
        .map(|window| window.to_json())
        .collect();
    let mut result = json!({
        "ok": true,
        "backend": "x11",
        "windows": windows_json,
        "activeWindowId": active_id,
        "total": total,
        "truncated": truncated,
        "treeSource": "windows",
        "elements": [],
    });
    if let Some(window) = target_window {
        let target = crate::a11y::A11yTarget::from_window(&window);
        match crate::a11y::fetch_tree(crate::a11y::A11yTreeRequest {
            target: &target,
            filter: query.filter,
            max_nodes,
            depth,
        })
        .await
        {
            Ok(tree) => {
                if let Some(object) = result.as_object_mut() {
                    object.insert("treeSource".into(), json!("atspi"));
                    object.insert(
                        "window".into(),
                        tree.get("window").cloned().unwrap_or(Value::Null),
                    );
                    object.insert(
                        "elements".into(),
                        tree.get("elements").cloned().unwrap_or(json!([])),
                    );
                    object.insert(
                        "elementsTruncated".into(),
                        tree.get("truncated").cloned().unwrap_or(json!(false)),
                    );
                }
            }
            Err(error) => {
                if let Some(object) = result.as_object_mut() {
                    object.insert("a11yError".into(), json!(error));
                }
            }
        }
    }
    Ok(result)
}

pub async fn ui_action(
    action: &str,
    target: WindowTarget<'_>,
    x: Option<i64>,
    y: Option<i64>,
    width: Option<i64>,
    height: Option<i64>,
) -> Result<Value, String> {
    if target.is_empty() {
        return Err("需要提供 window_id、element_id、title 或 app".into());
    }
    if let Some(backend) = stub_backend() {
        return Ok(json!({
            "ok": true,
            "backend": backend,
            "action": action,
            "windowId": target.window_id,
            "title": target.title,
            "app": target.app,
        }));
    }
    if let Some(result) = computer_adapter_call(
        "ui_action",
        json!({
            "windowAction": action,
            "action": action,
            "windowId": target.window_id,
            "title": target.title,
            "app": target.app,
            "x": x,
            "y": y,
            "width": width,
            "height": height,
        }),
        Duration::from_secs(15),
    )
    .await?
    {
        return Ok(result);
    }
    require_x11_backend("ui_action")?;
    let info = resolve_window_target(target)
        .await?
        .ok_or_else(|| "未找到目标窗口".to_string())?;
    let id = info.id.clone();
    match action {
        "activate" | "focus" => {
            let args = vec![
                "windowactivate".to_string(),
                "--sync".to_string(),
                id.clone(),
            ];
            let output = run_command("xdotool", &args, Duration::from_secs(5)).await?;
            if !output.status.success() {
                let fallback = run_command(
                    "xdotool",
                    &["windowfocus".to_string(), id.clone()],
                    Duration::from_secs(5),
                )
                .await?;
                if !fallback.status.success() {
                    return Err(output_error("xdotool", &output));
                }
            }
        }
        "raise" => {
            let output = run_command(
                "xdotool",
                &["windowraise".to_string(), id.clone()],
                Duration::from_secs(5),
            )
            .await?;
            if !output.status.success() {
                return Err(output_error("xdotool", &output));
            }
        }
        "minimize" => {
            let output = run_command(
                "xdotool",
                &["windowminimize".to_string(), id.clone()],
                Duration::from_secs(5),
            )
            .await?;
            if !output.status.success() {
                return Err(output_error("xdotool", &output));
            }
        }
        "close" => {
            let output = run_command(
                "xdotool",
                &["windowclose".to_string(), id.clone()],
                Duration::from_secs(5),
            )
            .await?;
            if !output.status.success() {
                let fallback = run_command(
                    "xdotool",
                    &["windowkill".to_string(), id.clone()],
                    Duration::from_secs(5),
                )
                .await?;
                if !fallback.status.success() {
                    return Err(output_error("xdotool", &output));
                }
            }
        }
        "move" => {
            let (Some(x), Some(y)) = (x, y) else {
                return Err("move 需要 x 和 y".into());
            };
            let output = run_command(
                "xdotool",
                &[
                    "windowmove".to_string(),
                    id.clone(),
                    x.to_string(),
                    y.to_string(),
                ],
                Duration::from_secs(5),
            )
            .await?;
            if !output.status.success() {
                return Err(output_error("xdotool", &output));
            }
        }
        "resize" => {
            let (Some(width), Some(height)) = (width, height) else {
                return Err("resize 需要 width 和 height".into());
            };
            if width <= 0 || height <= 0 || width > 10_000 || height > 10_000 {
                return Err("width/height 必须在 1–10000 之间".into());
            }
            let output = run_command(
                "xdotool",
                &[
                    "windowsize".to_string(),
                    id.clone(),
                    width.to_string(),
                    height.to_string(),
                ],
                Duration::from_secs(5),
            )
            .await?;
            if !output.status.success() {
                return Err(output_error("xdotool", &output));
            }
        }
        other => return Err(format!("不支持的 ui_action: {other}")),
    }
    Ok(json!({
        "ok": true,
        "action": action,
        "windowId": id,
        "window": info.to_json(),
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn builds_macos_and_windows_input_scripts() {
        assert_eq!(
            macos_keys_script(Some("cmd+c"), None).unwrap(),
            "tell application \"System Events\" to keystroke \"c\" using {command down}"
        );
        assert_eq!(
            macos_keys_script(None, Some("hi\"")).unwrap(),
            "tell application \"System Events\" to keystroke \"hi\\\"\""
        );
        assert!(macos_keys_script(Some("enter"), None)
            .unwrap()
            .contains("key code 36"));
        assert!(macos_keys_script(Some("hyper+x"), None).is_err());

        assert_eq!(windows_sendkeys_sequence(Some("ctrl+a"), None).unwrap(), "^a");
        assert_eq!(windows_sendkeys_sequence(None, Some("a+b")).unwrap(), "a{+}b");
        assert_eq!(
            windows_sendkeys_sequence(Some("alt+enter"), None).unwrap(),
            "%{ENTER}"
        );
        assert!(windows_sendkeys_sequence(Some("hyper+a"), None).is_err());
        let screenshot = windows_screenshot_script(Path::new(r"C:\Users\O'Brien\shot.png"));
        assert!(screenshot.contains(r"'C:\Users\O''Brien\shot.png'"));
        assert!(screenshot.contains("CopyFromScreen"));
    }

    #[test]
    fn pointer_respects_screenshot_bounds_run_and_freshness() {
        let id = register_screenshot(Some("run-unit-cua"), 100, 80, 40, 60);
        let resolved = resolve_pointer("run-unit-cua", Some(&id), 10, 20, Some((90, 70)))
            .expect("valid screenshot coordinates");
        assert_eq!(resolved.x, 50);
        assert_eq!(resolved.y, 80);
        assert_eq!(resolved.to, Some((130, 130)));
        assert_eq!(resolved.width, Some(100));
        assert_eq!(resolved.height, Some(80));
        assert!(resolve_pointer("run-unit-cua", Some(&id), 100, 0, None).is_err());
        assert!(resolve_pointer("run-other", Some(&id), 1, 1, None).is_err());
        invalidate_screenshots("run-unit-cua");
        assert!(resolve_pointer("run-unit-cua", Some(&id), 1, 1, None).is_err());
        let absolute = resolve_pointer("run-unit-cua", None, 120, 80, None).unwrap();
        assert_eq!((absolute.x, absolute.y), (120, 80));
        assert!(resolve_pointer("run-unit-cua", None, -1, 0, None).is_err());
    }
}
