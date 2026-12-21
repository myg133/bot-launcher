use crate::platform::{self, PlatformKind};
use serde_json::{json, Value};
use std::time::Duration;

use super::backend::{
    computer_adapter_call, macos_keys_script, output_error, powershell_quote, require_display,
    require_x11_backend, run_command, stub_backend, windows_sendkeys_sequence,
};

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
