//! Approval, grant, memory proposal, background task, and audit API handlers,
//! plus step-approval resume/deny and post-approval follow-up orchestration.

use super::*;

pub(super) async fn list_approvals_handler(
    State(state): State<AppState>,
    Query(params): Query<HashMap<String, String>>,
) -> Result<Json<Value>, AppError> {
    let approvals = approvals::list_approvals(
        &state.inner.pool,
        params.get("status").map(String::as_str),
        params.get("sessionId").map(String::as_str),
        params.get("runId").map(String::as_str),
        params
            .get("limit")
            .and_then(|value| value.parse::<i64>().ok())
            .unwrap_or(100),
    )
    .await
    .map_err(|e| db_error("list approvals", e))?;
    Ok(Json(json!({ "approvals": approvals })))
}

pub(super) async fn get_approval_handler(
    State(state): State<AppState>,
    Path(id): Path<String>,
) -> Result<Json<Value>, AppError> {
    let approval = approvals::get_approval(&state.inner.pool, &id)
        .await
        .map_err(|e| db_error("get approval", e))?
        .ok_or_else(|| AppError::not_found("APPROVAL_NOT_FOUND", "审批不存在"))?;
    Ok(Json(json!({ "approval": approval })))
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct ApprovalDecisionBody {
    decision: String,
    #[serde(default)]
    scope: Option<String>,
    #[serde(default)]
    note: Option<String>,
}

async fn resume_step_approval(
    state: &AppState,
    approval: &approvals::ApprovalRow,
) -> Result<(), AppError> {
    let row = sqlx::query("SELECT * FROM runs WHERE run_id = ?")
        .bind(&approval.run_id)
        .fetch_optional(&state.inner.pool)
        .await
        .map_err(|e| db_error("load run for step approval", e))?
        .ok_or_else(|| AppError::not_found("RUN_NOT_FOUND", "审批对应的 run 不存在"))?;
    let status: String = row.try_get("status").unwrap_or_default();
    if status != "suspended" {
        return Err(AppError::conflict(
            "STEP_APPROVAL_STALE",
            format!("run 当前状态为 {status}，不在等待审批状态"),
        ));
    }
    let cancel_requested: i64 = row.try_get("cancel_requested").unwrap_or(0);
    if cancel_requested != 0 {
        return Err(AppError::conflict(
            "STEP_APPROVAL_STALE",
            "run 已请求取消，不能继续审批步骤",
        ));
    }
    let session_id: String = row
        .try_get("session_id")
        .map_err(|e| db_error("read run session", e))?;
    let trace_id: Option<String> = row.try_get("trace_id").ok().flatten();
    let current_step_raw: String = row
        .try_get("step_json")
        .map_err(|e| db_error("read run step", e))?;
    let pending_step_raw: Option<String> = row.try_get("pending_step_json").ok().flatten();
    let step_index: i64 = row.try_get("step_index").unwrap_or(0);
    let (mut step, next_step_index): (StepSpec, i64) = if let Some(raw) = pending_step_raw {
        (
            serde_json::from_str(&raw).map_err(|error| {
                eprintln!("解析待审批步骤失败: {error}");
                AppError::internal()
            })?,
            step_index + 1,
        )
    } else {
        (
            serde_json::from_str(&current_step_raw).map_err(|error| {
                eprintln!("解析首个审批步骤失败: {error}");
                AppError::internal()
            })?,
            step_index,
        )
    };
    let attempt_id = new_id("att");
    step.step_run_id = new_id("step");
    let step_id = step.step_id.clone();
    let step_json = serde_json::to_string(&step).map_err(|_| AppError::internal())?;
    let request = build_recovery_run_request(
        state,
        &approval.run_id,
        &session_id,
        trace_id,
        attempt_id.clone(),
        step,
    )
    .await
    .map_err(|message| AppError::conflict("STEP_APPROVAL_RESUME_FAILED", message))?;
    let now = iso_now();
    let updated = sqlx::query(
        "UPDATE runs SET attempt_id = ?, step_json = ?, pending_step_json = NULL, \
         step_index = ?, step_attempt = 0, step_executions = step_executions + 1, \
         status = 'dispatching', provisional_text = '', error_json = NULL, \
         lease_until = NULL, phase = 'dispatching', last_activity_at = ?, \
         last_activity_kind = 'step_approved', budget_started_at = ?, \
         active_tool_count = 0, active_model_count = 0, updated_at = ? \
         WHERE run_id = ? AND status = 'suspended' AND cancel_requested = 0 \
         AND output_json IS NULL",
    )
    .bind(&attempt_id)
    .bind(&step_json)
    .bind(next_step_index)
    .bind(&now)
    .bind(&now)
    .bind(&now)
    .bind(&approval.run_id)
    .execute(&state.inner.pool)
    .await
    .map_err(|e| db_error("resume approved step", e))?;
    if updated.rows_affected() == 0 {
        return Err(AppError::conflict(
            "STEP_APPROVAL_STALE",
            "run 状态已变化，无法恢复审批步骤",
        ));
    }
    let _ = approvals::record_audit(
        &state.inner.pool,
        "run",
        "recovered",
        "platform",
        Some(&session_id),
        Some(&approval.run_id),
        Some(&step_id),
        Some(&approval.id),
        json!({
            "reason": "step_approval_granted",
            "stepId": step_id,
            "stepIndex": next_step_index,
            "attemptId": attempt_id,
            "approvalId": approval.id,
        }),
    )
    .await;
    let workdir = session_workdir_path(state, &session_id).await;
    let _ = workspace::set_step_progress(
        &workdir,
        &approval.run_id,
        next_step_index.max(0) as usize,
        "running",
    )
    .await;
    let state_for_dispatch = state.clone();
    let run_id_for_dispatch = approval.run_id.clone();
    tokio::spawn(async move {
        dispatch_to_sidecar(state_for_dispatch, run_id_for_dispatch, request).await;
    });
    Ok(())
}

async fn deny_step_approval(
    state: &AppState,
    approval: &approvals::ApprovalRow,
) -> Result<(), AppError> {
    let step_id = approval
        .tool_name
        .strip_prefix("step_approval:")
        .unwrap_or(&approval.tool_name)
        .to_string();
    let error = Error {
        code: "STEP_APPROVAL_DENIED".into(),
        message: format!("用户拒绝执行步骤「{step_id}」"),
        details: Some(json!({
            "stepId": step_id,
            "approvalId": approval.id,
        })),
        retryable: Some(false),
    };
    let error_json = serde_json::to_string(&error).unwrap_or_else(|_| "{}".into());
    let now = iso_now();
    let updated = sqlx::query(
        "UPDATE runs SET status = 'failed', pending_step_json = NULL, error_json = ?, \
         lease_until = NULL, updated_at = ? \
         WHERE run_id = ? AND status = 'suspended' AND cancel_requested = 0",
    )
    .bind(&error_json)
    .bind(&now)
    .bind(&approval.run_id)
    .execute(&state.inner.pool)
    .await
    .map_err(|e| db_error("deny step approval", e))?;
    if updated.rows_affected() > 0 {
        let _ = approvals::expire_for_run(&state.inner.pool, &approval.run_id, "step_approval_denied").await;
        let _ = approvals::record_audit(
            &state.inner.pool,
            "run",
            "failed",
            "user",
            Some(&approval.session_id),
            Some(&approval.run_id),
            Some(&step_id),
            Some(&approval.id),
            json!({
                "reason": "step_approval_denied",
                "error": {"code": error.code, "message": error.message},
            }),
        )
        .await;
        if let Ok(Some(run)) = fetch_run(&state.inner.pool, &approval.run_id).await {
            let text = format!("⚠️ 运行失败（{}）：{}", error.code, error.message);
            let _ = upsert_assistant_message(state, &run, &text).await;
        }
        let workdir = session_workdir_path(state, &approval.session_id).await;
        let _ = workspace::set_run_status(&workdir, &approval.run_id, "failed").await;
    }
    Ok(())
}

pub(super) async fn decide_approval_handler(
    State(state): State<AppState>,
    Path(id): Path<String>,
    Json(body): Json<ApprovalDecisionBody>,
) -> Result<Json<Value>, AppError> {
    let approve = match body.decision.as_str() {
        "approve" | "approved" => true,
        "deny" | "denied" => false,
        _ => {
            return Err(AppError::bad_request(
                "INVALID_APPROVAL_DECISION",
                "decision 只能是 approve 或 deny",
            ))
        }
    };
    if let Some(note) = body.note.as_deref() {
        if note.chars().count() > 500 {
            return Err(AppError::bad_request(
                "INVALID_APPROVAL_DECISION",
                "note 不能超过 500 字符",
            ));
        }
    }
    let approved = approve;
    let approval = approvals::decide_approval(
        &state.inner.pool,
        &id,
        approve,
        body.scope.as_deref(),
        body.note.as_deref(),
    )
    .await
    .map_err(|error| match error {
        approvals::DecideError::NotFound => {
            AppError::not_found("APPROVAL_NOT_FOUND", "审批不存在")
        }
        approvals::DecideError::AlreadyDecided(status) => AppError::conflict(
            "APPROVAL_ALREADY_DECIDED",
            format!("审批已处理（{status}）"),
        ),
        approvals::DecideError::Expired(reason) => {
            AppError::conflict("APPROVAL_EXPIRED", format!("审批已过期: {reason}"))
        }
        approvals::DecideError::InvalidScope => AppError::bad_request(
            "INVALID_APPROVAL_SCOPE",
            "scope 只能是 once / session / bot / global",
        ),
        approvals::DecideError::InvalidForegroundScope => AppError::bad_request(
            "INVALID_APPROVAL_SCOPE",
            "前台确认只支持 scope=once 或 scope=session",
        ),
        approvals::DecideError::FreshApprovalRequired => AppError::bad_request(
            "FRESH_APPROVAL_REQUIRED",
            "敏感配置变更每次都需要单独批准（仅支持 scope=once）",
        ),
        approvals::DecideError::Db(error) => db_error("decide approval", error),
    })?;
    if approval.tool_name.starts_with("step_approval:") {
        if approved {
            resume_step_approval(&state, &approval).await?;
        } else {
            deny_step_approval(&state, &approval).await?;
        }
        return Ok(Json(json!({ "approval": approval })));
    }
    if approved {
        let followup_state = state.clone();
        let followup_approval = approval.clone();
        tokio::spawn(async move {
            maybe_followup_approval(followup_state, followup_approval).await;
        });
    }
    Ok(Json(json!({ "approval": approval })))
}

async fn maybe_followup_approval(state: AppState, initial: approvals::ApprovalRow) {
    let pool = &state.inner.pool;
    let Some(decided_at) = initial.decided_at.clone() else {
        return;
    };
    let mut approval = initial;
    let wait_deadline = tokio::time::Instant::now() + Duration::from_secs(60);
    loop {
        match approvals::get_approval(pool, &approval.id).await {
            Ok(Some(row)) => approval = row,
            _ => return,
        }
        if approval.status != "approved" || approval.followup_run_id.is_some() {
            return;
        }
        if approval.remember_scope.as_deref() == Some("once") && approval.consumed_at.is_some() {
            return;
        }
        if approvals::tool_retried_since(
            pool,
            &approval.session_id,
            &approval.run_id,
            &approval.tool_name,
            &decided_at,
        )
        .await
        .unwrap_or(false)
        {
            return;
        }
        let run_active = match fetch_run(pool, &approval.run_id).await {
            Ok(Some(run)) => {
                matches!(run.status.as_str(), "dispatching" | "running") && !run.cancel_requested
            }
            Ok(None) => false,
            Err(_) => false,
        };
        if !run_active {
            break;
        }
        if tokio::time::Instant::now() >= wait_deadline {
            return;
        }
        tokio::time::sleep(Duration::from_millis(250)).await;
    }

    let idle_deadline = tokio::time::Instant::now() + Duration::from_secs(10);
    loop {
        let active: Option<String> = sqlx::query_scalar(
            "SELECT run_id FROM runs WHERE session_id = ? \
             AND status IN ('dispatching','running') LIMIT 1",
        )
        .bind(&approval.session_id)
        .fetch_optional(pool)
        .await
        .ok()
        .flatten();
        if active.is_none() {
            break;
        }
        if tokio::time::Instant::now() >= idle_deadline {
            return;
        }
        tokio::time::sleep(Duration::from_millis(200)).await;
    }

    let Ok(Some(current)) = approvals::get_approval(pool, &approval.id).await else {
        return;
    };
    if current.status != "approved" || current.followup_run_id.is_some() {
        return;
    }
    if current.remember_scope.as_deref() == Some("once") && current.consumed_at.is_some() {
        return;
    }
    if approvals::tool_retried_since(
        pool,
        &current.session_id,
        &current.run_id,
        &current.tool_name,
        &decided_at,
    )
    .await
    .unwrap_or(false)
    {
        return;
    }

    let message = if let Some(original_tool) = current.tool_name.strip_prefix("foreground:") {
        let target = current
            .args
            .get("target")
            .and_then(Value::as_str)
            .filter(|value| !value.is_empty())
            .unwrap_or("当前前台窗口");
        let original_args = current.args.get("args").unwrap_or(&current.args);
        format!(
            "用户已在审批卡确认前台操作（approvalId={}，目标 {}）。请继续之前的任务：立即使用相同参数重试工具 {} 的调用；参数预览：{}",
            current.id,
            target,
            original_tool,
            preview_json(original_args)
        )
    } else {
        format!(
            "用户已在审批卡批准工具 {} 的执行（approvalId={}）。请继续之前的任务：如果该工具尚未执行，请立即使用相同参数重试该工具调用；如果已经执行，请汇总结果。参数预览：{}",
            current.tool_name,
            current.id,
            preview_json(&current.args)
        )
    };
    let mut attempts = 0u32;
    let started = loop {
        match start_run_for_session(&state, &current.session_id, &message).await {
            Err(error) if error.code == "SESSION_BUSY" && attempts < 5 => {
                attempts += 1;
                tokio::time::sleep(Duration::from_millis(300)).await;
            }
            other => break other,
        }
    };
    match started {
        Ok(started) => {
            if let Some(run_id) = started.get("runId").and_then(Value::as_str) {
                let _ = approvals::set_followup_run(pool, &current.id, run_id).await;
                let _ = approvals::record_audit(
                    pool,
                    "approval",
                    "followed_up",
                    "platform",
                    Some(&current.session_id),
                    Some(run_id),
                    Some(&current.tool_name),
                    Some(&current.id),
                    json!({
                        "originalRunId": current.run_id,
                        "scope": current.remember_scope,
                        "argsPreview": preview_json(&current.args)
                    }),
                )
                .await;
            }
        }
        Err(error) => {
            let _ = approvals::record_audit(
                pool,
                "approval",
                "followup_failed",
                "platform",
                Some(&current.session_id),
                Some(&current.run_id),
                Some(&current.tool_name),
                Some(&current.id),
                json!({"code": error.code, "message": error.message}),
            )
            .await;
        }
    }
}

pub(super) async fn list_grants_handler(State(state): State<AppState>) -> Result<Json<Value>, AppError> {
    let grants = approvals::list_grants(&state.inner.pool)
        .await
        .map_err(|e| db_error("list grants", e))?;
    Ok(Json(json!({ "grants": grants })))
}

pub(super) async fn delete_grant_handler(
    State(state): State<AppState>,
    Path(id): Path<String>,
) -> Result<Json<Value>, AppError> {
    let grant = approvals::revoke_grant(&state.inner.pool, &id)
        .await
        .map_err(|e| db_error("revoke grant", e))?
        .ok_or_else(|| AppError::not_found("GRANT_NOT_FOUND", "授权不存在"))?;
    let session_id = if grant.scope == "session" {
        Some(grant.scope_id.as_str())
    } else {
        None
    };
    let _ = approvals::record_audit(
        &state.inner.pool,
        "grant",
        "revoked",
        "user",
        session_id,
        None,
        Some(&grant.tool_name),
        None,
        json!({"scope": grant.scope, "scopeId": grant.scope_id, "grantId": grant.id}),
    )
    .await;
    Ok(Json(json!({ "deleted": true })))
}

pub(super) async fn list_memory_proposals_handler(
    State(state): State<AppState>,
    Query(params): Query<HashMap<String, String>>,
) -> Result<Json<Value>, AppError> {
    let proposals = memory_ext::list_proposals(
        &state.inner.pool,
        params.get("status").map(String::as_str),
        params.get("sessionId").map(String::as_str),
        params
            .get("limit")
            .and_then(|value| value.parse::<i64>().ok())
            .unwrap_or(100),
    )
    .await
    .map_err(|error| db_error("list memory proposals", error))?;
    Ok(Json(json!({ "proposals": proposals })))
}

pub(super) async fn approve_memory_proposal_handler(
    State(state): State<AppState>,
    Path(id): Path<String>,
) -> Result<Json<Value>, AppError> {
    let (proposal, memory) = memory_ext::approve_proposal(&state.inner.pool, &id)
        .await
        .map_err(|error| match error {
            memory_ext::ApproveError::NotFound => {
                AppError::not_found("MEMORY_PROPOSAL_NOT_FOUND", "记忆提案不存在")
            }
            memory_ext::ApproveError::NotPending(status) => AppError::conflict(
                "MEMORY_PROPOSAL_NOT_PENDING",
                format!("记忆提案已处理（{status}）"),
            ),
            memory_ext::ApproveError::Db(error) => db_error("approve memory proposal", error),
        })?;
    let _ = approvals::record_audit(
        &state.inner.pool,
        "memory",
        "proposal_approved",
        "user",
        Some(&proposal.session_id),
        None,
        None,
        None,
        json!({"proposalId": proposal.id, "memoryId": memory.id, "text": proposal.text}),
    )
    .await;
    Ok(Json(json!({ "proposal": proposal, "memory": memory })))
}

pub(super) async fn reject_memory_proposal_handler(
    State(state): State<AppState>,
    Path(id): Path<String>,
) -> Result<Json<Value>, AppError> {
    let proposal = memory_ext::get_proposal(&state.inner.pool, &id)
        .await
        .map_err(|error| db_error("get memory proposal", error))?
        .ok_or_else(|| AppError::not_found("MEMORY_PROPOSAL_NOT_FOUND", "记忆提案不存在"))?;
    let rejected = memory_ext::reject_proposal(&state.inner.pool, &id)
        .await
        .map_err(|error| db_error("reject memory proposal", error))?;
    if !rejected {
        return Err(AppError::conflict(
            "MEMORY_PROPOSAL_NOT_PENDING",
            format!("记忆提案已处理（{}）", proposal.status),
        ));
    }
    let _ = approvals::record_audit(
        &state.inner.pool,
        "memory",
        "proposal_rejected",
        "user",
        Some(&proposal.session_id),
        None,
        None,
        None,
        json!({"proposalId": proposal.id, "text": proposal.text}),
    )
    .await;
    Ok(Json(json!({ "rejected": true })))
}

pub(super) async fn list_background_tasks_handler(
    State(state): State<AppState>,
    Query(params): Query<HashMap<String, String>>,
) -> Result<Json<Value>, AppError> {
    let tasks = background::list_tasks(
        &state.inner.pool,
        params.get("sessionId").map(String::as_str),
        params
            .get("limit")
            .and_then(|value| value.parse::<i64>().ok())
            .unwrap_or(50),
    )
    .await
    .map_err(|error| db_error("list background tasks", error))?;
    Ok(Json(json!({ "tasks": tasks })))
}

pub(super) async fn get_background_task_handler(
    State(state): State<AppState>,
    Path(id): Path<String>,
) -> Result<Json<Value>, AppError> {
    let task = background::task_view(&state.inner.pool, &id, true)
        .await
        .map_err(|error| db_error("get background task", error))?
        .ok_or_else(|| AppError::not_found("BACKGROUND_TASK_NOT_FOUND", "后台任务不存在"))?;
    Ok(Json(json!({ "task": task })))
}

pub(super) async fn list_audit_handler(
    State(state): State<AppState>,
    Query(params): Query<HashMap<String, String>>,
) -> Result<Json<Value>, AppError> {
    let entries = approvals::list_audit(
        &state.inner.pool,
        params.get("category").map(String::as_str),
        params.get("sessionId").map(String::as_str),
        params.get("runId").map(String::as_str),
        params
            .get("limit")
            .and_then(|value| value.parse::<i64>().ok())
            .unwrap_or(100),
    )
    .await
    .map_err(|e| db_error("list audit", e))?;
    Ok(Json(json!({ "entries": entries })))
}
