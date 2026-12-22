//! Session work locations and folder locks.

use super::*;

// ─────────────────────────── Workspace locations & locks ───────────────────────────

pub(super) async fn session_work_locations(pool: &SqlitePool, session_id: &str) -> Result<Vec<Value>, AppError> {
    let rows = sqlx::query("SELECT * FROM work_locations WHERE session_id = ? ORDER BY created_at ASC")
        .bind(session_id)
        .fetch_all(pool)
        .await
        .map_err(|e| db_error("list work locations", e))?;
    Ok(rows
        .iter()
        .map(|row| {
            json!({
                "id": row.try_get::<String, _>("id").unwrap_or_default(),
                "sessionId": row.try_get::<String, _>("session_id").unwrap_or_default(),
                "path": row.try_get::<String, _>("path").unwrap_or_default(),
                "label": row.try_get::<String, _>("label").unwrap_or_default(),
                "readOnly": row.try_get::<i64, _>("read_only").unwrap_or(0) != 0,
                "createdAt": row.try_get::<String, _>("created_at").unwrap_or_default(),
            })
        })
        .collect())
}

pub async fn work_location_roots(
    pool: &SqlitePool,
    session_id: &str,
) -> Vec<crate::tools::WorkRoot> {
    sqlx::query("SELECT path, read_only FROM work_locations WHERE session_id = ?")
        .bind(session_id)
        .fetch_all(pool)
        .await
        .unwrap_or_default()
        .into_iter()
        .filter_map(|row| {
            let path = row.try_get::<String, _>("path").ok()?;
            let path = std::fs::canonicalize(&path).unwrap_or_else(|_| PathBuf::from(path));
            Some(crate::tools::WorkRoot {
                path,
                read_only: row.try_get::<i64, _>("read_only").unwrap_or(0) != 0,
            })
        })
        .collect()
}

pub(super) async fn list_work_locations_handler(
    State(state): State<AppState>,
    Path(session_id): Path<String>,
) -> Result<Json<Value>, AppError> {
    let locations = session_work_locations(&state.inner.pool, &session_id).await?;
    Ok(Json(json!({"locations": locations})))
}

pub(super) async fn add_work_location_handler(
    State(state): State<AppState>,
    Path(session_id): Path<String>,
    Json(body): Json<Value>,
) -> Result<Response, AppError> {
    let exists: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM sessions WHERE id = ?")
        .bind(&session_id)
        .fetch_one(&state.inner.pool)
        .await
        .map_err(|e| db_error("check session", e))?;
    if exists == 0 {
        return Err(AppError::not_found("SESSION_NOT_FOUND", "会话不存在"));
    }
    let raw = body
        .get("path")
        .and_then(Value::as_str)
        .filter(|v| !v.trim().is_empty())
        .ok_or_else(|| AppError::bad_request("INVALID_WORK_LOCATION", "缺少 path"))?;
    let mut path = PathBuf::from(raw);
    if path.is_relative() {
        path = state.inner.cfg.data_dir.join(path);
    }
    tokio::fs::create_dir_all(&path)
        .await
        .map_err(|e| db_error("create work location", sqlx::Error::Io(e)))?;
    let canonical = std::fs::canonicalize(&path).unwrap_or(path);
    let id = new_id("wloc");
    let now = crate::iso_now();
    let label = body.get("label").and_then(Value::as_str).unwrap_or("");
    let read_only = body.get("readOnly").and_then(Value::as_bool).unwrap_or(false);
    sqlx::query(
        "INSERT INTO work_locations(id, session_id, path, label, read_only, created_at) \
         VALUES(?,?,?,?,?,?) ON CONFLICT(session_id, path) DO UPDATE SET \
         label = excluded.label, read_only = excluded.read_only",
    )
    .bind(&id)
    .bind(&session_id)
    .bind(canonical.to_string_lossy().to_string())
    .bind(label)
    .bind(if read_only { 1_i64 } else { 0 })
    .bind(&now)
    .execute(&state.inner.pool)
    .await
    .map_err(|e| db_error("insert work location", e))?;
    let locations = session_work_locations(&state.inner.pool, &session_id).await?;
    Ok((StatusCode::CREATED, Json(json!({"locations": locations}))).into_response())
}

pub(super) async fn remove_work_location_handler(
    State(state): State<AppState>,
    Path(id): Path<String>,
) -> Result<Json<Value>, AppError> {
    let result = sqlx::query("DELETE FROM work_locations WHERE id = ?")
        .bind(&id)
        .execute(&state.inner.pool)
        .await
        .map_err(|e| db_error("delete work location", e))?;
    if result.rows_affected() == 0 {
        return Err(AppError::not_found("WORK_LOCATION_NOT_FOUND", "工作位置不存在"));
    }
    Ok(Json(json!({"ok": true})))
}

pub(super) fn canonical_lock_path(raw: &str, data_dir: &FsPath) -> String {
    let path = PathBuf::from(raw);
    let path = if path.is_relative() { data_dir.join(path) } else { path };
    std::fs::canonicalize(&path)
        .unwrap_or(path)
        .to_string_lossy()
        .to_string()
}

pub async fn check_folder_lock(ctx: &ToolContext, target: &FsPath) -> Result<(), Error> {
    let target_text = target.to_string_lossy().to_string();
    let locks = sqlx::query("SELECT path, session_id, expires_at FROM folder_locks")
        .fetch_all(&ctx.pool)
        .await
        .map_err(|e| crate::tools::tool_error("LOCK_CHECK_FAILED", format!("检查目录锁失败: {e}"), true))?;
    let now = crate::iso_now();
    for row in locks {
        let path: String = row.try_get("path").unwrap_or_default();
        let session_id: String = row.try_get("session_id").unwrap_or_default();
        let expires: Option<String> = row.try_get("expires_at").ok().flatten();
        if expires.as_deref().map(|e| e <= now.as_str()).unwrap_or(false) {
            continue;
        }
        if session_id != ctx.session_id && target_text.starts_with(&path) {
            return Err(crate::tools::tool_error(
                "FOLDER_LOCKED",
                format!("目标目录已被会话 {session_id} 锁定: {path}"),
                true,
            ));
        }
    }
    Ok(())
}

pub(super) async fn acquire_folder_lock_handler(
    State(state): State<AppState>,
    Json(body): Json<Value>,
) -> Result<Json<Value>, AppError> {
    let session_id = body
        .get("sessionId")
        .and_then(Value::as_str)
        .filter(|v| !v.trim().is_empty())
        .ok_or_else(|| AppError::bad_request("INVALID_LOCK", "缺少 sessionId"))?;
    let raw = body
        .get("path")
        .and_then(Value::as_str)
        .filter(|v| !v.trim().is_empty())
        .ok_or_else(|| AppError::bad_request("INVALID_LOCK", "缺少 path"))?;
    let path = canonical_lock_path(raw, &state.inner.cfg.data_dir);
    let ttl = body.get("ttlSeconds").and_then(Value::as_i64).unwrap_or(3600).clamp(1, 86400);
    let now = crate::iso_now();
    let expires = crate::iso_seconds(chrono::Utc::now() + chrono::Duration::seconds(ttl));
    if let Some(row) = sqlx::query("SELECT * FROM folder_locks WHERE path = ?")
        .bind(&path)
        .fetch_optional(&state.inner.pool)
        .await
        .map_err(|e| db_error("get folder lock", e))?
    {
        let owner: String = row.try_get("session_id").unwrap_or_default();
        let existing_expires: Option<String> = row.try_get("expires_at").ok().flatten();
        let expired = existing_expires.as_deref().map(|e| e <= now.as_str()).unwrap_or(false);
        if owner != session_id && !expired {
            return Err(AppError::conflict("FOLDER_LOCKED", "目录已被其他会话锁定")
                .with_details(json!({"ownerSessionId": owner, "path": path})));
        }
        sqlx::query("UPDATE folder_locks SET session_id = ?, acquired_at = ?, expires_at = ? WHERE path = ?")
            .bind(session_id)
            .bind(&now)
            .bind(&expires)
            .bind(&path)
            .execute(&state.inner.pool)
            .await
            .map_err(|e| db_error("update folder lock", e))?;
    } else {
        sqlx::query("INSERT INTO folder_locks(path, session_id, acquired_at, expires_at) VALUES(?,?,?,?)")
            .bind(&path)
            .bind(session_id)
            .bind(&now)
            .bind(&expires)
            .execute(&state.inner.pool)
            .await
            .map_err(|e| db_error("insert folder lock", e))?;
    }
    Ok(Json(json!({"ok": true, "path": path, "sessionId": session_id, "expiresAt": expires})))
}

pub(super) async fn release_folder_lock_handler(
    State(state): State<AppState>,
    Json(body): Json<Value>,
) -> Result<Json<Value>, AppError> {
    let path = match body.get("path").and_then(Value::as_str) {
        Some(raw) => canonical_lock_path(raw, &state.inner.cfg.data_dir),
        None => return Err(AppError::bad_request("INVALID_LOCK", "缺少 path")),
    };
    let session_id = body.get("sessionId").and_then(Value::as_str);
    let result = if let Some(session_id) = session_id {
        sqlx::query("DELETE FROM folder_locks WHERE path = ? AND session_id = ?")
            .bind(&path)
            .bind(session_id)
            .execute(&state.inner.pool)
            .await
    } else {
        sqlx::query("DELETE FROM folder_locks WHERE path = ?")
            .bind(&path)
            .execute(&state.inner.pool)
            .await
    }
    .map_err(|e| db_error("release folder lock", e))?;
    Ok(Json(json!({"ok": true, "released": result.rows_affected() > 0})))
}

pub(super) async fn folder_lock_status_handler(
    State(state): State<AppState>,
    Query(params): Query<HashMap<String, String>>,
) -> Result<Json<Value>, AppError> {
    let session_id = params.get("sessionId").cloned().unwrap_or_default();
    let rows = sqlx::query(
        "SELECT * FROM folder_locks WHERE (? = '' OR session_id = ?) ORDER BY acquired_at DESC",
    )
    .bind(&session_id)
    .bind(&session_id)
    .fetch_all(&state.inner.pool)
    .await
    .map_err(|e| db_error("list folder locks", e))?;
    let locks: Vec<Value> = rows
        .iter()
        .map(|row| {
            json!({
                "path": row.try_get::<String, _>("path").unwrap_or_default(),
                "sessionId": row.try_get::<String, _>("session_id").unwrap_or_default(),
                "acquiredAt": row.try_get::<String, _>("acquired_at").unwrap_or_default(),
                "expiresAt": row.try_get::<Option<String>, _>("expires_at").ok().flatten(),
            })
        })
        .collect();
    Ok(Json(json!({"locks": locks})))
}
