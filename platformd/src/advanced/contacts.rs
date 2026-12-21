//! Contact entries.

use super::*;

pub(super) fn contact_entry_from_row(row: &sqlx::sqlite::SqliteRow) -> Value {
    json!({
        "id": row.try_get::<String, _>("id").unwrap_or_default(),
        "name": row.try_get::<String, _>("name").unwrap_or_default(),
        "email": row.try_get::<String, _>("email").unwrap_or_default(),
        "phone": row.try_get::<String, _>("phone").unwrap_or_default(),
        "notes": row.try_get::<String, _>("notes").unwrap_or_default(),
        "createdAt": row.try_get::<String, _>("created_at").unwrap_or_default(),
    })
}

pub(super) async fn list_contacts_handler(
    State(state): State<AppState>,
    Query(params): Query<HashMap<String, String>>,
) -> Result<Json<Value>, AppError> {
    let q = params.get("q").cloned().unwrap_or_default();
    let pattern = format!("%{q}%");
    let rows = sqlx::query(
        "SELECT * FROM contacts WHERE (? = '' OR name LIKE ? OR email LIKE ? OR phone LIKE ? OR notes LIKE ?) \
         ORDER BY name ASC",
    )
    .bind(&q)
    .bind(&pattern)
    .bind(&pattern)
    .bind(&pattern)
    .bind(&pattern)
    .fetch_all(&state.inner.pool)
    .await
    .map_err(|e| db_error("list contacts", e))?;
    Ok(Json(json!({"contacts": rows.iter().map(contact_entry_from_row).collect::<Vec<_>>()})))
}

pub(super) async fn create_contact_handler(
    State(state): State<AppState>,
    Json(body): Json<Value>,
) -> Result<Response, AppError> {
    let name = body
        .get("name")
        .and_then(Value::as_str)
        .filter(|v| !v.trim().is_empty())
        .ok_or_else(|| AppError::bad_request("INVALID_CONTACT", "缺少 name"))?;
    let id = new_id("ctc");
    let now = crate::iso_now();
    sqlx::query(
        "INSERT INTO contacts(id, name, email, phone, notes, created_at, updated_at) \
         VALUES(?,?,?,?,?,?,?)",
    )
    .bind(&id)
    .bind(name)
    .bind(body.get("email").and_then(Value::as_str).unwrap_or(""))
    .bind(body.get("phone").and_then(Value::as_str).unwrap_or(""))
    .bind(body.get("notes").and_then(Value::as_str).unwrap_or(""))
    .bind(&now)
    .bind(&now)
    .execute(&state.inner.pool)
    .await
    .map_err(|e| db_error("create contact", e))?;
    let row = sqlx::query("SELECT * FROM contacts WHERE id = ?")
        .bind(&id)
        .fetch_one(&state.inner.pool)
        .await
        .map_err(|e| db_error("fetch contact", e))?;
    Ok((StatusCode::CREATED, Json(json!({"contact": contact_entry_from_row(&row)}))).into_response())
}

pub(super) async fn delete_contact_handler(
    State(state): State<AppState>,
    Path(id): Path<String>,
) -> Result<Json<Value>, AppError> {
    let result = sqlx::query("DELETE FROM contacts WHERE id = ?")
        .bind(&id)
        .execute(&state.inner.pool)
        .await
        .map_err(|e| db_error("delete contact entry", e))?;
    if result.rows_affected() == 0 {
        return Err(AppError::not_found("CONTACT_NOT_FOUND", "联系人不存在"));
    }
    Ok(Json(json!({"ok": true})))
}
