use crate::helpers::iso_now;
use chrono::Utc;
use sqlx::sqlite::SqlitePool;
use sqlx::Row;

pub(crate) async fn touch(pool: &SqlitePool, run_id: &str, kind: &str, phase: &str) {
    let now = iso_now();
    let _ = sqlx::query(
        "UPDATE runs SET last_activity_at = ?, last_activity_kind = ?, phase = ?, \
         updated_at = ? WHERE run_id = ? AND status IN ('dispatching','running')",
    )
    .bind(&now)
    .bind(kind)
    .bind(phase)
    .bind(&now)
    .bind(run_id)
    .execute(pool)
    .await;
}

pub(crate) struct ToolActivityGuard {
    pool: SqlitePool,
    run_id: String,
}

impl Drop for ToolActivityGuard {
    fn drop(&mut self) {
        let Ok(handle) = tokio::runtime::Handle::try_current() else {
            return;
        };
        let pool = self.pool.clone();
        let run_id = self.run_id.clone();
        handle.spawn(async move {
            end_tool(&pool, &run_id).await;
        });
    }
}

pub(crate) async fn begin_tool(pool: &SqlitePool, run_id: &str, tool_name: &str) -> ToolActivityGuard {
    let now = iso_now();
    let kind = format!("tool:{}", tool_name.chars().take(48).collect::<String>());
    let _ = sqlx::query(
        "UPDATE runs SET active_tool_count = active_tool_count + 1, phase = 'tool', \
         last_activity_at = ?, last_activity_kind = ?, \
         budget_started_at = COALESCE(budget_started_at, ?), updated_at = ? \
         WHERE run_id = ? AND status IN ('dispatching','running')",
    )
    .bind(&now)
    .bind(&kind)
    .bind(&now)
    .bind(&now)
    .bind(run_id)
    .execute(pool)
    .await;
    ToolActivityGuard {
        pool: pool.clone(),
        run_id: run_id.to_string(),
    }
}

async fn end_tool(pool: &SqlitePool, run_id: &str) {
    let now = iso_now();
    let _ = sqlx::query(
        "UPDATE runs SET active_tool_count = CASE WHEN active_tool_count > 0 \
           THEN active_tool_count - 1 ELSE 0 END, \
         phase = CASE WHEN active_model_count > 0 THEN 'model' ELSE 'running' END, \
         last_activity_at = ?, last_activity_kind = 'tool_result', updated_at = ? \
         WHERE run_id = ? AND status IN ('dispatching','running')",
    )
    .bind(&now)
    .bind(&now)
    .bind(run_id)
    .execute(pool)
    .await;
}

pub(crate) struct ModelActivityGuard {
    pool: SqlitePool,
    run_id: String,
}

impl Drop for ModelActivityGuard {
    fn drop(&mut self) {
        let Ok(handle) = tokio::runtime::Handle::try_current() else {
            return;
        };
        let pool = self.pool.clone();
        let run_id = self.run_id.clone();
        handle.spawn(async move {
            end_model(&pool, &run_id).await;
        });
    }
}

pub(crate) async fn begin_model(pool: &SqlitePool, run_id: &str) -> ModelActivityGuard {
    let now = iso_now();
    let _ = sqlx::query(
        "UPDATE runs SET active_model_count = active_model_count + 1, phase = 'model', \
         last_activity_at = ?, last_activity_kind = 'model_request', \
         budget_started_at = COALESCE(budget_started_at, ?), updated_at = ? \
         WHERE run_id = ? AND status IN ('dispatching','running')",
    )
    .bind(&now)
    .bind(&now)
    .bind(&now)
    .bind(run_id)
    .execute(pool)
    .await;
    ModelActivityGuard {
        pool: pool.clone(),
        run_id: run_id.to_string(),
    }
}

pub(crate) async fn touch_model(pool: &SqlitePool, run_id: &str, kind: &str) {
    let now = iso_now();
    let _ = sqlx::query(
        "UPDATE runs SET last_activity_at = ?, last_activity_kind = ?, phase = 'model', \
         budget_started_at = COALESCE(budget_started_at, ?), updated_at = ? \
         WHERE run_id = ? AND status IN ('dispatching','running')",
    )
    .bind(&now)
    .bind(kind)
    .bind(&now)
    .bind(&now)
    .bind(run_id)
    .execute(pool)
    .await;
}

async fn end_model(pool: &SqlitePool, run_id: &str) {
    let now = iso_now();
    let _ = sqlx::query(
        "UPDATE runs SET active_model_count = CASE WHEN active_model_count > 0 \
           THEN active_model_count - 1 ELSE 0 END, \
         phase = CASE WHEN active_tool_count > 0 THEN 'tool' ELSE 'running' END, \
         last_activity_at = ?, last_activity_kind = 'model_end', updated_at = ? \
         WHERE run_id = ? AND status IN ('dispatching','running')",
    )
    .bind(&now)
    .bind(&now)
    .bind(run_id)
    .execute(pool)
    .await;
}

pub(crate) async fn pause_budget_for_wait(
    pool: &SqlitePool,
    run_id: &str,
    phase: &str,
) -> Result<(), sqlx::Error> {
    let now = Utc::now();
    let now_text = crate::helpers::iso_seconds(now);
    let row = sqlx::query(
        "SELECT budget_active_ms, budget_started_at, phase FROM runs \
         WHERE run_id = ? AND status IN ('dispatching','running')",
    )
    .bind(run_id)
    .fetch_optional(pool)
    .await?;
    let Some(row) = row else {
        return Ok(());
    };
    let active_ms: i64 = row.try_get("budget_active_ms").unwrap_or(0);
    let started_at: Option<String> = row.try_get("budget_started_at").ok().flatten();
    let current_phase: String = row.try_get("phase").unwrap_or_default();
    let elapsed = started_at
        .as_deref()
        .and_then(crate::parse_iso_time)
        .map(|started| now.signed_duration_since(started).num_milliseconds().max(0))
        .unwrap_or(0);
    let total = active_ms.saturating_add(elapsed);
    if started_at.is_none() && current_phase == phase {
        return Ok(());
    }
    sqlx::query(
        "UPDATE runs SET budget_active_ms = ?, budget_started_at = NULL, phase = ?, \
         last_activity_at = ?, last_activity_kind = ?, updated_at = ? \
         WHERE run_id = ? AND status IN ('dispatching','running')",
    )
    .bind(total)
    .bind(phase)
    .bind(&now_text)
    .bind(phase)
    .bind(&now_text)
    .bind(run_id)
    .execute(pool)
    .await?;
    Ok(())
}

pub(crate) async fn resume_budget_for_activity(
    pool: &SqlitePool,
    run_id: &str,
    phase: &str,
) -> Result<(), sqlx::Error> {
    let now_text = iso_now();
    sqlx::query(
        "UPDATE runs SET budget_started_at = ?, phase = ?, last_activity_at = ?, \
         last_activity_kind = 'resumed', updated_at = ? \
         WHERE run_id = ? AND status IN ('dispatching','running')",
    )
    .bind(&now_text)
    .bind(phase)
    .bind(&now_text)
    .bind(&now_text)
    .bind(run_id)
    .execute(pool)
    .await?;
    Ok(())
}
