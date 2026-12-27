use crate::AppState;
use sqlx::sqlite::SqlitePool;
use sqlx::Row;
use std::path::{Component, Path as FsPath, PathBuf};
use std::time::Duration;

pub fn screenshot_retention_secs() -> i64 {
    std::env::var("BOT_LAUNCHER_SCREENSHOT_RETENTION_SECS")
        .ok()
        .and_then(|raw| raw.trim().parse::<i64>().ok())
        .filter(|seconds| *seconds >= 60)
        .unwrap_or(86_400)
}

/// Removes screenshot files created by CUA steps older than `retention_secs`
/// and clears the stale `screenshot_path` evidence column. Workspace files are
/// never removed outside the session workdir.
pub async fn cleanup_screenshots(pool: &SqlitePool, retention_secs: i64) -> Result<usize, sqlx::Error> {
    let cutoff = (chrono::Utc::now()
        - chrono::Duration::seconds(retention_secs.max(0)))
    .to_rfc3339_opts(chrono::SecondsFormat::Millis, true);
    let rows = sqlx::query(
        "SELECT cs.id, cs.screenshot_path, s.workdir \
         FROM computer_steps cs LEFT JOIN sessions s ON s.id = cs.session_id \
         WHERE cs.screenshot_path IS NOT NULL AND cs.screenshot_path <> '' \
           AND cs.created_at < ?",
    )
    .bind(&cutoff)
    .fetch_all(pool)
    .await?;
    let mut cleaned = 0usize;
    for row in rows {
        let id: String = row.try_get("id")?;
        let raw: String = row.try_get("screenshot_path")?;
        let workdir: Option<String> = row.try_get("workdir").ok().flatten();
        let raw = raw.trim();
        if raw.is_empty() {
            continue;
        }
        let mut release = false;
        if let Some(workdir) = workdir.filter(|path| !path.trim().is_empty()) {
            let root = PathBuf::from(workdir);
            let relative = FsPath::new(raw);
            let candidate = if relative.is_absolute() {
                relative.to_path_buf()
            } else {
                root.join(relative)
            };
            match (
                tokio::fs::canonicalize(&root).await,
                tokio::fs::canonicalize(&candidate).await,
            ) {
                (Ok(root_real), Ok(file_real)) => {
                    if file_real.starts_with(&root_real) {
                        if tokio::fs::metadata(&file_real)
                            .await
                            .map(|meta| meta.is_file())
                            .unwrap_or(false)
                        {
                            let _ = tokio::fs::remove_file(&file_real).await;
                        }
                        release = true;
                    }
                }
                (Ok(_), Err(_)) => {
                    // File already gone; clear the pointer only for a plain
                    // relative path that cannot escape the workspace.
                    release = !relative.is_absolute()
                        && !relative
                            .components()
                            .any(|component| matches!(component, Component::ParentDir))
                        && candidate.starts_with(&root);
                }
                _ => {}
            }
        }
        if release {
            let _ = sqlx::query("UPDATE computer_steps SET screenshot_path = NULL WHERE id = ?")
                .bind(&id)
                .execute(pool)
                .await?;
            cleaned += 1;
        }
    }
    Ok(cleaned)
}

pub async fn screenshot_cleanup_loop(state: AppState) {
    let retention = screenshot_retention_secs();
    loop {
        tokio::time::sleep(Duration::from_secs(600)).await;
        if state.inner.shutdown.load(std::sync::atomic::Ordering::Relaxed) {
            return;
        }
        match cleanup_screenshots(&state.inner.pool, retention).await {
            Ok(cleaned) if cleaned > 0 => {
                eprintln!("已自动清理 {cleaned} 张过期电脑操作截图");
            }
            Ok(_) => {}
            Err(error) => eprintln!("清理过期电脑操作截图失败: {error}"),
        }
    }
}
