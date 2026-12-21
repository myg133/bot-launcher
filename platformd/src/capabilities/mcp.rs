use crate::helpers::{iso_now, new_id};
use serde::{Deserialize, Serialize};
use sqlx::sqlite::SqlitePool;
use sqlx::Row;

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
    let now = iso_now();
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
    let now = iso_now();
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
