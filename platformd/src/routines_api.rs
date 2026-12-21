//! Routine and todo API handlers, plus routine session binding, execution,
//! monitoring, loopback notification, and run scheduling helpers.

use super::*;

pub(super) async fn list_routines_handler(State(state): State<AppState>) -> Result<Json<Value>, AppError> {
    let routines = capabilities::list_routines(&state.inner.pool)
        .await
        .map_err(|e| db_error("list routines", e))?;
    Ok(Json(json!({ "routines": routines })))
}

fn validate_routine_input(input: &capabilities::RoutineInput, creating: bool) -> Result<(), AppError> {
    if creating {
        if input.title.as_deref().map(str::trim).unwrap_or("").is_empty() {
            return Err(AppError::bad_request("INVALID_ROUTINE", "缺少 title"));
        }
        if input.prompt.as_deref().map(str::trim).unwrap_or("").is_empty() {
            return Err(AppError::bad_request("INVALID_ROUTINE", "缺少 prompt"));
        }
        if input.schedule.is_none() {
            return Err(AppError::bad_request("INVALID_ROUTINE", "缺少 schedule"));
        }
    } else {
        if input.title.as_deref().map(str::trim) == Some("") {
            return Err(AppError::bad_request("INVALID_ROUTINE", "title 不能为空"));
        }
        if input.prompt.as_deref().map(str::trim) == Some("") {
            return Err(AppError::bad_request("INVALID_ROUTINE", "prompt 不能为空"));
        }
    }
    if let Some(schedule) = input.schedule.as_deref() {
        cron::CronSchedule::parse(schedule)
            .map_err(|message| AppError::bad_request("INVALID_ROUTINE", message))?;
    }
    Ok(())
}

pub(super) async fn create_routine_handler(
    State(state): State<AppState>,
    Json(payload): Json<Value>,
) -> Result<Response, AppError> {
    let mut input: capabilities::RoutineInput = parse_input(payload, "INVALID_ROUTINE")?;
    validate_routine_input(&input, true)?;
    if input.bot_id.as_deref().map(str::trim).unwrap_or("").is_empty()
        && input.group_id.as_deref().map(str::trim).unwrap_or("").is_empty()
    {
        input.bot_id = Some("pi".into());
    }
    ensure_scope_exists(
        &state,
        input.bot_id.as_deref(),
        input.group_id.as_deref(),
    )
    .await?;
    if let Some(session_id) = input.session_id.as_deref() {
        if fetch_session(&state.inner.pool, session_id).await?.is_none() {
            return Err(AppError::not_found("SESSION_NOT_FOUND", "会话不存在"));
        }
    }
    let routine = capabilities::create_routine(&state.inner.pool, &input)
        .await
        .map_err(|message| AppError::bad_request("INVALID_ROUTINE", message))?;
    Ok((StatusCode::CREATED, Json(json!({ "routine": routine }))).into_response())
}

pub(super) async fn get_routine_handler(
    State(state): State<AppState>,
    Path(id): Path<String>,
) -> Result<Json<Value>, AppError> {
    let routine = capabilities::get_routine(&state.inner.pool, &id)
        .await
        .map_err(|e| db_error("get routine", e))?
        .ok_or_else(|| AppError::not_found("ROUTINE_NOT_FOUND", "例行任务不存在"))?;
    let runs = capabilities::list_routine_runs(&state.inner.pool, &id)
        .await
        .map_err(|e| db_error("list routine runs", e))?;
    Ok(Json(json!({ "routine": routine, "runs": runs })))
}

pub(super) async fn update_routine_handler(
    State(state): State<AppState>,
    Path(id): Path<String>,
    Json(payload): Json<Value>,
) -> Result<Json<Value>, AppError> {
    let input: capabilities::RoutineInput = parse_input(payload, "INVALID_ROUTINE")?;
    validate_routine_input(&input, false)?;
    ensure_scope_exists(
        &state,
        input.bot_id.as_deref(),
        input.group_id.as_deref(),
    )
    .await?;
    let routine = capabilities::update_routine(&state.inner.pool, &id, &input)
        .await
        .map_err(|message| AppError::bad_request("INVALID_ROUTINE", message))?
        .ok_or_else(|| AppError::not_found("ROUTINE_NOT_FOUND", "例行任务不存在"))?;
    Ok(Json(json!({ "routine": routine })))
}

pub(super) async fn delete_routine_handler(
    State(state): State<AppState>,
    Path(id): Path<String>,
) -> Result<Json<Value>, AppError> {
    let deleted = capabilities::delete_routine(&state.inner.pool, &id)
        .await
        .map_err(|e| db_error("delete routine", e))?;
    if !deleted {
        return Err(AppError::not_found("ROUTINE_NOT_FOUND", "例行任务不存在"));
    }
    Ok(Json(json!({ "deleted": true })))
}

async fn set_routine_enabled_handler(
    state: &AppState,
    id: &str,
    enabled: bool,
) -> Result<Json<Value>, AppError> {
    let routine = capabilities::set_routine_enabled(&state.inner.pool, id, enabled)
        .await
        .map_err(|message| AppError::bad_request("INVALID_ROUTINE", message))?
        .ok_or_else(|| AppError::not_found("ROUTINE_NOT_FOUND", "例行任务不存在"))?;
    Ok(Json(json!({ "routine": routine })))
}

pub(super) async fn enable_routine_handler(
    State(state): State<AppState>,
    Path(id): Path<String>,
) -> Result<Json<Value>, AppError> {
    set_routine_enabled_handler(&state, &id, true).await
}

pub(super) async fn disable_routine_handler(
    State(state): State<AppState>,
    Path(id): Path<String>,
) -> Result<Json<Value>, AppError> {
    set_routine_enabled_handler(&state, &id, false).await
}

async fn ensure_routine_session(
    state: &AppState,
    routine: &capabilities::RoutineRow,
) -> Result<String, AppError> {
    if let Some(existing) = routine.session_id.as_deref() {
        if fetch_session(&state.inner.pool, existing).await?.is_some() {
            return Ok(existing.to_string());
        }
    }
    let session_id = new_id("sess");
    let mut title: String = format!("例行任务 · {}", routine.title);
    if title.chars().count() > 120 {
        title = title.chars().take(120).collect();
    }
    let group_id = routine
        .group_id
        .clone()
        .filter(|value| !value.trim().is_empty());
    let bot_id = routine
        .bot_id
        .clone()
        .filter(|value| !value.trim().is_empty());
    let bot_id = if group_id.is_none() && bot_id.is_none() {
        Some("pi".to_string())
    } else {
        bot_id
    };
    ensure_scope_exists(state, bot_id.as_deref(), group_id.as_deref()).await?;
    let kind = if group_id.is_some() { "group" } else { "chat" };
    let workdir = resolve_session_workdir(state, None, &session_id).await?;
    let workdir_text = workdir.to_string_lossy().to_string();
    let now = iso_now();
    sqlx::query(
        "INSERT INTO sessions(id, title, bot_id, group_id, kind, workdir, created_at, updated_at) \
         VALUES(?,?,?,?,?,?,?,?)",
    )
    .bind(&session_id)
    .bind(&title)
    .bind(&bot_id)
    .bind(&group_id)
    .bind(kind)
    .bind(&workdir_text)
    .bind(&now)
    .bind(&now)
    .execute(&state.inner.pool)
    .await
    .map_err(|e| db_error("create routine session", e))?;
    sqlx::query("UPDATE routines SET session_id = ?, updated_at = ? WHERE id = ?")
        .bind(&session_id)
        .bind(&now)
        .bind(&routine.id)
        .execute(&state.inner.pool)
        .await
        .map_err(|e| db_error("link routine session", e))?;
    Ok(session_id)
}

fn is_loopback_url(url: &str) -> bool {
    reqwest::Url::parse(url)
        .ok()
        .and_then(|parsed| parsed.host_str().map(|host| matches!(host, "127.0.0.1" | "localhost" | "::1")))
        .unwrap_or(false)
}

async fn send_routine_notify(state: &AppState, notify_url: Option<&str>, payload: &Value) {
    let Some(url) = notify_url.filter(|url| is_loopback_url(url)) else {
        return;
    };
    let _ = state
        .inner
        .http
        .post(url)
        .timeout(Duration::from_secs(5))
        .json(payload)
        .send()
        .await;
}

async fn monitor_routine_run(
    state: AppState,
    routine_id: String,
    run_id: String,
    notify_url: Option<String>,
) {
    let deadline = tokio::time::Instant::now() + Duration::from_secs(300);
    loop {
        if state
            .inner
            .shutdown
            .load(std::sync::atomic::Ordering::Relaxed)
            || tokio::time::Instant::now() >= deadline
        {
            return;
        }
        let row = sqlx::query("SELECT status, output_json, error_json FROM runs WHERE run_id = ?")
            .bind(&run_id)
            .fetch_optional(&state.inner.pool)
            .await;
        if let Ok(Some(row)) = row {
            let status: String = row.try_get("status").unwrap_or_else(|_| "running".into());
            if matches!(status.as_str(), "completed" | "failed" | "cancelled" | "suspended") {
                let output: Option<Value> = row
                    .try_get::<String, _>("output_json")
                    .ok()
                    .and_then(|text| serde_json::from_str(&text).ok());
                let error: Option<Value> = row
                    .try_get::<String, _>("error_json")
                    .ok()
                    .and_then(|text| serde_json::from_str(&text).ok());
                let error_text = error
                    .as_ref()
                    .and_then(|value| value.get("message"))
                    .and_then(Value::as_str)
                    .map(str::to_string);
                let now = iso_now();
                let _ = sqlx::query(
                    "UPDATE routines SET last_status = ?, last_error = ?, updated_at = ? WHERE id = ?",
                )
                .bind(&status)
                .bind(&error_text)
                .bind(&now)
                .bind(&routine_id)
                .execute(&state.inner.pool)
                .await;
                let _ = sqlx::query(
                    "UPDATE routine_runs SET status = ?, finished_at = ?, error = ? WHERE run_id = ?",
                )
                .bind(&status)
                .bind(&now)
                .bind(&error_text)
                .bind(&run_id)
                .execute(&state.inner.pool)
                .await;
                if let Some(url) = notify_url.as_deref() {
                    send_routine_notify(
                        &state,
                        Some(url),
                        &json!({
                            "kind": "routine",
                            "routineId": routine_id,
                            "runId": run_id,
                            "status": status,
                            "output": output,
                            "error": error,
                        }),
                    )
                    .await;
                }
                return;
            }
        }
        tokio::time::sleep(Duration::from_millis(150)).await;
    }
}

pub(super) async fn run_routine_once(
    state: &AppState,
    routine: &capabilities::RoutineRow,
) -> Result<Value, AppError> {
    let session_id = ensure_routine_session(state, routine).await?;
    match start_run_for_session(state, &session_id, &routine.prompt).await {
        Ok(started) => {
            let run_id = started
                .get("runId")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string();
            let _ = capabilities::record_routine_run(
                &state.inner.pool,
                &routine.id,
                Some(&session_id),
                Some(&run_id),
                "dispatched",
                None,
            )
            .await;
            let now = iso_now();
            let _ = sqlx::query(
                "UPDATE routines SET last_run_at = ?, last_status = 'dispatched', last_error = NULL, \
                 updated_at = ? WHERE id = ?",
            )
            .bind(&now)
            .bind(&now)
            .bind(&routine.id)
            .execute(&state.inner.pool)
            .await;
            if !run_id.is_empty() {
                tokio::spawn(monitor_routine_run(
                    state.clone(),
                    routine.id.clone(),
                    run_id.clone(),
                    routine.notify_url.clone(),
                ));
            }
            Ok(json!({
                "sessionId": session_id,
                "runId": run_id,
                "started": started
            }))
        }
        Err(error) => {
            let _ = capabilities::record_routine_run(
                &state.inner.pool,
                &routine.id,
                Some(&session_id),
                None,
                "failed",
                Some(&error.message),
            )
            .await;
            let now = iso_now();
            let _ = sqlx::query(
                "UPDATE routines SET last_run_at = ?, last_status = 'failed', last_error = ?, \
                 updated_at = ? WHERE id = ?",
            )
            .bind(&now)
            .bind(&error.message)
            .bind(&now)
            .bind(&routine.id)
            .execute(&state.inner.pool)
            .await;
            if let Some(url) = routine.notify_url.as_deref() {
                send_routine_notify(
                    state,
                    Some(url),
                    &json!({
                        "kind": "routine",
                        "routineId": routine.id,
                        "runId": Value::Null,
                        "status": "failed",
                        "error": {"code": error.code, "message": error.message},
                    }),
                )
                .await;
            }
            Err(error)
        }
    }
}

pub(super) async fn run_routine_handler(
    State(state): State<AppState>,
    Path(id): Path<String>,
) -> Result<Json<Value>, AppError> {
    let routine = capabilities::get_routine(&state.inner.pool, &id)
        .await
        .map_err(|e| db_error("get routine", e))?
        .ok_or_else(|| AppError::not_found("ROUTINE_NOT_FOUND", "例行任务不存在"))?;
    let result = run_routine_once(&state, &routine).await?;
    Ok(Json(json!({ "routineId": id, "result": result })))
}

pub(super) async fn list_routine_runs_handler(
    State(state): State<AppState>,
    Path(id): Path<String>,
) -> Result<Json<Value>, AppError> {
    let runs = capabilities::list_routine_runs(&state.inner.pool, &id)
        .await
        .map_err(|e| db_error("list routine runs", e))?;
    Ok(Json(json!({ "runs": runs })))
}

pub(super) async fn list_todos_handler(
    State(state): State<AppState>,
    Query(params): Query<HashMap<String, String>>,
) -> Result<Json<Value>, AppError> {
    let todos = capabilities::list_todos(
        &state.inner.pool,
        params.get("sessionId").map(String::as_str),
        params.get("botId").map(String::as_str),
    )
    .await
    .map_err(|e| db_error("list todos", e))?;
    Ok(Json(json!({ "todos": todos })))
}

pub(super) async fn create_todo_handler(
    State(state): State<AppState>,
    Json(payload): Json<Value>,
) -> Result<Response, AppError> {
    let obj = payload
        .as_object()
        .ok_or_else(|| AppError::bad_request("INVALID_TODO", "请求体必须是 JSON 对象"))?;
    let title = obj
        .get("title")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| AppError::bad_request("INVALID_TODO", "缺少 title"))?;
    if title.chars().count() > 500 {
        return Err(AppError::bad_request("INVALID_TODO", "待办标题超过 500 字符"));
    }
    let session_id = obj
        .get("sessionId")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty());
    let bot_id = obj
        .get("botId")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty());
    let due = obj.get("due").and_then(Value::as_str);
    let todo = capabilities::add_todo(
        &state.inner.pool,
        session_id,
        bot_id,
        title,
        due,
    )
    .await
    .map_err(|e| db_error("create todo", e))?;
    Ok((StatusCode::CREATED, Json(json!({ "todo": todo }))).into_response())
}

pub(super) async fn update_todo_handler(
    State(state): State<AppState>,
    Path(id): Path<String>,
    Json(payload): Json<Value>,
) -> Result<Json<Value>, AppError> {
    let obj = payload
        .as_object()
        .ok_or_else(|| AppError::bad_request("INVALID_TODO", "请求体必须是 JSON 对象"))?;
    let status = obj.get("status").and_then(Value::as_str);
    if let Some(status) = status {
        if !matches!(status, "open" | "doing" | "done" | "cancelled") {
            return Err(AppError::bad_request(
                "INVALID_TODO",
                "status 只能是 open / doing / done / cancelled",
            ));
        }
    }
    let notes = obj.get("notes").and_then(Value::as_str);
    let todo = capabilities::update_todo(&state.inner.pool, &id, status, notes)
        .await
        .map_err(|e| db_error("update todo", e))?
        .ok_or_else(|| AppError::not_found("TODO_NOT_FOUND", "待办不存在"))?;
    Ok(Json(json!({ "todo": todo })))
}

pub(crate) async fn routine_scheduler(state: AppState) {
    loop {
        tokio::time::sleep(Duration::from_secs(2)).await;
        if state.inner.shutdown.load(Ordering::Relaxed) {
            return;
        }
        let due = match capabilities::due_routines(&state.inner.pool).await {
            Ok(due) => due,
            Err(error) => {
                eprintln!("例行任务调度查询失败: {error}");
                continue;
            }
        };
        for routine in due {
            let outcome = run_routine_once(&state, &routine).await;
            let (status, error_text) = match &outcome {
                Ok(_) => ("dispatched", None),
                Err(error) => ("failed", Some(error.message.clone())),
            };
            if let Err(error) = capabilities::schedule_next_routine(
                &state.inner.pool,
                &routine,
                status,
                error_text.as_deref(),
            )
            .await
            {
                eprintln!("例行任务 {} 更新下次运行时间失败: {error}", routine.id);
            }
            if let Err(error) = outcome {
                eprintln!("例行任务 {} 运行失败: {} ({})", routine.id, error.message, error.code);
            }
        }
    }
}
