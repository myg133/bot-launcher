//! Computer-use control plane: run stop gate, app block/allow rules, step log,
//! and HTTP APIs (mirrors PiBot CUA safety/evidence surfaces).

use crate::tools::{tool_error, ToolContext};
use crate::{db_error, new_id, AppError, AppState};
use agent_sidecar_contracts::Error;
use axum::extract::{Path, Query, State};
use axum::routing::{get, post, put};
use axum::{Json, Router};
use serde::Deserialize;
use serde_json::{json, Value};
use sqlx::sqlite::SqlitePool;
use sqlx::Row;
use std::path::{Component, Path as FsPath, PathBuf};
use std::sync::{LazyLock, Mutex};
use std::time::{Duration, Instant};

pub fn is_cua_tool(name: &str) -> bool {
    matches!(
        name,
        "screenshot"
            | "screen_detect"
            | "keys"
            | "pointer"
            | "ui_tree"
            | "ui_action"
            | "open_app"
            | "open_file"
            | "list_apps"
    )
}

/// Tools whose target identity should be enforced against app rules. Read-only
/// discovery tools remain available so the model can inspect the desktop even
/// when an allow-list is configured.
fn requires_rule_target(name: &str) -> bool {
    matches!(
        name,
        "screenshot" | "screen_detect" | "keys" | "pointer" | "ui_action" | "open_app" | "open_file"
    )
}

pub async fn migrate(pool: &SqlitePool) -> Result<(), sqlx::Error> {
    let statements = [
        "CREATE TABLE IF NOT EXISTS computer_steps(\
            id TEXT PRIMARY KEY, run_id TEXT NOT NULL, session_id TEXT NOT NULL,\
            tool TEXT NOT NULL, action TEXT, app TEXT, window_id TEXT, window_title TEXT,\
            status TEXT NOT NULL, error_code TEXT,\
            args_preview TEXT NOT NULL DEFAULT '{}', result_preview TEXT NOT NULL DEFAULT '{}',\
            screenshot_path TEXT, duration_ms INTEGER NOT NULL DEFAULT 0, created_at TEXT NOT NULL)",
        "CREATE INDEX IF NOT EXISTS idx_computer_steps_run ON computer_steps(run_id, created_at)",
        "CREATE INDEX IF NOT EXISTS idx_computer_steps_session ON computer_steps(session_id, created_at)",
        "CREATE TABLE IF NOT EXISTS computer_control(\
            run_id TEXT PRIMARY KEY, stopped INTEGER NOT NULL DEFAULT 0,\
            stopped_at TEXT, paused INTEGER NOT NULL DEFAULT 0, paused_at TEXT,\
            foreground_mode TEXT, reason TEXT)",
        "CREATE TABLE IF NOT EXISTS computer_confirmations(\
            id TEXT PRIMARY KEY, run_id TEXT NOT NULL, session_id TEXT NOT NULL,\
            tool TEXT NOT NULL, action TEXT, app TEXT, window_title TEXT,\
            status TEXT NOT NULL DEFAULT 'pending', decision TEXT,\
            created_at TEXT NOT NULL, resolved_at TEXT)",
        "CREATE INDEX IF NOT EXISTS idx_computer_confirmations_run ON computer_confirmations(run_id, status)",
        "CREATE TABLE IF NOT EXISTS computer_app_rules(\
            app_id TEXT PRIMARY KEY, mode TEXT NOT NULL, updated_at TEXT NOT NULL)",
        "CREATE TABLE IF NOT EXISTS computer_foreground_grants(\
            run_id TEXT NOT NULL, app_id TEXT NOT NULL, created_at TEXT NOT NULL,\
            PRIMARY KEY(run_id, app_id))",
    ];
    for statement in statements {
        sqlx::query(statement).execute(pool).await?;
    }
    crate::ensure_column(pool, "computer_control", "paused", "INTEGER NOT NULL DEFAULT 0").await?;
    crate::ensure_column(pool, "computer_control", "paused_at", "TEXT").await?;
    crate::ensure_column(pool, "computer_control", "foreground_mode", "TEXT").await?;
    crate::ensure_column(pool, "computer_control", "activity_state", "TEXT").await?;
    crate::ensure_column(pool, "computer_control", "activity_at", "TEXT").await?;
    Ok(())
}

// ─────────────────────────── App rules & stop gate ───────────────────────────

#[derive(Clone, Debug)]
pub struct AppRule {
    pub app_id: String,
    pub mode: String,
    pub updated_at: String,
}

impl AppRule {
    fn to_json(&self) -> Value {
        json!({"appId": self.app_id, "mode": self.mode, "updatedAt": self.updated_at})
    }
}

fn parse_env_list(key: &str) -> Vec<String> {
    std::env::var(key)
        .ok()
        .map(|raw| {
            raw.split(|ch| ch == ',' || ch == ';' || ch == '\n')
                .map(|item| item.trim().to_ascii_lowercase())
                .filter(|item| !item.is_empty())
                .collect()
        })
        .unwrap_or_default()
}

pub fn screenshot_retention_secs() -> i64 {
    std::env::var("PIBOT_SCREENSHOT_RETENTION_SECS")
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

pub fn env_blocked_apps() -> Vec<String> {
    parse_env_list("PIBOT_COMPUTER_BLOCKED_APPS")
}

pub fn env_allowed_apps() -> Vec<String> {
    parse_env_list("PIBOT_COMPUTER_ALLOWED_APPS")
}

pub async fn list_rules(pool: &SqlitePool) -> Result<Vec<AppRule>, sqlx::Error> {
    let rows = sqlx::query("SELECT app_id, mode, updated_at FROM computer_app_rules ORDER BY app_id ASC")
        .fetch_all(pool)
        .await?;
    Ok(rows
        .iter()
        .map(|row| AppRule {
            app_id: row.try_get("app_id").unwrap_or_default(),
            mode: row.try_get("mode").unwrap_or_default(),
            updated_at: row.try_get("updated_at").unwrap_or_default(),
        })
        .collect())
}

pub async fn effective_rules(pool: &SqlitePool) -> Result<(Vec<String>, Vec<String>), sqlx::Error> {
    let mut blocked = env_blocked_apps();
    let mut allowed = env_allowed_apps();
    for rule in list_rules(pool).await? {
        let mode = rule.mode.to_ascii_lowercase();
        let app_id = rule.app_id.to_ascii_lowercase();
        if mode == "blocked" {
            if !blocked.contains(&app_id) {
                blocked.push(app_id);
            }
        } else if mode == "allowed" && !allowed.contains(&app_id) {
            allowed.push(app_id);
        }
    }
    Ok((blocked, allowed))
}

pub async fn set_rule(pool: &SqlitePool, app_id: &str, mode: &str) -> Result<AppRule, sqlx::Error> {
    let app_id = app_id.trim().to_ascii_lowercase();
    let now = crate::iso_now();
    sqlx::query(
        "INSERT INTO computer_app_rules(app_id, mode, updated_at) VALUES(?,?,?) \
         ON CONFLICT(app_id) DO UPDATE SET mode=excluded.mode, updated_at=excluded.updated_at",
    )
    .bind(&app_id)
    .bind(mode)
    .bind(&now)
    .execute(pool)
    .await?;
    Ok(AppRule {
        app_id,
        mode: mode.to_string(),
        updated_at: now,
    })
}

pub async fn delete_rule(pool: &SqlitePool, app_id: &str) -> Result<bool, sqlx::Error> {
    let result = sqlx::query("DELETE FROM computer_app_rules WHERE app_id = ?")
        .bind(app_id.trim().to_ascii_lowercase())
        .execute(pool)
        .await?;
    Ok(result.rows_affected() > 0)
}

#[derive(Clone, Debug, Default)]
pub struct ControlState {
    pub stopped: bool,
    pub stopped_at: Option<String>,
    pub paused: bool,
    pub paused_at: Option<String>,
    pub foreground_mode: Option<String>,
    pub activity_state: Option<String>,
    pub activity_at: Option<String>,
    pub foreground_apps: Vec<String>,
    pub pending_confirmation: Option<Value>,
}

impl ControlState {
    pub fn to_json(&self) -> Value {
        json!({
            "stopped": self.stopped,
            "stoppedAt": self.stopped_at,
            "paused": self.paused,
            "pausedAt": self.paused_at,
            "foregroundMode": self.foreground_mode,
            "activityState": self.activity_state,
            "activityAt": self.activity_at,
            "foregroundApps": self.foreground_apps,
            "pendingConfirmation": self.pending_confirmation,
        })
    }
}

fn confirmation_from_row(row: &sqlx::sqlite::SqliteRow) -> Value {
    json!({
        "id": row.try_get::<String, _>("id").unwrap_or_default(),
        "runId": row.try_get::<String, _>("run_id").unwrap_or_default(),
        "sessionId": row.try_get::<String, _>("session_id").unwrap_or_default(),
        "tool": row.try_get::<String, _>("tool").unwrap_or_default(),
        "action": row.try_get::<Option<String>, _>("action").unwrap_or_default(),
        "app": row.try_get::<Option<String>, _>("app").unwrap_or_default(),
        "windowTitle": row.try_get::<Option<String>, _>("window_title").unwrap_or_default(),
        "status": row.try_get::<String, _>("status").unwrap_or_default(),
        "decision": row.try_get::<Option<String>, _>("decision").unwrap_or_default(),
        "createdAt": row.try_get::<String, _>("created_at").unwrap_or_default(),
        "resolvedAt": row.try_get::<Option<String>, _>("resolved_at").unwrap_or_default(),
    })
}

pub async fn control_state(pool: &SqlitePool, run_id: &str) -> Result<ControlState, sqlx::Error> {
    let row = sqlx::query(
        "SELECT stopped, stopped_at, paused, paused_at, foreground_mode, activity_state, activity_at \
         FROM computer_control WHERE run_id = ?",
    )
    .bind(run_id)
    .fetch_optional(pool)
    .await?;
    let mut state = ControlState::default();
    if let Some(row) = row {
        state.stopped = row.try_get::<i64, _>("stopped").unwrap_or(0) != 0;
        state.stopped_at = row.try_get("stopped_at").ok().flatten();
        state.paused = row.try_get::<i64, _>("paused").unwrap_or(0) != 0;
        state.paused_at = row.try_get("paused_at").ok().flatten();
        state.foreground_mode = row.try_get("foreground_mode").ok().flatten();
        state.activity_state = row.try_get("activity_state").ok().flatten();
        state.activity_at = row.try_get("activity_at").ok().flatten();
    }
    let foreground_apps: Vec<String> = sqlx::query_scalar(
        "SELECT app_id FROM computer_foreground_grants WHERE run_id = ? ORDER BY app_id ASC",
    )
    .bind(run_id)
    .fetch_all(pool)
    .await?;
    state.foreground_apps = foreground_apps;
    let pending = sqlx::query(
        "SELECT * FROM computer_confirmations WHERE run_id = ? AND status = 'pending' \
         ORDER BY created_at DESC, rowid DESC LIMIT 1",
    )
    .bind(run_id)
    .fetch_optional(pool)
    .await?;
    state.pending_confirmation = pending.as_ref().map(confirmation_from_row);
    Ok(state)
}

pub async fn pause_run(
    pool: &SqlitePool,
    run_id: &str,
    reason: &str,
    actor: &str,
) -> Result<ControlState, sqlx::Error> {
    let now = crate::iso_now();
    sqlx::query(
        "INSERT INTO computer_control(run_id, stopped, paused, paused_at, reason) VALUES(?,0,1,?,?) \
         ON CONFLICT(run_id) DO UPDATE SET paused=1, paused_at=excluded.paused_at",
    )
    .bind(run_id)
    .bind(&now)
    .bind(reason)
    .execute(pool)
    .await?;
    let _ = crate::approvals::record_audit(
        pool,
        "computer",
        "paused",
        actor,
        None,
        Some(run_id),
        Some("computer_pause"),
        None,
        json!({"reason": reason}),
    )
    .await;
    control_state(pool, run_id).await
}

pub async fn resume_run(
    pool: &SqlitePool,
    run_id: &str,
    actor: &str,
) -> Result<ControlState, sqlx::Error> {
    sqlx::query(
        "INSERT INTO computer_control(run_id, stopped, paused, paused_at) VALUES(?,0,0,NULL) \
         ON CONFLICT(run_id) DO UPDATE SET paused=0, paused_at=NULL",
    )
    .bind(run_id)
    .execute(pool)
    .await?;
    let _ = crate::approvals::record_audit(
        pool,
        "computer",
        "resumed",
        actor,
        None,
        Some(run_id),
        Some("computer_resume"),
        None,
        json!({}),
    )
    .await;
    control_state(pool, run_id).await
}

pub async fn set_foreground_mode(
    pool: &SqlitePool,
    run_id: &str,
    mode: Option<&str>,
    actor: &str,
) -> Result<ControlState, sqlx::Error> {
    let now = crate::iso_now();
    if let Some(mode) = mode {
        sqlx::query(
            "INSERT INTO computer_control(run_id, stopped, paused, foreground_mode) VALUES(?,0,0,?) \
             ON CONFLICT(run_id) DO UPDATE SET foreground_mode=excluded.foreground_mode",
        )
        .bind(run_id)
        .bind(mode)
        .execute(pool)
        .await?;
        if mode == "allow_run" {
            sqlx::query(
                "UPDATE computer_confirmations SET status='allowed', decision='allow_run', \
                 resolved_at=? WHERE run_id=? AND status='pending'",
            )
            .bind(&now)
            .bind(run_id)
            .execute(pool)
            .await?;
        }
    } else {
        sqlx::query(
            "INSERT INTO computer_control(run_id, stopped, paused, foreground_mode) VALUES(?,0,0,NULL) \
             ON CONFLICT(run_id) DO UPDATE SET foreground_mode=NULL",
        )
        .bind(run_id)
        .execute(pool)
        .await?;
    }
    let _ = crate::approvals::record_audit(
        pool,
        "computer",
        "foreground_mode",
        actor,
        None,
        Some(run_id),
        Some("computer_foreground_mode"),
        None,
        json!({"mode": mode}),
    )
    .await;
    control_state(pool, run_id).await
}

async fn mark_run_stopped(
    pool: &SqlitePool,
    run_id: &str,
    reason: &str,
    actor: &str,
) -> Result<String, sqlx::Error> {
    let now = crate::iso_now();
    sqlx::query(
        "INSERT INTO computer_control(run_id, stopped, paused, paused_at, stopped_at, reason) \
         VALUES(?,1,0,NULL,?,?) \
         ON CONFLICT(run_id) DO UPDATE SET stopped=1, paused=0, paused_at=NULL, \
         activity_state=NULL, activity_at=NULL, stopped_at=excluded.stopped_at, reason=excluded.reason",
    )
    .bind(run_id)
    .bind(&now)
    .bind(reason)
    .execute(pool)
    .await?;
    sqlx::query(
        "UPDATE computer_confirmations SET status='cancelled', resolved_at=? \
         WHERE run_id=? AND status='pending'",
    )
    .bind(&now)
    .bind(run_id)
    .execute(pool)
    .await?;
    let _ = sqlx::query(
        "UPDATE user_questions SET status='cancelled', resolved_at=? \
         WHERE run_id=? AND status='pending' AND handoff=1",
    )
    .bind(&now)
    .bind(run_id)
    .execute(pool)
    .await;
    let _ = crate::approvals::record_audit(
        pool,
        "computer",
        "stopped",
        actor,
        None,
        Some(run_id),
        Some("computer_stop"),
        None,
        json!({"reason": reason}),
    )
    .await;
    Ok(now)
}

pub async fn emergency_stop_all(
    pool: &SqlitePool,
    reason: &str,
    actor: &str,
) -> Result<Vec<String>, sqlx::Error> {
    let run_ids: Vec<String> = sqlx::query_scalar(
        "SELECT run_id FROM runs WHERE status IN ('dispatching','running')",
    )
    .fetch_all(pool)
    .await?;
    let mut stopped = Vec::new();
    for run_id in run_ids {
        if mark_run_stopped(pool, &run_id, reason, actor).await.is_ok() {
            stopped.push(run_id);
        }
    }
    let _ = crate::approvals::record_audit(
        pool,
        "computer",
        "emergency_stopped",
        actor,
        None,
        None,
        Some("computer_emergency_stop"),
        None,
        json!({"reason": reason, "runIds": stopped}),
    )
    .await;
    Ok(stopped)
}

pub async fn get_confirmation(
    pool: &SqlitePool,
    confirmation_id: &str,
) -> Result<Option<Value>, sqlx::Error> {
    let row = sqlx::query("SELECT * FROM computer_confirmations WHERE id = ?")
        .bind(confirmation_id)
        .fetch_optional(pool)
        .await?;
    Ok(row.as_ref().map(confirmation_from_row))
}

pub async fn resolve_confirmation(
    pool: &SqlitePool,
    confirmation_id: &str,
    decision: &str,
    actor: &str,
) -> Result<Option<Value>, sqlx::Error> {
    let row = sqlx::query("SELECT * FROM computer_confirmations WHERE id = ?")
        .bind(confirmation_id)
        .fetch_optional(pool)
        .await?;
    let Some(row) = row else {
        return Ok(None);
    };
    let status: String = row.try_get("status").unwrap_or_default();
    if status != "pending" {
        return Ok(Some(confirmation_from_row(&row)));
    }
    let run_id: String = row.try_get("run_id").unwrap_or_default();
    let app_id: Option<String> = row
        .try_get::<Option<String>, _>("app")
        .ok()
        .flatten()
        .map(|value| value.trim().to_ascii_lowercase())
        .filter(|value| !value.is_empty());
    let (
        new_status,
        stored_decision,
        foreground_mode,
    ) = match decision {
        "allow" => ("allowed", "allow", None),
        "allow_run" => ("allowed", "allow_run", Some("allow_run")),
        "allow_app" => ("allowed", "allow_app", None),
        "skip" => ("skipped", "skip", None),
        _ => ("skipped", "skip", None),
    };
    let now = crate::iso_now();
    sqlx::query(
        "UPDATE computer_confirmations SET status=?, decision=?, resolved_at=? WHERE id=?",
    )
    .bind(new_status)
    .bind(stored_decision)
    .bind(&now)
    .bind(confirmation_id)
    .execute(pool)
    .await?;
    if let Some(mode) = foreground_mode {
        sqlx::query(
            "INSERT INTO computer_control(run_id, stopped, paused, foreground_mode) VALUES(?,0,0,?) \
             ON CONFLICT(run_id) DO UPDATE SET foreground_mode=excluded.foreground_mode",
        )
        .bind(&run_id)
        .bind(mode)
        .execute(pool)
        .await?;
    }
    if decision == "allow_app" {
        if let Some(app_id) = app_id.as_deref() {
            sqlx::query(
                "INSERT OR IGNORE INTO computer_foreground_grants(run_id, app_id, created_at) \
                 VALUES(?,?,?)",
            )
            .bind(&run_id)
            .bind(app_id)
            .bind(&now)
            .execute(pool)
            .await?;
        }
    }
    let _ = crate::approvals::record_audit(
        pool,
        "computer",
        "confirmation_resolved",
        actor,
        None,
        Some(&run_id),
        Some("computer_foreground"),
        None,
        json!({
            "confirmationId": confirmation_id,
            "decision": stored_decision,
            "tool": row.try_get::<String, _>("tool").unwrap_or_default(),
            "app": row.try_get::<Option<String>, _>("app").unwrap_or_default(),
        }),
    )
    .await;
    let updated = sqlx::query("SELECT * FROM computer_confirmations WHERE id = ?")
        .bind(confirmation_id)
        .fetch_optional(pool)
        .await?;
    Ok(updated.as_ref().map(confirmation_from_row))
}

static FOREGROUND_LOCK: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());
static LAST_AUTOMATION: LazyLock<Mutex<Option<Instant>>> = LazyLock::new(|| Mutex::new(None));

pub fn requires_foreground_tool(tool: &str, args: &Value) -> bool {
    requires_foreground(tool, args)
}

pub fn note_automation_activity() {
    if let Ok(mut last) = LAST_AUTOMATION.lock() {
        *last = Some(Instant::now());
    }
}

async fn set_activity_state(
    pool: &SqlitePool,
    run_id: &str,
    state: Option<&str>,
) -> Result<(), sqlx::Error> {
    let now = crate::iso_now();
    match state {
        Some(label) => {
            sqlx::query(
                "INSERT INTO computer_control(run_id, stopped, paused, activity_state, activity_at) \
                 VALUES(?,0,0,?,?) \
                 ON CONFLICT(run_id) DO UPDATE SET activity_state=excluded.activity_state, \
                 activity_at=excluded.activity_at",
            )
            .bind(run_id)
            .bind(label)
            .bind(&now)
            .execute(pool)
            .await?;
        }
        None => {
            sqlx::query(
                "UPDATE computer_control SET activity_state=NULL, activity_at=NULL WHERE run_id=?",
            )
            .bind(run_id)
            .execute(pool)
            .await?;
        }
    }
    Ok(())
}

async fn run_active(pool: &SqlitePool, run_id: &str) -> Result<bool, sqlx::Error> {
    let status: Option<String> = sqlx::query_scalar("SELECT status FROM runs WHERE run_id = ?")
        .bind(run_id)
        .fetch_optional(pool)
        .await?;
    Ok(matches!(status.as_deref(), Some("dispatching") | Some("running")))
}

/// Wait until the screen is unlocked and the user has been idle long enough.
/// Our own recent automation is exempt so consecutive model steps do not wait.
pub async fn wait_for_user_idle(ctx: &ToolContext) -> Result<(), Error> {
    let threshold_ms = std::env::var("PIBOT_COMPUTER_USER_IDLE_MS")
        .ok()
        .and_then(|value| value.trim().parse::<u64>().ok())
        .unwrap_or(3000)
        .clamp(100, 60_000);
    let wait_budget_secs = std::env::var("PIBOT_COMPUTER_USER_WAIT_SECS")
        .ok()
        .and_then(|value| value.trim().parse::<u64>().ok())
        .unwrap_or(600)
        .clamp(1, 3600);
    let started = Instant::now();
    loop {
        match control_state(&ctx.pool, &ctx.run_id).await {
            Ok(state) if state.stopped => {
                let _ = set_activity_state(&ctx.pool, &ctx.run_id, None).await;
                return Err(tool_error(
                    "COMPUTER_STOPPED",
                    "用户已停止本次运行的电脑操作；本次运行内不要再调用电脑工具",
                    false,
                ));
            }
            Ok(state) if state.paused => {
                let _ = set_activity_state(&ctx.pool, &ctx.run_id, None).await;
                return Ok(());
            }
            Err(error) => {
                return Err(tool_error(
                    "COMPUTER_CONTROL_UNAVAILABLE",
                    format!("读取电脑操作状态失败: {error}"),
                    true,
                ));
            }
            _ => {}
        }
        if !run_active(&ctx.pool, &ctx.run_id).await.unwrap_or(false) {
            let _ = set_activity_state(&ctx.pool, &ctx.run_id, None).await;
            return Err(tool_error(
                "COMPUTER_RUN_INACTIVE",
                "运行已结束，电脑操作未执行",
                false,
            ));
        }
        let Some(activity) = crate::computer::query_user_activity() else {
            let _ = set_activity_state(&ctx.pool, &ctx.run_id, None).await;
            return Ok(());
        };
        let since_last_ms = LAST_AUTOMATION
            .lock()
            .ok()
            .and_then(|last| last.map(|at| at.elapsed().as_millis() as u64))
            .unwrap_or(u64::MAX);
        let own_recent = since_last_ms < threshold_ms;
        let user_active = activity.idle_ms < threshold_ms && !own_recent;
        if !activity.locked && !user_active {
            set_activity_state(&ctx.pool, &ctx.run_id, None)
                .await
                .map_err(|error| {
                    tool_error(
                        "COMPUTER_CONTROL_UNAVAILABLE",
                        format!("更新电脑操作状态失败: {error}"),
                        true,
                    )
                })?;
            return Ok(());
        }
        let label = if activity.locked {
            "locked"
        } else {
            "activity"
        };
        let _ = set_activity_state(&ctx.pool, &ctx.run_id, Some(label)).await;
        if started.elapsed().as_secs() >= wait_budget_secs {
            let _ = set_activity_state(&ctx.pool, &ctx.run_id, None).await;
            return Err(tool_error(
                "COMPUTER_USER_ACTIVE_TIMEOUT",
                "等待用户停止操作电脑/解锁屏幕超时，这一步未执行；请告知用户稍后重试",
                false,
            ));
        }
        tokio::time::sleep(Duration::from_millis(120)).await;
    }
}

/// Serialize foreground-injecting steps across runs (single foreground lock).
pub async fn acquire_foreground_lease(
    ctx: &ToolContext,
    tool: &str,
    args: &Value,
) -> Result<Option<tokio::sync::MutexGuard<'static, ()>>, Error> {
    if !requires_foreground(tool, args) {
        return Ok(None);
    }
    loop {
        wait_for_control(ctx).await?;
        if !run_active(&ctx.pool, &ctx.run_id).await.unwrap_or(false) {
            return Err(tool_error(
                "COMPUTER_RUN_INACTIVE",
                "运行已结束，电脑操作未执行",
                false,
            ));
        }
        if let Ok(guard) = FOREGROUND_LOCK.try_lock() {
            return Ok(Some(guard));
        }
        tokio::time::sleep(Duration::from_millis(80)).await;
    }
}

fn requires_foreground(tool: &str, args: &Value) -> bool {
    match tool {
        "pointer" => !matches!(
            args.get("action").and_then(Value::as_str),
            Some("move") | Some("get")
        ),
        "keys" => true,
        "ui_action" => {
            let action = args
                .get("action")
                .and_then(Value::as_str)
                .unwrap_or("")
                .trim()
                .to_ascii_lowercase();
            let element_id = args
                .get("element_id")
                .and_then(Value::as_str)
                .unwrap_or("");
            let element_level = matches!(
                action.as_str(),
                "press"
                    | "setvalue"
                    | "set_value"
                    | "select"
                    | "scrollto"
                    | "scroll_to"
                    | "showmenu"
                    | "show_menu"
                    | "menu"
                    | "batch"
            ) || (action == "focus" && element_id.starts_with("a11y_"));
            !element_level
                && matches!(
                    action.as_str(),
                    "activate" | "focus" | "raise" | "minimize" | "close"
                )
        }
        _ => false,
    }
}

fn foreground_action_label(tool: &str, args: &Value) -> String {
    match tool {
        "pointer" => args
            .get("action")
            .and_then(Value::as_str)
            .unwrap_or("click")
            .to_string(),
        "keys" => {
            if args.get("keys").and_then(Value::as_str).is_some() {
                "keys".into()
            } else if args.get("combo").and_then(Value::as_array).is_some() {
                "combo".into()
            } else {
                "text".into()
            }
        }
        "ui_action" => args
            .get("action")
            .and_then(Value::as_str)
            .unwrap_or("action")
            .to_string(),
        _ => tool.to_string(),
    }
}

async fn confirm_foreground(ctx: &ToolContext, tool: &str, args: &Value) -> Result<(), Error> {
    if !requires_foreground(tool, args) {
        return Ok(());
    }
    let state = control_state(&ctx.pool, &ctx.run_id)
        .await
        .map_err(|error| tool_error("COMPUTER_CONTROL_UNAVAILABLE", format!("读取电脑操作状态失败: {error}"), true))?;
    if state.stopped {
        return Err(tool_error(
            "COMPUTER_STOPPED",
            "用户已停止本次运行的电脑操作；本次运行内不要再调用电脑工具",
            false,
        ));
    }
    if state.foreground_mode.as_deref() == Some("allow_run") {
        return Ok(());
    }
    let obj = args.as_object();
    let explicit_app = obj
        .and_then(|map| map.get("app"))
        .and_then(Value::as_str)
        .map(str::to_string);
    let explicit_window_id = obj
        .and_then(|map| map.get("window_id"))
        .and_then(|value| {
            value
                .as_str()
                .map(str::to_string)
                .or_else(|| value.as_i64().map(|id| id.to_string()))
        });
    let explicit_title = obj
        .and_then(|map| map.get("title"))
        .and_then(Value::as_str)
        .map(str::to_string);
    let has_target = explicit_app.is_some() || explicit_window_id.is_some() || explicit_title.is_some();
    let target_window = if has_target {
        match crate::computer::resolve_window_target(crate::computer::WindowTarget {
            window_id: explicit_window_id.as_deref(),
            title: explicit_title.as_deref(),
            app: explicit_app.as_deref(),
        })
        .await
        {
            Ok(found) => found,
            Err(_) => None,
        }
    } else {
        crate::computer::active_window_identity().await
    };
    let app = explicit_app
        .or_else(|| target_window.as_ref().map(|window| window.app_id.clone()))
        .filter(|value| !value.trim().is_empty());
    let window_title = explicit_title
        .or_else(|| target_window.as_ref().map(|window| window.name.clone()))
        .filter(|value| !value.trim().is_empty());
    if let Some(app) = app.as_deref() {
        let app_key = app.trim().to_ascii_lowercase();
        if !app_key.is_empty() {
            let granted: Option<i64> = sqlx::query_scalar(
                "SELECT 1 FROM computer_foreground_grants WHERE run_id = ? AND app_id = ?",
            )
            .bind(&ctx.run_id)
            .bind(&app_key)
            .fetch_optional(&ctx.pool)
            .await
            .map_err(|error| {
                tool_error(
                    "COMPUTER_CONTROL_UNAVAILABLE",
                    format!("读取前台应用授权失败: {error}"),
                    true,
                )
            })?;
            if granted.is_some() {
                return Ok(());
            }
        }
    }
    let action = foreground_action_label(tool, args);
    let confirmation_id = new_id("cconf");
    let now = crate::iso_now();
    let previous_now = now.clone();
    sqlx::query(
        "UPDATE computer_confirmations SET status='cancelled', resolved_at=? \
         WHERE run_id=? AND status='pending'",
    )
    .bind(&previous_now)
    .bind(&ctx.run_id)
    .execute(&ctx.pool)
    .await
    .map_err(|error| tool_error("COMPUTER_CONTROL_UNAVAILABLE", format!("创建前台确认失败: {error}"), true))?;
    sqlx::query(
        "INSERT INTO computer_confirmations(id, run_id, session_id, tool, action, app, window_title, \
         status, created_at) VALUES(?,?,?,?,?,?,?,'pending',?)",
    )
    .bind(&confirmation_id)
    .bind(&ctx.run_id)
    .bind(&ctx.session_id)
    .bind(tool)
    .bind(&action)
    .bind(&app)
    .bind(&window_title)
    .bind(&now)
    .execute(&ctx.pool)
    .await
    .map_err(|error| tool_error("COMPUTER_CONTROL_UNAVAILABLE", format!("创建前台确认失败: {error}"), true))?;
    let timeout_secs = std::env::var("PIBOT_COMPUTER_CONFIRM_TIMEOUT_SECS")
        .ok()
        .and_then(|value| value.trim().parse::<u64>().ok())
        .unwrap_or(120)
        .clamp(1, 600);
    let started = Instant::now();
    loop {
        let state = control_state(&ctx.pool, &ctx.run_id)
            .await
            .map_err(|error| tool_error("COMPUTER_CONTROL_UNAVAILABLE", format!("读取电脑操作状态失败: {error}"), true))?;
        if state.stopped {
            let resolved_at = crate::iso_now();
            let _ = sqlx::query(
                "UPDATE computer_confirmations SET status='cancelled', resolved_at=? WHERE id=? AND status='pending'",
            )
            .bind(&resolved_at)
            .bind(&confirmation_id)
            .execute(&ctx.pool)
            .await;
            return Err(tool_error(
                "COMPUTER_STOPPED",
                "用户已停止本次运行的电脑操作；本次运行内不要再调用电脑工具",
                false,
            ));
        }
        if state.foreground_mode.as_deref() == Some("allow_run") {
            return Ok(());
        }
        let status: Option<String> = sqlx::query_scalar(
            "SELECT status FROM computer_confirmations WHERE id = ?",
        )
        .bind(&confirmation_id)
        .fetch_optional(&ctx.pool)
        .await
        .map_err(|error| tool_error("COMPUTER_CONTROL_UNAVAILABLE", format!("读取前台确认失败: {error}"), true))?;
        match status.as_deref() {
            Some("allowed") => return Ok(()),
            Some("skipped") => {
                return Err(tool_error(
                    "FOREGROUND_SKIPPED",
                    "用户跳过了前台确认，这一步未执行；请换用其他方式或让用户手动完成",
                    false,
                ));
            }
            Some("cancelled") => {
                return Err(tool_error(
                    "FOREGROUND_CANCELLED",
                    "前台确认已取消，这一步未执行",
                    false,
                ));
            }
            Some("expired") => {
                return Err(tool_error(
                    "FOREGROUND_CONFIRM_TIMEOUT",
                    "等待前台确认超时，这一步未执行；请告知用户或改用其他方式",
                    false,
                ));
            }
            Some("pending") => {}
            _ => {
                return Err(tool_error(
                    "FOREGROUND_CANCELLED",
                    "前台确认记录不存在，这一步未执行",
                    false,
                ));
            }
        }
        let run_status: Option<String> = sqlx::query_scalar("SELECT status FROM runs WHERE run_id = ?")
            .bind(&ctx.run_id)
            .fetch_optional(&ctx.pool)
            .await
            .map_err(|error| tool_error("COMPUTER_CONTROL_UNAVAILABLE", format!("读取运行状态失败: {error}"), true))?;
        if !matches!(run_status.as_deref(), Some("dispatching") | Some("running")) {
            let resolved_at = crate::iso_now();
            let _ = sqlx::query(
                "UPDATE computer_confirmations SET status='cancelled', resolved_at=? WHERE id=? AND status='pending'",
            )
            .bind(&resolved_at)
            .bind(&confirmation_id)
            .execute(&ctx.pool)
            .await;
            return Err(tool_error(
                "FOREGROUND_CANCELLED",
                "运行已结束，前台步骤未执行",
                false,
            ));
        }
        if started.elapsed().as_secs() >= timeout_secs {
            let resolved_at = crate::iso_now();
            let _ = sqlx::query(
                "UPDATE computer_confirmations SET status='expired', resolved_at=? WHERE id=? AND status='pending'",
            )
            .bind(&resolved_at)
            .bind(&confirmation_id)
            .execute(&ctx.pool)
            .await;
            return Err(tool_error(
                "FOREGROUND_CONFIRM_TIMEOUT",
                "等待前台确认超时，这一步未执行；请告知用户或改用其他方式",
                false,
            ));
        }
        tokio::time::sleep(Duration::from_millis(120)).await;
    }
}

pub async fn wait_for_control(ctx: &ToolContext) -> Result<(), Error> {
    loop {
        let state = control_state(&ctx.pool, &ctx.run_id)
            .await
            .map_err(|error| tool_error("COMPUTER_CONTROL_UNAVAILABLE", format!("读取电脑操作状态失败: {error}"), true))?;
        if state.stopped {
            return Err(tool_error(
                "COMPUTER_STOPPED",
                "用户已停止本次运行的电脑操作；本次运行内不要再调用电脑工具，继续用其他工具完成，做不到的部分请告诉用户",
                false,
            ));
        }
        if !state.paused {
            return Ok(());
        }
        let run_status: Option<String> = sqlx::query_scalar("SELECT status FROM runs WHERE run_id = ?")
            .bind(&ctx.run_id)
            .fetch_optional(&ctx.pool)
            .await
            .map_err(|error| tool_error("COMPUTER_CONTROL_UNAVAILABLE", format!("读取运行状态失败: {error}"), true))?;
        if !matches!(run_status.as_deref(), Some("dispatching") | Some("running")) {
            return Err(tool_error(
                "COMPUTER_RUN_INACTIVE",
                "运行已结束，电脑操作暂停解除后未执行",
                false,
            ));
        }
        tokio::time::sleep(Duration::from_millis(120)).await;
    }
}

pub async fn pre_execute(ctx: &ToolContext, tool: &str, args: &Value) -> Result<(), Error> {
    wait_for_control(ctx).await?;
    if let Some(message) = check_app_rules(ctx, tool, args)
        .await
        .map_err(|error| tool_error("COMPUTER_CONTROL_UNAVAILABLE", format!("读取电脑操作规则失败: {error}"), true))?
    {
        let text = message
            .strip_prefix("COMPUTER_APP_BLOCKED: ")
            .unwrap_or(&message)
            .to_string();
        return Err(tool_error("COMPUTER_APP_BLOCKED", text, false));
    }
    confirm_foreground(ctx, tool, args).await?;
    wait_for_control(ctx).await?;
    Ok(())
}

/// Auto handoff when a target window exists but is minimized/hidden/on another
/// workspace. On user "continue" we retry the step; on skip we return a clear
/// non-retryable handoff error.
pub async fn handle_visibility_handoff(
    ctx: &ToolContext,
    tool: &str,
    args: &Value,
) -> Result<bool, Error> {
    let action = foreground_action_label(tool, args);
    let prompt = format!(
        "目标窗口当前被最小化、隐藏或在其他工作区，无法执行 {tool}（{action}）。请将目标窗口带到前台并保持可见后点击「已完成并继续」，或点击「跳过」并告知用户手动处理。"
    );
    let answer = match crate::handoff::ask_user_blocking(ctx, &prompt, Vec::new(), None, true).await
    {
        Ok(value) => value,
        Err(error) => {
            let stopped = control_state(&ctx.pool, &ctx.run_id)
                .await
                .map(|state| state.stopped)
                .unwrap_or(false);
            if stopped {
                return Err(tool_error(
                    "COMPUTER_STOPPED",
                    "用户已停止本次运行的电脑操作；本次运行内不要再调用电脑工具",
                    false,
                ));
            }
            return Err(error);
        }
    };
    match answer.get("action").and_then(Value::as_str) {
        Some("continue") => Ok(true),
        Some("skip") => Err(tool_error(
            "COMPUTER_HANDOFF_SKIPPED",
            "用户跳过了人工接管，目标窗口未变为可见；不要重试这一步，请告知用户需要手动把窗口带到前台",
            false,
        )),
        _ => Err(tool_error(
            "COMPUTER_HANDOFF_CANCELLED",
            "人工接管未完成，目标窗口步骤未执行",
            false,
        )),
    }
}

fn value_matches_rule(keys: &[String], app_id: &str) -> bool {
    let rule = app_id.trim().to_ascii_lowercase();
    if rule == "*" {
        return true;
    }
    keys.iter().any(|key| key == &rule)
}

/// Returns an error message when the requested target is denied by the app
/// block/allow rules. Resolution is skipped entirely when no rules exist.
pub async fn check_app_rules(
    ctx: &ToolContext,
    tool: &str,
    args: &Value,
) -> Result<Option<String>, sqlx::Error> {
    let (blocked, allowed) = effective_rules(&ctx.pool).await?;
    if blocked.is_empty() && allowed.is_empty() {
        return Ok(None);
    }
    let obj = args.as_object();
    let explicit_app = obj
        .and_then(|map| map.get("app"))
        .and_then(Value::as_str)
        .map(|value| value.trim().to_ascii_lowercase())
        .filter(|value| !value.is_empty());
    let raw_window_id = obj
        .and_then(|map| map.get("window_id"))
        .and_then(|value| {
            value
                .as_str()
                .map(str::to_string)
                .or_else(|| value.as_i64().map(|id| id.to_string()))
        });
    let title = obj
        .and_then(|map| map.get("title"))
        .and_then(Value::as_str)
        .map(str::to_string);
    let mut target_keys: Vec<String> = Vec::new();
    if let Some(app) = &explicit_app {
        target_keys.push(app.clone());
    }
    let mut element_ids: Vec<String> = Vec::new();
    if let Some(element_id) = obj
        .and_then(|map| map.get("element_id"))
        .and_then(Value::as_str)
    {
        element_ids.push(element_id.to_string());
    }
    if let Some(actions) = obj
        .and_then(|map| map.get("actions"))
        .and_then(Value::as_array)
    {
        for item in actions {
            if let Some(element_id) = item
                .get("elementId")
                .or_else(|| item.get("element_id"))
                .and_then(Value::as_str)
            {
                element_ids.push(element_id.to_string());
            }
        }
    }
    for element_id in &element_ids {
        let keys = crate::a11y::element_target_keys(element_id);
        if keys.is_empty() {
            target_keys.push(element_id.to_ascii_lowercase());
        } else {
            target_keys.extend(keys);
        }
    }
    let has_window_target = raw_window_id.is_some() || title.is_some();
    if has_window_target {
        let target = crate::computer::WindowTarget {
            window_id: raw_window_id.as_deref(),
            title: if raw_window_id.is_none() {
                title.as_deref()
            } else {
                None
            },
            app: if raw_window_id.is_none() {
                explicit_app.as_deref()
            } else {
                None
            },
        };
        match crate::computer::resolve_window_target(target).await {
            Ok(Some(info)) => {
                target_keys.extend(info.target_keys());
                if let Some(pid) = info.pid {
                    target_keys.push(pid.to_string());
                }
            }
            _ => {
                if let Some(id) = &raw_window_id {
                    target_keys.push(id.to_ascii_lowercase());
                }
                if let Some(title) = &title {
                    target_keys.push(title.trim().to_ascii_lowercase());
                }
            }
        }
    }
    if tool == "open_app" {
        if let Some(command) = obj.and_then(|map| map.get("command")).and_then(Value::as_str) {
            let normalized = command.trim().to_ascii_lowercase();
            if !normalized.is_empty() {
                target_keys.push(normalized.clone());
                if let Some(base) = std::path::Path::new(&normalized).file_name().and_then(|v| v.to_str()) {
                    target_keys.push(base.to_string());
                }
            }
        }
    }
    let needs_active_window = matches!(tool, "keys" | "pointer")
        && explicit_app.is_none()
        && !has_window_target;
    if needs_active_window && (!allowed.is_empty() || !blocked.is_empty()) {
        if let Some(info) = crate::computer::active_window_identity().await {
            target_keys.extend(info.target_keys());
            if let Some(pid) = info.pid {
                target_keys.push(pid.to_string());
            }
        }
    }
    target_keys.sort();
    target_keys.dedup();
    if blocked
        .iter()
        .any(|rule| value_matches_rule(&target_keys, rule))
    {
        let labels = if target_keys.is_empty() {
            "当前窗口/应用".to_string()
        } else {
            target_keys.join(", ")
        };
        return Ok(Some(format!(
            "COMPUTER_APP_BLOCKED: 目标应用在禁止操作名单中（{labels}），请换用其他方式或请求用户调整电脑操作规则"
        )));
    }
    if requires_rule_target(tool) && !allowed.is_empty() {
        let allowed_hit = target_keys.iter().any(|key| {
            allowed
                .iter()
                .any(|rule| value_matches_rule(std::slice::from_ref(key), rule))
        });
        if !allowed_hit {
            return Ok(Some(if target_keys.is_empty() {
                "COMPUTER_APP_BLOCKED: 已配置电脑操作允许名单，请用 app/window_id 指定允许的应用后再操作".to_string()
            } else {
                format!(
                    "COMPUTER_APP_BLOCKED: 目标不在电脑操作允许名单中（{}）",
                    target_keys.join(", ")
                )
            }));
        }
    }
    Ok(None)
}

// ─────────────────────────── Step evidence ───────────────────────────

fn truncate_preview(text: &str, max_chars: usize) -> String {
    if text.chars().count() <= max_chars {
        return text.to_string();
    }
    let mut out: String = text.chars().take(max_chars).collect();
    out.push('…');
    out
}

fn sanitize_args(tool: &str, args: &Value) -> String {
    let mut value = args.clone();
    if let Some(object) = value.as_object_mut() {
        if tool == "keys" {
            if let Some(text) = object.get("text").and_then(Value::as_str) {
                object.insert(
                    "text".into(),
                    json!(format!("<redacted {} chars>", text.chars().count())),
                );
            }
        }
        if tool == "ui_action" {
            if object.get("value").and_then(Value::as_str).is_some() {
                object.insert("value".into(), json!("<redacted>"));
            }
            if let Some(actions) = object.get_mut("actions").and_then(Value::as_array_mut) {
                for item in actions {
                    if let Some(map) = item.as_object_mut() {
                        if map.get("value").and_then(Value::as_str).is_some() {
                            map.insert("value".into(), json!("<redacted>"));
                        }
                    }
                }
            }
        }
    }
    let serialized = serde_json::to_string(&value).unwrap_or_else(|_| "{}".into());
    truncate_preview(&serialized, 1800)
}

fn summarize_result(result: &Result<Value, Error>) -> (String, Option<String>) {
    match result {
        Ok(value) => {
            let mut summary = serde_json::Map::new();
            for key in [
                "ok",
                "backend",
                "path",
                "screenshotId",
                "width",
                "height",
                "bytes",
                "action",
                "windowId",
                "chars",
                "exited",
                "exitCode",
                "truncated",
                "total",
                "detectionCount",
                "totalDetections",
            ] {
                if let Some(item) = value.get(key) {
                    summary.insert(key.into(), item.clone());
                }
            }
            if let Some(window) = value.get("window") {
                summary.insert("window".into(), window.clone());
            }
            let serialized =
                serde_json::to_string(&Value::Object(summary)).unwrap_or_else(|_| "{}".into());
            (truncate_preview(&serialized, 1800), None)
        }
        Err(error) => (
            json!({"ok": false, "message": truncate_preview(&error.message, 500)}).to_string(),
            Some(error.code.clone()),
        ),
    }
}

fn action_of(tool: &str, args: &Value) -> Option<String> {
    let obj = args.as_object()?;
    match tool {
        "pointer" => obj.get("action").and_then(Value::as_str).map(str::to_string),
        "ui_action" => obj.get("action").and_then(Value::as_str).map(str::to_string),
        "keys" => {
            if let Some(keys) = obj.get("keys").and_then(Value::as_str) {
                Some(format!("keys:{keys}"))
            } else if let Some(combo) = obj.get("combo").and_then(Value::as_array) {
                let joined = combo
                    .iter()
                    .filter_map(Value::as_str)
                    .collect::<Vec<_>>()
                    .join("+");
                Some(format!("combo:{joined}"))
            } else if obj.get("text").is_some() {
                Some("text".into())
            } else {
                Some("keys".into())
            }
        }
        "screenshot" => Some(if obj.get("window_id").is_some() || obj.get("title").is_some() || obj.get("app").is_some() {
            "window".into()
        } else if obj.get("region").is_some() {
            "region".into()
        } else {
            "display".into()
        }),
        "screen_detect" => Some("detect".into()),
        "ui_tree" => Some("tree".into()),
        "list_apps" => Some("list".into()),
        "open_app" => obj.get("command").and_then(Value::as_str).map(str::to_string),
        "open_file" => Some("open".into()),
        _ => None,
    }
}

pub async fn record_step(
    ctx: &ToolContext,
    tool: &str,
    args: &Value,
    result: &Result<Value, Error>,
    started: Instant,
) {
    if !is_cua_tool(tool) {
        return;
    }
    let obj = args.as_object();
    let app = obj
        .and_then(|map| map.get("app"))
        .and_then(Value::as_str)
        .map(str::to_string)
        .or_else(|| {
            result
                .as_ref()
                .ok()
                .and_then(|value| value.pointer("/window/appId"))
                .and_then(Value::as_str)
                .map(str::to_string)
        });
    let window_id = obj
        .and_then(|map| {
            map.get("window_id").and_then(|value| {
                value
                    .as_str()
                    .map(str::to_string)
                    .or_else(|| value.as_i64().map(|id| id.to_string()))
            })
        })
        .or_else(|| {
            result
                .as_ref()
                .ok()
                .and_then(|value| value.pointer("/window/id"))
                .and_then(Value::as_str)
                .map(str::to_string)
        });
    let window_title = obj
        .and_then(|map| map.get("title"))
        .and_then(Value::as_str)
        .map(str::to_string)
        .or_else(|| {
            result
                .as_ref()
                .ok()
                .and_then(|value| value.pointer("/window/name"))
                .and_then(Value::as_str)
                .map(str::to_string)
        });
    let screenshot_path = if matches!(tool, "screenshot" | "screen_detect") {
        obj.and_then(|map| map.get("path"))
            .and_then(Value::as_str)
            .map(str::to_string)
            .or_else(|| {
                result
                    .as_ref()
                    .ok()
                    .and_then(|value| value.get("path"))
                    .and_then(Value::as_str)
                    .map(str::to_string)
            })
    } else {
        None
    };
    let action = action_of(tool, args);
    let (result_preview, error_code) = summarize_result(result);
    let status = match result {
        Ok(_) => "ok",
        Err(error) if matches!(error.code.as_str(), "COMPUTER_STOPPED" | "COMPUTER_APP_BLOCKED") => "blocked",
        Err(_) => "failed",
    };
    let args_preview = sanitize_args(tool, args);
    let duration_ms = started.elapsed().as_millis().min(i64::MAX as u128) as i64;
    let now = crate::iso_now();
    let _ = sqlx::query(
        "INSERT INTO computer_steps(id, run_id, session_id, tool, action, app, window_id, \
         window_title, status, error_code, args_preview, result_preview, screenshot_path, \
         duration_ms, created_at) VALUES(?,?,?,?,?,?,?,?,?,?,?,?,?,?,?)",
    )
    .bind(new_id("cstep"))
    .bind(&ctx.run_id)
    .bind(&ctx.session_id)
    .bind(tool)
    .bind(&action)
    .bind(&app)
    .bind(&window_id)
    .bind(&window_title)
    .bind(status)
    .bind(&error_code)
    .bind(&args_preview)
    .bind(&result_preview)
    .bind(&screenshot_path)
    .bind(duration_ms)
    .bind(now)
    .execute(&ctx.pool)
    .await;
}

fn step_from_row(row: &sqlx::sqlite::SqliteRow) -> Value {
    let args_preview: String = row.try_get("args_preview").unwrap_or_else(|_| "{}".into());
    let result_preview: String = row.try_get("result_preview").unwrap_or_else(|_| "{}".into());
    json!({
        "id": row.try_get::<String, _>("id").unwrap_or_default(),
        "runId": row.try_get::<String, _>("run_id").unwrap_or_default(),
        "sessionId": row.try_get::<String, _>("session_id").unwrap_or_default(),
        "tool": row.try_get::<String, _>("tool").unwrap_or_default(),
        "action": row.try_get::<Option<String>, _>("action").unwrap_or_default(),
        "app": row.try_get::<Option<String>, _>("app").unwrap_or_default(),
        "windowId": row.try_get::<Option<String>, _>("window_id").unwrap_or_default(),
        "windowTitle": row.try_get::<Option<String>, _>("window_title").unwrap_or_default(),
        "status": row.try_get::<String, _>("status").unwrap_or_default(),
        "errorCode": row.try_get::<Option<String>, _>("error_code").unwrap_or_default(),
        "argsPreview": args_preview,
        "resultPreview": result_preview,
        "screenshotPath": row.try_get::<Option<String>, _>("screenshot_path").unwrap_or_default(),
        "durationMs": row.try_get::<i64, _>("duration_ms").unwrap_or(0),
        "createdAt": row.try_get::<String, _>("created_at").unwrap_or_default(),
    })
}

pub async fn list_steps(
    pool: &SqlitePool,
    run_id: Option<&str>,
    session_id: Option<&str>,
    limit: usize,
) -> Result<Vec<Value>, sqlx::Error> {
    let limit = limit.clamp(1, 200) as i64;
    let rows = match (run_id.filter(|v| !v.is_empty()), session_id.filter(|v| !v.is_empty())) {
        (Some(run_id), _) => {
            sqlx::query(
                "SELECT * FROM computer_steps WHERE run_id = ? ORDER BY created_at DESC, rowid DESC LIMIT ?",
            )
            .bind(run_id)
            .bind(limit)
            .fetch_all(pool)
            .await?
        }
        (None, Some(session_id)) => {
            sqlx::query(
                "SELECT * FROM computer_steps WHERE session_id = ? ORDER BY created_at DESC, rowid DESC LIMIT ?",
            )
            .bind(session_id)
            .bind(limit)
            .fetch_all(pool)
            .await?
        }
        (None, None) => {
            sqlx::query(
                "SELECT * FROM computer_steps ORDER BY created_at DESC, rowid DESC LIMIT ?",
            )
            .bind(limit)
            .fetch_all(pool)
            .await?
        }
    };
    Ok(rows.iter().map(step_from_row).collect())
}

pub async fn session_steps(pool: &SqlitePool, session_id: &str, limit: usize) -> Result<Vec<Value>, sqlx::Error> {
    let mut steps = list_steps(pool, None, Some(session_id), limit).await?;
    steps.reverse();
    Ok(steps)
}

// ─────────────────────────── HTTP API ───────────────────────────

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct StepsQuery {
    run_id: Option<String>,
    session_id: Option<String>,
    limit: Option<u32>,
}

async fn list_steps_handler(
    State(state): State<AppState>,
    Query(query): Query<StepsQuery>,
) -> Result<Json<Value>, AppError> {
    let limit = query.limit.unwrap_or(50).clamp(1, 200) as usize;
    let steps = list_steps(
        &state.inner.pool,
        query.run_id.as_deref(),
        query.session_id.as_deref(),
        limit,
    )
    .await
    .map_err(|error| db_error("list computer steps", error))?;
    Ok(Json(json!({"steps": steps})))
}

async fn run_steps_handler(
    State(state): State<AppState>,
    Path(id): Path<String>,
) -> Result<Json<Value>, AppError> {
    let exists: Option<String> = sqlx::query_scalar("SELECT run_id FROM runs WHERE run_id = ?")
        .bind(&id)
        .fetch_optional(&state.inner.pool)
        .await
        .map_err(|error| db_error("load run", error))?;
    if exists.is_none() {
        return Err(AppError::not_found("RUN_NOT_FOUND", "运行不存在"));
    }
    let steps = list_steps(&state.inner.pool, Some(&id), None, 100)
        .await
        .map_err(|error| db_error("list computer steps", error))?;
    Ok(Json(json!({"runId": id, "steps": steps})))
}

#[derive(Deserialize, Default)]
struct ReasonInput {
    #[serde(default)]
    reason: Option<String>,
}

async fn ensure_run_exists(state: &AppState, id: &str) -> Result<(), AppError> {
    let exists: Option<String> = sqlx::query_scalar("SELECT run_id FROM runs WHERE run_id = ?")
        .bind(id)
        .fetch_optional(&state.inner.pool)
        .await
        .map_err(|error| db_error("load run", error))?;
    if exists.is_none() {
        return Err(AppError::not_found("RUN_NOT_FOUND", "运行不存在"));
    }
    Ok(())
}

async fn control_handler(
    State(state): State<AppState>,
    Path(id): Path<String>,
) -> Result<Json<Value>, AppError> {
    ensure_run_exists(&state, &id).await?;
    let control = control_state(&state.inner.pool, &id)
        .await
        .map_err(|error| db_error("load computer control", error))?;
    Ok(Json(json!({"runId": id, "control": control.to_json()})))
}

async fn stop_run_handler(
    State(state): State<AppState>,
    Path(id): Path<String>,
    Json(input): Json<ReasonInput>,
) -> Result<Json<Value>, AppError> {
    ensure_run_exists(&state, &id).await?;
    let reason = input
        .reason
        .as_deref()
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .unwrap_or("用户停止本次运行的电脑操作")
        .to_string();
    let stopped_at = mark_run_stopped(&state.inner.pool, &id, &reason, "user")
        .await
        .map_err(|error| db_error("stop computer run", error))?;
    let control = control_state(&state.inner.pool, &id)
        .await
        .map_err(|error| db_error("load computer control", error))?;
    Ok(Json(json!({
        "ok": true,
        "runId": id,
        "stopped": true,
        "stoppedAt": stopped_at,
        "control": control.to_json(),
    })))
}

async fn pause_run_handler(
    State(state): State<AppState>,
    Path(id): Path<String>,
    Json(input): Json<ReasonInput>,
) -> Result<Json<Value>, AppError> {
    ensure_run_exists(&state, &id).await?;
    let reason = input
        .reason
        .as_deref()
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .unwrap_or("用户暂停本次运行的电脑操作");
    let control = pause_run(&state.inner.pool, &id, reason, "user")
        .await
        .map_err(|error| db_error("pause computer run", error))?;
    Ok(Json(json!({"ok": true, "runId": id, "paused": true, "control": control.to_json()})))
}

async fn resume_run_handler(
    State(state): State<AppState>,
    Path(id): Path<String>,
) -> Result<Json<Value>, AppError> {
    ensure_run_exists(&state, &id).await?;
    let control = resume_run(&state.inner.pool, &id, "user")
        .await
        .map_err(|error| db_error("resume computer run", error))?;
    Ok(Json(json!({"ok": true, "runId": id, "paused": false, "control": control.to_json()})))
}

#[derive(Deserialize, Default)]
struct ForegroundInput {
    #[serde(default)]
    mode: Option<String>,
    #[serde(default)]
    decision: Option<String>,
}

async fn set_foreground_handler(
    State(state): State<AppState>,
    Path(id): Path<String>,
    Json(input): Json<ForegroundInput>,
) -> Result<Json<Value>, AppError> {
    ensure_run_exists(&state, &id).await?;
    let raw = input
        .mode
        .or(input.decision)
        .unwrap_or_else(|| "ask".to_string());
    let normalized = raw.trim().to_ascii_lowercase();
    let mode = match normalized.as_str() {
        "allow_run" | "allow" => Some("allow_run"),
        "ask" | "reset" | "auto" => None,
        _ => {
            return Err(AppError::bad_request(
                "INVALID_FOREGROUND_MODE",
                "mode/decision 只能是 allow_run 或 ask",
            ))
        }
    };
    let control = set_foreground_mode(&state.inner.pool, &id, mode, "user")
        .await
        .map_err(|error| db_error("set foreground mode", error))?;
    Ok(Json(json!({"ok": true, "runId": id, "control": control.to_json()})))
}

#[derive(Deserialize)]
struct ResolveConfirmationInput {
    decision: String,
}

async fn resolve_confirmation_handler(
    State(state): State<AppState>,
    Path(id): Path<String>,
    Json(input): Json<ResolveConfirmationInput>,
) -> Result<Json<Value>, AppError> {
    let existing = get_confirmation(&state.inner.pool, &id)
        .await
        .map_err(|error| db_error("load confirmation", error))?
        .ok_or_else(|| AppError::not_found("CONFIRMATION_NOT_FOUND", "前台确认不存在"))?;
    if existing.get("status").and_then(Value::as_str) != Some("pending") {
        return Err(AppError::conflict(
            "CONFIRMATION_CLOSED",
            "前台确认已处理或已过期",
        ));
    }
    let decision = input.decision.trim().to_ascii_lowercase();
    if !matches!(decision.as_str(), "allow" | "allow_run" | "allow_app" | "skip") {
        return Err(AppError::bad_request(
            "INVALID_CONFIRMATION_DECISION",
            "decision 只能是 allow、allow_run、allow_app 或 skip",
        ));
    }
    if decision == "allow_app"
        && existing
            .get("app")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|value| !value.is_empty())
            .is_none()
    {
        return Err(AppError::bad_request(
            "FOREGROUND_APP_REQUIRED",
            "allow_app 需要本次前台确认包含目标应用",
        ));
    }
    let confirmation = resolve_confirmation(&state.inner.pool, &id, &decision, "user")
        .await
        .map_err(|error| db_error("resolve confirmation", error))?
        .ok_or_else(|| AppError::not_found("CONFIRMATION_NOT_FOUND", "前台确认不存在"))?;
    let run_id = confirmation
        .get("runId")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string();
    let control = control_state(&state.inner.pool, &run_id)
        .await
        .map_err(|error| db_error("load computer control", error))?;
    Ok(Json(json!({
        "ok": true,
        "confirmation": confirmation,
        "control": control.to_json(),
    })))
}

async fn emergency_stop_handler(
    State(state): State<AppState>,
    Json(input): Json<ReasonInput>,
) -> Result<Json<Value>, AppError> {
    let reason = input
        .reason
        .as_deref()
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .unwrap_or("用户急停全部电脑操作");
    let stopped = emergency_stop_all(&state.inner.pool, reason, "user")
        .await
        .map_err(|error| db_error("emergency stop computer runs", error))?;
    Ok(Json(json!({
        "ok": true,
        "stoppedRunIds": stopped,
        "stoppedCount": stopped.len(),
    })))
}

async fn list_rules_handler(State(state): State<AppState>) -> Result<Json<Value>, AppError> {
    let rules = list_rules(&state.inner.pool)
        .await
        .map_err(|error| db_error("list computer rules", error))?;
    let rules: Vec<Value> = rules.iter().map(AppRule::to_json).collect();
    let (blocked, allowed) = effective_rules(&state.inner.pool)
        .await
        .map_err(|error| db_error("effective computer rules", error))?;
    Ok(Json(json!({
        "rules": rules,
        "blockedApps": blocked,
        "allowedApps": allowed,
        "env": {
            "blockedApps": env_blocked_apps(),
            "allowedApps": env_allowed_apps(),
        }
    })))
}

#[derive(Deserialize)]
struct RuleInput {
    mode: String,
}

async fn set_rule_handler(
    State(state): State<AppState>,
    Path(app_id): Path<String>,
    Json(input): Json<RuleInput>,
) -> Result<Json<Value>, AppError> {
    let app_id = app_id.trim().to_ascii_lowercase();
    if app_id.is_empty() || app_id.len() > 128 {
        return Err(AppError::bad_request(
            "INVALID_COMPUTER_RULE",
            "appId 长度需在 1–128 之间",
        ));
    }
    let mode = input.mode.trim().to_ascii_lowercase();
    if !matches!(mode.as_str(), "blocked" | "allowed") {
        return Err(AppError::bad_request(
            "INVALID_COMPUTER_RULE",
            "mode 只能是 blocked 或 allowed",
        ));
    }
    let rule = set_rule(&state.inner.pool, &app_id, &mode)
        .await
        .map_err(|error| db_error("save computer rule", error))?;
    Ok(Json(json!({"rule": rule.to_json()})))
}

async fn delete_rule_handler(
    State(state): State<AppState>,
    Path(app_id): Path<String>,
) -> Result<Json<Value>, AppError> {
    let deleted = delete_rule(&state.inner.pool, &app_id)
        .await
        .map_err(|error| db_error("delete computer rule", error))?;
    if !deleted {
        return Err(AppError::not_found("COMPUTER_RULE_NOT_FOUND", "应用规则不存在"));
    }
    Ok(Json(json!({"ok": true})))
}

async fn computer_status_handler(State(state): State<AppState>) -> Result<Json<Value>, AppError> {
    let (blocked, allowed) = effective_rules(&state.inner.pool)
        .await
        .map_err(|error| db_error("effective computer rules", error))?;
    let backends = crate::computer::detect_backends();
    Ok(Json(json!({
        "backends": backends,
        "blockedApps": blocked,
        "allowedApps": allowed,
        "screenshotTtlSeconds": 300,
        "screenshotRetentionSeconds": screenshot_retention_secs(),
        "visionDetection": crate::vision::status_json(),
        "controls": {
            "stopPerRun": true,
            "pauseResume": true,
            "foregroundConfirm": true,
            "emergencyStopAll": true,
            "appRules": true,
            "stepLog": true,
        }
    })))
}

pub fn routes() -> Router<AppState> {
    Router::new()
        .route("/api/computer/status", get(computer_status_handler))
        .route("/api/computer/steps", get(list_steps_handler))
        .route("/api/computer/app-rules", get(list_rules_handler))
        .route(
            "/api/computer/app-rules/{app_id}",
            put(set_rule_handler).delete(delete_rule_handler),
        )
        .route("/api/runs/{id}/computer/stop", post(stop_run_handler))
        .route("/api/runs/{id}/computer/control", get(control_handler))
        .route("/api/runs/{id}/computer/pause", post(pause_run_handler))
        .route("/api/runs/{id}/computer/resume", post(resume_run_handler))
        .route(
            "/api/runs/{id}/computer/foreground",
            post(set_foreground_handler),
        )
        .route(
            "/api/computer/confirmations/{id}/resolve",
            post(resolve_confirmation_handler),
        )
        .route(
            "/api/computer/emergency-stop",
            post(emergency_stop_handler),
        )
        .route("/api/runs/{id}/computer-steps", get(run_steps_handler))
}
