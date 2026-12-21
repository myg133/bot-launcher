use crate::platform::{self, PlatformKind};
use serde_json::{json, Value};
use std::path::Path;
use std::process::Stdio;
use std::time::Duration;

use super::backend::{computer_adapter_call, require_display, stub_backend};
use super::window::{active_window_id, enumerate_windows};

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
