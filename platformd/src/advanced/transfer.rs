//! Chat search, session import/export, log export, and redaction.

use super::*;

// ─────────────────────────── Chat search / import / export / logs ───────────────────────────

pub(super) async fn chat_search_handler(
    State(state): State<AppState>,
    Query(params): Query<HashMap<String, String>>,
) -> Result<Json<Value>, AppError> {
    let q = params.get("q").cloned().unwrap_or_default();
    let session_id = params.get("sessionId").cloned().unwrap_or_default();
    let limit = params
        .get("limit")
        .and_then(|v| v.parse::<i64>().ok())
        .unwrap_or(50)
        .clamp(1, 200);
    let pattern = format!("%{q}%");
    let rows = sqlx::query(
        "SELECT m.id, m.session_id, m.role, m.text, m.run_id, m.created_at, s.title \
         FROM messages m LEFT JOIN sessions s ON s.id = m.session_id \
         WHERE (? = '' OR m.text LIKE ?) AND (? = '' OR m.session_id = ?) \
         ORDER BY m.created_at DESC, m.rowid DESC LIMIT ?",
    )
    .bind(&q)
    .bind(&pattern)
    .bind(&session_id)
    .bind(&session_id)
    .bind(limit)
    .fetch_all(&state.inner.pool)
    .await
    .map_err(|e| db_error("chat search", e))?;
    let matches: Vec<Value> = rows
        .iter()
        .map(|row| {
            json!({
                "messageId": row.try_get::<String, _>("id").unwrap_or_default(),
                "sessionId": row.try_get::<String, _>("session_id").unwrap_or_default(),
                "sessionTitle": row.try_get::<Option<String>, _>("title").ok().flatten(),
                "role": row.try_get::<String, _>("role").unwrap_or_default(),
                "text": row.try_get::<String, _>("text").unwrap_or_default(),
                "runId": row.try_get::<Option<String>, _>("run_id").ok().flatten(),
                "createdAt": row.try_get::<String, _>("created_at").unwrap_or_default(),
            })
        })
        .collect();
    Ok(Json(json!({"query": q, "matches": matches})))
}

pub(super) async fn export_session_handler(
    State(state): State<AppState>,
    Path(id): Path<String>,
) -> Result<Json<Value>, AppError> {
    let session = crate::fetch_session(&state.inner.pool, &id)
        .await?
        .ok_or_else(|| AppError::not_found("SESSION_NOT_FOUND", "会话不存在"))?;
    let message_rows = sqlx::query(
        "SELECT id, role, text, run_id, created_at FROM messages WHERE session_id = ? \
         ORDER BY created_at ASC, rowid ASC",
    )
    .bind(&id)
    .fetch_all(&state.inner.pool)
    .await
    .map_err(|e| db_error("export messages", e))?;
    let messages: Vec<Value> = message_rows
        .iter()
        .map(|row| {
            json!({
                "id": row.try_get::<String, _>("id").unwrap_or_default(),
                "role": row.try_get::<String, _>("role").unwrap_or_default(),
                "text": row.try_get::<String, _>("text").unwrap_or_default(),
                "runId": row.try_get::<Option<String>, _>("run_id").ok().flatten(),
                "createdAt": row.try_get::<String, _>("created_at").unwrap_or_default(),
            })
        })
        .collect();
    Ok(Json(json!({
        "exportedAt": crate::iso_now(),
        "formatVersion": 1,
        "session": {
            "id": session.id,
            "title": session.title,
            "botId": session.bot_id,
            "groupId": session.group_id,
            "kind": session.kind,
            "workdir": session.workdir,
            "createdAt": session.created_at,
            "updatedAt": session.updated_at,
        },
        "messages": messages
    })))
}

pub(super) async fn import_session_handler(
    State(state): State<AppState>,
    Json(body): Json<Value>,
) -> Result<Response, AppError> {
    let session_info = body
        .get("session")
        .cloned()
        .unwrap_or_else(|| json!({}));
    let title = session_info
        .get("title")
        .and_then(Value::as_str)
        .filter(|v| !v.trim().is_empty())
        .unwrap_or("导入会话");
    let bot_id = session_info
        .get("botId")
        .and_then(Value::as_str)
        .filter(|v| !v.trim().is_empty())
        .map(str::to_string)
        .or_else(|| Some("pi".to_string()));
    let group_id = session_info
        .get("groupId")
        .and_then(Value::as_str)
        .filter(|v| !v.trim().is_empty())
        .map(str::to_string);
    let session_id = new_id("sess");
    let workdir = state.inner.cfg.data_dir.join("workspaces").join(&session_id);
    tokio::fs::create_dir_all(&workdir)
        .await
        .map_err(|e| db_error("create imported workdir", sqlx::Error::Io(e)))?;
    let now = crate::iso_now();
    let kind = if group_id.is_some() { "group" } else { "chat" };
    sqlx::query(
        "INSERT INTO sessions(id, title, bot_id, group_id, kind, workdir, created_at, updated_at) \
         VALUES(?,?,?,?,?,?,?,?)",
    )
    .bind(&session_id)
    .bind(title)
    .bind(&bot_id)
    .bind(&group_id)
    .bind(kind)
    .bind(workdir.to_string_lossy().to_string())
    .bind(&now)
    .bind(&now)
    .execute(&state.inner.pool)
    .await
    .map_err(|e| db_error("insert imported session", e))?;
    let messages = body
        .get("messages")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    let mut imported = 0usize;
    for message in messages {
        let role = message.get("role").and_then(Value::as_str).unwrap_or("user");
        if !matches!(role, "user" | "assistant") {
            continue;
        }
        let text = message.get("text").and_then(Value::as_str).unwrap_or("");
        if text.is_empty() {
            continue;
        }
        let created = message
            .get("createdAt")
            .and_then(Value::as_str)
            .unwrap_or(&now);
        sqlx::query(
            "INSERT INTO messages(id, session_id, run_id, role, text, created_at) \
             VALUES(?,?,NULL,?,?,?)",
        )
        .bind(new_id("msg"))
        .bind(&session_id)
        .bind(role)
        .bind(text)
        .bind(created)
        .execute(&state.inner.pool)
        .await
        .map_err(|e| db_error("insert imported message", e))?;
        imported += 1;
    }
    let session = crate::fetch_session(&state.inner.pool, &session_id)
        .await?
        .ok_or_else(|| AppError::internal())?;
    Ok((StatusCode::CREATED, Json(json!({"session": session, "importedMessages": imported}))).into_response())
}

pub(super) fn redact_value(value: &Value) -> Value {
    match value {
        Value::Object(map) => {
            let mut out = serde_json::Map::new();
            for (key, item) in map {
                let lower = key.to_ascii_lowercase();
                if lower.contains("token")
                    || lower.contains("secret")
                    || lower.contains("password")
                    || lower.contains("authorization")
                    || lower.contains("apikey")
                    || lower.contains("api_key")
                    || lower.contains("argspreview")
                {
                    out.insert(key.clone(), json!("[REDACTED]"));
                } else {
                    out.insert(key.clone(), redact_value(item));
                }
            }
            Value::Object(out)
        }
        Value::Array(items) => Value::Array(items.iter().map(redact_value).collect()),
        Value::String(text) => {
            if text.starts_with("sk-")
                || text.starts_with("Bearer ")
                || text.starts_with("rpt_")
                || text.starts_with("chn_")
                || text.contains("sk-")
                || text.contains("Bearer ")
            {
                json!("[REDACTED]")
            } else {
                Value::String(text.clone())
            }
        }
        other => other.clone(),
    }
}

pub(super) async fn export_logs_handler(
    State(state): State<AppState>,
    Query(params): Query<HashMap<String, String>>,
) -> Result<Json<Value>, AppError> {
    let redact = params.get("redact").map(|v| v != "false").unwrap_or(true);
    let rows = sqlx::query(
        "SELECT id, created_at, category, action, actor, session_id, run_id, tool_name, \
         approval_id, detail_json FROM audit_log ORDER BY created_at DESC, rowid DESC LIMIT 1000",
    )
    .fetch_all(&state.inner.pool)
    .await
    .map_err(|e| db_error("export logs", e))?;
    let entries: Vec<Value> = rows
        .iter()
        .map(|row| {
            let detail: Value = row
                .try_get::<String, _>("detail_json")
                .ok()
                .and_then(|text| serde_json::from_str(&text).ok())
                .unwrap_or(Value::Null);
            let mut entry = json!({
                "id": row.try_get::<String, _>("id").unwrap_or_default(),
                "createdAt": row.try_get::<String, _>("created_at").unwrap_or_default(),
                "category": row.try_get::<String, _>("category").unwrap_or_default(),
                "action": row.try_get::<String, _>("action").unwrap_or_default(),
                "actor": row.try_get::<String, _>("actor").unwrap_or_default(),
                "sessionId": row.try_get::<Option<String>, _>("session_id").ok().flatten(),
                "runId": row.try_get::<Option<String>, _>("run_id").ok().flatten(),
                "toolName": row.try_get::<Option<String>, _>("tool_name").ok().flatten(),
                "approvalId": row.try_get::<Option<String>, _>("approval_id").ok().flatten(),
                "detail": detail,
            });
            if redact {
                entry = redact_value(&entry);
            }
            entry
        })
        .collect();
    Ok(Json(json!({
        "exportedAt": crate::iso_now(),
        "redacted": redact,
        "entries": entries
    })))
}
