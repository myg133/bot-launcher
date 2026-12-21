use crate::cua::common::is_cua_tool;
use crate::new_id;
use crate::tools::ToolContext;
use agent_sidecar_contracts::Error;
use serde_json::{json, Value};
use sqlx::sqlite::SqlitePool;
use sqlx::Row;
use std::time::Instant;

fn truncate_preview(text: &str, max_chars: usize) -> String {
    if text.chars().count() <= max_chars {
        return text.to_string();
    }
    let mut out: String = text.chars().take(max_chars).collect();
    out.push('…');
    out
}

fn sanitize_args(tool: &str, args: &Value) -> String {
    let mut value = args.clone();
    if let Some(object) = value.as_object_mut() {
        if tool == "keys" {
            if let Some(text) = object.get("text").and_then(Value::as_str) {
                object.insert(
                    "text".into(),
                    json!(format!("<redacted {} chars>", text.chars().count())),
                );
            }
        }
        if tool == "ui_action" {
            if object.get("value").and_then(Value::as_str).is_some() {
                object.insert("value".into(), json!("<redacted>"));
            }
            if let Some(actions) = object.get_mut("actions").and_then(Value::as_array_mut) {
                for item in actions {
                    if let Some(map) = item.as_object_mut() {
                        if map.get("value").and_then(Value::as_str).is_some() {
                            map.insert("value".into(), json!("<redacted>"));
                        }
                    }
                }
            }
        }
    }
    let serialized = serde_json::to_string(&value).unwrap_or_else(|_| "{}".into());
    truncate_preview(&serialized, 1800)
}

fn summarize_result(result: &Result<Value, Error>) -> (String, Option<String>) {
    match result {
        Ok(value) => {
            let mut summary = serde_json::Map::new();
            for key in [
                "ok",
                "backend",
                "path",
                "screenshotId",
                "width",
                "height",
                "bytes",
                "action",
                "windowId",
                "chars",
                "exited",
                "exitCode",
                "truncated",
                "total",
                "detectionCount",
                "totalDetections",
            ] {
                if let Some(item) = value.get(key) {
                    summary.insert(key.into(), item.clone());
                }
            }
            if let Some(window) = value.get("window") {
                summary.insert("window".into(), window.clone());
            }
            let serialized =
                serde_json::to_string(&Value::Object(summary)).unwrap_or_else(|_| "{}".into());
            (truncate_preview(&serialized, 1800), None)
        }
        Err(error) => (
            json!({"ok": false, "message": truncate_preview(&error.message, 500)}).to_string(),
            Some(error.code.clone()),
        ),
    }
}

fn action_of(tool: &str, args: &Value) -> Option<String> {
    let obj = args.as_object()?;
    match tool {
        "pointer" => obj.get("action").and_then(Value::as_str).map(str::to_string),
        "ui_action" => obj.get("action").and_then(Value::as_str).map(str::to_string),
        "keys" => {
            if let Some(keys) = obj.get("keys").and_then(Value::as_str) {
                Some(format!("keys:{keys}"))
            } else if let Some(combo) = obj.get("combo").and_then(Value::as_array) {
                let joined = combo
                    .iter()
                    .filter_map(Value::as_str)
                    .collect::<Vec<_>>()
                    .join("+");
                Some(format!("combo:{joined}"))
            } else if obj.get("text").is_some() {
                Some("text".into())
            } else {
                Some("keys".into())
            }
        }
        "screenshot" => Some(if obj.get("window_id").is_some() || obj.get("title").is_some() || obj.get("app").is_some() {
            "window".into()
        } else if obj.get("region").is_some() {
            "region".into()
        } else {
            "display".into()
        }),
        "screen_detect" => Some("detect".into()),
        "ui_tree" => Some("tree".into()),
        "list_apps" => Some("list".into()),
        "open_app" => obj.get("command").and_then(Value::as_str).map(str::to_string),
        "open_file" => Some("open".into()),
        _ => None,
    }
}

pub async fn record_step(
    ctx: &ToolContext,
    tool: &str,
    args: &Value,
    result: &Result<Value, Error>,
    started: Instant,
) {
    if !is_cua_tool(tool) {
        return;
    }
    let obj = args.as_object();
    let app = obj
        .and_then(|map| map.get("app"))
        .and_then(Value::as_str)
        .map(str::to_string)
        .or_else(|| {
            result
                .as_ref()
                .ok()
                .and_then(|value| value.pointer("/window/appId"))
                .and_then(Value::as_str)
                .map(str::to_string)
        });
    let window_id = obj
        .and_then(|map| {
            map.get("window_id").and_then(|value| {
                value
                    .as_str()
                    .map(str::to_string)
                    .or_else(|| value.as_i64().map(|id| id.to_string()))
            })
        })
        .or_else(|| {
            result
                .as_ref()
                .ok()
                .and_then(|value| value.pointer("/window/id"))
                .and_then(Value::as_str)
                .map(str::to_string)
        });
    let window_title = obj
        .and_then(|map| map.get("title"))
        .and_then(Value::as_str)
        .map(str::to_string)
        .or_else(|| {
            result
                .as_ref()
                .ok()
                .and_then(|value| value.pointer("/window/name"))
                .and_then(Value::as_str)
                .map(str::to_string)
        });
    let screenshot_path = if matches!(tool, "screenshot" | "screen_detect") {
        obj.and_then(|map| map.get("path"))
            .and_then(Value::as_str)
            .map(str::to_string)
            .or_else(|| {
                result
                    .as_ref()
                    .ok()
                    .and_then(|value| value.get("path"))
                    .and_then(Value::as_str)
                    .map(str::to_string)
            })
    } else {
        None
    };
    let action = action_of(tool, args);
    let (result_preview, error_code) = summarize_result(result);
    let status = match result {
        Ok(_) => "ok",
        Err(error) if matches!(error.code.as_str(), "COMPUTER_STOPPED" | "COMPUTER_APP_BLOCKED") => "blocked",
        Err(_) => "failed",
    };
    let args_preview = sanitize_args(tool, args);
    let duration_ms = started.elapsed().as_millis().min(i64::MAX as u128) as i64;
    let now = crate::iso_now();
    let _ = sqlx::query(
        "INSERT INTO computer_steps(id, run_id, session_id, tool, action, app, window_id, \
         window_title, status, error_code, args_preview, result_preview, screenshot_path, \
         duration_ms, created_at) VALUES(?,?,?,?,?,?,?,?,?,?,?,?,?,?,?)",
    )
    .bind(new_id("cstep"))
    .bind(&ctx.run_id)
    .bind(&ctx.session_id)
    .bind(tool)
    .bind(&action)
    .bind(&app)
    .bind(&window_id)
    .bind(&window_title)
    .bind(status)
    .bind(&error_code)
    .bind(&args_preview)
    .bind(&result_preview)
    .bind(&screenshot_path)
    .bind(duration_ms)
    .bind(now)
    .execute(&ctx.pool)
    .await;
}

fn step_from_row(row: &sqlx::sqlite::SqliteRow) -> Value {
    let args_preview: String = row.try_get("args_preview").unwrap_or_else(|_| "{}".into());
    let result_preview: String = row.try_get("result_preview").unwrap_or_else(|_| "{}".into());
    json!({
        "id": row.try_get::<String, _>("id").unwrap_or_default(),
        "runId": row.try_get::<String, _>("run_id").unwrap_or_default(),
        "sessionId": row.try_get::<String, _>("session_id").unwrap_or_default(),
        "tool": row.try_get::<String, _>("tool").unwrap_or_default(),
        "action": row.try_get::<Option<String>, _>("action").unwrap_or_default(),
        "app": row.try_get::<Option<String>, _>("app").unwrap_or_default(),
        "windowId": row.try_get::<Option<String>, _>("window_id").unwrap_or_default(),
        "windowTitle": row.try_get::<Option<String>, _>("window_title").unwrap_or_default(),
        "status": row.try_get::<String, _>("status").unwrap_or_default(),
        "errorCode": row.try_get::<Option<String>, _>("error_code").unwrap_or_default(),
        "argsPreview": args_preview,
        "resultPreview": result_preview,
        "screenshotPath": row.try_get::<Option<String>, _>("screenshot_path").unwrap_or_default(),
        "durationMs": row.try_get::<i64, _>("duration_ms").unwrap_or(0),
        "createdAt": row.try_get::<String, _>("created_at").unwrap_or_default(),
    })
}

pub async fn list_steps(
    pool: &SqlitePool,
    run_id: Option<&str>,
    session_id: Option<&str>,
    limit: usize,
) -> Result<Vec<Value>, sqlx::Error> {
    let limit = limit.clamp(1, 200) as i64;
    let rows = match (run_id.filter(|v| !v.is_empty()), session_id.filter(|v| !v.is_empty())) {
        (Some(run_id), _) => {
            sqlx::query(
                "SELECT * FROM computer_steps WHERE run_id = ? ORDER BY created_at DESC, rowid DESC LIMIT ?",
            )
            .bind(run_id)
            .bind(limit)
            .fetch_all(pool)
            .await?
        }
        (None, Some(session_id)) => {
            sqlx::query(
                "SELECT * FROM computer_steps WHERE session_id = ? ORDER BY created_at DESC, rowid DESC LIMIT ?",
            )
            .bind(session_id)
            .bind(limit)
            .fetch_all(pool)
            .await?
        }
        (None, None) => {
            sqlx::query(
                "SELECT * FROM computer_steps ORDER BY created_at DESC, rowid DESC LIMIT ?",
            )
            .bind(limit)
            .fetch_all(pool)
            .await?
        }
    };
    Ok(rows.iter().map(step_from_row).collect())
}

pub async fn session_steps(pool: &SqlitePool, session_id: &str, limit: usize) -> Result<Vec<Value>, sqlx::Error> {
    let mut steps = list_steps(pool, None, Some(session_id), limit).await?;
    steps.reverse();
    Ok(steps)
}
