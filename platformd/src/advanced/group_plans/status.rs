//! Group plan status transitions and run/pause/resume/cancel/retry handlers.

use super::*;

pub(crate) async fn set_group_plan_status(
    state: &AppState,
    id: &str,
    status: &str,
) -> Result<Value, AppError> {
    let now = crate::iso_now();
    let result = sqlx::query("UPDATE group_plans SET status = ?, updated_at = ? WHERE id = ?")
        .bind(status)
        .bind(&now)
        .bind(id)
        .execute(&state.inner.pool)
        .await
        .map_err(|e| db_error("update group plan status", e))?;
    if result.rows_affected() == 0 {
        return Err(AppError::not_found("GROUP_PLAN_NOT_FOUND", "协作计划不存在"));
    }
    get_group_plan_view(&state.inner.pool, id)
        .await
        .map_err(|e| db_error("get group plan", e))?
        .ok_or_else(|| AppError::internal())
}

pub(crate) fn group_plan_deadline_after(timeout_seconds: i64) -> Option<String> {
    if timeout_seconds > 0 {
        Some(crate::iso_seconds(
            chrono::Utc::now() + chrono::Duration::seconds(timeout_seconds),
        ))
    } else {
        None
    }
}

pub(crate) async fn run_group_plan_handler(
    State(state): State<AppState>,
    Path(id): Path<String>,
) -> Result<Json<Value>, AppError> {
    let row = sqlx::query(
        "SELECT timeout_seconds, deadline_at FROM group_plans WHERE id = ?",
    )
    .bind(&id)
    .fetch_optional(&state.inner.pool)
    .await
    .map_err(|e| db_error("load group plan for run", e))?
    .ok_or_else(|| AppError::not_found("GROUP_PLAN_NOT_FOUND", "协作计划不存在"))?;
    let timeout_seconds: i64 = row.try_get("timeout_seconds").unwrap_or(0);
    let existing_deadline: Option<String> =
        row.try_get("deadline_at").ok().flatten();
    let deadline_at = if timeout_seconds > 0 {
        existing_deadline.or_else(|| group_plan_deadline_after(timeout_seconds))
    } else {
        None
    };
    let now = crate::iso_now();
    sqlx::query(
        "UPDATE group_plans SET status = 'running', deadline_at = ?, error = NULL, \
         updated_at = ? WHERE id = ?",
    )
    .bind(&deadline_at)
    .bind(&now)
    .bind(&id)
    .execute(&state.inner.pool)
    .await
    .map_err(|e| db_error("run group plan", e))?;
    ensure_group_plan_monitor(state.clone(), id.clone()).await;
    let plan = get_group_plan_view(&state.inner.pool, &id)
        .await
        .map_err(|e| db_error("get group plan", e))?
        .ok_or_else(|| AppError::not_found("GROUP_PLAN_NOT_FOUND", "协作计划不存在"))?;
    Ok(Json(json!({"ok": true, "plan": plan})))
}

pub(crate) async fn pause_group_plan_handler(
    State(state): State<AppState>,
    Path(id): Path<String>,
) -> Result<Json<Value>, AppError> {
    let plan = set_group_plan_status(&state, &id, "paused").await?;
    Ok(Json(json!({"ok": true, "plan": plan})))
}

pub(crate) async fn resume_group_plan_handler(
    State(state): State<AppState>,
    Path(id): Path<String>,
) -> Result<Json<Value>, AppError> {
    let row = sqlx::query(
        "SELECT timeout_seconds, deadline_at FROM group_plans WHERE id = ?",
    )
    .bind(&id)
    .fetch_optional(&state.inner.pool)
    .await
    .map_err(|e| db_error("load group plan for resume", e))?
    .ok_or_else(|| AppError::not_found("GROUP_PLAN_NOT_FOUND", "协作计划不存在"))?;
    let timeout_seconds: i64 = row.try_get("timeout_seconds").unwrap_or(0);
    let existing_deadline: Option<String> =
        row.try_get("deadline_at").ok().flatten();
    let deadline_at = if timeout_seconds > 0 {
        existing_deadline.or_else(|| group_plan_deadline_after(timeout_seconds))
    } else {
        None
    };
    let now = crate::iso_now();
    sqlx::query(
        "UPDATE group_plans SET status = 'running', deadline_at = ?, error = NULL, \
         updated_at = ? WHERE id = ?",
    )
    .bind(&deadline_at)
    .bind(&now)
    .bind(&id)
    .execute(&state.inner.pool)
    .await
    .map_err(|e| db_error("resume group plan", e))?;
    ensure_group_plan_monitor(state.clone(), id.clone()).await;
    let plan = get_group_plan_view(&state.inner.pool, &id)
        .await
        .map_err(|e| db_error("get group plan", e))?
        .ok_or_else(|| AppError::not_found("GROUP_PLAN_NOT_FOUND", "协作计划不存在"))?;
    Ok(Json(json!({"ok": true, "plan": plan})))
}

pub(crate) async fn cancel_group_plan_handler(
    State(state): State<AppState>,
    Path(id): Path<String>,
) -> Result<Json<Value>, AppError> {
    let Some(row) = sqlx::query("SELECT status FROM group_plans WHERE id = ?")
        .bind(&id)
        .fetch_optional(&state.inner.pool)
        .await
        .map_err(|e| db_error("load group plan for cancel", e))?
    else {
        return Err(AppError::not_found("GROUP_PLAN_NOT_FOUND", "协作计划不存在"));
    };
    let status: String = row.try_get("status").unwrap_or_default();
    if matches!(status.as_str(), "completed" | "failed") {
        return Err(AppError::conflict(
            "GROUP_PLAN_TERMINAL",
            format!("协作计划已处于终态（{status}），无法取消"),
        ));
    }
    if status != "cancelled" {
        let now = crate::iso_now();
        let tasks = sqlx::query("SELECT id, run_id, status FROM group_tasks WHERE plan_id = ?")
            .bind(&id)
            .fetch_all(&state.inner.pool)
            .await
            .map_err(|e| db_error("list group tasks for cancel", e))?;
        for task in tasks {
            let task_status: String = task.try_get("status").unwrap_or_default();
            if task_status == "completed" {
                continue;
            }
            if let Some(run_id) = task.try_get::<Option<String>, _>("run_id").ok().flatten() {
                if !run_id.trim().is_empty() {
                    let _ = crate::cancel_run_internal(&state, &run_id).await;
                }
            }
            let task_id: String = task.try_get("id").unwrap_or_default();
            let _ = sqlx::query(
                "UPDATE group_tasks SET status = 'cancelled', error = NULL, updated_at = ? \
                 WHERE id = ? AND status != 'completed'",
            )
            .bind(&now)
            .bind(&task_id)
            .execute(&state.inner.pool)
            .await;
        }
        sqlx::query(
            "UPDATE group_plans SET status = 'cancelled', error = NULL, updated_at = ? \
             WHERE id = ?",
        )
        .bind(&now)
        .bind(&id)
        .execute(&state.inner.pool)
        .await
        .map_err(|e| db_error("cancel group plan", e))?;
        let _ = crate::approvals::record_audit(
            &state.inner.pool,
            "group_plan",
            "cancelled",
            "platform",
            None,
            None,
            None,
            None,
            json!({"planId": id}),
        )
        .await;
    }
    let plan = get_group_plan_view(&state.inner.pool, &id)
        .await
        .map_err(|e| db_error("get group plan", e))?
        .ok_or_else(|| AppError::not_found("GROUP_PLAN_NOT_FOUND", "协作计划不存在"))?;
    Ok(Json(json!({"ok": true, "plan": plan})))
}

pub(crate) async fn retry_group_plan_handler(
    State(state): State<AppState>,
    Path(id): Path<String>,
) -> Result<Json<Value>, AppError> {
    let Some(row) = sqlx::query(
        "SELECT status, timeout_seconds FROM group_plans WHERE id = ?",
    )
    .bind(&id)
    .fetch_optional(&state.inner.pool)
    .await
    .map_err(|e| db_error("load group plan for retry", e))?
    else {
        return Err(AppError::not_found("GROUP_PLAN_NOT_FOUND", "协作计划不存在"));
    };
    let status: String = row.try_get("status").unwrap_or_default();
    let timeout_seconds: i64 = row.try_get("timeout_seconds").unwrap_or(0);
    if !matches!(status.as_str(), "failed" | "cancelled") {
        return Err(AppError::conflict(
            "GROUP_PLAN_NOT_RETRYABLE",
            format!("仅 failed/cancelled 协作计划可重试（当前 {status}）"),
        ));
    }
    let now = crate::iso_now();
    let deadline_at = group_plan_deadline_after(timeout_seconds);
    let reset = sqlx::query(
        "UPDATE group_tasks SET status = 'pending', result = NULL, error = NULL, \
         session_id = NULL, run_id = NULL, updated_at = ? \
         WHERE plan_id = ? AND status IN ('failed','cancelled')",
    )
    .bind(&now)
    .bind(&id)
    .execute(&state.inner.pool)
    .await
    .map_err(|e| db_error("reset group tasks for retry", e))?;
    if reset.rows_affected() == 0 {
        return Err(AppError::conflict(
            "GROUP_PLAN_NOT_RETRYABLE",
            "协作计划没有可重试的失败/取消任务",
        ));
    }
    sqlx::query(
        "UPDATE group_plans SET status = 'running', error = NULL, deadline_at = ?, \
         updated_at = ? WHERE id = ?",
    )
    .bind(&deadline_at)
    .bind(&now)
    .bind(&id)
    .execute(&state.inner.pool)
    .await
    .map_err(|e| db_error("restart group plan for retry", e))?;
    let _ = crate::approvals::record_audit(
        &state.inner.pool,
        "group_plan",
        "retried",
        "platform",
        None,
        None,
        None,
        None,
        json!({"planId": id, "resetTasks": reset.rows_affected()}),
    )
    .await;
    let plan = get_group_plan_view(&state.inner.pool, &id)
        .await
        .map_err(|e| db_error("get group plan", e))?
        .ok_or_else(|| AppError::not_found("GROUP_PLAN_NOT_FOUND", "协作计划不存在"))?;
    ensure_group_plan_monitor(state.clone(), id.clone()).await;
    Ok(Json(json!({"ok": true, "plan": plan})))
}
