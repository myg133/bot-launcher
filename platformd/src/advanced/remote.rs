//! Remote pairing and loopback command API.

use super::*;
use crate::crypto::sha256_hex;

// ─────────────────────────── Remote pairing / phone control ───────────────────────────

pub(super) async fn remote_pair_request_handler(
    State(state): State<AppState>,
    Json(body): Json<Value>,
) -> Result<Response, AppError> {
    let device_name = body
        .get("deviceName")
        .and_then(Value::as_str)
        .filter(|v| !v.trim().is_empty())
        .unwrap_or("phone");
    let code = format!(
        "{:06}",
        (uuid::Uuid::new_v4().as_u128() % 1_000_000) as u32
    );
    let id = new_id("rp");
    let now = crate::iso_now();
    let expires = crate::iso_seconds(chrono::Utc::now() + chrono::Duration::minutes(5));
    sqlx::query(
        "INSERT INTO remote_pairs(id, code_hash, device_name, status, created_at, expires_at) \
         VALUES(?,?,?,?,?,?)",
    )
    .bind(&id)
    .bind(sha256_hex(code.as_bytes()))
    .bind(device_name)
    .bind("pending")
    .bind(&now)
    .bind(&expires)
    .execute(&state.inner.pool)
    .await
    .map_err(|e| db_error("create remote pair", e))?;
    Ok((
        StatusCode::CREATED,
        Json(json!({
            "pairId": id,
            "code": code,
            "expiresAt": expires,
            "status": "pending"
        })),
    )
        .into_response())
}

pub(super) async fn remote_pair_approve_handler(
    State(state): State<AppState>,
    Json(body): Json<Value>,
) -> Result<Json<Value>, AppError> {
    let code = body
        .get("code")
        .and_then(Value::as_str)
        .filter(|v| !v.trim().is_empty())
        .ok_or_else(|| AppError::bad_request("INVALID_PAIR_CODE", "缺少 code"))?;
    let code_hash = sha256_hex(code.as_bytes());
    let row = sqlx::query(
        "SELECT * FROM remote_pairs WHERE code_hash = ? AND status = 'pending' ORDER BY created_at DESC LIMIT 1",
    )
    .bind(&code_hash)
    .fetch_optional(&state.inner.pool)
    .await
    .map_err(|e| db_error("find remote pair", e))?
    .ok_or_else(|| AppError::not_found("PAIR_NOT_FOUND", "配对码无效或已过期"))?;
    let expires: Option<String> = row.try_get("expires_at").ok().flatten();
    if expires.as_deref().map(|e| e <= crate::iso_now().as_str()).unwrap_or(false) {
        return Err(AppError::bad_request("PAIR_EXPIRED", "配对码已过期"));
    }
    let id: String = row.try_get("id").unwrap_or_default();
    let token = format!("rpt_{}", uuid::Uuid::new_v4().simple());
    let now = crate::iso_now();
    sqlx::query(
        "UPDATE remote_pairs SET token_hash = ?, status = 'approved', approved_at = ? WHERE id = ?",
    )
    .bind(sha256_hex(token.as_bytes()))
    .bind(&now)
    .bind(&id)
    .execute(&state.inner.pool)
    .await
    .map_err(|e| db_error("approve remote pair", e))?;
    Ok(Json(json!({
        "ok": true,
        "pairId": id,
        "token": token,
        "status": "approved",
        "deviceName": row.try_get::<String, _>("device_name").unwrap_or_default()
    })))
}

pub(super) async fn verify_remote_token(
    pool: &SqlitePool,
    headers: &axum::http::HeaderMap,
    body_token: Option<&str>,
) -> Result<(String, String), AppError> {
    let token = headers
        .get(axum::http::header::AUTHORIZATION)
        .and_then(|value| value.to_str().ok())
        .and_then(|value| value.strip_prefix("Bearer "))
        .or(body_token)
        .unwrap_or("");
    if token.is_empty() {
        return Err(AppError::new(StatusCode::UNAUTHORIZED, "UNAUTHORIZED", "缺少远程 token"));
    }
    let hash = sha256_hex(token.as_bytes());
    let row = sqlx::query("SELECT id, status FROM remote_pairs WHERE token_hash = ? AND status = 'approved'")
        .bind(&hash)
        .fetch_optional(pool)
        .await
        .map_err(|e| db_error("verify remote token", e))?;
    let Some(row) = row else {
        return Err(AppError::new(StatusCode::UNAUTHORIZED, "UNAUTHORIZED", "远程 token 无效"));
    };
    Ok((
        row.try_get("id").unwrap_or_default(),
        row.try_get("status").unwrap_or_default(),
    ))
}

pub(super) async fn remote_commands_handler(
    State(state): State<AppState>,
    headers: axum::http::HeaderMap,
    Json(body): Json<Value>,
) -> Result<Json<Value>, AppError> {
    let (pair_id, _) = verify_remote_token(
        &state.inner.pool,
        &headers,
        body.get("token").and_then(Value::as_str),
    )
    .await?;
    let kind = body
        .get("kind")
        .and_then(Value::as_str)
        .filter(|v| !v.trim().is_empty())
        .ok_or_else(|| AppError::bad_request("INVALID_REMOTE_COMMAND", "缺少 kind"))?;
    let payload = body.get("payload").cloned().unwrap_or_else(|| json!({}));
    let command_id = new_id("rcmd");
    let now = crate::iso_now();
    let result: Result<Value, AppError> = match kind {
        "ping" => Ok(json!({"ok": true, "pong": true, "pairId": pair_id})),
        "list_sessions" => {
            let rows = sqlx::query(
                "SELECT id, title, kind, created_at, updated_at FROM sessions ORDER BY updated_at DESC LIMIT 100",
            )
            .fetch_all(&state.inner.pool)
            .await
            .map_err(|e| db_error("remote list sessions", e))?;
            let sessions: Vec<Value> = rows
                .iter()
                .map(|row| {
                    json!({
                        "id": row.try_get::<String, _>("id").unwrap_or_default(),
                        "title": row.try_get::<String, _>("title").unwrap_or_default(),
                        "kind": row.try_get::<String, _>("kind").unwrap_or_default(),
                        "updatedAt": row.try_get::<String, _>("updated_at").unwrap_or_default(),
                    })
                })
                .collect();
            Ok(json!({"ok": true, "sessions": sessions}))
        }
        "send_message" => {
            let session_id = payload
                .get("sessionId")
                .and_then(Value::as_str)
                .ok_or_else(|| AppError::bad_request("INVALID_REMOTE_COMMAND", "缺少 sessionId"))?;
            let text = payload
                .get("text")
                .and_then(Value::as_str)
                .filter(|v| !v.trim().is_empty())
                .ok_or_else(|| AppError::bad_request("INVALID_REMOTE_COMMAND", "缺少 text"))?;
            let started = crate::start_run_for_session(&state, session_id, text).await?;
            Ok(json!({"ok": true, "started": started}))
        }
        "cancel_run" => {
            let run_id = payload
                .get("runId")
                .and_then(Value::as_str)
                .ok_or_else(|| AppError::bad_request("INVALID_REMOTE_COMMAND", "缺少 runId"))?;
            let cancelled = crate::cancel_run_internal(&state, run_id).await?;
            Ok(json!({"ok": true, "cancelled": cancelled}))
        }
        "get_run" => {
            let run_id = payload
                .get("runId")
                .and_then(Value::as_str)
                .ok_or_else(|| AppError::bad_request("INVALID_REMOTE_COMMAND", "缺少 runId"))?;
            let row = sqlx::query("SELECT status, output_json, error_json FROM runs WHERE run_id = ?")
                .bind(run_id)
                .fetch_optional(&state.inner.pool)
                .await
                .map_err(|e| db_error("remote get run", e))?
                .ok_or_else(|| AppError::not_found("RUN_NOT_FOUND", "run 不存在"))?;
            Ok(json!({
                "ok": true,
                "runId": run_id,
                "status": row.try_get::<String, _>("status").unwrap_or_default(),
                "output": row.try_get::<String, _>("output_json").ok().and_then(|t| serde_json::from_str::<Value>(&t).ok()),
                "error": row.try_get::<String, _>("error_json").ok().and_then(|t| serde_json::from_str::<Value>(&t).ok()),
            }))
        }
        other => Err(AppError::bad_request(
            "UNKNOWN_REMOTE_COMMAND",
            format!("不支持的远程命令: {other}"),
        )),
    };
    let (status, result_json, error_message) = match &result {
        Ok(value) => ("completed", value.clone(), None),
        Err(error) => ("failed", json!({"error": {"code": error.code, "message": error.message}}), Some(error.message.clone())),
    };
    sqlx::query(
        "INSERT INTO remote_commands(id, pair_id, kind, payload_json, status, result_json, created_at, updated_at) \
         VALUES(?,?,?,?,?,?,?,?)",
    )
    .bind(&command_id)
    .bind(&pair_id)
    .bind(kind)
    .bind(serde_json::to_string(&payload).unwrap_or_else(|_| "{}".into()))
    .bind(status)
    .bind(serde_json::to_string(&result_json).unwrap_or_else(|_| "{}".into()))
    .bind(&now)
    .bind(&now)
    .execute(&state.inner.pool)
    .await
    .map_err(|e| db_error("record remote command", e))?;
    let _ = error_message;
    match result {
        Ok(value) => Ok(Json(json!({
            "ok": true,
            "commandId": command_id,
            "pairId": pair_id,
            "result": value
        }))),
        Err(error) => Err(error.with_details(json!({"commandId": command_id}))),
    }
}

pub(super) async fn remote_status_handler(State(state): State<AppState>) -> Result<Json<Value>, AppError> {
    let rows = sqlx::query(
        "SELECT id, device_name, status, created_at, approved_at, expires_at FROM remote_pairs \
         ORDER BY created_at DESC LIMIT 100",
    )
    .fetch_all(&state.inner.pool)
    .await
    .map_err(|e| db_error("remote status", e))?;
    let pairs: Vec<Value> = rows
        .iter()
        .map(|row| {
            json!({
                "id": row.try_get::<String, _>("id").unwrap_or_default(),
                "deviceName": row.try_get::<String, _>("device_name").unwrap_or_default(),
                "status": row.try_get::<String, _>("status").unwrap_or_default(),
                "createdAt": row.try_get::<String, _>("created_at").unwrap_or_default(),
                "approvedAt": row.try_get::<Option<String>, _>("approved_at").ok().flatten(),
                "expiresAt": row.try_get::<Option<String>, _>("expires_at").ok().flatten(),
            })
        })
        .collect();
    Ok(Json(json!({"pairs": pairs})))
}
