use serde_json::{json, Value};
use sqlx::sqlite::SqlitePool;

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
pub(super) fn requires_rule_target(name: &str) -> bool {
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
    crate::database::ensure_column(pool, "computer_control", "paused", "INTEGER NOT NULL DEFAULT 0").await?;
    crate::database::ensure_column(pool, "computer_control", "paused_at", "TEXT").await?;
    crate::database::ensure_column(pool, "computer_control", "foreground_mode", "TEXT").await?;
    crate::database::ensure_column(pool, "computer_control", "activity_state", "TEXT").await?;
    crate::database::ensure_column(pool, "computer_control", "activity_at", "TEXT").await?;
    Ok(())
}

#[derive(Clone, Debug)]
pub struct AppRule {
    pub app_id: String,
    pub mode: String,
    pub updated_at: String,
}

impl AppRule {
    pub(super) fn to_json(&self) -> Value {
        json!({"appId": self.app_id, "mode": self.mode, "updatedAt": self.updated_at})
    }
}
