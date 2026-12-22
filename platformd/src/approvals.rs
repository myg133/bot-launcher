//! Tool approval queue, persistent grants, and audit log.
//!
//! The sidecar callback contract requires a synchronous `tool_result`, so a
//! pending approval cannot block the HTTP callback (sidecar times out after a
//! few seconds). Instead, gated tool calls return `APPROVAL_REQUIRED` with an
//! approval id; after the user approves, the engine retries the logical tool
//! call with a new `callbackId` and the platform consumes the approval/grant.

use serde::Serialize;
use serde_json::{json, Value};
use sqlx::sqlite::SqlitePool;
use sqlx::Row;
use uuid::Uuid;

use crate::crypto::sha256_hex;
use crate::helpers::iso_now;

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ApprovalRow {
    pub id: String,
    pub run_id: String,
    pub session_id: String,
    pub bot_id: String,
    pub tool_name: String,
    pub args: Value,
    pub args_hash: String,
    pub callback_id: Option<String>,
    pub status: String,
    pub remember_scope: Option<String>,
    pub note: Option<String>,
    pub created_at: String,
    pub decided_at: Option<String>,
    pub consumed_at: Option<String>,
    pub followup_run_id: Option<String>,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct GrantRow {
    pub id: String,
    pub scope: String,
    pub scope_id: String,
    pub tool_name: String,
    pub created_at: String,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AuditRow {
    pub id: i64,
    pub created_at: String,
    pub category: String,
    pub action: String,
    pub actor: String,
    pub session_id: Option<String>,
    pub run_id: Option<String>,
    pub tool_name: Option<String>,
    pub approval_id: Option<String>,
    pub detail: Value,
}

pub enum GateOutcome {
    Allowed { via: &'static str, grant_id: Option<String> },
    ApprovalRequired { approval: ApprovalRow, created: bool },
    Denied { approval_id: String },
}

pub enum DecideError {
    NotFound,
    AlreadyDecided(String),
    Expired(String),
    InvalidScope,
    InvalidForegroundScope,
    FreshApprovalRequired,
    Db(sqlx::Error),
}

impl From<sqlx::Error> for DecideError {
    fn from(error: sqlx::Error) -> Self {
        DecideError::Db(error)
    }
}

pub fn args_hash(args: &Value) -> String {
    let canonical = serde_json::to_string(args).unwrap_or_else(|_| "null".into());
    sha256_hex(canonical.as_bytes())
}

pub async fn migrate(pool: &SqlitePool) -> Result<(), sqlx::Error> {
    let statements = [
        "CREATE TABLE IF NOT EXISTS approvals(\
            id TEXT PRIMARY KEY, run_id TEXT NOT NULL, session_id TEXT NOT NULL,\
            bot_id TEXT NOT NULL DEFAULT 'pi', tool_name TEXT NOT NULL,\
            args_json TEXT NOT NULL, args_hash TEXT NOT NULL, callback_id TEXT,\
            status TEXT NOT NULL DEFAULT 'pending', remember_scope TEXT, note TEXT,\
            created_at TEXT NOT NULL, decided_at TEXT, consumed_at TEXT, followup_run_id TEXT)",
        "CREATE INDEX IF NOT EXISTS idx_approvals_run ON approvals(run_id, status)",
        "CREATE INDEX IF NOT EXISTS idx_approvals_session ON approvals(session_id, created_at)",
        "CREATE UNIQUE INDEX IF NOT EXISTS idx_approvals_pending_dedupe \
         ON approvals(run_id, tool_name, args_hash) WHERE status = 'pending'",
        "CREATE TABLE IF NOT EXISTS tool_grants(\
            id TEXT PRIMARY KEY, scope TEXT NOT NULL, scope_id TEXT NOT NULL,\
            tool_name TEXT NOT NULL, created_at TEXT NOT NULL,\
            UNIQUE(scope, scope_id, tool_name))",
        "CREATE INDEX IF NOT EXISTS idx_tool_grants_tool ON tool_grants(tool_name)",
        "CREATE TABLE IF NOT EXISTS audit_log(\
            id INTEGER PRIMARY KEY AUTOINCREMENT, created_at TEXT NOT NULL,\
            category TEXT NOT NULL, action TEXT NOT NULL, actor TEXT NOT NULL DEFAULT 'platform',\
            session_id TEXT, run_id TEXT, tool_name TEXT, approval_id TEXT,\
            detail_json TEXT NOT NULL DEFAULT '{}')",
        "CREATE INDEX IF NOT EXISTS idx_audit_created ON audit_log(created_at, id)",
        "CREATE INDEX IF NOT EXISTS idx_audit_session ON audit_log(session_id, id)",
    ];
    for statement in statements {
        sqlx::query(statement).execute(pool).await?;
    }
    let columns = sqlx::query("PRAGMA table_info(approvals)").fetch_all(pool).await?;
    let has_followup = columns.iter().any(|row| {
        row.try_get::<String, _>("name")
            .map(|name| name == "followup_run_id")
            .unwrap_or(false)
    });
    if !has_followup {
        sqlx::query("ALTER TABLE approvals ADD COLUMN followup_run_id TEXT")
            .execute(pool)
            .await?;
    }
    Ok(())
}

fn approval_from_row(row: &sqlx::sqlite::SqliteRow) -> Result<ApprovalRow, sqlx::Error> {
    let args_json: String = row.try_get("args_json")?;
    Ok(ApprovalRow {
        id: row.try_get("id")?,
        run_id: row.try_get("run_id")?,
        session_id: row.try_get("session_id")?,
        bot_id: row.try_get("bot_id")?,
        tool_name: row.try_get("tool_name")?,
        args: serde_json::from_str(&args_json).unwrap_or(Value::Null),
        args_hash: row.try_get("args_hash")?,
        callback_id: row.try_get("callback_id")?,
        status: row.try_get("status")?,
        remember_scope: row.try_get("remember_scope")?,
        note: row.try_get("note")?,
        created_at: row.try_get("created_at")?,
        decided_at: row.try_get("decided_at")?,
        consumed_at: row.try_get("consumed_at")?,
        followup_run_id: row.try_get("followup_run_id")?,
    })
}

fn grant_from_row(row: &sqlx::sqlite::SqliteRow) -> Result<GrantRow, sqlx::Error> {
    Ok(GrantRow {
        id: row.try_get("id")?,
        scope: row.try_get("scope")?,
        scope_id: row.try_get("scope_id")?,
        tool_name: row.try_get("tool_name")?,
        created_at: row.try_get("created_at")?,
    })
}

fn audit_from_row(row: &sqlx::sqlite::SqliteRow) -> Result<AuditRow, sqlx::Error> {
    let detail_json: String = row.try_get("detail_json")?;
    Ok(AuditRow {
        id: row.try_get("id")?,
        created_at: row.try_get("created_at")?,
        category: row.try_get("category")?,
        action: row.try_get("action")?,
        actor: row.try_get("actor")?,
        session_id: row.try_get("session_id")?,
        run_id: row.try_get("run_id")?,
        tool_name: row.try_get("tool_name")?,
        approval_id: row.try_get("approval_id")?,
        detail: serde_json::from_str(&detail_json).unwrap_or(json!({})),
    })
}

#[allow(clippy::too_many_arguments)]
pub async fn record_audit(
    pool: &SqlitePool,
    category: &str,
    action: &str,
    actor: &str,
    session_id: Option<&str>,
    run_id: Option<&str>,
    tool_name: Option<&str>,
    approval_id: Option<&str>,
    detail: Value,
) -> Result<(), sqlx::Error> {
    let detail_json = serde_json::to_string(&detail).unwrap_or_else(|_| "{}".into());
    sqlx::query(
        "INSERT INTO audit_log(created_at, category, action, actor, session_id, run_id, \
         tool_name, approval_id, detail_json) VALUES(?,?,?,?,?,?,?,?,?)",
    )
    .bind(iso_now())
    .bind(category)
    .bind(action)
    .bind(actor)
    .bind(session_id)
    .bind(run_id)
    .bind(tool_name)
    .bind(approval_id)
    .bind(detail_json)
    .execute(pool)
    .await?;
    Ok(())
}

pub async fn get_approval(pool: &SqlitePool, id: &str) -> Result<Option<ApprovalRow>, sqlx::Error> {
    let row = sqlx::query("SELECT * FROM approvals WHERE id = ?")
        .bind(id)
        .fetch_optional(pool)
        .await?;
    row.as_ref().map(approval_from_row).transpose()
}

pub async fn expire_stale(pool: &SqlitePool) -> Result<usize, sqlx::Error> {
    let rows = sqlx::query(
        "SELECT id, run_id, session_id, tool_name FROM approvals \
         WHERE status = 'pending' AND (\
           run_id NOT IN (SELECT run_id FROM runs) \
           OR run_id IN (SELECT run_id FROM runs WHERE status = 'cancelled')\
         )",
    )
    .fetch_all(pool)
    .await?;
    let now = iso_now();
    let mut count = 0;
    for row in rows {
        let id: String = row.try_get("id")?;
        let run_id: String = row.try_get("run_id")?;
        let session_id: String = row.try_get("session_id")?;
        let tool_name: String = row.try_get("tool_name")?;
        let result = sqlx::query(
            "UPDATE approvals SET status = 'expired', decided_at = ? \
             WHERE id = ? AND status = 'pending'",
        )
        .bind(&now)
        .bind(&id)
        .execute(pool)
        .await?;
        if result.rows_affected() > 0 {
            count += 1;
            let _ = record_audit(
                pool,
                "approval",
                "expired",
                "platform",
                Some(&session_id),
                Some(&run_id),
                Some(&tool_name),
                Some(&id),
                json!({"reason": "run_terminal"}),
            )
            .await;
        }
    }
    Ok(count)
}

pub async fn expire_for_run(
    pool: &SqlitePool,
    run_id: &str,
    reason: &str,
) -> Result<usize, sqlx::Error> {
    let rows = sqlx::query(
        "SELECT id, session_id, tool_name FROM approvals WHERE run_id = ? AND status = 'pending'",
    )
    .bind(run_id)
    .fetch_all(pool)
    .await?;
    let now = iso_now();
    let mut count = 0;
    for row in rows {
        let id: String = row.try_get("id")?;
        let session_id: String = row.try_get("session_id")?;
        let tool_name: String = row.try_get("tool_name")?;
        let result = sqlx::query(
            "UPDATE approvals SET status = 'expired', decided_at = ? \
             WHERE id = ? AND status = 'pending'",
        )
        .bind(&now)
        .bind(&id)
        .execute(pool)
        .await?;
        if result.rows_affected() > 0 {
            count += 1;
            let _ = record_audit(
                pool,
                "approval",
                "expired",
                "platform",
                Some(&session_id),
                Some(run_id),
                Some(&tool_name),
                Some(&id),
                json!({"reason": reason}),
            )
            .await;
        }
    }
    Ok(count)
}

pub async fn list_approvals(
    pool: &SqlitePool,
    status: Option<&str>,
    session_id: Option<&str>,
    run_id: Option<&str>,
    limit: i64,
) -> Result<Vec<ApprovalRow>, sqlx::Error> {
    let _ = expire_stale(pool).await;
    let status = status.unwrap_or("");
    let session_id = session_id.unwrap_or("");
    let run_id = run_id.unwrap_or("");
    let limit = limit.clamp(1, 500);
    let rows = sqlx::query(
        "SELECT * FROM approvals \
         WHERE (? = '' OR status = ?) AND (? = '' OR session_id = ?) AND (? = '' OR run_id = ?) \
         ORDER BY created_at DESC, rowid DESC LIMIT ?",
    )
    .bind(status)
    .bind(status)
    .bind(session_id)
    .bind(session_id)
    .bind(run_id)
    .bind(run_id)
    .bind(limit)
    .fetch_all(pool)
    .await?;
    rows.iter().map(approval_from_row).collect()
}

pub async fn set_followup_run(
    pool: &SqlitePool,
    approval_id: &str,
    run_id: &str,
) -> Result<bool, sqlx::Error> {
    let result = sqlx::query(
        "UPDATE approvals SET followup_run_id = ? WHERE id = ? AND followup_run_id IS NULL",
    )
    .bind(run_id)
    .bind(approval_id)
    .execute(pool)
    .await?;
    Ok(result.rows_affected() > 0)
}

pub async fn tool_retried_since(
    pool: &SqlitePool,
    session_id: &str,
    run_id: &str,
    tool_name: &str,
    since: &str,
) -> Result<bool, sqlx::Error> {
    let row = sqlx::query(
        "SELECT 1 FROM audit_log \
         WHERE session_id = ? AND run_id = ? AND tool_name = ? AND category = 'tool' \
           AND action IN ('auto_allowed', 'executed', 'failed') AND created_at >= ? \
         LIMIT 1",
    )
    .bind(session_id)
    .bind(run_id)
    .bind(tool_name)
    .bind(since)
    .fetch_optional(pool)
    .await?;
    Ok(row.is_some())
}

pub async fn list_grants(pool: &SqlitePool) -> Result<Vec<GrantRow>, sqlx::Error> {
    let rows = sqlx::query("SELECT * FROM tool_grants ORDER BY created_at DESC, rowid DESC")
        .fetch_all(pool)
        .await?;
    rows.iter().map(grant_from_row).collect()
}

pub async fn revoke_grant(pool: &SqlitePool, id: &str) -> Result<Option<GrantRow>, sqlx::Error> {
    let row = sqlx::query("SELECT * FROM tool_grants WHERE id = ?")
        .bind(id)
        .fetch_optional(pool)
        .await?;
    let Some(row) = row else {
        return Ok(None);
    };
    let grant = grant_from_row(&row)?;
    sqlx::query("DELETE FROM tool_grants WHERE id = ?")
        .bind(id)
        .execute(pool)
        .await?;
    Ok(Some(grant))
}

pub async fn authorize(
    pool: &SqlitePool,
    run_id: &str,
    session_id: &str,
    bot_id: &str,
    tool_name: &str,
    args: &Value,
    callback_id: Option<&str>,
) -> Result<GateOutcome, sqlx::Error> {
    authorize_inner(
        pool,
        run_id,
        session_id,
        bot_id,
        tool_name,
        args,
        callback_id,
        true,
    )
    .await
}

/// Sensitive settings changes require fresh approval for the exact patch.
/// Persistent session/bot/global grants are intentionally ignored.
pub async fn authorize_fresh(
    pool: &SqlitePool,
    run_id: &str,
    session_id: &str,
    bot_id: &str,
    tool_name: &str,
    args: &Value,
    callback_id: Option<&str>,
) -> Result<GateOutcome, sqlx::Error> {
    authorize_inner(
        pool,
        run_id,
        session_id,
        bot_id,
        tool_name,
        args,
        callback_id,
        false,
    )
    .await
}

#[allow(clippy::too_many_arguments)]
async fn authorize_inner(
    pool: &SqlitePool,
    run_id: &str,
    session_id: &str,
    bot_id: &str,
    tool_name: &str,
    args: &Value,
    callback_id: Option<&str>,
    allow_persistent_grants: bool,
) -> Result<GateOutcome, sqlx::Error> {
    let _ = expire_stale(pool).await;
    let hash = args_hash(args);

    // 1. Consume an approved one-time decision for the same logical call. Match by
    // session so an approval granted right before a follow-up run still applies.
    let once = sqlx::query(
        "SELECT * FROM approvals \
         WHERE session_id = ? AND tool_name = ? AND args_hash = ? AND status = 'approved' \
           AND remember_scope = 'once' AND consumed_at IS NULL \
         ORDER BY decided_at DESC LIMIT 1",
    )
    .bind(session_id)
    .bind(tool_name)
    .bind(&hash)
    .fetch_optional(pool)
    .await?;
    if let Some(row) = once {
        let approval = approval_from_row(&row)?;
        let now = iso_now();
        let updated = sqlx::query(
            "UPDATE approvals SET consumed_at = ? WHERE id = ? AND consumed_at IS NULL",
        )
        .bind(&now)
        .bind(&approval.id)
        .execute(pool)
        .await?;
        if updated.rows_affected() > 0 {
            let _ = record_audit(
                pool,
                "approval",
                "consumed",
                "platform",
                Some(session_id),
                Some(run_id),
                Some(tool_name),
                Some(&approval.id),
                json!({"scope": "once"}),
            )
            .await;
            return Ok(GateOutcome::Allowed {
                via: "approval_once",
                grant_id: None,
            });
        }
    }

    // 2. Persistent grant by session / bot / global scope (not used for
    // sensitive settings changes).
    if allow_persistent_grants {
        let grant = sqlx::query(
            "SELECT * FROM tool_grants WHERE tool_name = ? AND (\
               scope = 'global' OR (scope = 'session' AND scope_id = ?) OR (scope = 'bot' AND scope_id = ?)\
             ) ORDER BY CASE scope WHEN 'global' THEN 0 WHEN 'bot' THEN 1 ELSE 2 END LIMIT 1",
        )
        .bind(tool_name)
        .bind(session_id)
        .bind(bot_id)
        .fetch_optional(pool)
        .await?;
        if let Some(row) = grant {
            let grant = grant_from_row(&row)?;
            let via = match grant.scope.as_str() {
                "global" => "grant_global",
                "bot" => "grant_bot",
                _ => "grant_session",
            };
            return Ok(GateOutcome::Allowed {
                via,
                grant_id: Some(grant.id),
            });
        }
    }

    // 3. Explicit denial for the same logical call in this run.
    let denied = sqlx::query(
        "SELECT * FROM approvals WHERE run_id = ? AND tool_name = ? AND args_hash = ? \
         AND status = 'denied' ORDER BY decided_at DESC LIMIT 1",
    )
    .bind(run_id)
    .bind(tool_name)
    .bind(&hash)
    .fetch_optional(pool)
    .await?;
    if let Some(row) = denied {
        let approval = approval_from_row(&row)?;
        return Ok(GateOutcome::Denied {
            approval_id: approval.id,
        });
    }

    // 4. Reuse pending request, or create a new one.
    let pending = sqlx::query(
        "SELECT * FROM approvals WHERE run_id = ? AND tool_name = ? AND args_hash = ? \
         AND status = 'pending' LIMIT 1",
    )
    .bind(run_id)
    .bind(tool_name)
    .bind(&hash)
    .fetch_optional(pool)
    .await?;
    if let Some(row) = pending {
        return Ok(GateOutcome::ApprovalRequired {
            approval: approval_from_row(&row)?,
            created: false,
        });
    }

    let id = format!("apr_{}", Uuid::new_v4().simple());
    let now = iso_now();
    let args_json = serde_json::to_string(args).unwrap_or_else(|_| "null".into());
    let insert = sqlx::query(
        "INSERT INTO approvals(id, run_id, session_id, bot_id, tool_name, args_json, \
         args_hash, callback_id, status, created_at) VALUES(?,?,?,?,?,?,?,?,?,?)",
    )
    .bind(&id)
    .bind(run_id)
    .bind(session_id)
    .bind(bot_id)
    .bind(tool_name)
    .bind(&args_json)
    .bind(&hash)
    .bind(callback_id)
    .bind("pending")
    .bind(&now)
    .execute(pool)
    .await;
    match insert {
        Ok(_) => {
            let approval = get_approval(pool, &id)
                .await?
                .ok_or(sqlx::Error::RowNotFound)?;
            Ok(GateOutcome::ApprovalRequired {
                approval,
                created: true,
            })
        }
        Err(error) if error.to_string().contains("UNIQUE constraint failed") => {
            let row = sqlx::query(
                "SELECT * FROM approvals WHERE run_id = ? AND tool_name = ? AND args_hash = ? \
                 AND status = 'pending' LIMIT 1",
            )
            .bind(run_id)
            .bind(tool_name)
            .bind(&hash)
            .fetch_optional(pool)
            .await?
            .ok_or(sqlx::Error::RowNotFound)?;
            Ok(GateOutcome::ApprovalRequired {
                approval: approval_from_row(&row)?,
                created: false,
            })
        }
        Err(error) => Err(error),
    }
}

pub async fn request_step_approval(
    pool: &SqlitePool,
    run_id: &str,
    session_id: &str,
    bot_id: &str,
    step_id: &str,
    step_index: usize,
    prompt: &str,
) -> Result<ApprovalRow, sqlx::Error> {
    let tool_name = format!("step_approval:{step_id}");
    let args = json!({
        "kind": "workflow_step",
        "stepId": step_id,
        "stepIndex": step_index,
        "prompt": prompt,
    });
    let hash = args_hash(&args);
    let args_json = serde_json::to_string(&args).unwrap_or_else(|_| "{}".into());
    let existing = sqlx::query(
        "SELECT * FROM approvals WHERE run_id = ? AND tool_name = ? AND args_hash = ? \
         AND status = 'pending' LIMIT 1",
    )
    .bind(run_id)
    .bind(&tool_name)
    .bind(&hash)
    .fetch_optional(pool)
    .await?;
    if let Some(row) = existing {
        return approval_from_row(&row);
    }
    let id = format!("appr_{}", Uuid::new_v4().simple());
    let now = iso_now();
    let inserted = sqlx::query(
        "INSERT INTO approvals(id, run_id, session_id, bot_id, tool_name, args_json, \
         args_hash, callback_id, status, created_at) VALUES(?,?,?,?,?,?,?,NULL,'pending',?)",
    )
    .bind(&id)
    .bind(run_id)
    .bind(session_id)
    .bind(bot_id)
    .bind(&tool_name)
    .bind(&args_json)
    .bind(&hash)
    .bind(&now)
    .execute(pool)
    .await;
    if inserted.is_err() {
        if let Some(row) = sqlx::query(
            "SELECT * FROM approvals WHERE run_id = ? AND tool_name = ? AND args_hash = ? \
             AND status = 'pending' LIMIT 1",
        )
        .bind(run_id)
        .bind(&tool_name)
        .bind(&hash)
        .fetch_optional(pool)
        .await?
        {
            return approval_from_row(&row);
        }
        inserted?;
    }
    get_approval(pool, &id).await?.ok_or(sqlx::Error::RowNotFound)
}

pub async fn decide_approval(
    pool: &SqlitePool,
    id: &str,
    approve: bool,
    scope: Option<&str>,
    note: Option<&str>,
) -> Result<ApprovalRow, DecideError> {
    let _ = expire_stale(pool).await;
    let Some(approval) = get_approval(pool, id).await? else {
        return Err(DecideError::NotFound);
    };
    if approval.status != "pending" {
        if approval.status == "expired" {
            return Err(DecideError::Expired("审批已过期".into()));
        }
        return Err(DecideError::AlreadyDecided(approval.status));
    }
    let run_row = sqlx::query("SELECT status, cancel_requested FROM runs WHERE run_id = ?")
        .bind(&approval.run_id)
        .fetch_optional(pool)
        .await?;
    let run_usable = run_row
        .as_ref()
        .map(|row| {
            let status: String = row.try_get("status").unwrap_or_default();
            let cancel: i64 = row.try_get("cancel_requested").unwrap_or(0);
            cancel == 0 && status != "cancelled"
        })
        .unwrap_or(false);
    if !run_usable {
        let now = iso_now();
        sqlx::query(
            "UPDATE approvals SET status = 'expired', decided_at = ? \
             WHERE id = ? AND status = 'pending'",
        )
        .bind(&now)
        .bind(id)
        .execute(pool)
        .await?;
        let _ = record_audit(
            pool,
            "approval",
            "expired",
            "platform",
            Some(&approval.session_id),
            Some(&approval.run_id),
            Some(&approval.tool_name),
            Some(id),
            json!({"reason": "run_cancelled_or_missing"}),
        )
        .await;
        return Err(DecideError::Expired("run 已取消或不存在".into()));
    }

    if approve
        && approval.tool_name == "settings_update"
        && crate::config::settings_update_requires_fresh_approval(&approval.args)
        && scope.unwrap_or("once").trim() != "once"
    {
        return Err(DecideError::FreshApprovalRequired);
    }
    if approve
        && approval.tool_name.starts_with("foreground:")
        && !matches!(scope.unwrap_or("once").trim(), "once" | "session")
    {
        return Err(DecideError::InvalidForegroundScope);
    }

    let now = iso_now();
    let remember = if approve {
        let scope = scope.unwrap_or("once").trim();
        if !matches!(scope, "once" | "session" | "bot" | "global") {
            return Err(DecideError::InvalidScope);
        }
        Some(scope.to_string())
    } else {
        None
    };

    if approve {
        let scope = remember.as_deref().unwrap_or("once");
        if scope == "once" {
            sqlx::query(
                "UPDATE approvals SET status = 'approved', remember_scope = ?, note = ?, \
                 decided_at = ?, consumed_at = NULL WHERE id = ? AND status = 'pending'",
            )
            .bind(scope)
            .bind(note)
            .bind(&now)
            .bind(id)
            .execute(pool)
            .await?;
        } else {
            let scope_id = match scope {
                "session" => approval.session_id.clone(),
                "bot" => approval.bot_id.clone(),
                "global" => String::new(),
                _ => unreachable!(),
            };
            let grant_id = format!("grt_{}", Uuid::new_v4().simple());
            sqlx::query(
                "INSERT INTO tool_grants(id, scope, scope_id, tool_name, created_at) \
                 VALUES(?,?,?,?,?) \
                 ON CONFLICT(scope, scope_id, tool_name) DO UPDATE SET created_at = excluded.created_at",
            )
            .bind(&grant_id)
            .bind(scope)
            .bind(&scope_id)
            .bind(&approval.tool_name)
            .bind(&now)
            .execute(pool)
            .await?;
            sqlx::query(
                "UPDATE approvals SET status = 'approved', remember_scope = ?, note = ?, \
                 decided_at = ?, consumed_at = ? WHERE id = ? AND status = 'pending'",
            )
            .bind(scope)
            .bind(note)
            .bind(&now)
            .bind(&now)
            .bind(id)
            .execute(pool)
            .await?;
            let _ = record_audit(
                pool,
                "grant",
                "created",
                "user",
                Some(&approval.session_id),
                Some(&approval.run_id),
                Some(&approval.tool_name),
                Some(id),
                json!({"scope": scope, "scopeId": scope_id}),
            )
            .await;
        }
        let _ = record_audit(
            pool,
            "approval",
            "approved",
            "user",
            Some(&approval.session_id),
            Some(&approval.run_id),
            Some(&approval.tool_name),
            Some(id),
            json!({"scope": scope, "note": note}),
        )
        .await;
    } else {
        sqlx::query(
            "UPDATE approvals SET status = 'denied', remember_scope = NULL, note = ?, \
             decided_at = ?, consumed_at = ? WHERE id = ? AND status = 'pending'",
        )
        .bind(note)
        .bind(&now)
        .bind(&now)
        .bind(id)
        .execute(pool)
        .await?;
        let _ = record_audit(
            pool,
            "approval",
            "denied",
            "user",
            Some(&approval.session_id),
            Some(&approval.run_id),
            Some(&approval.tool_name),
            Some(id),
            json!({"note": note}),
        )
        .await;
    }
    get_approval(pool, id).await?.ok_or(DecideError::NotFound)
}

pub async fn list_audit(
    pool: &SqlitePool,
    category: Option<&str>,
    session_id: Option<&str>,
    run_id: Option<&str>,
    limit: i64,
) -> Result<Vec<AuditRow>, sqlx::Error> {
    let category = category.unwrap_or("");
    let session_id = session_id.unwrap_or("");
    let run_id = run_id.unwrap_or("");
    let limit = limit.clamp(1, 1000);
    let rows = sqlx::query(
        "SELECT * FROM audit_log \
         WHERE (? = '' OR category = ?) AND (? = '' OR session_id = ?) AND (? = '' OR run_id = ?) \
         ORDER BY id DESC LIMIT ?",
    )
    .bind(category)
    .bind(category)
    .bind(session_id)
    .bind(session_id)
    .bind(run_id)
    .bind(run_id)
    .bind(limit)
    .fetch_all(pool)
    .await?;
    rows.iter().map(audit_from_row).collect()
}
