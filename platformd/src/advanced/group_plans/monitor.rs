//! Group plan monitor state, dependency propagation, timeout, and completion loop.

use super::*;

#[derive(Clone)]
pub(crate) struct GroupTaskMonitorState {
    id: String,
    title: String,
    instruction: String,
    status: String,
    depends_on: Vec<String>,
    assignee_bot_id: Option<String>,
    group_id: String,
    session_id: Option<String>,
    run_id: Option<String>,
    result: Option<String>,
    error: Option<String>,
}

pub(crate) fn group_task_monitor_state(row: &sqlx::sqlite::SqliteRow) -> GroupTaskMonitorState {
    let depends_on: Vec<String> = row
        .try_get::<String, _>("depends_on")
        .ok()
        .and_then(|text| serde_json::from_str::<Vec<String>>(&text).ok())
        .unwrap_or_default();
    GroupTaskMonitorState {
        id: row.try_get("id").unwrap_or_default(),
        title: row.try_get("title").unwrap_or_default(),
        instruction: row.try_get("instruction").unwrap_or_default(),
        status: row.try_get("status").unwrap_or_default(),
        depends_on,
        assignee_bot_id: row.try_get("assignee_bot_id").ok().flatten(),
        group_id: row.try_get("group_id").unwrap_or_default(),
        session_id: row.try_get("session_id").ok().flatten(),
        run_id: row.try_get("run_id").ok().flatten(),
        result: row.try_get("result").ok().flatten(),
        error: row.try_get("error").ok().flatten(),
    }
}

pub(crate) fn orchestration_truncate(text: &str, max_chars: usize) -> String {
    if text.chars().count() <= max_chars {
        text.to_string()
    } else {
        let mut out: String = text.chars().take(max_chars).collect();
        out.push('…');
        out
    }
}

pub(crate) fn group_dependency_context(
    deps: &[String],
    tasks: &[GroupTaskMonitorState],
) -> String {
    let mut blocks: Vec<String> = Vec::new();
    let mut remaining = 8000usize;
    for dep_id in deps {
        let Some(task) = tasks.iter().find(|task| &task.id == dep_id) else {
            continue;
        };
        if task.status != "completed" {
            continue;
        }
        let mut body = task.result.clone().unwrap_or_default();
        if let Ok(value) = serde_json::from_str::<Value>(&body) {
            body = crate::output_to_text(&value);
        }
        let body = body.trim();
        let rendered = if body.is_empty() {
            "（无输出）".to_string()
        } else {
            orchestration_truncate(body, 2400)
        };
        let block = format!("### 上游任务「{}」\n{}", task.title, rendered);
        let chars = block.chars().count();
        if chars > remaining {
            if remaining > 80 {
                blocks.push(orchestration_truncate(&block, remaining.saturating_sub(1)));
            }
            break;
        }
        remaining -= chars;
        blocks.push(block);
    }
    if blocks.is_empty() {
        String::new()
    } else {
        format!("## 上游任务结果（供参考）\n{}", blocks.join("\n\n"))
    }
}

pub(crate) async fn fail_group_task(
    state: &AppState,
    task: &mut GroupTaskMonitorState,
    error: String,
) {
    let now = crate::iso_now();
    let _ = sqlx::query(
        "UPDATE group_tasks SET status = 'failed', error = ?, updated_at = ? \
         WHERE id = ? AND status IN ('pending','running','dispatched')",
    )
    .bind(&error)
    .bind(&now)
    .bind(&task.id)
    .execute(&state.inner.pool)
    .await;
    task.status = "failed".into();
    task.error = Some(error);
}

pub(crate) async fn expire_group_plan_timeout(
    state: &AppState,
    plan_id: &str,
    plan_title: &str,
    plan_session_id: Option<&str>,
    timeout_seconds: i64,
    deadline_at: Option<&str>,
    tasks: &mut [GroupTaskMonitorState],
) {
    let now = crate::iso_now();
    let message = format!(
        "PLAN_TIMEOUT: 群计划超过显式超时限制（timeoutSeconds={timeout_seconds}）"
    );
    for task in tasks.iter_mut() {
        if !matches!(task.status.as_str(), "pending" | "dispatched" | "running") {
            continue;
        }
        if let Some(run_id) = task.run_id.clone() {
            if !run_id.trim().is_empty() {
                let _ = crate::cancel_run_internal(state, &run_id).await;
            }
        }
        let _ = sqlx::query(
            "UPDATE group_tasks SET status = 'failed', error = ?, updated_at = ? \
             WHERE id = ? AND status IN ('pending','dispatched','running')",
        )
        .bind(&message)
        .bind(&now)
        .bind(&task.id)
        .execute(&state.inner.pool)
        .await;
        task.status = "failed".into();
        task.error = Some(message.clone());
    }
    let updated = sqlx::query(
        "UPDATE group_plans SET status = 'failed', error = ?, updated_at = ? \
         WHERE id = ? AND status IN ('running','paused')",
    )
    .bind(&message)
    .bind(&now)
    .bind(plan_id)
    .execute(&state.inner.pool)
    .await;
    if !matches!(updated, Ok(result) if result.rows_affected() > 0) {
        return;
    }
    let _ = crate::approvals::record_audit(
        &state.inner.pool,
        "group_plan",
        "timeout",
        "platform",
        plan_session_id,
        None,
        None,
        None,
        json!({
            "planId": plan_id,
            "timeoutSeconds": timeout_seconds,
            "deadlineAt": deadline_at,
            "error": message,
        }),
    )
    .await;
    let summary = format!(
        "{message}\n{}",
        group_plan_result_summary(tasks, "failed")
    );
    let label = format!("群计划「{plan_title}」已超时");
    if let Err(error) =
        notify_parent_session(state, plan_session_id, &label, &summary).await
    {
        eprintln!("群计划超时通知失败: {error}");
    }
}

pub(crate) async fn monitor_group_plan(state: AppState, plan_id: String) {
    loop {
        if state
            .inner
            .shutdown
            .load(std::sync::atomic::Ordering::Relaxed)
        {
            return;
        }
        let plan_row = match sqlx::query(
            "SELECT status, session_id, title, max_concurrent, timeout_seconds, deadline_at \
             FROM group_plans WHERE id = ?",
        )
        .bind(&plan_id)
        .fetch_optional(&state.inner.pool)
        .await
        {
            Ok(Some(row)) => row,
            _ => return,
        };
        let status: String = plan_row.try_get("status").unwrap_or_default();
        if matches!(status.as_str(), "completed" | "failed" | "cancelled" | "draft") {
            return;
        }
        let plan_title: String = plan_row.try_get("title").unwrap_or_default();
        let max_concurrent: i64 = plan_row.try_get("max_concurrent").unwrap_or(0);
        let timeout_seconds: i64 = plan_row.try_get("timeout_seconds").unwrap_or(0);
        let deadline_at: Option<String> = plan_row.try_get("deadline_at").ok().flatten();
        let plan_session_id: Option<String> = plan_row
            .try_get::<Option<String>, _>("session_id")
            .ok()
            .flatten()
            .filter(|value| !value.trim().is_empty());
        let mut tasks: Vec<GroupTaskMonitorState> =
            match sqlx::query("SELECT * FROM group_tasks WHERE plan_id = ? ORDER BY created_at ASC, rowid ASC")
                .bind(&plan_id)
                .fetch_all(&state.inner.pool)
                .await
            {
                Ok(rows) => rows.iter().map(group_task_monitor_state).collect(),
                Err(_) => return,
            };
        let deadline_expired = deadline_at
            .as_deref()
            .and_then(crate::parse_iso_time)
            .map(|deadline| chrono::Utc::now() >= deadline)
            .unwrap_or(false);
        if timeout_seconds > 0
            && deadline_expired
            && matches!(status.as_str(), "running" | "paused")
        {
            expire_group_plan_timeout(
                &state,
                &plan_id,
                &plan_title,
                plan_session_id.as_deref(),
                timeout_seconds,
                deadline_at.as_deref(),
                &mut tasks,
            )
            .await;
            return;
        }
        if status == "paused" {
            tokio::time::sleep(Duration::from_millis(150)).await;
            continue;
        }

        // 1. Reconcile dispatched/running tasks with their runs.
        for index in 0..tasks.len() {
            if !matches!(tasks[index].status.as_str(), "dispatched" | "running") {
                continue;
            }
            let Some(run_id) = tasks[index].run_id.clone() else {
                continue;
            };
            let run_row = sqlx::query(
                "SELECT status, output_json, error_json FROM runs WHERE run_id = ?",
            )
            .bind(&run_id)
            .fetch_optional(&state.inner.pool)
            .await;
            let Ok(Some(run_row)) = run_row else {
                continue;
            };
            let run_status: String = run_row.try_get("status").unwrap_or_else(|_| "running".into());
            if !matches!(
                run_status.as_str(),
                "completed" | "failed" | "cancelled" | "suspended"
            ) {
                continue;
            }
            let output: Option<String> = run_row.try_get("output_json").ok().flatten();
            let error: Option<String> = run_row.try_get("error_json").ok().flatten();
            let task_status = match run_status.as_str() {
                "completed" => "completed",
                "cancelled" => "cancelled",
                _ => "failed",
            };
            let now = crate::iso_now();
            let _ = sqlx::query(
                "UPDATE group_tasks SET status = ?, result = ?, error = ?, updated_at = ? WHERE id = ?",
            )
            .bind(task_status)
            .bind(&output)
            .bind(&error)
            .bind(&now)
            .bind(&tasks[index].id)
            .execute(&state.inner.pool)
            .await;
            tasks[index].status = task_status.into();
            tasks[index].result = output;
            tasks[index].error = error;
        }

        // 2. Propagate missing/failed/cancelled dependencies (transitive).
        let mut propagated = true;
        while propagated {
            propagated = false;
            for index in 0..tasks.len() {
                if tasks[index].status != "pending" {
                    continue;
                }
                let task_id = tasks[index].id.clone();
                let deps = tasks[index].depends_on.clone();
                let mut failure: Option<String> = None;
                for dep in &deps {
                    if dep == &task_id {
                        failure = Some(format!("DEPENDENCY_CYCLE: 任务依赖自身 ({dep})"));
                        break;
                    }
                    match tasks.iter().find(|task| &task.id == dep) {
                        None => {
                            failure = Some(format!("DEPENDENCY_MISSING: 上游任务不存在: {dep}"));
                            break;
                        }
                        Some(dep_task)
                            if matches!(dep_task.status.as_str(), "failed" | "cancelled") =>
                        {
                            failure = Some(format!(
                                "DEPENDENCY_FAILED: 上游任务「{}」状态为 {}",
                                dep_task.title, dep_task.status
                            ));
                            break;
                        }
                        _ => {}
                    }
                }
                if let Some(error) = failure {
                    fail_group_task(&state, &mut tasks[index], error).await;
                    propagated = true;
                }
            }
        }

        // 3. Dispatch ready pending tasks; inject completed dependency outputs.
        let mut active_count = tasks
            .iter()
            .filter(|task| matches!(task.status.as_str(), "dispatched" | "running"))
            .count();
        for index in 0..tasks.len() {
            if tasks[index].status != "pending" {
                continue;
            }
            let deps = tasks[index].depends_on.clone();
            let ready = deps.iter().all(|dep| {
                tasks
                    .iter()
                    .any(|task| &task.id == dep && task.status == "completed")
            });
            if !ready {
                continue;
            }
            if max_concurrent > 0 && active_count >= max_concurrent as usize {
                break;
            }
            let task_id = tasks[index].id.clone();
            let transition = sqlx::query(
                "UPDATE group_tasks SET status = 'running', updated_at = ? \
                 WHERE id = ? AND status = 'pending'",
            )
            .bind(crate::iso_now())
            .bind(&task_id)
            .execute(&state.inner.pool)
            .await;
            match transition {
                Ok(result) if result.rows_affected() == 0 => continue,
                Ok(_) => {}
                Err(_) => continue,
            }
            tasks[index].status = "running".into();
            let title = tasks[index].title.clone();
            let base_instruction = tasks[index].instruction.clone();
            let context = group_dependency_context(&deps, &tasks);
            let instruction = if context.is_empty() {
                base_instruction
            } else {
                format!("{}\n\n{}", base_instruction.trim_end(), context)
            };
            let group_id = tasks[index].group_id.clone();
            let group_member = crate::capabilities::get_group(&state.inner.pool, &group_id)
                .await
                .ok()
                .flatten();
            let assignee = tasks[index].assignee_bot_id.clone().or_else(|| {
                group_member.as_ref().and_then(|group| {
                    group
                        .coordinator_bot_id
                        .clone()
                        .or_else(|| group.member_ids.first().cloned())
                })
            });
            match create_subtask_session(
                &state,
                assignee.as_deref(),
                plan_session_id.as_deref(),
                &format!("群任务: {title}"),
            )
            .await
            {
                Ok((session_id, _)) => {
                    match crate::start_run_for_session(&state, &session_id, &instruction).await {
                        Ok(started) => {
                            let run_id = started
                                .get("runId")
                                .and_then(Value::as_str)
                                .unwrap_or("")
                                .to_string();
                            let _ = sqlx::query(
                                "UPDATE group_tasks SET session_id = ?, run_id = ?, status = 'dispatched', updated_at = ? WHERE id = ?",
                            )
                            .bind(&session_id)
                            .bind(&run_id)
                            .bind(crate::iso_now())
                            .bind(&task_id)
                            .execute(&state.inner.pool)
                            .await;
                            tasks[index].session_id = Some(session_id);
                            tasks[index].run_id = Some(run_id);
                            tasks[index].status = "dispatched".into();
                            active_count += 1;
                        }
                        Err(error) => {
                            fail_group_task(&state, &mut tasks[index], error.message).await;
                        }
                    }
                }
                Err(error) => {
                    fail_group_task(&state, &mut tasks[index], error.message).await;
                }
            }
        }

        // 4. If nothing is active, fail blocked pending tasks (non-self cycles).
        let has_active = tasks
            .iter()
            .any(|task| matches!(task.status.as_str(), "dispatched" | "running"));
        if !has_active {
            for index in 0..tasks.len() {
                if tasks[index].status != "pending" {
                    continue;
                }
                let deps = tasks[index].depends_on.clone();
                let has_failed_dep = deps.iter().any(|dep| {
                    tasks.iter().any(|task| {
                        &task.id == dep && matches!(task.status.as_str(), "failed" | "cancelled")
                    })
                });
                if !has_failed_dep {
                    fail_group_task(
                        &state,
                        &mut tasks[index],
                        "DEPENDENCY_CYCLE: 依赖无法满足（可能为循环依赖）".into(),
                    )
                    .await;
                }
            }
        }

        // 5. Finalize once every task is terminal.
        let all_done = tasks.iter().all(|task| {
            matches!(task.status.as_str(), "completed" | "failed" | "cancelled")
        });
        if all_done {
            let final_status = if tasks.iter().all(|task| task.status == "completed") {
                "completed"
            } else {
                "failed"
            };
            let updated = sqlx::query(
                "UPDATE group_plans SET status = ?, updated_at = ? \
                 WHERE id = ? AND status = 'running'",
            )
            .bind(final_status)
            .bind(crate::iso_now())
            .bind(&plan_id)
            .execute(&state.inner.pool)
            .await;
            if matches!(updated, Ok(result) if result.rows_affected() > 0) {
                let summary = group_plan_result_summary(&tasks, final_status);
                let status_label = if final_status == "completed" {
                    "已完成"
                } else {
                    "结束（含失败任务）"
                };
                let label = format!("群计划「{plan_title}」{status_label}");
                if let Err(error) = notify_parent_session(
                    &state,
                    plan_session_id.as_deref(),
                    &label,
                    &summary,
                )
                .await
                {
                    eprintln!("群计划结果回传失败: {error}");
                }
            }
            return;
        }
        tokio::time::sleep(Duration::from_millis(150)).await;
    }
}

pub(crate) fn group_plan_result_summary(tasks: &[GroupTaskMonitorState], final_status: &str) -> String {
    let mut lines = Vec::new();
    for task in tasks {
        let result_text = task
            .result
            .as_deref()
            .map(|raw| {
                serde_json::from_str::<Value>(raw)
                    .map(|value| crate::output_to_text(&value))
                    .unwrap_or_else(|_| raw.to_string())
            })
            .unwrap_or_else(|| task.error.clone().unwrap_or_default());
        let preview = orchestration_truncate(result_text.trim(), 600);
        lines.push(format!(
            "- {} [{}]: {}",
            task.title,
            task.status,
            if preview.is_empty() { "（无输出）" } else { preview.as_str() }
        ));
    }
    format!(
        "群计划最终状态：{final_status}；共 {} 项任务\n{}",
        tasks.len(),
        lines.join("\n")
    )
}
