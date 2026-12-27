use super::*;
use crate::constants::HARD_SIDE_CAP_SECONDS;
use crate::run_activity;

const WATCHDOG_TICK: Duration = Duration::from_secs(1);

pub(crate) async fn ensure_active_defaults(state: &AppState) {
    let settings = state.inner.settings.read().await.clone();
    let now = iso_now();
    let _ = sqlx::query(
        "UPDATE runs SET \
           budget_seconds = CASE WHEN budget_seconds = 0 THEN ? ELSE budget_seconds END, \
           idle_timeout_seconds = CASE WHEN idle_timeout_seconds = 0 THEN ? ELSE idle_timeout_seconds END, \
           phase = CASE WHEN phase = '' THEN 'running' ELSE phase END, \
           last_activity_at = COALESCE(last_activity_at, updated_at, created_at), \
           last_activity_kind = COALESCE(last_activity_kind, 'queued'), \
           budget_started_at = COALESCE(budget_started_at, ?), \
           updated_at = CASE WHEN phase = '' THEN ? ELSE updated_at END \
         WHERE status IN ('dispatching','running')",
    )
    .bind(settings.runtime.budget_seconds)
    .bind(settings.runtime.idle_timeout_seconds)
    .bind(&now)
    .bind(&now)
    .execute(&state.inner.pool)
    .await;
}

pub(crate) fn spawn_run_watchdog(state: AppState) {
    tokio::spawn(async move {
        loop {
            tokio::time::sleep(WATCHDOG_TICK).await;
            if state.inner.shutdown.load(Ordering::Relaxed) {
                return;
            }
            tick(&state).await;
        }
    });
}

async fn tick(state: &AppState) {
    let rows = match sqlx::query("SELECT * FROM runs WHERE status IN ('dispatching','running')")
        .fetch_all(&state.inner.pool)
        .await
    {
        Ok(rows) => rows,
        Err(error) => {
            eprintln!("运行看门狗查询失败: {error}");
            return;
        }
    };
    for row in rows {
        let run = match run_from_row(&row) {
            Ok(run) => run,
            Err(error) => {
                eprintln!("运行看门狗解析失败: {error}");
                continue;
            }
        };
        if run.cancel_requested {
            continue;
        }
        if let Err(error) = evaluate_run(state, &run).await {
            eprintln!("运行看门狗处理 {} 失败: {error}", run.run_id);
        }
    }
}

async fn pending_waits(state: &AppState, run_id: &str) -> (i64, i64) {
    let approvals: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM approvals WHERE run_id = ? AND status = 'pending'",
    )
    .bind(run_id)
    .fetch_one(&state.inner.pool)
    .await
    .unwrap_or(0);
    let questions: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM user_questions WHERE run_id = ? AND status = 'pending'",
    )
    .bind(run_id)
    .fetch_one(&state.inner.pool)
    .await
    .unwrap_or(0);
    (approvals, questions)
}

fn active_used_ms(run: &RunRow, now: chrono::DateTime<Utc>) -> i64 {
    let mut used = run.budget_active_ms.max(0);
    if let Some(started) = run
        .budget_started_at
        .as_deref()
        .and_then(parse_iso_time)
    {
        used = used.saturating_add(
            now.signed_duration_since(started)
                .num_milliseconds()
                .max(0),
        );
    }
    used
}

fn phase_from_activity(run: &RunRow) -> &'static str {
    if run.active_tool_count > 0 {
        "tool"
    } else if run.active_model_count > 0 {
        "model"
    } else {
        "running"
    }
}

async fn evaluate_run(state: &AppState, run: &RunRow) -> Result<(), sqlx::Error> {
    let now = Utc::now();
    let (approvals, questions) = pending_waits(state, &run.run_id).await;
    let wait_phase = if approvals > 0 {
        Some("waiting_approval")
    } else if questions > 0 {
        Some("waiting_user")
    } else {
        None
    };
    if let Some(phase) = wait_phase {
        run_activity::pause_budget_for_wait(&state.inner.pool, &run.run_id, phase).await?;
        return Ok(());
    }
    if run.budget_started_at.is_none() {
        let phase = phase_from_activity(run);
        run_activity::resume_budget_for_activity(&state.inner.pool, &run.run_id, phase).await?;
        return Ok(());
    }
    let used_ms = active_used_ms(run, now);
    let budget_ms = (run.budget_seconds as i64).saturating_mul(1000);
    if budget_ms > 0 && used_ms >= budget_ms {
        let elapsed_secs = used_ms / 1000;
        let error = Error {
            code: "RUN_BUDGET_EXCEEDED".into(),
            message: format!(
                "运行超时：本次已执行约 {elapsed_secs} 秒，达到单次运行预算 {} 秒。可点击「延长」继续，或调大「设置 → 运行」中的预算。",
                run.budget_seconds
            ),
            details: Some(json!({
                "budgetSeconds": run.budget_seconds,
                "usedSeconds": elapsed_secs,
                "phase": run.phase,
                "lastActivityKind": run.last_activity_kind,
            })),
            retryable: Some(true),
        };
        fail_watchdog_run(state, run, error, "budget_exceeded").await?;
        return Ok(());
    }
    if !run.budget_warned && budget_ms > 0 && used_ms.saturating_mul(100) >= budget_ms.saturating_mul(80) {
        let now_text = iso_now();
        let updated = sqlx::query(
            "UPDATE runs SET budget_warned = 1, updated_at = ? \
             WHERE run_id = ? AND budget_warned = 0 AND status IN ('dispatching','running')",
        )
        .bind(&now_text)
        .bind(&run.run_id)
        .execute(&state.inner.pool)
        .await?;
        if updated.rows_affected() > 0 {
            record_run_event(
                &state.inner.pool,
                &run.session_id,
                &run.run_id,
                Some(&format!("budget:{}:warn80", run.run_id)),
                "status",
                "running",
                None,
                Some(&format!(
                    "已使用约 80% 运行预算（{} / {} 秒），可点击「延长」继续",
                    used_ms / 1000,
                    run.budget_seconds
                )),
                None,
                None,
                None,
            )
            .await;
        }
    }
    if run.active_tool_count == 0 && run.active_model_count == 0 && run.idle_timeout_seconds > 0 {
        let last_activity = run
            .last_activity_at
            .as_deref()
            .and_then(parse_iso_time)
            .or_else(|| run.budget_started_at.as_deref().and_then(parse_iso_time))
            .or_else(|| parse_iso_time(&run.updated_at))
            .unwrap_or(now);
        let idle_ms = now.signed_duration_since(last_activity).num_milliseconds().max(0);
        let idle_limit_ms = (run.idle_timeout_seconds as i64).saturating_mul(1000);
        if idle_ms >= idle_limit_ms {
            let error = Error {
                code: "ENGINE_IDLE_TIMEOUT".into(),
                message: format!(
                    "引擎空闲超时：连续 {} 秒没有引擎、模型或工具活动。",
                    run.idle_timeout_seconds
                ),
                details: Some(json!({
                    "idleTimeoutSeconds": run.idle_timeout_seconds,
                    "idleSeconds": idle_ms / 1000,
                    "phase": run.phase,
                    "lastActivityKind": run.last_activity_kind,
                    "lastActivityAt": run.last_activity_at,
                })),
                retryable: Some(true),
            };
            fail_watchdog_run(state, run, error, "engine_idle_timeout").await?;
        }
    }
    Ok(())
}

async fn fail_watchdog_run(
    state: &AppState,
    run: &RunRow,
    error: Error,
    reason: &str,
) -> Result<(), sqlx::Error> {
    let now = iso_now();
    let error_text = serde_json::to_string(&error).unwrap_or_else(|_| "{}".into());
    let used_ms = active_used_ms(run, Utc::now());
    let updated = sqlx::query(
        "UPDATE runs SET status = 'failed', error_json = ?, cancel_reason = ?, \
         budget_active_ms = ?, budget_started_at = NULL, lease_until = NULL, \
         phase = 'failed', last_activity_at = ?, last_activity_kind = ?, updated_at = ? \
         WHERE run_id = ? AND status IN ('dispatching','running') AND cancel_requested = 0",
    )
    .bind(&error_text)
    .bind(reason)
    .bind(used_ms)
    .bind(&now)
    .bind(reason)
    .bind(&now)
    .bind(&run.run_id)
    .execute(&state.inner.pool)
    .await?;
    if updated.rows_affected() == 0 {
        return Ok(());
    }
    state.inner.model_proxy.revoke_run(&run.run_id);
    let _ = approvals::expire_for_run(&state.inner.pool, &run.run_id, "run_failed").await;
    let _ = handoff::cancel_pending_for_run(&state.inner.pool, &run.run_id, reason).await;
    let _ = approvals::record_audit(
        &state.inner.pool,
        "run",
        "failed",
        "platform",
        Some(&run.session_id),
        Some(&run.run_id),
        None,
        None,
        json!({
            "reason": reason,
            "error": {"code": error.code, "message": error.message},
            "budgetSeconds": run.budget_seconds,
            "usedMs": used_ms,
            "phase": run.phase,
        }),
    )
    .await;
    record_run_event(
        &state.inner.pool,
        &run.session_id,
        &run.run_id,
        Some(&format!("watchdog:{}:failed", run.run_id)),
        "status",
        "failed",
        None,
        Some(&error.message),
        None,
        None,
        Some(&json!({"code": error.code, "message": error.message})),
    )
    .await;
    if let Ok(Some(updated_run)) = fetch_run(&state.inner.pool, &run.run_id).await {
        let text = format!("⚠️ 运行失败（{}）：{}", error.code, error.message);
        let _ = upsert_assistant_message(state, &updated_run, &text).await;
    }
    let cancel_state = state.clone();
    let cancel_run_id = run.run_id.clone();
    tokio::spawn(async move {
        let _ = notify_sidecar_cancel(&cancel_state, &cancel_run_id).await;
    });
    Ok(())
}

pub(super) async fn extend_run_handler(
    State(state): State<AppState>,
    Path(run_id): Path<String>,
    Json(body): Json<Value>,
) -> Result<Json<Value>, AppError> {
    let seconds = body
        .get("seconds")
        .or_else(|| body.get("additionalSeconds"))
        .and_then(Value::as_u64)
        .unwrap_or(0) as u32;
    if seconds == 0 || seconds > HARD_SIDE_CAP_SECONDS {
        return Err(AppError::bad_request(
            "INVALID_EXTENSION",
            "seconds 需为 1–86400 的整数",
        ));
    }
    let run = fetch_run(&state.inner.pool, &run_id)
        .await
        .map_err(|e| db_error("fetch run for extend", e))?
        .ok_or_else(|| AppError::not_found("RUN_NOT_FOUND", "运行记录不存在"))?;
    if run.is_terminal() {
        return Err(AppError::conflict("RUN_TERMINAL", "运行已结束，无法延长"));
    }
    let new_budget = run
        .budget_seconds
        .saturating_add(seconds)
        .min(HARD_SIDE_CAP_SECONDS);
    let granted = new_budget.saturating_sub(run.budget_seconds);
    if granted == 0 {
        return Err(AppError::conflict(
            "RUN_BUDGET_MAX",
            "运行预算已达到上限",
        ));
    }
    let now = iso_now();
    let updated = sqlx::query(
        "UPDATE runs SET budget_seconds = ?, budget_warned = 0, last_activity_at = ?, \
         last_activity_kind = 'extended', updated_at = ? \
         WHERE run_id = ? AND status IN ('dispatching','running')",
    )
    .bind(new_budget)
    .bind(&now)
    .bind(&now)
    .bind(&run_id)
    .execute(&state.inner.pool)
    .await
    .map_err(|e| db_error("extend run budget", e))?;
    if updated.rows_affected() == 0 {
        return Err(AppError::conflict("RUN_TERMINAL", "运行已结束，无法延长"));
    }
    let _ = approvals::record_audit(
        &state.inner.pool,
        "run",
        "budget_extended",
        "user",
        Some(&run.session_id),
        Some(&run_id),
        None,
        None,
        json!({"additionalSeconds": granted, "budgetSeconds": new_budget}),
    )
    .await;
    let updated = fetch_run(&state.inner.pool, &run_id)
        .await
        .map_err(|e| db_error("refetch extended run", e))?
        .ok_or_else(|| AppError::not_found("RUN_NOT_FOUND", "运行记录不存在"))?;
    Ok(Json(json!({"run": run_view(&updated)})))
}
