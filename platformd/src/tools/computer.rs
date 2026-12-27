//! Desktop and computer-control tool handlers.

use super::*;

pub(super) async fn execute(
    name: &str,
    obj: &serde_json::Map<String, Value>,
    args: &Value,
    _notes_dir: &Path,
    ctx: &ToolContext,
) -> Result<Value, Error> {
    match name {
        "screenshot" => {
            reject_unknown_args(
                obj,
                &["path", "window_id", "title", "app", "region"],
            )?;
            let (out, _) = capture_desktop_screenshot(args, ctx, "screenshot").await?;
            Ok(out)
        }
        "screen_detect" => {
            reject_unknown_args(
                obj,
                &[
                    "path",
                    "window_id",
                    "title",
                    "app",
                    "region",
                    "min_confidence",
                    "max_items",
                ],
            )?;
            if !crate::vision::is_configured() {
                return Err(tool_error(
                    "VISION_NOT_CONFIGURED",
                    "未配置本地视觉检测器：设置 BOT_LAUNCHER_VISION_DETECTOR_CMD 为支持 stdin JSON → stdout JSON 的检测适配器（YOLO/RF-DETR/OmniParser 等）",
                    false,
                ));
            }
            let min_confidence = match args.get("min_confidence") {
                None | Some(Value::Null) => 0.0,
                Some(value) => value
                    .as_f64()
                    .filter(|value| value.is_finite() && (0.0..=1.0).contains(value))
                    .ok_or_else(|| {
                        tool_error("INVALID_TOOL_ARGS", "min_confidence 需在 0–1 之间", true)
                    })?,
            };
            let max_items = match args.get("max_items") {
                None | Some(Value::Null) => 40usize,
                Some(value) => value
                    .as_u64()
                    .filter(|value| (1..=100).contains(value))
                    .ok_or_else(|| {
                        tool_error("INVALID_TOOL_ARGS", "max_items 需为 1–100 的整数", true)
                    })? as usize,
            };
            let (mut out, image_path) =
                capture_desktop_screenshot(args, ctx, "vision").await?;
            let width = out.get("width").and_then(Value::as_u64).unwrap_or(0) as u32;
            let height = out.get("height").and_then(Value::as_u64).unwrap_or(0) as u32;
            let detected = crate::vision::detect(
                &image_path,
                width,
                height,
                min_confidence,
                max_items,
            )
            .await
            .map_err(|error| tool_error(error.code, error.message, error.retryable))?;
            if let Some(target) = out.as_object_mut() {
                for key in [
                    "protocolVersion",
                    "model",
                    "version",
                    "modelHash",
                    "backend",
                    "device",
                    "detections",
                    "detectionCount",
                    "totalDetections",
                    "truncated",
                    "fullText",
                ] {
                    if let Some(value) = detected.get(key) {
                        target.insert(key.to_string(), value.clone());
                    }
                }
                target.insert("coordinateSpace".into(), json!("screenshot"));
            }
            Ok(out)
        }
        "ask_user" => crate::handoff::ask_user_tool(ctx, args).await,
        "open_app" => {
            reject_unknown_args(obj, &["command", "args", "wait_ms"])?;
            let command = string_arg(args, "command")
                .map(str::trim)
                .filter(|value| !value.is_empty())
                .ok_or_else(|| tool_error("INVALID_TOOL_ARGS", "缺少 command", true))?;
            let child_args: Vec<String> = match args.get("args") {
                None | Some(Value::Null) => Vec::new(),
                Some(Value::Array(items)) => {
                    if items.len() > 64 {
                        return Err(tool_error(
                            "INVALID_TOOL_ARGS",
                            "args 最多 64 项",
                            true,
                        ));
                    }
                    items
                        .iter()
                        .map(|item| {
                            item.as_str().map(str::to_string).ok_or_else(|| {
                                tool_error("INVALID_TOOL_ARGS", "args 必须是字符串数组", true)
                            })
                        })
                        .collect::<Result<Vec<_>, _>>()?
                }
                Some(_) => {
                    return Err(tool_error(
                        "INVALID_TOOL_ARGS",
                        "args 必须是字符串数组",
                        true,
                    ))
                }
            };
            let wait_ms = int_arg(args, "wait_ms").map(|value| value.clamp(0, 30_000) as u64);
            crate::computer::open_app(command, &child_args, wait_ms)
                .await
                .map_err(|message| tool_error("OPEN_APP_FAILED", message, true))
        }
        "open_file" => {
            reject_unknown_args(obj, &["path"])?;
            let raw = string_arg(args, "path")
                .filter(|value| !value.trim().is_empty())
                .ok_or_else(|| tool_error("INVALID_TOOL_ARGS", "缺少 path", true))?;
            let path = resolve_work_read_path(ctx, Some(raw))?;
            validate_open_file_target(&path)?;
            crate::computer::open_file(&path)
                .await
                .map_err(|message| tool_error("OPEN_FILE_FAILED", message, true))
        }
        "keys" => {
            reject_unknown_args(
                obj,
                &[
                    "keys",
                    "combo",
                    "text",
                    "delay_ms",
                    "element_id",
                    "app",
                    "window_id",
                    "title",
                ],
            )?;
            let keys_raw = string_arg(args, "keys")
                .map(str::trim)
                .filter(|v| !v.is_empty())
                .map(str::to_string);
            let combo_keys = combo_arg_to_keys(args)?;
            if keys_raw.is_some() && combo_keys.is_some() {
                return Err(tool_error(
                    "INVALID_TOOL_ARGS",
                    "keys 与 combo 只能提供一个",
                    true,
                ));
            }
            let keys_owned = keys_raw.or(combo_keys);
            let text = string_arg(args, "text");
            if keys_owned.is_none() && text.filter(|v| !v.is_empty()).is_none() {
                return Err(tool_error(
                    "INVALID_TOOL_ARGS",
                    "keys/combo 和 text 至少提供一个",
                    true,
                ));
            }
            let element_id = string_arg(args, "element_id")
                .map(str::trim)
                .filter(|value| !value.is_empty())
                .map(str::to_string);
            if let Some(element_id) = element_id.as_deref() {
                if element_id.starts_with("a11y_") {
                    crate::a11y::focus_element_for_keys(element_id)
                        .await
                        .map_err(map_a11y_error)?;
                }
            }
            let focused = focus_window_from_args(args).await?;
            let delay_ms = int_arg(args, "delay_ms")
                .unwrap_or(12)
                .clamp(0, 1000) as u64;
            let mut out = crate::computer::keys(
                keys_owned.as_deref(),
                text,
                delay_ms,
                element_id.as_deref(),
            )
            .await
            .map_err(|message| tool_error("KEYS_FAILED", message, true))?;
            if let Some(window) = focused {
                if let Some(map) = out.as_object_mut() {
                    map.insert("focusedWindow".into(), window);
                }
            }
            Ok(out)
        }
        "pointer" => {
            reject_unknown_args(
                obj,
                &[
                    "action",
                    "x",
                    "y",
                    "to_x",
                    "to_y",
                    "duration_ms",
                    "screenshot_id",
                    "button",
                    "clicks",
                    "direction",
                    "amount",
                    "app",
                    "window_id",
                    "title",
                ],
            )?;
            let action = string_arg(args, "action")
                .ok_or_else(|| tool_error("INVALID_TOOL_ARGS", "缺少 action", true))?;
            let screenshot_id = string_arg(args, "screenshot_id");
            match action {
                "move" => {
                    let x = int_arg(args, "x")
                        .ok_or_else(|| tool_error("INVALID_TOOL_ARGS", "move 需要 x", true))?;
                    let y = int_arg(args, "y")
                        .ok_or_else(|| tool_error("INVALID_TOOL_ARGS", "move 需要 y", true))?;
                    let resolved = crate::computer::resolve_pointer(
                        &ctx.run_id,
                        screenshot_id,
                        x,
                        y,
                        None,
                    )
                    .map_err(|message| tool_error("STALE_SCREENSHOT", message, true))?;
                    focus_window_from_args(args).await?;
                    let mut out = crate::computer::pointer_move(resolved.x, resolved.y)
                        .await
                        .map_err(|message| tool_error("POINTER_FAILED", message, true))?;
                    annotate_pointer_result(&mut out, &resolved);
                    Ok(out)
                }
                "click" | "double_click" | "right_click" => {
                    let (default_button, default_clicks) = match action {
                        "double_click" => (1u32, 2u32),
                        "right_click" => (3u32, 1u32),
                        _ => (
                            int_arg(args, "button").unwrap_or(1).clamp(1, 9) as u32,
                            int_arg(args, "clicks").unwrap_or(1).clamp(1, 10) as u32,
                        ),
                    };
                    let x = int_arg(args, "x");
                    let y = int_arg(args, "y");
                    if screenshot_id.is_some() && (x.is_none() || y.is_none()) {
                        return Err(tool_error(
                            "INVALID_TOOL_ARGS",
                            "提供 screenshot_id 时必须同时提供 x 和 y",
                            true,
                        ));
                    }
                    let resolved = if let (Some(x), Some(y)) = (x, y) {
                        Some(
                            crate::computer::resolve_pointer(
                                &ctx.run_id,
                                screenshot_id,
                                x,
                                y,
                                None,
                            )
                            .map_err(|message| tool_error("STALE_SCREENSHOT", message, true))?,
                        )
                    } else {
                        None
                    };
                    focus_window_from_args(args).await?;
                    let (click_x, click_y) = resolved
                        .as_ref()
                        .map(|item| (Some(item.x), Some(item.y)))
                        .unwrap_or((x, y));
                    let mut out = crate::computer::pointer_click(
                        click_x,
                        click_y,
                        default_button,
                        default_clicks,
                    )
                    .await
                    .map_err(|message| tool_error("POINTER_FAILED", message, true))?;
                    if let Some(resolved) = resolved.as_ref() {
                        annotate_pointer_result(&mut out, resolved);
                    }
                    Ok(out)
                }
                "drag" => {
                    let x = int_arg(args, "x")
                        .ok_or_else(|| tool_error("INVALID_TOOL_ARGS", "drag 需要 x", true))?;
                    let y = int_arg(args, "y")
                        .ok_or_else(|| tool_error("INVALID_TOOL_ARGS", "drag 需要 y", true))?;
                    let to_x = int_arg(args, "to_x")
                        .ok_or_else(|| tool_error("INVALID_TOOL_ARGS", "drag 需要 to_x", true))?;
                    let to_y = int_arg(args, "to_y")
                        .ok_or_else(|| tool_error("INVALID_TOOL_ARGS", "drag 需要 to_y", true))?;
                    let duration_ms = int_arg(args, "duration_ms")
                        .unwrap_or(300)
                        .clamp(0, 2_000) as u64;
                    let resolved = crate::computer::resolve_pointer(
                        &ctx.run_id,
                        screenshot_id,
                        x,
                        y,
                        Some((to_x, to_y)),
                    )
                    .map_err(|message| tool_error("STALE_SCREENSHOT", message, true))?;
                    focus_window_from_args(args).await?;
                    let (to_x, to_y) = resolved.to.unwrap_or((to_x, to_y));
                    let mut out = crate::computer::pointer_drag(
                        resolved.x,
                        resolved.y,
                        to_x,
                        to_y,
                        duration_ms,
                    )
                    .await
                    .map_err(|message| tool_error("POINTER_FAILED", message, true))?;
                    annotate_pointer_result(&mut out, &resolved);
                    Ok(out)
                }
                "scroll" => {
                    if screenshot_id.is_some() {
                        let _ = crate::computer::resolve_pointer(
                            &ctx.run_id,
                            screenshot_id,
                            0,
                            0,
                            None,
                        )
                        .map_err(|message| tool_error("STALE_SCREENSHOT", message, true))?;
                    }
                    focus_window_from_args(args).await?;
                    let direction = string_arg(args, "direction").unwrap_or("down");
                    let amount = int_arg(args, "amount").unwrap_or(1).clamp(1, 50) as u32;
                    crate::computer::pointer_scroll(direction, amount)
                        .await
                        .map_err(|message| tool_error("POINTER_FAILED", message, true))
                }
                "get" => crate::computer::mouse_location()
                    .await
                    .map_err(|message| tool_error("POINTER_FAILED", message, true)),
                other => Err(tool_error(
                    "INVALID_TOOL_ARGS",
                    format!("不支持的 pointer action: {other}"),
                    true,
                )),
            }
        }
        "ui_tree" => {
            reject_unknown_args(
                obj,
                &["filter", "max_nodes", "app", "window_id", "title", "depth"],
            )?;
            let window_id = window_id_arg(args, "window_id");
            let query = crate::computer::UiTreeQuery {
                filter: string_arg(args, "filter"),
                max_nodes: int_arg(args, "max_nodes").map(|value| value.clamp(1, 2000) as usize),
                app: string_arg(args, "app"),
                window_id: window_id.as_deref(),
                title: string_arg(args, "title"),
                depth: int_arg(args, "depth").map(|value| value.clamp(1, 64) as usize),
            };
            let out = crate::computer::ui_tree(query)
                .await
                .map_err(|message| map_computer_error("UI_TREE_FAILED", message, true))?;
            crate::computer::invalidate_screenshots(&ctx.run_id);
            Ok(out)
        }
        "ui_action" => {
            reject_unknown_args(
                obj,
                &[
                    "action",
                    "window_id",
                    "element_id",
                    "title",
                    "app",
                    "value",
                    "path",
                    "actions",
                    "delivery",
                    "x",
                    "y",
                    "width",
                    "height",
                ],
            )?;
            let action = string_arg(args, "action")
                .filter(|value| !value.trim().is_empty())
                .ok_or_else(|| tool_error("INVALID_TOOL_ARGS", "缺少 action", true))?;
            let action_lower = action.trim().to_ascii_lowercase();
            let element_id_raw = string_arg(args, "element_id")
                .map(str::trim)
                .filter(|value| !value.is_empty())
                .map(str::to_string);
            let is_element_action = matches!(
                action_lower.as_str(),
                "press"
                    | "setvalue"
                    | "set_value"
                    | "select"
                    | "scrollto"
                    | "scroll_to"
                    | "showmenu"
                    | "show_menu"
                    | "menu"
                    | "batch"
            ) || (action_lower == "focus"
                && element_id_raw
                    .as_deref()
                    .map(|id| id.starts_with("a11y_"))
                    .unwrap_or(false));
            if is_element_action {
                if let Some(delivery) = string_arg(args, "delivery") {
                    if !matches!(delivery.trim().to_ascii_lowercase().as_str(), "auto" | "foreground") {
                        return Err(tool_error(
                            "INVALID_TOOL_ARGS",
                            "delivery 只能是 auto 或 foreground",
                            true,
                        ));
                    }
                }
                let value = string_arg(args, "value");
                let path: Option<Vec<String>> = match args.get("path") {
                    None | Some(Value::Null) => None,
                    Some(Value::Array(items)) => {
                        if items.len() < 2 || items.len() > 8 {
                            return Err(tool_error(
                                "INVALID_TOOL_ARGS",
                                "menu path 需要 2–8 段字符串",
                                true,
                            ));
                        }
                        Some(
                            items
                                .iter()
                                .map(|item| {
                                    item.as_str()
                                        .map(str::trim)
                                        .filter(|text| !text.is_empty())
                                        .map(str::to_string)
                                        .ok_or_else(|| {
                                            tool_error(
                                                "INVALID_TOOL_ARGS",
                                                "menu path 每段必须是非空字符串",
                                                true,
                                            )
                                        })
                                })
                                .collect::<Result<Vec<_>, _>>()?,
                        )
                    }
                    Some(_) => {
                        return Err(tool_error(
                            "INVALID_TOOL_ARGS",
                            "menu path 必须是字符串数组",
                            true,
                        ))
                    }
                };
                let actions: Option<Vec<Value>> = match args.get("actions") {
                    None | Some(Value::Null) => None,
                    Some(Value::Array(items)) => {
                        if items.is_empty() || items.len() > 10 {
                            return Err(tool_error(
                                "INVALID_TOOL_ARGS",
                                "batch actions 需要 1–10 项",
                                true,
                            ));
                        }
                        for item in items {
                            let Some(map) = item.as_object() else {
                                return Err(tool_error(
                                    "INVALID_TOOL_ARGS",
                                    "batch actions 项必须是对象",
                                    true,
                                ));
                            };
                            let has_id = map
                                .get("elementId")
                                .or_else(|| map.get("element_id"))
                                .and_then(Value::as_str)
                                .map(|text| !text.trim().is_empty())
                                .unwrap_or(false);
                            let has_action = map
                                .get("action")
                                .and_then(Value::as_str)
                                .map(|text| !text.trim().is_empty())
                                .unwrap_or(false);
                            if !has_id || !has_action {
                                return Err(tool_error(
                                    "INVALID_TOOL_ARGS",
                                    "batch actions 项需要 elementId 和 action",
                                    true,
                                ));
                            }
                            if let Some(value) = map.get("value") {
                                if !value.is_string() && !value.is_null() {
                                    return Err(tool_error(
                                        "INVALID_TOOL_ARGS",
                                        "batch actions 的 value 必须是字符串",
                                        true,
                                    ));
                                }
                            }
                        }
                        Some(items.clone())
                    }
                    Some(_) => {
                        return Err(tool_error(
                            "INVALID_TOOL_ARGS",
                            "batch actions 必须是数组",
                            true,
                        ))
                    }
                };
                if action_lower == "menu" && path.is_none() {
                    return Err(tool_error(
                        "INVALID_TOOL_ARGS",
                        "menu 动作需要 path",
                        true,
                    ));
                }
                if action_lower == "batch" && actions.is_none() {
                    return Err(tool_error(
                        "INVALID_TOOL_ARGS",
                        "batch 动作需要 actions",
                        true,
                    ));
                }
                let window_id = window_id_arg(args, "window_id");
                let request = crate::a11y::ElementActionRequest {
                    app: string_arg(args, "app"),
                    window_id: window_id.as_deref(),
                    title: string_arg(args, "title"),
                    element_id: element_id_raw.as_deref(),
                    action,
                    value,
                    path: path.as_deref(),
                    actions: actions.as_deref(),
                };
                return crate::a11y::element_action(&request)
                    .await
                    .map_err(map_a11y_error);
            }
            let window_id = window_id_arg(args, "window_id")
                .or_else(|| window_id_arg(args, "element_id"));
            let target = crate::computer::WindowTarget {
                window_id: window_id.as_deref(),
                title: string_arg(args, "title"),
                app: string_arg(args, "app"),
            };
            crate::computer::ui_action(
                action,
                target,
                int_arg(args, "x"),
                int_arg(args, "y"),
                int_arg(args, "width"),
                int_arg(args, "height"),
            )
            .await
            .map_err(|message| map_computer_error("UI_ACTION_FAILED", message, true))
        }
        "list_apps" => {
            reject_unknown_args(obj, &[])?;
            crate::computer::list_apps()
                .await
                .map_err(|message| tool_error("LIST_APPS_FAILED", message, true))
        }
        _ => Err(tool_error(
            "INTERNAL_ERROR",
            format!("工具未分配到桌面控制模块: {name}"),
            false,
        )),
    }
}
