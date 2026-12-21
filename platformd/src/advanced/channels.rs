//! Native channel adapters and outbound channel replies.

use super::*;
use crate::crypto::sha256_hex;

// ─────────────────────────── Channel native adapters ───────────────────────────

pub(super) fn channel_kind_from_row(row: &sqlx::sqlite::SqliteRow) -> String {
    row.try_get("kind").unwrap_or_else(|_| "webhook".into())
}

pub(super) async fn verify_channel_bearer(
    pool: &SqlitePool,
    channel_id: &str,
    headers: &axum::http::HeaderMap,
) -> Result<(String, String, Option<String>), AppError> {
    let row = sqlx::query("SELECT kind, session_id, reply_url, secret_hash FROM channels WHERE id = ?")
        .bind(channel_id)
        .fetch_optional(pool)
        .await
        .map_err(|e| db_error("load channel", e))?
        .ok_or_else(|| AppError::not_found("CHANNEL_NOT_FOUND", "渠道不存在"))?;
    let secret_hash: String = row.try_get("secret_hash").unwrap_or_default();
    let provided = headers
        .get(axum::http::header::AUTHORIZATION)
        .and_then(|value| value.to_str().ok())
        .and_then(|value| value.strip_prefix("Bearer "))
        .unwrap_or("");
    if sha256_hex(provided.as_bytes()) != secret_hash {
        return Err(AppError::new(
            StatusCode::UNAUTHORIZED,
            "CHANNEL_UNAUTHORIZED",
            "渠道密钥无效",
        ));
    }
    Ok((
        channel_kind_from_row(&row),
        row.try_get::<Option<String>, _>("session_id").ok().flatten().unwrap_or_default(),
        row.try_get("reply_url").ok(),
    ))
}

pub(super) async fn ensure_channel_session(
    state: &AppState,
    channel_id: &str,
    existing_session: &str,
) -> Result<String, AppError> {
    if !existing_session.is_empty() {
        return Ok(existing_session.to_string());
    }
    let session_id = new_id("sess");
    let workdir = state.inner.cfg.data_dir.join("workspaces").join(&session_id);
    tokio::fs::create_dir_all(&workdir)
        .await
        .map_err(|e| db_error("create channel session dir", sqlx::Error::Io(e)))?;
    let now = crate::iso_now();
    sqlx::query(
        "INSERT INTO sessions(id, title, bot_id, group_id, kind, workdir, created_at, updated_at) \
         VALUES(?,?,?,NULL,'chat',?,?,?)",
    )
    .bind(&session_id)
    .bind("渠道会话")
    .bind("pi")
    .bind(workdir.to_string_lossy().to_string())
    .bind(&now)
    .bind(&now)
    .execute(&state.inner.pool)
    .await
    .map_err(|e| db_error("create channel session", e))?;
    sqlx::query("UPDATE channels SET session_id = ?, updated_at = ? WHERE id = ?")
        .bind(&session_id)
        .bind(&now)
        .bind(channel_id)
        .execute(&state.inner.pool)
        .await
        .map_err(|e| db_error("link channel session", e))?;
    Ok(session_id)
}

pub(super) async fn channel_native_inbound_handler(
    State(state): State<AppState>,
    Path((channel_id, adapter)): Path<(String, String)>,
    headers: axum::http::HeaderMap,
    Json(body): Json<Value>,
) -> Result<Json<Value>, AppError> {
    let (kind, existing_session, _reply) =
        verify_channel_bearer(&state.inner.pool, &channel_id, &headers).await?;
    let expected = match adapter.as_str() {
        "webhook" => "webhook",
        other => other,
    };
    if kind != expected && !(expected == "webhook" && kind == "webhook") {
        return Err(AppError::bad_request(
            "CHANNEL_ADAPTER_MISMATCH",
            format!("渠道类型为 {kind}，不接受 {adapter} 入口"),
        ));
    }
    let challenge = body
        .get("challenge")
        .and_then(Value::as_str)
        .filter(|_| {
            body.get("type").and_then(Value::as_str) == Some("url_verification")
                || body.get("challenge").is_some()
        });
    if let Some(challenge) = challenge {
        return Ok(Json(match adapter.as_str() {
            "feishu" => json!({"challenge": challenge}),
            "slack" => json!({"challenge": challenge}),
            _ => json!({"ok": true, "challenge": challenge}),
        }));
    }
    let text = match adapter.as_str() {
        "feishu" => body
            .get("event")
            .and_then(|event| event.get("message"))
            .and_then(|message| message.get("content"))
            .and_then(Value::as_str)
            .and_then(|content| serde_json::from_str::<Value>(content).ok())
            .and_then(|content| content.get("text").and_then(Value::as_str).map(str::to_string))
            .or_else(|| {
                body.get("event")
                    .and_then(|event| event.get("message"))
                    .and_then(|message| message.get("text"))
                    .and_then(Value::as_str)
                    .map(str::to_string)
            }),
        "wecom" => body
            .get("text")
            .and_then(|text| text.get("content"))
            .and_then(Value::as_str)
            .map(str::to_string)
            .or_else(|| body.get("content").and_then(Value::as_str).map(str::to_string)),
        "slack" => body
            .get("event")
            .and_then(|event| event.get("text"))
            .and_then(Value::as_str)
            .map(str::to_string),
        "wechat" => body
            .get("Content")
            .and_then(Value::as_str)
            .map(str::to_string)
            .or_else(|| {
                body.get("xml")
                    .and_then(Value::as_str)
                    .and_then(|xml| {
                        let start = xml.find("<Content>")? + "<Content>".len();
                        let end = xml[start..].find("</Content>")? + start;
                        let raw = xml[start..end]
                            .trim()
                            .strip_prefix("<![CDATA[")
                            .and_then(|v| v.strip_suffix("]]>"))
                            .unwrap_or(xml[start..end].trim());
                        Some(raw.to_string())
                    })
            }),
        _ => body
            .get("text")
            .or_else(|| body.get("message"))
            .and_then(Value::as_str)
            .map(str::to_string),
    };
    let Some(text) = text.filter(|value| !value.trim().is_empty()) else {
        return Ok(Json(match adapter.as_str() {
            "feishu" => json!({"code": 0, "ignored": true}),
            "slack" => json!({"ok": true, "ignored": true}),
            "wecom" => json!({"errcode": 0, "ignored": true}),
            "wechat" => json!({"ok": true, "ignored": true}),
            _ => json!({"ok": true, "ignored": true}),
        }));
    };
    let session_id = ensure_channel_session(&state, &channel_id, &existing_session).await?;
    let started = crate::start_run_for_session(&state, &session_id, text.trim()).await?;
    let run_id = started
        .get("runId")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string();
    Ok(Json(match adapter.as_str() {
        "feishu" => json!({"code": 0, "sessionId": session_id, "runId": run_id}),
        "slack" => json!({"ok": true, "sessionId": session_id, "runId": run_id}),
        "wecom" => json!({"errcode": 0, "sessionId": session_id, "runId": run_id}),
        "wechat" => json!({"ok": true, "sessionId": session_id, "runId": run_id, "replyXml": format!("<xml><Content><![CDATA[收到：{text}]]></Content></xml>")}),
        _ => json!({"ok": true, "sessionId": session_id, "runId": run_id}),
    }))
}

pub(super) fn channel_reply_payload(kind: &str, text: &str, result: &Value) -> Value {
    match kind {
        "feishu" => json!({"msg_type": "text", "content": {"text": text}}),
        "wecom" => json!({"msgtype": "text", "text": {"content": text}}),
        "slack" => json!({"text": text}),
        "wechat" => json!({"MsgType": "text", "Content": text}),
        _ => json!({"text": text, "result": result}),
    }
}

pub(super) async fn channel_send_handler(
    State(state): State<AppState>,
    Path(id): Path<String>,
    Json(body): Json<Value>,
) -> Result<Json<Value>, AppError> {
    let text = body
        .get("text")
        .and_then(Value::as_str)
        .filter(|v| !v.trim().is_empty())
        .ok_or_else(|| AppError::bad_request("INVALID_CHANNEL_SEND", "缺少 text"))?;
    let row = sqlx::query("SELECT kind, reply_url, enabled FROM channels WHERE id = ?")
        .bind(&id)
        .fetch_optional(&state.inner.pool)
        .await
        .map_err(|e| db_error("get channel for send", e))?
        .ok_or_else(|| AppError::not_found("CHANNEL_NOT_FOUND", "渠道不存在"))?;
    let enabled: i64 = row.try_get("enabled").unwrap_or(0);
    if enabled == 0 {
        return Err(AppError::bad_request("CHANNEL_DISABLED", "渠道已停用"));
    }
    let kind = channel_kind_from_row(&row);
    let reply_url: Option<String> = row.try_get("reply_url").ok().flatten();
    let result = body.get("result").cloned().unwrap_or_else(|| json!({}));
    let payload = channel_reply_payload(&kind, text, &result);
    let mut delivered = false;
    if let Some(url) = reply_url {
        let response = state
            .inner
            .http
            .post(&url)
            .timeout(Duration::from_secs(10))
            .json(&payload)
            .send()
            .await;
        delivered = response.map(|r| r.status().is_success()).unwrap_or(false);
    }
    Ok(Json(json!({
        "ok": true,
        "channelId": id,
        "kind": kind,
        "delivered": delivered,
        "payload": payload
    })))
}
