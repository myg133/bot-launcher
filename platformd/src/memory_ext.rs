//! Rule-based memory extraction proposals for user confirmation.
//!
//! PiBot uses a model to extract long-term memories. This launcher keeps a
//! deterministic, side-effect-free first pass: user messages containing clear
//! preference / instruction markers produce pending proposals which the user
//! approves or rejects through the API/UI before they enter the memories table.

use crate::capabilities;
use serde::Serialize;
use sqlx::sqlite::SqlitePool;
use sqlx::Row;
use uuid::Uuid;

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct MemoryProposalRow {
    pub id: String,
    pub session_id: String,
    pub bot_id: Option<String>,
    pub group_id: Option<String>,
    pub text: String,
    pub category: String,
    pub why: String,
    pub how: String,
    pub source_text: String,
    pub status: String,
    pub created_at: String,
    pub updated_at: String,
}

pub enum ApproveError {
    NotFound,
    NotPending(String),
    Db(sqlx::Error),
}

impl From<sqlx::Error> for ApproveError {
    fn from(error: sqlx::Error) -> Self {
        ApproveError::Db(error)
    }
}

fn now_iso() -> String {
    chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Millis, true)
}

pub async fn migrate(pool: &SqlitePool) -> Result<(), sqlx::Error> {
    sqlx::query(
        "CREATE TABLE IF NOT EXISTS memory_proposals(\
            id TEXT PRIMARY KEY, session_id TEXT NOT NULL, bot_id TEXT, group_id TEXT,\
            text TEXT NOT NULL, category TEXT NOT NULL DEFAULT 'work',\
            why TEXT NOT NULL DEFAULT '', how TEXT NOT NULL DEFAULT '',\
            source_text TEXT NOT NULL DEFAULT '', status TEXT NOT NULL DEFAULT 'pending',\
            created_at TEXT NOT NULL, updated_at TEXT NOT NULL)",
    )
    .execute(pool)
    .await?;
    sqlx::query(
        "CREATE INDEX IF NOT EXISTS idx_memory_proposals_session \
         ON memory_proposals(session_id, status)",
    )
    .execute(pool)
    .await?;
    Ok(())
}

fn proposal_from_row(row: &sqlx::sqlite::SqliteRow) -> Result<MemoryProposalRow, sqlx::Error> {
    Ok(MemoryProposalRow {
        id: row.try_get("id")?,
        session_id: row.try_get("session_id")?,
        bot_id: row.try_get("bot_id")?,
        group_id: row.try_get("group_id")?,
        text: row.try_get("text")?,
        category: row.try_get("category")?,
        why: row.try_get("why")?,
        how: row.try_get("how")?,
        source_text: row.try_get("source_text")?,
        status: row.try_get("status")?,
        created_at: row.try_get("created_at")?,
        updated_at: row.try_get("updated_at")?,
    })
}

fn classify_memory(text: &str) -> &'static str {
    let lower = text.to_lowercase();
    if ["我喜欢", "我偏好", "我不喜欢", "我习惯", "我讨厌", "关于我", "我的"]
        .iter()
        .any(|keyword| lower.contains(keyword))
        || lower.starts_with("i like")
        || lower.starts_with("i prefer")
        || lower.starts_with("i always")
        || lower.starts_with("i never")
        || lower.contains("about me")
    {
        "about_you"
    } else if ["以后", "每次", "步骤", "做法", "流程", "先", "always", "never", "how to"]
        .iter()
        .any(|keyword| lower.contains(keyword))
    {
        "how_to"
    } else {
        "work"
    }
}

fn strip_memory_prefix(text: &str) -> String {
    let trimmed = text.trim();
    let lower = trimmed.to_lowercase();
    for prefix in [
        "请记住",
        "记住",
        "please remember that",
        "please remember",
        "remember that",
        "remember",
    ] {
        if lower.starts_with(prefix) {
            let start = prefix.len();
            if trimmed.is_char_boundary(start) {
                return trimmed[start..]
                    .trim_start_matches(['：', ':', '，', ',', ' ', '\t'])
                    .trim()
                    .to_string();
            }
        }
    }
    trimmed.to_string()
}

pub fn extract_candidates(user_text: &str) -> Vec<String> {
    let triggers = [
        "记住", "别忘了", "以后都", "以后请", "以后不要", "每次", "我喜欢", "我偏好",
        "我不喜欢", "我习惯", "remember", "prefer", "always", "never",
    ];
    let mut candidates: Vec<String> = Vec::new();
    for line in user_text.lines() {
        for segment in line.split(['。', '！', '？', '；', ';', '!', '?']) {
            let candidate = strip_memory_prefix(segment);
            let count = candidate.chars().count();
            if !(4..=300).contains(&count) {
                continue;
            }
            let lower = candidate.to_lowercase();
            if !triggers.iter().any(|trigger| lower.contains(trigger)) {
                continue;
            }
            if !candidates.contains(&candidate) {
                candidates.push(candidate);
            }
            if candidates.len() >= 10 {
                return candidates;
            }
        }
    }
    candidates
}

pub async fn list_proposals(
    pool: &SqlitePool,
    status: Option<&str>,
    session_id: Option<&str>,
    limit: i64,
) -> Result<Vec<MemoryProposalRow>, sqlx::Error> {
    let status = status.unwrap_or("");
    let session = session_id.unwrap_or("");
    let limit = limit.clamp(1, 500);
    let rows = sqlx::query(
        "SELECT * FROM memory_proposals \
         WHERE (? = '' OR status = ?) AND (? = '' OR session_id = ?) \
         ORDER BY created_at DESC, rowid DESC LIMIT ?",
    )
    .bind(status)
    .bind(status)
    .bind(session)
    .bind(session)
    .bind(limit)
    .fetch_all(pool)
    .await?;
    rows.iter().map(proposal_from_row).collect()
}

pub async fn get_proposal(
    pool: &SqlitePool,
    id: &str,
) -> Result<Option<MemoryProposalRow>, sqlx::Error> {
    let row = sqlx::query("SELECT * FROM memory_proposals WHERE id = ?")
        .bind(id)
        .fetch_optional(pool)
        .await?;
    row.as_ref().map(proposal_from_row).transpose()
}

pub async fn extract_for_run(
    pool: &SqlitePool,
    run_id: &str,
    session_id: &str,
) -> Result<Vec<MemoryProposalRow>, sqlx::Error> {
    let messages: Vec<String> = sqlx::query_scalar(
        "SELECT text FROM messages WHERE run_id = ? AND role = 'user' ORDER BY created_at ASC",
    )
    .bind(run_id)
    .fetch_all(pool)
    .await?;
    if messages.is_empty() {
        return Ok(Vec::new());
    }
    let user_text = messages.join("\n");
    let session = sqlx::query("SELECT bot_id, group_id FROM sessions WHERE id = ?")
        .bind(session_id)
        .fetch_optional(pool)
        .await?;
    let (bot_id, group_id) = match session {
        Some(row) => (
            row.try_get::<Option<String>, _>("bot_id")?,
            row.try_get::<Option<String>, _>("group_id")?,
        ),
        None => (None, None),
    };
    extract_and_store(
        pool,
        session_id,
        bot_id.as_deref(),
        group_id.as_deref(),
        &user_text,
    )
    .await
}

pub async fn extract_and_store(
    pool: &SqlitePool,
    session_id: &str,
    bot_id: Option<&str>,
    group_id: Option<&str>,
    user_text: &str,
) -> Result<Vec<MemoryProposalRow>, sqlx::Error> {
    let candidates = extract_candidates(user_text);
    if candidates.is_empty() {
        return Ok(Vec::new());
    }
    let existing_memories = capabilities::list_memories(pool, None, None, None, true).await?;
    let existing_pending: Vec<String> = sqlx::query_scalar(
        "SELECT text FROM memory_proposals WHERE session_id = ? AND status = 'pending'",
    )
    .bind(session_id)
    .fetch_all(pool)
    .await?;
    let mut created = Vec::new();
    for candidate in candidates {
        if existing_memories.iter().any(|memory| memory.text == candidate)
            || existing_pending.iter().any(|text| text == &candidate)
        {
            continue;
        }
        let id = format!("memp_{}", Uuid::new_v4().simple());
        let now = now_iso();
        let category = classify_memory(&candidate);
        let source_text: String = user_text.chars().take(500).collect();
        sqlx::query(
            "INSERT INTO memory_proposals(id, session_id, bot_id, group_id, text, category, \
             why, how, source_text, status, created_at, updated_at) \
             VALUES(?,?,?,?,?,?,'','',?,'pending',?,?)",
        )
        .bind(&id)
        .bind(session_id)
        .bind(bot_id)
        .bind(group_id)
        .bind(&candidate)
        .bind(category)
        .bind(&source_text)
        .bind(&now)
        .bind(&now)
        .execute(pool)
        .await?;
        if let Some(row) = get_proposal(pool, &id).await? {
            created.push(row);
        }
    }
    Ok(created)
}

pub async fn approve_proposal(
    pool: &SqlitePool,
    id: &str,
) -> Result<(MemoryProposalRow, capabilities::MemoryRow), ApproveError> {
    let Some(proposal) = get_proposal(pool, id).await? else {
        return Err(ApproveError::NotFound);
    };
    if proposal.status != "pending" {
        return Err(ApproveError::NotPending(proposal.status));
    }
    let (scope, owner) = if let Some(group_id) = proposal
        .group_id
        .clone()
        .filter(|value| !value.trim().is_empty())
    {
        ("group", Some(group_id))
    } else {
        (
            "bot",
            Some(
                proposal
                    .bot_id
                    .clone()
                    .filter(|value| !value.trim().is_empty())
                    .unwrap_or_else(|| "pi".to_string()),
            ),
        )
    };
    let memory = capabilities::add_memory(
        pool,
        &capabilities::MemoryInput {
            scope: Some(scope.to_string()),
            owner_id: owner,
            category: Some(proposal.category.clone()),
            text: Some(proposal.text.clone()),
            why: Some(proposal.why.clone()),
            how: Some(proposal.how.clone()),
            source: Some(format!("memory_proposal:{}", proposal.id)),
            archived: None,
        },
    )
    .await?;
    let now = now_iso();
    sqlx::query(
        "UPDATE memory_proposals SET status = 'approved', updated_at = ? \
         WHERE id = ? AND status = 'pending'",
    )
    .bind(&now)
    .bind(id)
    .execute(pool)
    .await?;
    let updated = get_proposal(pool, id)
        .await?
        .ok_or(ApproveError::NotFound)?;
    Ok((updated, memory))
}

pub async fn reject_proposal(pool: &SqlitePool, id: &str) -> Result<bool, sqlx::Error> {
    let result = sqlx::query(
        "UPDATE memory_proposals SET status = 'rejected', updated_at = ? \
         WHERE id = ? AND status = 'pending'",
    )
    .bind(now_iso())
    .bind(id)
    .execute(pool)
    .await?;
    Ok(result.rows_affected() > 0)
}
