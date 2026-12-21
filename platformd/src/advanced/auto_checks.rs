//! Scheduled automatic checks.

use super::*;

// ─────────────────────────── Auto checks ───────────────────────────

pub(super) fn auto_check_from_row(row: &sqlx::sqlite::SqliteRow) -> Value {
    json!({
        "id": row.try_get::<String, _>("id").unwrap_or_default(),
        "botId": row.try_get::<Option<String>, _>("bot_id").ok().flatten(),
        "groupId": row.try_get::<Option<String>, _>("group_id").ok().flatten(),
        "sessionId": row.try_get::<Option<String>, _>("session_id").ok().flatten(),
        "title": row.try_get::<String, _>("title").unwrap_or_default(),
        "prompt": row.try_get::<String, _>("prompt").unwrap_or_default(),
        "schedule": row.try_get::<String, _>("schedule").unwrap_or_default(),
        "timezone": row.try_get::<String, _>("timezone").unwrap_or_default(),
        "enabled": row.try_get::<i64, _>("enabled").unwrap_or(0) != 0,
        "lastRunAt": row.try_get::<Option<String>, _>("last_run_at").ok().flatten(),
        "nextRunAt": row.try_get::<Option<String>, _>("next_run_at").ok().flatten(),
        "lastStatus": row.try_get::<Option<String>, _>("last_status").ok().flatten(),
        "lastError": row.try_get::<Option<String>, _>("last_error").ok().flatten(),
        "createdAt": row.try_get::<String, _>("created_at").unwrap_or_default(),
        "updatedAt": row.try_get::<String, _>("updated_at").unwrap_or_default(),
    })
}

pub(super) async fn list_auto_checks_handler(State(state): State<AppState>) -> Result<Json<Value>, AppError> {
    let rows = sqlx::query("SELECT * FROM auto_checks ORDER BY created_at DESC")
        .fetch_all(&state.inner.pool)
        .await
        .map_err(|e| db_error("list auto checks", e))?;
    Ok(Json(json!({"autoChecks": rows.iter().map(auto_check_from_row).collect::<Vec<_>>()})))
}

pub(super) async fn create_auto_check_handler(
    State(state): State<AppState>,
    Json(body): Json<Value>,
) -> Result<Response, AppError> {
    let title = body
        .get("title")
        .and_then(Value::as_str)
        .filter(|v| !v.trim().is_empty())
        .unwrap_or("自动检查");
    let prompt = body
        .get("prompt")
        .and_then(Value::as_str)
        .filter(|v| !v.trim().is_empty())
        .ok_or_else(|| AppError::bad_request("INVALID_AUTO_CHECK", "缺少 prompt"))?;
    let schedule = body
        .get("schedule")
        .and_then(Value::as_str)
        .filter(|v| !v.trim().is_empty())
        .ok_or_else(|| AppError::bad_request("INVALID_AUTO_CHECK", "缺少 schedule"))?;
    let timezone = body.get("timezone").and_then(Value::as_str).unwrap_or("local");
    let next_run = crate::capabilities::next_run_for_timezone(schedule, chrono::Utc::now(), timezone)
        .map_err(|message| AppError::bad_request("INVALID_AUTO_CHECK", message))?;
    let id = new_id("acheck");
    let now = crate::iso_now();
    sqlx::query(
        "INSERT INTO auto_checks(id, bot_id, group_id, session_id, title, prompt, schedule, \
         timezone, enabled, next_run_at, created_at, updated_at) VALUES(?,?,?,?,?,?,?,?,?,?,?,?)",
    )
    .bind(&id)
    .bind(body.get("botId").and_then(Value::as_str))
    .bind(body.get("groupId").and_then(Value::as_str))
    .bind(body.get("sessionId").and_then(Value::as_str))
    .bind(title)
    .bind(prompt)
    .bind(schedule)
    .bind(body.get("timezone").and_then(Value::as_str).unwrap_or("local"))
    .bind(if body.get("enabled").and_then(Value::as_bool).unwrap_or(true) { 1_i64 } else { 0 })
    .bind(&next_run)
    .bind(&now)
    .bind(&now)
    .execute(&state.inner.pool)
    .await
    .map_err(|e| db_error("create auto check", e))?;
    let row = sqlx::query("SELECT * FROM auto_checks WHERE id = ?")
        .bind(&id)
        .fetch_one(&state.inner.pool)
        .await
        .map_err(|e| db_error("fetch auto check", e))?;
    Ok((StatusCode::CREATED, Json(json!({"autoCheck": auto_check_from_row(&row)}))).into_response())
}

pub(super) async fn update_auto_check_handler(
    State(state): State<AppState>,
    Path(id): Path<String>,
    Json(body): Json<Value>,
) -> Result<Json<Value>, AppError> {
    let row = sqlx::query("SELECT * FROM auto_checks WHERE id = ?")
        .bind(&id)
        .fetch_optional(&state.inner.pool)
        .await
        .map_err(|e| db_error("get auto check", e))?
        .ok_or_else(|| AppError::not_found("AUTO_CHECK_NOT_FOUND", "自动检查不存在"))?;
    let mut title: String = row.try_get("title").unwrap_or_default();
    let mut prompt: String = row.try_get("prompt").unwrap_or_default();
    let mut schedule: String = row.try_get("schedule").unwrap_or_default();
    let mut enabled: i64 = row.try_get("enabled").unwrap_or(0);
    let mut next_run: Option<String> = row.try_get("next_run_at").ok().flatten();
    if let Some(value) = body.get("title").and_then(Value::as_str) {
        title = value.to_string();
    }
    if let Some(value) = body.get("prompt").and_then(Value::as_str) {
        prompt = value.to_string();
    }
    if let Some(value) = body.get("schedule").and_then(Value::as_str) {
        schedule = value.to_string();
        next_run = crate::capabilities::next_run_for(&schedule, chrono::Utc::now())
            .map_err(|message| AppError::bad_request("INVALID_AUTO_CHECK", message))?;
    }
    if let Some(value) = body.get("enabled").and_then(Value::as_bool) {
        enabled = if value { 1 } else { 0 };
    }
    let now = crate::iso_now();
    sqlx::query(
        "UPDATE auto_checks SET title=?, prompt=?, schedule=?, enabled=?, next_run_at=?, updated_at=? WHERE id=?",
    )
    .bind(&title)
    .bind(&prompt)
    .bind(&schedule)
    .bind(enabled)
    .bind(&next_run)
    .bind(&now)
    .bind(&id)
    .execute(&state.inner.pool)
    .await
    .map_err(|e| db_error("update auto check", e))?;
    let row = sqlx::query("SELECT * FROM auto_checks WHERE id = ?")
        .bind(&id)
        .fetch_one(&state.inner.pool)
        .await
        .map_err(|e| db_error("fetch auto check", e))?;
    Ok(Json(json!({"autoCheck": auto_check_from_row(&row)})))
}

pub(super) async fn delete_auto_check_handler(
    State(state): State<AppState>,
    Path(id): Path<String>,
) -> Result<Json<Value>, AppError> {
    let result = sqlx::query("DELETE FROM auto_checks WHERE id = ?")
        .bind(&id)
        .execute(&state.inner.pool)
        .await
        .map_err(|e| db_error("delete auto check", e))?;
    if result.rows_affected() == 0 {
        return Err(AppError::not_found("AUTO_CHECK_NOT_FOUND", "自动检查不存在"));
    }
    Ok(Json(json!({"ok": true})))
}

pub(super) async fn run_auto_check_once(state: &AppState, id: &str) -> Result<Value, AppError> {
    let row = sqlx::query("SELECT * FROM auto_checks WHERE id = ?")
        .bind(id)
        .fetch_optional(&state.inner.pool)
        .await
        .map_err(|e| db_error("get auto check", e))?
        .ok_or_else(|| AppError::not_found("AUTO_CHECK_NOT_FOUND", "自动检查不存在"))?;
    let prompt: String = row.try_get("prompt").unwrap_or_default();
    let schedule: String = row.try_get("schedule").unwrap_or_default();
    let title: String = row.try_get("title").unwrap_or_default();
    let mut session_id: Option<String> = row.try_get("session_id").ok().flatten();
    let bot_id: Option<String> = row.try_get("bot_id").ok().flatten();
    let group_id: Option<String> = row.try_get("group_id").ok().flatten();
    if session_id.is_none() {
        let new_session_id = new_id("sess");
        let workdir = state.inner.cfg.data_dir.join("workspaces").join(&new_session_id);
        tokio::fs::create_dir_all(&workdir)
            .await
            .map_err(|e| db_error("create auto check workdir", sqlx::Error::Io(e)))?;
        let now = crate::iso_now();
        sqlx::query(
            "INSERT INTO sessions(id, title, bot_id, group_id, kind, workdir, created_at, updated_at) \
             VALUES(?,?,?,?,?,?,?,?)",
        )
        .bind(&new_session_id)
        .bind(format!("自动检查: {title}"))
        .bind(&bot_id)
        .bind(&group_id)
        .bind(if group_id.is_some() { "group" } else { "chat" })
        .bind(workdir.to_string_lossy().to_string())
        .bind(&now)
        .bind(&now)
        .execute(&state.inner.pool)
        .await
        .map_err(|e| db_error("create auto check session", e))?;
        sqlx::query("UPDATE auto_checks SET session_id = ? WHERE id = ?")
            .bind(&new_session_id)
            .bind(id)
            .execute(&state.inner.pool)
            .await
            .map_err(|e| db_error("link auto check session", e))?;
        session_id = Some(new_session_id);
    }
    let sid = session_id.unwrap_or_default();
    let timezone: String = row.try_get("timezone").unwrap_or_else(|_| "local".into());
    let started = crate::start_run_for_session(state, &sid, &prompt).await;
    let now = crate::iso_now();
    let next_run = crate::capabilities::next_run_for_timezone(&schedule, chrono::Utc::now(), &timezone).ok().flatten();
    let (status, error_text) = match &started {
        Ok(_) => ("dispatched", None),
        Err(error) => ("failed", Some(error.message.clone())),
    };
    sqlx::query(
        "UPDATE auto_checks SET last_run_at=?, last_status=?, last_error=?, next_run_at=?, updated_at=? WHERE id=?",
    )
    .bind(&now)
    .bind(status)
    .bind(&error_text)
    .bind(&next_run)
    .bind(&now)
    .bind(id)
    .execute(&state.inner.pool)
    .await
    .map_err(|e| db_error("update auto check run", e))?;
    started
}

pub(super) async fn run_auto_check_handler(
    State(state): State<AppState>,
    Path(id): Path<String>,
) -> Result<Json<Value>, AppError> {
    let started = run_auto_check_once(&state, &id).await?;
    Ok(Json(json!({"ok": true, "started": started})))
}
