use super::common::json_or_default;
use crate::helpers::{iso_now, new_id};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sqlx::sqlite::SqlitePool;
use sqlx::Row;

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
    let now = iso_now();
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
    let engine = input
        .engine
        .as_deref()
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .map(str::to_string);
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
    .bind(&engine)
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
        let trimmed = engine.trim();
        bot.engine = if trimmed.is_empty() {
            None
        } else {
            Some(trimmed.to_string())
        };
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
    let now = iso_now();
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
    let now = iso_now();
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
    let now = iso_now();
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
