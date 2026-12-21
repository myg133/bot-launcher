//! Startup recovery and routine preauthorization helpers.

use super::*;

pub async fn startup(state: AppState) {
    let _ = background_recover(&state).await;
    if let Ok(plan_ids) =
        sqlx::query_scalar::<_, String>("SELECT id FROM group_plans WHERE status = 'running'")
            .fetch_all(&state.inner.pool)
            .await
    {
        for plan_id in plan_ids {
            ensure_group_plan_monitor(state.clone(), plan_id).await;
        }
    }
    if let Ok(rows) = sqlx::query(
        "SELECT id, run_id FROM tasks \
         WHERE status IN ('running','dispatched') AND run_id IS NOT NULL AND run_id != ''",
    )
    .fetch_all(&state.inner.pool)
    .await
    {
        for row in rows {
            let task_id: String = row.try_get("id").unwrap_or_default();
            let run_id: String = row.try_get("run_id").unwrap_or_default();
            if !task_id.is_empty() && !run_id.is_empty() {
                ensure_task_monitor(state.clone(), task_id, run_id).await;
            }
        }
    }
    let state_clone = state.clone();
    tokio::spawn(async move {
        loop {
            tokio::time::sleep(Duration::from_secs(2)).await;
            if state_clone
                .inner
                .shutdown
                .load(std::sync::atomic::Ordering::Relaxed)
            {
                return;
            }
            let now = crate::iso_now();
            let due: Vec<String> = sqlx::query_scalar(
                "SELECT id FROM auto_checks WHERE enabled = 1 AND next_run_at IS NOT NULL AND next_run_at <= ?",
            )
            .bind(&now)
            .fetch_all(&state_clone.inner.pool)
            .await
            .unwrap_or_default();
            for id in due {
                let _ = run_auto_check_once(&state_clone, &id).await;
            }
        }
    });
}

pub(super) async fn background_recover(state: &AppState) -> Result<(), AppError> {
    if !state.inner.cfg.background.recover_on_start {
        return Ok(());
    }
    let limit = state.inner.cfg.background.max_recover.clamp(1, 100) as i64;
    let rows = sqlx::query(
        "SELECT * FROM background_tasks WHERE status = 'lost' AND recovered_from IS NULL \
         ORDER BY created_at ASC LIMIT ?",
    )
    .bind(limit)
    .fetch_all(&state.inner.pool)
    .await
    .map_err(|e| db_error("list lost background tasks", e))?;
    for row in rows {
        let old_id: String = row.try_get("id").unwrap_or_default();
        let session_id: String = row.try_get("session_id").unwrap_or_default();
        let bot_id: Option<String> = row.try_get("bot_id").ok().flatten();
        let command: String = row.try_get("command").unwrap_or_default();
        let pty: i64 = row.try_get("pty").unwrap_or(0);
        let workdir: Option<String> = row.try_get("workdir").ok().flatten();
        let workdir_path = workdir
            .filter(|p| !p.trim().is_empty())
            .map(PathBuf::from)
            .unwrap_or_else(|| state.inner.cfg.data_dir.join("workspaces").join(&session_id));
        let sandbox = state.inner.settings.read().await.sandbox.clone();
        if let Ok(value) = state
            .inner
            .background
            .spawn_task(
                &state.inner.pool,
                &state.inner.cfg.data_dir,
                &workdir_path,
                &session_id,
                bot_id.as_deref(),
                &command,
                &sandbox,
                pty != 0,
            )
            .await
        {
            if let Some(new_id) = value.get("taskId").and_then(Value::as_str) {
                let _ = sqlx::query("UPDATE background_tasks SET recovered_from = ? WHERE id = ?")
                    .bind(&old_id)
                    .bind(new_id)
                    .execute(&state.inner.pool)
                    .await;
            }
        }
    }
    Ok(())
}

pub async fn routine_preauth_for_session(
    pool: &SqlitePool,
    session_id: &str,
    tool_name: &str,
) -> bool {
    let rows = sqlx::query(
        "SELECT preauth_tools FROM routines WHERE session_id = ? AND enabled = 1",
    )
    .bind(session_id)
    .fetch_all(pool)
    .await
    .unwrap_or_default();
    for row in rows {
        let text: String = row.try_get("preauth_tools").unwrap_or_default();
        let tools: Vec<String> = serde_json::from_str(&text).unwrap_or_default();
        if tools.iter().any(|tool| tool == tool_name || tool == "*") {
            return true;
        }
    }
    false
}
