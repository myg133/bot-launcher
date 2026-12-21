//! Bot collaboration, group plan, and task orchestration tools.

use super::*;

pub(super) async fn execute(
    def: &ToolDef,
    args: &Value,
    ctx: &ToolContext,
    obj: &serde_json::Map<String, Value>,
) -> Result<Value, Error> {
    let reject = |allowed: &[&str]| crate::tools::reject_unknown_args(obj, allowed);
    match def.name.as_str() {
        "ask_bot" | "send_to_bot" => {
            reject(&["toBotId", "body"])?;
            let state = require_state(ctx)?;
            let to_bot = crate::tools::string_arg(args, "toBotId")
                .ok_or_else(|| tool_string_error("INVALID_TOOL_ARGS", "缺少 toBotId"))?;
            let body = crate::tools::string_arg(args, "body")
                .filter(|v| !v.trim().is_empty())
                .ok_or_else(|| tool_string_error("INVALID_TOOL_ARGS", "缺少 body"))?;
            let from_bot = ctx.bot_id.clone().unwrap_or_else(|| "pi".into());
            let spawn = def.name == "ask_bot";
            send_bot_message(
                &state,
                &from_bot,
                to_bot,
                body,
                spawn,
                Some(&ctx.session_id),
                Some(&ctx.run_id),
            )
            .await
            .map_err(app_error_to_tool)
        }
        "read_bot_chats" => {
            reject(&["targetBotId"])?;
            let from_bot = ctx.bot_id.clone().unwrap_or_else(|| "pi".into());
            let target = crate::tools::string_arg(args, "targetBotId").unwrap_or("");
            let rows = sqlx::query(
                "SELECT * FROM bot_messages WHERE (from_bot = ? OR to_bot = ?) \
                 AND (? = '' OR from_bot = ? OR to_bot = ?) \
                 ORDER BY created_at DESC LIMIT 100",
            )
            .bind(&from_bot)
            .bind(&from_bot)
            .bind(target)
            .bind(target)
            .bind(target)
            .fetch_all(&ctx.pool)
            .await
            .map_err(db_err)?;
            let messages: Vec<Value> = rows
                .iter()
                .map(|row| {
                    json!({
                        "id": row.try_get::<String, _>("id").unwrap_or_default(),
                        "fromBotId": row.try_get::<String, _>("from_bot").unwrap_or_default(),
                        "toBotId": row.try_get::<String, _>("to_bot").unwrap_or_default(),
                        "sessionId": row.try_get::<Option<String>, _>("session_id").ok().flatten(),
                        "body": row.try_get::<String, _>("body").unwrap_or_default(),
                        "status": row.try_get::<String, _>("status").unwrap_or_default(),
                        "createdAt": row.try_get::<String, _>("created_at").unwrap_or_default(),
                    })
                })
                .collect();
            Ok(json!({"ok": true, "messages": messages}))
        }
        "group_plan" => {
            reject(&["groupId", "title", "tasks", "maxConcurrent", "timeoutSeconds"])?;
            let state = require_state(ctx)?;
            let group_id = crate::tools::string_arg(args, "groupId")
                .map(str::to_string)
                .or_else(|| ctx.group_id.clone())
                .ok_or_else(|| tool_string_error("INVALID_TOOL_ARGS", "当前不是群聊且缺少 groupId"))?;
            let group = crate::capabilities::get_group(&state.inner.pool, &group_id)
                .await
                .map_err(db_err)?
                .ok_or_else(|| tool_string_error("GROUP_NOT_FOUND", "群聊不存在"))?;
            let title = crate::tools::string_arg(args, "title").unwrap_or("协作计划");
            let steps = args
                .get("tasks")
                .and_then(Value::as_array)
                .cloned()
                .ok_or_else(|| tool_string_error("INVALID_TOOL_ARGS", "缺少 tasks 数组"))?;
            if steps.is_empty() {
                return Err(tool_string_error("INVALID_TOOL_ARGS", "tasks 不能为空"));
            }
            let plan_id = new_id("gplan");
            let now = crate::iso_now();
            let max_concurrent = match args.get("maxConcurrent") {
                None | Some(Value::Null) => 0_i64,
                Some(value) => value
                    .as_i64()
                    .filter(|value| (1..=50).contains(value))
                    .ok_or_else(|| {
                        tool_string_error(
                            "INVALID_TOOL_ARGS",
                            "maxConcurrent 需为 1–50 的整数（省略或 0 表示不限）",
                        )
                    })?,
            };
            let timeout_seconds = match args.get("timeoutSeconds") {
                None | Some(Value::Null) => 0_i64,
                Some(value) => value
                    .as_i64()
                    .filter(|value| (1..=86_400).contains(value))
                    .ok_or_else(|| {
                        tool_string_error(
                            "INVALID_TOOL_ARGS",
                            "timeoutSeconds 需为 1–86400 的整数（省略或 0 表示不限）",
                        )
                    })?,
            };
            let deadline_at = group_plan_deadline_after(timeout_seconds);
            sqlx::query(
                "INSERT INTO group_plans(id, group_id, session_id, title, status, max_concurrent, \
                 timeout_seconds, deadline_at, created_at, updated_at) \
                 VALUES(?,?,?,?, 'draft', ?, ?, ?, ?, ?)",
            )
            .bind(&plan_id)
            .bind(&group_id)
            .bind(&ctx.session_id)
            .bind(title)
            .bind(max_concurrent)
            .bind(timeout_seconds)
            .bind(&deadline_at)
            .bind(&now)
            .bind(&now)
            .execute(&state.inner.pool)
            .await
            .map_err(db_err)?;
            let mut ids = Vec::new();
            let mut pending_deps: Vec<(String, Vec<Value>)> = Vec::new();
            for (index, step) in steps.iter().enumerate() {
                let task_id = new_id("gtask");
                ids.push(task_id.clone());
                let step_title = step
                    .get("title")
                    .and_then(Value::as_str)
                    .unwrap_or("任务");
                let instruction = step
                    .get("instruction")
                    .and_then(Value::as_str)
                    .unwrap_or(step_title);
                let assignee = step
                    .get("assigneeBotId")
                    .or_else(|| step.get("botId"))
                    .and_then(Value::as_str)
                    .map(str::to_string)
                    .or_else(|| {
                        if index == 0 {
                            group.coordinator_bot_id.clone()
                        } else {
                            None
                        }
                    });
                sqlx::query(
                    "INSERT INTO group_tasks(id, plan_id, group_id, title, instruction, assignee_bot_id, \
                     status, depends_on, created_at, updated_at) VALUES(?,?,?,?,?,?,'pending','[]',?,?)",
                )
                .bind(&task_id)
                .bind(&plan_id)
                .bind(&group_id)
                .bind(step_title)
                .bind(instruction)
                .bind(&assignee)
                .bind(&now)
                .bind(&now)
                .execute(&state.inner.pool)
                .await
                .map_err(db_err)?;
                if let Some(deps) = step.get("dependsOn").and_then(Value::as_array) {
                    pending_deps.push((task_id.clone(), deps.clone()));
                }
            }
            for (task_id, deps) in pending_deps {
                let resolved: Vec<String> = deps
                    .iter()
                    .filter_map(|dep| {
                        dep.as_u64()
                            .and_then(|v| v.checked_sub(1))
                            .and_then(|i| ids.get(i as usize).cloned())
                            .or_else(|| dep.as_str().map(str::to_string))
                    })
                    .collect();
                sqlx::query("UPDATE group_tasks SET depends_on = ? WHERE id = ?")
                    .bind(serde_json::to_string(&resolved).unwrap_or_else(|_| "[]".into()))
                    .bind(&task_id)
                    .execute(&state.inner.pool)
                    .await
                    .map_err(db_err)?;
            }
            sqlx::query(
                "UPDATE group_plans SET status = 'running', updated_at = ? \
                 WHERE id = ? AND status = 'draft'",
            )
            .bind(crate::iso_now())
            .bind(&plan_id)
            .execute(&state.inner.pool)
            .await
            .map_err(db_err)?;
            ensure_group_plan_monitor(state.clone(), plan_id.clone()).await;
            let plan = get_group_plan_view(&state.inner.pool, &plan_id)
                .await
                .map_err(db_err)?
                .ok_or_else(|| tool_string_error("GROUP_PLAN_FAILED", "计划创建失败"))?;
            Ok(json!({"ok": true, "plan": plan}))
        }
        "group_plan_status" => {
            reject(&["planId"])?;
            let plan_id = crate::tools::string_arg(args, "planId")
                .ok_or_else(|| tool_string_error("INVALID_TOOL_ARGS", "缺少 planId"))?;
            let plan = get_group_plan_view(&ctx.pool, plan_id)
                .await
                .map_err(db_err)?
                .ok_or_else(|| tool_string_error("GROUP_PLAN_NOT_FOUND", "协作计划不存在"))?;
            Ok(json!({"ok": true, "plan": plan}))
        }
        "group_pause" => {
            reject(&["planId"])?;
            let plan_id = crate::tools::string_arg(args, "planId")
                .ok_or_else(|| tool_string_error("INVALID_TOOL_ARGS", "缺少 planId"))?;
            let updated = sqlx::query("UPDATE group_plans SET status='paused', updated_at=? WHERE id=?")
                .bind(crate::iso_now())
                .bind(plan_id)
                .execute(&ctx.pool)
                .await
                .map_err(db_err)?;
            if updated.rows_affected() == 0 {
                return Err(tool_string_error("GROUP_PLAN_NOT_FOUND", "协作计划不存在"));
            }
            Ok(json!({"ok": true, "planId": plan_id, "status": "paused"}))
        }
        "task_spawn" | "assign_task" => {
            reject(&["title", "instruction", "assigneeBotId"])?;
            let state = require_state(ctx)?;
            let instruction = crate::tools::string_arg(args, "instruction")
                .filter(|v| !v.trim().is_empty())
                .ok_or_else(|| tool_string_error("INVALID_TOOL_ARGS", "缺少 instruction"))?;
            let title = crate::tools::string_arg(args, "title").unwrap_or("子任务");
            let assignee = crate::tools::string_arg(args, "assigneeBotId");
            if def.name == "assign_task" && assignee.is_none() {
                return Err(tool_string_error("INVALID_TOOL_ARGS", "assign_task 需要 assigneeBotId"));
            }
            let task = create_subtask(
                &state,
                title,
                instruction,
                assignee,
                Some(&ctx.session_id),
                None,
                ctx.group_id.as_deref(),
                None,
                true,
            )
            .await
            .map_err(app_error_to_tool)?;
            Ok(json!({"ok": true, "task": task}))
        }
        "task_status" => {
            reject(&["taskId"])?;
            let task_id = crate::tools::string_arg(args, "taskId")
                .ok_or_else(|| tool_string_error("INVALID_TOOL_ARGS", "缺少 taskId"))?;
            let row = sqlx::query("SELECT * FROM tasks WHERE id = ?")
                .bind(task_id)
                .fetch_optional(&ctx.pool)
                .await
                .map_err(db_err)?
                .ok_or_else(|| tool_string_error("TASK_NOT_FOUND", "任务不存在"))?;
            Ok(json!({"ok": true, "task": task_from_row(&row)}))
        }
        "task_message" => {
            reject(&["taskId", "text"])?;
            let state = require_state(ctx)?;
            let task_id = crate::tools::string_arg(args, "taskId")
                .ok_or_else(|| tool_string_error("INVALID_TOOL_ARGS", "缺少 taskId"))?;
            let text = crate::tools::string_arg(args, "text")
                .filter(|v| !v.trim().is_empty())
                .ok_or_else(|| tool_string_error("INVALID_TOOL_ARGS", "缺少 text"))?;
            let row = sqlx::query("SELECT * FROM tasks WHERE id = ?")
                .bind(task_id)
                .fetch_optional(&state.inner.pool)
                .await
                .map_err(db_err)?
                .ok_or_else(|| tool_string_error("TASK_NOT_FOUND", "任务不存在"))?;
            let session_id: String = row
                .try_get::<Option<String>, _>("session_id")
                .ok()
                .flatten()
                .ok_or_else(|| tool_string_error("TASK_NO_SESSION", "任务尚未创建会话"))?;
            let started = crate::start_run_for_session(&state, &session_id, text)
                .await
                .map_err(app_error_to_tool)?;
            let run_id = started.get("runId").and_then(Value::as_str).unwrap_or("").to_string();
            let _ = sqlx::query("UPDATE tasks SET run_id=?, status='running', updated_at=? WHERE id=?")
                .bind(&run_id)
                .bind(crate::iso_now())
                .bind(task_id)
                .execute(&state.inner.pool)
                .await;
            ensure_task_monitor(state.clone(), task_id.to_string(), run_id.clone()).await;
            Ok(json!({"ok": true, "taskId": task_id, "runId": run_id, "status": "running"}))
        }
        "task_cancel" => {
            reject(&["taskId"])?;
            let state = require_state(ctx)?;
            let task_id = crate::tools::string_arg(args, "taskId")
                .ok_or_else(|| tool_string_error("INVALID_TOOL_ARGS", "缺少 taskId"))?;
            let row = sqlx::query("SELECT run_id FROM tasks WHERE id = ?")
                .bind(task_id)
                .fetch_optional(&state.inner.pool)
                .await
                .map_err(db_err)?
                .ok_or_else(|| tool_string_error("TASK_NOT_FOUND", "任务不存在"))?;
            if let Some(run_id) = row.try_get::<Option<String>, _>("run_id").ok().flatten() {
                let _ = crate::cancel_run_internal(&state, &run_id).await;
            }
            let _ = sqlx::query("UPDATE tasks SET status='cancelled', updated_at=? WHERE id=?")
                .bind(crate::iso_now())
                .bind(task_id)
                .execute(&state.inner.pool)
                .await;
            Ok(json!({"ok": true, "taskId": task_id, "status": "cancelled"}))
        }
        other => Err(crate::tools::tool_error(
            "TOOL_NOT_REGISTERED",
            format!("平台未注册工具 {other}"),
            false,
        )),
    }
}
