use crate::helpers::{iso_now, new_id};
use serde::{Deserialize, Serialize};
use sqlx::sqlite::SqlitePool;
use sqlx::Row;
use std::path::Path;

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
    let now = iso_now();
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
    let now = iso_now();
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

pub const AGENTS_MEMORY_START: &str = "<!-- bot-launcher:memory:start -->";
pub const AGENTS_MEMORY_END: &str = "<!-- bot-launcher:memory:end -->";

pub(super) fn format_memory_line(memory: &MemoryRow) -> String {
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
        block.push_str("\n## 项目记忆\n\n");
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
    let now = iso_now();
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
    let now = iso_now();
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
