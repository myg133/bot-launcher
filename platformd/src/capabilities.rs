//! PiBot-aligned capability storage and prompt assembly:
//! bots / groups / skills / memories / knowledge / routines / todos.

use crate::cron::CronSchedule;
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sqlx::sqlite::SqlitePool;
use sqlx::Row;
use std::path::{Path, PathBuf};
use uuid::Uuid;

fn now_iso() -> String {
    Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Millis, true)
}

fn new_id(prefix: &str) -> String {
    format!("{}_{}", prefix, Uuid::new_v4().simple())
}

fn json_or_default<T: Default + serde::de::DeserializeOwned>(text: &str) -> T {
    serde_json::from_str(text).unwrap_or_default()
}

async fn ensure_column(
    pool: &SqlitePool,
    table: &str,
    column: &str,
    ddl_type: &str,
) -> Result<(), sqlx::Error> {
    let pragma = format!("PRAGMA table_info({table})");
    let rows = sqlx::query(&pragma).fetch_all(pool).await?;
    let exists = rows.iter().any(|row| {
        row.try_get::<String, _>("name")
            .map(|name| name == column)
            .unwrap_or(false)
    });
    if !exists {
        let statement = format!("ALTER TABLE {table} ADD COLUMN {column} {ddl_type}");
        sqlx::query(&statement).execute(pool).await?;
    }
    Ok(())
}

pub async fn migrate(pool: &SqlitePool) -> Result<(), sqlx::Error> {
    let statements = [
        "CREATE TABLE IF NOT EXISTS bots(\
            id TEXT PRIMARY KEY, name TEXT NOT NULL, description TEXT NOT NULL DEFAULT '',\
            category TEXT NOT NULL DEFAULT 'chat', system_prompt TEXT NOT NULL DEFAULT '',\
            model_id TEXT, engine TEXT, thinking_level TEXT NOT NULL DEFAULT 'medium',\
            avatar_color TEXT NOT NULL DEFAULT 'blue', permission_overrides TEXT NOT NULL DEFAULT '{}',\
            skills TEXT NOT NULL DEFAULT '[]', quick_prompts TEXT NOT NULL DEFAULT '[]',\
            builtin INTEGER NOT NULL DEFAULT 0, archived INTEGER NOT NULL DEFAULT 0,\
            created_at TEXT NOT NULL, updated_at TEXT NOT NULL)",
        "CREATE TABLE IF NOT EXISTS groups(\
            id TEXT PRIMARY KEY, name TEXT NOT NULL, coordinator_bot_id TEXT,\
            member_ids TEXT NOT NULL DEFAULT '[]', announcement TEXT NOT NULL DEFAULT '',\
            permission_overrides TEXT NOT NULL DEFAULT '{}', skills TEXT NOT NULL DEFAULT '[]',\
            created_at TEXT NOT NULL, updated_at TEXT NOT NULL)",
        "CREATE TABLE IF NOT EXISTS skills(\
            id TEXT PRIMARY KEY, name TEXT NOT NULL UNIQUE, description TEXT NOT NULL DEFAULT '',\
            content TEXT NOT NULL DEFAULT '', source TEXT, enabled INTEGER NOT NULL DEFAULT 1,\
            builtin INTEGER NOT NULL DEFAULT 0, created_at TEXT NOT NULL, updated_at TEXT NOT NULL)",
        "CREATE TABLE IF NOT EXISTS skill_proposals(\
            id TEXT PRIMARY KEY, bot_id TEXT, name TEXT NOT NULL, description TEXT NOT NULL DEFAULT '',\
            content TEXT NOT NULL DEFAULT '', status TEXT NOT NULL DEFAULT 'pending',\
            created_at TEXT NOT NULL, updated_at TEXT NOT NULL)",
        "CREATE TABLE IF NOT EXISTS memories(\
            id TEXT PRIMARY KEY, scope TEXT NOT NULL DEFAULT 'bot', owner_id TEXT,\
            category TEXT NOT NULL DEFAULT 'work', text TEXT NOT NULL, why TEXT NOT NULL DEFAULT '',\
            how TEXT NOT NULL DEFAULT '', source TEXT, archived INTEGER NOT NULL DEFAULT 0,\
            created_at TEXT NOT NULL, updated_at TEXT NOT NULL)",
        "CREATE INDEX IF NOT EXISTS idx_memories_scope ON memories(scope, owner_id, archived)",
        "CREATE TABLE IF NOT EXISTS knowledge(\
            id TEXT PRIMARY KEY, scope TEXT NOT NULL DEFAULT 'bot', owner_id TEXT,\
            title TEXT NOT NULL, content TEXT NOT NULL, tags TEXT NOT NULL DEFAULT '',\
            created_at TEXT NOT NULL, updated_at TEXT NOT NULL)",
        "CREATE INDEX IF NOT EXISTS idx_knowledge_scope ON knowledge(scope, owner_id)",
        "CREATE TABLE IF NOT EXISTS routines(\
            id TEXT PRIMARY KEY, bot_id TEXT, group_id TEXT, session_id TEXT,\
            title TEXT NOT NULL, prompt TEXT NOT NULL, schedule TEXT NOT NULL,\
            timezone TEXT NOT NULL DEFAULT 'local', enabled INTEGER NOT NULL DEFAULT 1,\
            next_run_at TEXT, last_run_at TEXT, last_status TEXT, last_error TEXT,\
            created_at TEXT NOT NULL, updated_at TEXT NOT NULL)",
        "CREATE TABLE IF NOT EXISTS routine_runs(\
            id TEXT PRIMARY KEY, routine_id TEXT NOT NULL, session_id TEXT, run_id TEXT,\
            status TEXT NOT NULL, started_at TEXT NOT NULL, finished_at TEXT, error TEXT)",
        "CREATE INDEX IF NOT EXISTS idx_routine_runs ON routine_runs(routine_id, started_at)",
        "CREATE TABLE IF NOT EXISTS todos(\
            id TEXT PRIMARY KEY, session_id TEXT, bot_id TEXT, title TEXT NOT NULL,\
            status TEXT NOT NULL DEFAULT 'open', due TEXT, notes TEXT NOT NULL DEFAULT '',\
            created_at TEXT NOT NULL, updated_at TEXT NOT NULL)",
        "CREATE TABLE IF NOT EXISTS mcp_servers(\
            id TEXT PRIMARY KEY, name TEXT NOT NULL, command TEXT NOT NULL,\
            args TEXT NOT NULL DEFAULT '[]', env TEXT NOT NULL DEFAULT '{}',\
            auto_approve INTEGER NOT NULL DEFAULT 0, enabled INTEGER NOT NULL DEFAULT 1,\
            created_at TEXT NOT NULL, updated_at TEXT NOT NULL)",
        "CREATE TABLE IF NOT EXISTS channels(\
            id TEXT PRIMARY KEY, name TEXT NOT NULL, kind TEXT NOT NULL DEFAULT 'webhook',\
            session_id TEXT, reply_url TEXT, secret_hash TEXT NOT NULL,\
            enabled INTEGER NOT NULL DEFAULT 1, created_at TEXT NOT NULL, updated_at TEXT NOT NULL)",
        "CREATE INDEX IF NOT EXISTS idx_channels_session ON channels(session_id)",
    ];
    for statement in statements {
        sqlx::query(statement).execute(pool).await?;
    }
    ensure_column(pool, "sessions", "bot_id", "TEXT").await?;
    ensure_column(pool, "sessions", "group_id", "TEXT").await?;
    ensure_column(pool, "sessions", "kind", "TEXT NOT NULL DEFAULT 'chat'").await?;
    ensure_column(pool, "sessions", "workdir", "TEXT").await?;
    let now = now_iso();
    sqlx::query(
        "INSERT OR IGNORE INTO bots(id, name, description, category, system_prompt, \
         thinking_level, avatar_color, permission_overrides, skills, quick_prompts, \
         builtin, archived, created_at, updated_at) \
         VALUES('pi', 'Pi', '你的主 Bot，通用本地助手', 'chat', \
         '你是一个严谨、务实的本地 AI 助手，帮助用户在自己的电脑上完成任务。先理解目标，再使用可用工具执行；涉及对外发送、删除、付款或无法撤销的操作时必须先确认。', \
         'medium', 'blue', '{}', '[]', '[]', 1, 0, ?, ?)",
    )
    .bind(&now)
    .bind(&now)
    .execute(pool)
    .await?;
    sqlx::query(
        "UPDATE sessions SET bot_id = 'pi' WHERE bot_id IS NULL AND group_id IS NULL",
    )
    .execute(pool)
    .await?;
    Ok(())
}

// ─────────────────────────── Bots ───────────────────────────

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct BotRow {
    pub id: String,
    pub name: String,
    pub description: String,
    pub category: String,
    pub system_prompt: String,
    pub model_id: Option<String>,
    pub engine: Option<String>,
    pub thinking_level: String,
    pub avatar_color: String,
    pub permission_overrides: Value,
    pub skills: Vec<String>,
    pub quick_prompts: Vec<String>,
    pub builtin: bool,
    pub archived: bool,
    pub created_at: String,
    pub updated_at: String,
}

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BotInput {
    #[serde(default)]
    pub name: Option<String>,
    #[serde(default)]
    pub description: Option<String>,
    #[serde(default)]
    pub category: Option<String>,
    #[serde(default)]
    pub system_prompt: Option<String>,
    #[serde(default)]
    pub model_id: Option<String>,
    #[serde(default)]
    pub engine: Option<String>,
    #[serde(default)]
    pub thinking_level: Option<String>,
    #[serde(default)]
    pub avatar_color: Option<String>,
    #[serde(default)]
    pub permission_overrides: Option<Value>,
    #[serde(default)]
    pub skills: Option<Vec<String>>,
    #[serde(default)]
    pub quick_prompts: Option<Vec<String>>,
    #[serde(default)]
    pub archived: Option<bool>,
}

fn bot_from_row(row: &sqlx::sqlite::SqliteRow) -> Result<BotRow, sqlx::Error> {
    let permission_text: String = row.try_get("permission_overrides")?;
    let skills_text: String = row.try_get("skills")?;
    let prompts_text: String = row.try_get("quick_prompts")?;
    let builtin: i64 = row.try_get("builtin")?;
    let archived: i64 = row.try_get("archived")?;
    Ok(BotRow {
        id: row.try_get("id")?,
        name: row.try_get("name")?,
        description: row.try_get("description")?,
        category: row.try_get("category")?,
        system_prompt: row.try_get("system_prompt")?,
        model_id: row.try_get("model_id")?,
        engine: row.try_get("engine")?,
        thinking_level: row.try_get("thinking_level")?,
        avatar_color: row.try_get("avatar_color")?,
        permission_overrides: serde_json::from_str(&permission_text).unwrap_or_else(|_| json!({})),
        skills: json_or_default(&skills_text),
        quick_prompts: json_or_default(&prompts_text),
        builtin: builtin != 0,
        archived: archived != 0,
        created_at: row.try_get("created_at")?,
        updated_at: row.try_get("updated_at")?,
    })
}

const BOT_SELECT: &str = "SELECT id, name, description, category, system_prompt, model_id, \
    engine, thinking_level, avatar_color, permission_overrides, skills, quick_prompts, \
    builtin, archived, created_at, updated_at FROM bots";

pub async fn list_bots(pool: &SqlitePool, include_archived: bool) -> Result<Vec<BotRow>, sqlx::Error> {
    let query = if include_archived {
        format!("{BOT_SELECT} ORDER BY builtin DESC, name ASC")
    } else {
        format!("{BOT_SELECT} WHERE archived = 0 ORDER BY builtin DESC, name ASC")
    };
    let rows = sqlx::query(&query).fetch_all(pool).await?;
    rows.iter().map(bot_from_row).collect()
}

pub async fn get_bot(pool: &SqlitePool, id: &str) -> Result<Option<BotRow>, sqlx::Error> {
    let query = format!("{BOT_SELECT} WHERE id = ?");
    let row = sqlx::query(&query).bind(id).fetch_optional(pool).await?;
    row.as_ref().map(bot_from_row).transpose()
}

pub async fn create_bot(pool: &SqlitePool, input: &BotInput) -> Result<BotRow, sqlx::Error> {
    let id = new_id("bot");
    let now = now_iso();
    let name = input.name.clone().unwrap_or_else(|| "新 Bot".to_string());
    let description = input.description.clone().unwrap_or_default();
    let category = input.category.clone().unwrap_or_else(|| "chat".to_string());
    let system_prompt = input.system_prompt.clone().unwrap_or_default();
    let thinking_level = input
        .thinking_level
        .clone()
        .unwrap_or_else(|| "medium".to_string());
    let avatar_color = input.avatar_color.clone().unwrap_or_else(|| "blue".to_string());
    let overrides = input
        .permission_overrides
        .clone()
        .unwrap_or_else(|| json!({}));
    let skills = input.skills.clone().unwrap_or_default();
    let quick_prompts = input.quick_prompts.clone().unwrap_or_default();
    let archived = input.archived.unwrap_or(false);
    sqlx::query(
        "INSERT INTO bots(id, name, description, category, system_prompt, model_id, engine, \
         thinking_level, avatar_color, permission_overrides, skills, quick_prompts, builtin, \
         archived, created_at, updated_at) VALUES(?,?,?,?,?,?,?,?,?,?,?,?,0,?,?,?)",
    )
    .bind(&id)
    .bind(&name)
    .bind(&description)
    .bind(&category)
    .bind(&system_prompt)
    .bind(&input.model_id)
    .bind(&input.engine)
    .bind(&thinking_level)
    .bind(&avatar_color)
    .bind(serde_json::to_string(&overrides).unwrap_or_else(|_| "{}".into()))
    .bind(serde_json::to_string(&skills).unwrap_or_else(|_| "[]".into()))
    .bind(serde_json::to_string(&quick_prompts).unwrap_or_else(|_| "[]".into()))
    .bind(if archived { 1_i64 } else { 0 })
    .bind(&now)
    .bind(&now)
    .execute(pool)
    .await?;
    get_bot(pool, &id)
        .await?
        .ok_or(sqlx::Error::RowNotFound)
}

pub async fn update_bot(
    pool: &SqlitePool,
    id: &str,
    input: &BotInput,
) -> Result<Option<BotRow>, sqlx::Error> {
    let Some(mut bot) = get_bot(pool, id).await? else {
        return Ok(None);
    };
    let mut model_id = input.model_id.clone().or(bot.model_id.clone());
    if input.model_id.as_deref() == Some("") {
        model_id = None;
    }
    if let Some(name) = &input.name {
        bot.name = name.clone();
    }
    if let Some(description) = &input.description {
        bot.description = description.clone();
    }
    if let Some(category) = &input.category {
        bot.category = category.clone();
    }
    if let Some(prompt) = &input.system_prompt {
        bot.system_prompt = prompt.clone();
    }
    if let Some(engine) = &input.engine {
        bot.engine = if engine.is_empty() { None } else { Some(engine.clone()) };
    }
    if let Some(level) = &input.thinking_level {
        bot.thinking_level = level.clone();
    }
    if let Some(color) = &input.avatar_color {
        bot.avatar_color = color.clone();
    }
    if let Some(overrides) = &input.permission_overrides {
        bot.permission_overrides = overrides.clone();
    }
    if let Some(skills) = &input.skills {
        bot.skills = skills.clone();
    }
    if let Some(prompts) = &input.quick_prompts {
        bot.quick_prompts = prompts.clone();
    }
    if let Some(archived) = input.archived {
        bot.archived = archived;
    }
    bot.model_id = model_id;
    let now = now_iso();
    sqlx::query(
        "UPDATE bots SET name=?, description=?, category=?, system_prompt=?, model_id=?, engine=?, \
         thinking_level=?, avatar_color=?, permission_overrides=?, skills=?, quick_prompts=?, \
         archived=?, updated_at=? WHERE id=?",
    )
    .bind(&bot.name)
    .bind(&bot.description)
    .bind(&bot.category)
    .bind(&bot.system_prompt)
    .bind(&bot.model_id)
    .bind(&bot.engine)
    .bind(&bot.thinking_level)
    .bind(&bot.avatar_color)
    .bind(serde_json::to_string(&bot.permission_overrides).unwrap_or_else(|_| "{}".into()))
    .bind(serde_json::to_string(&bot.skills).unwrap_or_else(|_| "[]".into()))
    .bind(serde_json::to_string(&bot.quick_prompts).unwrap_or_else(|_| "[]".into()))
    .bind(if bot.archived { 1_i64 } else { 0 })
    .bind(&now)
    .bind(id)
    .execute(pool)
    .await?;
    bot.updated_at = now;
    Ok(Some(bot))
}

pub async fn delete_bot(pool: &SqlitePool, id: &str) -> Result<bool, sqlx::Error> {
    let result = sqlx::query("DELETE FROM bots WHERE id = ? AND builtin = 0")
        .bind(id)
        .execute(pool)
        .await?;
    Ok(result.rows_affected() > 0)
}

// ─────────────────────────── Groups ───────────────────────────

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct GroupRow {
    pub id: String,
    pub name: String,
    pub coordinator_bot_id: Option<String>,
    pub member_ids: Vec<String>,
    pub announcement: String,
    pub permission_overrides: Value,
    pub skills: Vec<String>,
    pub created_at: String,
    pub updated_at: String,
}

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GroupInput {
    #[serde(default)]
    pub name: Option<String>,
    #[serde(default)]
    pub coordinator_bot_id: Option<String>,
    #[serde(default)]
    pub member_ids: Option<Vec<String>>,
    #[serde(default)]
    pub announcement: Option<String>,
    #[serde(default)]
    pub permission_overrides: Option<Value>,
    #[serde(default)]
    pub skills: Option<Vec<String>>,
}

fn group_from_row(row: &sqlite_row::SqliteRowRef<'_>) -> Result<GroupRow, sqlx::Error> {
    let members: String = row.try_get("member_ids")?;
    let overrides: String = row.try_get("permission_overrides")?;
    let skills: String = row.try_get("skills")?;
    Ok(GroupRow {
        id: row.try_get("id")?,
        name: row.try_get("name")?,
        coordinator_bot_id: row.try_get("coordinator_bot_id")?,
        member_ids: json_or_default(&members),
        announcement: row.try_get("announcement")?,
        permission_overrides: serde_json::from_str(&overrides).unwrap_or_else(|_| json!({})),
        skills: json_or_default(&skills),
        created_at: row.try_get("created_at")?,
        updated_at: row.try_get("updated_at")?,
    })
}

mod sqlite_row {
    pub type SqliteRowRef<'a> = sqlx::sqlite::SqliteRow;
    #[allow(dead_code)]
    fn _use(_: &SqliteRowRef<'_>) {}
}

const GROUP_SELECT: &str = "SELECT id, name, coordinator_bot_id, member_ids, announcement, \
    permission_overrides, skills, created_at, updated_at FROM groups";

pub async fn list_groups(pool: &SqlitePool) -> Result<Vec<GroupRow>, sqlx::Error> {
    let query = format!("{GROUP_SELECT} ORDER BY name ASC");
    let rows = sqlx::query(&query).fetch_all(pool).await?;
    rows.iter().map(group_from_row).collect()
}

pub async fn get_group(pool: &SqlitePool, id: &str) -> Result<Option<GroupRow>, sqlx::Error> {
    let query = format!("{GROUP_SELECT} WHERE id = ?");
    let row = sqlx::query(&query).bind(id).fetch_optional(pool).await?;
    row.as_ref().map(group_from_row).transpose()
}

pub async fn create_group(pool: &SqlitePool, input: &GroupInput) -> Result<GroupRow, sqlx::Error> {
    let id = new_id("grp");
    let now = now_iso();
    let name = input.name.clone().unwrap_or_else(|| "新群聊".to_string());
    let members = input.member_ids.clone().unwrap_or_default();
    let overrides = input
        .permission_overrides
        .clone()
        .unwrap_or_else(|| json!({}));
    let skills = input.skills.clone().unwrap_or_default();
    sqlx::query(
        "INSERT INTO groups(id, name, coordinator_bot_id, member_ids, announcement, \
         permission_overrides, skills, created_at, updated_at) VALUES(?,?,?,?,?,?,?,?,?)",
    )
    .bind(&id)
    .bind(&name)
    .bind(&input.coordinator_bot_id)
    .bind(serde_json::to_string(&members).unwrap_or_else(|_| "[]".into()))
    .bind(input.announcement.clone().unwrap_or_default())
    .bind(serde_json::to_string(&overrides).unwrap_or_else(|_| "{}".into()))
    .bind(serde_json::to_string(&skills).unwrap_or_else(|_| "[]".into()))
    .bind(&now)
    .bind(&now)
    .execute(pool)
    .await?;
    get_group(pool, &id)
        .await?
        .ok_or(sqlx::Error::RowNotFound)
}

pub async fn update_group(
    pool: &SqlitePool,
    id: &str,
    input: &GroupInput,
) -> Result<Option<GroupRow>, sqlx::Error> {
    let Some(mut group) = get_group(pool, id).await? else {
        return Ok(None);
    };
    if let Some(name) = &input.name {
        group.name = name.clone();
    }
    if let Some(coordinator) = &input.coordinator_bot_id {
        group.coordinator_bot_id = if coordinator.is_empty() {
            None
        } else {
            Some(coordinator.clone())
        };
    }
    if let Some(members) = &input.member_ids {
        group.member_ids = members.clone();
    }
    if let Some(announcement) = &input.announcement {
        group.announcement = announcement.clone();
    }
    if let Some(overrides) = &input.permission_overrides {
        group.permission_overrides = overrides.clone();
    }
    if let Some(skills) = &input.skills {
        group.skills = skills.clone();
    }
    let now = now_iso();
    sqlx::query(
        "UPDATE groups SET name=?, coordinator_bot_id=?, member_ids=?, announcement=?, \
         permission_overrides=?, skills=?, updated_at=? WHERE id=?",
    )
    .bind(&group.name)
    .bind(&group.coordinator_bot_id)
    .bind(serde_json::to_string(&group.member_ids).unwrap_or_else(|_| "[]".into()))
    .bind(&group.announcement)
    .bind(serde_json::to_string(&group.permission_overrides).unwrap_or_else(|_| "{}".into()))
    .bind(serde_json::to_string(&group.skills).unwrap_or_else(|_| "[]".into()))
    .bind(&now)
    .bind(id)
    .execute(pool)
    .await?;
    group.updated_at = now;
    Ok(Some(group))
}

pub async fn delete_group(pool: &SqlitePool, id: &str) -> Result<bool, sqlx::Error> {
    let result = sqlx::query("DELETE FROM groups WHERE id = ?")
        .bind(id)
        .execute(pool)
        .await?;
    Ok(result.rows_affected() > 0)
}

// ─────────────────────────── Skills ───────────────────────────

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SkillRow {
    pub id: String,
    pub name: String,
    pub description: String,
    pub content: String,
    pub source: Option<String>,
    pub enabled: bool,
    pub builtin: bool,
    pub created_at: String,
    pub updated_at: String,
}

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SkillInput {
    #[serde(default)]
    pub name: Option<String>,
    #[serde(default)]
    pub description: Option<String>,
    #[serde(default)]
    pub content: Option<String>,
    #[serde(default)]
    pub source: Option<String>,
    #[serde(default)]
    pub enabled: Option<bool>,
}

fn skill_from_row(row: &sqlx::sqlite::SqliteRow) -> Result<SkillRow, sqlx::Error> {
    let enabled: i64 = row.try_get("enabled")?;
    let builtin: i64 = row.try_get("builtin")?;
    Ok(SkillRow {
        id: row.try_get("id")?,
        name: row.try_get("name")?,
        description: row.try_get("description")?,
        content: row.try_get("content")?,
        source: row.try_get("source")?,
        enabled: enabled != 0,
        builtin: builtin != 0,
        created_at: row.try_get("created_at")?,
        updated_at: row.try_get("updated_at")?,
    })
}

const SKILL_SELECT: &str = "SELECT id, name, description, content, source, enabled, builtin, \
    created_at, updated_at FROM skills";

pub async fn list_skills(pool: &SqlitePool) -> Result<Vec<SkillRow>, sqlx::Error> {
    let query = format!("{SKILL_SELECT} ORDER BY name ASC");
    let rows = sqlx::query(&query).fetch_all(pool).await?;
    rows.iter().map(skill_from_row).collect()
}

pub async fn get_skill(pool: &SqlitePool, id: &str) -> Result<Option<SkillRow>, sqlx::Error> {
    let by_id = format!("{SKILL_SELECT} WHERE id = ?");
    if let Some(row) = sqlx::query(&by_id).bind(id).fetch_optional(pool).await? {
        return skill_from_row(&row).map(Some);
    }
    let by_name = format!("{SKILL_SELECT} WHERE name = ?");
    let row = sqlx::query(&by_name).bind(id).fetch_optional(pool).await?;
    row.as_ref().map(skill_from_row).transpose()
}

pub fn parse_skill_front_matter(content: &str) -> (Option<String>, Option<String>) {
    let mut name = None;
    let mut description = None;
    let mut lines = content.lines();
    if lines.next().map(str::trim) != Some("---") {
        return (name, description);
    }
    for line in lines {
        let line = line.trim();
        if line == "---" {
            break;
        }
        if let Some((key, value)) = line.split_once(':') {
            let value = value.trim().trim_matches('"').trim_matches('\'').to_string();
            match key.trim() {
                "name" => name = Some(value),
                "description" => description = Some(value),
                _ => {}
            }
        }
    }
    (name, description)
}

pub async fn create_skill(pool: &SqlitePool, input: &SkillInput) -> Result<SkillRow, sqlx::Error> {
    let id = new_id("skill");
    let now = now_iso();
    let content = input.content.clone().unwrap_or_default();
    let (fm_name, fm_desc) = parse_skill_front_matter(&content);
    let name = input
        .name
        .clone()
        .or(fm_name)
        .unwrap_or_else(|| "未命名技能".to_string());
    let description = input
        .description
        .clone()
        .or(fm_desc)
        .unwrap_or_default();
    let enabled = input.enabled.unwrap_or(true);
    sqlx::query(
        "INSERT INTO skills(id, name, description, content, source, enabled, builtin, \
         created_at, updated_at) VALUES(?,?,?,?,?,?,0,?,?)",
    )
    .bind(&id)
    .bind(&name)
    .bind(&description)
    .bind(&content)
    .bind(&input.source)
    .bind(if enabled { 1_i64 } else { 0 })
    .bind(&now)
    .bind(&now)
    .execute(pool)
    .await?;
    get_skill(pool, &id)
        .await?
        .ok_or(sqlx::Error::RowNotFound)
}

pub async fn update_skill(
    pool: &SqlitePool,
    id: &str,
    input: &SkillInput,
) -> Result<Option<SkillRow>, sqlx::Error> {
    let Some(mut skill) = get_skill(pool, id).await? else {
        return Ok(None);
    };
    if let Some(name) = &input.name {
        skill.name = name.clone();
    }
    if let Some(description) = &input.description {
        skill.description = description.clone();
    }
    if let Some(content) = &input.content {
        skill.content = content.clone();
        let (fm_name, fm_desc) = parse_skill_front_matter(content);
        if input.name.is_none() {
            if let Some(fm_name) = fm_name {
                skill.name = fm_name;
            }
        }
        if input.description.is_none() {
            if let Some(fm_desc) = fm_desc {
                skill.description = fm_desc;
            }
        }
    }
    if let Some(source) = &input.source {
        skill.source = Some(source.clone());
    }
    if let Some(enabled) = input.enabled {
        skill.enabled = enabled;
    }
    let now = now_iso();
    sqlx::query(
        "UPDATE skills SET name=?, description=?, content=?, source=?, enabled=?, updated_at=? WHERE id=?",
    )
    .bind(&skill.name)
    .bind(&skill.description)
    .bind(&skill.content)
    .bind(&skill.source)
    .bind(if skill.enabled { 1_i64 } else { 0 })
    .bind(&now)
    .bind(&skill.id)
    .execute(pool)
    .await?;
    skill.updated_at = now;
    Ok(Some(skill))
}

pub async fn delete_skill(pool: &SqlitePool, id: &str) -> Result<bool, sqlx::Error> {
    let skill = get_skill(pool, id).await?;
    let Some(skill) = skill else { return Ok(false) };
    if skill.builtin {
        return Ok(false);
    }
    let result = sqlx::query("DELETE FROM skills WHERE id = ?")
        .bind(&skill.id)
        .execute(pool)
        .await?;
    Ok(result.rows_affected() > 0)
}

pub async fn propose_skill(
    pool: &SqlitePool,
    bot_id: Option<&str>,
    input: &SkillInput,
) -> Result<Value, sqlx::Error> {
    let id = new_id("skillprop");
    let now = now_iso();
    let content = input.content.clone().unwrap_or_default();
    let (fm_name, fm_desc) = parse_skill_front_matter(&content);
    let name = input
        .name
        .clone()
        .or(fm_name)
        .unwrap_or_else(|| "未命名技能".to_string());
    let description = input.description.clone().or(fm_desc).unwrap_or_default();
    sqlx::query(
        "INSERT INTO skill_proposals(id, bot_id, name, description, content, status, \
         created_at, updated_at) VALUES(?,?,?,?,?,'pending',?,?)",
    )
    .bind(&id)
    .bind(bot_id)
    .bind(&name)
    .bind(&description)
    .bind(&content)
    .bind(&now)
    .bind(&now)
    .execute(pool)
    .await?;
    Ok(json!({
        "id": id,
        "status": "pending",
        "message": "技能提议已保存，等待用户在设置中确认启用"
    }))
}

pub async fn list_skill_proposals(pool: &SqlitePool) -> Result<Vec<Value>, sqlx::Error> {
    let rows = sqlx::query(
        "SELECT id, bot_id, name, description, content, status, created_at, updated_at \
         FROM skill_proposals ORDER BY created_at DESC",
    )
    .fetch_all(pool)
    .await?;
    let mut list = Vec::with_capacity(rows.len());
    for row in rows {
        list.push(json!({
            "id": row.try_get::<String, _>("id")?,
            "botId": row.try_get::<Option<String>, _>("bot_id")?,
            "name": row.try_get::<String, _>("name")?,
            "description": row.try_get::<String, _>("description")?,
            "content": row.try_get::<String, _>("content")?,
            "status": row.try_get::<String, _>("status")?,
            "createdAt": row.try_get::<String, _>("created_at")?,
            "updatedAt": row.try_get::<String, _>("updated_at")?,
        }));
    }
    Ok(list)
}

pub async fn approve_skill_proposal(pool: &SqlitePool, id: &str) -> Result<Option<SkillRow>, sqlx::Error> {
    let row = sqlx::query(
        "SELECT id, bot_id, name, description, content, status FROM skill_proposals WHERE id = ?",
    )
    .bind(id)
    .fetch_optional(pool)
    .await?;
    let Some(row) = row else { return Ok(None) };
    let status: String = row.try_get("status")?;
    if status != "pending" {
        return Ok(None);
    }
    let input = SkillInput {
        name: Some(row.try_get("name")?),
        description: Some(row.try_get("description")?),
        content: Some(row.try_get("content")?),
        source: row.try_get("bot_id")?,
        enabled: Some(true),
    };
    let skill = create_skill(pool, &input).await?;
    sqlx::query("UPDATE skill_proposals SET status = 'approved', updated_at = ? WHERE id = ?")
        .bind(now_iso())
        .bind(id)
        .execute(pool)
        .await?;
    Ok(Some(skill))
}

// ─────────────────────────── Memory ───────────────────────────

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct MemoryRow {
    pub id: String,
    pub scope: String,
    pub owner_id: Option<String>,
    pub category: String,
    pub text: String,
    pub why: String,
    pub how: String,
    pub source: Option<String>,
    pub archived: bool,
    pub created_at: String,
    pub updated_at: String,
}

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MemoryInput {
    #[serde(default)]
    pub scope: Option<String>,
    #[serde(default)]
    pub owner_id: Option<String>,
    #[serde(default)]
    pub category: Option<String>,
    #[serde(default)]
    pub text: Option<String>,
    #[serde(default)]
    pub why: Option<String>,
    #[serde(default)]
    pub how: Option<String>,
    #[serde(default)]
    pub source: Option<String>,
    #[serde(default)]
    pub archived: Option<bool>,
}

fn memory_from_row(row: &sqlx::sqlite::SqliteRow) -> Result<MemoryRow, sqlx::Error> {
    let archived: i64 = row.try_get("archived")?;
    Ok(MemoryRow {
        id: row.try_get("id")?,
        scope: row.try_get("scope")?,
        owner_id: row.try_get("owner_id")?,
        category: row.try_get("category")?,
        text: row.try_get("text")?,
        why: row.try_get("why")?,
        how: row.try_get("how")?,
        source: row.try_get("source")?,
        archived: archived != 0,
        created_at: row.try_get("created_at")?,
        updated_at: row.try_get("updated_at")?,
    })
}

const MEMORY_SELECT: &str = "SELECT id, scope, owner_id, category, text, why, how, source, \
    archived, created_at, updated_at FROM memories";

pub async fn list_memories(
    pool: &SqlitePool,
    scope: Option<&str>,
    owner_id: Option<&str>,
    query: Option<&str>,
    include_archived: bool,
) -> Result<Vec<MemoryRow>, sqlx::Error> {
    let mut sql = format!("{MEMORY_SELECT} WHERE 1=1");
    let mut args: Vec<String> = Vec::new();
    if !include_archived {
        sql.push_str(" AND archived = 0");
    }
    if let Some(scope) = scope.filter(|s| !s.is_empty()) {
        sql.push_str(" AND scope = ?");
        args.push(scope.to_string());
    }
    if let Some(owner) = owner_id.filter(|s| !s.is_empty()) {
        sql.push_str(" AND owner_id = ?");
        args.push(owner.to_string());
    }
    if let Some(query) = query.filter(|s| !s.trim().is_empty()) {
        sql.push_str(" AND (text LIKE ? OR why LIKE ? OR how LIKE ?)");
        let like = format!("%{}%", query.trim());
        args.push(like.clone());
        args.push(like.clone());
        args.push(like);
    }
    sql.push_str(" ORDER BY updated_at DESC LIMIT 500");
    let mut request = sqlx::query(&sql);
    for arg in args {
        request = request.bind(arg);
    }
    let rows = request.fetch_all(pool).await?;
    rows.iter().map(memory_from_row).collect()
}

pub async fn get_memory(pool: &SqlitePool, id: &str) -> Result<Option<MemoryRow>, sqlx::Error> {
    let query = format!("{MEMORY_SELECT} WHERE id = ?");
    let row = sqlx::query(&query).bind(id).fetch_optional(pool).await?;
    row.as_ref().map(memory_from_row).transpose()
}

pub async fn add_memory(pool: &SqlitePool, input: &MemoryInput) -> Result<MemoryRow, sqlx::Error> {
    let id = new_id("mem");
    let now = now_iso();
    sqlx::query(
        "INSERT INTO memories(id, scope, owner_id, category, text, why, how, source, archived, \
         created_at, updated_at) VALUES(?,?,?,?,?,?,?,?,0,?,?)",
    )
    .bind(&id)
    .bind(input.scope.clone().unwrap_or_else(|| "bot".into()))
    .bind(&input.owner_id)
    .bind(input.category.clone().unwrap_or_else(|| "work".into()))
    .bind(input.text.clone().unwrap_or_default())
    .bind(input.why.clone().unwrap_or_default())
    .bind(input.how.clone().unwrap_or_default())
    .bind(&input.source)
    .bind(&now)
    .bind(&now)
    .execute(pool)
    .await?;
    get_memory(pool, &id).await?.ok_or(sqlx::Error::RowNotFound)
}

pub async fn update_memory(
    pool: &SqlitePool,
    id: &str,
    input: &MemoryInput,
) -> Result<Option<MemoryRow>, sqlx::Error> {
    let Some(mut memory) = get_memory(pool, id).await? else {
        return Ok(None);
    };
    if let Some(scope) = &input.scope {
        memory.scope = scope.clone();
    }
    if let Some(owner) = &input.owner_id {
        memory.owner_id = Some(owner.clone());
    }
    if let Some(category) = &input.category {
        memory.category = category.clone();
    }
    if let Some(text) = &input.text {
        memory.text = text.clone();
    }
    if let Some(why) = &input.why {
        memory.why = why.clone();
    }
    if let Some(how) = &input.how {
        memory.how = how.clone();
    }
    if let Some(source) = &input.source {
        memory.source = Some(source.clone());
    }
    if let Some(archived) = input.archived {
        memory.archived = archived;
    }
    let now = now_iso();
    sqlx::query(
        "UPDATE memories SET scope=?, owner_id=?, category=?, text=?, why=?, how=?, source=?, \
         archived=?, updated_at=? WHERE id=?",
    )
    .bind(&memory.scope)
    .bind(&memory.owner_id)
    .bind(&memory.category)
    .bind(&memory.text)
    .bind(&memory.why)
    .bind(&memory.how)
    .bind(&memory.source)
    .bind(if memory.archived { 1_i64 } else { 0 })
    .bind(&now)
    .bind(&memory.id)
    .execute(pool)
    .await?;
    memory.updated_at = now;
    Ok(Some(memory))
}

pub async fn delete_memory(pool: &SqlitePool, id: &str) -> Result<bool, sqlx::Error> {
    let result = sqlx::query("DELETE FROM memories WHERE id = ?")
        .bind(id)
        .execute(pool)
        .await?;
    Ok(result.rows_affected() > 0)
}

pub const AGENTS_MEMORY_START: &str = "<!-- pibot:memory:start -->";
pub const AGENTS_MEMORY_END: &str = "<!-- pibot:memory:end -->";

fn format_memory_line(memory: &MemoryRow) -> String {
    let mut line = format!("[{}] {}", memory.category, memory.text);
    if !memory.why.trim().is_empty() {
        line.push_str(&format!("（原因：{}）", memory.why.trim()));
    }
    if !memory.how.trim().is_empty() {
        line.push_str(&format!("（做法：{}）", memory.how.trim()));
    }
    line
}

fn split_agents_section(existing: &str) -> Option<(String, String)> {
    let start = existing.find(AGENTS_MEMORY_START)?;
    let relative_end = existing[start..].find(AGENTS_MEMORY_END)?;
    let end = start + relative_end + AGENTS_MEMORY_END.len();
    Some((
        existing[..start].to_string(),
        existing[end..].to_string(),
    ))
}

pub fn project_memory_section_lines(workdir: &Path) -> Option<Vec<String>> {
    let path = workdir.join("AGENTS.md");
    let text = std::fs::read_to_string(path).ok()?;
    let start = text.find(AGENTS_MEMORY_START)? + AGENTS_MEMORY_START.len();
    let relative_end = text[start..].find(AGENTS_MEMORY_END)?;
    let section = &text[start..start + relative_end];
    let lines: Vec<String> = section
        .lines()
        .map(str::trim)
        .filter(|line| line.starts_with("- "))
        .map(str::to_string)
        .collect();
    if lines.is_empty() {
        None
    } else {
        Some(lines)
    }
}

pub async fn sync_project_memory_file(pool: &SqlitePool, workdir: &str) -> Result<(), String> {
    if workdir.trim().is_empty() {
        return Ok(());
    }
    let memories = list_memories(pool, Some("project"), Some(workdir), None, false)
        .await
        .map_err(|error| format!("读取项目记忆失败: {error}"))?;
    let path = Path::new(workdir).join("AGENTS.md");
    let existing = tokio::fs::read_to_string(&path).await.unwrap_or_default();
    let had_file = !existing.is_empty() || path.exists();
    let new_content = if memories.is_empty() {
        if let Some((before, after)) = split_agents_section(&existing) {
            let mut out = before.trim_end().to_string();
            let after = after.trim();
            if !out.is_empty() && !after.is_empty() {
                out.push_str("\n\n");
            }
            out.push_str(after);
            if !out.is_empty() {
                out.push('\n');
            }
            out
        } else {
            existing.clone()
        }
    } else {
        let mut block = String::new();
        block.push_str(AGENTS_MEMORY_START);
        block.push_str("\n## Pi 项目记忆\n\n");
        for memory in &memories {
            block.push_str(&format!("- {}\n", format_memory_line(memory)));
        }
        block.push_str(AGENTS_MEMORY_END);
        if let Some((before, after)) = split_agents_section(&existing) {
            let mut out = before.trim_end().to_string();
            if !out.is_empty() {
                out.push_str("\n\n");
            }
            out.push_str(&block);
            out.push('\n');
            let after = after.trim();
            if !after.is_empty() {
                out.push('\n');
                out.push_str(after);
                out.push('\n');
            }
            out
        } else if existing.trim().is_empty() {
            format!("{block}\n")
        } else {
            format!("{}\n\n{block}\n", existing.trim_end())
        }
    };
    if !had_file && memories.is_empty() {
        return Ok(());
    }
    if new_content == existing {
        return Ok(());
    }
    if let Some(parent) = path.parent() {
        tokio::fs::create_dir_all(parent)
            .await
            .map_err(|error| format!("创建 AGENTS.md 目录失败: {error}"))?;
    }
    tokio::fs::write(&path, new_content)
        .await
        .map_err(|error| format!("写入 AGENTS.md 失败: {error}"))?;
    Ok(())
}

pub async fn search_memories(
    pool: &SqlitePool,
    query: &str,
    scope: Option<&str>,
    owner_id: Option<&str>,
    limit: i64,
) -> Result<Vec<MemoryRow>, sqlx::Error> {
    let mut sql = format!("{MEMORY_SELECT} WHERE archived = 0");
    let mut args: Vec<String> = Vec::new();
    if !query.trim().is_empty() {
        sql.push_str(" AND (text LIKE ? OR why LIKE ? OR how LIKE ?)");
        let like = format!("%{}%", query.trim());
        args.push(like.clone());
        args.push(like.clone());
        args.push(like);
    }
    if let Some(scope) = scope.filter(|s| !s.is_empty()) {
        sql.push_str(" AND (scope = ? OR scope = 'global')");
        args.push(scope.to_string());
    }
    if let Some(owner) = owner_id.filter(|s| !s.is_empty()) {
        sql.push_str(" AND (owner_id = ? OR owner_id IS NULL OR scope = 'global')");
        args.push(owner.to_string());
    }
    sql.push_str(" ORDER BY updated_at DESC LIMIT ?");
    let mut request = sqlx::query(&sql);
    for arg in args {
        request = request.bind(arg);
    }
    request = request.bind(limit.max(1).min(500));
    let rows = request.fetch_all(pool).await?;
    rows.iter().map(memory_from_row).collect()
}

// ─────────────────────────── Knowledge ───────────────────────────

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct KnowledgeRow {
    pub id: String,
    pub scope: String,
    pub owner_id: Option<String>,
    pub title: String,
    pub content: String,
    pub tags: String,
    pub created_at: String,
    pub updated_at: String,
}

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct KnowledgeInput {
    #[serde(default)]
    pub scope: Option<String>,
    #[serde(default)]
    pub owner_id: Option<String>,
    #[serde(default)]
    pub title: Option<String>,
    #[serde(default)]
    pub content: Option<String>,
    #[serde(default)]
    pub tags: Option<String>,
}

fn knowledge_from_row(row: &sqlx::sqlite::SqliteRow) -> Result<KnowledgeRow, sqlx::Error> {
    Ok(KnowledgeRow {
        id: row.try_get("id")?,
        scope: row.try_get("scope")?,
        owner_id: row.try_get("owner_id")?,
        title: row.try_get("title")?,
        content: row.try_get("content")?,
        tags: row.try_get("tags")?,
        created_at: row.try_get("created_at")?,
        updated_at: row.try_get("updated_at")?,
    })
}

const KNOWLEDGE_SELECT: &str = "SELECT id, scope, owner_id, title, content, tags, created_at, \
    updated_at FROM knowledge";

pub async fn list_knowledge(
    pool: &SqlitePool,
    scope: Option<&str>,
    owner_id: Option<&str>,
    query: Option<&str>,
) -> Result<Vec<KnowledgeRow>, sqlx::Error> {
    let mut sql = format!("{KNOWLEDGE_SELECT} WHERE 1=1");
    let mut args = Vec::new();
    if let Some(scope) = scope.filter(|s| !s.is_empty()) {
        sql.push_str(" AND (scope = ? OR scope = 'global')");
        args.push(scope.to_string());
    }
    if let Some(owner) = owner_id.filter(|s| !s.is_empty()) {
        sql.push_str(" AND (owner_id = ? OR owner_id IS NULL OR scope = 'global')");
        args.push(owner.to_string());
    }
    if let Some(query) = query.filter(|s| !s.trim().is_empty()) {
        sql.push_str(" AND (title LIKE ? OR content LIKE ? OR tags LIKE ?)");
        let like = format!("%{}%", query.trim());
        args.push(like.clone());
        args.push(like.clone());
        args.push(like);
    }
    sql.push_str(" ORDER BY updated_at DESC LIMIT 200");
    let mut request = sqlx::query(&sql);
    for arg in args {
        request = request.bind(arg);
    }
    let rows = request.fetch_all(pool).await?;
    rows.iter().map(knowledge_from_row).collect()
}

pub async fn get_knowledge(pool: &SqlitePool, id: &str) -> Result<Option<KnowledgeRow>, sqlx::Error> {
    let query = format!("{KNOWLEDGE_SELECT} WHERE id = ?");
    let row = sqlx::query(&query).bind(id).fetch_optional(pool).await?;
    row.as_ref().map(knowledge_from_row).transpose()
}

pub async fn create_knowledge(
    pool: &SqlitePool,
    input: &KnowledgeInput,
) -> Result<KnowledgeRow, sqlx::Error> {
    let id = new_id("know");
    let now = now_iso();
    sqlx::query(
        "INSERT INTO knowledge(id, scope, owner_id, title, content, tags, created_at, updated_at) \
         VALUES(?,?,?,?,?,?,?,?)",
    )
    .bind(&id)
    .bind(input.scope.clone().unwrap_or_else(|| "bot".into()))
    .bind(&input.owner_id)
    .bind(input.title.clone().unwrap_or_else(|| "未命名".into()))
    .bind(input.content.clone().unwrap_or_default())
    .bind(input.tags.clone().unwrap_or_default())
    .bind(&now)
    .bind(&now)
    .execute(pool)
    .await?;
    get_knowledge(pool, &id).await?.ok_or(sqlx::Error::RowNotFound)
}

pub async fn update_knowledge(
    pool: &SqlitePool,
    id: &str,
    input: &KnowledgeInput,
) -> Result<Option<KnowledgeRow>, sqlx::Error> {
    let Some(mut item) = get_knowledge(pool, id).await? else {
        return Ok(None);
    };
    if let Some(scope) = &input.scope {
        item.scope = scope.clone();
    }
    if let Some(owner) = &input.owner_id {
        item.owner_id = Some(owner.clone());
    }
    if let Some(title) = &input.title {
        item.title = title.clone();
    }
    if let Some(content) = &input.content {
        item.content = content.clone();
    }
    if let Some(tags) = &input.tags {
        item.tags = tags.clone();
    }
    let now = now_iso();
    sqlx::query(
        "UPDATE knowledge SET scope=?, owner_id=?, title=?, content=?, tags=?, updated_at=? WHERE id=?",
    )
    .bind(&item.scope)
    .bind(&item.owner_id)
    .bind(&item.title)
    .bind(&item.content)
    .bind(&item.tags)
    .bind(&now)
    .bind(&item.id)
    .execute(pool)
    .await?;
    item.updated_at = now;
    Ok(Some(item))
}

pub async fn delete_knowledge(pool: &SqlitePool, id: &str) -> Result<bool, sqlx::Error> {
    let result = sqlx::query("DELETE FROM knowledge WHERE id = ?")
        .bind(id)
        .execute(pool)
        .await?;
    Ok(result.rows_affected() > 0)
}

// ─────────────────────────── Routines ───────────────────────────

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
    let now = now_iso();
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
    let now = now_iso();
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
    let now = now_iso();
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
    let now = now_iso();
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
    let now = now_iso();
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
    let now = now_iso();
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
    let now = now_iso();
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

// ─────────────────────────── Prompt assembly ───────────────────────────

#[derive(Clone, Debug)]
pub struct PromptSession {
    pub id: String,
    pub title: String,
    pub bot_id: Option<String>,
    pub group_id: Option<String>,
    pub kind: String,
    pub workdir: Option<String>,
}

#[derive(Clone, Debug)]
pub struct PromptBuild {
    pub instruction: String,
    pub bot_id: Option<String>,
    pub engine: Option<String>,
    pub model_id: Option<String>,
    pub permission_overrides: Value,
    pub workdir: PathBuf,
}

fn merge_overrides(base: &Value, extra: &Value) -> Value {
    let mut map = base.as_object().cloned().unwrap_or_default();
    if let Some(extra) = extra.as_object() {
        for (key, value) in extra {
            map.insert(key.clone(), value.clone());
        }
    }
    Value::Object(map)
}

pub async fn build_prompt(
    pool: &SqlitePool,
    session: &PromptSession,
    user_text: &str,
    data_dir: &Path,
) -> Result<PromptBuild, sqlx::Error> {
    let workdir = match session.workdir.as_deref().filter(|s| !s.trim().is_empty()) {
        Some(path) => PathBuf::from(path),
        None => data_dir.join("workspaces").join(&session.id),
    };
    let _ = tokio::fs::create_dir_all(&workdir).await;

    let group = match session.group_id.as_deref() {
        Some(id) if !id.is_empty() => get_group(pool, id).await?,
        _ => None,
    };
    let effective_bot_id = group
        .as_ref()
        .and_then(|g| g.coordinator_bot_id.clone().or_else(|| g.member_ids.first().cloned()))
        .or_else(|| session.bot_id.clone())
        .unwrap_or_else(|| "pi".to_string());
    let bot = get_bot(pool, &effective_bot_id)
        .await?
        .or(get_bot(pool, "pi").await?);

    let mut permission_overrides = json!({});
    let mut assigned_skills: Vec<String> = Vec::new();
    if let Some(group) = &group {
        permission_overrides = merge_overrides(&permission_overrides, &group.permission_overrides);
        assigned_skills = group.skills.clone();
    }
    if let Some(bot) = &bot {
        permission_overrides = merge_overrides(&permission_overrides, &bot.permission_overrides);
        if assigned_skills.is_empty() {
            assigned_skills = bot.skills.clone();
        }
    }

    let mut sections: Vec<String> = Vec::new();
    let bot_name = bot.as_ref().map(|b| b.name.clone()).unwrap_or_else(|| "Pi".into());
    sections.push(format!("你是 Pi Launcher 的本地 Bot「{bot_name}」。"));
    if let Some(bot) = &bot {
        if !bot.system_prompt.trim().is_empty() {
            sections.push(bot.system_prompt.clone());
        }
    }
    if let Some(group) = &group {
        let mut roster = Vec::new();
        for member_id in &group.member_ids {
            if let Some(member) = get_bot(pool, member_id).await? {
                roster.push(format!("- {}（{}）：{}", member.name, member.id, member.description));
            }
        }
        sections.push(format!(
            "## 群聊协作\n- 群名: {}\n- 统筹者: {}\n- 成员:\n{}\n- 群公告: {}",
            group.name,
            group.coordinator_bot_id.clone().unwrap_or_else(|| bot_name.clone()),
            if roster.is_empty() { "- （暂无成员）".to_string() } else { roster.join("\n") },
            group.announcement
        ));
    }
    sections.push(format!(
        "## 当前会话\n- 标题: {}\n- 类型: {}\n- 工作目录: {}",
        session.title,
        session.kind,
        workdir.display()
    ));

    if !assigned_skills.is_empty() {
        let mut skill_sections = Vec::new();
        for name_or_id in assigned_skills {
            if let Some(skill) = get_skill(pool, &name_or_id).await? {
                if !skill.enabled {
                    continue;
                }
                let content: String = skill.content.chars().take(6000).collect();
                skill_sections.push(format!(
                    "### {}\n{}\n{}",
                    skill.name, skill.description, content
                ));
            }
        }
        if !skill_sections.is_empty() {
            sections.push(format!(
                "## 已启用的技能（按需使用）\n{}",
                skill_sections.join("\n\n")
            ));
        }
    }

    let scope_owner = if let Some(group) = &group {
        ("group", Some(group.id.clone()))
    } else {
        ("bot", Some(effective_bot_id.clone()))
    };
    let memories = search_memories(pool, "", Some(scope_owner.0), scope_owner.1.as_deref(), 30).await?;
    if !memories.is_empty() {
        let lines: Vec<String> = memories
            .iter()
            .map(|m| {
                let mut line = format!("- [{}] {}", m.category, m.text);
                if !m.why.trim().is_empty() {
                    line.push_str(&format!("（原因：{}）", m.why));
                }
                if !m.how.trim().is_empty() {
                    line.push_str(&format!("（做法：{}）", m.how));
                }
                line
            })
            .collect();
        sections.push(format!("## 长期记忆\n{}", lines.join("\n")));
    }

    let project_lines = match project_memory_section_lines(&workdir) {
        Some(lines) => lines,
        None => {
            let project_owner = workdir.to_string_lossy().to_string();
            list_memories(pool, Some("project"), Some(&project_owner), None, false)
                .await?
                .into_iter()
                .map(|memory| format!("- {}", format_memory_line(&memory)))
                .collect()
        }
    };
    if !project_lines.is_empty() {
        sections.push(format!(
            "## 项目记忆（AGENTS.md / project scope）\n{}",
            project_lines.join("\n")
        ));
    }

    let knowledge = list_knowledge(pool, Some(scope_owner.0), scope_owner.1.as_deref(), None).await?;
    if !knowledge.is_empty() {
        let titles: Vec<String> = knowledge
            .iter()
            .take(20)
            .map(|item| format!("- {} ({})", item.title, item.id))
            .collect();
        sections.push(format!(
            "## 知识库（可用 knowledge_search / knowledge_read 查阅）\n{}",
            titles.join("\n")
        ));
    }

    sections.push(format!(
        "## 输出协议\n\
         你必须只输出一个 JSON 对象作为最终答复，且必须符合 outputSchema：\
         给用户的文字放在 text 字段中，不要用 Markdown 代码围栏。\n\n\
         用户消息：\n{user_text}"
    ));

    Ok(PromptBuild {
        instruction: sections.join("\n\n"),
        bot_id: bot.as_ref().map(|b| b.id.clone()),
        engine: bot.as_ref().and_then(|b| b.engine.clone()),
        model_id: bot.as_ref().and_then(|b| b.model_id.clone()),
        permission_overrides,
        workdir,
    })
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct McpServerRow {
    pub id: String,
    pub name: String,
    pub command: String,
    pub args: Vec<String>,
    pub env: std::collections::HashMap<String, String>,
    pub auto_approve: bool,
    pub enabled: bool,
    pub transport: String,
    pub url: Option<String>,
    pub sandbox: bool,
    pub created_at: String,
    pub updated_at: String,
}

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct McpServerInput {
    #[serde(default)]
    pub name: Option<String>,
    #[serde(default)]
    pub command: Option<String>,
    #[serde(default)]
    pub args: Option<Vec<String>>,
    #[serde(default)]
    pub env: Option<std::collections::HashMap<String, String>>,
    #[serde(default)]
    pub auto_approve: Option<bool>,
    #[serde(default)]
    pub enabled: Option<bool>,
    #[serde(default)]
    pub transport: Option<String>,
    #[serde(default)]
    pub url: Option<String>,
    #[serde(default)]
    pub sandbox: Option<bool>,
}

fn mcp_server_from_row(row: &sqlx::sqlite::SqliteRow) -> Result<McpServerRow, sqlx::Error> {
    let args_text: String = row.try_get("args")?;
    let env_text: String = row.try_get("env")?;
    let auto_approve: i64 = row.try_get("auto_approve")?;
    let enabled: i64 = row.try_get("enabled")?;
    let sandbox: i64 = row.try_get("sandbox").unwrap_or(0);
    Ok(McpServerRow {
        id: row.try_get("id")?,
        name: row.try_get("name")?,
        command: row.try_get("command")?,
        args: serde_json::from_str(&args_text).unwrap_or_default(),
        env: serde_json::from_str(&env_text).unwrap_or_default(),
        auto_approve: auto_approve != 0,
        enabled: enabled != 0,
        transport: row
            .try_get::<String, _>("transport")
            .unwrap_or_else(|_| "stdio".into()),
        url: row.try_get("url").ok().flatten(),
        sandbox: sandbox != 0,
        created_at: row.try_get("created_at")?,
        updated_at: row.try_get("updated_at")?,
    })
}

const MCP_SELECT: &str = "SELECT id, name, command, args, env, auto_approve, enabled, \
    transport, url, sandbox, created_at, updated_at FROM mcp_servers";

pub async fn list_mcp_servers(pool: &SqlitePool) -> Result<Vec<McpServerRow>, sqlx::Error> {
    let query = format!("{MCP_SELECT} ORDER BY name ASC");
    let rows = sqlx::query(&query).fetch_all(pool).await?;
    rows.iter().map(mcp_server_from_row).collect()
}

pub async fn get_mcp_server(pool: &SqlitePool, id: &str) -> Result<Option<McpServerRow>, sqlx::Error> {
    let query = format!("{MCP_SELECT} WHERE id = ?");
    let row = sqlx::query(&query).bind(id).fetch_optional(pool).await?;
    row.as_ref().map(mcp_server_from_row).transpose()
}

pub async fn create_mcp_server(
    pool: &SqlitePool,
    input: &McpServerInput,
) -> Result<McpServerRow, sqlx::Error> {
    let id = new_id("mcp");
    let now = now_iso();
    sqlx::query(
        "INSERT INTO mcp_servers(id, name, command, args, env, auto_approve, enabled, \
         transport, url, sandbox, created_at, updated_at) VALUES(?,?,?,?,?,?,?,?,?,?,?,?)",
    )
    .bind(&id)
    .bind(input.name.clone().unwrap_or_else(|| "MCP Server".into()))
    .bind(input.command.clone().unwrap_or_default())
    .bind(serde_json::to_string(&input.args.clone().unwrap_or_default()).unwrap_or_else(|_| "[]".into()))
    .bind(serde_json::to_string(&input.env.clone().unwrap_or_default()).unwrap_or_else(|_| "{}".into()))
    .bind(if input.auto_approve.unwrap_or(false) { 1_i64 } else { 0 })
    .bind(if input.enabled.unwrap_or(true) { 1_i64 } else { 0 })
    .bind(input.transport.clone().unwrap_or_else(|| "stdio".into()))
    .bind(&input.url)
    .bind(if input.sandbox.unwrap_or(false) { 1_i64 } else { 0 })
    .bind(&now)
    .bind(&now)
    .execute(pool)
    .await?;
    get_mcp_server(pool, &id).await?.ok_or(sqlx::Error::RowNotFound)
}

pub async fn update_mcp_server(
    pool: &SqlitePool,
    id: &str,
    input: &McpServerInput,
) -> Result<Option<McpServerRow>, sqlx::Error> {
    let Some(mut server) = get_mcp_server(pool, id).await? else {
        return Ok(None);
    };
    if let Some(name) = &input.name {
        server.name = name.clone();
    }
    if let Some(command) = &input.command {
        server.command = command.clone();
    }
    if let Some(args) = &input.args {
        server.args = args.clone();
    }
    if let Some(env) = &input.env {
        server.env = env.clone();
    }
    if let Some(auto_approve) = input.auto_approve {
        server.auto_approve = auto_approve;
    }
    if let Some(enabled) = input.enabled {
        server.enabled = enabled;
    }
    if let Some(transport) = &input.transport {
        server.transport = transport.clone();
    }
    if let Some(url) = &input.url {
        server.url = Some(url.clone());
    }
    if let Some(sandbox) = input.sandbox {
        server.sandbox = sandbox;
    }
    let now = now_iso();
    sqlx::query(
        "UPDATE mcp_servers SET name=?, command=?, args=?, env=?, auto_approve=?, enabled=?, \
         transport=?, url=?, sandbox=?, updated_at=? WHERE id=?",
    )
    .bind(&server.name)
    .bind(&server.command)
    .bind(serde_json::to_string(&server.args).unwrap_or_else(|_| "[]".into()))
    .bind(serde_json::to_string(&server.env).unwrap_or_else(|_| "{}".into()))
    .bind(if server.auto_approve { 1_i64 } else { 0 })
    .bind(if server.enabled { 1_i64 } else { 0 })
    .bind(&server.transport)
    .bind(&server.url)
    .bind(if server.sandbox { 1_i64 } else { 0 })
    .bind(&now)
    .bind(id)
    .execute(pool)
    .await?;
    server.updated_at = now;
    Ok(Some(server))
}

pub async fn delete_mcp_server(pool: &SqlitePool, id: &str) -> Result<bool, sqlx::Error> {
    let result = sqlx::query("DELETE FROM mcp_servers WHERE id = ?")
        .bind(id)
        .execute(pool)
        .await?;
    Ok(result.rows_affected() > 0)
}

pub fn skill_import_from_content(content: &str) -> SkillInput {
    let (name, description) = parse_skill_front_matter(content);
    SkillInput {
        name,
        description,
        content: Some(content.to_string()),
        source: Some("import".into()),
        enabled: Some(true),
    }
}

// ─────────────────────────── Channels ───────────────────────────

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ChannelRow {
    pub id: String,
    pub name: String,
    pub kind: String,
    pub session_id: Option<String>,
    pub reply_url: Option<String>,
    pub enabled: bool,
    pub created_at: String,
    pub updated_at: String,
}

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ChannelInput {
    #[serde(default)]
    pub name: Option<String>,
    #[serde(default)]
    pub kind: Option<String>,
    #[serde(default)]
    pub session_id: Option<String>,
    #[serde(default)]
    pub reply_url: Option<String>,
    #[serde(default)]
    pub enabled: Option<bool>,
}

const CHANNEL_SELECT: &str = "SELECT id, name, kind, session_id, reply_url, enabled, \
    created_at, updated_at FROM channels";

fn channel_from_row(row: &sqlx::sqlite::SqliteRow) -> Result<ChannelRow, sqlx::Error> {
    let enabled: i64 = row.try_get("enabled")?;
    Ok(ChannelRow {
        id: row.try_get("id")?,
        name: row.try_get("name")?,
        kind: row.try_get("kind")?,
        session_id: row.try_get("session_id")?,
        reply_url: row.try_get("reply_url")?,
        enabled: enabled != 0,
        created_at: row.try_get("created_at")?,
        updated_at: row.try_get("updated_at")?,
    })
}

pub async fn list_channels(pool: &SqlitePool) -> Result<Vec<ChannelRow>, sqlx::Error> {
    let query = format!("{CHANNEL_SELECT} ORDER BY created_at ASC");
    let rows = sqlx::query(&query).fetch_all(pool).await?;
    rows.iter().map(channel_from_row).collect()
}

pub async fn get_channel(pool: &SqlitePool, id: &str) -> Result<Option<ChannelRow>, sqlx::Error> {
    let query = format!("{CHANNEL_SELECT} WHERE id = ?");
    let row = sqlx::query(&query).bind(id).fetch_optional(pool).await?;
    row.as_ref().map(channel_from_row).transpose()
}

pub async fn get_channel_secret_hash(
    pool: &SqlitePool,
    id: &str,
) -> Result<Option<String>, sqlx::Error> {
    let row = sqlx::query("SELECT secret_hash FROM channels WHERE id = ?")
        .bind(id)
        .fetch_optional(pool)
        .await?;
    row.map(|row| row.try_get("secret_hash")).transpose()
}

pub async fn create_channel(
    pool: &SqlitePool,
    input: &ChannelInput,
    secret_hash: &str,
) -> Result<ChannelRow, sqlx::Error> {
    let id = new_id("ch");
    let now = now_iso();
    sqlx::query(
        "INSERT INTO channels(id, name, kind, session_id, reply_url, secret_hash, enabled, \
         created_at, updated_at) VALUES(?,?,?,?,?,?,?,?,?)",
    )
    .bind(&id)
    .bind(input.name.clone().unwrap_or_else(|| "Webhook".into()))
    .bind(input.kind.clone().unwrap_or_else(|| "webhook".into()))
    .bind(input.session_id.clone().filter(|value| !value.trim().is_empty()))
    .bind(input.reply_url.clone().filter(|value| !value.trim().is_empty()))
    .bind(secret_hash)
    .bind(if input.enabled.unwrap_or(true) { 1_i64 } else { 0 })
    .bind(&now)
    .bind(&now)
    .execute(pool)
    .await?;
    get_channel(pool, &id).await?.ok_or(sqlx::Error::RowNotFound)
}

pub async fn update_channel(
    pool: &SqlitePool,
    id: &str,
    input: &ChannelInput,
) -> Result<Option<ChannelRow>, sqlx::Error> {
    let Some(mut channel) = get_channel(pool, id).await? else {
        return Ok(None);
    };
    if let Some(name) = &input.name {
        channel.name = name.clone();
    }
    if let Some(kind) = &input.kind {
        channel.kind = kind.clone();
    }
    if let Some(session_id) = &input.session_id {
        channel.session_id = if session_id.trim().is_empty() {
            None
        } else {
            Some(session_id.trim().to_string())
        };
    }
    if let Some(reply_url) = &input.reply_url {
        channel.reply_url = if reply_url.trim().is_empty() {
            None
        } else {
            Some(reply_url.trim().to_string())
        };
    }
    if let Some(enabled) = input.enabled {
        channel.enabled = enabled;
    }
    let now = now_iso();
    sqlx::query(
        "UPDATE channels SET name=?, kind=?, session_id=?, reply_url=?, enabled=?, updated_at=? \
         WHERE id=?",
    )
    .bind(&channel.name)
    .bind(&channel.kind)
    .bind(&channel.session_id)
    .bind(&channel.reply_url)
    .bind(if channel.enabled { 1_i64 } else { 0 })
    .bind(&now)
    .bind(id)
    .execute(pool)
    .await?;
    channel.updated_at = now;
    Ok(Some(channel))
}

pub async fn set_channel_session(
    pool: &SqlitePool,
    id: &str,
    session_id: &str,
) -> Result<(), sqlx::Error> {
    sqlx::query("UPDATE channels SET session_id = ?, updated_at = ? WHERE id = ?")
        .bind(session_id)
        .bind(now_iso())
        .bind(id)
        .execute(pool)
        .await?;
    Ok(())
}

pub async fn delete_channel(pool: &SqlitePool, id: &str) -> Result<bool, sqlx::Error> {
    let result = sqlx::query("DELETE FROM channels WHERE id = ?")
        .bind(id)
        .execute(pool)
        .await?;
    Ok(result.rows_affected() > 0)
}

pub async fn channels_for_session(
    pool: &SqlitePool,
    session_id: &str,
) -> Result<Vec<ChannelRow>, sqlx::Error> {
    let query = format!(
        "{CHANNEL_SELECT} WHERE session_id = ? AND enabled = 1 AND reply_url IS NOT NULL \
         AND reply_url <> ''"
    );
    let rows = sqlx::query(&query).bind(session_id).fetch_all(pool).await?;
    rows.iter().map(channel_from_row).collect()
}

pub async fn permission_overrides(
    pool: &SqlitePool,
    bot_id: Option<&str>,
    group_id: Option<&str>,
) -> Result<Value, sqlx::Error> {
    let mut merged = json!({});
    if let Some(group_id) = group_id {
        if let Some(group) = get_group(pool, group_id).await? {
            merged = merge_overrides(&merged, &group.permission_overrides);
        }
    }
    if let Some(bot_id) = bot_id {
        if let Some(bot) = get_bot(pool, bot_id).await? {
            merged = merge_overrides(&merged, &bot.permission_overrides);
        }
    }
    Ok(merged)
}
