//! Callback dispatch: idempotent callback envelope, run/attempt verification,
//! and turn event handling.

use super::*;
use crate::run_events::{handle_heartbeat, handle_settled, record_run_event};
use crate::step_lifecycle::handle_step_completed;
use crate::tool_calls::handle_tool_call_traced;

pub(super) async fn handle_callback(
    State(state): State<AppState>,
    headers: HeaderMap,
    body: Bytes,
) -> Result<Json<Value>, AppError> {
    check_callback_auth(&state, &headers).await?;
    let event: Value = serde_json::from_slice(&body)
        .map_err(|_| AppError::bad_request("INVALID_PAYLOAD", "回调请求体不是合法 JSON"))?;
    let version = event
        .get("protocolVersion")
        .and_then(Value::as_u64)
        .unwrap_or(0);
    if version != PROTOCOL_VERSION as u64 {
        return Err(AppError::new(
            StatusCode::UNPROCESSABLE_ENTITY,
            "UNSUPPORTED_VERSION",
            format!("仅接受协议版本 {PROTOCOL_VERSION}"),
        ));
    }
    let kind = event
        .get("kind")
        .and_then(Value::as_str)
        .ok_or_else(|| AppError::bad_request("INVALID_PAYLOAD", "缺少 kind"))?
        .to_string();
    let callback_id = event
        .get("callbackId")
        .and_then(Value::as_str)
        .map(str::to_string);
    let canonical_body = serde_json::to_string(&event).map_err(|_| AppError::internal())?;

    let _guard = state.inner.callbacks_lock.lock().await;
    if let Some(cb_id) = callback_id.as_deref() {
        let existing = sqlx::query_as::<_, (String, String)>(
            "SELECT body, response FROM callbacks WHERE callback_id = ?",
        )
        .bind(cb_id)
        .fetch_optional(&state.inner.pool)
        .await
        .map_err(|e| db_error("check callback idempotency", e))?;
        if let Some((stored_body, stored_response)) = existing {
            if stored_body != canonical_body {
                return Err(AppError::conflict(
                    "IDEMPOTENCY_CONFLICT",
                    "同一 callbackId 携带了不同请求体",
                ));
            }
            let value: Value = serde_json::from_str(&stored_response)
                .map_err(|_| AppError::internal())?;
            return Ok(Json(value));
        }
    }

    let response = process_callback_event(&state, &kind, &event, callback_id.as_deref()).await?;
    let response_text = serde_json::to_string(&response).map_err(|_| AppError::internal())?;
    if let Some(cb_id) = callback_id.as_deref() {
        sqlx::query(
            "INSERT INTO callbacks(callback_id, kind, body, response, created_at) \
             VALUES(?, ?, ?, ?, ?)",
        )
        .bind(cb_id)
        .bind(&kind)
        .bind(&canonical_body)
        .bind(&response_text)
        .bind(iso_now())
        .execute(&state.inner.pool)
        .await
        .map_err(|e| db_error("store callback receipt", e))?;
    }
    Ok(Json(response))
}

pub(super) async fn load_and_verify_run(
    state: &AppState,
    event: &Value,
) -> Result<RunRow, AppError> {
    let run_id = event
        .get("runId")
        .and_then(Value::as_str)
        .ok_or_else(|| AppError::bad_request("INVALID_PAYLOAD", "缺少 runId"))?;
    let attempt_id = event
        .get("attemptId")
        .and_then(Value::as_str)
        .ok_or_else(|| AppError::bad_request("INVALID_PAYLOAD", "缺少 attemptId"))?;
    let run = fetch_run(&state.inner.pool, run_id)
        .await
        .map_err(|e| db_error("load run for callback", e))?
        .ok_or_else(|| AppError::not_found("RUN_NOT_FOUND", "回调对应的 run 不存在"))?;
    if run.attempt_id != attempt_id {
        return Err(AppError::conflict("STALE_ATTEMPT", "回调的 attemptId 不是当前 attempt"));
    }
    if let Some(step_run_id) = event.get("stepRunId").and_then(Value::as_str) {
        let step = run.step()?;
        if step.step_run_id != step_run_id {
            return Err(AppError::conflict("STEP_RUN_MISMATCH", "回调的 stepRunId 不匹配"));
        }
    }
    if let Some(session_id) = event.get("sessionId").and_then(Value::as_str) {
        if run.session_id != session_id {
            return Err(AppError::conflict("SESSION_MISMATCH", "回调的 sessionId 不匹配"));
        }
    }
    Ok(run)
}

pub(super) async fn record_agent_session_from_event(
    state: &AppState,
    run_id: &str,
    event: &Value,
) {
    let Some(agent_session_id) = event
        .get("agentSessionId")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|value| !value.is_empty())
    else {
        return;
    };
    let _ = sqlx::query(
        "UPDATE runs SET agent_session_id = COALESCE(?, agent_session_id) WHERE run_id = ?",
    )
    .bind(agent_session_id)
    .bind(run_id)
    .execute(&state.inner.pool)
    .await;
}

pub(super) fn callback_id_for(event_callback_id: Option<&str>) -> String {
    event_callback_id
        .map(str::to_string)
        .unwrap_or_else(|| new_id("cb"))
}

pub(super) fn ok_receipt(callback_id: &str) -> CallbackReceipt {
    CallbackReceipt {
        protocol_version: PROTOCOL_VERSION,
        callback_id: callback_id.to_string(),
        ack: Some(true),
        result: None,
        error: None,
        step_action: None,
        lease_until: None,
        command: None,
    }
}

async fn process_callback_event(
    state: &AppState,
    kind: &str,
    event: &Value,
    callback_id: Option<&str>,
) -> Result<Value, AppError> {
    match kind {
        KIND_TURN => handle_turn(state, event, callback_id).await,
        KIND_STEP_COMPLETED => handle_step_completed(state, event, callback_id).await,
        KIND_TOOL_CALL => handle_tool_call_traced(state, event, callback_id).await,
        KIND_HEARTBEAT => handle_heartbeat(state, event).await,
        KIND_SETTLED => handle_settled(state, event, callback_id).await,
        other => Err(AppError::bad_request(
            "UNSUPPORTED_CALLBACK_KIND",
            format!("不支持的回调事件类型: {other}"),
        )),
    }
}

pub(super) async fn handle_turn(
    state: &AppState,
    event: &Value,
    callback_id: Option<&str>,
) -> Result<Value, AppError> {
    let run = load_and_verify_run(state, event).await?;
    if run.is_terminal() {
        return Err(AppError::conflict("RUN_TERMINAL", "run 已收尾，不再接收 turn 事件"));
    }
    let turn: TurnEvent = serde_json::from_value(event.clone())
        .map_err(|e| AppError::bad_request("INVALID_PAYLOAD", format!("turn 事件格式错误: {e}")))?;
    let turn_key = format!(
        "turn:{}:{}:{}",
        run.run_id,
        run.attempt_id,
        turn.step_run_id.as_deref().unwrap_or("step")
    );
    let now = iso_now();
    let update = sqlx::query(
        "UPDATE runs SET provisional_text = provisional_text || ?, \
         agent_session_id = COALESCE(?, agent_session_id), \
         status = CASE WHEN status = 'dispatching' THEN 'running' ELSE status END, \
         updated_at = ? WHERE run_id = ?",
    )
    .bind(turn.text.unwrap_or_default())
    .bind(turn.agent_session_id)
    .bind(&now)
    .bind(&run.run_id)
    .execute(&state.inner.pool)
    .await
    .map_err(|e| db_error("apply turn", e))?;
    if update.rows_affected() == 0 {
        return Err(AppError::conflict("RUN_TERMINAL", "run 已收尾"));
    }
    crate::run_activity::touch(&state.inner.pool, &run.run_id, "turn", "model").await;
    record_run_event(
        &state.inner.pool,
        &run.session_id,
        &run.run_id,
        Some(&turn_key),
        "thinking",
        "running",
        None,
        Some("模型正在思考并生成回答…"),
        None,
        None,
        None,
    )
    .await;
    let receipt = ok_receipt(&callback_id_for(callback_id));
    serde_json::to_value(receipt).map_err(|_| AppError::internal())
}
