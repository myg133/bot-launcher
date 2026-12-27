use crate::platform::{self, PlatformKind};
use serde_json::{json, Value};
use std::path::Path;
use std::process::Stdio;
use std::time::Duration;

pub(super) fn require_display() -> Result<String, String> {
    std::env::var("DISPLAY")
        .ok()
        .filter(|value| !value.trim().is_empty())
        .ok_or_else(|| "当前环境没有可用的 X11 DISPLAY".to_string())
}

pub(super) fn require_x11_backend(action: &str) -> Result<(), String> {
    if platform::current() != PlatformKind::Linux {
        return Err(format!(
            "当前平台不支持原生 X11 桌面操作（{action}）；请在 macOS/Windows/Wayland 配置 BOT_LAUNCHER_COMPUTER_ADAPTER_CMD 桌面适配器"
        ));
    }
    if std::env::var("DISPLAY")
        .map(|value| value.trim().is_empty())
        .unwrap_or(true)
        || !platform::command_exists("xdotool")
    {
        return Err(format!(
            "当前 Linux 桌面没有可用 X11/xdotool（{action}）；Wayland 或其他后端请配置 BOT_LAUNCHER_COMPUTER_ADAPTER_CMD"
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

pub(super) fn adapter_command() -> Option<Vec<String>> {
    let raw = std::env::var("BOT_LAUNCHER_COMPUTER_ADAPTER_CMD").ok()?;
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

pub(super) async fn computer_adapter_call(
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

pub(super) fn powershell_quote(value: &str) -> String {
    format!("'{}'", value.replace('\'', "''"))
}

pub(super) fn windows_screenshot_script(path: &Path) -> String {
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

pub(super) fn macos_keys_script(keys: Option<&str>, text: Option<&str>) -> Result<String, String> {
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

pub(super) fn windows_sendkeys_sequence(keys: Option<&str>, text: Option<&str>) -> Result<String, String> {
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

pub(super) fn stub_backend() -> Option<String> {
    std::env::var("BOT_LAUNCHER_COMPUTER_BACKEND")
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
    let backend_override = std::env::var("BOT_LAUNCHER_COMPUTER_BACKEND")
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
            {"id": "adapter", "platform": platform.as_str(), "available": adapter_configured, "env": "BOT_LAUNCHER_COMPUTER_ADAPTER_CMD", "contract": "stdin JSON {action,...} → stdout JSON {ok,...}"},
            {"id": "stub", "platform": "local-test", "available": true, "env": "BOT_LAUNCHER_COMPUTER_BACKEND=stub"},
        ],
        "active": active
    })
}

pub(super) async fn run_command(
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

pub(super) fn output_error(program: &str, output: &std::process::Output) -> String {
    let stderr = String::from_utf8_lossy(&output.stderr);
    let message = stderr.trim();
    if message.is_empty() {
        format!("{program} 退出码 {:?}", output.status.code())
    } else {
        format!("{program} 执行失败: {message}")
    }
}
