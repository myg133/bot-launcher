//! Run event persistence, heartbeat/settled handling, assistant message
//! updates, and structured output validation.

use super::*;
use crate::callback::{
    callback_id_for, load_and_verify_run, ok_receipt, record_agent_session_from_event,
};
use crate::recovery::build_recovery_run_request;

fn preview_json_limit(value: &Value, max_chars: usize) -> String {
    let text = serde_json::to_string(value).unwrap_or_else(|_| value.to_string());
    if text.chars().count() > max_chars {
        let mut out: String = text.chars().take(max_chars).collect();
        out.push('…');
        out
    } else {
        text
    }
}

pub(super) fn preview_json(value: &Value) -> String {
    preview_json_limit(value, 500)
}

fn normalize_engine_error(mut error: Error) -> Error {
    if error.code == "AGENT_EXIT_NONZERO" && error.message.contains("MODEL_CREDENTIAL_UNAVAILABLE") {
        let credential = error
            .message
            .find("模型凭据 ")
            .map(|pos| &error.message[pos + "模型凭据 ".len()..])
            .and_then(|rest| rest.split_whitespace().next())
            .map(|name| name.trim_end_matches(['，', '。', ':', '：', '"']))
            .filter(|name| !name.is_empty())
            .map(str::to_string);
        error.code = "MODEL_CREDENTIAL_UNAVAILABLE".into();
        error.message = match credential {
            Some(name) => format!("模型凭据 {name} 未配置或已被删除。请在「功能中心 → Agent」中点击「更新 API Key」重新保存。"),
            None => "模型凭据未配置或已被删除。请在「功能中心 → Agent」中点击「更新 API Key」重新保存。".into(),
        };
        error.details = None;
        error.retryable = Some(false);
    }
    if error.code == "TIMEOUT" {
        error.code = "RUN_BUDGET_EXCEEDED".into();
        error.message = "运行超时：已达到运行时间上限，任务被终止。可点击「延长」继续，或调大「设置 → 运行」中的预算。".into();
        error.details = None;
        error.retryable = Some(true);
    }
    error
}

#[allow(clippy::too_many_arguments)]
pub(super) async fn record_run_event(
    pool: &SqlitePool,
    session_id: &str,
    run_id: &str,
    dedupe_key: Option<&str>,
    kind: &str,
    status: &str,
    tool_name: Option<&str>,
    text: Option<&str>,
    args: Option<&Value>,
    result: Option<&Value>,
    error: Option<&Value>,
) {
    let args_json = args.map(|value| preview_json_limit(value, 2000));
    let result_json = result.map(|value| preview_json_limit(value, 2000));
    let error_json = error.map(|value| preview_json_limit(value, 1000));
    let _ = sqlx::query(
        "INSERT INTO run_events(session_id, run_id, dedupe_key, kind, status, tool_name, \
         text, args_json, result_json, error_json, created_at) \
         VALUES(?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11) \
         ON CONFLICT(dedupe_key) DO UPDATE SET \
         status = excluded.status, \
         tool_name = COALESCE(excluded.tool_name, run_events.tool_name), \
         text = COALESCE(excluded.text, run_events.text), \
         args_json = COALESCE(excluded.args_json, run_events.args_json), \
         result_json = COALESCE(excluded.result_json, run_events.result_json), \
         error_json = COALESCE(excluded.error_json, run_events.error_json)",
    )
    .bind(session_id)
    .bind(run_id)
    .bind(dedupe_key)
    .bind(kind)
    .bind(status)
    .bind(tool_name)
    .bind(text)
    .bind(args_json)
    .bind(result_json)
    .bind(error_json)
    .bind(iso_now())
    .execute(pool)
    .await;
}

pub(super) async fn handle_heartbeat(state: &AppState, event: &Value) -> Result<Value, AppError> {
    let run = load_and_verify_run(state, event).await?;
    let _hb: HeartbeatEvent = serde_json::from_value(event.clone()).map_err(|e| {
        AppError::bad_request("INVALID_PAYLOAD", format!("heartbeat 事件格式错误: {e}"))
    })?;
    if run.is_terminal() || run.cancel_requested {
        state.inner.model_proxy.revoke_run(&run.run_id);
        let receipt = HeartbeatReceipt {
            protocol_version: PROTOCOL_VERSION,
            command: HeartbeatReceiptCommand::Stop,
            lease_until: None,
        };
        return serde_json::to_value(receipt).map_err(|_| AppError::internal());
    }
    let lease_seconds = state.inner.settings.read().await.runtime.lease_seconds;
    let lease = Utc::now() + ChronoDuration::seconds(lease_seconds as i64);
    let lease_until = iso_seconds(lease);
    let now = iso_now();
    sqlx::query(
        "UPDATE runs SET lease_until = ?, updated_at = ?, \
         status = CASE WHEN status = 'dispatching' THEN 'running' ELSE status END, \
         phase = CASE WHEN phase = 'dispatching' THEN 'running' ELSE phase END \
         WHERE run_id = ?",
    )
    .bind(&lease_until)
    .bind(&now)
    .bind(&run.run_id)
    .execute(&state.inner.pool)
    .await
    .map_err(|e| db_error("extend heartbeat lease", e))?;
    let grace = state.inner.cfg.model_proxy.token_grace_seconds as i64;
    state.inner.model_proxy.refresh_run(
        &run.run_id,
        lease + ChronoDuration::seconds(grace.max(60)),
    );
    let receipt = HeartbeatReceipt {
        protocol_version: PROTOCOL_VERSION,
        command: HeartbeatReceiptCommand::Continue,
        lease_until: Some(lease_until),
    };
    serde_json::to_value(receipt).map_err(|_| AppError::internal())
}

fn maybe_retry_history_unavailable<'a>(
    state: &'a AppState,
    run: &'a RunRow,
    cb_id: &'a str,
) -> std::pin::Pin<
    Box<
        dyn std::future::Future<Output = Result<Option<Value>, AppError>> + Send + 'a,
    >,
> {
    Box::pin(async move {
    // 历史已不可用：无论是否还能自动重试，都先清除该会话的旧引擎会话绑定，
    // 避免后续消息继续携带失效 agentSessionId。
    sqlx::query("UPDATE runs SET agent_session_id = NULL WHERE session_id = ?")
        .bind(&run.session_id)
        .execute(&state.inner.pool)
        .await
        .map_err(|e| db_error("clear stale agent session binding", e))?;
    let row = sqlx::query("SELECT * FROM runs WHERE run_id = ?")
        .bind(&run.run_id)
        .fetch_optional(&state.inner.pool)
        .await
        .map_err(|e| db_error("load run for history retry", e))?;
    let Some(row) = row else {
        return Ok(None);
    };
    let status: String = row.try_get("status").unwrap_or_default();
    let current_attempt: String = row.try_get("attempt_id").unwrap_or_default();
    if current_attempt != run.attempt_id || !matches!(status.as_str(), "dispatching" | "running") {
        return Ok(None);
    }
    let cancel_requested: i64 = row.try_get("cancel_requested").unwrap_or(0);
    let resume_count: i64 = row.try_get("resume_count").unwrap_or(0);
    let output_json: Option<String> = row.try_get("output_json").ok().flatten();
    if cancel_requested != 0 || resume_count >= MAX_AUTO_RECOVERIES || output_json.is_some() {
        return Ok(None);
    }
    let session_id: String = row.try_get("session_id").map_err(|e| db_error("read run session", e))?;
    let trace_id: Option<String> = row.try_get("trace_id").ok().flatten();
    let step_json_raw: String =
        row.try_get("step_json").map_err(|e| db_error("read run step", e))?;
    let mut step: StepSpec = serde_json::from_str(&step_json_raw).map_err(|error| {
        eprintln!("历史缺失降级解析步骤失败: {error}");
        AppError::internal()
    })?;
    let attempt_id = new_id("att");
    step.step_run_id = new_id("step");
    let step_json = serde_json::to_string(&step).map_err(|_| AppError::internal())?;
    let request = match build_recovery_run_request(
        state,
        &run.run_id,
        &session_id,
        trace_id,
        attempt_id.clone(),
        step.clone(),
    )
    .await
    {
        Ok(request) => request,
        Err(error) => {
            eprintln!("历史缺失降级构建请求失败: {error}");
            return Ok(None);
        }
    };
    let now = iso_now();
    let updated = sqlx::query(
        "UPDATE runs SET attempt_id = ?, step_json = ?, status = 'dispatching', \
         provisional_text = '', error_json = NULL, lease_until = NULL, \
         phase = 'dispatching', last_activity_at = ?, last_activity_kind = 'recovered', \
         budget_started_at = ?, active_tool_count = 0, active_model_count = 0, \
         resume_count = resume_count + 1, updated_at = ? \
         WHERE run_id = ? AND attempt_id = ? AND status IN ('dispatching','running') \
         AND cancel_requested = 0 AND output_json IS NULL",
    )
    .bind(&attempt_id)
    .bind(&step_json)
    .bind(&now)
    .bind(&now)
    .bind(&now)
    .bind(&run.run_id)
    .bind(&run.attempt_id)
    .execute(&state.inner.pool)
    .await
    .map_err(|e| db_error("schedule history retry", e))?;
    if updated.rows_affected() == 0 {
        return Ok(None);
    }
    let _ = approvals::expire_for_run(&state.inner.pool, &run.run_id, "session_history_retry").await;
    let _ = approvals::record_audit(
        &state.inner.pool,
        "run",
        "recovered",
        "platform",
        Some(&session_id),
        Some(&run.run_id),
        None,
        None,
        json!({
            "reason": "SESSION_HISTORY_UNAVAILABLE",
            "attemptId": attempt_id,
            "resumeCount": resume_count + 1,
            "clearedAgentSession": true,
        }),
    )
    .await;
    let state_for_dispatch = state.clone();
    let run_id_for_dispatch = run.run_id.clone();
    tokio::spawn(async move {
        dispatch_to_sidecar(state_for_dispatch, run_id_for_dispatch, request).await;
    });
    let receipt = ok_receipt(cb_id);
    Ok(Some(
        serde_json::to_value(receipt).map_err(|_| AppError::internal())?,
    ))
    })
}

pub(super) async fn handle_settled(
    state: &AppState,
    event: &Value,
    callback_id: Option<&str>,
) -> Result<Value, AppError> {
    let run = load_and_verify_run(state, event).await?;
    record_agent_session_from_event(state, &run.run_id, event).await;
    let settled: SettledEvent = serde_json::from_value(event.clone())
        .map_err(|e| AppError::bad_request("INVALID_PAYLOAD", format!("settled 事件格式错误: {e}")))?;
    let cb_id = callback_id_for(callback_id);
    if run.is_terminal() {
        return serde_json::to_value(ok_receipt(&cb_id))
            .map_err(|_| AppError::internal());
    }
    let settled_error = settled.error.clone().map(normalize_engine_error);
    use agent_sidecar_contracts::SettledEventRuntimeStatus as RS;
    let now = iso_now();
    let usage_json = settled
        .usage
        .as_ref()
        .and_then(|u| serde_json::to_string(u).ok());
    let mut final_status = match settled.runtime_status {
        RS::Completed => "completed",
        RS::Failed => "failed",
        RS::Cancelled => "cancelled",
        RS::Suspended => "suspended",
    };
    let stored_error: Option<Error> = run
        .error_json
        .as_deref()
        .and_then(|text| serde_json::from_str(text).ok())
        .map(normalize_engine_error);

    if final_status == "failed" {
        let effective_error = stored_error.clone().or_else(|| settled_error.clone());
        if effective_error
            .as_ref()
            .map(|error| error.code == "SESSION_HISTORY_UNAVAILABLE")
            .unwrap_or(false)
        {
            if let Some(receipt) = maybe_retry_history_unavailable(state, &run, &cb_id).await? {
                return Ok(receipt);
            }
        }
    }

    if final_status == "completed" && run.output_json.is_none() {
        final_status = "failed";
    }
    let final_error: Option<Error> = if final_status == "failed" {
        if run.output_json.is_none()
            && settled.runtime_status == RS::Completed
        {
            Some(Error {
                code: "MISSING_OUTPUT".into(),
                message: "run 标记 completed，但平台没有已校验的结构化输出".into(),
                details: None,
                retryable: Some(false),
            })
        } else {
            stored_error
                .or_else(|| settled_error.clone())
                .or(Some(Error {
                    code: "RUN_FAILED".into(),
                    message: "引擎执行失败".into(),
                    details: None,
                    retryable: Some(false),
                }))
        }
    } else {
        None
    };
    let error_json = match final_status {
        "failed" => final_error
            .as_ref()
            .and_then(|e| serde_json::to_string(e).ok()),
        "cancelled" | "suspended" => settled_error
            .as_ref()
            .and_then(|e| serde_json::to_string(e).ok())
            .or_else(|| run.error_json.clone()),
        _ => None,
    };
    let output_json = match final_status {
        "completed" => run
            .output_json
            .clone()
            .or_else(|| settled.result.as_ref().and_then(|v| serde_json::to_string(v).ok())),
        _ => run.output_json.clone(),
    };

    let updated = sqlx::query(
        "UPDATE runs SET status = ?, phase = ?, output_json = ?, error_json = ?, \
         lease_until = NULL, budget_started_at = NULL, active_tool_count = 0, \
         active_model_count = 0, usage_json = COALESCE(?, usage_json), updated_at = ? \
         WHERE run_id = ? AND status IN ('dispatching','running')",
    )
    .bind(final_status)
    .bind(final_status)
    .bind(&output_json)
    .bind(&error_json)
    .bind(&usage_json)
    .bind(&now)
    .bind(&run.run_id)
    .execute(&state.inner.pool)
    .await
    .map_err(|e| db_error("settle run", e))?;
    if updated.rows_affected() == 0 {
        state.inner.model_proxy.revoke_run(&run.run_id);
        return serde_json::to_value(ok_receipt(&cb_id))
            .map_err(|_| AppError::internal());
    }
    state.inner.model_proxy.revoke_run(&run.run_id);
    let workdir = session_workdir_path(state, &run.session_id).await;
    let _ = workspace::set_run_status(&workdir, &run.run_id, final_status).await;
    if final_status == "cancelled" {
        let _ = approvals::expire_for_run(&state.inner.pool, &run.run_id, "run_cancelled").await;
    }
    if final_status != "suspended" {
        let _ = handoff::cancel_pending_for_run(&state.inner.pool, &run.run_id, "run_terminal").await;
    }
    let _ = approvals::record_audit(
        &state.inner.pool,
        "run",
        final_status,
        "platform",
        Some(&run.session_id),
        Some(&run.run_id),
        None,
        None,
        json!({
            "error": final_error.as_ref().map(|e| json!({"code": e.code, "message": e.message})),
            "outputPreview": output_json.as_deref().map(|text| text.chars().take(300).collect::<String>())
        }),
    )
    .await;

    let assistant_text = match final_status {
        "completed" => output_json
            .as_deref()
            .and_then(|s| serde_json::from_str::<Value>(s).ok())
            .map(|v| output_to_text(&v))
            .or_else(|| Some("（已完成）".to_string())),
        "failed" => Some(match final_error.as_ref() {
            Some(e) => format!("⚠️ 运行失败（{}）：{}", e.code, e.message),
            None => "⚠️ 运行失败".to_string(),
        }),
        "cancelled" => Some("（已取消）".to_string()),
        "suspended" => Some("（已暂停，等待条件满足后可恢复）".to_string()),
        _ => None,
    };
    if let Some(text) = assistant_text.as_ref() {
        upsert_assistant_message(state, &run, text).await?;
    }
    if final_status == "completed" {
        if let Err(error) =
            memory_ext::extract_for_run(&state.inner.pool, &run.run_id, &run.session_id).await
        {
            eprintln!("记忆提案提炼失败: {error}");
        }
    }
    let delivery_state = state.clone();
    let delivery_session = run.session_id.clone();
    let delivery_run = run.run_id.clone();
    let delivery_status = final_status.to_string();
    let delivery_text = assistant_text.clone();
    let delivery_output = output_json.clone();
    let delivery_error = error_json.clone();
    tokio::spawn(async move {
        deliver_channel_reply(
            delivery_state,
            delivery_session,
            delivery_run,
            delivery_status,
            delivery_text,
            delivery_output,
            delivery_error,
        )
        .await;
    });
    let receipt = ok_receipt(&cb_id);
    serde_json::to_value(receipt).map_err(|_| AppError::internal())
}

pub(super) async fn upsert_assistant_message(
    state: &AppState,
    run: &RunRow,
    text: &str,
) -> Result<(), AppError> {
    let now = iso_now();
    let id = new_id("msg");
    let mut tx = state
        .inner
        .pool
        .begin()
        .await
        .map_err(|e| db_error("begin assistant message", e))?;
    sqlx::query(
        "INSERT INTO messages(id, session_id, run_id, role, text, created_at) \
         VALUES(?, ?, ?, 'assistant', ?, ?) \
         ON CONFLICT(run_id, role) DO UPDATE SET text = excluded.text, created_at = excluded.created_at",
    )
    .bind(&id)
    .bind(&run.session_id)
    .bind(&run.run_id)
    .bind(text)
    .bind(&now)
    .execute(&mut *tx)
    .await
    .map_err(|e| db_error("upsert assistant message", e))?;
    sqlx::query("UPDATE sessions SET updated_at = ? WHERE id = ?")
        .bind(&now)
        .bind(&run.session_id)
        .execute(&mut *tx)
        .await
        .map_err(|e| db_error("touch session for assistant", e))?;
    tx.commit()
        .await
        .map_err(|e| db_error("commit assistant message", e))?;
    Ok(())
}

pub(crate) fn output_to_text(output: &Value) -> String {
    if let Some(text) = output.get("text").and_then(Value::as_str) {
        return text.to_string();
    }
    if let Some(text) = output.get("summary").and_then(Value::as_str) {
        if let Some(tool_result) = output.get("toolResult") {
            return format!(
                "{text}\n\n工具结果：{}",
                serde_json::to_string_pretty(tool_result)
                    .unwrap_or_else(|_| "（结果无法显示）".into())
            );
        }
        return text.to_string();
    }
    if let Some(text) = output.as_str() {
        return text.to_string();
    }
    serde_json::to_string_pretty(output).unwrap_or_else(|_| "（结果无法显示）".into())
}

pub(super) fn validate_output(schema: &Value, value: &Value) -> Result<(), Value> {
    let mut violations = Vec::new();
    validate_value(schema, value, "$", &mut violations);
    if violations.is_empty() {
        Ok(())
    } else {
        Err(json!(violations))
    }
}

fn validate_value(schema: &Value, value: &Value, path: &str, violations: &mut Vec<String>) {
    if let Some(enum_values) = schema.get("enum").and_then(Value::as_array) {
        if !enum_values.iter().any(|v| v == value) {
            violations.push(format!("{path}: 不在 enum 允许值内"));
        }
    }
    let ty = schema.get("type").and_then(Value::as_str).unwrap_or("");
    match ty {
        "object" => {
            let Some(obj) = value.as_object() else {
                violations.push(format!("{path}: 应为 object"));
                return;
            };
            if let Some(min) = schema.get("minProperties").and_then(Value::as_u64) {
                if (obj.len() as u64) < min {
                    violations.push(format!("{path}: 字段数量少于 {min}"));
                }
            }
            if let Some(required) = schema.get("required").and_then(Value::as_array) {
                for key in required.iter().filter_map(Value::as_str) {
                    if !obj.contains_key(key) {
                        violations.push(format!("{path}: 缺少必填字段 {key}"));
                    }
                }
            }
            let properties = schema.get("properties").and_then(Value::as_object);
            if let Some(props) = properties {
                for (key, val) in obj {
                    if let Some(prop_schema) = props.get(key) {
                        validate_value(
                            prop_schema,
                            val,
                            &format!("{path}.{key}"),
                            violations,
                        );
                    } else if schema.get("additionalProperties").and_then(Value::as_bool) == Some(false) {
                        violations.push(format!("{path}: 不允许额外字段 {key}"));
                    }
                }
            }
        }
        "array" => {
            let Some(arr) = value.as_array() else {
                violations.push(format!("{path}: 应为 array"));
                return;
            };
            if let Some(min) = schema.get("minItems").and_then(Value::as_u64) {
                if (arr.len() as u64) < min {
                    violations.push(format!("{path}: 元素数量少于 {min}"));
                }
            }
            if let Some(max) = schema.get("maxItems").and_then(Value::as_u64) {
                if (arr.len() as u64) > max {
                    violations.push(format!("{path}: 元素数量多于 {max}"));
                }
            }
            if let Some(item_schema) = schema.get("items") {
                for (i, item) in arr.iter().enumerate() {
                    validate_value(item_schema, item, &format!("{path}[{i}]"), violations);
                }
            }
        }
        "string" => {
            let Some(s) = value.as_str() else {
                violations.push(format!("{path}: 应为 string"));
                return;
            };
            let len = s.chars().count() as u64;
            if let Some(min) = schema.get("minLength").and_then(Value::as_u64) {
                if len < min {
                    violations.push(format!("{path}: 字符串长度少于 {min}"));
                }
            }
            if let Some(max) = schema.get("maxLength").and_then(Value::as_u64) {
                if len > max {
                    violations.push(format!("{path}: 字符串长度超过 {max}"));
                }
            }
        }
        "integer" => {
            if !(value.is_i64() || value.is_u64()) {
                violations.push(format!("{path}: 应为 integer"));
            }
        }
        "number" => {
            if !value.is_number() {
                violations.push(format!("{path}: 应为 number"));
            }
        }
        "boolean" => {
            if !value.is_boolean() {
                violations.push(format!("{path}: 应为 boolean"));
            }
        }
        "null" => {
            if !value.is_null() {
                violations.push(format!("{path}: 应为 null"));
            }
        }
        "" => {}
        other => violations.push(format!("{path}: 不支持的 schema 类型 {other}")),
    }
    if value.is_number() {
        if let Some(n) = value.as_f64() {
            if let Some(min) = schema.get("minimum").and_then(Value::as_f64) {
                if n < min {
                    violations.push(format!("{path}: 小于 minimum {min}"));
                }
            }
            if let Some(max) = schema.get("maximum").and_then(Value::as_f64) {
                if n > max {
                    violations.push(format!("{path}: 大于 maximum {max}"));
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normalizes_missing_model_credential_error() {
        let error = Error {
            code: "AGENT_EXIT_NONZERO".into(),
            message: "MCP: advisory | pi 请求失败: 503: {\"code\":\"MODEL_CREDENTIAL_UNAVAILABLE\",\"message\":\"模型凭据 TOKENPLAN_1 未配置或已被删除\"}".into(),
            details: None,
            retryable: Some(false),
        };
        let normalized = normalize_engine_error(error);
        assert_eq!(normalized.code, "MODEL_CREDENTIAL_UNAVAILABLE");
        assert!(normalized.message.contains("TOKENPLAN_1"));
        assert!(normalized.message.contains("更新 API Key"));
        assert!(!normalized.message.contains("MCP:"));
    }

    #[test]
    fn normalizes_engine_no_output_timeout_as_budget_timeout() {
        let error = Error {
            code: "TIMEOUT".into(),
            message: "引擎长时间无输出，已终止".into(),
            details: None,
            retryable: Some(true),
        };
        let normalized = normalize_engine_error(error);
        assert_eq!(normalized.code, "RUN_BUDGET_EXCEEDED");
        assert!(normalized.message.contains("运行时间上限"));
        assert!(!normalized.message.contains("长时间无输出"));
        assert_eq!(normalized.retryable, Some(true));
    }
}
