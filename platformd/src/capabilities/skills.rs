use crate::helpers::{iso_now, new_id};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sqlx::sqlite::SqlitePool;
use sqlx::Row;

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
    let now = iso_now();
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
    let now = iso_now();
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
    let now = iso_now();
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
        .bind(iso_now())
        .bind(id)
        .execute(pool)
        .await?;
    Ok(Some(skill))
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
