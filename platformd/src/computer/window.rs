use crate::platform::{self, PlatformKind};
use serde_json::{json, Value};
use std::time::Duration;

use super::backend::{
    adapter_command, computer_adapter_call, output_error, require_x11_backend, run_command,
    stub_backend,
};
use super::types::{UiTreeQuery, WindowInfo, WindowTarget};

pub(super) async fn active_window_id() -> Option<String> {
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

pub(super) fn select_window_from(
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

pub async fn active_window_identity() -> Option<WindowInfo> {
    if stub_backend().is_some() || adapter_command().is_some() {
        return None;
    }
    let active_id = active_window_id().await?;
    let windows = enumerate_windows().await.ok()?;
    windows.into_iter().find(|window| window.id == active_id)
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
