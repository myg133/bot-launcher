//! Background monitor registries and task/bot-reply monitor loops.

use super::*;

pub(super) static GROUP_PLAN_MONITORS: OnceLock<tokio::sync::Mutex<HashSet<String>>> = OnceLock::new();
pub(super) static TASK_MONITORS: OnceLock<tokio::sync::Mutex<HashSet<String>>> = OnceLock::new();
pub(super) static ASK_BOT_REPLY_MONITORS: OnceLock<tokio::sync::Mutex<HashSet<String>>> = OnceLock::new();

pub(super) fn ask_bot_reply_monitor_registry() -> &'static tokio::sync::Mutex<HashSet<String>> {
    ASK_BOT_REPLY_MONITORS.get_or_init(|| tokio::sync::Mutex::new(HashSet::new()))
}

pub(super) async fn monitor_ask_bot_reply(
    state: AppState,
    message_id: String,
    from_bot: String,
    to_bot: String,
    session_id: String,
    run_id: String,
    parent_session_id: Option<String>,
    parent_run_id: Option<String>,
) {
    loop {
        if state
            .inner
            .shutdown
            .load(std::sync::atomic::Ordering::Relaxed)
        {
            return;
        }
        let row = sqlx::query("SELECT status, output_json, error_json FROM runs WHERE run_id = ?")
            .bind(&run_id)
            .fetch_optional(&state.inner.pool)
            .await;
        let Ok(Some(row)) = row else {
            tokio::time::sleep(Duration::from_millis(150)).await;
            continue;
        };
        let status: String = row.try_get("status").unwrap_or_else(|_| "running".into());
        if !matches!(
            status.as_str(),
            "completed" | "failed" | "cancelled" | "suspended"
        ) {
            tokio::time::sleep(Duration::from_millis(150)).await;
            continue;
        }
        let body = match status.as_str() {
            "completed" => {
                let output: Option<String> = row.try_get("output_json").ok().flatten();
                output
                    .as_deref()
                    .and_then(|raw| serde_json::from_str::<Value>(raw).ok())
                    .map(|value| crate::output_to_text(&value))
                    .filter(|text| !text.trim().is_empty())
                    .unwrap_or_else(|| "（完成）".into())
            }
            "cancelled" => "（已取消）".into(),
            "suspended" => "（已暂停）".into(),
            _ => {
                let error: Option<String> = row.try_get("error_json").ok().flatten();
                if let Some(error) = error
                    .as_deref()
                    .and_then(|raw| serde_json::from_str::<Value>(raw).ok())
                {
                    let code = error
                        .get("code")
                        .and_then(Value::as_str)
                        .unwrap_or("RUN_FAILED");
                    let message = error
                        .get("message")
                        .and_then(Value::as_str)
                        .unwrap_or("目标 Bot 运行失败");
                    format!("⚠️ 运行失败（{code}）：{message}")
                } else {
                    "⚠️ 目标 Bot 运行失败".into()
                }
            }
        };
        let reply_id = format!("{message_id}_reply");
        let now = crate::iso_now();
        let _ = sqlx::query(
            "INSERT OR IGNORE INTO bot_messages \
             (id, from_bot, to_bot, session_id, body, status, created_at) \
             VALUES(?,?,?,?,?,?,?)",
        )
        .bind(&reply_id)
        .bind(&to_bot)
        .bind(&from_bot)
        .bind(&session_id)
        .bind(&body)
        .bind("delivered")
        .bind(&now)
        .execute(&state.inner.pool)
        .await;
        let bot_name: Option<String> = sqlx::query_scalar("SELECT name FROM bots WHERE id = ?")
            .bind(&to_bot)
            .fetch_optional(&state.inner.pool)
            .await
            .ok()
            .flatten();
        let label = format!(
            "来自 Bot「{}」的回复",
            bot_name.as_deref().unwrap_or(to_bot.as_str())
        );
        if let Err(error) = notify_parent_session(
            &state,
            parent_session_id.as_deref(),
            &label,
            &body,
        )
        .await
        {
            eprintln!("父 Bot 通知/唤醒失败: {error}");
        }
        let _ = parent_run_id;
        return;
    }
}

pub(super) async fn ensure_ask_bot_reply_monitor(
    state: AppState,
    message_id: String,
    from_bot: String,
    to_bot: String,
    session_id: String,
    run_id: String,
    parent_session_id: Option<String>,
    parent_run_id: Option<String>,
) {
    {
        let mut active = ask_bot_reply_monitor_registry().lock().await;
        if !active.insert(message_id.clone()) {
            return;
        }
    }
    tokio::spawn(async move {
        monitor_ask_bot_reply(
            state,
            message_id.clone(),
            from_bot,
            to_bot,
            session_id,
            run_id,
            parent_session_id,
            parent_run_id,
        )
        .await;
        ask_bot_reply_monitor_registry().lock().await.remove(&message_id);
    });
}

pub(super) fn group_plan_monitor_registry() -> &'static tokio::sync::Mutex<HashSet<String>> {
    GROUP_PLAN_MONITORS.get_or_init(|| tokio::sync::Mutex::new(HashSet::new()))
}

pub(super) fn task_monitor_registry() -> &'static tokio::sync::Mutex<HashSet<String>> {
    TASK_MONITORS.get_or_init(|| tokio::sync::Mutex::new(HashSet::new()))
}

pub(super) async fn ensure_group_plan_monitor(state: AppState, plan_id: String) {
    {
        let mut active = group_plan_monitor_registry().lock().await;
        if !active.insert(plan_id.clone()) {
            return;
        }
    }
    tokio::spawn(async move {
        loop {
            monitor_group_plan(state.clone(), plan_id.clone()).await;
            let mut active = group_plan_monitor_registry().lock().await;
            if state
                .inner
                .shutdown
                .load(std::sync::atomic::Ordering::Relaxed)
            {
                active.remove(&plan_id);
                break;
            }
            let status: Option<String> =
                sqlx::query_scalar("SELECT status FROM group_plans WHERE id = ?")
                    .bind(&plan_id)
                    .fetch_optional(&state.inner.pool)
                    .await
                    .ok()
                    .flatten();
            if matches!(status.as_deref(), Some("running") | Some("paused")) {
                drop(active);
                tokio::time::sleep(Duration::from_millis(150)).await;
                continue;
            }
            active.remove(&plan_id);
            break;
        }
    });
}

pub(super) async fn ensure_task_monitor(state: AppState, task_id: String, run_id: String) {
    let key = format!("{task_id}|{run_id}");
    {
        let mut active = task_monitor_registry().lock().await;
        if !active.insert(key.clone()) {
            return;
        }
    }
    tokio::spawn(async move {
        monitor_task(state, task_id, run_id).await;
        task_monitor_registry().lock().await.remove(&key);
    });
}

pub(super) async fn monitor_task(state: AppState, task_id: String, run_id: String) {
    loop {
        if state.inner.shutdown.load(std::sync::atomic::Ordering::Relaxed) {
            return;
        }
        let row = sqlx::query(
            "SELECT status, output_json, error_json FROM runs WHERE run_id = ?",
        )
        .bind(&run_id)
        .fetch_optional(&state.inner.pool)
        .await;
        let Ok(Some(row)) = row else {
            tokio::time::sleep(Duration::from_millis(120)).await;
            continue;
        };
        let status: String = row.try_get("status").unwrap_or_else(|_| "running".into());
        if matches!(status.as_str(), "completed" | "failed" | "cancelled" | "suspended") {
            let output: Option<String> = row.try_get("output_json").ok().flatten();
            let error: Option<String> = row.try_get("error_json").ok().flatten();
            let task_status = match status.as_str() {
                "completed" => "completed",
                "cancelled" => "cancelled",
                _ => "failed",
            };
            let now = crate::iso_now();
            let updated = sqlx::query(
                "UPDATE tasks SET status = ?, result = ?, error = ?, updated_at = ? WHERE id = ?",
            )
            .bind(task_status)
            .bind(&output)
            .bind(&error)
            .bind(&now)
            .bind(&task_id)
            .execute(&state.inner.pool)
            .await;
            if matches!(updated, Ok(result) if result.rows_affected() > 0) {
                let task_row = sqlx::query(
                    "SELECT title, parent_session_id FROM tasks WHERE id = ?",
                )
                .bind(&task_id)
                .fetch_optional(&state.inner.pool)
                .await
                .ok()
                .flatten();
                if let Some(row) = task_row {
                    let title: String = row.try_get("title").unwrap_or_default();
                    let parent_session_id: Option<String> = row
                        .try_get("parent_session_id")
                        .ok()
                        .flatten()
                        .filter(|value: &String| !value.trim().is_empty());
                    if parent_session_id.is_some() {
                        let status_label = match task_status {
                            "completed" => "已完成",
                            "cancelled" => "已取消",
                            _ => "失败",
                        };
                        let result_text = collaboration_output_text(&output, &error);
                        let label = format!("子任务「{title}」{status_label}");
                        if let Err(error) = notify_parent_session(
                            &state,
                            parent_session_id.as_deref(),
                            &label,
                            &result_text,
                        )
                        .await
                        {
                            eprintln!("子任务结果回传父会话失败: {error}");
                        }
                    }
                }
            }
            return;
        }
        tokio::time::sleep(Duration::from_millis(120)).await;
    }
}
