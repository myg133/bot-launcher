//! Background task tool handlers.

use super::*;

pub(super) async fn execute(
    name: &str,
    obj: &serde_json::Map<String, Value>,
    args: &Value,
    _notes_dir: &Path,
    ctx: &ToolContext,
) -> Result<Value, Error> {
    match name {
        "background_command" => {
            reject_unknown_args(obj, &["command", "pty"])?;
            let command = string_arg(args, "command")
                .map(str::trim)
                .filter(|value| !value.is_empty())
                .ok_or_else(|| tool_error("INVALID_TOOL_ARGS", "缺少 command", true))?;
            let pty = bool_arg(args, "pty").unwrap_or(false);
            ctx.background
                .spawn_task(
                    &ctx.pool,
                    &ctx.data_dir,
                    &ctx.workdir,
                    &ctx.session_id,
                    ctx.bot_id.as_deref(),
                    command,
                    &ctx.sandbox,
                    pty,
                )
                .await
                .map_err(|message| tool_error("BACKGROUND_COMMAND_FAILED", message, true))
        }
        "write_stdin" => {
            reject_unknown_args(obj, &["taskId", "text", "close"])?;
            let task_id = string_arg(args, "taskId")
                .filter(|value| !value.trim().is_empty())
                .ok_or_else(|| tool_error("INVALID_TOOL_ARGS", "缺少 taskId", true))?;
            let task = background::get_task(&ctx.pool, task_id)
                .await
                .map_err(db_err)?
                .filter(|task| task.session_id == ctx.session_id)
                .ok_or_else(|| tool_error("BACKGROUND_TASK_NOT_FOUND", "后台任务不存在", false))?;
            if task.status != "running" {
                return Err(tool_error(
                    "BACKGROUND_TASK_NOT_RUNNING",
                    format!("后台任务已结束（{}）", task.status),
                    false,
                ));
            }
            let text = string_arg(args, "text").unwrap_or("");
            if text.len() > 100_000 {
                return Err(tool_error(
                    "INVALID_TOOL_ARGS",
                    "text 不能超过 100KB",
                    true,
                ));
            }
            let close = bool_arg(args, "close").unwrap_or(false);
            ctx.background
                .write_stdin(task_id, text, close)
                .await
                .map_err(|message| tool_error("BACKGROUND_STDIN_FAILED", message, true))?;
            Ok(json!({
                "ok": true,
                "taskId": task_id,
                "bytes": text.len(),
                "closed": close
            }))
        }
        "background_status" => {
            reject_unknown_args(obj, &["taskId"])?;
            let task_id = string_arg(args, "taskId")
                .filter(|value| !value.trim().is_empty())
                .ok_or_else(|| tool_error("INVALID_TOOL_ARGS", "缺少 taskId", true))?;
            let mut view = background::task_view(&ctx.pool, task_id, true)
                .await
                .map_err(db_err)?
                .filter(|view| {
                    view.get("sessionId")
                        .and_then(Value::as_str)
                        .map(|session| session == ctx.session_id)
                        .unwrap_or(false)
                })
                .ok_or_else(|| tool_error("BACKGROUND_TASK_NOT_FOUND", "后台任务不存在", false))?;
            if let Some(object) = view.as_object_mut() {
                object.insert("ok".into(), json!(true));
            }
            Ok(view)
        }
        "background_list" => {
            reject_unknown_args(obj, &[])?;
            let tasks = background::list_tasks(&ctx.pool, Some(&ctx.session_id), 100)
                .await
                .map_err(db_err)?;
            Ok(json!({"ok": true, "tasks": tasks}))
        }
        "background_kill" => {
            reject_unknown_args(obj, &["taskId"])?;
            let task_id = string_arg(args, "taskId")
                .filter(|value| !value.trim().is_empty())
                .ok_or_else(|| tool_error("INVALID_TOOL_ARGS", "缺少 taskId", true))?;
            let task = background::get_task(&ctx.pool, task_id)
                .await
                .map_err(db_err)?
                .filter(|task| task.session_id == ctx.session_id)
                .ok_or_else(|| tool_error("BACKGROUND_TASK_NOT_FOUND", "后台任务不存在", false))?;
            if task.status != "running" {
                return Err(tool_error(
                    "BACKGROUND_TASK_NOT_RUNNING",
                    format!("后台任务已结束（{}）", task.status),
                    false,
                ));
            }
            let sent = ctx
                .background
                .kill(task_id)
                .await
                .map_err(|message| tool_error("BACKGROUND_KILL_FAILED", message, true))?;
            if !sent {
                return Err(tool_error(
                    "BACKGROUND_TASK_NOT_RUNNING",
                    "后台任务已不在运行",
                    false,
                ));
            }
            Ok(json!({"ok": true, "taskId": task_id, "killRequested": true}))
        }
        _ => Err(tool_error(
            "INTERNAL_ERROR",
            format!("工具未分配到后台任务模块: {name}"),
            false,
        )),
    }
}
