//! Read-only desktop pet state derived from existing sessions, runs, approvals,
//! tasks, group plans, bot messages, and bots rows.

use axum::extract::State;
use axum::Json;
use chrono::{DateTime, Duration, SecondsFormat, Utc};
use serde_json::{json, Value};
use sqlx::Row;
use std::collections::{BTreeMap, HashMap};

use crate::{db_error, AppError, AppState};

const DEFAULT_BOT_ID: &str = "pi";
const TERMINAL_RETENTION_SECS: i64 = 35;

#[derive(Clone, Debug)]
struct Candidate {
    bot_id: String,
    state: &'static str,
    woken_by: String,
    source: &'static str,
    task_id: Option<String>,
    title: Option<String>,
    session_id: Option<String>,
    run_id: Option<String>,
    pending_approvals: i64,
    started_at: Option<String>,
    updated_at: Option<String>,
}

#[derive(Clone, Debug)]
struct Aggregated {
    best: Candidate,
    pending_approvals: i64,
}

fn now_iso() -> String {
    Utc::now().to_rfc3339_opts(SecondsFormat::Millis, true)
}

fn parse_timestamp(raw: &str) -> Option<DateTime<Utc>> {
    DateTime::parse_from_rfc3339(raw)
        .ok()
        .map(|value| value.with_timezone(&Utc))
}

fn latest_timestamp(left: Option<&str>, right: Option<&str>) -> Option<String> {
    match (left, right) {
        (None, None) => None,
        (Some(value), None) | (None, Some(value)) => Some(value.to_string()),
        (Some(a), Some(b)) => match (parse_timestamp(a), parse_timestamp(b)) {
            (Some(ta), Some(tb)) if tb > ta => Some(b.to_string()),
            _ => Some(a.to_string()),
        },
    }
}

fn is_recent(value: Option<&str>, cutoff: &DateTime<Utc>) -> bool {
    match value.and_then(parse_timestamp) {
        Some(timestamp) => timestamp >= *cutoff,
        None => true,
    }
}

fn state_priority(state: &str) -> u8 {
    match state {
        "waiting_approval" => 6,
        "error" => 5,
        "running" => 4,
        "waking" => 3,
        "done" => 2,
        "cancelled" => 1,
        _ => 0,
    }
}

fn state_for_run(run_status: Option<&str>, pending_approvals: i64) -> &'static str {
    match run_status {
        Some("dispatching") => "waking",
        Some("running") => {
            if pending_approvals > 0 {
                "waiting_approval"
            } else {
                "running"
            }
        }
        Some("completed") => "done",
        Some("failed") | Some("suspended") => "error",
        Some("cancelled") => "cancelled",
        Some(_) => "running",
        None => {
            if pending_approvals > 0 {
                "waiting_approval"
            } else {
                "waking"
            }
        }
    }
}

fn state_for_task(
    task_status: &str,
    run_status: Option<&str>,
    pending_approvals: i64,
) -> &'static str {
    match task_status {
        "failed" => "error",
        "cancelled" => "cancelled",
        "completed" => match run_status {
            Some("failed") | Some("suspended") => "error",
            _ => "done",
        },
        _ => match run_status {
            Some(status) => state_for_run(Some(status), pending_approvals),
            None => {
                if pending_approvals > 0 {
                    "waiting_approval"
                } else if task_status == "pending" {
                    "waking"
                } else {
                    "running"
                }
            }
        },
    }
}

fn val_string(row: &sqlx::sqlite::SqliteRow, key: &str) -> Option<String> {
    row.try_get::<Option<String>, _>(key).ok().flatten()
}

fn val_i64(row: &sqlx::sqlite::SqliteRow, key: &str) -> i64 {
    row.try_get::<i64, _>(key).unwrap_or(0)
}

async fn load_pending_approvals(pool: &sqlx::SqlitePool) -> Result<HashMap<String, i64>, AppError> {
    let rows = sqlx::query(
        "SELECT run_id, COUNT(*) AS n FROM approvals WHERE status = 'pending' GROUP BY run_id",
    )
    .fetch_all(pool)
    .await
    .map_err(|error| db_error("load pet pending approvals", error))?;
    let mut pending = HashMap::new();
    for row in rows {
        if let Some(run_id) = val_string(&row, "run_id") {
            pending.insert(run_id, val_i64(&row, "n"));
        }
    }
    Ok(pending)
}

async fn load_bots(
    pool: &sqlx::SqlitePool,
) -> Result<BTreeMap<String, (String, String)>, AppError> {
    let rows = sqlx::query("SELECT id, name, avatar_color FROM bots")
        .fetch_all(pool)
        .await
        .map_err(|error| db_error("load pet bots", error))?;
    let mut bots = BTreeMap::new();
    for row in rows {
        if let Some(id) = val_string(&row, "id") {
            let name = val_string(&row, "name").unwrap_or_else(|| id.clone());
            let color = val_string(&row, "avatar_color").unwrap_or_else(|| "blue".into());
            bots.insert(id, (name, color));
        }
    }
    Ok(bots)
}

#[derive(Clone)]
struct DefaultRunRow {
    run_id: String,
    session_id: String,
    title: Option<String>,
    updated_at: Option<String>,
}

async fn load_default_bot_state(
    pool: &sqlx::SqlitePool,
    default_id: &str,
    default_name: &str,
    default_color: &str,
    cutoff: &DateTime<Utc>,
    pending_by_run: &HashMap<String, i64>,
) -> Result<Value, AppError> {
    let active_rows = sqlx::query(
        "SELECT r.run_id, r.session_id, r.status, r.updated_at, s.title, \
         COALESCE(NULLIF(s.bot_id, ''), \
           (SELECT g.coordinator_bot_id FROM groups g WHERE g.id = s.group_id), ?) AS owner_bot \
         FROM runs r JOIN sessions s ON s.id = r.session_id \
         WHERE r.status IN ('dispatching','running') \
         ORDER BY r.updated_at DESC, r.rowid DESC LIMIT 200",
    )
    .bind(default_id)
    .fetch_all(pool)
    .await
    .map_err(|error| db_error("load pet default active runs", error))?;
    let active: Vec<DefaultRunRow> = active_rows
        .iter()
        .filter(|row| val_string(row, "owner_bot").as_deref() == Some(default_id))
        .filter_map(|row| {
            Some(DefaultRunRow {
                run_id: val_string(row, "run_id")?,
                session_id: val_string(row, "session_id")?,
                title: val_string(row, "title"),
                updated_at: val_string(row, "updated_at"),
            })
        })
        .collect();

    let pending_rows = sqlx::query(
        "SELECT a.run_id, r.session_id, r.updated_at, s.title, \
         COALESCE(NULLIF(s.bot_id, ''), \
           (SELECT g.coordinator_bot_id FROM groups g WHERE g.id = s.group_id), ?) AS owner_bot \
         FROM approvals a JOIN runs r ON r.run_id = a.run_id \
         JOIN sessions s ON s.id = r.session_id \
         WHERE a.status = 'pending' \
         ORDER BY r.updated_at DESC, a.rowid DESC LIMIT 200",
    )
    .bind(default_id)
    .fetch_all(pool)
    .await
    .map_err(|error| db_error("load pet default pending approvals", error))?;
    let pending: Vec<DefaultRunRow> = pending_rows
        .iter()
        .filter(|row| val_string(row, "owner_bot").as_deref() == Some(default_id))
        .filter_map(|row| {
            Some(DefaultRunRow {
                run_id: val_string(row, "run_id")?,
                session_id: val_string(row, "session_id")?,
                title: val_string(row, "title"),
                updated_at: val_string(row, "updated_at"),
            })
        })
        .collect();

    let failed_rows = sqlx::query(
        "SELECT r.run_id, r.session_id, r.updated_at, s.title, \
         COALESCE(NULLIF(s.bot_id, ''), \
           (SELECT g.coordinator_bot_id FROM groups g WHERE g.id = s.group_id), ?) AS owner_bot \
         FROM runs r JOIN sessions s ON s.id = r.session_id \
         WHERE r.status IN ('failed','suspended') \
         ORDER BY r.updated_at DESC, r.rowid DESC LIMIT 200",
    )
    .bind(default_id)
    .fetch_all(pool)
    .await
    .map_err(|error| db_error("load pet default failed runs", error))?;
    let failed = failed_rows
        .iter()
        .filter(|row| val_string(row, "owner_bot").as_deref() == Some(default_id))
        .filter(|row| is_recent(val_string(row, "updated_at").as_deref(), cutoff))
        .find_map(|row| {
            Some(DefaultRunRow {
                run_id: val_string(row, "run_id")?,
                session_id: val_string(row, "session_id")?,
                title: val_string(row, "title"),
                updated_at: val_string(row, "updated_at"),
            })
        });

    let pending_count = pending.len() as i64;
    let (state, selected): (&str, Option<DefaultRunRow>) = if let Some(row) = pending.first() {
        ("waiting_approval", Some(row.clone()))
    } else if let Some(row) = active.first() {
        ("thinking", Some(row.clone()))
    } else if let Some(row) = failed {
        ("error", Some(row))
    } else {
        ("idle", None)
    };
    let _ = pending_by_run;
    Ok(json!({
        "botId": default_id,
        "name": default_name,
        "color": default_color,
        "state": state,
        "activeRuns": active.len(),
        "pendingApprovals": pending_count,
        "sessionId": selected.as_ref().map(|row| row.session_id.clone()),
        "runId": selected.as_ref().map(|row| row.run_id.clone()),
        "title": selected.as_ref().and_then(|row| row.title.clone()),
        "updatedAt": selected.as_ref().and_then(|row| row.updated_at.clone()),
    }))
}

async fn load_custom_candidates(
    pool: &sqlx::SqlitePool,
    default_id: &str,
    pending_by_run: &HashMap<String, i64>,
    cutoff: &DateTime<Utc>,
) -> Result<Vec<Candidate>, AppError> {
    let mut candidates = Vec::new();

    // Tasks created by the default bot (via task_spawn/assign_task or API).
    let task_rows = sqlx::query(
        "SELECT t.id, t.title, t.assignee_bot_id, t.status, t.session_id, t.run_id, \
                t.created_at AS task_created_at, t.updated_at AS task_updated_at, \
                tr.status AS run_status, tr.updated_at AS run_updated_at, \
                COALESCE(NULLIF(ps.bot_id, ''), NULLIF(prs.bot_id, ''), \
                  pg.coordinator_bot_id, gc.coordinator_bot_id) AS origin_bot \
         FROM tasks t \
         LEFT JOIN sessions ps ON ps.id = t.parent_session_id \
         LEFT JOIN groups pg ON pg.id = ps.group_id \
         LEFT JOIN runs pr ON pr.run_id = t.parent_run_id \
         LEFT JOIN sessions prs ON prs.id = pr.session_id \
         LEFT JOIN groups gc ON gc.id = t.group_id \
         LEFT JOIN runs tr ON tr.run_id = t.run_id \
         WHERE t.assignee_bot_id IS NOT NULL AND t.assignee_bot_id != '' \
           AND t.assignee_bot_id != ? \
         ORDER BY t.updated_at DESC, t.rowid DESC LIMIT 300",
    )
    .bind(default_id)
    .fetch_all(pool)
    .await
    .map_err(|error| db_error("load pet task candidates", error))?;
    for row in task_rows {
        if val_string(&row, "origin_bot").as_deref() != Some(default_id) {
            continue;
        }
        let Some(bot_id) = val_string(&row, "assignee_bot_id") else {
            continue;
        };
        let task_status = val_string(&row, "status").unwrap_or_default();
        let run_status = val_string(&row, "run_status");
        let run_id = val_string(&row, "run_id");
        let session_id = val_string(&row, "session_id");
        let pending = run_id
            .as_deref()
            .and_then(|id| pending_by_run.get(id).copied())
            .unwrap_or(0);
        let state = state_for_task(&task_status, run_status.as_deref(), pending);
        let updated_at = latest_timestamp(
            val_string(&row, "task_updated_at").as_deref(),
            val_string(&row, "run_updated_at").as_deref(),
        );
        if !matches!(state, "waiting_approval" | "error" | "running" | "waking")
            && !is_recent(updated_at.as_deref(), cutoff)
        {
            continue;
        }
        candidates.push(Candidate {
            bot_id,
            state,
            woken_by: default_id.to_string(),
            source: "task",
            task_id: val_string(&row, "id"),
            title: val_string(&row, "title"),
            session_id,
            run_id,
            pending_approvals: pending,
            started_at: val_string(&row, "task_created_at"),
            updated_at,
        });
    }

    // Group-plan tasks whose plan was initiated by the default bot / coordinator.
    let group_task_rows = sqlx::query(
        "SELECT gt.id, gt.title, gt.assignee_bot_id, gt.status, gt.session_id, gt.run_id, \
                gt.created_at AS task_created_at, gt.updated_at AS task_updated_at, \
                tr.status AS run_status, tr.updated_at AS run_updated_at, \
                COALESCE(NULLIF(gps.bot_id, ''), g.coordinator_bot_id) AS origin_bot \
         FROM group_tasks gt \
         JOIN group_plans gp ON gp.id = gt.plan_id \
         LEFT JOIN sessions gps ON gps.id = gp.session_id \
         LEFT JOIN groups g ON g.id = gt.group_id \
         LEFT JOIN runs tr ON tr.run_id = gt.run_id \
         WHERE gt.assignee_bot_id IS NOT NULL AND gt.assignee_bot_id != '' \
           AND gt.assignee_bot_id != ? \
         ORDER BY gt.updated_at DESC, gt.rowid DESC LIMIT 300",
    )
    .bind(default_id)
    .fetch_all(pool)
    .await
    .map_err(|error| db_error("load pet group-task candidates", error))?;
    for row in group_task_rows {
        if val_string(&row, "origin_bot").as_deref() != Some(default_id) {
            continue;
        }
        let Some(bot_id) = val_string(&row, "assignee_bot_id") else {
            continue;
        };
        let task_status = val_string(&row, "status").unwrap_or_default();
        let run_status = val_string(&row, "run_status");
        let run_id = val_string(&row, "run_id");
        let session_id = val_string(&row, "session_id");
        let pending = run_id
            .as_deref()
            .and_then(|id| pending_by_run.get(id).copied())
            .unwrap_or(0);
        let state = state_for_task(&task_status, run_status.as_deref(), pending);
        let updated_at = latest_timestamp(
            val_string(&row, "task_updated_at").as_deref(),
            val_string(&row, "run_updated_at").as_deref(),
        );
        if !matches!(state, "waiting_approval" | "error" | "running" | "waking")
            && !is_recent(updated_at.as_deref(), cutoff)
        {
            continue;
        }
        candidates.push(Candidate {
            bot_id,
            state,
            woken_by: default_id.to_string(),
            source: "group_plan",
            task_id: val_string(&row, "id"),
            title: val_string(&row, "title"),
            session_id,
            run_id,
            pending_approvals: pending,
            started_at: val_string(&row, "task_created_at"),
            updated_at,
        });
    }

    // ask_bot: a dispatched bot message from the default bot to a custom bot.
    let ask_rows = sqlx::query(
        "SELECT bm.id AS msg_id, bm.to_bot, bm.session_id, bm.created_at AS msg_created_at, \
                s.title, r.run_id, r.status AS run_status, r.updated_at AS run_updated_at \
         FROM bot_messages bm \
         JOIN sessions s ON s.id = bm.session_id \
         LEFT JOIN runs r ON r.run_id = ( \
           SELECT r2.run_id FROM runs r2 WHERE r2.session_id = bm.session_id \
           ORDER BY r2.created_at DESC, r2.rowid DESC LIMIT 1 \
         ) \
         WHERE bm.from_bot = ? AND bm.to_bot != ? AND bm.status = 'dispatched' \
           AND bm.session_id IS NOT NULL \
         ORDER BY bm.created_at DESC, bm.rowid DESC LIMIT 300",
    )
    .bind(default_id)
    .bind(default_id)
    .fetch_all(pool)
    .await
    .map_err(|error| db_error("load pet ask_bot candidates", error))?;
    for row in ask_rows {
        let Some(bot_id) = val_string(&row, "to_bot") else {
            continue;
        };
        if bot_id == default_id {
            continue;
        }
        let run_status = val_string(&row, "run_status");
        let run_id = val_string(&row, "run_id");
        let pending = run_id
            .as_deref()
            .and_then(|id| pending_by_run.get(id).copied())
            .unwrap_or(0);
        let state = state_for_run(run_status.as_deref(), pending);
        let updated_at = latest_timestamp(
            val_string(&row, "msg_created_at").as_deref(),
            val_string(&row, "run_updated_at").as_deref(),
        );
        if !matches!(state, "waiting_approval" | "error" | "running" | "waking")
            && !is_recent(updated_at.as_deref(), cutoff)
        {
            continue;
        }
        candidates.push(Candidate {
            bot_id,
            state,
            woken_by: default_id.to_string(),
            source: "ask_bot",
            task_id: None,
            title: val_string(&row, "title"),
            session_id: val_string(&row, "session_id"),
            run_id,
            pending_approvals: pending,
            started_at: val_string(&row, "msg_created_at"),
            updated_at,
        });
    }

    Ok(candidates)
}

fn aggregate_candidates(candidates: Vec<Candidate>) -> Vec<Aggregated> {
    let mut aggregated: BTreeMap<String, Aggregated> = BTreeMap::new();
    for candidate in candidates {
        let pending = candidate.pending_approvals;
        match aggregated.get_mut(&candidate.bot_id) {
            None => {
                aggregated.insert(
                    candidate.bot_id.clone(),
                    Aggregated {
                        best: candidate,
                        pending_approvals: pending,
                    },
                );
            }
            Some(existing) => {
                existing.pending_approvals += pending;
                let replace = state_priority(candidate.state) > state_priority(existing.best.state)
                    || (state_priority(candidate.state)
                        == state_priority(existing.best.state)
                        && candidate.updated_at > existing.best.updated_at);
                if replace {
                    existing.best = candidate;
                }
            }
        }
    }
    aggregated.into_values().collect()
}

pub(crate) async fn get_pet_state(
    State(state): State<AppState>,
) -> Result<Json<Value>, AppError> {
    let pool = &state.inner.pool;
    let now = Utc::now();
    let cutoff = now - Duration::seconds(TERMINAL_RETENTION_SECS);
    let bots = load_bots(pool).await?;
    let pending_by_run = load_pending_approvals(pool).await?;
    let (default_name, default_color) = bots
        .get(DEFAULT_BOT_ID)
        .cloned()
        .unwrap_or_else(|| ("Pi".to_string(), "blue".to_string()));
    let default_bot = load_default_bot_state(
        pool,
        DEFAULT_BOT_ID,
        &default_name,
        &default_color,
        &cutoff,
        &pending_by_run,
    )
    .await?;
    let candidates = load_custom_candidates(pool, DEFAULT_BOT_ID, &pending_by_run, &cutoff).await?;
    let aggregated = aggregate_candidates(candidates);
    let mut custom_bots: Vec<Value> = aggregated
        .into_iter()
        .filter_map(|entry| {
            let bot_id = entry.best.bot_id;
            let (name, color) = bots.get(&bot_id)?.clone();
            Some(json!({
                "botId": bot_id,
                "name": name,
                "color": color,
                "state": entry.best.state,
                "wokenBy": entry.best.woken_by,
                "source": entry.best.source,
                "taskId": entry.best.task_id,
                "title": entry.best.title,
                "sessionId": entry.best.session_id,
                "runId": entry.best.run_id,
                "pendingApprovals": entry.pending_approvals,
                "startedAt": entry.best.started_at,
                "updatedAt": entry.best.updated_at,
            }))
        })
        .collect();
    custom_bots.sort_by(|left, right| {
        let left_name = left.get("name").and_then(Value::as_str).unwrap_or("");
        let right_name = right.get("name").and_then(Value::as_str).unwrap_or("");
        left_name.cmp(right_name)
    });
    Ok(Json(json!({
        "generatedAt": now_iso(),
        "retentionSeconds": TERMINAL_RETENTION_SECS,
        "defaultBot": default_bot,
        "customBots": custom_bots,
    })))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn task_status_mapping_prefers_pending_approval_and_terminal_errors() {
        assert_eq!(state_for_task("pending", None, 0), "waking");
        assert_eq!(state_for_task("running", Some("running"), 0), "running");
        assert_eq!(
            state_for_task("running", Some("running"), 1),
            "waiting_approval"
        );
        assert_eq!(state_for_task("completed", Some("completed"), 0), "done");
        assert_eq!(state_for_task("completed", Some("failed"), 0), "error");
        assert_eq!(state_for_task("failed", Some("running"), 0), "error");
        assert_eq!(state_for_task("cancelled", Some("cancelled"), 0), "cancelled");
    }

    #[test]
    fn aggregation_prefers_waiting_approval_and_sums_pending_counts() {
        let candidates = vec![
            Candidate {
                bot_id: "helper".into(),
                state: "running",
                woken_by: "pi".into(),
                source: "task",
                task_id: Some("t1".into()),
                title: Some("first".into()),
                session_id: Some("s1".into()),
                run_id: Some("r1".into()),
                pending_approvals: 0,
                started_at: None,
                updated_at: Some("2026-12-20T00:00:00.000Z".into()),
            },
            Candidate {
                bot_id: "helper".into(),
                state: "waiting_approval",
                woken_by: "pi".into(),
                source: "ask_bot",
                task_id: None,
                title: Some("second".into()),
                session_id: Some("s2".into()),
                run_id: Some("r2".into()),
                pending_approvals: 1,
                started_at: None,
                updated_at: Some("2026-12-20T00:00:01.000Z".into()),
            },
        ];
        let aggregated = aggregate_candidates(candidates);
        assert_eq!(aggregated.len(), 1);
        assert_eq!(aggregated[0].best.state, "waiting_approval");
        assert_eq!(aggregated[0].best.title.as_deref(), Some("second"));
        assert_eq!(aggregated[0].pending_approvals, 1);
    }
}
