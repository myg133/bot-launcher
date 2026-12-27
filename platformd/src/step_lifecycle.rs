//! Step lifecycle: retries, step_completed validation, workflow advancement,
//! approval suspension, final step output, and run usage recording.

use super::*;
use crate::callback::{
    callback_id_for, load_and_verify_run, record_agent_session_from_event,
};
use crate::run_events::{output_to_text, upsert_assistant_message, validate_output};

fn step_action_receipt_full(
    callback_id: String,
    action: StepActionAction,
    step: Option<StepSpec>,
    error: Option<Error>,
) -> Result<Value, AppError> {
    let receipt = CallbackReceipt {
        protocol_version: PROTOCOL_VERSION,
        callback_id,
        ack: None,
        result: None,
        error: error.clone(),
        step_action: Some(StepAction {
            action,
            step,
            result: None,
            error,
            wait_id: None,
        }),
        lease_until: None,
        command: None,
    };
    serde_json::to_value(receipt).map_err(|_| AppError::internal())
}

pub(super) fn step_action_receipt(
    callback_id: String,
    action: StepActionAction,
    error: Option<Error>,
) -> Result<Value, AppError> {
    step_action_receipt_full(callback_id, action, None, error)
}

pub(super) async fn fail_step_output(
    state: &AppState,
    run: &RunRow,
    now: &str,
    usage_json: Option<&str>,
    callback_id: &str,
    error: Error,
) -> Result<Value, AppError> {
    let error_text = serde_json::to_string(&error).unwrap_or_else(|_| "{}".into());
    sqlx::query(
        "UPDATE runs SET error_json = ?, usage_json = COALESCE(?, usage_json), updated_at = ? \
         WHERE run_id = ? AND status IN ('dispatching','running')",
    )
    .bind(&error_text)
    .bind(usage_json)
    .bind(now)
    .bind(&run.run_id)
    .execute(&state.inner.pool)
    .await
    .map_err(|e| db_error("store step failure", e))?;
    step_action_receipt(callback_id.to_string(), StepActionAction::Fail, Some(error))
}

async fn maybe_retry_step(
    state: &AppState,
    run: &RunRow,
    step: &StepSpec,
    now: &str,
    usage_json: Option<&str>,
    callback_id: &str,
) -> Result<Option<Value>, AppError> {
    let Some(retry) = step.retry.as_ref() else {
        return Ok(None);
    };
    let max_attempts = retry.max_attempts.unwrap_or(1).max(1);
    let attempt: i64 = sqlx::query_scalar("SELECT step_attempt FROM runs WHERE run_id = ?")
        .bind(&run.run_id)
        .fetch_optional(&state.inner.pool)
        .await
        .map_err(|e| db_error("read step attempt", e))?
        .unwrap_or(0);
    if (attempt + 1) as u32 >= max_attempts {
        return Ok(None);
    }
    let mut next_step = step.clone();
    next_step.step_run_id = new_id("step");
    let step_json = serde_json::to_string(&next_step).map_err(|_| AppError::internal())?;
    let lease_seconds = state.inner.settings.read().await.runtime.lease_seconds;
    let lease_until = iso_seconds(Utc::now() + ChronoDuration::seconds(lease_seconds as i64));
    sqlx::query(
        "UPDATE runs SET step_json = ?, step_attempt = step_attempt + 1, \
         provisional_text = '', output_json = NULL, error_json = NULL, \
         usage_json = COALESCE(?, usage_json), lease_until = ?, updated_at = ?, \
         status = CASE WHEN status = 'dispatching' THEN 'running' ELSE status END \
         WHERE run_id = ? AND status IN ('dispatching','running')",
    )
    .bind(&step_json)
    .bind(usage_json)
    .bind(&lease_until)
    .bind(now)
    .bind(&run.run_id)
    .execute(&state.inner.pool)
    .await
    .map_err(|e| db_error("schedule step retry", e))?;
    Ok(Some(step_action_receipt_full(
        callback_id.to_string(),
        StepActionAction::Retry,
        Some(next_step),
        None,
    )?))
}

pub(super) async fn record_run_usage(state: &AppState, run: &RunRow, usage_json: Option<&str>) {
    let Some(usage_json) = usage_json else {
        return;
    };
    let settings = state.inner.settings.read().await.clone();
    let resolved =
        advanced::resolve_runtime(&state.inner.pool, &settings, None, None).await;
    let bot_id: Option<String> = sqlx::query_scalar("SELECT bot_id FROM sessions WHERE id = ?")
        .bind(&run.session_id)
        .fetch_optional(&state.inner.pool)
        .await
        .ok()
        .flatten();
    let _ = advanced::record_usage(
        &state.inner.pool,
        &run.run_id,
        &run.session_id,
        bot_id.as_deref(),
        &resolved.engine,
        resolved.model_id.as_deref(),
        Some(usage_json),
        resolved.input_price_micros_per_1k,
        resolved.output_price_micros_per_1k,
    )
    .await;
}

fn step_action_suspend_receipt(callback_id: String, wait_id: String) -> Result<Value, AppError> {
    let receipt = CallbackReceipt {
        protocol_version: PROTOCOL_VERSION,
        callback_id,
        ack: None,
        result: None,
        error: None,
        step_action: Some(StepAction {
            action: StepActionAction::Suspend,
            step: None,
            result: None,
            error: None,
            wait_id: Some(wait_id),
        }),
        lease_until: None,
        command: None,
    };
    serde_json::to_value(receipt).map_err(|_| AppError::internal())
}

pub(super) async fn handle_step_completed(
    state: &AppState,
    event: &Value,
    callback_id: Option<&str>,
) -> Result<Value, AppError> {
    let run = load_and_verify_run(state, event).await?;
    record_agent_session_from_event(state, &run.run_id, event).await;
    if run.is_terminal() {
        return Err(AppError::conflict("RUN_TERMINAL", "run 已收尾，不再裁决步骤"));
    }
    let completed: StepCompletedEvent = serde_json::from_value(event.clone()).map_err(|e| {
        AppError::bad_request("INVALID_PAYLOAD", format!("step_completed 事件格式错误: {e}"))
    })?;
    crate::run_activity::touch(&state.inner.pool, &run.run_id, "step_completed", "running").await;
    let cb_id = callback_id_for(callback_id);
    let now = iso_now();
    let usage_json = completed
        .usage
        .as_ref()
        .and_then(|u| serde_json::to_string(u).ok());
    let lease_seconds = state.inner.settings.read().await.runtime.lease_seconds;
    let step = run.step()?;

    match completed.status {
        StepCompletedEventStatus::Submitted => {
            let Some(output) = completed.output.clone() else {
                let error = Error {
                    code: "OUTPUT_MISSING".into(),
                    message: "step_completed.status=submitted 但未携带 output".into(),
                    details: None,
                    retryable: Some(false),
                };
                if let Some(receipt) = maybe_retry_step(
                    state,
                    &run,
                    &step,
                    &now,
                    usage_json.as_deref(),
                    &cb_id,
                )
                .await?
                {
                    return Ok(receipt);
                }
                return fail_step_output(
                    state,
                    &run,
                    &now,
                    usage_json.as_deref(),
                    &cb_id,
                    error,
                )
                .await;
            };
            if let Err(details) = validate_output(&step.output_schema, &output) {
                let error = Error {
                    code: "OUTPUT_SCHEMA_MISMATCH".into(),
                    message: "步骤产出不符合 outputSchema".into(),
                    details: Some(json!({ "violations": details })),
                    retryable: Some(false),
                };
                if let Some(receipt) = maybe_retry_step(
                    state,
                    &run,
                    &step,
                    &now,
                    usage_json.as_deref(),
                    &cb_id,
                )
                .await?
                {
                    return Ok(receipt);
                }
                return fail_step_output(
                    state,
                    &run,
                    &now,
                    usage_json.as_deref(),
                    &cb_id,
                    error,
                )
                .await;
            }

            let task_policy = fetch_task_policy(&state.inner.pool, &run.session_id).await?;
            let workdir = session_workdir_path(state, &run.session_id).await;
            let meta = sqlx::query(
                "SELECT workflow_json, step_index, step_outputs_json, step_executions \
                 FROM runs WHERE run_id = ?",
            )
            .bind(&run.run_id)
            .fetch_optional(&state.inner.pool)
            .await
            .map_err(|e| db_error("read run workflow", e))?;
            let (workflow_raw, step_index, outputs_raw, step_executions): (
                Option<String>,
                i64,
                Option<String>,
                i64,
            ) = match meta {
                Some(row) => (
                    row.try_get("workflow_json").ok().flatten(),
                    row.try_get("step_index").unwrap_or(0),
                    row.try_get("step_outputs_json").ok().flatten(),
                    row.try_get("step_executions").unwrap_or(0),
                ),
                None => (None, 0, None, 0),
            };
            let workflow = parse_workflow_json(workflow_raw.as_deref());
            let next_index = (step_index.max(0) as usize) + 1;
            if next_index < workflow.len() {
                if let Some(max_steps) = task_policy.as_ref().and_then(|policy| policy.max_steps) {
                    let next_executions = step_executions + 1;
                    if next_executions > max_steps as i64 {
                        let error = Error {
                            code: "TASK_MAX_STEPS_EXCEEDED".into(),
                            message: format!(
                                "任务步骤执行次数已达上限（maxSteps={max_steps}）"
                            ),
                            details: Some(json!({
                                "maxSteps": max_steps,
                                "stepExecutions": step_executions,
                            })),
                            retryable: Some(false),
                        };
                        let _ = approvals::record_audit(
                            &state.inner.pool,
                            "task",
                            "limit_exceeded",
                            "platform",
                            Some(&run.session_id),
                            Some(&run.run_id),
                            None,
                            None,
                            json!({
                                "limit": "maxSteps",
                                "maxSteps": max_steps,
                                "stepExecutions": step_executions,
                            }),
                        )
                        .await;
                        let _ = workspace::set_run_status(&workdir, &run.run_id, "failed").await;
                        return fail_step_output(
                            state,
                            &run,
                            &now,
                            usage_json.as_deref(),
                            &cb_id,
                            error,
                        )
                        .await;
                    }
                }
                let mut next_step = build_workflow_step(
                    &workflow[next_index],
                    new_id("step"),
                    &step.tools,
                    &run.instruction,
                    Some(&output),
                )?;
                let next_step_id = next_step.step_id.clone();
                let mut outputs: Vec<Value> = outputs_raw
                    .as_deref()
                    .and_then(|raw| serde_json::from_str(raw).ok())
                    .unwrap_or_default();
                outputs.push(json!({
                    "stepId": step.step_id,
                    "stepRunId": completed.step_run_id,
                    "output": output
                }));
                let outputs_json =
                    serde_json::to_string(&outputs).map_err(|_| AppError::internal())?;
                let _ = workspace::record_step_completed(
                    &workdir,
                    &run.session_id,
                    &run.run_id,
                    &workflow,
                    &step.step_id,
                    &step.stage_id,
                    &completed.step_run_id,
                    &output,
                    Some(next_index),
                )
                .await;
                let context =
                    workspace::stage_context_for_step(&workdir, &run.run_id, next_index).await;
                if !context.is_empty() {
                    next_step.instruction =
                        format!("{}\n\n{}", next_step.instruction.trim_end(), context);
                }
                let step_json =
                    serde_json::to_string(&next_step).map_err(|_| AppError::internal())?;
                let needs_step_approval = task_policy
                    .as_ref()
                    .map(|policy| policy.requires_approval(&next_step_id))
                    .unwrap_or(false);
                if needs_step_approval {
                    let approval_bot_id = sqlx::query("SELECT bot_id FROM sessions WHERE id = ?")
                        .bind(&run.session_id)
                        .fetch_optional(&state.inner.pool)
                        .await
                        .ok()
                        .flatten()
                        .and_then(|row| row.try_get::<Option<String>, _>("bot_id").ok().flatten())
                        .unwrap_or_else(|| "pi".into());
                    let approval_prompt = task_policy
                        .as_ref()
                        .and_then(|policy| policy.approval_prompt.clone())
                        .unwrap_or_default();
                    let approval = approvals::request_step_approval(
                        &state.inner.pool,
                        &run.run_id,
                        &run.session_id,
                        &approval_bot_id,
                        &next_step_id,
                        next_index,
                        &approval_prompt,
                    )
                    .await
                    .map_err(|e| db_error("request step approval", e))?;
                    let updated = sqlx::query(
                        "UPDATE runs SET pending_step_json = ?, step_outputs_json = ?, \
                         output_json = NULL, provisional_text = '', error_json = NULL, \
                         usage_json = COALESCE(?, usage_json), lease_until = NULL, \
                         updated_at = ?, status = 'suspended', phase = 'waiting_approval', \
                         budget_started_at = NULL, last_activity_at = ?, \
                         last_activity_kind = 'waiting_approval' \
                         WHERE run_id = ? AND status IN ('dispatching','running')",
                    )
                    .bind(&step_json)
                    .bind(&outputs_json)
                    .bind(usage_json.as_deref())
                    .bind(&now)
                    .bind(&now)
                    .bind(&run.run_id)
                    .execute(&state.inner.pool)
                    .await
                    .map_err(|e| db_error("suspend run for step approval", e))?;
                    if updated.rows_affected() == 0 {
                        return Err(AppError::conflict(
                            "RUN_STATE_CHANGED",
                            "run 状态已变化，无法进入审批等待",
                        ));
                    }
                    let _ = workspace::set_step_progress(
                        &workdir,
                        &run.run_id,
                        next_index,
                        "waiting_approval",
                    )
                    .await;
                    let _ = approvals::record_audit(
                        &state.inner.pool,
                        "step_approval",
                        "requested",
                        "platform",
                        Some(&run.session_id),
                        Some(&run.run_id),
                        Some(&next_step_id),
                        Some(&approval.id),
                        json!({
                            "stepId": next_step_id,
                            "stepIndex": next_index,
                            "prompt": approval_prompt,
                        }),
                    )
                    .await;
                    return step_action_suspend_receipt(cb_id, approval.id);
                }
                let lease_until =
                    iso_seconds(Utc::now() + ChronoDuration::seconds(lease_seconds as i64));
                sqlx::query(
                    "UPDATE runs SET step_json = ?, step_index = ?, step_attempt = 0, \
                     pending_step_json = NULL, step_executions = step_executions + 1, \
                     step_outputs_json = ?, output_json = NULL, provisional_text = '', \
                     error_json = NULL, usage_json = COALESCE(?, usage_json), lease_until = ?, \
                     updated_at = ?, \
                     status = CASE WHEN status = 'dispatching' THEN 'running' ELSE status END \
                     WHERE run_id = ? AND status IN ('dispatching','running')",
                )
                .bind(&step_json)
                .bind(next_index as i64)
                .bind(&outputs_json)
                .bind(usage_json.as_deref())
                .bind(&lease_until)
                .bind(&now)
                .bind(&run.run_id)
                .execute(&state.inner.pool)
                .await
                .map_err(|e| db_error("advance run step", e))?;
                return step_action_receipt_full(
                    cb_id,
                    StepActionAction::Next,
                    Some(next_step),
                    None,
                );
            }

            let output_json = serde_json::to_string(&output).map_err(|_| AppError::internal())?;
            let mut outputs: Vec<Value> = outputs_raw
                .as_deref()
                .and_then(|raw| serde_json::from_str(raw).ok())
                .unwrap_or_default();
            outputs.push(json!({
                "stepId": step.step_id,
                "stepRunId": completed.step_run_id,
                "output": output
            }));
            let outputs_json = serde_json::to_string(&outputs).map_err(|_| AppError::internal())?;
            let lease_until =
                iso_seconds(Utc::now() + ChronoDuration::seconds(lease_seconds as i64));
            let updated = sqlx::query(
                "UPDATE runs SET output_json = ?, step_outputs_json = ?, \
                 pending_step_json = NULL, \
                 usage_json = COALESCE(?, usage_json), \
                 lease_until = ?, updated_at = ?, \
                 status = CASE WHEN status = 'dispatching' THEN 'running' ELSE status END \
                 WHERE run_id = ? AND status IN ('dispatching','running')",
            )
            .bind(&output_json)
            .bind(&outputs_json)
            .bind(usage_json.as_deref())
            .bind(&lease_until)
            .bind(&now)
            .bind(&run.run_id)
            .execute(&state.inner.pool)
            .await
            .map_err(|e| db_error("store step output", e))?;
            if updated.rows_affected() > 0 {
                let _ = workspace::record_step_completed(
                    &workdir,
                    &run.session_id,
                    &run.run_id,
                    &workflow,
                    &step.step_id,
                    &step.stage_id,
                    &completed.step_run_id,
                    &output,
                    None,
                )
                .await;
                upsert_assistant_message(state, &run, &output_to_text(&output)).await?;
            }
            record_run_usage(state, &run, usage_json.as_deref()).await;
            step_action_receipt(cb_id, StepActionAction::Finish, None)
        }
        StepCompletedEventStatus::MissingOutput => {
            let error = completed.error.clone().unwrap_or(Error {
                code: "MISSING_OUTPUT".into(),
                message: "引擎结束但未交付合法结构化输出".into(),
                details: None,
                retryable: Some(false),
            });
            if let Some(receipt) = maybe_retry_step(
                state,
                &run,
                &step,
                &now,
                usage_json.as_deref(),
                &cb_id,
            )
            .await?
            {
                return Ok(receipt);
            }
            let error_text = serde_json::to_string(&error).unwrap_or_else(|_| "{}".into());
            sqlx::query(
                "UPDATE runs SET error_json = ?, usage_json = COALESCE(?, usage_json), \
                 updated_at = ? WHERE run_id = ? AND status IN ('dispatching','running')",
            )
            .bind(&error_text)
            .bind(&usage_json)
            .bind(&now)
            .bind(&run.run_id)
            .execute(&state.inner.pool)
            .await
            .map_err(|e| db_error("store missing output", e))?;
            let interim = if run.provisional_text.trim().is_empty() {
                "（未交付符合要求的结构化结果）".to_string()
            } else {
                run.provisional_text.clone()
            };
            upsert_assistant_message(state, &run, &interim).await?;
            record_run_usage(state, &run, usage_json.as_deref()).await;
            step_action_receipt(cb_id, StepActionAction::Fail, Some(error))
        }
    }
}
