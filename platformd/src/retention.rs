use crate::config::RetentionConfig;
use crate::{db_error, AppError, AppState};
use axum::extract::State;
use axum::Json;
use chrono::{Duration as ChronoDuration, SecondsFormat, Utc};
use serde::Serialize;
use sqlx::sqlite::SqlitePool;
use sqlx::Row;
use std::path::Path;

#[derive(Clone, Debug, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CleanupReport {
    pub callbacks: u64,
    pub audit_log: u64,
    pub run_events: u64,
    pub background_tasks: u64,
    pub background_log_files: u64,
    pub folder_locks: u64,
    pub checkpointed: bool,
}

impl CleanupReport {
    pub fn removed(&self) -> u64 {
        self.callbacks
            + self.audit_log
            + self.run_events
            + self.background_tasks
            + self.folder_locks
    }
}

fn cutoff(days: u32) -> String {
    (Utc::now() - ChronoDuration::days(i64::from(days)))
        .to_rfc3339_opts(SecondsFormat::Millis, true)
}

async fn remove_log_inside_data_dir(data_dir: &Path, raw: &str) -> bool {
    let Ok(root) = tokio::fs::canonicalize(data_dir).await else {
        return false;
    };
    let Ok(path) = tokio::fs::canonicalize(raw).await else {
        return false;
    };
    if !path.starts_with(&root) {
        return false;
    }
    match tokio::fs::metadata(&path).await {
        Ok(meta) if meta.is_file() => tokio::fs::remove_file(&path).await.is_ok(),
        _ => false,
    }
}

pub async fn cleanup(
    pool: &SqlitePool,
    data_dir: &Path,
    config: &RetentionConfig,
) -> Result<CleanupReport, sqlx::Error> {
    let mut report = CleanupReport::default();
    if config.callbacks_days > 0 {
        report.callbacks = sqlx::query("DELETE FROM callbacks WHERE created_at < ?")
            .bind(cutoff(config.callbacks_days))
            .execute(pool)
            .await?
            .rows_affected();
    }
    if config.audit_days > 0 {
        report.audit_log = sqlx::query("DELETE FROM audit_log WHERE created_at < ?")
            .bind(cutoff(config.audit_days))
            .execute(pool)
            .await?
            .rows_affected();
    }
    if config.run_events_days > 0 {
        report.run_events = sqlx::query(
            "DELETE FROM run_events WHERE created_at < ? AND run_id IN \
             (SELECT run_id FROM runs WHERE status IN ('completed','failed','cancelled'))",
        )
        .bind(cutoff(config.run_events_days))
        .execute(pool)
        .await?
        .rows_affected();
    }
    if config.background_tasks_days > 0 {
        let cutoff = cutoff(config.background_tasks_days);
        let rows = sqlx::query(
            "SELECT id, log_path FROM background_tasks \
             WHERE finished_at IS NOT NULL AND finished_at < ? \
             AND status IN ('completed','failed','killed','lost')",
        )
        .bind(&cutoff)
        .fetch_all(pool)
        .await?;
        for row in rows {
            let id: String = row.try_get("id")?;
            let log_path: String = row.try_get("log_path").unwrap_or_default();
            let removed = sqlx::query("DELETE FROM background_tasks WHERE id = ?")
                .bind(&id)
                .execute(pool)
                .await?
                .rows_affected();
            report.background_tasks += removed;
            if !log_path.trim().is_empty() && remove_log_inside_data_dir(data_dir, &log_path).await {
                report.background_log_files += 1;
            }
        }
    }
    let now = Utc::now().to_rfc3339_opts(SecondsFormat::Millis, true);
    report.folder_locks = sqlx::query(
        "DELETE FROM folder_locks WHERE expires_at IS NOT NULL AND expires_at <= ?",
    )
    .bind(now)
    .execute(pool)
    .await?
    .rows_affected();
    report.checkpointed = sqlx::query("PRAGMA wal_checkpoint(TRUNCATE)")
        .execute(pool)
        .await
        .is_ok();
    Ok(report)
}

pub async fn cleanup_handler(
    State(state): State<AppState>,
) -> Result<Json<CleanupReport>, AppError> {
    let report = cleanup(
        &state.inner.pool,
        &state.inner.cfg.data_dir,
        &state.inner.cfg.retention,
    )
    .await
    .map_err(|e| db_error("retention cleanup", e))?;
    Ok(Json(report))
}

pub async fn cleanup_loop(state: AppState) {
    let interval = state.inner.cfg.retention.cleanup_interval_seconds;
    if interval == 0 {
        return;
    }
    loop {
        tokio::time::sleep(std::time::Duration::from_secs(interval)).await;
        if state.inner.shutdown.load(std::sync::atomic::Ordering::Relaxed) {
            return;
        }
        match cleanup(
            &state.inner.pool,
            &state.inner.cfg.data_dir,
            &state.inner.cfg.retention,
        )
        .await
        {
            Ok(report) if report.removed() > 0 => {
                eprintln!(
                    "自动数据清理: callbacks={} audit={} run_events={} tasks={} locks={}",
                    report.callbacks,
                    report.audit_log,
                    report.run_events,
                    report.background_tasks,
                    report.folder_locks
                );
            }
            Ok(_) => {}
            Err(error) => eprintln!("自动数据清理失败: {error}"),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use sqlx::sqlite::SqlitePoolOptions;

    async fn test_pool() -> SqlitePool {
        let pool = SqlitePoolOptions::new()
            .max_connections(1)
            .connect("sqlite::memory:")
            .await
            .unwrap();
        for statement in [
            "CREATE TABLE callbacks(callback_id TEXT PRIMARY KEY, created_at TEXT NOT NULL)",
            "CREATE TABLE audit_log(id INTEGER PRIMARY KEY AUTOINCREMENT, created_at TEXT NOT NULL)",
            "CREATE TABLE runs(run_id TEXT PRIMARY KEY, status TEXT NOT NULL)",
            "CREATE TABLE run_events(id INTEGER PRIMARY KEY AUTOINCREMENT, run_id TEXT NOT NULL, created_at TEXT NOT NULL)",
            "CREATE TABLE background_tasks(id TEXT PRIMARY KEY, status TEXT NOT NULL, log_path TEXT NOT NULL, finished_at TEXT)",
            "CREATE TABLE folder_locks(path TEXT PRIMARY KEY, expires_at TEXT)",
        ] {
            sqlx::query(statement).execute(&pool).await.unwrap();
        }
        pool
    }

    #[tokio::test]
    async fn cleanup_removes_only_expired_rows() {
        let pool = test_pool().await;
        sqlx::query("INSERT INTO callbacks VALUES ('old', '2000-01-01T00:00:00.000Z'), ('new', '2999-01-01T00:00:00.000Z')")
            .execute(&pool)
            .await
            .unwrap();
        sqlx::query("INSERT INTO audit_log(created_at) VALUES ('2000-01-01T00:00:00.000Z'), ('2999-01-01T00:00:00.000Z')")
            .execute(&pool)
            .await
            .unwrap();
        sqlx::query("INSERT INTO runs VALUES ('run-old', 'completed'), ('run-active', 'running')")
            .execute(&pool)
            .await
            .unwrap();
        sqlx::query("INSERT INTO run_events(run_id, created_at) VALUES ('run-old', '2000-01-01T00:00:00.000Z'), ('run-active', '2000-01-01T00:00:00.000Z'), ('run-old', '2999-01-01T00:00:00.000Z')")
            .execute(&pool)
            .await
            .unwrap();
        sqlx::query("INSERT INTO background_tasks VALUES ('task-old', 'completed', '', '2000-01-01T00:00:00.000Z'), ('task-new', 'completed', '', '2999-01-01T00:00:00.000Z'), ('task-running', 'running', '', NULL)")
            .execute(&pool)
            .await
            .unwrap();
        sqlx::query("INSERT INTO folder_locks VALUES ('expired', '2000-01-01T00:00:00.000Z'), ('valid', '2999-01-01T00:00:00.000Z')")
            .execute(&pool)
            .await
            .unwrap();
        let report = cleanup(&pool, Path::new("."), &RetentionConfig::default())
            .await
            .unwrap();
        assert_eq!(report.callbacks, 1);
        assert_eq!(report.audit_log, 1);
        assert_eq!(report.run_events, 1);
        assert_eq!(report.background_tasks, 1);
        assert_eq!(report.folder_locks, 1);
        let callbacks: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM callbacks")
            .fetch_one(&pool)
            .await
            .unwrap();
        let events: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM run_events")
            .fetch_one(&pool)
            .await
            .unwrap();
        let tasks: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM background_tasks")
            .fetch_one(&pool)
            .await
            .unwrap();
        assert_eq!((callbacks, events, tasks), (1, 2, 2));
    }
}
