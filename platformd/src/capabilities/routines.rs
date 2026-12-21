use crate::helpers::{iso_now, new_id};
use crate::cron::CronSchedule;
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sqlx::sqlite::SqlitePool;
use sqlx::Row;

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RoutineRow {
    pub id: String,
    pub bot_id: Option<String>,
    pub group_id: Option<String>,
    pub session_id: Option<String>,
    pub title: String,
    pub prompt: String,
    pub schedule: String,
    pub timezone: String,
    pub enabled: bool,
    pub next_run_at: Option<String>,
    pub last_run_at: Option<String>,
    pub last_status: Option<String>,
    pub last_error: Option<String>,
    pub preauth_tools: Vec<String>,
    pub notify_url: Option<String>,
    pub created_at: String,
    pub updated_at: String,
}

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RoutineInput {
    #[serde(default)]
    pub bot_id: Option<String>,
    #[serde(default)]
    pub group_id: Option<String>,
    #[serde(default)]
    pub session_id: Option<String>,
    #[serde(default)]
    pub title: Option<String>,
    #[serde(default)]
    pub prompt: Option<String>,
    #[serde(default)]
    pub schedule: Option<String>,
    #[serde(default)]
    pub timezone: Option<String>,
    #[serde(default)]
    pub enabled: Option<bool>,
    #[serde(default)]
    pub preauth_tools: Option<Vec<String>>,
    #[serde(default)]
    pub notify_url: Option<String>,
}

fn routine_from_row(row: &sqlx::sqlite::SqliteRow) -> Result<RoutineRow, sqlx::Error> {
    let enabled: i64 = row.try_get("enabled")?;
    Ok(RoutineRow {
        id: row.try_get("id")?,
        bot_id: row.try_get("bot_id")?,
        group_id: row.try_get("group_id")?,
        session_id: row.try_get("session_id")?,
        title: row.try_get("title")?,
        prompt: row.try_get("prompt")?,
        schedule: row.try_get("schedule")?,
        timezone: row.try_get("timezone")?,
        enabled: enabled != 0,
        next_run_at: row.try_get("next_run_at")?,
        last_run_at: row.try_get("last_run_at")?,
        last_status: row.try_get("last_status")?,
        last_error: row.try_get("last_error")?,
        preauth_tools: row
            .try_get::<String, _>("preauth_tools")
            .ok()
            .and_then(|text| serde_json::from_str(&text).ok())
            .unwrap_or_default(),
        notify_url: row.try_get("notify_url").ok().flatten(),
        created_at: row.try_get("created_at")?,
        updated_at: row.try_get("updated_at")?,
    })
}

const ROUTINE_SELECT: &str = "SELECT id, bot_id, group_id, session_id, title, prompt, schedule, \
    timezone, enabled, next_run_at, last_run_at, last_status, last_error, preauth_tools, \
    notify_url, created_at, updated_at FROM routines";

pub(crate) fn next_run_for(schedule: &str, after: DateTime<Utc>) -> Result<Option<String>, String> {
    let parsed = CronSchedule::parse(schedule)?;
    Ok(parsed
        .next_after_utc(after)
        .map(|dt| dt.to_rfc3339_opts(chrono::SecondsFormat::Secs, true)))
}

pub(crate) fn next_run_for_timezone(
    schedule: &str,
    after: DateTime<Utc>,
    timezone: &str,
) -> Result<Option<String>, String> {
    let parsed = CronSchedule::parse(schedule)?;
    let offset = match timezone.trim() {
        "" | "local" | "Local" => return next_run_for(schedule, after),
        "UTC" | "Etc/UTC" => 0,
        "Asia/Shanghai" | "Asia/Chongqing" | "Asia/Hong_Kong" => 8 * 3600,
        other => return Err(format!("不支持的时区: {other}（支持 local/UTC/Asia/Shanghai）")),
    };
    Ok(parsed
        .next_after_offset(after, offset)
        .map(|dt| dt.to_rfc3339_opts(chrono::SecondsFormat::Secs, true)))
}

pub async fn list_routines(pool: &SqlitePool) -> Result<Vec<RoutineRow>, sqlx::Error> {
    let query = format!("{ROUTINE_SELECT} ORDER BY created_at DESC");
    let rows = sqlx::query(&query).fetch_all(pool).await?;
    rows.iter().map(routine_from_row).collect()
}

pub async fn get_routine(pool: &SqlitePool, id: &str) -> Result<Option<RoutineRow>, sqlx::Error> {
    let query = format!("{ROUTINE_SELECT} WHERE id = ?");
    let row = sqlx::query(&query).bind(id).fetch_optional(pool).await?;
    row.as_ref().map(routine_from_row).transpose()
}

pub async fn create_routine(
    pool: &SqlitePool,
    input: &RoutineInput,
) -> Result<RoutineRow, String> {
    let schedule = input
        .schedule
        .clone()
        .ok_or_else(|| "schedule 必填（5 字段 cron）".to_string())?;
    let parsed = CronSchedule::parse(&schedule)?;
    let enabled = input.enabled.unwrap_or(true);
    let timezone = input.timezone.clone().unwrap_or_else(|| "local".into());
    let _ = parsed;
    let next_run_at = if enabled {
        next_run_for_timezone(&schedule, Utc::now(), &timezone)?
    } else {
        None
    };
    let id = new_id("routine");
    let now = iso_now();
    sqlx::query(
        "INSERT INTO routines(id, bot_id, group_id, session_id, title, prompt, schedule, \
         timezone, enabled, next_run_at, preauth_tools, notify_url, created_at, updated_at) \
         VALUES(?,?,?,?,?,?,?,?,?,?,?,?,?,?)",
    )
    .bind(&id)
    .bind(&input.bot_id)
    .bind(&input.group_id)
    .bind(&input.session_id)
    .bind(input.title.clone().unwrap_or_else(|| "例行任务".into()))
    .bind(input.prompt.clone().unwrap_or_default())
    .bind(&schedule)
    .bind(input.timezone.clone().unwrap_or_else(|| "local".into()))
    .bind(if enabled { 1_i64 } else { 0 })
    .bind(&next_run_at)
    .bind(serde_json::to_string(&input.preauth_tools.clone().unwrap_or_default()).unwrap_or_else(|_| "[]".into()))
    .bind(&input.notify_url)
    .bind(&now)
    .bind(&now)
    .execute(pool)
    .await
    .map_err(|e| e.to_string())?;
    get_routine(pool, &id)
        .await
        .map_err(|e| e.to_string())?
        .ok_or_else(|| "创建 routine 失败".to_string())
}

pub async fn update_routine(
    pool: &SqlitePool,
    id: &str,
    input: &RoutineInput,
) -> Result<Option<RoutineRow>, String> {
    let Some(mut routine) = get_routine(pool, id).await.map_err(|e| e.to_string())? else {
        return Ok(None);
    };
    if let Some(title) = &input.title {
        routine.title = title.clone();
    }
    if let Some(prompt) = &input.prompt {
        routine.prompt = prompt.clone();
    }
    if let Some(schedule) = &input.schedule {
        routine.schedule = schedule.clone();
    }
    if let Some(bot_id) = &input.bot_id {
        routine.bot_id = Some(bot_id.clone());
    }
    if let Some(group_id) = &input.group_id {
        routine.group_id = Some(group_id.clone());
    }
    if let Some(enabled) = input.enabled {
        routine.enabled = enabled;
    }
    if let Some(timezone) = &input.timezone {
        routine.timezone = timezone.clone();
    }
    if let Some(preauth_tools) = &input.preauth_tools {
        routine.preauth_tools = preauth_tools.clone();
    }
    if let Some(notify_url) = &input.notify_url {
        routine.notify_url = Some(notify_url.clone());
    }
    let parsed = CronSchedule::parse(&routine.schedule)?;
    let _ = parsed;
    routine.next_run_at = if routine.enabled {
        next_run_for_timezone(&routine.schedule, Utc::now(), &routine.timezone)?
    } else {
        None
    };
    let now = iso_now();
    sqlx::query(
        "UPDATE routines SET bot_id=?, group_id=?, title=?, prompt=?, schedule=?, timezone=?, \
         enabled=?, next_run_at=?, preauth_tools=?, notify_url=?, updated_at=? WHERE id=?",
    )
    .bind(&routine.bot_id)
    .bind(&routine.group_id)
    .bind(&routine.title)
    .bind(&routine.prompt)
    .bind(&routine.schedule)
    .bind(&routine.timezone)
    .bind(if routine.enabled { 1_i64 } else { 0 })
    .bind(&routine.next_run_at)
    .bind(serde_json::to_string(&routine.preauth_tools).unwrap_or_else(|_| "[]".into()))
    .bind(&routine.notify_url)
    .bind(&now)
    .bind(id)
    .execute(pool)
    .await
    .map_err(|e| e.to_string())?;
    routine.updated_at = now;
    Ok(Some(routine))
}

pub async fn set_routine_enabled(
    pool: &SqlitePool,
    id: &str,
    enabled: bool,
) -> Result<Option<RoutineRow>, String> {
    let Some(mut routine) = get_routine(pool, id).await.map_err(|e| e.to_string())? else {
        return Ok(None);
    };
    routine.enabled = enabled;
    routine.next_run_at = if enabled {
        next_run_for_timezone(&routine.schedule, Utc::now(), &routine.timezone)?
    } else {
        None
    };
    let now = iso_now();
    sqlx::query(
        "UPDATE routines SET enabled=?, next_run_at=?, updated_at=? WHERE id=?",
    )
    .bind(if enabled { 1_i64 } else { 0 })
    .bind(&routine.next_run_at)
    .bind(&now)
    .bind(id)
    .execute(pool)
    .await
    .map_err(|e| e.to_string())?;
    routine.updated_at = now;
    Ok(Some(routine))
}

pub async fn delete_routine(pool: &SqlitePool, id: &str) -> Result<bool, sqlx::Error> {
    sqlx::query("DELETE FROM routine_runs WHERE routine_id = ?")
        .bind(id)
        .execute(pool)
        .await?;
    let result = sqlx::query("DELETE FROM routines WHERE id = ?")
        .bind(id)
        .execute(pool)
        .await?;
    Ok(result.rows_affected() > 0)
}

pub async fn due_routines(pool: &SqlitePool) -> Result<Vec<RoutineRow>, sqlx::Error> {
    let query = format!("{ROUTINE_SELECT} WHERE enabled = 1 AND next_run_at IS NOT NULL");
    let rows = sqlx::query(&query).fetch_all(pool).await?;
    let now = Utc::now();
    let mut due = Vec::new();
    for row in &rows {
        let routine = routine_from_row(row)?;
        let Some(next) = routine
            .next_run_at
            .as_deref()
            .and_then(|text| DateTime::parse_from_rfc3339(text).ok())
        else {
            continue;
        };
        if next.with_timezone(&Utc) <= now {
            due.push(routine);
        }
    }
    Ok(due)
}

pub async fn schedule_next_routine(
    pool: &SqlitePool,
    routine: &RoutineRow,
    status: &str,
    error: Option<&str>,
) -> Result<Option<String>, sqlx::Error> {
    let next = next_run_for_timezone(&routine.schedule, Utc::now(), &routine.timezone).unwrap_or(None);
    let now = iso_now();
    sqlx::query(
        "UPDATE routines SET next_run_at=?, last_run_at=?, last_status=?, last_error=?, \
         updated_at=? WHERE id=?",
    )
    .bind(&next)
    .bind(&now)
    .bind(status)
    .bind(error)
    .bind(&now)
    .bind(&routine.id)
    .execute(pool)
    .await?;
    Ok(next)
}

pub async fn record_routine_run(
    pool: &SqlitePool,
    routine_id: &str,
    session_id: Option<&str>,
    run_id: Option<&str>,
    status: &str,
    error: Option<&str>,
) -> Result<(), sqlx::Error> {
    let now = iso_now();
    sqlx::query(
        "INSERT INTO routine_runs(id, routine_id, session_id, run_id, status, started_at, \
         finished_at, error) VALUES(?,?,?,?,?,?,?,?)",
    )
    .bind(new_id("rr"))
    .bind(routine_id)
    .bind(session_id)
    .bind(run_id)
    .bind(status)
    .bind(&now)
    .bind(if status == "dispatched" {
        None
    } else {
        Some(now.clone())
    })
    .bind(error)
    .execute(pool)
    .await?;
    Ok(())
}

pub async fn list_routine_runs(pool: &SqlitePool, routine_id: &str) -> Result<Vec<Value>, sqlx::Error> {
    let rows = sqlx::query(
        "SELECT id, routine_id, session_id, run_id, status, started_at, finished_at, error \
         FROM routine_runs WHERE routine_id = ? ORDER BY started_at DESC LIMIT 100",
    )
    .bind(routine_id)
    .fetch_all(pool)
    .await?;
    let mut list = Vec::new();
    for row in rows {
        list.push(json!({
            "id": row.try_get::<String, _>("id")?,
            "routineId": row.try_get::<String, _>("routine_id")?,
            "sessionId": row.try_get::<Option<String>, _>("session_id")?,
            "runId": row.try_get::<Option<String>, _>("run_id")?,
            "status": row.try_get::<String, _>("status")?,
            "startedAt": row.try_get::<String, _>("started_at")?,
            "finishedAt": row.try_get::<Option<String>, _>("finished_at")?,
            "error": row.try_get::<Option<String>, _>("error")?,
        }));
    }
    Ok(list)
}

// ─────────────────────────── Todos ───────────────────────────

pub async fn add_todo(
    pool: &SqlitePool,
    session_id: Option<&str>,
    bot_id: Option<&str>,
    title: &str,
    due: Option<&str>,
) -> Result<Value, sqlx::Error> {
    let id = new_id("todo");
    let now = iso_now();
    sqlx::query(
        "INSERT INTO todos(id, session_id, bot_id, title, status, due, notes, created_at, updated_at) \
         VALUES(?,?,?,?,'open',?,'',?,?)",
    )
    .bind(&id)
    .bind(session_id)
    .bind(bot_id)
    .bind(title)
    .bind(due)
    .bind(&now)
    .bind(&now)
    .execute(pool)
    .await?;
    Ok(json!({"id": id, "title": title, "status": "open", "due": due}))
}

pub async fn list_todos(
    pool: &SqlitePool,
    session_id: Option<&str>,
    bot_id: Option<&str>,
) -> Result<Vec<Value>, sqlx::Error> {
    let rows = sqlx::query(
        "SELECT id, session_id, bot_id, title, status, due, notes, created_at, updated_at \
         FROM todos WHERE (? IS NULL OR session_id = ? OR session_id IS NULL) \
         AND (? IS NULL OR bot_id = ? OR bot_id IS NULL) \
         ORDER BY CASE status WHEN 'open' THEN 0 WHEN 'doing' THEN 1 ELSE 2 END, updated_at DESC \
         LIMIT 200",
    )
    .bind(session_id)
    .bind(session_id)
    .bind(bot_id)
    .bind(bot_id)
    .fetch_all(pool)
    .await?;
    let mut list = Vec::new();
    for row in rows {
        list.push(json!({
            "id": row.try_get::<String, _>("id")?,
            "sessionId": row.try_get::<Option<String>, _>("session_id")?,
            "botId": row.try_get::<Option<String>, _>("bot_id")?,
            "title": row.try_get::<String, _>("title")?,
            "status": row.try_get::<String, _>("status")?,
            "due": row.try_get::<Option<String>, _>("due")?,
            "notes": row.try_get::<String, _>("notes")?,
            "createdAt": row.try_get::<String, _>("created_at")?,
            "updatedAt": row.try_get::<String, _>("updated_at")?,
        }));
    }
    Ok(list)
}

pub async fn update_todo(
    pool: &SqlitePool,
    id: &str,
    status: Option<&str>,
    notes: Option<&str>,
) -> Result<Option<Value>, sqlx::Error> {
    let existing = sqlx::query("SELECT id, title FROM todos WHERE id = ?")
        .bind(id)
        .fetch_optional(pool)
        .await?;
    let Some(_row) = existing else { return Ok(None) };
    let now = iso_now();
    if let Some(status) = status {
        sqlx::query("UPDATE todos SET status = ?, updated_at = ? WHERE id = ?")
            .bind(status)
            .bind(&now)
            .bind(id)
            .execute(pool)
            .await?;
    }
    if let Some(notes) = notes {
        sqlx::query("UPDATE todos SET notes = ?, updated_at = ? WHERE id = ?")
            .bind(notes)
            .bind(&now)
            .bind(id)
            .execute(pool)
            .await?;
    }
    let row = sqlx::query(
        "SELECT id, title, status, due, notes FROM todos WHERE id = ?",
    )
    .bind(id)
    .fetch_optional(pool)
    .await?;
    Ok(row.map(|row| {
        json!({
            "id": row.try_get::<String, _>("id").unwrap_or_default(),
            "title": row.try_get::<String, _>("title").unwrap_or_default(),
            "status": row.try_get::<String, _>("status").unwrap_or_default(),
            "due": row.try_get::<Option<String>, _>("due").ok().flatten(),
            "notes": row.try_get::<String, _>("notes").unwrap_or_default(),
        })
    }))
}
