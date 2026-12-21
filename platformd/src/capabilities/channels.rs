use crate::helpers::{iso_now, new_id};
use serde::{Deserialize, Serialize};
use sqlx::sqlite::SqlitePool;
use sqlx::Row;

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
    let now = iso_now();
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
    let now = iso_now();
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
        .bind(iso_now())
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
