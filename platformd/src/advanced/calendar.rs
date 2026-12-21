//! Calendar events.

use super::*;

pub(super) fn calendar_from_row(row: &sqlx::sqlite::SqliteRow) -> Value {
    json!({
        "id": row.try_get::<String, _>("id").unwrap_or_default(),
        "title": row.try_get::<String, _>("title").unwrap_or_default(),
        "startAt": row.try_get::<String, _>("start_at").unwrap_or_default(),
        "endAt": row.try_get::<Option<String>, _>("end_at").ok().flatten(),
        "location": row.try_get::<String, _>("location").unwrap_or_default(),
        "notes": row.try_get::<String, _>("notes").unwrap_or_default(),
        "createdAt": row.try_get::<String, _>("created_at").unwrap_or_default(),
    })
}

pub(super) async fn list_calendar_handler(State(state): State<AppState>) -> Result<Json<Value>, AppError> {
    let rows = sqlx::query("SELECT * FROM calendar_events ORDER BY start_at ASC")
        .fetch_all(&state.inner.pool)
        .await
        .map_err(|e| db_error("list calendar", e))?;
    Ok(Json(json!({"events": rows.iter().map(calendar_from_row).collect::<Vec<_>>()})))
}

pub(super) async fn create_calendar_handler(
    State(state): State<AppState>,
    Json(body): Json<Value>,
) -> Result<Response, AppError> {
    let title = body
        .get("title")
        .and_then(Value::as_str)
        .filter(|v| !v.trim().is_empty())
        .ok_or_else(|| AppError::bad_request("INVALID_EVENT", "缺少 title"))?;
    let start_at = body
        .get("startAt")
        .and_then(Value::as_str)
        .filter(|v| !v.trim().is_empty())
        .ok_or_else(|| AppError::bad_request("INVALID_EVENT", "缺少 startAt"))?;
    let id = new_id("evt");
    let now = crate::iso_now();
    sqlx::query(
        "INSERT INTO calendar_events(id, title, start_at, end_at, location, notes, created_at, updated_at) \
         VALUES(?,?,?,?,?,?,?,?)",
    )
    .bind(&id)
    .bind(title)
    .bind(start_at)
    .bind(body.get("endAt").and_then(Value::as_str))
    .bind(body.get("location").and_then(Value::as_str).unwrap_or(""))
    .bind(body.get("notes").and_then(Value::as_str).unwrap_or(""))
    .bind(&now)
    .bind(&now)
    .execute(&state.inner.pool)
    .await
    .map_err(|e| db_error("create calendar event", e))?;
    let row = sqlx::query("SELECT * FROM calendar_events WHERE id = ?")
        .bind(&id)
        .fetch_one(&state.inner.pool)
        .await
        .map_err(|e| db_error("fetch event", e))?;
    Ok((StatusCode::CREATED, Json(json!({"event": calendar_from_row(&row)}))).into_response())
}

pub(super) async fn delete_calendar_handler(
    State(state): State<AppState>,
    Path(id): Path<String>,
) -> Result<Json<Value>, AppError> {
    let result = sqlx::query("DELETE FROM calendar_events WHERE id = ?")
        .bind(&id)
        .execute(&state.inner.pool)
        .await
        .map_err(|e| db_error("delete event", e))?;
    if result.rows_affected() == 0 {
        return Err(AppError::not_found("EVENT_NOT_FOUND", "日程不存在"));
    }
    Ok(Json(json!({"ok": true})))
}
