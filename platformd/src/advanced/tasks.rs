//! Subtask sessions, task CRUD, task messages, and session task values.

use super::*;

// ─────────────────────────── Subtasks & group plans ───────────────────────────

pub(super) async fn create_subtask_session(
    state: &AppState,
    assignee_bot_id: Option<&str>,
    parent_session_id: Option<&str>,
    title: &str,
) -> Result<(String, String), AppError> {
    let workdir: Option<String> = match parent_session_id {
        Some(parent) => sqlx::query_scalar("SELECT workdir FROM sessions WHERE id = ?")
            .bind(parent)
            .fetch_optional(&state.inner.pool)
            .await
            .map_err(|e| db_error("load parent workdir", e))?
            .flatten(),
        None => None,
    };
    let bot_id = match assignee_bot_id.filter(|v| !v.trim().is_empty()) {
        Some(bot) => Some(bot.to_string()),
        None => Some("pi".to_string()),
    };
    if let Some(bot) = &bot_id {
        if crate::capabilities::get_bot(&state.inner.pool, bot)
            .await
            .map_err(|e| db_error("check assignee bot", e))?
            .is_none()
        {
            return Err(AppError::not_found("BOT_NOT_FOUND", "指派的 Bot 不存在"));
        }
    }
    let session_id = new_id("sess");
    let workdir_path = match workdir.filter(|v| !v.trim().is_empty()) {
        Some(path) => PathBuf::from(path),
        None => state.inner.cfg.data_dir.join("workspaces").join(&session_id),
    };
    tokio::fs::create_dir_all(&workdir_path)
        .await
        .map_err(|e| db_error("create subtask workdir", sqlx::Error::Io(e)))?;
    let now = crate::iso_now();
    sqlx::query(
        "INSERT INTO sessions(id, title, bot_id, group_id, kind, workdir, created_at, updated_at) \
         VALUES(?,?,?,NULL,'task',?,?,?)",
    )
    .bind(&session_id)
    .bind(title)
    .bind(&bot_id)
    .bind(workdir_path.to_string_lossy().to_string())
    .bind(&now)
    .bind(&now)
    .execute(&state.inner.pool)
    .await
    .map_err(|e| db_error("create subtask session", e))?;
    Ok((session_id, workdir_path.to_string_lossy().to_string()))
}

pub(super) async fn launch_task_run(
    state: &AppState,
    task_id: &str,
    instruction: &str,
    assignee_bot_id: Option<&str>,
    parent_session_id: Option<&str>,
    title: &str,
) -> Result<(String, String), AppError> {
    let (session_id, _) =
        create_subtask_session(state, assignee_bot_id, parent_session_id, title).await?;
    let started = crate::start_run_for_session(state, &session_id, instruction).await?;
    let run_id = started
        .get("runId")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string();
    let now = crate::iso_now();
    sqlx::query(
        "UPDATE tasks SET session_id = ?, run_id = ?, status = 'running', updated_at = ? WHERE id = ?",
    )
    .bind(&session_id)
    .bind(&run_id)
    .bind(&now)
    .bind(task_id)
    .execute(&state.inner.pool)
    .await
    .map_err(|e| db_error("update task run", e))?;
    Ok((session_id, run_id))
}

pub(super) fn task_from_row(row: &sqlx::sqlite::SqliteRow) -> Value {
    json!({
        "id": row.try_get::<String, _>("id").unwrap_or_default(),
        "title": row.try_get::<String, _>("title").unwrap_or_default(),
        "instruction": row.try_get::<String, _>("instruction").unwrap_or_default(),
        "parentSessionId": row.try_get::<Option<String>, _>("parent_session_id").ok().flatten(),
        "parentRunId": row.try_get::<Option<String>, _>("parent_run_id").ok().flatten(),
        "assigneeBotId": row.try_get::<Option<String>, _>("assignee_bot_id").ok().flatten(),
        "groupId": row.try_get::<Option<String>, _>("group_id").ok().flatten(),
        "planId": row.try_get::<Option<String>, _>("plan_id").ok().flatten(),
        "sessionId": row.try_get::<Option<String>, _>("session_id").ok().flatten(),
        "runId": row.try_get::<Option<String>, _>("run_id").ok().flatten(),
        "status": row.try_get::<String, _>("status").unwrap_or_default(),
        "result": row.try_get::<Option<String>, _>("result").ok().flatten(),
        "error": row.try_get::<Option<String>, _>("error").ok().flatten(),
        "createdAt": row.try_get::<String, _>("created_at").unwrap_or_default(),
        "updatedAt": row.try_get::<String, _>("updated_at").unwrap_or_default(),
    })
}

pub(super) async fn create_subtask(
    state: &AppState,
    title: &str,
    instruction: &str,
    assignee_bot_id: Option<&str>,
    parent_session_id: Option<&str>,
    parent_run_id: Option<&str>,
    group_id: Option<&str>,
    plan_id: Option<&str>,
    launch: bool,
) -> Result<Value, AppError> {
    let id = new_id("task");
    let now = crate::iso_now();
    sqlx::query(
        "INSERT INTO tasks(id, title, instruction, parent_session_id, parent_run_id, \
         assignee_bot_id, group_id, plan_id, status, created_at, updated_at) \
         VALUES(?,?,?,?,?,?,?,?,'pending',?,?)",
    )
    .bind(&id)
    .bind(title)
    .bind(instruction)
    .bind(parent_session_id)
    .bind(parent_run_id)
    .bind(assignee_bot_id)
    .bind(group_id)
    .bind(plan_id)
    .bind(&now)
    .bind(&now)
    .execute(&state.inner.pool)
    .await
    .map_err(|e| db_error("create subtask", e))?;
    if launch {
        match launch_task_run(
            state,
            &id,
            instruction,
            assignee_bot_id,
            parent_session_id,
            title,
        )
        .await
        {
            Ok((_session_id, run_id)) => {
                ensure_task_monitor(state.clone(), id.clone(), run_id).await;
                return sqlx::query("SELECT * FROM tasks WHERE id = ?")
                    .bind(&id)
                    .fetch_one(&state.inner.pool)
                    .await
                    .map(|row| task_from_row(&row))
                    .map_err(|e| db_error("fetch task", e));
            }
            Err(error) => {
                let now = crate::iso_now();
                let _ = sqlx::query(
                    "UPDATE tasks SET status = 'failed', error = ?, updated_at = ? WHERE id = ?",
                )
                .bind(&error.message)
                .bind(&now)
                .bind(&id)
                .execute(&state.inner.pool)
                .await;
                return Err(error);
            }
        }
    }
    let row = sqlx::query("SELECT * FROM tasks WHERE id = ?")
        .bind(&id)
        .fetch_one(&state.inner.pool)
        .await
        .map_err(|e| db_error("fetch task", e))?;
    Ok(task_from_row(&row))
}

pub(super) async fn create_task_handler(
    State(state): State<AppState>,
    Json(body): Json<Value>,
) -> Result<Response, AppError> {
    let title = body
        .get("title")
        .and_then(Value::as_str)
        .filter(|v| !v.trim().is_empty())
        .unwrap_or("子任务");
    let instruction = body
        .get("instruction")
        .and_then(Value::as_str)
        .filter(|v| !v.trim().is_empty())
        .ok_or_else(|| AppError::bad_request("INVALID_TASK", "缺少 instruction"))?;
    let task = create_subtask(
        &state,
        title,
        instruction,
        body.get("assigneeBotId")
            .or_else(|| body.get("botId"))
            .and_then(Value::as_str),
        body.get("parentSessionId").and_then(Value::as_str),
        body.get("parentRunId").and_then(Value::as_str),
        body.get("groupId").and_then(Value::as_str),
        None,
        body.get("launch").and_then(Value::as_bool).unwrap_or(true),
    )
    .await?;
    Ok((StatusCode::CREATED, Json(json!({"task": task}))).into_response())
}

pub(super) async fn list_tasks_handler(
    State(state): State<AppState>,
    Query(params): Query<HashMap<String, String>>,
) -> Result<Json<Value>, AppError> {
    let parent = params.get("parentSessionId").cloned().unwrap_or_default();
    let rows = sqlx::query(
        "SELECT * FROM tasks WHERE (? = '' OR parent_session_id = ?) ORDER BY created_at DESC LIMIT 200",
    )
    .bind(&parent)
    .bind(&parent)
    .fetch_all(&state.inner.pool)
    .await
    .map_err(|e| db_error("list tasks", e))?;
    Ok(Json(json!({"tasks": rows.iter().map(task_from_row).collect::<Vec<_>>()})))
}

pub(super) async fn get_task_handler(
    State(state): State<AppState>,
    Path(id): Path<String>,
) -> Result<Json<Value>, AppError> {
    let row = sqlx::query("SELECT * FROM tasks WHERE id = ?")
        .bind(&id)
        .fetch_optional(&state.inner.pool)
        .await
        .map_err(|e| db_error("get task", e))?
        .ok_or_else(|| AppError::not_found("TASK_NOT_FOUND", "任务不存在"))?;
    Ok(Json(json!({"task": task_from_row(&row)})))
}

pub(super) async fn task_message_handler(
    State(state): State<AppState>,
    Path(id): Path<String>,
    Json(body): Json<Value>,
) -> Result<Json<Value>, AppError> {
    let text = body
        .get("text")
        .and_then(Value::as_str)
        .filter(|v| !v.trim().is_empty())
        .ok_or_else(|| AppError::bad_request("INVALID_TASK_MESSAGE", "缺少 text"))?;
    let row = sqlx::query("SELECT * FROM tasks WHERE id = ?")
        .bind(&id)
        .fetch_optional(&state.inner.pool)
        .await
        .map_err(|e| db_error("get task", e))?
        .ok_or_else(|| AppError::not_found("TASK_NOT_FOUND", "任务不存在"))?;
    let session_id: Option<String> = row.try_get("session_id").ok().flatten();
    let Some(session_id) = session_id else {
        return Err(AppError::bad_request("TASK_NO_SESSION", "任务尚未创建会话"));
    };
    let active: Option<String> = sqlx::query_scalar(
        "SELECT run_id FROM runs WHERE session_id = ? AND status IN ('dispatching','running') LIMIT 1",
    )
    .bind(&session_id)
    .fetch_optional(&state.inner.pool)
    .await
    .map_err(|e| db_error("check task active run", e))?;
    if active.is_some() {
        return Err(AppError::conflict("SESSION_BUSY", "任务仍在运行，请等待完成或先取消"));
    }
    let started = crate::start_run_for_session(&state, &session_id, text).await?;
    let run_id = started
        .get("runId")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string();
    let now = crate::iso_now();
    sqlx::query("UPDATE tasks SET run_id = ?, status = 'running', updated_at = ? WHERE id = ?")
        .bind(&run_id)
        .bind(&now)
        .bind(&id)
        .execute(&state.inner.pool)
        .await
        .map_err(|e| db_error("update task message run", e))?;
    ensure_task_monitor(state.clone(), id.clone(), run_id.clone()).await;
    Ok(Json(json!({"ok": true, "taskId": id, "sessionId": session_id, "runId": run_id})))
}

pub(super) async fn cancel_task_handler(
    State(state): State<AppState>,
    Path(id): Path<String>,
) -> Result<Json<Value>, AppError> {
    let row = sqlx::query("SELECT * FROM tasks WHERE id = ?")
        .bind(&id)
        .fetch_optional(&state.inner.pool)
        .await
        .map_err(|e| db_error("get task", e))?
        .ok_or_else(|| AppError::not_found("TASK_NOT_FOUND", "任务不存在"))?;
    if let Some(run_id) = row.try_get::<Option<String>, _>("run_id").ok().flatten() {
        let _ = crate::cancel_run_internal(&state, &run_id).await;
    }
    let now = crate::iso_now();
    sqlx::query("UPDATE tasks SET status = 'cancelled', updated_at = ? WHERE id = ?")
        .bind(&now)
        .bind(&id)
        .execute(&state.inner.pool)
        .await
        .map_err(|e| db_error("cancel task", e))?;
    Ok(Json(json!({"ok": true, "taskId": id, "status": "cancelled"})))
}

pub(crate) async fn session_task_values(
    pool: &SqlitePool,
    session_id: &str,
) -> Result<Vec<Value>, sqlx::Error> {
    let rows = sqlx::query(
        "SELECT * FROM tasks WHERE parent_session_id = ? ORDER BY created_at DESC, rowid DESC LIMIT 50",
    )
    .bind(session_id)
    .fetch_all(pool)
    .await?;
    Ok(rows.iter().map(task_from_row).collect())
}
