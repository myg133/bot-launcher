use crate::cua::rules::check_app_rules;
use crate::tools::{tool_error, ToolContext};
use crate::new_id;
use agent_sidecar_contracts::Error;
use serde_json::{json, Value};
use sqlx::sqlite::SqlitePool;
use sqlx::Row;
use std::sync::{LazyLock, Mutex};
use std::time::{Duration, Instant};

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

pub(super) async fn mark_run_stopped(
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
