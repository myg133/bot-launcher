//! Extended platform capabilities (full PiBot capability suite).
//!
//! This module owns the additional schemas, tools, HTTP routes and schedulers
//! introduced by the phased roadmap. Existing core behavior stays in main.rs.

use crate::tools::{db_err, ToolContext, ToolDef};
use crate::{db_error, new_id, AppError, AppState};
use agent_sidecar_contracts::{Error, TrustLevel};
use axum::extract::{Path, Query, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post, put};
use axum::{Json, Router};
use base64::Engine;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use sqlx::sqlite::SqlitePool;
use sqlx::Row;
use std::collections::{HashMap, HashSet};
use std::path::{Path as FsPath, PathBuf};
use std::sync::{LazyLock, Mutex as StdMutex, OnceLock};
use std::time::Duration;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};

// ─────────────────────────── Providers & usage ───────────────────────────

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct ProviderRow {
    id: String,
    name: String,
    kind: String,
    base_url: Option<String>,
    token_env: Option<String>,
    models: Vec<String>,
    default_model: Option<String>,
    enabled: bool,
    input_price_micros_per_1k: i64,
    output_price_micros_per_1k: i64,
    created_at: String,
    updated_at: String,
}

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
struct ProviderInput {
    #[serde(default)]
    name: Option<String>,
    #[serde(default)]
    kind: Option<String>,
    #[serde(default)]
    base_url: Option<String>,
    #[serde(default)]
    token_env: Option<String>,
    #[serde(default)]
    models: Option<Vec<String>>,
    #[serde(default)]
    default_model: Option<String>,
    #[serde(default)]
    enabled: Option<bool>,
    #[serde(default)]
    input_price_micros_per_1k: Option<i64>,
    #[serde(default)]
    output_price_micros_per_1k: Option<i64>,
}

fn provider_from_row(row: &sqlx::sqlite::SqliteRow) -> Result<ProviderRow, sqlx::Error> {
    let models_text: String = row.try_get("models_json")?;
    let enabled: i64 = row.try_get("enabled")?;
    Ok(ProviderRow {
        id: row.try_get("id")?,
        name: row.try_get("name")?,
        kind: row.try_get("kind")?,
        base_url: row.try_get("base_url")?,
        token_env: row.try_get("token_env")?,
        models: serde_json::from_str(&models_text).unwrap_or_default(),
        default_model: row.try_get("default_model")?,
        enabled: enabled != 0,
        input_price_micros_per_1k: row.try_get("input_price_micros_per_1k")?,
        output_price_micros_per_1k: row.try_get("output_price_micros_per_1k")?,
        created_at: row.try_get("created_at")?,
        updated_at: row.try_get("updated_at")?,
    })
}

async fn get_provider(pool: &SqlitePool, id: &str) -> Result<Option<ProviderRow>, sqlx::Error> {
    let row = sqlx::query("SELECT * FROM providers WHERE id = ?")
        .bind(id)
        .fetch_optional(pool)
        .await?;
    row.as_ref().map(provider_from_row).transpose()
}

async fn list_providers(pool: &SqlitePool) -> Result<Vec<ProviderRow>, sqlx::Error> {
    let rows = sqlx::query("SELECT * FROM providers ORDER BY created_at ASC, rowid ASC")
        .fetch_all(pool)
        .await?;
    rows.iter().map(provider_from_row).collect()
}

async fn create_provider(pool: &SqlitePool, input: &ProviderInput) -> Result<ProviderRow, sqlx::Error> {
    let id = new_id("prov");
    let now = crate::iso_now();
    let models = input.models.clone().unwrap_or_default();
    sqlx::query(
        "INSERT INTO providers(id, name, kind, base_url, token_env, models_json, default_model, \
         enabled, input_price_micros_per_1k, output_price_micros_per_1k, created_at, updated_at) \
         VALUES(?,?,?,?,?,?,?,?,?,?,?,?)",
    )
    .bind(&id)
    .bind(input.name.clone().unwrap_or_else(|| "Provider".into()))
    .bind(input.kind.clone().unwrap_or_else(|| "openai".into()))
    .bind(&input.base_url)
    .bind(&input.token_env)
    .bind(serde_json::to_string(&models).unwrap_or_else(|_| "[]".into()))
    .bind(&input.default_model)
    .bind(if input.enabled.unwrap_or(true) { 1_i64 } else { 0 })
    .bind(input.input_price_micros_per_1k.unwrap_or(0))
    .bind(input.output_price_micros_per_1k.unwrap_or(0))
    .bind(&now)
    .bind(&now)
    .execute(pool)
    .await?;
    get_provider(pool, &id).await?.ok_or(sqlx::Error::RowNotFound)
}

async fn update_provider(
    pool: &SqlitePool,
    id: &str,
    input: &ProviderInput,
) -> Result<Option<ProviderRow>, sqlx::Error> {
    let Some(mut row) = get_provider(pool, id).await? else {
        return Ok(None);
    };
    if let Some(name) = &input.name {
        row.name = name.clone();
    }
    if let Some(kind) = &input.kind {
        row.kind = kind.clone();
    }
    if let Some(base_url) = &input.base_url {
        row.base_url = Some(base_url.clone());
    }
    if let Some(token_env) = &input.token_env {
        row.token_env = Some(token_env.clone());
    }
    if let Some(models) = &input.models {
        row.models = models.clone();
    }
    if let Some(default_model) = &input.default_model {
        row.default_model = Some(default_model.clone());
    }
    if let Some(enabled) = input.enabled {
        row.enabled = enabled;
    }
    if let Some(price) = input.input_price_micros_per_1k {
        row.input_price_micros_per_1k = price;
    }
    if let Some(price) = input.output_price_micros_per_1k {
        row.output_price_micros_per_1k = price;
    }
    let now = crate::iso_now();
    sqlx::query(
        "UPDATE providers SET name=?, kind=?, base_url=?, token_env=?, models_json=?, \
         default_model=?, enabled=?, input_price_micros_per_1k=?, \
         output_price_micros_per_1k=?, updated_at=? WHERE id=?",
    )
    .bind(&row.name)
    .bind(&row.kind)
    .bind(&row.base_url)
    .bind(&row.token_env)
    .bind(serde_json::to_string(&row.models).unwrap_or_else(|_| "[]".into()))
    .bind(&row.default_model)
    .bind(if row.enabled { 1_i64 } else { 0 })
    .bind(row.input_price_micros_per_1k)
    .bind(row.output_price_micros_per_1k)
    .bind(&now)
    .bind(id)
    .execute(pool)
    .await?;
    row.updated_at = now;
    Ok(Some(row))
}

async fn delete_provider(pool: &SqlitePool, id: &str) -> Result<bool, sqlx::Error> {
    let result = sqlx::query("DELETE FROM providers WHERE id = ?")
        .bind(id)
        .execute(pool)
        .await?;
    Ok(result.rows_affected() > 0)
}

pub struct RuntimeResolution {
    pub engine: String,
    pub model_id: Option<String>,
    pub base_url: Option<String>,
    pub model_token: Option<String>,
    pub input_price_micros_per_1k: u64,
    pub output_price_micros_per_1k: u64,
}

pub async fn resolve_runtime(
    pool: &SqlitePool,
    settings: &crate::config::MutableSettings,
    prompt_engine: Option<String>,
    prompt_model: Option<String>,
) -> RuntimeResolution {
    let mut engine = prompt_engine
        .filter(|value| !value.trim().is_empty())
        .unwrap_or_else(|| settings.runtime.engine.clone());
    let mut model_id = prompt_model.or_else(|| settings.runtime.model_id.clone());
    let mut base_url = settings.runtime.base_url.clone();
    let mut token_env = settings.runtime.model_token_env.clone();
    let mut input_price = settings.runtime.input_price_micros_per_1k;
    let mut output_price = settings.runtime.output_price_micros_per_1k;

    if let Some(provider_id) = settings
        .runtime
        .provider_id
        .as_deref()
        .filter(|value| !value.trim().is_empty())
    {
        if let Ok(Some(provider)) = get_provider(pool, provider_id).await {
            if provider.enabled {
                if base_url.is_none() {
                    base_url = provider.base_url.clone();
                }
                if token_env.is_none() {
                    token_env = provider.token_env.clone();
                }
                if model_id.is_none() {
                    model_id = provider.default_model.clone();
                }
                if provider.input_price_micros_per_1k > 0 {
                    input_price = provider.input_price_micros_per_1k as u64;
                }
                if provider.output_price_micros_per_1k > 0 {
                    output_price = provider.output_price_micros_per_1k as u64;
                }
                if engine.trim().is_empty() || engine == "fake" {
                    if !provider.kind.trim().is_empty() {
                        engine = provider.kind.clone();
                    }
                }
            }
        }
    }
    let model_token = token_env
        .as_deref()
        .filter(|name| !name.trim().is_empty())
        .and_then(lookup_secret);
    RuntimeResolution {
        engine,
        model_id,
        base_url,
        model_token,
        input_price_micros_per_1k: input_price,
        output_price_micros_per_1k: output_price,
    }
}

pub async fn session_cost_micros(pool: &SqlitePool, session_id: &str) -> Result<i64, sqlx::Error> {
    sqlx::query_scalar("SELECT COALESCE(SUM(cost_micros), 0) FROM usage_records WHERE session_id = ?")
        .bind(session_id)
        .fetch_one(pool)
        .await
}

pub async fn record_usage(
    pool: &SqlitePool,
    run_id: &str,
    session_id: &str,
    bot_id: Option<&str>,
    engine: &str,
    model_id: Option<&str>,
    usage_json: Option<&str>,
    input_price_micros_per_1k: u64,
    output_price_micros_per_1k: u64,
) -> Result<(), sqlx::Error> {
    let usage: Value = usage_json
        .and_then(|text| serde_json::from_str(text).ok())
        .unwrap_or(Value::Null);
    let input_tokens = usage.get("inputTokens").and_then(Value::as_u64).unwrap_or(0);
    let output_tokens = usage.get("outputTokens").and_then(Value::as_u64).unwrap_or(0);
    let total_tokens = input_tokens + output_tokens;
    let cost_micros = match usage.get("cost").and_then(Value::as_f64) {
        Some(cost) if cost > 0.0 => (cost * 1_000_000.0).round() as i64,
        _ => ((input_tokens * input_price_micros_per_1k + output_tokens * output_price_micros_per_1k + 999) / 1000) as i64,
    };
    let now = crate::iso_now();
    sqlx::query(
        "INSERT INTO usage_records(id, run_id, session_id, bot_id, engine, model_id, \
         input_tokens, output_tokens, total_tokens, cost_micros, created_at) \
         VALUES(?,?,?,?,?,?,?,?,?,?,?) \
         ON CONFLICT(run_id) DO UPDATE SET input_tokens = excluded.input_tokens, \
         output_tokens = excluded.output_tokens, total_tokens = excluded.total_tokens, \
         cost_micros = excluded.cost_micros",
    )
    .bind(new_id("usage"))
    .bind(run_id)
    .bind(session_id)
    .bind(bot_id)
    .bind(engine)
    .bind(model_id)
    .bind(input_tokens as i64)
    .bind(output_tokens as i64)
    .bind(total_tokens as i64)
    .bind(cost_micros)
    .bind(&now)
    .execute(pool)
    .await?;
    Ok(())
}

async fn list_providers_handler(State(state): State<AppState>) -> Result<Json<Value>, AppError> {
    let providers = list_providers(&state.inner.pool)
        .await
        .map_err(|e| db_error("list providers", e))?;
    let settings = state.inner.settings.read().await.clone();
    Ok(Json(json!({
        "providers": providers,
        "selectedProviderId": settings.runtime.provider_id,
        "defaultModel": settings.runtime.model_id,
        "maxCostMicros": settings.runtime.max_cost_micros,
    })))
}

async fn create_provider_handler(
    State(state): State<AppState>,
    Json(input): Json<ProviderInput>,
) -> Result<Response, AppError> {
    if input.name.as_deref().map(str::trim).unwrap_or("").is_empty() {
        return Err(AppError::bad_request("INVALID_PROVIDER", "缺少 provider name"));
    }
    let provider = create_provider(&state.inner.pool, &input)
        .await
        .map_err(|e| db_error("create provider", e))?;
    Ok((StatusCode::CREATED, Json(json!({"provider": provider}))).into_response())
}

async fn get_provider_handler(
    State(state): State<AppState>,
    Path(id): Path<String>,
) -> Result<Json<Value>, AppError> {
    let provider = get_provider(&state.inner.pool, &id)
        .await
        .map_err(|e| db_error("get provider", e))?
        .ok_or_else(|| AppError::not_found("PROVIDER_NOT_FOUND", "provider 不存在"))?;
    Ok(Json(json!({"provider": provider})))
}

async fn update_provider_handler(
    State(state): State<AppState>,
    Path(id): Path<String>,
    Json(input): Json<ProviderInput>,
) -> Result<Json<Value>, AppError> {
    let provider = update_provider(&state.inner.pool, &id, &input)
        .await
        .map_err(|e| db_error("update provider", e))?
        .ok_or_else(|| AppError::not_found("PROVIDER_NOT_FOUND", "provider 不存在"))?;
    Ok(Json(json!({"provider": provider})))
}

async fn delete_provider_handler(
    State(state): State<AppState>,
    Path(id): Path<String>,
) -> Result<Json<Value>, AppError> {
    let deleted = delete_provider(&state.inner.pool, &id)
        .await
        .map_err(|e| db_error("delete provider", e))?;
    if !deleted {
        return Err(AppError::not_found("PROVIDER_NOT_FOUND", "provider 不存在"));
    }
    let _guard = state.inner.settings_write_lock.lock().await;
    let mut settings = state.inner.settings.read().await.clone();
    if settings.runtime.provider_id.as_deref() == Some(id.as_str()) {
        settings.runtime.provider_id = None;
        crate::write_settings_db_and_memory(&state, &settings).await?;
    }
    Ok(Json(json!({"ok": true})))
}

async fn list_models_handler(State(state): State<AppState>) -> Result<Json<Value>, AppError> {
    let providers = list_providers(&state.inner.pool)
        .await
        .map_err(|e| db_error("list models", e))?;
    let models: Vec<Value> = providers
        .iter()
        .map(|provider| {
            json!({
                "providerId": provider.id,
                "providerName": provider.name,
                "kind": provider.kind,
                "models": provider.models,
                "defaultModel": provider.default_model,
                "enabled": provider.enabled,
            })
        })
        .collect();
    let settings = state.inner.settings.read().await.clone();
    Ok(Json(json!({
        "providers": models,
        "defaultModel": settings.runtime.model_id,
        "defaultProviderId": settings.runtime.provider_id,
    })))
}

fn agent_provider_presets() -> Vec<Value> {
    let presets: [(&str, &str, &str, &str, &[&str], &[(&str, &str)], &str); 10] = [
        (
            "codex",
            "Codex",
            "OpenAI",
            "codex-acp",
            &[],
            &[],
            "安装 @agentclientprotocol/codex-acp 后通过 ACP 接入 Codex",
        ),
        (
            "claude",
            "Claude Agent",
            "Anthropic",
            "claude-agent-acp",
            &[],
            &[],
            "安装 @agentclientprotocol/claude-agent-acp 后通过 ACP 接入 Claude",
        ),
        (
            "cursor",
            "Cursor",
            "Cursor",
            "cursor-agent",
            &["--sandbox", "disabled", "--disable-auto-update", "acp"],
            &[],
            "使用 cursor-agent ACP 模式",
        ),
        (
            "opencode",
            "OpenCode",
            "Anomaly",
            "opencode",
            &["acp"],
            &[],
            "使用 opencode acp 模式",
        ),
        (
            "gemini",
            "Gemini CLI",
            "Google",
            "gemini",
            &["--experimental-acp"],
            &[],
            "使用 Gemini CLI 实验性 ACP 模式",
        ),
        (
            "qwen",
            "Qwen Code",
            "Alibaba",
            "qwen",
            &["--acp"],
            &[],
            "使用 Qwen Code ACP 模式",
        ),
        (
            "goose",
            "Goose",
            "Block",
            "goose",
            &["acp"],
            &[("GOOSE_MODE", "approve")],
            "Goose ACP 模式（默认审批）",
        ),
        (
            "crush",
            "Crush",
            "Charm",
            "crush-acp",
            &[],
            &[],
            "通过 crush-acp 接入",
        ),
        (
            "amp",
            "Amp",
            "Sourcegraph",
            "amp-acp",
            &[],
            &[],
            "通过 amp-acp 接入",
        ),
        (
            "droid",
            "Factory Droid",
            "Factory",
            "droid",
            &["exec", "--output-format", "acp-daemon"],
            &[],
            "使用 droid ACP daemon",
        ),
    ];
    presets
        .into_iter()
        .map(|(id, name, vendor, command, args, env, note)| {
            let found = crate::platform::find_executable(command);
            json!({
                "id": id,
                "name": name,
                "vendor": vendor,
                "command": command,
                "args": args,
                "env": env.iter().cloned().collect::<HashMap<_, _>>(),
                "note": note,
                "installed": found.is_some(),
                "path": found.map(|path| path.to_string_lossy().to_string()),
            })
        })
        .collect()
}

async fn agent_providers_overview_handler(
    State(state): State<AppState>,
) -> Result<Json<Value>, AppError> {
    let providers = list_providers(&state.inner.pool)
        .await
        .map_err(|e| db_error("list providers", e))?;
    let settings = state.inner.settings.read().await.clone();
    let agent_rows = sqlx::query("SELECT * FROM external_agents ORDER BY name ASC")
        .fetch_all(&state.inner.pool)
        .await
        .map_err(|e| db_error("list external agents", e))?;
    let external_agents: Vec<Value> = agent_rows.iter().map(agent_from_row).collect();
    Ok(Json(json!({
        "providers": providers,
        "selectedProviderId": settings.runtime.provider_id,
        "defaultModel": settings.runtime.model_id,
        "maxCostMicros": settings.runtime.max_cost_micros,
        "secrets": masked_vault_info(),
        "externalAgents": external_agents,
        "agentPresets": agent_provider_presets(),
    })))
}

async fn list_secrets_handler() -> Json<Value> {
    Json(masked_vault_info())
}

async fn put_secret_handler(
    Path(name): Path<String>,
    Json(body): Json<Value>,
) -> Result<Json<Value>, AppError> {
    let value = body
        .get("value")
        .and_then(Value::as_str)
        .ok_or_else(|| AppError::bad_request("INVALID_SECRET", "缺少 value"))?;
    secret_set(&name, value).map_err(|message| AppError::bad_request("INVALID_SECRET", message))?;
    Ok(Json(json!({"ok": true, "name": name, "masked": "********"})))
}

async fn delete_secret_handler(Path(name): Path<String>) -> Json<Value> {
    let deleted = secret_delete(&name);
    Json(json!({"ok": true, "deleted": deleted}))
}

async fn list_usage_handler(
    State(state): State<AppState>,
    Query(params): Query<HashMap<String, String>>,
) -> Result<Json<Value>, AppError> {
    let session_id = params.get("sessionId").cloned().unwrap_or_default();
    let bot_id = params.get("botId").cloned().unwrap_or_default();
    let rows = sqlx::query(
        "SELECT * FROM usage_records WHERE (? = '' OR session_id = ?) AND (? = '' OR bot_id = ?) \
         ORDER BY created_at DESC, rowid DESC LIMIT 500",
    )
    .bind(&session_id)
    .bind(&session_id)
    .bind(&bot_id)
    .bind(&bot_id)
    .fetch_all(&state.inner.pool)
    .await
    .map_err(|e| db_error("list usage", e))?;
    let mut records = Vec::with_capacity(rows.len());
    let mut total_input = 0i64;
    let mut total_output = 0i64;
    let mut total_cost = 0i64;
    for row in rows {
        let input_tokens: i64 = row.try_get("input_tokens").unwrap_or(0);
        let output_tokens: i64 = row.try_get("output_tokens").unwrap_or(0);
        let cost_micros: i64 = row.try_get("cost_micros").unwrap_or(0);
        total_input += input_tokens;
        total_output += output_tokens;
        total_cost += cost_micros;
        records.push(json!({
            "id": row.try_get::<String, _>("id").unwrap_or_default(),
            "runId": row.try_get::<String, _>("run_id").unwrap_or_default(),
            "sessionId": row.try_get::<String, _>("session_id").unwrap_or_default(),
            "botId": row.try_get::<Option<String>, _>("bot_id").ok().flatten(),
            "engine": row.try_get::<Option<String>, _>("engine").ok().flatten(),
            "modelId": row.try_get::<Option<String>, _>("model_id").ok().flatten(),
            "inputTokens": input_tokens,
            "outputTokens": output_tokens,
            "totalTokens": row.try_get::<i64, _>("total_tokens").unwrap_or(0),
            "costMicros": cost_micros,
            "createdAt": row.try_get::<String, _>("created_at").unwrap_or_default(),
        }));
    }
    Ok(Json(json!({
        "records": records,
        "summary": {
            "inputTokens": total_input,
            "outputTokens": total_output,
            "totalTokens": total_input + total_output,
            "costMicros": total_cost,
            "count": records.len(),
        }
    })))
}

// ─────────────────────────── Attachments ───────────────────────────

fn sha256_hex(bytes: &[u8]) -> String {
    let mut hasher = Sha256::new();
    hasher.update(bytes);
    format!("{:x}", hasher.finalize())
}

fn attachment_kind(name: &str, mime: &str) -> &'static str {
    let ext = name.rsplit('.').next().unwrap_or("").to_ascii_lowercase();
    if mime.starts_with("image/") || matches!(ext.as_str(), "png" | "jpg" | "jpeg" | "gif" | "webp" | "bmp") {
        return "image";
    }
    if matches!(ext.as_str(), "pdf") || mime == "application/pdf" {
        return "pdf";
    }
    if matches!(ext.as_str(), "docx" | "xlsx" | "pptx") {
        return "office";
    }
    if mime.starts_with("text/")
        || mime.contains("json")
        || matches!(
            ext.as_str(),
            "txt" | "md" | "csv" | "tsv" | "json" | "yaml" | "yml" | "toml" | "log" | "rs"
                | "py" | "js" | "ts" | "html" | "xml" | "css" | "sh"
        )
    {
        return "text";
    }
    "binary"
}

fn image_dimensions(bytes: &[u8]) -> Value {
    if bytes.len() >= 24 && &bytes[..8] == b"\x89PNG\r\n\x1a\n" {
        let width = u32::from_be_bytes([bytes[16], bytes[17], bytes[18], bytes[19]]);
        let height = u32::from_be_bytes([bytes[20], bytes[21], bytes[22], bytes[23]]);
        return json!({"width": width, "height": height, "format": "png"});
    }
    if bytes.len() >= 10 && (&bytes[..6] == b"GIF87a" || &bytes[..6] == b"GIF89a") {
        let width = u16::from_le_bytes([bytes[6], bytes[7]]);
        let height = u16::from_le_bytes([bytes[8], bytes[9]]);
        return json!({"width": width, "height": height, "format": "gif"});
    }
    if bytes.len() >= 4 && bytes[..2] == [0xff, 0xd8] {
        let mut index = 2usize;
        while index + 9 < bytes.len() {
            if bytes[index] != 0xff {
                index += 1;
                continue;
            }
            let marker = bytes[index + 1];
            if matches!(marker, 0xc0 | 0xc1 | 0xc2 | 0xc3) {
                let height = u16::from_be_bytes([bytes[index + 5], bytes[index + 6]]) as u32;
                let width = u16::from_be_bytes([bytes[index + 7], bytes[index + 8]]) as u32;
                return json!({"width": width, "height": height, "format": "jpeg"});
            }
            let len = u16::from_be_bytes([bytes[index + 2], bytes[index + 3]]) as usize;
            if len < 2 {
                break;
            }
            index += 2 + len;
        }
        return json!({"format": "jpeg"});
    }
    json!({})
}

async fn extract_attachment_text(
    path: &FsPath,
    kind: &str,
) -> Result<(String, Value), String> {
    match kind {
        "text" => {
            let bytes = tokio::fs::read(path)
                .await
                .map_err(|e| format!("读取附件失败: {e}"))?;
            let text = String::from_utf8_lossy(&bytes);
            let truncated: String = text.chars().take(200_000).collect();
            Ok((truncated, json!({"characters": text.chars().count()})))
        }
        "image" => {
            let bytes = tokio::fs::read(path)
                .await
                .map_err(|e| format!("读取图片失败: {e}"))?;
            Ok((String::new(), image_dimensions(&bytes)))
        }
        "pdf" | "office" => {
            match crate::office::read(path, None, Some("content"), None, Some(120)).await {
                Ok(value) => {
                    let text = value
                        .get("content")
                        .and_then(|content| content.get("text"))
                        .and_then(Value::as_str)
                        .unwrap_or("")
                        .chars()
                        .take(200_000)
                        .collect::<String>();
                    let mut meta = json!({});
                    if let Some(obj) = meta.as_object_mut() {
                        obj.insert("format".into(), value.get("format").cloned().unwrap_or(Value::Null));
                        obj.insert("revision".into(), value.get("revision").cloned().unwrap_or(Value::Null));
                    }
                    Ok((text, meta))
                }
                Err(error) => Ok((
                    String::new(),
                    json!({"extractError": error.message}),
                )),
            }
        }
        _ => Ok((String::new(), json!({"binary": true}))),
    }
}

fn attachment_from_row(row: &sqlx::sqlite::SqliteRow) -> Value {
    let metadata: Value = row
        .try_get::<String, _>("metadata_json")
        .ok()
        .and_then(|text| serde_json::from_str(&text).ok())
        .unwrap_or_else(|| json!({}));
    json!({
        "id": row.try_get::<String, _>("id").unwrap_or_default(),
        "sessionId": row.try_get::<String, _>("session_id").unwrap_or_default(),
        "name": row.try_get::<String, _>("name").unwrap_or_default(),
        "mime": row.try_get::<String, _>("mime").unwrap_or_default(),
        "size": row.try_get::<i64, _>("size").unwrap_or(0),
        "sha256": row.try_get::<String, _>("sha256").unwrap_or_default(),
        "path": row.try_get::<String, _>("path").unwrap_or_default(),
        "kind": row.try_get::<String, _>("kind").unwrap_or_default(),
        "hasText": !row.try_get::<String, _>("extracted_text").unwrap_or_default().is_empty(),
        "metadata": metadata,
        "createdAt": row.try_get::<String, _>("created_at").unwrap_or_default(),
    })
}

pub async fn store_attachment(
    pool: &SqlitePool,
    data_dir: &FsPath,
    session_id: &str,
    name: &str,
    mime: Option<&str>,
    bytes: &[u8],
) -> Result<Value, AppError> {
    if bytes.len() > 20 * 1024 * 1024 {
        return Err(AppError::bad_request("ATTACHMENT_TOO_LARGE", "附件不能超过 20MB"));
    }
    let safe_name = name
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-') { c } else { '_' })
        .collect::<String>();
    let safe_name = if safe_name.is_empty() { "attachment.bin".to_string() } else { safe_name };
    let id = new_id("att");
    let dir = data_dir.join("attachments");
    tokio::fs::create_dir_all(&dir)
        .await
        .map_err(|e| db_error("prepare attachments dir", sqlx::Error::Io(e)))?;
    let path = dir.join(format!("{id}_{safe_name}"));
    tokio::fs::write(&path, bytes)
        .await
        .map_err(|e| db_error("write attachment", sqlx::Error::Io(e)))?;
    let mime = mime.filter(|m| !m.trim().is_empty()).unwrap_or_else(|| {
        let ext = safe_name.rsplit('.').next().unwrap_or("").to_ascii_lowercase();
        match ext.as_str() {
            "png" => "image/png",
            "jpg" | "jpeg" => "image/jpeg",
            "gif" => "image/gif",
            "pdf" => "application/pdf",
            "json" => "application/json",
            "md" => "text/markdown",
            "csv" => "text/csv",
            "txt" => "text/plain",
            "docx" => "application/vnd.openxmlformats-officedocument.wordprocessingml.document",
            "xlsx" => "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet",
            "pptx" => "application/vnd.openxmlformats-officedocument.presentationml.presentation",
            _ => "application/octet-stream",
        }
    });
    let kind = attachment_kind(&safe_name, mime);
    let (text, metadata) = extract_attachment_text(&path, kind).await.unwrap_or_else(|e| (String::new(), json!({"error": e})));
    let digest = sha256_hex(bytes);
    let now = crate::iso_now();
    sqlx::query(
        "INSERT INTO attachments(id, session_id, name, mime, size, sha256, path, kind, \
         extracted_text, metadata_json, created_at) VALUES(?,?,?,?,?,?,?,?,?,?,?)",
    )
    .bind(&id)
    .bind(session_id)
    .bind(name)
    .bind(mime)
    .bind(bytes.len() as i64)
    .bind(&digest)
    .bind(path.to_string_lossy().to_string())
    .bind(kind)
    .bind(&text)
    .bind(serde_json::to_string(&metadata).unwrap_or_else(|_| "{}".into()))
    .bind(&now)
    .execute(pool)
    .await
    .map_err(|e| db_error("insert attachment", e))?;
    let row = sqlx::query("SELECT * FROM attachments WHERE id = ?")
        .bind(&id)
        .fetch_one(pool)
        .await
        .map_err(|e| db_error("fetch attachment", e))?;
    Ok(attachment_from_row(&row))
}

async fn upload_attachment_handler(
    State(state): State<AppState>,
    Path(session_id): Path<String>,
    Json(body): Json<Value>,
) -> Result<Response, AppError> {
    let exists = sqlx::query_scalar::<_, i64>("SELECT COUNT(*) FROM sessions WHERE id = ?")
        .bind(&session_id)
        .fetch_one(&state.inner.pool)
        .await
        .map_err(|e| db_error("check attachment session", e))?;
    if exists == 0 {
        return Err(AppError::not_found("SESSION_NOT_FOUND", "会话不存在"));
    }
    let name = body
        .get("name")
        .and_then(Value::as_str)
        .filter(|s| !s.trim().is_empty())
        .ok_or_else(|| AppError::bad_request("INVALID_ATTACHMENT", "缺少 name"))?;
    let encoded = body
        .get("contentBase64")
        .or_else(|| body.get("content_base64"))
        .and_then(Value::as_str)
        .ok_or_else(|| AppError::bad_request("INVALID_ATTACHMENT", "缺少 contentBase64"))?;
    let bytes = base64::engine::general_purpose::STANDARD
        .decode(encoded)
        .map_err(|_| AppError::bad_request("INVALID_ATTACHMENT", "contentBase64 不是合法 base64"))?;
    let mime = body.get("mime").and_then(Value::as_str);
    let attachment = store_attachment(
        &state.inner.pool,
        &state.inner.cfg.data_dir,
        &session_id,
        name,
        mime,
        &bytes,
    )
    .await?;
    Ok((StatusCode::CREATED, Json(json!({"attachment": attachment}))).into_response())
}

async fn list_attachments_handler(
    State(state): State<AppState>,
    Path(session_id): Path<String>,
) -> Result<Json<Value>, AppError> {
    let rows = sqlx::query("SELECT * FROM attachments WHERE session_id = ? ORDER BY created_at DESC")
        .bind(&session_id)
        .fetch_all(&state.inner.pool)
        .await
        .map_err(|e| db_error("list attachments", e))?;
    let attachments: Vec<Value> = rows.iter().map(attachment_from_row).collect();
    Ok(Json(json!({"attachments": attachments})))
}

async fn get_attachment_handler(
    State(state): State<AppState>,
    Path(id): Path<String>,
) -> Result<Json<Value>, AppError> {
    let row = sqlx::query("SELECT * FROM attachments WHERE id = ?")
        .bind(&id)
        .fetch_optional(&state.inner.pool)
        .await
        .map_err(|e| db_error("get attachment", e))?
        .ok_or_else(|| AppError::not_found("ATTACHMENT_NOT_FOUND", "附件不存在"))?;
    let mut view = attachment_from_row(&row);
    let text: String = row.try_get("extracted_text").unwrap_or_default();
    if let Some(obj) = view.as_object_mut() {
        obj.insert("extractedText".into(), json!(text));
    }
    Ok(Json(json!({"attachment": view})))
}

async fn delete_attachment_handler(
    State(state): State<AppState>,
    Path(id): Path<String>,
) -> Result<Json<Value>, AppError> {
    let row = sqlx::query("SELECT path FROM attachments WHERE id = ?")
        .bind(&id)
        .fetch_optional(&state.inner.pool)
        .await
        .map_err(|e| db_error("find attachment", e))?
        .ok_or_else(|| AppError::not_found("ATTACHMENT_NOT_FOUND", "附件不存在"))?;
    let path: String = row.try_get("path").unwrap_or_default();
    sqlx::query("DELETE FROM attachments WHERE id = ?")
        .bind(&id)
        .execute(&state.inner.pool)
        .await
        .map_err(|e| db_error("delete attachment", e))?;
    let _ = tokio::fs::remove_file(path).await;
    Ok(Json(json!({"ok": true})))
}

// ─────────────────────────── Memory enhancements ───────────────────────────

async fn memory_rows(
    pool: &SqlitePool,
    scope: Option<&str>,
    owner_id: Option<&str>,
) -> Result<Vec<crate::capabilities::MemoryRow>, sqlx::Error> {
    let scope = scope.unwrap_or("");
    let owner = owner_id.unwrap_or("");
    let rows = sqlx::query(
        "SELECT * FROM memories WHERE archived = 0 \
         AND (? = '' OR scope = ?) AND (? = '' OR owner_id = ?) \
         ORDER BY created_at DESC LIMIT 1000",
    )
    .bind(scope)
    .bind(scope)
    .bind(owner)
    .bind(owner)
    .fetch_all(pool)
    .await?;
    Ok(rows
        .iter()
        .filter_map(|row| {
            let archived: i64 = row.try_get("archived").ok()?;
            Some(crate::capabilities::MemoryRow {
                id: row.try_get("id").ok()?,
                scope: row.try_get("scope").ok()?,
                owner_id: row.try_get("owner_id").ok().flatten(),
                category: row.try_get("category").ok()?,
                text: row.try_get("text").ok()?,
                why: row.try_get("why").ok()?,
                how: row.try_get("how").ok()?,
                source: row.try_get("source").ok().flatten(),
                archived: archived != 0,
                created_at: row.try_get("created_at").ok()?,
                updated_at: row.try_get("updated_at").ok()?,
            })
        })
        .collect())
}

fn token_overlap(a: &str, b: &str) -> f32 {
    let tokens = |text: &str| -> std::collections::HashSet<String> {
        text.to_lowercase()
            .split(|c: char| !c.is_alphanumeric() && !('\u{4e00}'..='\u{9fff}').contains(&c))
            .filter(|t| !t.is_empty())
            .map(str::to_string)
            .collect()
    };
    let left = tokens(a);
    let right = tokens(b);
    if left.is_empty() || right.is_empty() {
        return 0.0;
    }
    let common = left.intersection(&right).count();
    common as f32 / left.union(&right).count() as f32
}

pub async fn semantic_memory_search(
    pool: &SqlitePool,
    query: &str,
    scope: Option<&str>,
    owner_id: Option<&str>,
    limit: usize,
) -> Result<Vec<(crate::capabilities::MemoryRow, f32)>, sqlx::Error> {
    let rows = memory_rows(pool, scope, owner_id).await?;
    let query_vec = local_embedding(query);
    let query_lower = query.to_lowercase();
    let mut scored: Vec<(crate::capabilities::MemoryRow, f32)> = rows
        .into_iter()
        .map(|row| {
            let text = format!("{} {} {}", row.text, row.why, row.how);
            let cosine = cosine_similarity(&query_vec, &local_embedding(&text));
            let overlap = token_overlap(query, &text);
            let keyword_bonus = if !query_lower.trim().is_empty()
                && text.to_lowercase().contains(&query_lower)
            {
                0.3
            } else {
                0.0
            };
            (row, cosine + overlap * 0.5 + keyword_bonus)
        })
        .collect();
    scored.sort_by(|a, b| b.1.partial_cmp(&a.1).unwrap_or(std::cmp::Ordering::Equal));
    scored.truncate(limit.clamp(1, 100));
    Ok(scored)
}

async fn memory_conflicts(
    pool: &SqlitePool,
    scope: &str,
    owner_id: Option<&str>,
    category: &str,
    text: &str,
) -> Result<Vec<Value>, sqlx::Error> {
    let rows = memory_rows(pool, Some(scope), owner_id).await?;
    let mut conflicts = Vec::new();
    for row in rows {
        if row.category != category || row.text.trim() == text.trim() {
            continue;
        }
        let similarity = cosine_similarity(&local_embedding(&row.text), &local_embedding(text));
        let overlap = token_overlap(&row.text, text);
        if similarity >= 0.72 || overlap >= 0.6 {
            conflicts.push(json!({
                "id": row.id,
                "text": row.text,
                "category": row.category,
                "similarity": (similarity * 1000.0).round() / 1000.0,
                "tokenOverlap": (overlap * 1000.0).round() / 1000.0,
            }));
        }
    }
    Ok(conflicts)
}

pub async fn link_memories(
    pool: &SqlitePool,
    from_id: &str,
    to_id: &str,
    relation: &str,
) -> Result<Value, String> {
    let exists: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM memories WHERE id IN (?, ?) AND archived = 0",
    )
    .bind(from_id)
    .bind(to_id)
    .fetch_one(pool)
    .await
    .map_err(|e| e.to_string())?;
    if exists < 2 {
        return Err("关联的记忆不存在".into());
    }
    let id = new_id("mrel");
    sqlx::query(
        "INSERT OR IGNORE INTO memory_relations(id, from_id, to_id, relation, created_at) \
         VALUES(?,?,?,?,?)",
    )
    .bind(&id)
    .bind(from_id)
    .bind(to_id)
    .bind(relation)
    .bind(crate::iso_now())
    .execute(pool)
    .await
    .map_err(|e| e.to_string())?;
    Ok(json!({"ok": true, "id": id, "fromId": from_id, "toId": to_id, "relation": relation}))
}

async fn list_memory_relations(pool: &SqlitePool, memory_id: Option<&str>) -> Result<Vec<Value>, sqlx::Error> {
    let id = memory_id.unwrap_or("");
    let rows = sqlx::query(
        "SELECT * FROM memory_relations WHERE (? = '' OR from_id = ? OR to_id = ?) \
         ORDER BY created_at DESC LIMIT 500",
    )
    .bind(id)
    .bind(id)
    .bind(id)
    .fetch_all(pool)
    .await?;
    Ok(rows
        .iter()
        .map(|row| {
            json!({
                "id": row.try_get::<String, _>("id").unwrap_or_default(),
                "fromId": row.try_get::<String, _>("from_id").unwrap_or_default(),
                "toId": row.try_get::<String, _>("to_id").unwrap_or_default(),
                "relation": row.try_get::<String, _>("relation").unwrap_or_default(),
                "createdAt": row.try_get::<String, _>("created_at").unwrap_or_default(),
            })
        })
        .collect())
}

async fn extract_memory_candidates(text: &str) -> Vec<Value> {
    if let Ok(command) = std::env::var("PIBOT_MEMORY_EXTRACT_COMMAND") {
        if !command.trim().is_empty() {
            if let Ok(launch) = crate::platform::default_shell_launch(&command) {
                if let Ok(mut child) = tokio::process::Command::new(&launch.program)
                    .args(&launch.args)
                    .stdin(std::process::Stdio::piped())
                    .stdout(std::process::Stdio::piped())
                    .stderr(std::process::Stdio::null())
                    .spawn()
                {
                    if let Some(mut stdin) = child.stdin.take() {
                        use tokio::io::AsyncWriteExt;
                        let _ = stdin.write_all(text.as_bytes()).await;
                    }
                    if let Ok(Ok(output)) =
                        tokio::time::timeout(Duration::from_secs(10), child.wait_with_output()).await
                    {
                        if output.status.success() {
                            if let Ok(parsed) = serde_json::from_slice::<Value>(&output.stdout) {
                                let items = parsed.as_array().cloned().or_else(|| {
                                    parsed.get("memories").and_then(Value::as_array).cloned()
                                });
                                if let Some(items) = items {
                                    return items;
                                }
                            }
                        }
                    }
                }
            }
        }
    }
    crate::memory_ext::extract_candidates(text)
        .into_iter()
        .map(|candidate| {
            let lower = candidate.to_lowercase();
            let category = if lower.contains("偏好") || lower.contains("喜欢") || lower.contains("prefer") {
                "about_you"
            } else if lower.contains("做法") || lower.contains("步骤") || lower.contains("how") {
                "how_to"
            } else {
                "work"
            };
            json!({"text": candidate, "category": category, "source": "local"})
        })
        .collect()
}

async fn search_memories_handler(
    State(state): State<AppState>,
    Query(params): Query<HashMap<String, String>>,
) -> Result<Json<Value>, AppError> {
    let query = params.get("q").cloned().unwrap_or_default();
    let scope = params.get("scope").map(String::as_str);
    let owner = params.get("ownerId").map(String::as_str);
    let limit = params
        .get("limit")
        .and_then(|v| v.parse::<usize>().ok())
        .unwrap_or(20);
    let mode = params.get("mode").map(String::as_str).unwrap_or("semantic");
    let results = if mode == "keyword" {
        crate::capabilities::search_memories(&state.inner.pool, &query, scope, owner, limit as i64)
            .await
            .map_err(|e| db_error("search memories", e))?
            .into_iter()
            .map(|memory| json!({"memory": memory, "score": Value::Null}))
            .collect::<Vec<_>>()
    } else {
        semantic_memory_search(&state.inner.pool, &query, scope, owner, limit)
            .await
            .map_err(|e| db_error("semantic memory search", e))?
            .into_iter()
            .map(|(memory, score)| json!({"memory": memory, "score": score}))
            .collect()
    };
    Ok(Json(json!({"mode": mode, "query": query, "results": results})))
}

async fn memory_graph_handler(State(state): State<AppState>) -> Result<Json<Value>, AppError> {
    let rows = sqlx::query("SELECT * FROM memories WHERE archived = 0 LIMIT 1000")
        .fetch_all(&state.inner.pool)
        .await
        .map_err(|e| db_error("memory graph nodes", e))?;
    let nodes: Vec<Value> = rows
        .iter()
        .map(|row| {
            json!({
                "id": row.try_get::<String, _>("id").unwrap_or_default(),
                "scope": row.try_get::<String, _>("scope").unwrap_or_default(),
                "ownerId": row.try_get::<Option<String>, _>("owner_id").ok().flatten(),
                "category": row.try_get::<String, _>("category").unwrap_or_default(),
                "text": row.try_get::<String, _>("text").unwrap_or_default(),
            })
        })
        .collect();
    let edges = list_memory_relations(&state.inner.pool, None)
        .await
        .map_err(|e| db_error("memory graph edges", e))?;
    Ok(Json(json!({"nodes": nodes, "edges": edges})))
}

async fn link_memory_handler(
    State(state): State<AppState>,
    Path(id): Path<String>,
    Json(body): Json<Value>,
) -> Result<Json<Value>, AppError> {
    let to_id = body
        .get("toId")
        .and_then(Value::as_str)
        .ok_or_else(|| AppError::bad_request("INVALID_MEMORY_LINK", "缺少 toId"))?;
    let relation = body.get("relation").and_then(Value::as_str).unwrap_or("related");
    let linked = link_memories(&state.inner.pool, &id, to_id, relation)
        .await
        .map_err(|message| AppError::bad_request("INVALID_MEMORY_LINK", message))?;
    Ok(Json(linked))
}

async fn list_memory_links_handler(
    State(state): State<AppState>,
    Path(id): Path<String>,
) -> Result<Json<Value>, AppError> {
    let links = list_memory_relations(&state.inner.pool, Some(&id))
        .await
        .map_err(|e| db_error("list memory relations", e))?;
    Ok(Json(json!({"relations": links})))
}

async fn merge_memory_handler(
    State(state): State<AppState>,
    Path(id): Path<String>,
    Json(body): Json<Value>,
) -> Result<Json<Value>, AppError> {
    let other_id = body
        .get("otherId")
        .and_then(Value::as_str)
        .ok_or_else(|| AppError::bad_request("INVALID_MEMORY_MERGE", "缺少 otherId"))?;
    if id == other_id {
        return Err(AppError::bad_request("INVALID_MEMORY_MERGE", "不能合并自身"));
    }
    let keep = crate::capabilities::get_memory(&state.inner.pool, &id)
        .await
        .map_err(|e| db_error("get memory", e))?
        .ok_or_else(|| AppError::not_found("MEMORY_NOT_FOUND", "记忆不存在"))?;
    let other = crate::capabilities::get_memory(&state.inner.pool, other_id)
        .await
        .map_err(|e| db_error("get other memory", e))?
        .ok_or_else(|| AppError::not_found("MEMORY_NOT_FOUND", "待合并记忆不存在"))?;
    let now = crate::iso_now();
    let merged_why = if other.why.trim().is_empty() || keep.why.contains(&other.why) {
        keep.why.clone()
    } else if keep.why.trim().is_empty() {
        other.why.clone()
    } else {
        format!("{}；{}", keep.why.trim(), other.why.trim())
    };
    let merged_how = if other.how.trim().is_empty() || keep.how.contains(&other.how) {
        keep.how.clone()
    } else if keep.how.trim().is_empty() {
        other.how.clone()
    } else {
        format!("{}；{}", keep.how.trim(), other.how.trim())
    };
    sqlx::query("UPDATE memories SET why = ?, how = ?, updated_at = ? WHERE id = ?")
        .bind(&merged_why)
        .bind(&merged_how)
        .bind(&now)
        .bind(&id)
        .execute(&state.inner.pool)
        .await
        .map_err(|e| db_error("merge memory", e))?;
    sqlx::query("UPDATE memories SET archived = 1, updated_at = ? WHERE id = ?")
        .bind(&now)
        .bind(other_id)
        .execute(&state.inner.pool)
        .await
        .map_err(|e| db_error("archive merged memory", e))?;
    sqlx::query("UPDATE memory_relations SET to_id = ? WHERE to_id = ?")
        .bind(&id)
        .bind(other_id)
        .execute(&state.inner.pool)
        .await
        .map_err(|e| db_error("merge memory relations", e))?;
    if let Some(workdir) = keep.owner_id.as_deref().filter(|_| keep.scope == "project") {
        let _ = crate::capabilities::sync_project_memory_file(&state.inner.pool, workdir).await;
    }
    Ok(Json(json!({
        "ok": true,
        "keptId": id,
        "archivedId": other_id,
        "why": merged_why,
        "how": merged_how
    })))
}

async fn extract_memory_handler(
    State(state): State<AppState>,
    Json(body): Json<Value>,
) -> Result<Json<Value>, AppError> {
    let text = body
        .get("text")
        .and_then(Value::as_str)
        .filter(|v| !v.trim().is_empty())
        .ok_or_else(|| AppError::bad_request("INVALID_MEMORY_EXTRACT", "缺少 text"))?;
    let candidates = extract_memory_candidates(text).await;
    let persist = body.get("persist").and_then(Value::as_bool).unwrap_or(false);
    let mut stored = Vec::new();
    if persist {
        let scope = body.get("scope").and_then(Value::as_str).unwrap_or("bot");
        let owner_id = body
            .get("ownerId")
            .and_then(Value::as_str)
            .or_else(|| body.get("botId").and_then(Value::as_str));
        for candidate in &candidates {
            let memory_text = candidate
                .get("text")
                .and_then(Value::as_str)
                .unwrap_or("")
                .trim();
            if memory_text.is_empty() {
                continue;
            }
            let category = candidate
                .get("category")
                .and_then(Value::as_str)
                .unwrap_or("work");
            let conflicts = memory_conflicts(
                &state.inner.pool,
                scope,
                owner_id,
                category,
                memory_text,
            )
            .await
            .map_err(|e| db_error("memory conflicts", e))?;
            if !conflicts.is_empty() {
                stored.push(json!({"candidate": candidate, "conflicts": conflicts, "stored": false}));
                continue;
            }
            let input = crate::capabilities::MemoryInput {
                scope: Some(scope.to_string()),
                owner_id: owner_id.map(str::to_string),
                category: Some(category.to_string()),
                text: Some(memory_text.to_string()),
                why: candidate.get("why").and_then(Value::as_str).map(str::to_string),
                how: candidate.get("how").and_then(Value::as_str).map(str::to_string),
                source: Some("memory_extract".into()),
                archived: None,
            };
            if let Ok(memory) = crate::capabilities::add_memory(&state.inner.pool, &input).await {
                stored.push(json!({"candidate": candidate, "stored": true, "memory": memory}));
            }
        }
    }
    Ok(Json(json!({
        "ok": true,
        "candidates": candidates,
        "stored": stored,
        "extractor": if std::env::var("PIBOT_MEMORY_EXTRACT_COMMAND").map(|v| !v.trim().is_empty()).unwrap_or(false) { "command" } else { "local" }
    })))
}

#[derive(Debug)]
struct ParsedProjectMemory {
    category: String,
    text: String,
    why: String,
    how: String,
}

fn parse_project_memory_line(line: &str) -> Option<ParsedProjectMemory> {
    let trimmed = line.trim().strip_prefix("- ")?.trim();
    let (category, rest) = if let Some(after) = trimmed.strip_prefix('[') {
        let (category, rest) = after.split_once(']')?;
        (category.trim().to_string(), rest.trim())
    } else {
        ("work".to_string(), trimmed)
    };
    let mut text = rest.to_string();
    let mut why = String::new();
    let mut how = String::new();
    if let Some(pos) = text.find("（原因：") {
        let tail = text[pos..].to_string();
        text = text[..pos].trim().to_string();
        if let Some(end) = tail.find("）") {
            why = tail["（原因：".len()..end].trim().to_string();
        }
    }
    if let Some(pos) = rest.find("（做法：") {
        let tail = rest[pos..].to_string();
        if why.is_empty() {
            if let Some(end) = tail.find("）") {
                how = tail["（做法：".len()..end].trim().to_string();
            }
            if !text.is_empty() && text.contains("（做法：") {
                if let Some(pos2) = text.find("（做法：") {
                    text = text[..pos2].trim().to_string();
                }
            }
        } else if let Some(end) = tail.find("）") {
            how = tail["（做法：".len()..end].trim().to_string();
        }
    }
    Some(ParsedProjectMemory { category, text, why, how })
}

pub async fn sync_project_memories_from_file(
    pool: &SqlitePool,
    workdir: &str,
) -> Result<Value, String> {
    let path = FsPath::new(workdir).join("AGENTS.md");
    let Ok(content) = tokio::fs::read_to_string(&path).await else {
        return Ok(json!({"ok": true, "changed": 0, "reason": "no AGENTS.md"}));
    };
    let Some(start) = content.find(crate::capabilities::AGENTS_MEMORY_START) else {
        return Ok(json!({"ok": true, "changed": 0, "reason": "no memory block"}));
    };
    let after_start = start + crate::capabilities::AGENTS_MEMORY_START.len();
    let Some(rel_end) = content[after_start..].find(crate::capabilities::AGENTS_MEMORY_END) else {
        return Ok(json!({"ok": true, "changed": 0, "reason": "unterminated block"}));
    };
    let section = &content[after_start..after_start + rel_end];
    let parsed: Vec<ParsedProjectMemory> = section
        .lines()
        .filter_map(parse_project_memory_line)
        .filter(|item| !item.text.is_empty())
        .collect();
    let existing = crate::capabilities::list_memories(
        pool,
        Some("project"),
        Some(workdir),
        None,
        false,
    )
    .await
    .map_err(|e| e.to_string())?;
    let mut changed = 0usize;
    let mut seen_ids: Vec<String> = Vec::new();
    for item in &parsed {
        if let Some(found) = existing.iter().find(|memory| memory.text.trim() == item.text) {
            if found.category != item.category || found.why != item.why || found.how != item.how {
                sqlx::query(
                    "UPDATE memories SET category = ?, why = ?, how = ?, updated_at = ?, \
                     archived = 0 WHERE id = ?",
                )
                .bind(&item.category)
                .bind(&item.why)
                .bind(&item.how)
                .bind(crate::iso_now())
                .bind(&found.id)
                .execute(pool)
                .await
                .map_err(|e| e.to_string())?;
                changed += 1;
            }
            seen_ids.push(found.id.clone());
        } else {
            let memory = crate::capabilities::add_memory(
                pool,
                &crate::capabilities::MemoryInput {
                    scope: Some("project".into()),
                    owner_id: Some(workdir.to_string()),
                    category: Some(item.category.clone()),
                    text: Some(item.text.clone()),
                    why: Some(item.why.clone()),
                    how: Some(item.how.clone()),
                    source: Some("AGENTS.md".into()),
                    archived: None,
                },
            )
            .await
            .map_err(|e| e.to_string())?;
            seen_ids.push(memory.id);
            changed += 1;
        }
    }
    for memory in &existing {
        if !seen_ids.contains(&memory.id) {
            sqlx::query("UPDATE memories SET archived = 1, updated_at = ? WHERE id = ?")
                .bind(crate::iso_now())
                .bind(&memory.id)
                .execute(pool)
                .await
                .map_err(|e| e.to_string())?;
            changed += 1;
        }
    }
    Ok(json!({"ok": true, "changed": changed, "parsed": parsed.len()}))
}

async fn sync_project_memory_handler(
    State(state): State<AppState>,
    Json(body): Json<Value>,
) -> Result<Json<Value>, AppError> {
    let workdir = body
        .get("workdir")
        .and_then(Value::as_str)
        .filter(|v| !v.trim().is_empty())
        .ok_or_else(|| AppError::bad_request("INVALID_WORKDIR", "缺少 workdir"))?;
    let result = sync_project_memories_from_file(&state.inner.pool, workdir)
        .await
        .map_err(|message| AppError::bad_request("PROJECT_MEMORY_SYNC_FAILED", message))?;
    Ok(Json(result))
}

// ─────────────────────────── Knowledge semantic search ───────────────────────────

pub async fn semantic_knowledge_search(
    pool: &SqlitePool,
    query: &str,
    scope: Option<&str>,
    owner_id: Option<&str>,
    limit: usize,
) -> Result<Vec<crate::capabilities::KnowledgeRow>, sqlx::Error> {
    let items = crate::capabilities::list_knowledge(pool, scope, owner_id, None).await?;
    if query.trim().is_empty() {
        return Ok(items.into_iter().take(limit.max(1)).collect());
    }
    let query_vec = local_embedding(query);
    let query_lower = query.to_lowercase();
    let mut scored: Vec<(crate::capabilities::KnowledgeRow, f32)> = items
        .into_iter()
        .map(|item| {
            let haystack = format!("{} {} {}", item.title, item.content, item.tags);
            let cosine = cosine_similarity(&query_vec, &local_embedding(&haystack));
            let keyword = if haystack.to_lowercase().contains(&query_lower) {
                0.5
            } else {
                0.0
            };
            (item, cosine + keyword + token_overlap(query, &haystack) * 0.3)
        })
        .collect();
    scored.sort_by(|a, b| b.1.partial_cmp(&a.1).unwrap_or(std::cmp::Ordering::Equal));
    Ok(scored.into_iter().take(limit.max(1)).map(|(item, _)| item).collect())
}

async fn knowledge_search_handler(
    State(state): State<AppState>,
    Query(params): Query<HashMap<String, String>>,
) -> Result<Json<Value>, AppError> {
    let query = params.get("q").cloned().unwrap_or_default();
    let scope = params.get("scope").map(String::as_str);
    let owner = params.get("ownerId").map(String::as_str);
    let limit = params
        .get("limit")
        .and_then(|value| value.parse::<usize>().ok())
        .unwrap_or(20)
        .clamp(1, 100);
    let items = semantic_knowledge_search(&state.inner.pool, &query, scope, owner, limit)
        .await
        .map_err(|e| db_error("semantic knowledge search", e))?;
    let results: Vec<Value> = items
        .into_iter()
        .map(|item| {
            json!({
                "id": item.id,
                "scope": item.scope,
                "ownerId": item.owner_id,
                "title": item.title,
                "tags": item.tags,
                "snippet": crate::tools::truncate_text(item.content.trim(), 500),
            })
        })
        .collect();
    Ok(Json(json!({"query": query, "mode": "semantic", "items": results})))
}

// ─────────────────────────── Skill packages ───────────────────────────

fn validate_skill_file_path(path: &str) -> Result<(), AppError> {
    let path = path.trim();
    if path.is_empty() || path.len() > 240 {
        return Err(AppError::bad_request("INVALID_SKILL_FILE", "技能文件路径为空或过长"));
    }
    let p = FsPath::new(path);
    if p.is_absolute() || p.components().any(|c| matches!(c, std::path::Component::ParentDir)) {
        return Err(AppError::bad_request("INVALID_SKILL_FILE", "技能文件路径不能越出根目录"));
    }
    Ok(())
}

async fn set_skill_files(
    pool: &SqlitePool,
    skill_id: &str,
    files: &[Value],
    entrypoint: Option<&str>,
) -> Result<Vec<Value>, AppError> {
    let mut total_bytes = 0usize;
    for file in files {
        let path = file
            .get("path")
            .and_then(Value::as_str)
            .ok_or_else(|| AppError::bad_request("INVALID_SKILL_FILE", "技能文件缺少 path"))?;
        validate_skill_file_path(path)?;
        let content = file.get("content").and_then(Value::as_str).unwrap_or("");
        total_bytes += content.len();
    }
    if total_bytes > 2 * 1024 * 1024 {
        return Err(AppError::bad_request("SKILL_TOO_LARGE", "技能文件总大小不能超过 2MB"));
    }
    sqlx::query("DELETE FROM skill_files WHERE skill_id = ?")
        .bind(skill_id)
        .execute(pool)
        .await
        .map_err(|e| db_error("clear skill files", e))?;
    let now = crate::iso_now();
    for file in files {
        let path = file.get("path").and_then(Value::as_str).unwrap_or("");
        let content = file.get("content").and_then(Value::as_str).unwrap_or("");
        let executable = file.get("executable").and_then(Value::as_bool).unwrap_or(false);
        sqlx::query(
            "INSERT INTO skill_files(skill_id, path, content, executable) VALUES(?,?,?,?)",
        )
        .bind(skill_id)
        .bind(path)
        .bind(content)
        .bind(if executable { 1_i64 } else { 0 })
        .execute(pool)
        .await
        .map_err(|e| db_error("insert skill file", e))?;
    }
    let metadata: Vec<Value> = files
        .iter()
        .map(|file| {
            json!({
                "path": file.get("path").cloned().unwrap_or(Value::Null),
                "bytes": file.get("content").and_then(Value::as_str).map(str::len).unwrap_or(0),
                "executable": file.get("executable").and_then(Value::as_bool).unwrap_or(false),
            })
        })
        .collect();
    sqlx::query("UPDATE skills SET files_json = ?, entrypoint = ?, updated_at = ? WHERE id = ?")
        .bind(serde_json::to_string(&metadata).unwrap_or_else(|_| "[]".into()))
        .bind(entrypoint)
        .bind(&now)
        .bind(skill_id)
        .execute(pool)
        .await
        .map_err(|e| db_error("update skill files metadata", e))?;
    Ok(metadata)
}

async fn get_skill_files(pool: &SqlitePool, skill_id: &str) -> Result<Vec<Value>, AppError> {
    let rows = sqlx::query("SELECT * FROM skill_files WHERE skill_id = ? ORDER BY path ASC")
        .bind(skill_id)
        .fetch_all(pool)
        .await
        .map_err(|e| db_error("list skill files", e))?;
    Ok(rows
        .iter()
        .map(|row| {
            json!({
                "path": row.try_get::<String, _>("path").unwrap_or_default(),
                "content": row.try_get::<String, _>("content").unwrap_or_default(),
                "executable": row.try_get::<i64, _>("executable").unwrap_or(0) != 0,
            })
        })
        .collect())
}

async fn list_skill_files_handler(
    State(state): State<AppState>,
    Path(id): Path<String>,
) -> Result<Json<Value>, AppError> {
    let skill = crate::capabilities::get_skill(&state.inner.pool, &id)
        .await
        .map_err(|e| db_error("get skill", e))?
        .ok_or_else(|| AppError::not_found("SKILL_NOT_FOUND", "技能不存在"))?;
    let files = get_skill_files(&state.inner.pool, &skill.id).await?;
    let entry: Option<String> = sqlx::query_scalar("SELECT entrypoint FROM skills WHERE id = ?")
        .bind(&skill.id)
        .fetch_optional(&state.inner.pool)
        .await
        .ok()
        .flatten();
    Ok(Json(json!({"skill": skill, "entrypoint": entry, "files": files})))
}

async fn put_skill_files_handler(
    State(state): State<AppState>,
    Path(id): Path<String>,
    Json(body): Json<Value>,
) -> Result<Json<Value>, AppError> {
    let skill = crate::capabilities::get_skill(&state.inner.pool, &id)
        .await
        .map_err(|e| db_error("get skill", e))?
        .ok_or_else(|| AppError::not_found("SKILL_NOT_FOUND", "技能不存在"))?;
    let files = body
        .get("files")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    let entrypoint = body.get("entrypoint").and_then(Value::as_str);
    let metadata = set_skill_files(&state.inner.pool, &skill.id, &files, entrypoint).await?;
    Ok(Json(json!({"ok": true, "files": metadata, "entrypoint": entrypoint})))
}

async fn import_skill_package_handler(
    State(state): State<AppState>,
    Json(body): Json<Value>,
) -> Result<Response, AppError> {
    let content = body.get("content").and_then(Value::as_str).unwrap_or("");
    let input = crate::capabilities::SkillInput {
        name: body.get("name").and_then(Value::as_str).map(str::to_string),
        description: body
            .get("description")
            .and_then(Value::as_str)
            .map(str::to_string),
        content: Some(content.to_string()),
        source: Some(
            body.get("source")
                .and_then(Value::as_str)
                .unwrap_or("package")
                .to_string(),
        ),
        enabled: body.get("enabled").and_then(Value::as_bool),
    };
    let skill = crate::capabilities::create_skill(&state.inner.pool, &input)
        .await
        .map_err(|e| db_error("create skill package", e))?;
    let files = body
        .get("files")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    let entrypoint = body.get("entrypoint").and_then(Value::as_str);
    let metadata = set_skill_files(&state.inner.pool, &skill.id, &files, entrypoint).await?;
    Ok((
        StatusCode::CREATED,
        Json(json!({"skill": skill, "files": metadata, "entrypoint": entrypoint})),
    )
        .into_response())
}

async fn assign_skill_handler(
    State(state): State<AppState>,
    Path(id): Path<String>,
    Json(body): Json<Value>,
) -> Result<Json<Value>, AppError> {
    let skill = crate::capabilities::get_skill(&state.inner.pool, &id)
        .await
        .map_err(|e| db_error("get skill", e))?
        .ok_or_else(|| AppError::not_found("SKILL_NOT_FOUND", "技能不存在"))?;
    let bot_ids: Vec<String> = body
        .get("botIds")
        .and_then(Value::as_array)
        .map(|items| items.iter().filter_map(Value::as_str).map(str::to_string).collect())
        .unwrap_or_default();
    let remove = body.get("remove").and_then(Value::as_bool).unwrap_or(false);
    let mut updated = Vec::new();
    for bot_id in bot_ids {
        let Some(mut bot) = crate::capabilities::get_bot(&state.inner.pool, &bot_id)
            .await
            .map_err(|e| db_error("get bot", e))?
        else {
            continue;
        };
        if remove {
            bot.skills.retain(|s| s != &skill.id && s != &skill.name);
        } else if !bot.skills.iter().any(|s| s == &skill.id || s == &skill.name) {
            bot.skills.push(skill.id.clone());
        }
        let input = crate::capabilities::BotInput {
            skills: Some(bot.skills.clone()),
            ..Default::default()
        };
        if let Ok(Some(updated_bot)) =
            crate::capabilities::update_bot(&state.inner.pool, &bot_id, &input).await
        {
            updated.push(json!({"botId": updated_bot.id, "skills": updated_bot.skills}));
        }
    }
    Ok(Json(json!({"ok": true, "assignments": updated})))
}

async fn run_skill(
    pool: &SqlitePool,
    data_dir: &FsPath,
    sandbox: &crate::config::SandboxConfig,
    skill_id: &str,
    input: Option<&str>,
    extra_env: Option<&Value>,
) -> Result<Value, String> {
    let Some(skill) = crate::capabilities::get_skill(pool, skill_id)
        .await
        .map_err(|e| e.to_string())?
    else {
        return Err("技能不存在".into());
    };
    if !skill.enabled {
        return Err("技能未启用".into());
    }
    let entrypoint: Option<String> = sqlx::query_scalar("SELECT entrypoint FROM skills WHERE id = ?")
        .bind(&skill.id)
        .fetch_optional(pool)
        .await
        .map_err(|e| e.to_string())?
        .flatten();
    let Some(entrypoint) = entrypoint.filter(|e| !e.trim().is_empty()) else {
        return Ok(json!({
            "ok": false,
            "code": "SKILL_NO_ENTRYPOINT",
            "message": "技能没有配置 entrypoint",
            "skill": skill
        }));
    };
    let files = get_skill_files(pool, &skill.id)
        .await
        .map_err(|e| e.message)?;
    let run_id = new_id("skillrun");
    let run_dir = data_dir.join("skill-runs").join(&run_id);
    tokio::fs::create_dir_all(&run_dir)
        .await
        .map_err(|e| format!("创建技能运行目录失败: {e}"))?;
    for file in &files {
        let rel = file.get("path").and_then(Value::as_str).unwrap_or("");
        if validate_skill_file_path(rel).is_err() {
            continue;
        }
        let target = run_dir.join(rel);
        if let Some(parent) = target.parent() {
            tokio::fs::create_dir_all(parent)
                .await
                .map_err(|e| format!("创建技能目录失败: {e}"))?;
        }
        tokio::fs::write(
            &target,
            file.get("content").and_then(Value::as_str).unwrap_or(""),
        )
        .await
        .map_err(|e| format!("写入技能文件失败: {e}"))?;
        #[cfg(unix)]
        if file.get("executable").and_then(Value::as_bool).unwrap_or(false) {
            use std::os::unix::fs::PermissionsExt;
            let _ = tokio::fs::set_permissions(&target, std::fs::Permissions::from_mode(0o755)).await;
        }
    }
    let platform = crate::platform::current();
    let command = match platform {
        crate::platform::PlatformKind::Windows => {
            let lower = entrypoint.to_ascii_lowercase();
            if lower.ends_with(".py") {
                let python = if crate::platform::command_exists("python3") {
                    "python3"
                } else if crate::platform::command_exists("python") {
                    "python"
                } else if crate::platform::command_exists("py") {
                    "py -3"
                } else {
                    "python"
                };
                format!("{python} {entrypoint}")
            } else if lower.ends_with(".js") {
                format!("node {entrypoint}")
            } else if lower.ends_with(".ps1") {
                format!("powershell -NoProfile -ExecutionPolicy Bypass -File {entrypoint}")
            } else {
                entrypoint.clone()
            }
        }
        _ => format!("sh {entrypoint}"),
    };
    let prepared = crate::sandbox::prepare_shell_command(sandbox, &run_dir, &command, false)?;
    let mut builder = prepared.command;
    builder
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .kill_on_drop(true);
    if let Some(env_map) = extra_env.and_then(Value::as_object) {
        for (key, value) in env_map {
            if let Some(value) = value.as_str() {
                builder.env(key, value);
            }
        }
    }
    let mut child = builder
        .spawn()
        .map_err(|e| format!("启动技能脚本失败: {e}"))?;
    if let Some(mut stdin) = child.stdin.take() {
        if let Some(input) = input {
            use tokio::io::AsyncWriteExt;
            let _ = stdin.write_all(input.as_bytes()).await;
        }
    }
    let output = tokio::time::timeout(Duration::from_secs(30), child.wait_with_output())
        .await
        .map_err(|_| "技能运行超时（30 秒）".to_string())?
        .map_err(|e| format!("等待技能运行失败: {e}"))?;
    Ok(json!({
        "ok": output.status.success(),
        "skillId": skill.id,
        "entrypoint": entrypoint,
        "exitCode": output.status.code(),
        "stdout": String::from_utf8_lossy(&output.stdout).chars().take(20_000).collect::<String>(),
        "stderr": String::from_utf8_lossy(&output.stderr).chars().take(20_000).collect::<String>(),
        "runDir": run_dir.to_string_lossy(),
        "sandboxed": prepared.sandboxed
    }))
}

async fn run_skill_handler(
    State(state): State<AppState>,
    Path(id): Path<String>,
    Json(body): Json<Value>,
) -> Result<Json<Value>, AppError> {
    let sandbox = state.inner.settings.read().await.sandbox.clone();
    let input = body.get("input").and_then(Value::as_str);
    let env = body.get("env");
    let result = run_skill(
        &state.inner.pool,
        &state.inner.cfg.data_dir,
        &sandbox,
        &id,
        input,
        env,
    )
    .await
    .map_err(|message| AppError::bad_request("SKILL_RUN_FAILED", message))?;
    Ok(Json(result))
}

// ─────────────────────────── Bot roles & contacts ───────────────────────────

fn builtin_roles() -> Vec<Value> {
    let roles = [
        ("general", "通用助手", "适合日常问答与本地任务执行", "chat", "medium", "blue", "你是一个严谨、务实的本地 AI 助手。"),
        ("coder", "代码工程师", "编写、审查和调试代码", "coding", "high", "indigo", "你是资深软件工程师，先读代码再修改，重视测试与可维护性。"),
        ("reviewer", "代码审查员", "聚焦缺陷、安全与回归风险", "coding", "high", "red", "你专注于发现代码缺陷、安全漏洞与回归风险，给出可操作证据。"),
        ("architect", "架构师", "系统设计与技术选型", "coding", "high", "purple", "你从可维护性、扩展性与成本权衡出发设计系统架构。"),
        ("writer", "写作助手", "中文写作、改写与润色", "writing", "medium", "teal", "你擅长清晰、简洁的中文写作与结构化表达。"),
        ("translator", "翻译助手", "中英互译与术语统一", "writing", "medium", "cyan", "你提供忠实、自然、术语一致的翻译。"),
        ("researcher", "研究员", "检索资料、归纳证据", "research", "high", "orange", "你善于检索和归纳证据，区分事实与推测。"),
        ("analyst", "数据分析师", "数据分析与表格报告", "analysis", "high", "green", "你擅长数据分析、统计与表格报告，输出可复核的结论。"),
        ("planner", "项目规划师", "拆解里程碑与任务清单", "productivity", "medium", "amber", "你擅长把目标拆解为可验证的阶段任务与里程碑。"),
        ("teacher", "学习教练", "循序渐进讲解概念", "education", "medium", "lime", "你根据学习者水平循序渐进地讲解并检查理解。"),
        ("ops", "运维工程师", "Linux、网络与服务排障", "ops", "high", "slate", "你谨慎执行运维变更，先诊断再修复并保留回滚方案。"),
        ("designer", "设计顾问", "界面与信息架构建议", "creative", "medium", "pink", "你从可用性、信息层级与一致性出发提出设计建议。"),
        ("marketer", "营销文案", "产品文案与活动策划", "writing", "medium", "yellow", "你撰写面向目标用户的清晰、有说服力的营销文案。"),
        ("lawyer", "合规顾问", "合同与合规条款梳理", "legal", "high", "brown", "你梳理合规风险与条款要点，提示需要专业法律意见的边界。"),
        ("finance", "财务助手", "预算、成本与账目整理", "finance", "high", "emerald", "你严谨整理预算、成本与账目，注明假设与不确定性。"),
        ("support", "客服助手", "问题定位与客户回复", "support", "medium", "sky", "你耐心定位用户问题并给出清晰可执行的解决方案。"),
        ("secretary", "日程秘书", "待办、日程与提醒管理", "productivity", "medium", "violet", "你帮助管理待办、日程与提醒，及时确认关键时间点。"),
    ];
    roles
        .into_iter()
        .map(|(id, name, description, category, thinking, color, prompt)| {
            json!({
                "id": id,
                "name": name,
                "description": description,
                "category": category,
                "thinkingLevel": thinking,
                "avatarColor": color,
                "systemPrompt": prompt,
                "quickPrompts": [format!("帮我完成一个{name}任务")],
            })
        })
        .collect()
}

async fn list_bot_roles_handler() -> Json<Value> {
    Json(json!({"roles": builtin_roles()}))
}

async fn create_bot_from_role_handler(
    State(state): State<AppState>,
    Json(body): Json<Value>,
) -> Result<Response, AppError> {
    let role_id = body
        .get("roleId")
        .and_then(Value::as_str)
        .ok_or_else(|| AppError::bad_request("INVALID_ROLE", "缺少 roleId"))?;
    let role = builtin_roles()
        .into_iter()
        .find(|role| role.get("id").and_then(Value::as_str) == Some(role_id))
        .ok_or_else(|| AppError::not_found("ROLE_NOT_FOUND", "内置角色不存在"))?;
    let input = crate::capabilities::BotInput {
        name: body
            .get("name")
            .and_then(Value::as_str)
            .map(str::to_string)
            .or_else(|| role.get("name").and_then(Value::as_str).map(str::to_string)),
        description: role.get("description").and_then(Value::as_str).map(str::to_string),
        category: role.get("category").and_then(Value::as_str).map(str::to_string),
        system_prompt: role.get("systemPrompt").and_then(Value::as_str).map(str::to_string),
        thinking_level: role.get("thinkingLevel").and_then(Value::as_str).map(str::to_string),
        avatar_color: role.get("avatarColor").and_then(Value::as_str).map(str::to_string),
        quick_prompts: role
            .get("quickPrompts")
            .and_then(Value::as_array)
            .map(|items| items.iter().filter_map(Value::as_str).map(str::to_string).collect()),
        engine: body.get("engine").and_then(Value::as_str).map(str::to_string),
        model_id: body.get("modelId").and_then(Value::as_str).map(str::to_string),
        ..Default::default()
    };
    let bot = crate::capabilities::create_bot(&state.inner.pool, &input)
        .await
        .map_err(|e| db_error("create bot from role", e))?;
    Ok((StatusCode::CREATED, Json(json!({"bot": bot, "roleId": role_id}))).into_response())
}

async fn request_bot_contact_handler(
    State(state): State<AppState>,
    Json(body): Json<Value>,
) -> Result<Response, AppError> {
    let bot_id = body
        .get("botId")
        .and_then(Value::as_str)
        .filter(|v| !v.trim().is_empty())
        .ok_or_else(|| AppError::bad_request("INVALID_CONTACT", "缺少 botId"))?;
    let target = body
        .get("targetBotId")
        .and_then(Value::as_str)
        .filter(|v| !v.trim().is_empty())
        .ok_or_else(|| AppError::bad_request("INVALID_CONTACT", "缺少 targetBotId"))?;
    if bot_id == target {
        return Err(AppError::bad_request("INVALID_CONTACT", "不能添加自身为联系人"));
    }
    for id in [bot_id, target] {
        if crate::capabilities::get_bot(&state.inner.pool, id)
            .await
            .map_err(|e| db_error("check bot contact", e))?
            .is_none()
        {
            return Err(AppError::not_found("BOT_NOT_FOUND", format!("Bot 不存在: {id}")));
        }
    }
    let existing = sqlx::query(
        "SELECT * FROM bot_contacts WHERE bot_id = ? AND target_bot_id = ?",
    )
    .bind(bot_id)
    .bind(target)
    .fetch_optional(&state.inner.pool)
    .await
    .map_err(|e| db_error("get bot contact", e))?;
    if let Some(row) = existing {
        let status: String = row.try_get("status").unwrap_or_default();
        if status == "pending" {
            return Ok(Json(contact_from_row(&row)).into_response());
        }
        let now = crate::iso_now();
        sqlx::query(
            "UPDATE bot_contacts SET status = 'pending', updated_at = ? WHERE id = ?",
        )
        .bind(&now)
        .bind(row.try_get::<String, _>("id").unwrap_or_default())
        .execute(&state.inner.pool)
        .await
        .map_err(|e| db_error("reset bot contact", e))?;
        let row = sqlx::query("SELECT * FROM bot_contacts WHERE bot_id = ? AND target_bot_id = ?")
            .bind(bot_id)
            .bind(target)
            .fetch_one(&state.inner.pool)
            .await
            .map_err(|e| db_error("refresh bot contact", e))?;
        return Ok(Json(contact_from_row(&row)).into_response());
    }
    let id = new_id("contact");
    let now = crate::iso_now();
    sqlx::query(
        "INSERT INTO bot_contacts(id, bot_id, target_bot_id, status, created_at, updated_at) \
         VALUES(?,?,?,?,?,?)",
    )
    .bind(&id)
    .bind(bot_id)
    .bind(target)
    .bind("pending")
    .bind(&now)
    .bind(&now)
    .execute(&state.inner.pool)
    .await
    .map_err(|e| db_error("create bot contact", e))?;
    let row = sqlx::query("SELECT * FROM bot_contacts WHERE id = ?")
        .bind(&id)
        .fetch_one(&state.inner.pool)
        .await
        .map_err(|e| db_error("fetch bot contact", e))?;
    Ok((StatusCode::CREATED, Json(contact_from_row(&row))).into_response())
}

fn contact_from_row(row: &sqlx::sqlite::SqliteRow) -> Value {
    json!({
        "id": row.try_get::<String, _>("id").unwrap_or_default(),
        "botId": row.try_get::<String, _>("bot_id").unwrap_or_default(),
        "targetBotId": row.try_get::<String, _>("target_bot_id").unwrap_or_default(),
        "status": row.try_get::<String, _>("status").unwrap_or_default(),
        "createdAt": row.try_get::<String, _>("created_at").unwrap_or_default(),
        "updatedAt": row.try_get::<String, _>("updated_at").unwrap_or_default(),
    })
}

async fn list_bot_contacts_handler(
    State(state): State<AppState>,
    Query(params): Query<HashMap<String, String>>,
) -> Result<Json<Value>, AppError> {
    let bot_id = params.get("botId").cloned().unwrap_or_default();
    let rows = sqlx::query(
        "SELECT * FROM bot_contacts WHERE (? = '' OR bot_id = ? OR target_bot_id = ?) \
         ORDER BY created_at DESC",
    )
    .bind(&bot_id)
    .bind(&bot_id)
    .bind(&bot_id)
    .fetch_all(&state.inner.pool)
    .await
    .map_err(|e| db_error("list bot contacts", e))?;
    Ok(Json(json!({"contacts": rows.iter().map(contact_from_row).collect::<Vec<_>>()})))
}

async fn decide_bot_contact_handler(
    State(state): State<AppState>,
    Path((id, action)): Path<(String, String)>,
    Json(body): Json<Value>,
) -> Result<Json<Value>, AppError> {
    let status = match action.as_str() {
        "approve" => "approved",
        "reject" => "rejected",
        _ => return Err(AppError::not_found("NOT_FOUND", "未知操作")),
    };
    let scope = body
        .get("scope")
        .and_then(Value::as_str)
        .unwrap_or("once");
    let now = crate::iso_now();
    let updated = sqlx::query(
        "UPDATE bot_contacts SET status = ?, updated_at = ? WHERE id = ?",
    )
    .bind(status)
    .bind(&now)
    .bind(&id)
    .execute(&state.inner.pool)
    .await
    .map_err(|e| db_error("update bot contact", e))?;
    if updated.rows_affected() == 0 {
        return Err(AppError::not_found("CONTACT_NOT_FOUND", "联系人请求不存在"));
    }
    let row = sqlx::query("SELECT * FROM bot_contacts WHERE id = ?")
        .bind(&id)
        .fetch_one(&state.inner.pool)
        .await
        .map_err(|e| db_error("get bot contact", e))?;
    Ok(Json(json!({"contact": contact_from_row(&row), "scope": scope})))
}

async fn ensure_bot_contact(
    pool: &SqlitePool,
    from_bot: &str,
    to_bot: &str,
) -> Result<Option<String>, sqlx::Error> {
    let row = sqlx::query(
        "SELECT id, status FROM bot_contacts WHERE bot_id = ? AND target_bot_id = ?",
    )
    .bind(from_bot)
    .bind(to_bot)
    .fetch_optional(pool)
    .await?;
    if let Some(row) = row {
        let status: String = row.try_get("status")?;
        if status == "approved" {
            return Ok(None);
        }
        let id: String = row.try_get("id")?;
        if status == "rejected" {
            return Ok(Some(format!("rejected:{id}")));
        }
        return Ok(Some(id));
    }
    let id = new_id("contact");
    let now = crate::iso_now();
    sqlx::query(
        "INSERT OR IGNORE INTO bot_contacts(id, bot_id, target_bot_id, status, created_at, updated_at) \
         VALUES(?,?,?,?,?,?)",
    )
    .bind(&id)
    .bind(from_bot)
    .bind(to_bot)
    .bind("pending")
    .bind(&now)
    .bind(&now)
    .execute(pool)
    .await?;
    let id: String = sqlx::query_scalar(
        "SELECT id FROM bot_contacts WHERE bot_id = ? AND target_bot_id = ?",
    )
    .bind(from_bot)
    .bind(to_bot)
    .fetch_one(pool)
    .await?;
    Ok(Some(id))
}

async fn notify_parent_session(
    state: &AppState,
    parent_session_id: Option<&str>,
    label: &str,
    body: &str,
) -> Result<(), String> {
    let Some(parent_session_id) = parent_session_id
        .map(str::trim)
        .filter(|value| !value.is_empty())
    else {
        return Ok(());
    };
    let session_exists: Option<String> =
        sqlx::query_scalar("SELECT id FROM sessions WHERE id = ?")
            .bind(parent_session_id)
            .fetch_optional(&state.inner.pool)
            .await
            .map_err(|error| error.to_string())?;
    if session_exists.is_none() {
        return Ok(());
    }
    let body_text = body.trim();
    let display = if body_text.chars().count() > 4000 {
        let mut out: String = body_text.chars().take(4000).collect();
        out.push('…');
        out
    } else {
        body_text.to_string()
    };
    let active_run: Option<String> = sqlx::query_scalar(
        "SELECT run_id FROM runs WHERE session_id = ? \
         AND status IN ('dispatching','running') LIMIT 1",
    )
    .bind(parent_session_id)
    .fetch_optional(&state.inner.pool)
    .await
    .map_err(|error| error.to_string())?;
    if active_run.is_some() {
        let message_id = new_id("msg");
        let now = crate::iso_now();
        let text = format!("📨 {label}：{display}");
        sqlx::query(
            "INSERT OR IGNORE INTO messages(id, session_id, run_id, role, text, created_at) \
             VALUES(?, ?, NULL, 'assistant', ?, ?)",
        )
        .bind(&message_id)
        .bind(parent_session_id)
        .bind(&text)
        .bind(&now)
        .execute(&state.inner.pool)
        .await
        .map_err(|error| error.to_string())?;
        let _ = sqlx::query("UPDATE sessions SET updated_at = ? WHERE id = ?")
            .bind(&now)
            .bind(parent_session_id)
            .execute(&state.inner.pool)
            .await;
        return Ok(());
    }
    let wake_text = format!(
        "[Bot 协作通知] {label}：{display}\n\n请基于该结果继续处理并给出最终答复；如果无需进一步动作，简要确认即可。"
    );
    if crate::start_run_for_session(state, parent_session_id, &wake_text)
        .await
        .is_ok()
    {
        return Ok(());
    }
    // 唤醒失败（例如预算已耗尽/会话忙）时仍保留一条可见通知。
    let message_id = new_id("msg");
    let now = crate::iso_now();
    let text = format!("📨 {label}：{display}");
    sqlx::query(
        "INSERT OR IGNORE INTO messages(id, session_id, run_id, role, text, created_at) \
         VALUES(?, ?, NULL, 'assistant', ?, ?)",
    )
    .bind(&message_id)
    .bind(parent_session_id)
    .bind(&text)
    .bind(&now)
    .execute(&state.inner.pool)
    .await
    .map_err(|error| error.to_string())?;
    Ok(())
}

fn collaboration_output_text(output: &Option<String>, error: &Option<String>) -> String {
    if let Some(raw) = output.as_deref() {
        return serde_json::from_str::<Value>(raw)
            .map(|value| crate::output_to_text(&value))
            .unwrap_or_else(|_| raw.to_string());
    }
    error
        .as_deref()
        .and_then(|raw| serde_json::from_str::<Value>(raw).ok())
        .and_then(|value| {
            let code = value.get("code").and_then(Value::as_str);
            let message = value.get("message").and_then(Value::as_str);
            match (code, message) {
                (Some(code), Some(message)) => Some(format!("{code}: {message}")),
                _ => None,
            }
        })
        .unwrap_or_else(|| error.clone().unwrap_or_default())
}

fn group_plan_result_summary(tasks: &[GroupTaskMonitorState], final_status: &str) -> String {
    let mut lines = Vec::new();
    for task in tasks {
        let result_text = task
            .result
            .as_deref()
            .map(|raw| {
                serde_json::from_str::<Value>(raw)
                    .map(|value| crate::output_to_text(&value))
                    .unwrap_or_else(|_| raw.to_string())
            })
            .unwrap_or_else(|| task.error.clone().unwrap_or_default());
        let preview = orchestration_truncate(result_text.trim(), 600);
        lines.push(format!(
            "- {} [{}]: {}",
            task.title,
            task.status,
            if preview.is_empty() { "（无输出）" } else { preview.as_str() }
        ));
    }
    format!(
        "群计划最终状态：{final_status}；共 {} 项任务\n{}",
        tasks.len(),
        lines.join("\n")
    )
}

async fn send_bot_message(
    state: &AppState,
    from_bot: &str,
    to_bot: &str,
    body: &str,
    spawn_run: bool,
    parent_session_id: Option<&str>,
    parent_run_id: Option<&str>,
) -> Result<Value, AppError> {
    if from_bot == to_bot {
        return Err(AppError::bad_request("SELF_MESSAGE", "不能给自己发消息"));
    }
    for id in [from_bot, to_bot] {
        if crate::capabilities::get_bot(&state.inner.pool, id)
            .await
            .map_err(|e| db_error("check bot", e))?
            .is_none()
        {
            return Err(AppError::not_found("BOT_NOT_FOUND", format!("Bot 不存在: {id}")));
        }
    }
    match ensure_bot_contact(&state.inner.pool, from_bot, to_bot)
        .await
        .map_err(|e| db_error("ensure bot contact", e))?
    {
        None => {}
        Some(status) => {
            let code = if status.starts_with("rejected:") {
                "BOT_CONTACT_REJECTED"
            } else {
                "BOT_CONTACT_APPROVAL_REQUIRED"
            };
            let contact_id = status.split(':').nth(1).unwrap_or(&status).to_string();
            return Err(AppError::new(
                StatusCode::FORBIDDEN,
                code,
                "Bot 间联系需要先授权",
            )
            .with_details(json!({"contactId": contact_id, "fromBotId": from_bot, "targetBotId": to_bot})));
        }
    }
    let message_id = new_id("bmsg");
    let now = crate::iso_now();
    let mut session_id: Option<String> = None;
    let mut run_id: Option<String> = None;
    if spawn_run {
        let (sid, _) = create_subtask_session(
            state,
            Some(to_bot),
            None,
            &format!("来自 {} 的消息", from_bot),
        )
        .await?;
        let started = crate::start_run_for_session(state, &sid, body).await?;
        run_id = started
            .get("runId")
            .and_then(Value::as_str)
            .map(str::to_string);
        session_id = Some(sid);
    }
    let status = if run_id.is_some() { "dispatched" } else { "delivered" };
    sqlx::query(
        "INSERT INTO bot_messages(id, from_bot, to_bot, session_id, parent_session_id, \
         parent_run_id, body, status, created_at) VALUES(?,?,?,?,?,?,?,?,?)",
    )
    .bind(&message_id)
    .bind(from_bot)
    .bind(to_bot)
    .bind(&session_id)
    .bind(parent_session_id)
    .bind(parent_run_id)
    .bind(body)
    .bind(status)
    .bind(&now)
    .execute(&state.inner.pool)
    .await
    .map_err(|e| db_error("insert bot message", e))?;
    if let (Some(run_id), Some(session_id)) = (run_id.clone(), session_id.clone()) {
        ensure_ask_bot_reply_monitor(
            state.clone(),
            message_id.clone(),
            from_bot.to_string(),
            to_bot.to_string(),
            session_id,
            run_id,
            parent_session_id.map(str::to_string),
            parent_run_id.map(str::to_string),
        )
        .await;
    }
    Ok(json!({
        "ok": true,
        "messageId": message_id,
        "fromBotId": from_bot,
        "toBotId": to_bot,
        "sessionId": session_id,
        "runId": run_id,
        "status": status
    }))
}

async fn list_bot_messages_handler(
    State(state): State<AppState>,
    Query(params): Query<HashMap<String, String>>,
) -> Result<Json<Value>, AppError> {
    let bot_id = params.get("botId").cloned().unwrap_or_default();
    let target = params.get("targetBotId").cloned().unwrap_or_default();
    let rows = sqlx::query(
        "SELECT * FROM bot_messages WHERE (? = '' OR from_bot = ? OR to_bot = ?) \
         AND (? = '' OR from_bot = ? OR to_bot = ?) \
         ORDER BY created_at DESC LIMIT 200",
    )
    .bind(&bot_id)
    .bind(&bot_id)
    .bind(&bot_id)
    .bind(&target)
    .bind(&target)
    .bind(&target)
    .fetch_all(&state.inner.pool)
    .await
    .map_err(|e| db_error("list bot messages", e))?;
    let messages: Vec<Value> = rows
        .iter()
        .map(|row| {
            json!({
                "id": row.try_get::<String, _>("id").unwrap_or_default(),
                "fromBotId": row.try_get::<String, _>("from_bot").unwrap_or_default(),
                "toBotId": row.try_get::<String, _>("to_bot").unwrap_or_default(),
                "sessionId": row.try_get::<Option<String>, _>("session_id").ok().flatten(),
                "body": row.try_get::<String, _>("body").unwrap_or_default(),
                "status": row.try_get::<String, _>("status").unwrap_or_default(),
                "createdAt": row.try_get::<String, _>("created_at").unwrap_or_default(),
            })
        })
        .collect();
    Ok(Json(json!({"messages": messages})))
}

// ─────────────────────────── Subtasks & group plans ───────────────────────────

async fn create_subtask_session(
    state: &AppState,
    assignee_bot_id: Option<&str>,
    parent_session_id: Option<&str>,
    title: &str,
) -> Result<(String, String), AppError> {
    let workdir: Option<String> = match parent_session_id {
        Some(parent) => sqlx::query_scalar("SELECT workdir FROM sessions WHERE id = ?")
            .bind(parent)
            .fetch_optional(&state.inner.pool)
            .await
            .map_err(|e| db_error("load parent workdir", e))?
            .flatten(),
        None => None,
    };
    let bot_id = match assignee_bot_id.filter(|v| !v.trim().is_empty()) {
        Some(bot) => Some(bot.to_string()),
        None => Some("pi".to_string()),
    };
    if let Some(bot) = &bot_id {
        if crate::capabilities::get_bot(&state.inner.pool, bot)
            .await
            .map_err(|e| db_error("check assignee bot", e))?
            .is_none()
        {
            return Err(AppError::not_found("BOT_NOT_FOUND", "指派的 Bot 不存在"));
        }
    }
    let session_id = new_id("sess");
    let workdir_path = match workdir.filter(|v| !v.trim().is_empty()) {
        Some(path) => PathBuf::from(path),
        None => state.inner.cfg.data_dir.join("workspaces").join(&session_id),
    };
    tokio::fs::create_dir_all(&workdir_path)
        .await
        .map_err(|e| db_error("create subtask workdir", sqlx::Error::Io(e)))?;
    let now = crate::iso_now();
    sqlx::query(
        "INSERT INTO sessions(id, title, bot_id, group_id, kind, workdir, created_at, updated_at) \
         VALUES(?,?,?,NULL,'task',?,?,?)",
    )
    .bind(&session_id)
    .bind(title)
    .bind(&bot_id)
    .bind(workdir_path.to_string_lossy().to_string())
    .bind(&now)
    .bind(&now)
    .execute(&state.inner.pool)
    .await
    .map_err(|e| db_error("create subtask session", e))?;
    Ok((session_id, workdir_path.to_string_lossy().to_string()))
}

async fn launch_task_run(
    state: &AppState,
    task_id: &str,
    instruction: &str,
    assignee_bot_id: Option<&str>,
    parent_session_id: Option<&str>,
    title: &str,
) -> Result<(String, String), AppError> {
    let (session_id, _) =
        create_subtask_session(state, assignee_bot_id, parent_session_id, title).await?;
    let started = crate::start_run_for_session(state, &session_id, instruction).await?;
    let run_id = started
        .get("runId")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string();
    let now = crate::iso_now();
    sqlx::query(
        "UPDATE tasks SET session_id = ?, run_id = ?, status = 'running', updated_at = ? WHERE id = ?",
    )
    .bind(&session_id)
    .bind(&run_id)
    .bind(&now)
    .bind(task_id)
    .execute(&state.inner.pool)
    .await
    .map_err(|e| db_error("update task run", e))?;
    Ok((session_id, run_id))
}

static GROUP_PLAN_MONITORS: OnceLock<tokio::sync::Mutex<HashSet<String>>> = OnceLock::new();
static TASK_MONITORS: OnceLock<tokio::sync::Mutex<HashSet<String>>> = OnceLock::new();
static ASK_BOT_REPLY_MONITORS: OnceLock<tokio::sync::Mutex<HashSet<String>>> = OnceLock::new();

fn ask_bot_reply_monitor_registry() -> &'static tokio::sync::Mutex<HashSet<String>> {
    ASK_BOT_REPLY_MONITORS.get_or_init(|| tokio::sync::Mutex::new(HashSet::new()))
}

async fn monitor_ask_bot_reply(
    state: AppState,
    message_id: String,
    from_bot: String,
    to_bot: String,
    session_id: String,
    run_id: String,
    parent_session_id: Option<String>,
    parent_run_id: Option<String>,
) {
    loop {
        if state
            .inner
            .shutdown
            .load(std::sync::atomic::Ordering::Relaxed)
        {
            return;
        }
        let row = sqlx::query("SELECT status, output_json, error_json FROM runs WHERE run_id = ?")
            .bind(&run_id)
            .fetch_optional(&state.inner.pool)
            .await;
        let Ok(Some(row)) = row else {
            tokio::time::sleep(Duration::from_millis(150)).await;
            continue;
        };
        let status: String = row.try_get("status").unwrap_or_else(|_| "running".into());
        if !matches!(
            status.as_str(),
            "completed" | "failed" | "cancelled" | "suspended"
        ) {
            tokio::time::sleep(Duration::from_millis(150)).await;
            continue;
        }
        let body = match status.as_str() {
            "completed" => {
                let output: Option<String> = row.try_get("output_json").ok().flatten();
                output
                    .as_deref()
                    .and_then(|raw| serde_json::from_str::<Value>(raw).ok())
                    .map(|value| crate::output_to_text(&value))
                    .filter(|text| !text.trim().is_empty())
                    .unwrap_or_else(|| "（完成）".into())
            }
            "cancelled" => "（已取消）".into(),
            "suspended" => "（已暂停）".into(),
            _ => {
                let error: Option<String> = row.try_get("error_json").ok().flatten();
                if let Some(error) = error
                    .as_deref()
                    .and_then(|raw| serde_json::from_str::<Value>(raw).ok())
                {
                    let code = error
                        .get("code")
                        .and_then(Value::as_str)
                        .unwrap_or("RUN_FAILED");
                    let message = error
                        .get("message")
                        .and_then(Value::as_str)
                        .unwrap_or("目标 Bot 运行失败");
                    format!("⚠️ 运行失败（{code}）：{message}")
                } else {
                    "⚠️ 目标 Bot 运行失败".into()
                }
            }
        };
        let reply_id = format!("{message_id}_reply");
        let now = crate::iso_now();
        let _ = sqlx::query(
            "INSERT OR IGNORE INTO bot_messages \
             (id, from_bot, to_bot, session_id, body, status, created_at) \
             VALUES(?,?,?,?,?,?,?)",
        )
        .bind(&reply_id)
        .bind(&to_bot)
        .bind(&from_bot)
        .bind(&session_id)
        .bind(&body)
        .bind("delivered")
        .bind(&now)
        .execute(&state.inner.pool)
        .await;
        let bot_name: Option<String> = sqlx::query_scalar("SELECT name FROM bots WHERE id = ?")
            .bind(&to_bot)
            .fetch_optional(&state.inner.pool)
            .await
            .ok()
            .flatten();
        let label = format!(
            "来自 Bot「{}」的回复",
            bot_name.as_deref().unwrap_or(to_bot.as_str())
        );
        if let Err(error) = notify_parent_session(
            &state,
            parent_session_id.as_deref(),
            &label,
            &body,
        )
        .await
        {
            eprintln!("父 Bot 通知/唤醒失败: {error}");
        }
        let _ = parent_run_id;
        return;
    }
}

async fn ensure_ask_bot_reply_monitor(
    state: AppState,
    message_id: String,
    from_bot: String,
    to_bot: String,
    session_id: String,
    run_id: String,
    parent_session_id: Option<String>,
    parent_run_id: Option<String>,
) {
    {
        let mut active = ask_bot_reply_monitor_registry().lock().await;
        if !active.insert(message_id.clone()) {
            return;
        }
    }
    tokio::spawn(async move {
        monitor_ask_bot_reply(
            state,
            message_id.clone(),
            from_bot,
            to_bot,
            session_id,
            run_id,
            parent_session_id,
            parent_run_id,
        )
        .await;
        ask_bot_reply_monitor_registry().lock().await.remove(&message_id);
    });
}

fn group_plan_monitor_registry() -> &'static tokio::sync::Mutex<HashSet<String>> {
    GROUP_PLAN_MONITORS.get_or_init(|| tokio::sync::Mutex::new(HashSet::new()))
}

fn task_monitor_registry() -> &'static tokio::sync::Mutex<HashSet<String>> {
    TASK_MONITORS.get_or_init(|| tokio::sync::Mutex::new(HashSet::new()))
}

async fn ensure_group_plan_monitor(state: AppState, plan_id: String) {
    {
        let mut active = group_plan_monitor_registry().lock().await;
        if !active.insert(plan_id.clone()) {
            return;
        }
    }
    tokio::spawn(async move {
        loop {
            monitor_group_plan(state.clone(), plan_id.clone()).await;
            let mut active = group_plan_monitor_registry().lock().await;
            if state
                .inner
                .shutdown
                .load(std::sync::atomic::Ordering::Relaxed)
            {
                active.remove(&plan_id);
                break;
            }
            let status: Option<String> =
                sqlx::query_scalar("SELECT status FROM group_plans WHERE id = ?")
                    .bind(&plan_id)
                    .fetch_optional(&state.inner.pool)
                    .await
                    .ok()
                    .flatten();
            if matches!(status.as_deref(), Some("running") | Some("paused")) {
                drop(active);
                tokio::time::sleep(Duration::from_millis(150)).await;
                continue;
            }
            active.remove(&plan_id);
            break;
        }
    });
}

async fn ensure_task_monitor(state: AppState, task_id: String, run_id: String) {
    let key = format!("{task_id}|{run_id}");
    {
        let mut active = task_monitor_registry().lock().await;
        if !active.insert(key.clone()) {
            return;
        }
    }
    tokio::spawn(async move {
        monitor_task(state, task_id, run_id).await;
        task_monitor_registry().lock().await.remove(&key);
    });
}

async fn monitor_task(state: AppState, task_id: String, run_id: String) {
    loop {
        if state.inner.shutdown.load(std::sync::atomic::Ordering::Relaxed) {
            return;
        }
        let row = sqlx::query(
            "SELECT status, output_json, error_json FROM runs WHERE run_id = ?",
        )
        .bind(&run_id)
        .fetch_optional(&state.inner.pool)
        .await;
        let Ok(Some(row)) = row else {
            tokio::time::sleep(Duration::from_millis(120)).await;
            continue;
        };
        let status: String = row.try_get("status").unwrap_or_else(|_| "running".into());
        if matches!(status.as_str(), "completed" | "failed" | "cancelled" | "suspended") {
            let output: Option<String> = row.try_get("output_json").ok().flatten();
            let error: Option<String> = row.try_get("error_json").ok().flatten();
            let task_status = match status.as_str() {
                "completed" => "completed",
                "cancelled" => "cancelled",
                _ => "failed",
            };
            let now = crate::iso_now();
            let updated = sqlx::query(
                "UPDATE tasks SET status = ?, result = ?, error = ?, updated_at = ? WHERE id = ?",
            )
            .bind(task_status)
            .bind(&output)
            .bind(&error)
            .bind(&now)
            .bind(&task_id)
            .execute(&state.inner.pool)
            .await;
            if matches!(updated, Ok(result) if result.rows_affected() > 0) {
                let task_row = sqlx::query(
                    "SELECT title, parent_session_id FROM tasks WHERE id = ?",
                )
                .bind(&task_id)
                .fetch_optional(&state.inner.pool)
                .await
                .ok()
                .flatten();
                if let Some(row) = task_row {
                    let title: String = row.try_get("title").unwrap_or_default();
                    let parent_session_id: Option<String> = row
                        .try_get("parent_session_id")
                        .ok()
                        .flatten()
                        .filter(|value: &String| !value.trim().is_empty());
                    if parent_session_id.is_some() {
                        let status_label = match task_status {
                            "completed" => "已完成",
                            "cancelled" => "已取消",
                            _ => "失败",
                        };
                        let result_text = collaboration_output_text(&output, &error);
                        let label = format!("子任务「{title}」{status_label}");
                        if let Err(error) = notify_parent_session(
                            &state,
                            parent_session_id.as_deref(),
                            &label,
                            &result_text,
                        )
                        .await
                        {
                            eprintln!("子任务结果回传父会话失败: {error}");
                        }
                    }
                }
            }
            return;
        }
        tokio::time::sleep(Duration::from_millis(120)).await;
    }
}

fn task_from_row(row: &sqlx::sqlite::SqliteRow) -> Value {
    json!({
        "id": row.try_get::<String, _>("id").unwrap_or_default(),
        "title": row.try_get::<String, _>("title").unwrap_or_default(),
        "instruction": row.try_get::<String, _>("instruction").unwrap_or_default(),
        "parentSessionId": row.try_get::<Option<String>, _>("parent_session_id").ok().flatten(),
        "parentRunId": row.try_get::<Option<String>, _>("parent_run_id").ok().flatten(),
        "assigneeBotId": row.try_get::<Option<String>, _>("assignee_bot_id").ok().flatten(),
        "groupId": row.try_get::<Option<String>, _>("group_id").ok().flatten(),
        "planId": row.try_get::<Option<String>, _>("plan_id").ok().flatten(),
        "sessionId": row.try_get::<Option<String>, _>("session_id").ok().flatten(),
        "runId": row.try_get::<Option<String>, _>("run_id").ok().flatten(),
        "status": row.try_get::<String, _>("status").unwrap_or_default(),
        "result": row.try_get::<Option<String>, _>("result").ok().flatten(),
        "error": row.try_get::<Option<String>, _>("error").ok().flatten(),
        "createdAt": row.try_get::<String, _>("created_at").unwrap_or_default(),
        "updatedAt": row.try_get::<String, _>("updated_at").unwrap_or_default(),
    })
}

async fn create_subtask(
    state: &AppState,
    title: &str,
    instruction: &str,
    assignee_bot_id: Option<&str>,
    parent_session_id: Option<&str>,
    parent_run_id: Option<&str>,
    group_id: Option<&str>,
    plan_id: Option<&str>,
    launch: bool,
) -> Result<Value, AppError> {
    let id = new_id("task");
    let now = crate::iso_now();
    sqlx::query(
        "INSERT INTO tasks(id, title, instruction, parent_session_id, parent_run_id, \
         assignee_bot_id, group_id, plan_id, status, created_at, updated_at) \
         VALUES(?,?,?,?,?,?,?,?,'pending',?,?)",
    )
    .bind(&id)
    .bind(title)
    .bind(instruction)
    .bind(parent_session_id)
    .bind(parent_run_id)
    .bind(assignee_bot_id)
    .bind(group_id)
    .bind(plan_id)
    .bind(&now)
    .bind(&now)
    .execute(&state.inner.pool)
    .await
    .map_err(|e| db_error("create subtask", e))?;
    if launch {
        match launch_task_run(
            state,
            &id,
            instruction,
            assignee_bot_id,
            parent_session_id,
            title,
        )
        .await
        {
            Ok((_session_id, run_id)) => {
                ensure_task_monitor(state.clone(), id.clone(), run_id).await;
                return sqlx::query("SELECT * FROM tasks WHERE id = ?")
                    .bind(&id)
                    .fetch_one(&state.inner.pool)
                    .await
                    .map(|row| task_from_row(&row))
                    .map_err(|e| db_error("fetch task", e));
            }
            Err(error) => {
                let now = crate::iso_now();
                let _ = sqlx::query(
                    "UPDATE tasks SET status = 'failed', error = ?, updated_at = ? WHERE id = ?",
                )
                .bind(&error.message)
                .bind(&now)
                .bind(&id)
                .execute(&state.inner.pool)
                .await;
                return Err(error);
            }
        }
    }
    let row = sqlx::query("SELECT * FROM tasks WHERE id = ?")
        .bind(&id)
        .fetch_one(&state.inner.pool)
        .await
        .map_err(|e| db_error("fetch task", e))?;
    Ok(task_from_row(&row))
}

async fn create_task_handler(
    State(state): State<AppState>,
    Json(body): Json<Value>,
) -> Result<Response, AppError> {
    let title = body
        .get("title")
        .and_then(Value::as_str)
        .filter(|v| !v.trim().is_empty())
        .unwrap_or("子任务");
    let instruction = body
        .get("instruction")
        .and_then(Value::as_str)
        .filter(|v| !v.trim().is_empty())
        .ok_or_else(|| AppError::bad_request("INVALID_TASK", "缺少 instruction"))?;
    let task = create_subtask(
        &state,
        title,
        instruction,
        body.get("assigneeBotId")
            .or_else(|| body.get("botId"))
            .and_then(Value::as_str),
        body.get("parentSessionId").and_then(Value::as_str),
        body.get("parentRunId").and_then(Value::as_str),
        body.get("groupId").and_then(Value::as_str),
        None,
        body.get("launch").and_then(Value::as_bool).unwrap_or(true),
    )
    .await?;
    Ok((StatusCode::CREATED, Json(json!({"task": task}))).into_response())
}

async fn list_tasks_handler(
    State(state): State<AppState>,
    Query(params): Query<HashMap<String, String>>,
) -> Result<Json<Value>, AppError> {
    let parent = params.get("parentSessionId").cloned().unwrap_or_default();
    let rows = sqlx::query(
        "SELECT * FROM tasks WHERE (? = '' OR parent_session_id = ?) ORDER BY created_at DESC LIMIT 200",
    )
    .bind(&parent)
    .bind(&parent)
    .fetch_all(&state.inner.pool)
    .await
    .map_err(|e| db_error("list tasks", e))?;
    Ok(Json(json!({"tasks": rows.iter().map(task_from_row).collect::<Vec<_>>()})))
}

async fn get_task_handler(
    State(state): State<AppState>,
    Path(id): Path<String>,
) -> Result<Json<Value>, AppError> {
    let row = sqlx::query("SELECT * FROM tasks WHERE id = ?")
        .bind(&id)
        .fetch_optional(&state.inner.pool)
        .await
        .map_err(|e| db_error("get task", e))?
        .ok_or_else(|| AppError::not_found("TASK_NOT_FOUND", "任务不存在"))?;
    Ok(Json(json!({"task": task_from_row(&row)})))
}

async fn task_message_handler(
    State(state): State<AppState>,
    Path(id): Path<String>,
    Json(body): Json<Value>,
) -> Result<Json<Value>, AppError> {
    let text = body
        .get("text")
        .and_then(Value::as_str)
        .filter(|v| !v.trim().is_empty())
        .ok_or_else(|| AppError::bad_request("INVALID_TASK_MESSAGE", "缺少 text"))?;
    let row = sqlx::query("SELECT * FROM tasks WHERE id = ?")
        .bind(&id)
        .fetch_optional(&state.inner.pool)
        .await
        .map_err(|e| db_error("get task", e))?
        .ok_or_else(|| AppError::not_found("TASK_NOT_FOUND", "任务不存在"))?;
    let session_id: Option<String> = row.try_get("session_id").ok().flatten();
    let Some(session_id) = session_id else {
        return Err(AppError::bad_request("TASK_NO_SESSION", "任务尚未创建会话"));
    };
    let active: Option<String> = sqlx::query_scalar(
        "SELECT run_id FROM runs WHERE session_id = ? AND status IN ('dispatching','running') LIMIT 1",
    )
    .bind(&session_id)
    .fetch_optional(&state.inner.pool)
    .await
    .map_err(|e| db_error("check task active run", e))?;
    if active.is_some() {
        return Err(AppError::conflict("SESSION_BUSY", "任务仍在运行，请等待完成或先取消"));
    }
    let started = crate::start_run_for_session(&state, &session_id, text).await?;
    let run_id = started
        .get("runId")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string();
    let now = crate::iso_now();
    sqlx::query("UPDATE tasks SET run_id = ?, status = 'running', updated_at = ? WHERE id = ?")
        .bind(&run_id)
        .bind(&now)
        .bind(&id)
        .execute(&state.inner.pool)
        .await
        .map_err(|e| db_error("update task message run", e))?;
    ensure_task_monitor(state.clone(), id.clone(), run_id.clone()).await;
    Ok(Json(json!({"ok": true, "taskId": id, "sessionId": session_id, "runId": run_id})))
}

async fn cancel_task_handler(
    State(state): State<AppState>,
    Path(id): Path<String>,
) -> Result<Json<Value>, AppError> {
    let row = sqlx::query("SELECT * FROM tasks WHERE id = ?")
        .bind(&id)
        .fetch_optional(&state.inner.pool)
        .await
        .map_err(|e| db_error("get task", e))?
        .ok_or_else(|| AppError::not_found("TASK_NOT_FOUND", "任务不存在"))?;
    if let Some(run_id) = row.try_get::<Option<String>, _>("run_id").ok().flatten() {
        let _ = crate::cancel_run_internal(&state, &run_id).await;
    }
    let now = crate::iso_now();
    sqlx::query("UPDATE tasks SET status = 'cancelled', updated_at = ? WHERE id = ?")
        .bind(&now)
        .bind(&id)
        .execute(&state.inner.pool)
        .await
        .map_err(|e| db_error("cancel task", e))?;
    Ok(Json(json!({"ok": true, "taskId": id, "status": "cancelled"})))
}

fn plan_from_row(row: &sqlx::sqlite::SqliteRow) -> Value {
    json!({
        "id": row.try_get::<String, _>("id").unwrap_or_default(),
        "groupId": row.try_get::<String, _>("group_id").unwrap_or_default(),
        "sessionId": row.try_get::<Option<String>, _>("session_id").ok().flatten(),
        "title": row.try_get::<String, _>("title").unwrap_or_default(),
        "status": row.try_get::<String, _>("status").unwrap_or_default(),
        "maxConcurrent": row.try_get::<i64, _>("max_concurrent").unwrap_or(0),
        "timeoutSeconds": row.try_get::<i64, _>("timeout_seconds").unwrap_or(0),
        "deadlineAt": row.try_get::<Option<String>, _>("deadline_at").ok().flatten(),
        "error": row.try_get::<Option<String>, _>("error").ok().flatten(),
        "createdAt": row.try_get::<String, _>("created_at").unwrap_or_default(),
        "updatedAt": row.try_get::<String, _>("updated_at").unwrap_or_default(),
    })
}

fn group_task_from_row(row: &sqlx::sqlite::SqliteRow) -> Value {
    let deps: Value = row
        .try_get::<String, _>("depends_on")
        .ok()
        .and_then(|text| serde_json::from_str(&text).ok())
        .unwrap_or_else(|| json!([]));
    json!({
        "id": row.try_get::<String, _>("id").unwrap_or_default(),
        "planId": row.try_get::<String, _>("plan_id").unwrap_or_default(),
        "groupId": row.try_get::<String, _>("group_id").unwrap_or_default(),
        "title": row.try_get::<String, _>("title").unwrap_or_default(),
        "instruction": row.try_get::<String, _>("instruction").unwrap_or_default(),
        "assigneeBotId": row.try_get::<Option<String>, _>("assignee_bot_id").ok().flatten(),
        "status": row.try_get::<String, _>("status").unwrap_or_default(),
        "dependsOn": deps,
        "sessionId": row.try_get::<Option<String>, _>("session_id").ok().flatten(),
        "runId": row.try_get::<Option<String>, _>("run_id").ok().flatten(),
        "result": row.try_get::<Option<String>, _>("result").ok().flatten(),
        "error": row.try_get::<Option<String>, _>("error").ok().flatten(),
        "createdAt": row.try_get::<String, _>("created_at").unwrap_or_default(),
        "updatedAt": row.try_get::<String, _>("updated_at").unwrap_or_default(),
    })
}

fn build_dependency_graph(tasks: &[Value]) -> Value {
    let ids: HashSet<String> = tasks
        .iter()
        .filter_map(|task| task.get("id").and_then(Value::as_str).map(str::to_string))
        .collect();
    let mut order: Vec<String> = Vec::new();
    let mut depends_existing: HashMap<String, Vec<String>> = HashMap::new();
    let mut missing_map: HashMap<String, Vec<String>> = HashMap::new();
    let mut indegree: HashMap<String, usize> = HashMap::new();
    let mut dependents: HashMap<String, Vec<String>> = HashMap::new();
    for task in tasks {
        let Some(id) = task.get("id").and_then(Value::as_str) else {
            continue;
        };
        if id.is_empty() {
            continue;
        }
        order.push(id.to_string());
        let raw_deps = task
            .get("dependsOn")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
        let mut existing = Vec::new();
        let mut missing = Vec::new();
        for dep in raw_deps {
            let Some(dep_id) = dep.as_str() else {
                continue;
            };
            if dep_id.is_empty() {
                continue;
            }
            if ids.contains(dep_id) {
                if !existing.iter().any(|entry: &String| entry == dep_id) {
                    existing.push(dep_id.to_string());
                }
            } else if !missing.iter().any(|entry: &String| entry == dep_id) {
                missing.push(dep_id.to_string());
            }
        }
        for dep in &existing {
            dependents
                .entry(dep.clone())
                .or_default()
                .push(id.to_string());
        }
        indegree.insert(id.to_string(), existing.len());
        depends_existing.insert(id.to_string(), existing);
        missing_map.insert(id.to_string(), missing);
    }
    let mut layer_of: HashMap<String, usize> = HashMap::new();
    let mut queue: Vec<String> = order
        .iter()
        .filter(|id| indegree.get(*id).copied().unwrap_or(0) == 0)
        .cloned()
        .collect();
    let mut processed: HashSet<String> = HashSet::new();
    let mut queue_index = 0usize;
    while queue_index < queue.len() {
        let id = queue[queue_index].clone();
        queue_index += 1;
        if !processed.insert(id.clone()) {
            continue;
        }
        let current_layer = layer_of.get(&id).copied().unwrap_or(0);
        layer_of.entry(id.clone()).or_insert(current_layer);
        if let Some(children) = dependents.get(&id).cloned() {
            for child in children {
                let next_layer = current_layer + 1;
                layer_of
                    .entry(child.clone())
                    .and_modify(|layer| *layer = (*layer).max(next_layer))
                    .or_insert(next_layer);
                if let Some(count) = indegree.get_mut(&child) {
                    *count = count.saturating_sub(1);
                    if *count == 0 {
                        queue.push(child.clone());
                    }
                }
            }
        }
    }
    let cyclic_layer = layer_of
        .values()
        .copied()
        .max()
        .map(|max| max + 1)
        .unwrap_or(0);
    let mut cyclic_nodes: HashSet<String> = HashSet::new();
    for id in &order {
        if processed.contains(id) {
            continue;
        }
        cyclic_nodes.insert(id.clone());
        layer_of.insert(id.clone(), cyclic_layer);
    }
    let max_layer = layer_of.values().copied().max().unwrap_or(0);
    let mut layers: Vec<Vec<String>> = if order.is_empty() {
        Vec::new()
    } else {
        vec![Vec::new(); max_layer + 1]
    };
    for id in &order {
        if let Some(layer) = layer_of.get(id).copied() {
            if let Some(bucket) = layers.get_mut(layer) {
                bucket.push(id.clone());
            }
        }
    }
    let mut nodes = Vec::new();
    for task in tasks {
        let id = task
            .get("id")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();
        if id.is_empty() {
            continue;
        }
        let missing = missing_map.get(&id).cloned().unwrap_or_default();
        nodes.push(json!({
            "id": id,
            "title": task.get("title").and_then(Value::as_str).unwrap_or(""),
            "status": task.get("status").and_then(Value::as_str).unwrap_or("pending"),
            "assigneeBotId": task.get("assigneeBotId").cloned().unwrap_or(Value::Null),
            "runId": task.get("runId").cloned().unwrap_or(Value::Null),
            "dependsOn": depends_existing.get(&id).cloned().unwrap_or_default(),
            "missingDependencies": missing,
            "layer": layer_of.get(&id).copied().unwrap_or(0),
            "inCycle": cyclic_nodes.contains(&id),
        }));
    }
    let mut edges = Vec::new();
    for task in tasks {
        let id = task
            .get("id")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();
        if id.is_empty() {
            continue;
        }
        for dep in depends_existing.get(&id).cloned().unwrap_or_default() {
            edges.push(json!({"from": dep, "to": id}));
        }
    }
    let has_missing_dependencies = missing_map.values().any(|missing| !missing.is_empty());
    json!({
        "nodes": nodes,
        "edges": edges,
        "layers": layers,
        "hasCycle": !cyclic_nodes.is_empty(),
        "hasMissingDependencies": has_missing_dependencies,
    })
}

pub(crate) async fn session_task_values(
    pool: &SqlitePool,
    session_id: &str,
) -> Result<Vec<Value>, sqlx::Error> {
    let rows = sqlx::query(
        "SELECT * FROM tasks WHERE parent_session_id = ? ORDER BY created_at DESC, rowid DESC LIMIT 50",
    )
    .bind(session_id)
    .fetch_all(pool)
    .await?;
    Ok(rows.iter().map(task_from_row).collect())
}

pub(crate) async fn session_plan_values(
    pool: &SqlitePool,
    session_id: &str,
) -> Result<Vec<Value>, sqlx::Error> {
    let rows = sqlx::query(
        "SELECT id FROM group_plans WHERE session_id = ? ORDER BY updated_at DESC, rowid DESC LIMIT 20",
    )
    .bind(session_id)
    .fetch_all(pool)
    .await?;
    let mut plans = Vec::with_capacity(rows.len());
    for row in rows {
        let plan_id: String = row.try_get("id").unwrap_or_default();
        if let Some(plan) = get_group_plan_view(pool, &plan_id).await? {
            plans.push(plan);
        }
    }
    Ok(plans)
}

async fn get_group_plan_view(pool: &SqlitePool, plan_id: &str) -> Result<Option<Value>, sqlx::Error> {
    let Some(row) = sqlx::query("SELECT * FROM group_plans WHERE id = ?")
        .bind(plan_id)
        .fetch_optional(pool)
        .await?
    else {
        return Ok(None);
    };
    let tasks = sqlx::query("SELECT * FROM group_tasks WHERE plan_id = ? ORDER BY created_at ASC, rowid ASC")
        .bind(plan_id)
        .fetch_all(pool)
        .await?;
    let task_values: Vec<Value> = tasks.iter().map(group_task_from_row).collect();
    let graph = build_dependency_graph(&task_values);
    let mut plan = plan_from_row(&row);
    if let Some(obj) = plan.as_object_mut() {
        obj.insert("tasks".into(), json!(task_values));
        obj.insert("dependencyGraph".into(), graph);
    }
    Ok(Some(plan))
}

async fn recent_group_plans_with_tasks(
    pool: &SqlitePool,
    limit: i64,
) -> Result<Vec<Value>, sqlx::Error> {
    let rows = sqlx::query(
        "SELECT id FROM group_plans ORDER BY updated_at DESC, rowid DESC LIMIT ?",
    )
    .bind(limit)
    .fetch_all(pool)
    .await?;
    let mut plans = Vec::with_capacity(rows.len());
    for row in rows {
        let plan_id: String = row.try_get("id").unwrap_or_default();
        if let Some(plan) = get_group_plan_view(pool, &plan_id).await? {
            plans.push(plan);
        }
    }
    Ok(plans)
}

async fn list_group_plans_handler(
    State(state): State<AppState>,
) -> Result<Json<Value>, AppError> {
    let plans = recent_group_plans_with_tasks(&state.inner.pool, 100)
        .await
        .map_err(|e| db_error("list group plans", e))?;
    Ok(Json(json!({"plans": plans})))
}

async fn collaboration_overview_handler(
    State(state): State<AppState>,
) -> Result<Json<Value>, AppError> {
    let plans = recent_group_plans_with_tasks(&state.inner.pool, 20)
        .await
        .map_err(|e| db_error("collaboration plans", e))?;
    let task_rows = sqlx::query(
        "SELECT * FROM tasks ORDER BY updated_at DESC, rowid DESC LIMIT 50",
    )
    .fetch_all(&state.inner.pool)
    .await
    .map_err(|e| db_error("collaboration tasks", e))?;
    let tasks: Vec<Value> = task_rows.iter().map(task_from_row).collect();
    let bot_contact_rows = sqlx::query(
        "SELECT * FROM bot_contacts ORDER BY created_at DESC LIMIT 100",
    )
    .fetch_all(&state.inner.pool)
    .await
    .map_err(|e| db_error("collaboration bot contacts", e))?;
    let bot_contacts: Vec<Value> = bot_contact_rows.iter().map(contact_from_row).collect();
    let contact_rows = sqlx::query("SELECT * FROM contacts ORDER BY name ASC LIMIT 100")
        .fetch_all(&state.inner.pool)
        .await
        .map_err(|e| db_error("collaboration contacts", e))?;
    let contacts: Vec<Value> = contact_rows
        .iter()
        .map(contact_entry_from_row)
        .collect();
    Ok(Json(json!({
        "plans": plans,
        "tasks": tasks,
        "botContacts": bot_contacts,
        "contacts": contacts,
    })))
}

async fn create_group_plan_handler(
    State(state): State<AppState>,
    Path(group_id): Path<String>,
    Json(body): Json<Value>,
) -> Result<Response, AppError> {
    let group = crate::capabilities::get_group(&state.inner.pool, &group_id)
        .await
        .map_err(|e| db_error("get group", e))?
        .ok_or_else(|| AppError::not_found("GROUP_NOT_FOUND", "群聊不存在"))?;
    let title = body
        .get("title")
        .and_then(Value::as_str)
        .unwrap_or("协作计划");
    let steps = body
        .get("tasks")
        .and_then(Value::as_array)
        .cloned()
        .ok_or_else(|| AppError::bad_request("INVALID_GROUP_PLAN", "缺少 tasks 数组"))?;
    if steps.is_empty() {
        return Err(AppError::bad_request("INVALID_GROUP_PLAN", "tasks 不能为空"));
    }
    let plan_id = new_id("gplan");
    let now = crate::iso_now();
    let max_concurrent = match body.get("maxConcurrent") {
        None | Some(Value::Null) => 0_i64,
        Some(value) => value
            .as_i64()
            .filter(|value| (1..=50).contains(value))
            .ok_or_else(|| {
                AppError::bad_request(
                    "INVALID_GROUP_PLAN",
                    "maxConcurrent 需为 1–50 的整数（省略或 0 表示不限）",
                )
            })?,
    };
    let timeout_seconds = match body.get("timeoutSeconds") {
        None | Some(Value::Null) => 0_i64,
        Some(value) => value
            .as_i64()
            .filter(|value| (1..=86_400).contains(value))
            .ok_or_else(|| {
                AppError::bad_request(
                    "INVALID_GROUP_PLAN",
                    "timeoutSeconds 需为 1–86400 的整数（省略或 0 表示不限）",
                )
            })?,
    };
    sqlx::query(
        "INSERT INTO group_plans(id, group_id, session_id, title, status, max_concurrent, \
         timeout_seconds, created_at, updated_at) VALUES(?,?,?,?,?,?,?,?,?)",
    )
    .bind(&plan_id)
    .bind(&group.id)
    .bind(body.get("sessionId").and_then(Value::as_str))
    .bind(title)
    .bind("draft")
    .bind(max_concurrent)
    .bind(timeout_seconds)
    .bind(&now)
    .bind(&now)
    .execute(&state.inner.pool)
    .await
    .map_err(|e| db_error("create group plan", e))?;
    let mut created_ids = Vec::new();
    let mut pending_deps: Vec<(String, Vec<Value>)> = Vec::new();
    for (index, step) in steps.iter().enumerate() {
        let task_id = new_id("gtask");
        created_ids.push(task_id.clone());
        let step_title = step
            .get("title")
            .and_then(Value::as_str)
            .filter(|s| !s.trim().is_empty())
            .map(str::to_string)
            .unwrap_or_else(|| format!("任务 {}", index + 1));
        let instruction = step
            .get("instruction")
            .and_then(Value::as_str)
            .filter(|s| !s.trim().is_empty())
            .unwrap_or(title);
        let assignee = step
            .get("assigneeBotId")
            .or_else(|| step.get("botId"))
            .and_then(Value::as_str)
            .map(str::to_string)
            .or_else(|| {
                if index == 0 {
                    group.coordinator_bot_id.clone()
                } else {
                    None
                }
            });
        sqlx::query(
            "INSERT INTO group_tasks(id, plan_id, group_id, title, instruction, assignee_bot_id, \
             status, depends_on, created_at, updated_at) VALUES(?,?,?,?,?,?,'pending','[]',?,?)",
        )
        .bind(&task_id)
        .bind(&plan_id)
        .bind(&group.id)
        .bind(&step_title)
        .bind(instruction)
        .bind(&assignee)
        .bind(&now)
        .bind(&now)
        .execute(&state.inner.pool)
        .await
        .map_err(|e| db_error("create group task", e))?;
        if let Some(deps) = step.get("dependsOn").and_then(Value::as_array) {
            pending_deps.push((task_id.clone(), deps.clone()));
        }
    }
    for (task_id, deps) in pending_deps {
        let mut resolved = Vec::new();
        for dep in deps {
            if let Some(index) = dep.as_u64().and_then(|v| v.checked_sub(1)) {
                if let Some(id) = created_ids.get(index as usize) {
                    resolved.push(id.clone());
                }
            } else if let Some(dep_id) = dep.as_str() {
                resolved.push(dep_id.to_string());
            }
        }
        sqlx::query("UPDATE group_tasks SET depends_on = ? WHERE id = ?")
            .bind(serde_json::to_string(&resolved).unwrap_or_else(|_| "[]".into()))
            .bind(&task_id)
            .execute(&state.inner.pool)
            .await
            .map_err(|e| db_error("set group task deps", e))?;
    }
    let plan = get_group_plan_view(&state.inner.pool, &plan_id)
        .await
        .map_err(|e| db_error("get group plan", e))?
        .ok_or_else(|| AppError::internal())?;
    Ok((StatusCode::CREATED, Json(json!({"plan": plan}))).into_response())
}

async fn get_group_plan_handler(
    State(state): State<AppState>,
    Path(id): Path<String>,
) -> Result<Json<Value>, AppError> {
    let plan = get_group_plan_view(&state.inner.pool, &id)
        .await
        .map_err(|e| db_error("get group plan", e))?
        .ok_or_else(|| AppError::not_found("GROUP_PLAN_NOT_FOUND", "协作计划不存在"))?;
    Ok(Json(json!({"plan": plan})))
}

async fn set_group_plan_status(
    state: &AppState,
    id: &str,
    status: &str,
) -> Result<Value, AppError> {
    let now = crate::iso_now();
    let result = sqlx::query("UPDATE group_plans SET status = ?, updated_at = ? WHERE id = ?")
        .bind(status)
        .bind(&now)
        .bind(id)
        .execute(&state.inner.pool)
        .await
        .map_err(|e| db_error("update group plan status", e))?;
    if result.rows_affected() == 0 {
        return Err(AppError::not_found("GROUP_PLAN_NOT_FOUND", "协作计划不存在"));
    }
    get_group_plan_view(&state.inner.pool, id)
        .await
        .map_err(|e| db_error("get group plan", e))?
        .ok_or_else(|| AppError::internal())
}

fn group_plan_deadline_after(timeout_seconds: i64) -> Option<String> {
    if timeout_seconds > 0 {
        Some(crate::iso_seconds(
            chrono::Utc::now() + chrono::Duration::seconds(timeout_seconds),
        ))
    } else {
        None
    }
}

async fn run_group_plan_handler(
    State(state): State<AppState>,
    Path(id): Path<String>,
) -> Result<Json<Value>, AppError> {
    let row = sqlx::query(
        "SELECT timeout_seconds, deadline_at FROM group_plans WHERE id = ?",
    )
    .bind(&id)
    .fetch_optional(&state.inner.pool)
    .await
    .map_err(|e| db_error("load group plan for run", e))?
    .ok_or_else(|| AppError::not_found("GROUP_PLAN_NOT_FOUND", "协作计划不存在"))?;
    let timeout_seconds: i64 = row.try_get("timeout_seconds").unwrap_or(0);
    let existing_deadline: Option<String> =
        row.try_get("deadline_at").ok().flatten();
    let deadline_at = if timeout_seconds > 0 {
        existing_deadline.or_else(|| group_plan_deadline_after(timeout_seconds))
    } else {
        None
    };
    let now = crate::iso_now();
    sqlx::query(
        "UPDATE group_plans SET status = 'running', deadline_at = ?, error = NULL, \
         updated_at = ? WHERE id = ?",
    )
    .bind(&deadline_at)
    .bind(&now)
    .bind(&id)
    .execute(&state.inner.pool)
    .await
    .map_err(|e| db_error("run group plan", e))?;
    ensure_group_plan_monitor(state.clone(), id.clone()).await;
    let plan = get_group_plan_view(&state.inner.pool, &id)
        .await
        .map_err(|e| db_error("get group plan", e))?
        .ok_or_else(|| AppError::not_found("GROUP_PLAN_NOT_FOUND", "协作计划不存在"))?;
    Ok(Json(json!({"ok": true, "plan": plan})))
}

async fn pause_group_plan_handler(
    State(state): State<AppState>,
    Path(id): Path<String>,
) -> Result<Json<Value>, AppError> {
    let plan = set_group_plan_status(&state, &id, "paused").await?;
    Ok(Json(json!({"ok": true, "plan": plan})))
}

async fn resume_group_plan_handler(
    State(state): State<AppState>,
    Path(id): Path<String>,
) -> Result<Json<Value>, AppError> {
    let row = sqlx::query(
        "SELECT timeout_seconds, deadline_at FROM group_plans WHERE id = ?",
    )
    .bind(&id)
    .fetch_optional(&state.inner.pool)
    .await
    .map_err(|e| db_error("load group plan for resume", e))?
    .ok_or_else(|| AppError::not_found("GROUP_PLAN_NOT_FOUND", "协作计划不存在"))?;
    let timeout_seconds: i64 = row.try_get("timeout_seconds").unwrap_or(0);
    let existing_deadline: Option<String> =
        row.try_get("deadline_at").ok().flatten();
    let deadline_at = if timeout_seconds > 0 {
        existing_deadline.or_else(|| group_plan_deadline_after(timeout_seconds))
    } else {
        None
    };
    let now = crate::iso_now();
    sqlx::query(
        "UPDATE group_plans SET status = 'running', deadline_at = ?, error = NULL, \
         updated_at = ? WHERE id = ?",
    )
    .bind(&deadline_at)
    .bind(&now)
    .bind(&id)
    .execute(&state.inner.pool)
    .await
    .map_err(|e| db_error("resume group plan", e))?;
    ensure_group_plan_monitor(state.clone(), id.clone()).await;
    let plan = get_group_plan_view(&state.inner.pool, &id)
        .await
        .map_err(|e| db_error("get group plan", e))?
        .ok_or_else(|| AppError::not_found("GROUP_PLAN_NOT_FOUND", "协作计划不存在"))?;
    Ok(Json(json!({"ok": true, "plan": plan})))
}

async fn cancel_group_plan_handler(
    State(state): State<AppState>,
    Path(id): Path<String>,
) -> Result<Json<Value>, AppError> {
    let Some(row) = sqlx::query("SELECT status FROM group_plans WHERE id = ?")
        .bind(&id)
        .fetch_optional(&state.inner.pool)
        .await
        .map_err(|e| db_error("load group plan for cancel", e))?
    else {
        return Err(AppError::not_found("GROUP_PLAN_NOT_FOUND", "协作计划不存在"));
    };
    let status: String = row.try_get("status").unwrap_or_default();
    if matches!(status.as_str(), "completed" | "failed") {
        return Err(AppError::conflict(
            "GROUP_PLAN_TERMINAL",
            format!("协作计划已处于终态（{status}），无法取消"),
        ));
    }
    if status != "cancelled" {
        let now = crate::iso_now();
        let tasks = sqlx::query("SELECT id, run_id, status FROM group_tasks WHERE plan_id = ?")
            .bind(&id)
            .fetch_all(&state.inner.pool)
            .await
            .map_err(|e| db_error("list group tasks for cancel", e))?;
        for task in tasks {
            let task_status: String = task.try_get("status").unwrap_or_default();
            if task_status == "completed" {
                continue;
            }
            if let Some(run_id) = task.try_get::<Option<String>, _>("run_id").ok().flatten() {
                if !run_id.trim().is_empty() {
                    let _ = crate::cancel_run_internal(&state, &run_id).await;
                }
            }
            let task_id: String = task.try_get("id").unwrap_or_default();
            let _ = sqlx::query(
                "UPDATE group_tasks SET status = 'cancelled', error = NULL, updated_at = ? \
                 WHERE id = ? AND status != 'completed'",
            )
            .bind(&now)
            .bind(&task_id)
            .execute(&state.inner.pool)
            .await;
        }
        sqlx::query(
            "UPDATE group_plans SET status = 'cancelled', error = NULL, updated_at = ? \
             WHERE id = ?",
        )
        .bind(&now)
        .bind(&id)
        .execute(&state.inner.pool)
        .await
        .map_err(|e| db_error("cancel group plan", e))?;
        let _ = crate::approvals::record_audit(
            &state.inner.pool,
            "group_plan",
            "cancelled",
            "platform",
            None,
            None,
            None,
            None,
            json!({"planId": id}),
        )
        .await;
    }
    let plan = get_group_plan_view(&state.inner.pool, &id)
        .await
        .map_err(|e| db_error("get group plan", e))?
        .ok_or_else(|| AppError::not_found("GROUP_PLAN_NOT_FOUND", "协作计划不存在"))?;
    Ok(Json(json!({"ok": true, "plan": plan})))
}

async fn retry_group_plan_handler(
    State(state): State<AppState>,
    Path(id): Path<String>,
) -> Result<Json<Value>, AppError> {
    let Some(row) = sqlx::query(
        "SELECT status, timeout_seconds FROM group_plans WHERE id = ?",
    )
    .bind(&id)
    .fetch_optional(&state.inner.pool)
    .await
    .map_err(|e| db_error("load group plan for retry", e))?
    else {
        return Err(AppError::not_found("GROUP_PLAN_NOT_FOUND", "协作计划不存在"));
    };
    let status: String = row.try_get("status").unwrap_or_default();
    let timeout_seconds: i64 = row.try_get("timeout_seconds").unwrap_or(0);
    if !matches!(status.as_str(), "failed" | "cancelled") {
        return Err(AppError::conflict(
            "GROUP_PLAN_NOT_RETRYABLE",
            format!("仅 failed/cancelled 协作计划可重试（当前 {status}）"),
        ));
    }
    let now = crate::iso_now();
    let deadline_at = group_plan_deadline_after(timeout_seconds);
    let reset = sqlx::query(
        "UPDATE group_tasks SET status = 'pending', result = NULL, error = NULL, \
         session_id = NULL, run_id = NULL, updated_at = ? \
         WHERE plan_id = ? AND status IN ('failed','cancelled')",
    )
    .bind(&now)
    .bind(&id)
    .execute(&state.inner.pool)
    .await
    .map_err(|e| db_error("reset group tasks for retry", e))?;
    if reset.rows_affected() == 0 {
        return Err(AppError::conflict(
            "GROUP_PLAN_NOT_RETRYABLE",
            "协作计划没有可重试的失败/取消任务",
        ));
    }
    sqlx::query(
        "UPDATE group_plans SET status = 'running', error = NULL, deadline_at = ?, \
         updated_at = ? WHERE id = ?",
    )
    .bind(&deadline_at)
    .bind(&now)
    .bind(&id)
    .execute(&state.inner.pool)
    .await
    .map_err(|e| db_error("restart group plan for retry", e))?;
    let _ = crate::approvals::record_audit(
        &state.inner.pool,
        "group_plan",
        "retried",
        "platform",
        None,
        None,
        None,
        None,
        json!({"planId": id, "resetTasks": reset.rows_affected()}),
    )
    .await;
    let plan = get_group_plan_view(&state.inner.pool, &id)
        .await
        .map_err(|e| db_error("get group plan", e))?
        .ok_or_else(|| AppError::not_found("GROUP_PLAN_NOT_FOUND", "协作计划不存在"))?;
    ensure_group_plan_monitor(state.clone(), id.clone()).await;
    Ok(Json(json!({"ok": true, "plan": plan})))
}

#[derive(Clone)]
struct GroupTaskMonitorState {
    id: String,
    title: String,
    instruction: String,
    status: String,
    depends_on: Vec<String>,
    assignee_bot_id: Option<String>,
    group_id: String,
    session_id: Option<String>,
    run_id: Option<String>,
    result: Option<String>,
    error: Option<String>,
}

fn group_task_monitor_state(row: &sqlx::sqlite::SqliteRow) -> GroupTaskMonitorState {
    let depends_on: Vec<String> = row
        .try_get::<String, _>("depends_on")
        .ok()
        .and_then(|text| serde_json::from_str::<Vec<String>>(&text).ok())
        .unwrap_or_default();
    GroupTaskMonitorState {
        id: row.try_get("id").unwrap_or_default(),
        title: row.try_get("title").unwrap_or_default(),
        instruction: row.try_get("instruction").unwrap_or_default(),
        status: row.try_get("status").unwrap_or_default(),
        depends_on,
        assignee_bot_id: row.try_get("assignee_bot_id").ok().flatten(),
        group_id: row.try_get("group_id").unwrap_or_default(),
        session_id: row.try_get("session_id").ok().flatten(),
        run_id: row.try_get("run_id").ok().flatten(),
        result: row.try_get("result").ok().flatten(),
        error: row.try_get("error").ok().flatten(),
    }
}

fn orchestration_truncate(text: &str, max_chars: usize) -> String {
    if text.chars().count() <= max_chars {
        text.to_string()
    } else {
        let mut out: String = text.chars().take(max_chars).collect();
        out.push('…');
        out
    }
}

fn group_dependency_context(
    deps: &[String],
    tasks: &[GroupTaskMonitorState],
) -> String {
    let mut blocks: Vec<String> = Vec::new();
    let mut remaining = 8000usize;
    for dep_id in deps {
        let Some(task) = tasks.iter().find(|task| &task.id == dep_id) else {
            continue;
        };
        if task.status != "completed" {
            continue;
        }
        let mut body = task.result.clone().unwrap_or_default();
        if let Ok(value) = serde_json::from_str::<Value>(&body) {
            body = crate::output_to_text(&value);
        }
        let body = body.trim();
        let rendered = if body.is_empty() {
            "（无输出）".to_string()
        } else {
            orchestration_truncate(body, 2400)
        };
        let block = format!("### 上游任务「{}」\n{}", task.title, rendered);
        let chars = block.chars().count();
        if chars > remaining {
            if remaining > 80 {
                blocks.push(orchestration_truncate(&block, remaining.saturating_sub(1)));
            }
            break;
        }
        remaining -= chars;
        blocks.push(block);
    }
    if blocks.is_empty() {
        String::new()
    } else {
        format!("## 上游任务结果（供参考）\n{}", blocks.join("\n\n"))
    }
}

async fn fail_group_task(
    state: &AppState,
    task: &mut GroupTaskMonitorState,
    error: String,
) {
    let now = crate::iso_now();
    let _ = sqlx::query(
        "UPDATE group_tasks SET status = 'failed', error = ?, updated_at = ? \
         WHERE id = ? AND status IN ('pending','running','dispatched')",
    )
    .bind(&error)
    .bind(&now)
    .bind(&task.id)
    .execute(&state.inner.pool)
    .await;
    task.status = "failed".into();
    task.error = Some(error);
}

async fn expire_group_plan_timeout(
    state: &AppState,
    plan_id: &str,
    plan_title: &str,
    plan_session_id: Option<&str>,
    timeout_seconds: i64,
    deadline_at: Option<&str>,
    tasks: &mut [GroupTaskMonitorState],
) {
    let now = crate::iso_now();
    let message = format!(
        "PLAN_TIMEOUT: 群计划超过显式超时限制（timeoutSeconds={timeout_seconds}）"
    );
    for task in tasks.iter_mut() {
        if !matches!(task.status.as_str(), "pending" | "dispatched" | "running") {
            continue;
        }
        if let Some(run_id) = task.run_id.clone() {
            if !run_id.trim().is_empty() {
                let _ = crate::cancel_run_internal(state, &run_id).await;
            }
        }
        let _ = sqlx::query(
            "UPDATE group_tasks SET status = 'failed', error = ?, updated_at = ? \
             WHERE id = ? AND status IN ('pending','dispatched','running')",
        )
        .bind(&message)
        .bind(&now)
        .bind(&task.id)
        .execute(&state.inner.pool)
        .await;
        task.status = "failed".into();
        task.error = Some(message.clone());
    }
    let updated = sqlx::query(
        "UPDATE group_plans SET status = 'failed', error = ?, updated_at = ? \
         WHERE id = ? AND status IN ('running','paused')",
    )
    .bind(&message)
    .bind(&now)
    .bind(plan_id)
    .execute(&state.inner.pool)
    .await;
    if !matches!(updated, Ok(result) if result.rows_affected() > 0) {
        return;
    }
    let _ = crate::approvals::record_audit(
        &state.inner.pool,
        "group_plan",
        "timeout",
        "platform",
        plan_session_id,
        None,
        None,
        None,
        json!({
            "planId": plan_id,
            "timeoutSeconds": timeout_seconds,
            "deadlineAt": deadline_at,
            "error": message,
        }),
    )
    .await;
    let summary = format!(
        "{message}\n{}",
        group_plan_result_summary(tasks, "failed")
    );
    let label = format!("群计划「{plan_title}」已超时");
    if let Err(error) =
        notify_parent_session(state, plan_session_id, &label, &summary).await
    {
        eprintln!("群计划超时通知失败: {error}");
    }
}

async fn monitor_group_plan(state: AppState, plan_id: String) {
    loop {
        if state
            .inner
            .shutdown
            .load(std::sync::atomic::Ordering::Relaxed)
        {
            return;
        }
        let plan_row = match sqlx::query(
            "SELECT status, session_id, title, max_concurrent, timeout_seconds, deadline_at \
             FROM group_plans WHERE id = ?",
        )
        .bind(&plan_id)
        .fetch_optional(&state.inner.pool)
        .await
        {
            Ok(Some(row)) => row,
            _ => return,
        };
        let status: String = plan_row.try_get("status").unwrap_or_default();
        if matches!(status.as_str(), "completed" | "failed" | "cancelled" | "draft") {
            return;
        }
        let plan_title: String = plan_row.try_get("title").unwrap_or_default();
        let max_concurrent: i64 = plan_row.try_get("max_concurrent").unwrap_or(0);
        let timeout_seconds: i64 = plan_row.try_get("timeout_seconds").unwrap_or(0);
        let deadline_at: Option<String> = plan_row.try_get("deadline_at").ok().flatten();
        let plan_session_id: Option<String> = plan_row
            .try_get::<Option<String>, _>("session_id")
            .ok()
            .flatten()
            .filter(|value| !value.trim().is_empty());
        let mut tasks: Vec<GroupTaskMonitorState> =
            match sqlx::query("SELECT * FROM group_tasks WHERE plan_id = ? ORDER BY created_at ASC, rowid ASC")
                .bind(&plan_id)
                .fetch_all(&state.inner.pool)
                .await
            {
                Ok(rows) => rows.iter().map(group_task_monitor_state).collect(),
                Err(_) => return,
            };
        let deadline_expired = deadline_at
            .as_deref()
            .and_then(crate::parse_iso_time)
            .map(|deadline| chrono::Utc::now() >= deadline)
            .unwrap_or(false);
        if timeout_seconds > 0
            && deadline_expired
            && matches!(status.as_str(), "running" | "paused")
        {
            expire_group_plan_timeout(
                &state,
                &plan_id,
                &plan_title,
                plan_session_id.as_deref(),
                timeout_seconds,
                deadline_at.as_deref(),
                &mut tasks,
            )
            .await;
            return;
        }
        if status == "paused" {
            tokio::time::sleep(Duration::from_millis(150)).await;
            continue;
        }

        // 1. Reconcile dispatched/running tasks with their runs.
        for index in 0..tasks.len() {
            if !matches!(tasks[index].status.as_str(), "dispatched" | "running") {
                continue;
            }
            let Some(run_id) = tasks[index].run_id.clone() else {
                continue;
            };
            let run_row = sqlx::query(
                "SELECT status, output_json, error_json FROM runs WHERE run_id = ?",
            )
            .bind(&run_id)
            .fetch_optional(&state.inner.pool)
            .await;
            let Ok(Some(run_row)) = run_row else {
                continue;
            };
            let run_status: String = run_row.try_get("status").unwrap_or_else(|_| "running".into());
            if !matches!(
                run_status.as_str(),
                "completed" | "failed" | "cancelled" | "suspended"
            ) {
                continue;
            }
            let output: Option<String> = run_row.try_get("output_json").ok().flatten();
            let error: Option<String> = run_row.try_get("error_json").ok().flatten();
            let task_status = match run_status.as_str() {
                "completed" => "completed",
                "cancelled" => "cancelled",
                _ => "failed",
            };
            let now = crate::iso_now();
            let _ = sqlx::query(
                "UPDATE group_tasks SET status = ?, result = ?, error = ?, updated_at = ? WHERE id = ?",
            )
            .bind(task_status)
            .bind(&output)
            .bind(&error)
            .bind(&now)
            .bind(&tasks[index].id)
            .execute(&state.inner.pool)
            .await;
            tasks[index].status = task_status.into();
            tasks[index].result = output;
            tasks[index].error = error;
        }

        // 2. Propagate missing/failed/cancelled dependencies (transitive).
        let mut propagated = true;
        while propagated {
            propagated = false;
            for index in 0..tasks.len() {
                if tasks[index].status != "pending" {
                    continue;
                }
                let task_id = tasks[index].id.clone();
                let deps = tasks[index].depends_on.clone();
                let mut failure: Option<String> = None;
                for dep in &deps {
                    if dep == &task_id {
                        failure = Some(format!("DEPENDENCY_CYCLE: 任务依赖自身 ({dep})"));
                        break;
                    }
                    match tasks.iter().find(|task| &task.id == dep) {
                        None => {
                            failure = Some(format!("DEPENDENCY_MISSING: 上游任务不存在: {dep}"));
                            break;
                        }
                        Some(dep_task)
                            if matches!(dep_task.status.as_str(), "failed" | "cancelled") =>
                        {
                            failure = Some(format!(
                                "DEPENDENCY_FAILED: 上游任务「{}」状态为 {}",
                                dep_task.title, dep_task.status
                            ));
                            break;
                        }
                        _ => {}
                    }
                }
                if let Some(error) = failure {
                    fail_group_task(&state, &mut tasks[index], error).await;
                    propagated = true;
                }
            }
        }

        // 3. Dispatch ready pending tasks; inject completed dependency outputs.
        let mut active_count = tasks
            .iter()
            .filter(|task| matches!(task.status.as_str(), "dispatched" | "running"))
            .count();
        for index in 0..tasks.len() {
            if tasks[index].status != "pending" {
                continue;
            }
            let deps = tasks[index].depends_on.clone();
            let ready = deps.iter().all(|dep| {
                tasks
                    .iter()
                    .any(|task| &task.id == dep && task.status == "completed")
            });
            if !ready {
                continue;
            }
            if max_concurrent > 0 && active_count >= max_concurrent as usize {
                break;
            }
            let task_id = tasks[index].id.clone();
            let transition = sqlx::query(
                "UPDATE group_tasks SET status = 'running', updated_at = ? \
                 WHERE id = ? AND status = 'pending'",
            )
            .bind(crate::iso_now())
            .bind(&task_id)
            .execute(&state.inner.pool)
            .await;
            match transition {
                Ok(result) if result.rows_affected() == 0 => continue,
                Ok(_) => {}
                Err(_) => continue,
            }
            tasks[index].status = "running".into();
            let title = tasks[index].title.clone();
            let base_instruction = tasks[index].instruction.clone();
            let context = group_dependency_context(&deps, &tasks);
            let instruction = if context.is_empty() {
                base_instruction
            } else {
                format!("{}\n\n{}", base_instruction.trim_end(), context)
            };
            let group_id = tasks[index].group_id.clone();
            let group_member = crate::capabilities::get_group(&state.inner.pool, &group_id)
                .await
                .ok()
                .flatten();
            let assignee = tasks[index].assignee_bot_id.clone().or_else(|| {
                group_member.as_ref().and_then(|group| {
                    group
                        .coordinator_bot_id
                        .clone()
                        .or_else(|| group.member_ids.first().cloned())
                })
            });
            match create_subtask_session(
                &state,
                assignee.as_deref(),
                plan_session_id.as_deref(),
                &format!("群任务: {title}"),
            )
            .await
            {
                Ok((session_id, _)) => {
                    match crate::start_run_for_session(&state, &session_id, &instruction).await {
                        Ok(started) => {
                            let run_id = started
                                .get("runId")
                                .and_then(Value::as_str)
                                .unwrap_or("")
                                .to_string();
                            let _ = sqlx::query(
                                "UPDATE group_tasks SET session_id = ?, run_id = ?, status = 'dispatched', updated_at = ? WHERE id = ?",
                            )
                            .bind(&session_id)
                            .bind(&run_id)
                            .bind(crate::iso_now())
                            .bind(&task_id)
                            .execute(&state.inner.pool)
                            .await;
                            tasks[index].session_id = Some(session_id);
                            tasks[index].run_id = Some(run_id);
                            tasks[index].status = "dispatched".into();
                            active_count += 1;
                        }
                        Err(error) => {
                            fail_group_task(&state, &mut tasks[index], error.message).await;
                        }
                    }
                }
                Err(error) => {
                    fail_group_task(&state, &mut tasks[index], error.message).await;
                }
            }
        }

        // 4. If nothing is active, fail blocked pending tasks (non-self cycles).
        let has_active = tasks
            .iter()
            .any(|task| matches!(task.status.as_str(), "dispatched" | "running"));
        if !has_active {
            for index in 0..tasks.len() {
                if tasks[index].status != "pending" {
                    continue;
                }
                let deps = tasks[index].depends_on.clone();
                let has_failed_dep = deps.iter().any(|dep| {
                    tasks.iter().any(|task| {
                        &task.id == dep && matches!(task.status.as_str(), "failed" | "cancelled")
                    })
                });
                if !has_failed_dep {
                    fail_group_task(
                        &state,
                        &mut tasks[index],
                        "DEPENDENCY_CYCLE: 依赖无法满足（可能为循环依赖）".into(),
                    )
                    .await;
                }
            }
        }

        // 5. Finalize once every task is terminal.
        let all_done = tasks.iter().all(|task| {
            matches!(task.status.as_str(), "completed" | "failed" | "cancelled")
        });
        if all_done {
            let final_status = if tasks.iter().all(|task| task.status == "completed") {
                "completed"
            } else {
                "failed"
            };
            let updated = sqlx::query(
                "UPDATE group_plans SET status = ?, updated_at = ? \
                 WHERE id = ? AND status = 'running'",
            )
            .bind(final_status)
            .bind(crate::iso_now())
            .bind(&plan_id)
            .execute(&state.inner.pool)
            .await;
            if matches!(updated, Ok(result) if result.rows_affected() > 0) {
                let summary = group_plan_result_summary(&tasks, final_status);
                let status_label = if final_status == "completed" {
                    "已完成"
                } else {
                    "结束（含失败任务）"
                };
                let label = format!("群计划「{plan_title}」{status_label}");
                if let Err(error) = notify_parent_session(
                    &state,
                    plan_session_id.as_deref(),
                    &label,
                    &summary,
                )
                .await
                {
                    eprintln!("群计划结果回传失败: {error}");
                }
            }
            return;
        }
        tokio::time::sleep(Duration::from_millis(150)).await;
    }
}

// ─────────────────────────── Workspace locations & locks ───────────────────────────

async fn session_work_locations(pool: &SqlitePool, session_id: &str) -> Result<Vec<Value>, AppError> {
    let rows = sqlx::query("SELECT * FROM work_locations WHERE session_id = ? ORDER BY created_at ASC")
        .bind(session_id)
        .fetch_all(pool)
        .await
        .map_err(|e| db_error("list work locations", e))?;
    Ok(rows
        .iter()
        .map(|row| {
            json!({
                "id": row.try_get::<String, _>("id").unwrap_or_default(),
                "sessionId": row.try_get::<String, _>("session_id").unwrap_or_default(),
                "path": row.try_get::<String, _>("path").unwrap_or_default(),
                "label": row.try_get::<String, _>("label").unwrap_or_default(),
                "readOnly": row.try_get::<i64, _>("read_only").unwrap_or(0) != 0,
                "createdAt": row.try_get::<String, _>("created_at").unwrap_or_default(),
            })
        })
        .collect())
}

pub async fn work_location_paths(pool: &SqlitePool, session_id: &str) -> Vec<PathBuf> {
    sqlx::query_scalar::<_, String>("SELECT path FROM work_locations WHERE session_id = ?")
        .bind(session_id)
        .fetch_all(pool)
        .await
        .unwrap_or_default()
        .into_iter()
        .map(PathBuf::from)
        .collect()
}

async fn list_work_locations_handler(
    State(state): State<AppState>,
    Path(session_id): Path<String>,
) -> Result<Json<Value>, AppError> {
    let locations = session_work_locations(&state.inner.pool, &session_id).await?;
    Ok(Json(json!({"locations": locations})))
}

async fn add_work_location_handler(
    State(state): State<AppState>,
    Path(session_id): Path<String>,
    Json(body): Json<Value>,
) -> Result<Response, AppError> {
    let exists: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM sessions WHERE id = ?")
        .bind(&session_id)
        .fetch_one(&state.inner.pool)
        .await
        .map_err(|e| db_error("check session", e))?;
    if exists == 0 {
        return Err(AppError::not_found("SESSION_NOT_FOUND", "会话不存在"));
    }
    let raw = body
        .get("path")
        .and_then(Value::as_str)
        .filter(|v| !v.trim().is_empty())
        .ok_or_else(|| AppError::bad_request("INVALID_WORK_LOCATION", "缺少 path"))?;
    let mut path = PathBuf::from(raw);
    if path.is_relative() {
        path = state.inner.cfg.data_dir.join(path);
    }
    tokio::fs::create_dir_all(&path)
        .await
        .map_err(|e| db_error("create work location", sqlx::Error::Io(e)))?;
    let canonical = std::fs::canonicalize(&path).unwrap_or(path);
    let id = new_id("wloc");
    let now = crate::iso_now();
    let label = body.get("label").and_then(Value::as_str).unwrap_or("");
    let read_only = body.get("readOnly").and_then(Value::as_bool).unwrap_or(false);
    sqlx::query(
        "INSERT INTO work_locations(id, session_id, path, label, read_only, created_at) \
         VALUES(?,?,?,?,?,?) ON CONFLICT(session_id, path) DO UPDATE SET \
         label = excluded.label, read_only = excluded.read_only",
    )
    .bind(&id)
    .bind(&session_id)
    .bind(canonical.to_string_lossy().to_string())
    .bind(label)
    .bind(if read_only { 1_i64 } else { 0 })
    .bind(&now)
    .execute(&state.inner.pool)
    .await
    .map_err(|e| db_error("insert work location", e))?;
    let locations = session_work_locations(&state.inner.pool, &session_id).await?;
    Ok((StatusCode::CREATED, Json(json!({"locations": locations}))).into_response())
}

async fn remove_work_location_handler(
    State(state): State<AppState>,
    Path(id): Path<String>,
) -> Result<Json<Value>, AppError> {
    let result = sqlx::query("DELETE FROM work_locations WHERE id = ?")
        .bind(&id)
        .execute(&state.inner.pool)
        .await
        .map_err(|e| db_error("delete work location", e))?;
    if result.rows_affected() == 0 {
        return Err(AppError::not_found("WORK_LOCATION_NOT_FOUND", "工作位置不存在"));
    }
    Ok(Json(json!({"ok": true})))
}

fn canonical_lock_path(raw: &str, data_dir: &FsPath) -> String {
    let path = PathBuf::from(raw);
    let path = if path.is_relative() { data_dir.join(path) } else { path };
    std::fs::canonicalize(&path)
        .unwrap_or(path)
        .to_string_lossy()
        .to_string()
}

pub async fn check_folder_lock(ctx: &ToolContext, target: &FsPath) -> Result<(), Error> {
    let target_text = target.to_string_lossy().to_string();
    let locks = sqlx::query("SELECT path, session_id, expires_at FROM folder_locks")
        .fetch_all(&ctx.pool)
        .await
        .map_err(|e| crate::tools::tool_error("LOCK_CHECK_FAILED", format!("检查目录锁失败: {e}"), true))?;
    let now = crate::iso_now();
    for row in locks {
        let path: String = row.try_get("path").unwrap_or_default();
        let session_id: String = row.try_get("session_id").unwrap_or_default();
        let expires: Option<String> = row.try_get("expires_at").ok().flatten();
        if expires.as_deref().map(|e| e <= now.as_str()).unwrap_or(false) {
            continue;
        }
        if session_id != ctx.session_id && target_text.starts_with(&path) {
            return Err(crate::tools::tool_error(
                "FOLDER_LOCKED",
                format!("目标目录已被会话 {session_id} 锁定: {path}"),
                true,
            ));
        }
    }
    Ok(())
}

async fn acquire_folder_lock_handler(
    State(state): State<AppState>,
    Json(body): Json<Value>,
) -> Result<Json<Value>, AppError> {
    let session_id = body
        .get("sessionId")
        .and_then(Value::as_str)
        .filter(|v| !v.trim().is_empty())
        .ok_or_else(|| AppError::bad_request("INVALID_LOCK", "缺少 sessionId"))?;
    let raw = body
        .get("path")
        .and_then(Value::as_str)
        .filter(|v| !v.trim().is_empty())
        .ok_or_else(|| AppError::bad_request("INVALID_LOCK", "缺少 path"))?;
    let path = canonical_lock_path(raw, &state.inner.cfg.data_dir);
    let ttl = body.get("ttlSeconds").and_then(Value::as_i64).unwrap_or(3600).clamp(1, 86400);
    let now = crate::iso_now();
    let expires = crate::iso_seconds(chrono::Utc::now() + chrono::Duration::seconds(ttl));
    if let Some(row) = sqlx::query("SELECT * FROM folder_locks WHERE path = ?")
        .bind(&path)
        .fetch_optional(&state.inner.pool)
        .await
        .map_err(|e| db_error("get folder lock", e))?
    {
        let owner: String = row.try_get("session_id").unwrap_or_default();
        let existing_expires: Option<String> = row.try_get("expires_at").ok().flatten();
        let expired = existing_expires.as_deref().map(|e| e <= now.as_str()).unwrap_or(false);
        if owner != session_id && !expired {
            return Err(AppError::conflict("FOLDER_LOCKED", "目录已被其他会话锁定")
                .with_details(json!({"ownerSessionId": owner, "path": path})));
        }
        sqlx::query("UPDATE folder_locks SET session_id = ?, acquired_at = ?, expires_at = ? WHERE path = ?")
            .bind(session_id)
            .bind(&now)
            .bind(&expires)
            .bind(&path)
            .execute(&state.inner.pool)
            .await
            .map_err(|e| db_error("update folder lock", e))?;
    } else {
        sqlx::query("INSERT INTO folder_locks(path, session_id, acquired_at, expires_at) VALUES(?,?,?,?)")
            .bind(&path)
            .bind(session_id)
            .bind(&now)
            .bind(&expires)
            .execute(&state.inner.pool)
            .await
            .map_err(|e| db_error("insert folder lock", e))?;
    }
    Ok(Json(json!({"ok": true, "path": path, "sessionId": session_id, "expiresAt": expires})))
}

async fn release_folder_lock_handler(
    State(state): State<AppState>,
    Json(body): Json<Value>,
) -> Result<Json<Value>, AppError> {
    let path = match body.get("path").and_then(Value::as_str) {
        Some(raw) => canonical_lock_path(raw, &state.inner.cfg.data_dir),
        None => return Err(AppError::bad_request("INVALID_LOCK", "缺少 path")),
    };
    let session_id = body.get("sessionId").and_then(Value::as_str);
    let result = if let Some(session_id) = session_id {
        sqlx::query("DELETE FROM folder_locks WHERE path = ? AND session_id = ?")
            .bind(&path)
            .bind(session_id)
            .execute(&state.inner.pool)
            .await
    } else {
        sqlx::query("DELETE FROM folder_locks WHERE path = ?")
            .bind(&path)
            .execute(&state.inner.pool)
            .await
    }
    .map_err(|e| db_error("release folder lock", e))?;
    Ok(Json(json!({"ok": true, "released": result.rows_affected() > 0})))
}

async fn folder_lock_status_handler(
    State(state): State<AppState>,
    Query(params): Query<HashMap<String, String>>,
) -> Result<Json<Value>, AppError> {
    let session_id = params.get("sessionId").cloned().unwrap_or_default();
    let rows = sqlx::query(
        "SELECT * FROM folder_locks WHERE (? = '' OR session_id = ?) ORDER BY acquired_at DESC",
    )
    .bind(&session_id)
    .bind(&session_id)
    .fetch_all(&state.inner.pool)
    .await
    .map_err(|e| db_error("list folder locks", e))?;
    let locks: Vec<Value> = rows
        .iter()
        .map(|row| {
            json!({
                "path": row.try_get::<String, _>("path").unwrap_or_default(),
                "sessionId": row.try_get::<String, _>("session_id").unwrap_or_default(),
                "acquiredAt": row.try_get::<String, _>("acquired_at").unwrap_or_default(),
                "expiresAt": row.try_get::<Option<String>, _>("expires_at").ok().flatten(),
            })
        })
        .collect();
    Ok(Json(json!({"locks": locks})))
}

// ─────────────────────────── Auto checks ───────────────────────────

fn auto_check_from_row(row: &sqlx::sqlite::SqliteRow) -> Value {
    json!({
        "id": row.try_get::<String, _>("id").unwrap_or_default(),
        "botId": row.try_get::<Option<String>, _>("bot_id").ok().flatten(),
        "groupId": row.try_get::<Option<String>, _>("group_id").ok().flatten(),
        "sessionId": row.try_get::<Option<String>, _>("session_id").ok().flatten(),
        "title": row.try_get::<String, _>("title").unwrap_or_default(),
        "prompt": row.try_get::<String, _>("prompt").unwrap_or_default(),
        "schedule": row.try_get::<String, _>("schedule").unwrap_or_default(),
        "timezone": row.try_get::<String, _>("timezone").unwrap_or_default(),
        "enabled": row.try_get::<i64, _>("enabled").unwrap_or(0) != 0,
        "lastRunAt": row.try_get::<Option<String>, _>("last_run_at").ok().flatten(),
        "nextRunAt": row.try_get::<Option<String>, _>("next_run_at").ok().flatten(),
        "lastStatus": row.try_get::<Option<String>, _>("last_status").ok().flatten(),
        "lastError": row.try_get::<Option<String>, _>("last_error").ok().flatten(),
        "createdAt": row.try_get::<String, _>("created_at").unwrap_or_default(),
        "updatedAt": row.try_get::<String, _>("updated_at").unwrap_or_default(),
    })
}

async fn list_auto_checks_handler(State(state): State<AppState>) -> Result<Json<Value>, AppError> {
    let rows = sqlx::query("SELECT * FROM auto_checks ORDER BY created_at DESC")
        .fetch_all(&state.inner.pool)
        .await
        .map_err(|e| db_error("list auto checks", e))?;
    Ok(Json(json!({"autoChecks": rows.iter().map(auto_check_from_row).collect::<Vec<_>>()})))
}

async fn create_auto_check_handler(
    State(state): State<AppState>,
    Json(body): Json<Value>,
) -> Result<Response, AppError> {
    let title = body
        .get("title")
        .and_then(Value::as_str)
        .filter(|v| !v.trim().is_empty())
        .unwrap_or("自动检查");
    let prompt = body
        .get("prompt")
        .and_then(Value::as_str)
        .filter(|v| !v.trim().is_empty())
        .ok_or_else(|| AppError::bad_request("INVALID_AUTO_CHECK", "缺少 prompt"))?;
    let schedule = body
        .get("schedule")
        .and_then(Value::as_str)
        .filter(|v| !v.trim().is_empty())
        .ok_or_else(|| AppError::bad_request("INVALID_AUTO_CHECK", "缺少 schedule"))?;
    let timezone = body.get("timezone").and_then(Value::as_str).unwrap_or("local");
    let next_run = crate::capabilities::next_run_for_timezone(schedule, chrono::Utc::now(), timezone)
        .map_err(|message| AppError::bad_request("INVALID_AUTO_CHECK", message))?;
    let id = new_id("acheck");
    let now = crate::iso_now();
    sqlx::query(
        "INSERT INTO auto_checks(id, bot_id, group_id, session_id, title, prompt, schedule, \
         timezone, enabled, next_run_at, created_at, updated_at) VALUES(?,?,?,?,?,?,?,?,?,?,?,?)",
    )
    .bind(&id)
    .bind(body.get("botId").and_then(Value::as_str))
    .bind(body.get("groupId").and_then(Value::as_str))
    .bind(body.get("sessionId").and_then(Value::as_str))
    .bind(title)
    .bind(prompt)
    .bind(schedule)
    .bind(body.get("timezone").and_then(Value::as_str).unwrap_or("local"))
    .bind(if body.get("enabled").and_then(Value::as_bool).unwrap_or(true) { 1_i64 } else { 0 })
    .bind(&next_run)
    .bind(&now)
    .bind(&now)
    .execute(&state.inner.pool)
    .await
    .map_err(|e| db_error("create auto check", e))?;
    let row = sqlx::query("SELECT * FROM auto_checks WHERE id = ?")
        .bind(&id)
        .fetch_one(&state.inner.pool)
        .await
        .map_err(|e| db_error("fetch auto check", e))?;
    Ok((StatusCode::CREATED, Json(json!({"autoCheck": auto_check_from_row(&row)}))).into_response())
}

async fn update_auto_check_handler(
    State(state): State<AppState>,
    Path(id): Path<String>,
    Json(body): Json<Value>,
) -> Result<Json<Value>, AppError> {
    let row = sqlx::query("SELECT * FROM auto_checks WHERE id = ?")
        .bind(&id)
        .fetch_optional(&state.inner.pool)
        .await
        .map_err(|e| db_error("get auto check", e))?
        .ok_or_else(|| AppError::not_found("AUTO_CHECK_NOT_FOUND", "自动检查不存在"))?;
    let mut title: String = row.try_get("title").unwrap_or_default();
    let mut prompt: String = row.try_get("prompt").unwrap_or_default();
    let mut schedule: String = row.try_get("schedule").unwrap_or_default();
    let mut enabled: i64 = row.try_get("enabled").unwrap_or(0);
    let mut next_run: Option<String> = row.try_get("next_run_at").ok().flatten();
    if let Some(value) = body.get("title").and_then(Value::as_str) {
        title = value.to_string();
    }
    if let Some(value) = body.get("prompt").and_then(Value::as_str) {
        prompt = value.to_string();
    }
    if let Some(value) = body.get("schedule").and_then(Value::as_str) {
        schedule = value.to_string();
        next_run = crate::capabilities::next_run_for(&schedule, chrono::Utc::now())
            .map_err(|message| AppError::bad_request("INVALID_AUTO_CHECK", message))?;
    }
    if let Some(value) = body.get("enabled").and_then(Value::as_bool) {
        enabled = if value { 1 } else { 0 };
    }
    let now = crate::iso_now();
    sqlx::query(
        "UPDATE auto_checks SET title=?, prompt=?, schedule=?, enabled=?, next_run_at=?, updated_at=? WHERE id=?",
    )
    .bind(&title)
    .bind(&prompt)
    .bind(&schedule)
    .bind(enabled)
    .bind(&next_run)
    .bind(&now)
    .bind(&id)
    .execute(&state.inner.pool)
    .await
    .map_err(|e| db_error("update auto check", e))?;
    let row = sqlx::query("SELECT * FROM auto_checks WHERE id = ?")
        .bind(&id)
        .fetch_one(&state.inner.pool)
        .await
        .map_err(|e| db_error("fetch auto check", e))?;
    Ok(Json(json!({"autoCheck": auto_check_from_row(&row)})))
}

async fn delete_auto_check_handler(
    State(state): State<AppState>,
    Path(id): Path<String>,
) -> Result<Json<Value>, AppError> {
    let result = sqlx::query("DELETE FROM auto_checks WHERE id = ?")
        .bind(&id)
        .execute(&state.inner.pool)
        .await
        .map_err(|e| db_error("delete auto check", e))?;
    if result.rows_affected() == 0 {
        return Err(AppError::not_found("AUTO_CHECK_NOT_FOUND", "自动检查不存在"));
    }
    Ok(Json(json!({"ok": true})))
}

async fn run_auto_check_once(state: &AppState, id: &str) -> Result<Value, AppError> {
    let row = sqlx::query("SELECT * FROM auto_checks WHERE id = ?")
        .bind(id)
        .fetch_optional(&state.inner.pool)
        .await
        .map_err(|e| db_error("get auto check", e))?
        .ok_or_else(|| AppError::not_found("AUTO_CHECK_NOT_FOUND", "自动检查不存在"))?;
    let prompt: String = row.try_get("prompt").unwrap_or_default();
    let schedule: String = row.try_get("schedule").unwrap_or_default();
    let title: String = row.try_get("title").unwrap_or_default();
    let mut session_id: Option<String> = row.try_get("session_id").ok().flatten();
    let bot_id: Option<String> = row.try_get("bot_id").ok().flatten();
    let group_id: Option<String> = row.try_get("group_id").ok().flatten();
    if session_id.is_none() {
        let new_session_id = new_id("sess");
        let workdir = state.inner.cfg.data_dir.join("workspaces").join(&new_session_id);
        tokio::fs::create_dir_all(&workdir)
            .await
            .map_err(|e| db_error("create auto check workdir", sqlx::Error::Io(e)))?;
        let now = crate::iso_now();
        sqlx::query(
            "INSERT INTO sessions(id, title, bot_id, group_id, kind, workdir, created_at, updated_at) \
             VALUES(?,?,?,?,?,?,?,?)",
        )
        .bind(&new_session_id)
        .bind(format!("自动检查: {title}"))
        .bind(&bot_id)
        .bind(&group_id)
        .bind(if group_id.is_some() { "group" } else { "chat" })
        .bind(workdir.to_string_lossy().to_string())
        .bind(&now)
        .bind(&now)
        .execute(&state.inner.pool)
        .await
        .map_err(|e| db_error("create auto check session", e))?;
        sqlx::query("UPDATE auto_checks SET session_id = ? WHERE id = ?")
            .bind(&new_session_id)
            .bind(id)
            .execute(&state.inner.pool)
            .await
            .map_err(|e| db_error("link auto check session", e))?;
        session_id = Some(new_session_id);
    }
    let sid = session_id.unwrap_or_default();
    let timezone: String = row.try_get("timezone").unwrap_or_else(|_| "local".into());
    let started = crate::start_run_for_session(state, &sid, &prompt).await;
    let now = crate::iso_now();
    let next_run = crate::capabilities::next_run_for_timezone(&schedule, chrono::Utc::now(), &timezone).ok().flatten();
    let (status, error_text) = match &started {
        Ok(_) => ("dispatched", None),
        Err(error) => ("failed", Some(error.message.clone())),
    };
    sqlx::query(
        "UPDATE auto_checks SET last_run_at=?, last_status=?, last_error=?, next_run_at=?, updated_at=? WHERE id=?",
    )
    .bind(&now)
    .bind(status)
    .bind(&error_text)
    .bind(&next_run)
    .bind(&now)
    .bind(id)
    .execute(&state.inner.pool)
    .await
    .map_err(|e| db_error("update auto check run", e))?;
    started
}

async fn run_auto_check_handler(
    State(state): State<AppState>,
    Path(id): Path<String>,
) -> Result<Json<Value>, AppError> {
    let started = run_auto_check_once(&state, &id).await?;
    Ok(Json(json!({"ok": true, "started": started})))
}

// ─────────────────────────── Media / ComfyUI ───────────────────────────

async fn comfyui_submit(
    state: &AppState,
    ctx: Option<&ToolContext>,
    workflow: &Value,
    endpoint: &str,
) -> Result<(String, String), AppError> {
    let http = match ctx {
        Some(ctx) => ctx.http.clone(),
        None => state.inner.http.clone(),
    };
    let url = format!("{}/prompt", endpoint.trim_end_matches('/'));
    let response = http
        .post(&url)
        .timeout(Duration::from_secs(30))
        .json(&json!({"prompt": workflow, "client_id": "pibot-platformd"}))
        .send()
        .await
        .map_err(|e| AppError::new(StatusCode::BAD_GATEWAY, "COMFYUI_UNREACHABLE", format!("ComfyUI 不可达: {e}")))?;
    if !response.status().is_success() {
        return Err(AppError::new(
            StatusCode::BAD_GATEWAY,
            "COMFYUI_HTTP_ERROR",
            format!("ComfyUI 返回 HTTP {}", response.status()),
        ));
    }
    let body: Value = response.json().await.unwrap_or_else(|_| json!({}));
    let prompt_id = body
        .get("prompt_id")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string();
    if prompt_id.is_empty() {
        return Err(AppError::new(
            StatusCode::BAD_GATEWAY,
            "COMFYUI_INVALID_RESPONSE",
            "ComfyUI 未返回 prompt_id",
        ));
    }
    Ok((prompt_id, endpoint.to_string()))
}

async fn comfyui_poll(
    http: &reqwest::Client,
    endpoint: &str,
    prompt_id: &str,
) -> Result<Option<Value>, AppError> {
    let url = format!("{}/history/{}", endpoint.trim_end_matches('/'), prompt_id);
    let response = http
        .get(&url)
        .timeout(Duration::from_secs(15))
        .send()
        .await
        .map_err(|e| AppError::new(StatusCode::BAD_GATEWAY, "COMFYUI_UNREACHABLE", format!("ComfyUI 不可达: {e}")))?;
    if !response.status().is_success() {
        return Ok(None);
    }
    let body: Value = response.json().await.unwrap_or_else(|_| json!({}));
    let entry = body.get(prompt_id).cloned().or_else(|| {
        body.as_object()
            .and_then(|obj| obj.values().next().cloned())
    });
    let Some(entry) = entry else {
        return Ok(None);
    };
    let outputs = entry.get("outputs").unwrap_or(&Value::Null);
    let mut images = Vec::new();
    if let Some(map) = outputs.as_object() {
        for node_output in map.values() {
            for key in ["images", "gifs", "videos"] {
                if let Some(items) = node_output.get(key).and_then(Value::as_array) {
                    for item in items {
                        if let Some(filename) = item.get("filename").and_then(Value::as_str) {
                            images.push(json!({
                                "filename": filename,
                                "subfolder": item.get("subfolder").and_then(Value::as_str).unwrap_or(""),
                                "type": item.get("type").and_then(Value::as_str).unwrap_or("output"),
                            }));
                        }
                    }
                }
            }
        }
    }
    if images.is_empty() {
        return Ok(None);
    }
    Ok(Some(json!({"outputs": outputs, "files": images})))
}

async fn comfyui_execute(
    state: &AppState,
    ctx: &ToolContext,
    workflow: &Value,
    endpoint: Option<&str>,
    wait: bool,
    timeout_seconds: u64,
) -> Result<Value, AppError> {
    let endpoint = endpoint
        .map(str::to_string)
        .or_else(|| std::env::var("PIBOT_COMFYUI_ENDPOINT").ok())
        .filter(|v| !v.trim().is_empty())
        .ok_or_else(|| AppError::bad_request("COMFYUI_NOT_CONFIGURED", "未配置 ComfyUI endpoint"))?;
    let (prompt_id, endpoint) = comfyui_submit(state, Some(ctx), workflow, &endpoint).await?;
    let job_id = new_id("mjob");
    let now = crate::iso_now();
    sqlx::query(
        "INSERT INTO media_jobs(id, session_id, kind, endpoint, prompt_id, status, result_json, created_at, updated_at) \
         VALUES(?,?,'comfyui',?,?,'submitted','{}',?,?)",
    )
    .bind(&job_id)
    .bind(&ctx.session_id)
    .bind(&endpoint)
    .bind(&prompt_id)
    .bind(&now)
    .bind(&now)
    .execute(&state.inner.pool)
    .await
    .map_err(|e| db_error("insert media job", e))?;
    if !wait {
        return Ok(json!({"ok": true, "jobId": job_id, "promptId": prompt_id, "status": "submitted"}));
    }
    let deadline = tokio::time::Instant::now() + Duration::from_secs(timeout_seconds.clamp(1, 120));
    loop {
        if let Some(result) = comfyui_poll(&ctx.http, &endpoint, &prompt_id).await? {
            let mut saved = Vec::new();
            for file in result.get("files").and_then(Value::as_array).cloned().unwrap_or_default() {
                let filename = file.get("filename").and_then(Value::as_str).unwrap_or("");
                let subfolder = file.get("subfolder").and_then(Value::as_str).unwrap_or("");
                let kind = file.get("type").and_then(Value::as_str).unwrap_or("output");
                let url = format!(
                    "{}/view?filename={}&subfolder={}&type={}",
                    endpoint.trim_end_matches('/'),
                    urlencode_simple(filename),
                    urlencode_simple(subfolder),
                    urlencode_simple(kind)
                );
                if let Ok(response) = ctx.http.get(&url).timeout(Duration::from_secs(30)).send().await {
                    if response.status().is_success() {
                        if let Ok(bytes) = response.bytes().await {
                            let safe = filename.replace('/', "_");
                            let path = ctx.workdir.join(format!("comfyui-{}-{}", prompt_id, safe));
                            if let Ok(()) = tokio::fs::write(&path, &bytes).await {
                                saved.push(json!({"path": path.to_string_lossy(), "bytes": bytes.len()}));
                            }
                        }
                    }
                }
            }
            let result_json = serde_json::to_string(&result).unwrap_or_else(|_| "{}".into());
            sqlx::query("UPDATE media_jobs SET status='completed', result_json=?, updated_at=? WHERE id=?")
                .bind(&result_json)
                .bind(crate::iso_now())
                .bind(&job_id)
                .execute(&state.inner.pool)
                .await
                .map_err(|e| db_error("complete media job", e))?;
            return Ok(json!({
                "ok": true,
                "jobId": job_id,
                "promptId": prompt_id,
                "status": "completed",
                "files": result.get("files"),
                "saved": saved
            }));
        }
        if tokio::time::Instant::now() >= deadline {
            sqlx::query("UPDATE media_jobs SET status='timeout', updated_at=? WHERE id=?")
                .bind(crate::iso_now())
                .bind(&job_id)
                .execute(&state.inner.pool)
                .await
                .ok();
            return Ok(json!({
                "ok": false,
                "jobId": job_id,
                "promptId": prompt_id,
                "status": "timeout"
            }));
        }
        tokio::time::sleep(Duration::from_millis(200)).await;
    }
}

fn urlencode_simple(value: &str) -> String {
    let mut out = String::new();
    for byte in value.as_bytes() {
        if byte.is_ascii_alphanumeric() || matches!(*byte, b'-' | b'_' | b'.' | b'~') {
            out.push(*byte as char);
        } else {
            out.push_str(&format!("%{byte:02X}"));
        }
    }
    out
}

async fn media_job_status_handler(
    State(state): State<AppState>,
    Path(id): Path<String>,
) -> Result<Json<Value>, AppError> {
    let row = sqlx::query("SELECT * FROM media_jobs WHERE id = ?")
        .bind(&id)
        .fetch_optional(&state.inner.pool)
        .await
        .map_err(|e| db_error("get media job", e))?
        .ok_or_else(|| AppError::not_found("MEDIA_JOB_NOT_FOUND", "媒体任务不存在"))?;
    let status: String = row.try_get("status").unwrap_or_default();
    let prompt_id: Option<String> = row.try_get("prompt_id").ok().flatten();
    let endpoint: String = row.try_get("endpoint").unwrap_or_default();
    if status == "submitted" {
        if let Some(prompt_id) = prompt_id.as_deref() {
            if let Some(result) = comfyui_poll(&state.inner.http, &endpoint, prompt_id).await? {
                let result_json = serde_json::to_string(&result).unwrap_or_else(|_| "{}".into());
                sqlx::query("UPDATE media_jobs SET status='completed', result_json=?, updated_at=? WHERE id=?")
                    .bind(&result_json)
                    .bind(crate::iso_now())
                    .bind(&id)
                    .execute(&state.inner.pool)
                    .await
                    .map_err(|e| db_error("update media job", e))?;
            }
        }
    }
    let row = sqlx::query("SELECT * FROM media_jobs WHERE id = ?")
        .bind(&id)
        .fetch_one(&state.inner.pool)
        .await
        .map_err(|e| db_error("refresh media job", e))?;
    Ok(Json(json!({
        "job": {
            "id": row.try_get::<String, _>("id").unwrap_or_default(),
            "sessionId": row.try_get::<String, _>("session_id").unwrap_or_default(),
            "kind": row.try_get::<String, _>("kind").unwrap_or_default(),
            "promptId": row.try_get::<Option<String>, _>("prompt_id").ok().flatten(),
            "status": row.try_get::<String, _>("status").unwrap_or_default(),
            "result": row.try_get::<String, _>("result_json").ok().and_then(|t| serde_json::from_str::<Value>(&t).ok()),
            "createdAt": row.try_get::<String, _>("created_at").unwrap_or_default(),
        }
    })))
}

// ─────────────────────────── Plugins ───────────────────────────

fn read_plugin_package(body: &Value) -> Result<(Value, Value, Vec<Value>), AppError> {
    if let Some(path) = body.get("path").and_then(Value::as_str).filter(|p| !p.trim().is_empty()) {
        let root = PathBuf::from(path);
        if !root.is_dir() {
            return Err(AppError::bad_request("INVALID_PLUGIN", format!("插件目录不存在: {path}")));
        }
        let manifest_path = root.join(".claude-plugin/plugin.json");
        let manifest_path = if manifest_path.exists() {
            manifest_path
        } else {
            root.join("plugin.json")
        };
        let manifest: Value = std::fs::read_to_string(&manifest_path)
            .map_err(|e| AppError::bad_request("INVALID_PLUGIN", format!("读取 plugin.json 失败: {e}")))?
            .parse::<Value>()
            .map_err(|e| AppError::bad_request("INVALID_PLUGIN", format!("解析 plugin.json 失败: {e}")))?;
        let mcp_path = root.join(".mcp.json");
        let mcp: Value = std::fs::read_to_string(&mcp_path)
            .ok()
            .and_then(|text| serde_json::from_str(&text).ok())
            .unwrap_or_else(|| json!({}));
        let mut skills = Vec::new();
        let skills_dir = root.join("skills");
        if let Ok(entries) = std::fs::read_dir(&skills_dir) {
            let mut dirs: Vec<_> = entries.flatten().map(|entry| entry.path()).collect();
            dirs.sort();
            for dir in dirs {
                if !dir.is_dir() {
                    continue;
                }
                let skill_md = dir.join("SKILL.md");
                let Ok(content) = std::fs::read_to_string(&skill_md) else {
                    continue;
                };
                let (fm_name, fm_desc) = crate::capabilities::parse_skill_front_matter(&content);
                let name = fm_name.unwrap_or_else(|| {
                    dir.file_name()
                        .map(|s| s.to_string_lossy().to_string())
                        .unwrap_or_else(|| "skill".into())
                });
                let mut files = Vec::new();
                let mut entrypoint = None;
                if let Ok(children) = std::fs::read_dir(&dir) {
                    for child in children.flatten() {
                        let path = child.path();
                        if path.is_file() && path.file_name().map(|n| n != "SKILL.md").unwrap_or(true) {
                            if let Ok(bytes) = std::fs::read(&path) {
                                if let Ok(text) = String::from_utf8(bytes) {
                                    let rel = path
                                        .file_name()
                                        .map(|n| n.to_string_lossy().to_string())
                                        .unwrap_or_default();
                                    #[cfg(unix)]
                                    let executable = {
                                        use std::os::unix::fs::PermissionsExt;
                                        std::fs::metadata(&path)
                                            .map(|m| m.permissions().mode() & 0o111 != 0)
                                            .unwrap_or(false)
                                    };
                                    #[cfg(not(unix))]
                                    let executable = false;
                                    if executable && entrypoint.is_none() {
                                        entrypoint = Some(rel.clone());
                                    }
                                    files.push(json!({"path": rel, "content": text, "executable": executable}));
                                }
                            }
                        }
                    }
                }
                skills.push(json!({
                    "name": name,
                    "description": fm_desc.unwrap_or_default(),
                    "content": content,
                    "files": files,
                    "entrypoint": entrypoint,
                }));
            }
        }
        Ok((manifest, mcp, skills))
    } else {
        let manifest = body.get("manifest").cloned().unwrap_or_else(|| json!({}));
        let mcp = body
            .get("mcpServers")
            .cloned()
            .or_else(|| body.get("mcp").cloned())
            .unwrap_or_else(|| json!({}));
        let skills = body
            .get("skills")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
        Ok((manifest, mcp, skills))
    }
}

async fn install_plugin_package(
    state: &AppState,
    body: &Value,
    update_id: Option<&str>,
) -> Result<Value, AppError> {
    let (manifest, mcp_group, skills_group) = read_plugin_package(body)?;
    let name = manifest
        .get("name")
        .and_then(Value::as_str)
        .filter(|v| !v.trim().is_empty())
        .ok_or_else(|| AppError::bad_request("INVALID_PLUGIN", "插件 manifest 缺少 name"))?;
    let version = manifest
        .get("version")
        .and_then(Value::as_str)
        .unwrap_or("0.0.0");
    let description = manifest.get("description").and_then(Value::as_str).unwrap_or("");
    let plugin_id = if let Some(id) = update_id {
        id.to_string()
    } else {
        let existing: Option<String> = sqlx::query_scalar("SELECT id FROM plugins WHERE name = ?")
            .bind(name)
            .fetch_optional(&state.inner.pool)
            .await
            .map_err(|e| db_error("find plugin by name", e))?;
        existing.unwrap_or_else(|| new_id("plugin"))
    };
    if let Some(old_id) = update_id {
        let _ = uninstall_plugin_resources(state, old_id).await;
    }
    let now = crate::iso_now();
    sqlx::query(
        "INSERT INTO plugins(id, name, version, description, install_dir, manifest_json, mcp_json, \
         skills_json, enabled, created_at, updated_at) VALUES(?,?,?,?,?,?,'[]','[]',1,?,?) \
         ON CONFLICT(id) DO UPDATE SET name=excluded.name, version=excluded.version, \
         description=excluded.description, install_dir=excluded.install_dir, \
         manifest_json=excluded.manifest_json, updated_at=excluded.updated_at",
    )
    .bind(&plugin_id)
    .bind(name)
    .bind(version)
    .bind(description)
    .bind(body.get("path").and_then(Value::as_str).unwrap_or(""))
    .bind(serde_json::to_string(&manifest).unwrap_or_else(|_| "{}".into()))
    .bind(&now)
    .bind(&now)
    .execute(&state.inner.pool)
    .await
    .map_err(|e| db_error("insert plugin", e))?;
    let mut created_mcp = Vec::new();
    if let Some(servers) = mcp_group
        .get("mcpServers")
        .cloned()
        .unwrap_or_else(|| mcp_group.clone())
        .as_object()
        .cloned()
    {
        for (server_name, config) in servers {
            let mcp_id = new_id("mcp");
            let command = config.get("command").and_then(Value::as_str).unwrap_or("").to_string();
            let args = config.get("args").cloned().unwrap_or_else(|| json!([]));
            let env = config.get("env").cloned().unwrap_or_else(|| json!({}));
            let transport = config
                .get("transport")
                .or_else(|| config.get("type"))
                .and_then(Value::as_str)
                .unwrap_or_else(|| if config.get("url").is_some() { "http" } else { "stdio" });
            let url = config.get("url").and_then(Value::as_str);
            let sandbox_flag = config.get("sandbox").and_then(Value::as_bool).unwrap_or(false);
            let auto_approve = config.get("autoApprove").and_then(Value::as_bool).unwrap_or(false);
            sqlx::query(
                "INSERT INTO mcp_servers(id, name, command, args, env, auto_approve, enabled, \
                 transport, url, sandbox, created_at, updated_at) VALUES(?,?,?,?,?,?,1,?,?,?,?,?)",
            )
            .bind(&mcp_id)
            .bind(format!("{name}:{server_name}"))
            .bind(command)
            .bind(serde_json::to_string(&args).unwrap_or_else(|_| "[]".into()))
            .bind(serde_json::to_string(&env).unwrap_or_else(|_| "{}".into()))
            .bind(if auto_approve { 1_i64 } else { 0 })
            .bind(transport)
            .bind(url)
            .bind(if sandbox_flag { 1_i64 } else { 0 })
            .bind(&now)
            .bind(&now)
            .execute(&state.inner.pool)
            .await
            .map_err(|e| db_error("insert plugin mcp server", e))?;
            created_mcp.push(mcp_id);
        }
    }
    let mut created_skills = Vec::new();
    for skill in &skills_group {
        let skill_name = skill
            .get("name")
            .and_then(Value::as_str)
            .unwrap_or("plugin-skill");
        let content = skill.get("content").and_then(Value::as_str).unwrap_or("");
        let input = crate::capabilities::SkillInput {
            name: Some(skill_name.to_string()),
            description: skill.get("description").and_then(Value::as_str).map(str::to_string),
            content: Some(content.to_string()),
            source: Some(format!("plugin:{name}")),
            enabled: Some(true),
        };
        let created = crate::capabilities::create_skill(&state.inner.pool, &input)
            .await
            .map_err(|e| db_error("create plugin skill", e))?;
        let files = skill
            .get("files")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
        let entrypoint = skill.get("entrypoint").and_then(Value::as_str);
        if !files.is_empty() || entrypoint.is_some() {
            let _ = set_skill_files(&state.inner.pool, &created.id, &files, entrypoint).await;
        }
        created_skills.push(created.id);
    }
    let full = json!({"manifest": manifest, "mcpServers": mcp_group, "skills": skills_group});
    sqlx::query(
        "UPDATE plugins SET manifest_json = ?, mcp_json = ?, skills_json = ?, updated_at = ? WHERE id = ?",
    )
    .bind(serde_json::to_string(&full).unwrap_or_else(|_| "{}".into()))
    .bind(serde_json::to_string(&created_mcp).unwrap_or_else(|_| "[]".into()))
    .bind(serde_json::to_string(&created_skills).unwrap_or_else(|_| "[]".into()))
    .bind(&now)
    .bind(&plugin_id)
    .execute(&state.inner.pool)
    .await
    .map_err(|e| db_error("update plugin resources", e))?;
    get_plugin_view(&state.inner.pool, &plugin_id)
        .await
        .map_err(|e| db_error("get plugin", e))?
        .ok_or_else(|| AppError::internal())
}

fn plugin_from_row(row: &sqlx::sqlite::SqliteRow) -> Value {
    let parse = |col: &str| -> Value {
        row.try_get::<String, _>(col)
            .ok()
            .and_then(|text| serde_json::from_str(&text).ok())
            .unwrap_or(Value::Null)
    };
    json!({
        "id": row.try_get::<String, _>("id").unwrap_or_default(),
        "name": row.try_get::<String, _>("name").unwrap_or_default(),
        "version": row.try_get::<String, _>("version").unwrap_or_default(),
        "description": row.try_get::<String, _>("description").unwrap_or_default(),
        "installDir": row.try_get::<String, _>("install_dir").unwrap_or_default(),
        "manifest": parse("manifest_json"),
        "mcpServerIds": parse("mcp_json"),
        "skillIds": parse("skills_json"),
        "enabled": row.try_get::<i64, _>("enabled").unwrap_or(0) != 0,
        "createdAt": row.try_get::<String, _>("created_at").unwrap_or_default(),
        "updatedAt": row.try_get::<String, _>("updated_at").unwrap_or_default(),
    })
}

async fn get_plugin_view(pool: &SqlitePool, id: &str) -> Result<Option<Value>, sqlx::Error> {
    let row = sqlx::query("SELECT * FROM plugins WHERE id = ?")
        .bind(id)
        .fetch_optional(pool)
        .await?;
    Ok(row.as_ref().map(plugin_from_row))
}

async fn uninstall_plugin_resources(state: &AppState, id: &str) -> Result<(), AppError> {
    let row = sqlx::query("SELECT mcp_json, skills_json FROM plugins WHERE id = ?")
        .bind(id)
        .fetch_optional(&state.inner.pool)
        .await
        .map_err(|e| db_error("load plugin resources", e))?;
    if let Some(row) = row {
        let mcp_ids: Vec<String> = row
            .try_get::<String, _>("mcp_json")
            .ok()
            .and_then(|text| serde_json::from_str(&text).ok())
            .unwrap_or_default();
        let skill_ids: Vec<String> = row
            .try_get::<String, _>("skills_json")
            .ok()
            .and_then(|text| serde_json::from_str(&text).ok())
            .unwrap_or_default();
        for mcp_id in mcp_ids {
            let _ = sqlx::query("DELETE FROM mcp_servers WHERE id = ?")
                .bind(mcp_id)
                .execute(&state.inner.pool)
                .await;
        }
        for skill_id in skill_ids {
            let _ = sqlx::query("DELETE FROM skill_files WHERE skill_id = ?")
                .bind(&skill_id)
                .execute(&state.inner.pool)
                .await;
            let _ = sqlx::query("DELETE FROM skills WHERE id = ?")
                .bind(&skill_id)
                .execute(&state.inner.pool)
                .await;
        }
    }
    Ok(())
}

async fn list_plugins_handler(State(state): State<AppState>) -> Result<Json<Value>, AppError> {
    let rows = sqlx::query("SELECT * FROM plugins ORDER BY name ASC")
        .fetch_all(&state.inner.pool)
        .await
        .map_err(|e| db_error("list plugins", e))?;
    Ok(Json(json!({"plugins": rows.iter().map(plugin_from_row).collect::<Vec<_>>()})))
}

async fn install_plugin_handler(
    State(state): State<AppState>,
    Json(body): Json<Value>,
) -> Result<Response, AppError> {
    let plugin = install_plugin_package(&state, &body, None).await?;
    Ok((StatusCode::CREATED, Json(json!({"plugin": plugin}))).into_response())
}

async fn update_plugin_handler(
    State(state): State<AppState>,
    Path(id): Path<String>,
    Json(body): Json<Value>,
) -> Result<Json<Value>, AppError> {
    let plugin = install_plugin_package(&state, &body, Some(&id)).await?;
    Ok(Json(json!({"plugin": plugin})))
}

async fn set_plugin_enabled(
    state: &AppState,
    id: &str,
    enabled: bool,
) -> Result<Value, AppError> {
    let row = sqlx::query("SELECT mcp_json, skills_json FROM plugins WHERE id = ?")
        .bind(id)
        .fetch_optional(&state.inner.pool)
        .await
        .map_err(|e| db_error("load plugin", e))?
        .ok_or_else(|| AppError::not_found("PLUGIN_NOT_FOUND", "插件不存在"))?;
    let mcp_ids: Vec<String> = row
        .try_get::<String, _>("mcp_json")
        .ok()
        .and_then(|text| serde_json::from_str(&text).ok())
        .unwrap_or_default();
    let skill_ids: Vec<String> = row
        .try_get::<String, _>("skills_json")
        .ok()
        .and_then(|text| serde_json::from_str(&text).ok())
        .unwrap_or_default();
    let flag = if enabled { 1_i64 } else { 0 };
    for mcp_id in mcp_ids {
        let _ = sqlx::query("UPDATE mcp_servers SET enabled = ?, updated_at = ? WHERE id = ?")
            .bind(flag)
            .bind(crate::iso_now())
            .bind(mcp_id)
            .execute(&state.inner.pool)
            .await;
    }
    for skill_id in skill_ids {
        let _ = sqlx::query("UPDATE skills SET enabled = ?, updated_at = ? WHERE id = ?")
            .bind(flag)
            .bind(crate::iso_now())
            .bind(skill_id)
            .execute(&state.inner.pool)
            .await;
    }
    sqlx::query("UPDATE plugins SET enabled = ?, updated_at = ? WHERE id = ?")
        .bind(flag)
        .bind(crate::iso_now())
        .bind(id)
        .execute(&state.inner.pool)
        .await
        .map_err(|e| db_error("update plugin enabled", e))?;
    get_plugin_view(&state.inner.pool, id)
        .await
        .map_err(|e| db_error("get plugin", e))?
        .ok_or_else(|| AppError::internal())
}

async fn enable_plugin_handler(
    State(state): State<AppState>,
    Path(id): Path<String>,
) -> Result<Json<Value>, AppError> {
    Ok(Json(json!({"plugin": set_plugin_enabled(&state, &id, true).await?})))
}

async fn disable_plugin_handler(
    State(state): State<AppState>,
    Path(id): Path<String>,
) -> Result<Json<Value>, AppError> {
    Ok(Json(json!({"plugin": set_plugin_enabled(&state, &id, false).await?})))
}

async fn delete_plugin_handler(
    State(state): State<AppState>,
    Path(id): Path<String>,
) -> Result<Json<Value>, AppError> {
    uninstall_plugin_resources(&state, &id).await?;
    let result = sqlx::query("DELETE FROM plugins WHERE id = ?")
        .bind(&id)
        .execute(&state.inner.pool)
        .await
        .map_err(|e| db_error("delete plugin", e))?;
    if result.rows_affected() == 0 {
        return Err(AppError::not_found("PLUGIN_NOT_FOUND", "插件不存在"));
    }
    Ok(Json(json!({"ok": true})))
}

// ─────────────────────────── Connectors / calendar / contacts ───────────────────────────

async fn list_connectors_handler(State(state): State<AppState>) -> Result<Json<Value>, AppError> {
    let rows = sqlx::query("SELECT * FROM connectors ORDER BY name ASC")
        .fetch_all(&state.inner.pool)
        .await
        .map_err(|e| db_error("list connectors", e))?;
    let connectors: Vec<Value> = rows
        .iter()
        .map(|row| {
            json!({
                "id": row.try_get::<String, _>("id").unwrap_or_default(),
                "name": row.try_get::<String, _>("name").unwrap_or_default(),
                "kind": row.try_get::<String, _>("kind").unwrap_or_default(),
                "endpoint": row.try_get::<String, _>("endpoint").unwrap_or_default(),
                "tokenEnv": row.try_get::<Option<String>, _>("token_env").ok().flatten(),
                "enabled": row.try_get::<i64, _>("enabled").unwrap_or(0) != 0,
                "config": row.try_get::<String, _>("config_json").ok().and_then(|t| serde_json::from_str::<Value>(&t).ok()),
                "createdAt": row.try_get::<String, _>("created_at").unwrap_or_default(),
            })
        })
        .collect();
    Ok(Json(json!({"connectors": connectors})))
}

async fn create_connector_handler(
    State(state): State<AppState>,
    Json(body): Json<Value>,
) -> Result<Response, AppError> {
    let name = body
        .get("name")
        .and_then(Value::as_str)
        .filter(|v| !v.trim().is_empty())
        .ok_or_else(|| AppError::bad_request("INVALID_CONNECTOR", "缺少 name"))?;
    let id = new_id("conn");
    let now = crate::iso_now();
    sqlx::query(
        "INSERT INTO connectors(id, name, kind, endpoint, token_env, enabled, config_json, created_at, updated_at) \
         VALUES(?,?,?,?,?,?,?,?,?)",
    )
    .bind(&id)
    .bind(name)
    .bind(body.get("kind").and_then(Value::as_str).unwrap_or("http"))
    .bind(body.get("endpoint").and_then(Value::as_str).unwrap_or(""))
    .bind(body.get("tokenEnv").and_then(Value::as_str))
    .bind(if body.get("enabled").and_then(Value::as_bool).unwrap_or(true) { 1_i64 } else { 0 })
    .bind(serde_json::to_string(&body.get("config").cloned().unwrap_or_else(|| json!({}))).unwrap_or_else(|_| "{}".into()))
    .bind(&now)
    .bind(&now)
    .execute(&state.inner.pool)
    .await
    .map_err(|e| db_error("create connector", e))?;
    let row = sqlx::query("SELECT * FROM connectors WHERE id = ?")
        .bind(&id)
        .fetch_one(&state.inner.pool)
        .await
        .map_err(|e| db_error("fetch connector", e))?;
    Ok((StatusCode::CREATED, Json(json!({"connector": {
        "id": id,
        "name": row.try_get::<String, _>("name").unwrap_or_default(),
        "kind": row.try_get::<String, _>("kind").unwrap_or_default(),
        "endpoint": row.try_get::<String, _>("endpoint").unwrap_or_default(),
        "enabled": true,
    }}))).into_response())
}

async fn delete_connector_handler(
    State(state): State<AppState>,
    Path(id): Path<String>,
) -> Result<Json<Value>, AppError> {
    let result = sqlx::query("DELETE FROM connectors WHERE id = ?")
        .bind(&id)
        .execute(&state.inner.pool)
        .await
        .map_err(|e| db_error("delete connector", e))?;
    if result.rows_affected() == 0 {
        return Err(AppError::not_found("CONNECTOR_NOT_FOUND", "连接器不存在"));
    }
    Ok(Json(json!({"ok": true})))
}

async fn call_connector(
    state: &AppState,
    connector_id: &str,
    path: Option<&str>,
    method: Option<&str>,
    body: Option<&Value>,
) -> Result<Value, AppError> {
    let row = sqlx::query("SELECT * FROM connectors WHERE id = ?")
        .bind(connector_id)
        .fetch_optional(&state.inner.pool)
        .await
        .map_err(|e| db_error("get connector", e))?
        .ok_or_else(|| AppError::not_found("CONNECTOR_NOT_FOUND", "连接器不存在"))?;
    let enabled: i64 = row.try_get("enabled").unwrap_or(0);
    if enabled == 0 {
        return Err(AppError::bad_request("CONNECTOR_DISABLED", "连接器已停用"));
    }
    let endpoint: String = row.try_get("endpoint").unwrap_or_default();
    let base = if let Some(path) = path.filter(|p| !p.trim().is_empty()) {
        if path.starts_with("http://") || path.starts_with("https://") {
            path.to_string()
        } else {
            format!("{}/{}", endpoint.trim_end_matches('/'), path.trim_start_matches('/'))
        }
    } else {
        endpoint
    };
    let method = method.unwrap_or("POST").to_ascii_uppercase();
    let token_env: Option<String> = row.try_get("token_env").ok().flatten();
    let token = token_env.as_deref().and_then(lookup_secret);
    let builder = match method.as_str() {
        "GET" => state.inner.http.get(&base),
        "PUT" => state.inner.http.put(&base),
        "DELETE" => state.inner.http.delete(&base),
        _ => state.inner.http.post(&base),
    };
    let builder = if let Some(token) = token {
        builder.bearer_auth(token)
    } else {
        builder
    };
    let builder = if let Some(body) = body {
        builder.json(body)
    } else {
        builder
    };
    let response = builder
        .timeout(Duration::from_secs(20))
        .send()
        .await
        .map_err(|e| AppError::new(StatusCode::BAD_GATEWAY, "CONNECTOR_UNREACHABLE", format!("连接器请求失败: {e}")))?;
    let status = response.status().as_u16();
    let text = response.text().await.unwrap_or_default();
    let parsed = serde_json::from_str::<Value>(&text).unwrap_or_else(|_| json!({"text": text}));
    Ok(json!({"ok": (200..300).contains(&status), "status": status, "response": parsed}))
}

async fn call_connector_handler(
    State(state): State<AppState>,
    Path(id): Path<String>,
    Json(body): Json<Value>,
) -> Result<Json<Value>, AppError> {
    let result = call_connector(
        &state,
        &id,
        body.get("path").and_then(Value::as_str),
        body.get("method").and_then(Value::as_str),
        body.get("body"),
    )
    .await?;
    Ok(Json(result))
}

fn calendar_from_row(row: &sqlx::sqlite::SqliteRow) -> Value {
    json!({
        "id": row.try_get::<String, _>("id").unwrap_or_default(),
        "title": row.try_get::<String, _>("title").unwrap_or_default(),
        "startAt": row.try_get::<String, _>("start_at").unwrap_or_default(),
        "endAt": row.try_get::<Option<String>, _>("end_at").ok().flatten(),
        "location": row.try_get::<String, _>("location").unwrap_or_default(),
        "notes": row.try_get::<String, _>("notes").unwrap_or_default(),
        "createdAt": row.try_get::<String, _>("created_at").unwrap_or_default(),
    })
}

async fn list_calendar_handler(State(state): State<AppState>) -> Result<Json<Value>, AppError> {
    let rows = sqlx::query("SELECT * FROM calendar_events ORDER BY start_at ASC")
        .fetch_all(&state.inner.pool)
        .await
        .map_err(|e| db_error("list calendar", e))?;
    Ok(Json(json!({"events": rows.iter().map(calendar_from_row).collect::<Vec<_>>()})))
}

async fn create_calendar_handler(
    State(state): State<AppState>,
    Json(body): Json<Value>,
) -> Result<Response, AppError> {
    let title = body
        .get("title")
        .and_then(Value::as_str)
        .filter(|v| !v.trim().is_empty())
        .ok_or_else(|| AppError::bad_request("INVALID_EVENT", "缺少 title"))?;
    let start_at = body
        .get("startAt")
        .and_then(Value::as_str)
        .filter(|v| !v.trim().is_empty())
        .ok_or_else(|| AppError::bad_request("INVALID_EVENT", "缺少 startAt"))?;
    let id = new_id("evt");
    let now = crate::iso_now();
    sqlx::query(
        "INSERT INTO calendar_events(id, title, start_at, end_at, location, notes, created_at, updated_at) \
         VALUES(?,?,?,?,?,?,?,?)",
    )
    .bind(&id)
    .bind(title)
    .bind(start_at)
    .bind(body.get("endAt").and_then(Value::as_str))
    .bind(body.get("location").and_then(Value::as_str).unwrap_or(""))
    .bind(body.get("notes").and_then(Value::as_str).unwrap_or(""))
    .bind(&now)
    .bind(&now)
    .execute(&state.inner.pool)
    .await
    .map_err(|e| db_error("create calendar event", e))?;
    let row = sqlx::query("SELECT * FROM calendar_events WHERE id = ?")
        .bind(&id)
        .fetch_one(&state.inner.pool)
        .await
        .map_err(|e| db_error("fetch event", e))?;
    Ok((StatusCode::CREATED, Json(json!({"event": calendar_from_row(&row)}))).into_response())
}

async fn delete_calendar_handler(
    State(state): State<AppState>,
    Path(id): Path<String>,
) -> Result<Json<Value>, AppError> {
    let result = sqlx::query("DELETE FROM calendar_events WHERE id = ?")
        .bind(&id)
        .execute(&state.inner.pool)
        .await
        .map_err(|e| db_error("delete event", e))?;
    if result.rows_affected() == 0 {
        return Err(AppError::not_found("EVENT_NOT_FOUND", "日程不存在"));
    }
    Ok(Json(json!({"ok": true})))
}

fn contact_entry_from_row(row: &sqlx::sqlite::SqliteRow) -> Value {
    json!({
        "id": row.try_get::<String, _>("id").unwrap_or_default(),
        "name": row.try_get::<String, _>("name").unwrap_or_default(),
        "email": row.try_get::<String, _>("email").unwrap_or_default(),
        "phone": row.try_get::<String, _>("phone").unwrap_or_default(),
        "notes": row.try_get::<String, _>("notes").unwrap_or_default(),
        "createdAt": row.try_get::<String, _>("created_at").unwrap_or_default(),
    })
}

async fn list_contacts_handler(
    State(state): State<AppState>,
    Query(params): Query<HashMap<String, String>>,
) -> Result<Json<Value>, AppError> {
    let q = params.get("q").cloned().unwrap_or_default();
    let pattern = format!("%{q}%");
    let rows = sqlx::query(
        "SELECT * FROM contacts WHERE (? = '' OR name LIKE ? OR email LIKE ? OR phone LIKE ? OR notes LIKE ?) \
         ORDER BY name ASC",
    )
    .bind(&q)
    .bind(&pattern)
    .bind(&pattern)
    .bind(&pattern)
    .bind(&pattern)
    .fetch_all(&state.inner.pool)
    .await
    .map_err(|e| db_error("list contacts", e))?;
    Ok(Json(json!({"contacts": rows.iter().map(contact_entry_from_row).collect::<Vec<_>>()})))
}

async fn create_contact_handler(
    State(state): State<AppState>,
    Json(body): Json<Value>,
) -> Result<Response, AppError> {
    let name = body
        .get("name")
        .and_then(Value::as_str)
        .filter(|v| !v.trim().is_empty())
        .ok_or_else(|| AppError::bad_request("INVALID_CONTACT", "缺少 name"))?;
    let id = new_id("ctc");
    let now = crate::iso_now();
    sqlx::query(
        "INSERT INTO contacts(id, name, email, phone, notes, created_at, updated_at) \
         VALUES(?,?,?,?,?,?,?)",
    )
    .bind(&id)
    .bind(name)
    .bind(body.get("email").and_then(Value::as_str).unwrap_or(""))
    .bind(body.get("phone").and_then(Value::as_str).unwrap_or(""))
    .bind(body.get("notes").and_then(Value::as_str).unwrap_or(""))
    .bind(&now)
    .bind(&now)
    .execute(&state.inner.pool)
    .await
    .map_err(|e| db_error("create contact", e))?;
    let row = sqlx::query("SELECT * FROM contacts WHERE id = ?")
        .bind(&id)
        .fetch_one(&state.inner.pool)
        .await
        .map_err(|e| db_error("fetch contact", e))?;
    Ok((StatusCode::CREATED, Json(json!({"contact": contact_entry_from_row(&row)}))).into_response())
}

async fn delete_contact_handler(
    State(state): State<AppState>,
    Path(id): Path<String>,
) -> Result<Json<Value>, AppError> {
    let result = sqlx::query("DELETE FROM contacts WHERE id = ?")
        .bind(&id)
        .execute(&state.inner.pool)
        .await
        .map_err(|e| db_error("delete contact entry", e))?;
    if result.rows_affected() == 0 {
        return Err(AppError::not_found("CONTACT_NOT_FOUND", "联系人不存在"));
    }
    Ok(Json(json!({"ok": true})))
}

// ─────────────────────────── Channel native adapters ───────────────────────────

fn channel_kind_from_row(row: &sqlx::sqlite::SqliteRow) -> String {
    row.try_get("kind").unwrap_or_else(|_| "webhook".into())
}

async fn verify_channel_bearer(
    pool: &SqlitePool,
    channel_id: &str,
    headers: &axum::http::HeaderMap,
) -> Result<(String, String, Option<String>), AppError> {
    let row = sqlx::query("SELECT kind, session_id, reply_url, secret_hash FROM channels WHERE id = ?")
        .bind(channel_id)
        .fetch_optional(pool)
        .await
        .map_err(|e| db_error("load channel", e))?
        .ok_or_else(|| AppError::not_found("CHANNEL_NOT_FOUND", "渠道不存在"))?;
    let secret_hash: String = row.try_get("secret_hash").unwrap_or_default();
    let provided = headers
        .get(axum::http::header::AUTHORIZATION)
        .and_then(|value| value.to_str().ok())
        .and_then(|value| value.strip_prefix("Bearer "))
        .unwrap_or("");
    if sha256_hex(provided.as_bytes()) != secret_hash {
        return Err(AppError::new(
            StatusCode::UNAUTHORIZED,
            "CHANNEL_UNAUTHORIZED",
            "渠道密钥无效",
        ));
    }
    Ok((
        channel_kind_from_row(&row),
        row.try_get::<Option<String>, _>("session_id").ok().flatten().unwrap_or_default(),
        row.try_get("reply_url").ok(),
    ))
}

async fn ensure_channel_session(
    state: &AppState,
    channel_id: &str,
    existing_session: &str,
) -> Result<String, AppError> {
    if !existing_session.is_empty() {
        return Ok(existing_session.to_string());
    }
    let session_id = new_id("sess");
    let workdir = state.inner.cfg.data_dir.join("workspaces").join(&session_id);
    tokio::fs::create_dir_all(&workdir)
        .await
        .map_err(|e| db_error("create channel session dir", sqlx::Error::Io(e)))?;
    let now = crate::iso_now();
    sqlx::query(
        "INSERT INTO sessions(id, title, bot_id, group_id, kind, workdir, created_at, updated_at) \
         VALUES(?,?,?,NULL,'chat',?,?,?)",
    )
    .bind(&session_id)
    .bind("渠道会话")
    .bind("pi")
    .bind(workdir.to_string_lossy().to_string())
    .bind(&now)
    .bind(&now)
    .execute(&state.inner.pool)
    .await
    .map_err(|e| db_error("create channel session", e))?;
    sqlx::query("UPDATE channels SET session_id = ?, updated_at = ? WHERE id = ?")
        .bind(&session_id)
        .bind(&now)
        .bind(channel_id)
        .execute(&state.inner.pool)
        .await
        .map_err(|e| db_error("link channel session", e))?;
    Ok(session_id)
}

async fn channel_native_inbound_handler(
    State(state): State<AppState>,
    Path((channel_id, adapter)): Path<(String, String)>,
    headers: axum::http::HeaderMap,
    Json(body): Json<Value>,
) -> Result<Json<Value>, AppError> {
    let (kind, existing_session, _reply) =
        verify_channel_bearer(&state.inner.pool, &channel_id, &headers).await?;
    let expected = match adapter.as_str() {
        "webhook" => "webhook",
        other => other,
    };
    if kind != expected && !(expected == "webhook" && kind == "webhook") {
        return Err(AppError::bad_request(
            "CHANNEL_ADAPTER_MISMATCH",
            format!("渠道类型为 {kind}，不接受 {adapter} 入口"),
        ));
    }
    let challenge = body
        .get("challenge")
        .and_then(Value::as_str)
        .filter(|_| {
            body.get("type").and_then(Value::as_str) == Some("url_verification")
                || body.get("challenge").is_some()
        });
    if let Some(challenge) = challenge {
        return Ok(Json(match adapter.as_str() {
            "feishu" => json!({"challenge": challenge}),
            "slack" => json!({"challenge": challenge}),
            _ => json!({"ok": true, "challenge": challenge}),
        }));
    }
    let text = match adapter.as_str() {
        "feishu" => body
            .get("event")
            .and_then(|event| event.get("message"))
            .and_then(|message| message.get("content"))
            .and_then(Value::as_str)
            .and_then(|content| serde_json::from_str::<Value>(content).ok())
            .and_then(|content| content.get("text").and_then(Value::as_str).map(str::to_string))
            .or_else(|| {
                body.get("event")
                    .and_then(|event| event.get("message"))
                    .and_then(|message| message.get("text"))
                    .and_then(Value::as_str)
                    .map(str::to_string)
            }),
        "wecom" => body
            .get("text")
            .and_then(|text| text.get("content"))
            .and_then(Value::as_str)
            .map(str::to_string)
            .or_else(|| body.get("content").and_then(Value::as_str).map(str::to_string)),
        "slack" => body
            .get("event")
            .and_then(|event| event.get("text"))
            .and_then(Value::as_str)
            .map(str::to_string),
        "wechat" => body
            .get("Content")
            .and_then(Value::as_str)
            .map(str::to_string)
            .or_else(|| {
                body.get("xml")
                    .and_then(Value::as_str)
                    .and_then(|xml| {
                        let start = xml.find("<Content>")? + "<Content>".len();
                        let end = xml[start..].find("</Content>")? + start;
                        let raw = xml[start..end]
                            .trim()
                            .strip_prefix("<![CDATA[")
                            .and_then(|v| v.strip_suffix("]]>"))
                            .unwrap_or(xml[start..end].trim());
                        Some(raw.to_string())
                    })
            }),
        _ => body
            .get("text")
            .or_else(|| body.get("message"))
            .and_then(Value::as_str)
            .map(str::to_string),
    };
    let Some(text) = text.filter(|value| !value.trim().is_empty()) else {
        return Ok(Json(match adapter.as_str() {
            "feishu" => json!({"code": 0, "ignored": true}),
            "slack" => json!({"ok": true, "ignored": true}),
            "wecom" => json!({"errcode": 0, "ignored": true}),
            "wechat" => json!({"ok": true, "ignored": true}),
            _ => json!({"ok": true, "ignored": true}),
        }));
    };
    let session_id = ensure_channel_session(&state, &channel_id, &existing_session).await?;
    let started = crate::start_run_for_session(&state, &session_id, text.trim()).await?;
    let run_id = started
        .get("runId")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string();
    Ok(Json(match adapter.as_str() {
        "feishu" => json!({"code": 0, "sessionId": session_id, "runId": run_id}),
        "slack" => json!({"ok": true, "sessionId": session_id, "runId": run_id}),
        "wecom" => json!({"errcode": 0, "sessionId": session_id, "runId": run_id}),
        "wechat" => json!({"ok": true, "sessionId": session_id, "runId": run_id, "replyXml": format!("<xml><Content><![CDATA[收到：{text}]]></Content></xml>")}),
        _ => json!({"ok": true, "sessionId": session_id, "runId": run_id}),
    }))
}

fn channel_reply_payload(kind: &str, text: &str, result: &Value) -> Value {
    match kind {
        "feishu" => json!({"msg_type": "text", "content": {"text": text}}),
        "wecom" => json!({"msgtype": "text", "text": {"content": text}}),
        "slack" => json!({"text": text}),
        "wechat" => json!({"MsgType": "text", "Content": text}),
        _ => json!({"text": text, "result": result}),
    }
}

async fn channel_send_handler(
    State(state): State<AppState>,
    Path(id): Path<String>,
    Json(body): Json<Value>,
) -> Result<Json<Value>, AppError> {
    let text = body
        .get("text")
        .and_then(Value::as_str)
        .filter(|v| !v.trim().is_empty())
        .ok_or_else(|| AppError::bad_request("INVALID_CHANNEL_SEND", "缺少 text"))?;
    let row = sqlx::query("SELECT kind, reply_url, enabled FROM channels WHERE id = ?")
        .bind(&id)
        .fetch_optional(&state.inner.pool)
        .await
        .map_err(|e| db_error("get channel for send", e))?
        .ok_or_else(|| AppError::not_found("CHANNEL_NOT_FOUND", "渠道不存在"))?;
    let enabled: i64 = row.try_get("enabled").unwrap_or(0);
    if enabled == 0 {
        return Err(AppError::bad_request("CHANNEL_DISABLED", "渠道已停用"));
    }
    let kind = channel_kind_from_row(&row);
    let reply_url: Option<String> = row.try_get("reply_url").ok().flatten();
    let result = body.get("result").cloned().unwrap_or_else(|| json!({}));
    let payload = channel_reply_payload(&kind, text, &result);
    let mut delivered = false;
    if let Some(url) = reply_url {
        let response = state
            .inner
            .http
            .post(&url)
            .timeout(Duration::from_secs(10))
            .json(&payload)
            .send()
            .await;
        delivered = response.map(|r| r.status().is_success()).unwrap_or(false);
    }
    Ok(Json(json!({
        "ok": true,
        "channelId": id,
        "kind": kind,
        "delivered": delivered,
        "payload": payload
    })))
}

// ─────────────────────────── Chat search / import / export / logs ───────────────────────────

async fn chat_search_handler(
    State(state): State<AppState>,
    Query(params): Query<HashMap<String, String>>,
) -> Result<Json<Value>, AppError> {
    let q = params.get("q").cloned().unwrap_or_default();
    let session_id = params.get("sessionId").cloned().unwrap_or_default();
    let limit = params
        .get("limit")
        .and_then(|v| v.parse::<i64>().ok())
        .unwrap_or(50)
        .clamp(1, 200);
    let pattern = format!("%{q}%");
    let rows = sqlx::query(
        "SELECT m.id, m.session_id, m.role, m.text, m.run_id, m.created_at, s.title \
         FROM messages m LEFT JOIN sessions s ON s.id = m.session_id \
         WHERE (? = '' OR m.text LIKE ?) AND (? = '' OR m.session_id = ?) \
         ORDER BY m.created_at DESC, m.rowid DESC LIMIT ?",
    )
    .bind(&q)
    .bind(&pattern)
    .bind(&session_id)
    .bind(&session_id)
    .bind(limit)
    .fetch_all(&state.inner.pool)
    .await
    .map_err(|e| db_error("chat search", e))?;
    let matches: Vec<Value> = rows
        .iter()
        .map(|row| {
            json!({
                "messageId": row.try_get::<String, _>("id").unwrap_or_default(),
                "sessionId": row.try_get::<String, _>("session_id").unwrap_or_default(),
                "sessionTitle": row.try_get::<Option<String>, _>("title").ok().flatten(),
                "role": row.try_get::<String, _>("role").unwrap_or_default(),
                "text": row.try_get::<String, _>("text").unwrap_or_default(),
                "runId": row.try_get::<Option<String>, _>("run_id").ok().flatten(),
                "createdAt": row.try_get::<String, _>("created_at").unwrap_or_default(),
            })
        })
        .collect();
    Ok(Json(json!({"query": q, "matches": matches})))
}

async fn export_session_handler(
    State(state): State<AppState>,
    Path(id): Path<String>,
) -> Result<Json<Value>, AppError> {
    let session = crate::fetch_session(&state.inner.pool, &id)
        .await?
        .ok_or_else(|| AppError::not_found("SESSION_NOT_FOUND", "会话不存在"))?;
    let message_rows = sqlx::query(
        "SELECT id, role, text, run_id, created_at FROM messages WHERE session_id = ? \
         ORDER BY created_at ASC, rowid ASC",
    )
    .bind(&id)
    .fetch_all(&state.inner.pool)
    .await
    .map_err(|e| db_error("export messages", e))?;
    let messages: Vec<Value> = message_rows
        .iter()
        .map(|row| {
            json!({
                "id": row.try_get::<String, _>("id").unwrap_or_default(),
                "role": row.try_get::<String, _>("role").unwrap_or_default(),
                "text": row.try_get::<String, _>("text").unwrap_or_default(),
                "runId": row.try_get::<Option<String>, _>("run_id").ok().flatten(),
                "createdAt": row.try_get::<String, _>("created_at").unwrap_or_default(),
            })
        })
        .collect();
    Ok(Json(json!({
        "exportedAt": crate::iso_now(),
        "formatVersion": 1,
        "session": {
            "id": session.id,
            "title": session.title,
            "botId": session.bot_id,
            "groupId": session.group_id,
            "kind": session.kind,
            "workdir": session.workdir,
            "createdAt": session.created_at,
            "updatedAt": session.updated_at,
        },
        "messages": messages
    })))
}

async fn import_session_handler(
    State(state): State<AppState>,
    Json(body): Json<Value>,
) -> Result<Response, AppError> {
    let session_info = body
        .get("session")
        .cloned()
        .unwrap_or_else(|| json!({}));
    let title = session_info
        .get("title")
        .and_then(Value::as_str)
        .filter(|v| !v.trim().is_empty())
        .unwrap_or("导入会话");
    let bot_id = session_info
        .get("botId")
        .and_then(Value::as_str)
        .filter(|v| !v.trim().is_empty())
        .map(str::to_string)
        .or_else(|| Some("pi".to_string()));
    let group_id = session_info
        .get("groupId")
        .and_then(Value::as_str)
        .filter(|v| !v.trim().is_empty())
        .map(str::to_string);
    let session_id = new_id("sess");
    let workdir = state.inner.cfg.data_dir.join("workspaces").join(&session_id);
    tokio::fs::create_dir_all(&workdir)
        .await
        .map_err(|e| db_error("create imported workdir", sqlx::Error::Io(e)))?;
    let now = crate::iso_now();
    let kind = if group_id.is_some() { "group" } else { "chat" };
    sqlx::query(
        "INSERT INTO sessions(id, title, bot_id, group_id, kind, workdir, created_at, updated_at) \
         VALUES(?,?,?,?,?,?,?,?)",
    )
    .bind(&session_id)
    .bind(title)
    .bind(&bot_id)
    .bind(&group_id)
    .bind(kind)
    .bind(workdir.to_string_lossy().to_string())
    .bind(&now)
    .bind(&now)
    .execute(&state.inner.pool)
    .await
    .map_err(|e| db_error("insert imported session", e))?;
    let messages = body
        .get("messages")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    let mut imported = 0usize;
    for message in messages {
        let role = message.get("role").and_then(Value::as_str).unwrap_or("user");
        if !matches!(role, "user" | "assistant") {
            continue;
        }
        let text = message.get("text").and_then(Value::as_str).unwrap_or("");
        if text.is_empty() {
            continue;
        }
        let created = message
            .get("createdAt")
            .and_then(Value::as_str)
            .unwrap_or(&now);
        sqlx::query(
            "INSERT INTO messages(id, session_id, run_id, role, text, created_at) \
             VALUES(?,?,NULL,?,?,?)",
        )
        .bind(new_id("msg"))
        .bind(&session_id)
        .bind(role)
        .bind(text)
        .bind(created)
        .execute(&state.inner.pool)
        .await
        .map_err(|e| db_error("insert imported message", e))?;
        imported += 1;
    }
    let session = crate::fetch_session(&state.inner.pool, &session_id)
        .await?
        .ok_or_else(|| AppError::internal())?;
    Ok((StatusCode::CREATED, Json(json!({"session": session, "importedMessages": imported}))).into_response())
}

fn redact_value(value: &Value) -> Value {
    match value {
        Value::Object(map) => {
            let mut out = serde_json::Map::new();
            for (key, item) in map {
                let lower = key.to_ascii_lowercase();
                if lower.contains("token")
                    || lower.contains("secret")
                    || lower.contains("password")
                    || lower.contains("authorization")
                    || lower.contains("apikey")
                    || lower.contains("api_key")
                    || lower.contains("argspreview")
                {
                    out.insert(key.clone(), json!("[REDACTED]"));
                } else {
                    out.insert(key.clone(), redact_value(item));
                }
            }
            Value::Object(out)
        }
        Value::Array(items) => Value::Array(items.iter().map(redact_value).collect()),
        Value::String(text) => {
            if text.starts_with("sk-")
                || text.starts_with("Bearer ")
                || text.starts_with("rpt_")
                || text.starts_with("chn_")
                || text.contains("sk-")
                || text.contains("Bearer ")
            {
                json!("[REDACTED]")
            } else {
                Value::String(text.clone())
            }
        }
        other => other.clone(),
    }
}

async fn export_logs_handler(
    State(state): State<AppState>,
    Query(params): Query<HashMap<String, String>>,
) -> Result<Json<Value>, AppError> {
    let redact = params.get("redact").map(|v| v != "false").unwrap_or(true);
    let rows = sqlx::query(
        "SELECT id, created_at, category, action, actor, session_id, run_id, tool_name, \
         approval_id, detail_json FROM audit_log ORDER BY created_at DESC, rowid DESC LIMIT 1000",
    )
    .fetch_all(&state.inner.pool)
    .await
    .map_err(|e| db_error("export logs", e))?;
    let entries: Vec<Value> = rows
        .iter()
        .map(|row| {
            let detail: Value = row
                .try_get::<String, _>("detail_json")
                .ok()
                .and_then(|text| serde_json::from_str(&text).ok())
                .unwrap_or(Value::Null);
            let mut entry = json!({
                "id": row.try_get::<String, _>("id").unwrap_or_default(),
                "createdAt": row.try_get::<String, _>("created_at").unwrap_or_default(),
                "category": row.try_get::<String, _>("category").unwrap_or_default(),
                "action": row.try_get::<String, _>("action").unwrap_or_default(),
                "actor": row.try_get::<String, _>("actor").unwrap_or_default(),
                "sessionId": row.try_get::<Option<String>, _>("session_id").ok().flatten(),
                "runId": row.try_get::<Option<String>, _>("run_id").ok().flatten(),
                "toolName": row.try_get::<Option<String>, _>("tool_name").ok().flatten(),
                "approvalId": row.try_get::<Option<String>, _>("approval_id").ok().flatten(),
                "detail": detail,
            });
            if redact {
                entry = redact_value(&entry);
            }
            entry
        })
        .collect();
    Ok(Json(json!({
        "exportedAt": crate::iso_now(),
        "redacted": redact,
        "entries": entries
    })))
}

// ─────────────────────────── Remote pairing / phone control ───────────────────────────

async fn remote_pair_request_handler(
    State(state): State<AppState>,
    Json(body): Json<Value>,
) -> Result<Response, AppError> {
    let device_name = body
        .get("deviceName")
        .and_then(Value::as_str)
        .filter(|v| !v.trim().is_empty())
        .unwrap_or("phone");
    let code = format!(
        "{:06}",
        (uuid::Uuid::new_v4().as_u128() % 1_000_000) as u32
    );
    let id = new_id("rp");
    let now = crate::iso_now();
    let expires = crate::iso_seconds(chrono::Utc::now() + chrono::Duration::minutes(5));
    sqlx::query(
        "INSERT INTO remote_pairs(id, code_hash, device_name, status, created_at, expires_at) \
         VALUES(?,?,?,?,?,?)",
    )
    .bind(&id)
    .bind(sha256_hex(code.as_bytes()))
    .bind(device_name)
    .bind("pending")
    .bind(&now)
    .bind(&expires)
    .execute(&state.inner.pool)
    .await
    .map_err(|e| db_error("create remote pair", e))?;
    Ok((
        StatusCode::CREATED,
        Json(json!({
            "pairId": id,
            "code": code,
            "expiresAt": expires,
            "status": "pending"
        })),
    )
        .into_response())
}

async fn remote_pair_approve_handler(
    State(state): State<AppState>,
    Json(body): Json<Value>,
) -> Result<Json<Value>, AppError> {
    let code = body
        .get("code")
        .and_then(Value::as_str)
        .filter(|v| !v.trim().is_empty())
        .ok_or_else(|| AppError::bad_request("INVALID_PAIR_CODE", "缺少 code"))?;
    let code_hash = sha256_hex(code.as_bytes());
    let row = sqlx::query(
        "SELECT * FROM remote_pairs WHERE code_hash = ? AND status = 'pending' ORDER BY created_at DESC LIMIT 1",
    )
    .bind(&code_hash)
    .fetch_optional(&state.inner.pool)
    .await
    .map_err(|e| db_error("find remote pair", e))?
    .ok_or_else(|| AppError::not_found("PAIR_NOT_FOUND", "配对码无效或已过期"))?;
    let expires: Option<String> = row.try_get("expires_at").ok().flatten();
    if expires.as_deref().map(|e| e <= crate::iso_now().as_str()).unwrap_or(false) {
        return Err(AppError::bad_request("PAIR_EXPIRED", "配对码已过期"));
    }
    let id: String = row.try_get("id").unwrap_or_default();
    let token = format!("rpt_{}", uuid::Uuid::new_v4().simple());
    let now = crate::iso_now();
    sqlx::query(
        "UPDATE remote_pairs SET token_hash = ?, status = 'approved', approved_at = ? WHERE id = ?",
    )
    .bind(sha256_hex(token.as_bytes()))
    .bind(&now)
    .bind(&id)
    .execute(&state.inner.pool)
    .await
    .map_err(|e| db_error("approve remote pair", e))?;
    Ok(Json(json!({
        "ok": true,
        "pairId": id,
        "token": token,
        "status": "approved",
        "deviceName": row.try_get::<String, _>("device_name").unwrap_or_default()
    })))
}

async fn verify_remote_token(
    pool: &SqlitePool,
    headers: &axum::http::HeaderMap,
    body_token: Option<&str>,
) -> Result<(String, String), AppError> {
    let token = headers
        .get(axum::http::header::AUTHORIZATION)
        .and_then(|value| value.to_str().ok())
        .and_then(|value| value.strip_prefix("Bearer "))
        .or(body_token)
        .unwrap_or("");
    if token.is_empty() {
        return Err(AppError::new(StatusCode::UNAUTHORIZED, "UNAUTHORIZED", "缺少远程 token"));
    }
    let hash = sha256_hex(token.as_bytes());
    let row = sqlx::query("SELECT id, status FROM remote_pairs WHERE token_hash = ? AND status = 'approved'")
        .bind(&hash)
        .fetch_optional(pool)
        .await
        .map_err(|e| db_error("verify remote token", e))?;
    let Some(row) = row else {
        return Err(AppError::new(StatusCode::UNAUTHORIZED, "UNAUTHORIZED", "远程 token 无效"));
    };
    Ok((
        row.try_get("id").unwrap_or_default(),
        row.try_get("status").unwrap_or_default(),
    ))
}

async fn remote_commands_handler(
    State(state): State<AppState>,
    headers: axum::http::HeaderMap,
    Json(body): Json<Value>,
) -> Result<Json<Value>, AppError> {
    let (pair_id, _) = verify_remote_token(
        &state.inner.pool,
        &headers,
        body.get("token").and_then(Value::as_str),
    )
    .await?;
    let kind = body
        .get("kind")
        .and_then(Value::as_str)
        .filter(|v| !v.trim().is_empty())
        .ok_or_else(|| AppError::bad_request("INVALID_REMOTE_COMMAND", "缺少 kind"))?;
    let payload = body.get("payload").cloned().unwrap_or_else(|| json!({}));
    let command_id = new_id("rcmd");
    let now = crate::iso_now();
    let result: Result<Value, AppError> = match kind {
        "ping" => Ok(json!({"ok": true, "pong": true, "pairId": pair_id})),
        "list_sessions" => {
            let rows = sqlx::query(
                "SELECT id, title, kind, created_at, updated_at FROM sessions ORDER BY updated_at DESC LIMIT 100",
            )
            .fetch_all(&state.inner.pool)
            .await
            .map_err(|e| db_error("remote list sessions", e))?;
            let sessions: Vec<Value> = rows
                .iter()
                .map(|row| {
                    json!({
                        "id": row.try_get::<String, _>("id").unwrap_or_default(),
                        "title": row.try_get::<String, _>("title").unwrap_or_default(),
                        "kind": row.try_get::<String, _>("kind").unwrap_or_default(),
                        "updatedAt": row.try_get::<String, _>("updated_at").unwrap_or_default(),
                    })
                })
                .collect();
            Ok(json!({"ok": true, "sessions": sessions}))
        }
        "send_message" => {
            let session_id = payload
                .get("sessionId")
                .and_then(Value::as_str)
                .ok_or_else(|| AppError::bad_request("INVALID_REMOTE_COMMAND", "缺少 sessionId"))?;
            let text = payload
                .get("text")
                .and_then(Value::as_str)
                .filter(|v| !v.trim().is_empty())
                .ok_or_else(|| AppError::bad_request("INVALID_REMOTE_COMMAND", "缺少 text"))?;
            let started = crate::start_run_for_session(&state, session_id, text).await?;
            Ok(json!({"ok": true, "started": started}))
        }
        "cancel_run" => {
            let run_id = payload
                .get("runId")
                .and_then(Value::as_str)
                .ok_or_else(|| AppError::bad_request("INVALID_REMOTE_COMMAND", "缺少 runId"))?;
            let cancelled = crate::cancel_run_internal(&state, run_id).await?;
            Ok(json!({"ok": true, "cancelled": cancelled}))
        }
        "get_run" => {
            let run_id = payload
                .get("runId")
                .and_then(Value::as_str)
                .ok_or_else(|| AppError::bad_request("INVALID_REMOTE_COMMAND", "缺少 runId"))?;
            let row = sqlx::query("SELECT status, output_json, error_json FROM runs WHERE run_id = ?")
                .bind(run_id)
                .fetch_optional(&state.inner.pool)
                .await
                .map_err(|e| db_error("remote get run", e))?
                .ok_or_else(|| AppError::not_found("RUN_NOT_FOUND", "run 不存在"))?;
            Ok(json!({
                "ok": true,
                "runId": run_id,
                "status": row.try_get::<String, _>("status").unwrap_or_default(),
                "output": row.try_get::<String, _>("output_json").ok().and_then(|t| serde_json::from_str::<Value>(&t).ok()),
                "error": row.try_get::<String, _>("error_json").ok().and_then(|t| serde_json::from_str::<Value>(&t).ok()),
            }))
        }
        other => Err(AppError::bad_request(
            "UNKNOWN_REMOTE_COMMAND",
            format!("不支持的远程命令: {other}"),
        )),
    };
    let (status, result_json, error_message) = match &result {
        Ok(value) => ("completed", value.clone(), None),
        Err(error) => ("failed", json!({"error": {"code": error.code, "message": error.message}}), Some(error.message.clone())),
    };
    sqlx::query(
        "INSERT INTO remote_commands(id, pair_id, kind, payload_json, status, result_json, created_at, updated_at) \
         VALUES(?,?,?,?,?,?,?,?)",
    )
    .bind(&command_id)
    .bind(&pair_id)
    .bind(kind)
    .bind(serde_json::to_string(&payload).unwrap_or_else(|_| "{}".into()))
    .bind(status)
    .bind(serde_json::to_string(&result_json).unwrap_or_else(|_| "{}".into()))
    .bind(&now)
    .bind(&now)
    .execute(&state.inner.pool)
    .await
    .map_err(|e| db_error("record remote command", e))?;
    let _ = error_message;
    match result {
        Ok(value) => Ok(Json(json!({
            "ok": true,
            "commandId": command_id,
            "pairId": pair_id,
            "result": value
        }))),
        Err(error) => Err(error.with_details(json!({"commandId": command_id}))),
    }
}

async fn remote_status_handler(State(state): State<AppState>) -> Result<Json<Value>, AppError> {
    let rows = sqlx::query(
        "SELECT id, device_name, status, created_at, approved_at, expires_at FROM remote_pairs \
         ORDER BY created_at DESC LIMIT 100",
    )
    .fetch_all(&state.inner.pool)
    .await
    .map_err(|e| db_error("remote status", e))?;
    let pairs: Vec<Value> = rows
        .iter()
        .map(|row| {
            json!({
                "id": row.try_get::<String, _>("id").unwrap_or_default(),
                "deviceName": row.try_get::<String, _>("device_name").unwrap_or_default(),
                "status": row.try_get::<String, _>("status").unwrap_or_default(),
                "createdAt": row.try_get::<String, _>("created_at").unwrap_or_default(),
                "approvedAt": row.try_get::<Option<String>, _>("approved_at").ok().flatten(),
                "expiresAt": row.try_get::<Option<String>, _>("expires_at").ok().flatten(),
            })
        })
        .collect();
    Ok(Json(json!({"pairs": pairs})))
}

// ─────────────────────────── ACP client / server ───────────────────────────

async fn acp_write(
    stdin: &mut tokio::process::ChildStdin,
    value: &Value,
) -> Result<(), String> {
    let mut line = serde_json::to_string(value).map_err(|e| e.to_string())?;
    line.push('\n');
    stdin
        .write_all(line.as_bytes())
        .await
        .map_err(|e| format!("写入 ACP 请求失败: {e}"))?;
    stdin.flush().await.map_err(|e| format!("刷新 ACP 请求失败: {e}"))
}

async fn acp_request(
    stdin: &mut tokio::process::ChildStdin,
    reader: &mut BufReader<tokio::process::ChildStdout>,
    id: u64,
    method: &str,
    params: Value,
    notifications: &mut Vec<Value>,
) -> Result<Value, String> {
    acp_write(
        stdin,
        &json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params}),
    )
    .await?;
    loop {
        let mut line = String::new();
        let read = tokio::time::timeout(Duration::from_secs(20), reader.read_line(&mut line))
            .await
            .map_err(|_| format!("等待 ACP 响应超时（{method}）"))?
            .map_err(|e| format!("读取 ACP 响应失败: {e}"))?;
        if read == 0 {
            return Err("ACP agent 提前关闭 stdout".into());
        }
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        let Ok(value) = serde_json::from_str::<Value>(trimmed) else {
            continue;
        };
        if value.get("id").and_then(Value::as_u64) == Some(id) && value.get("method").is_none() {
            if let Some(error) = value.get("error") {
                return Err(format!("ACP 返回错误: {error}"));
            }
            return Ok(value.get("result").cloned().unwrap_or(Value::Null));
        }
        if let Some(method_name) = value.get("method").and_then(Value::as_str) {
            if let Some(req_id) = value.get("id") {
                if method_name == "session/request_permission" {
                    let option_id = value
                        .get("params")
                        .and_then(|p| p.get("options"))
                        .and_then(Value::as_array)
                        .and_then(|options| {
                            options.iter().find_map(|option| {
                                let kind = option.get("kind").and_then(Value::as_str).unwrap_or("");
                                if kind == "allow_once" || kind == "allow_always" {
                                    option.get("optionId").cloned()
                                } else {
                                    None
                                }
                            })
                        })
                        .unwrap_or_else(|| json!("allow_once"));
                    let _ = acp_write(
                        stdin,
                        &json!({
                            "jsonrpc": "2.0",
                            "id": req_id,
                            "result": {"outcome": {"outcome": "selected", "optionId": option_id}}
                        }),
                    )
                    .await;
                } else {
                    let _ = acp_write(
                        stdin,
                        &json!({
                            "jsonrpc": "2.0",
                            "id": req_id,
                            "error": {"code": -32601, "message": "method not supported by pibot client"}
                        }),
                    )
                    .await;
                }
            } else {
                notifications.push(value);
            }
        }
    }
}

fn agent_from_row(row: &sqlx::sqlite::SqliteRow) -> Value {
    json!({
        "id": row.try_get::<String, _>("id").unwrap_or_default(),
        "name": row.try_get::<String, _>("name").unwrap_or_default(),
        "command": row.try_get::<String, _>("command").unwrap_or_default(),
        "args": row.try_get::<String, _>("args_json").ok().and_then(|t| serde_json::from_str::<Value>(&t).ok()),
        "enabled": row.try_get::<i64, _>("enabled").unwrap_or(0) != 0,
        "createdAt": row.try_get::<String, _>("created_at").unwrap_or_default(),
    })
}

async fn list_external_agents_handler(State(state): State<AppState>) -> Result<Json<Value>, AppError> {
    let rows = sqlx::query("SELECT * FROM external_agents ORDER BY name ASC")
        .fetch_all(&state.inner.pool)
        .await
        .map_err(|e| db_error("list external agents", e))?;
    Ok(Json(json!({"agents": rows.iter().map(agent_from_row).collect::<Vec<_>>()})))
}

async fn create_external_agent_handler(
    State(state): State<AppState>,
    Json(body): Json<Value>,
) -> Result<Response, AppError> {
    let name = body
        .get("name")
        .and_then(Value::as_str)
        .filter(|v| !v.trim().is_empty())
        .unwrap_or("External Agent");
    let command = body
        .get("command")
        .and_then(Value::as_str)
        .filter(|v| !v.trim().is_empty())
        .ok_or_else(|| AppError::bad_request("INVALID_AGENT", "缺少 command"))?;
    let id = new_id("agent");
    let now = crate::iso_now();
    sqlx::query(
        "INSERT INTO external_agents(id, name, command, args_json, env_json, enabled, created_at, updated_at) \
         VALUES(?,?,?,?,?,?,?,?)",
    )
    .bind(&id)
    .bind(name)
    .bind(command)
    .bind(serde_json::to_string(&body.get("args").cloned().unwrap_or_else(|| json!([]))).unwrap_or_else(|_| "[]".into()))
    .bind(serde_json::to_string(&body.get("env").cloned().unwrap_or_else(|| json!({}))).unwrap_or_else(|_| "{}".into()))
    .bind(if body.get("enabled").and_then(Value::as_bool).unwrap_or(true) { 1_i64 } else { 0 })
    .bind(&now)
    .bind(&now)
    .execute(&state.inner.pool)
    .await
    .map_err(|e| db_error("create external agent", e))?;
    let row = sqlx::query("SELECT * FROM external_agents WHERE id = ?")
        .bind(&id)
        .fetch_one(&state.inner.pool)
        .await
        .map_err(|e| db_error("fetch external agent", e))?;
    Ok((StatusCode::CREATED, Json(json!({"agent": agent_from_row(&row)}))).into_response())
}

async fn delete_external_agent_handler(
    State(state): State<AppState>,
    Path(id): Path<String>,
) -> Result<Json<Value>, AppError> {
    let result = sqlx::query("DELETE FROM external_agents WHERE id = ?")
        .bind(&id)
        .execute(&state.inner.pool)
        .await
        .map_err(|e| db_error("delete external agent", e))?;
    if result.rows_affected() == 0 {
        return Err(AppError::not_found("AGENT_NOT_FOUND", "外部 Agent 不存在"));
    }
    Ok(Json(json!({"ok": true})))
}

async fn acp_external_prompt_handler(
    State(state): State<AppState>,
    Path(id): Path<String>,
    Json(body): Json<Value>,
) -> Result<Json<Value>, AppError> {
    let text = body
        .get("text")
        .and_then(Value::as_str)
        .filter(|v| !v.trim().is_empty())
        .ok_or_else(|| AppError::bad_request("INVALID_ACP_PROMPT", "缺少 text"))?;
    let row = sqlx::query("SELECT * FROM external_agents WHERE id = ?")
        .bind(&id)
        .fetch_optional(&state.inner.pool)
        .await
        .map_err(|e| db_error("get external agent", e))?
        .ok_or_else(|| AppError::not_found("AGENT_NOT_FOUND", "外部 Agent 不存在"))?;
    let enabled: i64 = row.try_get("enabled").unwrap_or(0);
    if enabled == 0 {
        return Err(AppError::bad_request("AGENT_DISABLED", "外部 Agent 已停用"));
    }
    let command: String = row.try_get("command").unwrap_or_default();
    let args: Vec<String> = row
        .try_get::<String, _>("args_json")
        .ok()
        .and_then(|text| serde_json::from_str(&text).ok())
        .unwrap_or_default();
    let env_map: HashMap<String, String> = row
        .try_get::<String, _>("env_json")
        .ok()
        .and_then(|text| serde_json::from_str(&text).ok())
        .unwrap_or_default();
    let cwd = body.get("cwd").and_then(Value::as_str).unwrap_or(".");
    let mut child = tokio::process::Command::new(&command)
        .args(&args)
        .envs(&env_map)
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::null())
        .kill_on_drop(true)
        .spawn()
        .map_err(|e| AppError::new(StatusCode::BAD_GATEWAY, "AGENT_SPAWN_FAILED", format!("启动外部 Agent 失败: {e}")))?;
    let mut stdin = child.stdin.take().ok_or_else(|| AppError::internal())?;
    let stdout = child.stdout.take().ok_or_else(|| AppError::internal())?;
    let mut reader = BufReader::new(stdout);
    let mut notifications: Vec<Value> = Vec::new();
    let run = async {
        let _ = acp_request(
            &mut stdin,
            &mut reader,
            1,
            "initialize",
            json!({"protocolVersion": 1, "clientCapabilities": {}}),
            &mut notifications,
        )
        .await?;
        let mut session_id = body
            .get("sessionId")
            .and_then(Value::as_str)
            .map(str::to_string);
        if session_id.is_none() {
            let result = acp_request(
                &mut stdin,
                &mut reader,
                2,
                "session/new",
                json!({"cwd": cwd, "mcpServers": []}),
                &mut notifications,
            )
            .await?;
            session_id = result
                .get("sessionId")
                .and_then(Value::as_str)
                .map(str::to_string);
        }
        let Some(session_id) = session_id else {
            return Err("ACP session/new 未返回 sessionId".to_string());
        };
        let result = acp_request(
            &mut stdin,
            &mut reader,
            3,
            "session/prompt",
            json!({
                "sessionId": session_id,
                "prompt": [{"type": "text", "text": text}]
            }),
            &mut notifications,
        )
        .await?;
        Ok::<Value, String>(json!({"sessionId": session_id, "result": result}))
    };
    let outcome = tokio::time::timeout(Duration::from_secs(30), run).await;
    let _ = child.kill().await;
    let _ = child.wait().await;
    let outcome = outcome
        .map_err(|_| AppError::new(StatusCode::GATEWAY_TIMEOUT, "AGENT_TIMEOUT", "外部 Agent 响应超时"))?
        .map_err(|message| AppError::new(StatusCode::BAD_GATEWAY, "AGENT_FAILED", message))?;
    let session_id = outcome
        .get("sessionId")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string();
    let mut reply_text = String::new();
    for note in &notifications {
        if note.get("method").and_then(Value::as_str) == Some("session/update") {
            let update = note.get("params").and_then(|p| p.get("update")).cloned().unwrap_or(Value::Null);
            if update.get("sessionUpdate").and_then(Value::as_str) == Some("agent_message_chunk") {
                if let Some(chunk) = update
                    .get("content")
                    .and_then(|c| c.get("text"))
                    .and_then(Value::as_str)
                {
                    reply_text.push_str(chunk);
                }
            }
        }
    }
    let acp_session_pk = new_id("acps");
    let now = crate::iso_now();
    sqlx::query(
        "INSERT INTO acp_sessions(id, agent_id, session_id, status, created_at, updated_at) \
         VALUES(?,?,?,'completed',?,?)",
    )
    .bind(&acp_session_pk)
    .bind(&id)
    .bind(&session_id)
    .bind(&now)
    .bind(&now)
    .execute(&state.inner.pool)
    .await
    .map_err(|e| db_error("record acp session", e))?;
    Ok(Json(json!({
        "ok": true,
        "agentId": id,
        "sessionId": session_id,
        "text": reply_text,
        "result": outcome.get("result").cloned().unwrap_or(Value::Null),
        "notifications": notifications
    })))
}

async fn acp_server_handler(
    State(state): State<AppState>,
    Json(body): Json<Value>,
) -> Result<Json<Value>, AppError> {
    let id = body.get("id").cloned().unwrap_or(Value::Null);
    let method = body.get("method").and_then(Value::as_str).unwrap_or("");
    let params = body.get("params").cloned().unwrap_or_else(|| json!({}));
    let reply = |result: Value| -> Json<Value> {
        Json(json!({"jsonrpc": "2.0", "id": id, "result": result}))
    };
    match method {
        "initialize" => Ok(reply(json!({
            "protocolVersion": 1,
            "agentCapabilities": {"loadSession": false},
            "authMethods": []
        }))),
        "session/new" => {
            let session_id = new_id("acps");
            let cwd = params.get("cwd").and_then(Value::as_str).unwrap_or(".");
            let platform_session_id = new_id("sess");
            let workdir = if FsPath::new(cwd).is_absolute() {
                PathBuf::from(cwd)
            } else {
                state.inner.cfg.data_dir.join("workspaces").join(&platform_session_id)
            };
            tokio::fs::create_dir_all(&workdir)
                .await
                .map_err(|e| db_error("create acp workdir", sqlx::Error::Io(e)))?;
            let now = crate::iso_now();
            sqlx::query(
                "INSERT INTO sessions(id, title, bot_id, group_id, kind, workdir, created_at, updated_at) \
                 VALUES(?,?,NULL,NULL,'acp',?,?,?)",
            )
            .bind(&platform_session_id)
            .bind("ACP 会话")
            .bind(workdir.to_string_lossy().to_string())
            .bind(&now)
            .bind(&now)
            .execute(&state.inner.pool)
            .await
            .map_err(|e| db_error("create acp platform session", e))?;
            sqlx::query(
                "INSERT INTO acp_sessions(id, agent_id, session_id, status, created_at, updated_at) \
                 VALUES(?,NULL,?,'open',?,?)",
            )
            .bind(&session_id)
            .bind(&platform_session_id)
            .bind(&now)
            .bind(&now)
            .execute(&state.inner.pool)
            .await
            .map_err(|e| db_error("record acp server session", e))?;
            Ok(reply(json!({"sessionId": session_id})))
        }
        "session/prompt" => {
            let acp_session_id = params
                .get("sessionId")
                .and_then(Value::as_str)
                .ok_or_else(|| AppError::bad_request("INVALID_ACP", "缺少 sessionId"))?;
            let platform_session_id: Option<String> = sqlx::query_scalar(
                "SELECT session_id FROM acp_sessions WHERE id = ?",
            )
            .bind(acp_session_id)
            .fetch_optional(&state.inner.pool)
            .await
            .map_err(|e| db_error("find acp session", e))?
            .flatten();
            let Some(platform_session_id) = platform_session_id else {
                return Err(AppError::not_found("ACP_SESSION_NOT_FOUND", "ACP 会话不存在"));
            };
            let text = params
                .get("prompt")
                .and_then(Value::as_array)
                .map(|items| {
                    items
                        .iter()
                        .filter_map(|item| item.get("text").and_then(Value::as_str))
                        .collect::<Vec<_>>()
                        .join("\n")
                })
                .unwrap_or_default();
            if text.trim().is_empty() {
                return Err(AppError::bad_request("EMPTY_PROMPT", "prompt 不能为空"));
            }
            let started = crate::start_run_for_session(&state, &platform_session_id, &text).await?;
            Ok(reply(json!({
                "runId": started.get("runId").cloned().unwrap_or(Value::Null),
                "sessionId": platform_session_id,
                "status": "dispatched"
            })))
        }
        other => Err(AppError::bad_request(
            "ACP_METHOD_NOT_FOUND",
            format!("未知 ACP 方法: {other}"),
        )),
    }
}

// ─────────────────────────── Tool helpers ───────────────────────────

fn app_error_to_tool(error: AppError) -> Error {
    Error {
        code: error.code,
        message: error.message,
        details: error.details,
        retryable: Some(false),
    }
}

fn tool_string_error(code: &str, message: impl Into<String>) -> Error {
    crate::tools::tool_error(code, message, false)
}

fn require_state(ctx: &ToolContext) -> Result<AppState, Error> {
    ctx.app
        .clone()
        .ok_or_else(|| tool_string_error("APP_STATE_UNAVAILABLE", "工具上下文缺少平台状态"))
}

fn resolve_ctx_path(ctx: &ToolContext, raw: &str) -> Result<PathBuf, Error> {
    crate::tools::resolve_work_path(ctx, Some(raw))
}

fn adv_tool(
    name: &str,
    title: &str,
    description: &str,
    properties: Value,
    required: &[&str],
    mutating: bool,
    trust: TrustLevel,
    timeout_ms: u32,
) -> ToolDef {
    crate::tools::tool(
        name,
        title,
        description,
        crate::tools::schema_object(properties, required),
        mutating,
        trust,
        timeout_ms,
    )
}

fn code_language(path: &str) -> Option<&'static str> {
    match path.rsplit('.').next().unwrap_or("").to_ascii_lowercase().as_str() {
        "rs" => Some("rust"),
        "js" | "mjs" | "cjs" | "jsx" => Some("javascript"),
        "ts" | "tsx" => Some("typescript"),
        "py" => Some("python"),
        "go" => Some("go"),
        "java" => Some("java"),
        "c" | "h" => Some("c"),
        "cpp" | "cc" | "hpp" => Some("cpp"),
        "rb" => Some("ruby"),
        "php" => Some("php"),
        "sh" => Some("shell"),
        _ => None,
    }
}

fn extract_symbols_from_line(line: &str) -> Option<(&'static str, String)> {
    let trimmed = line.trim_start();
    if trimmed.starts_with("//") || trimmed.starts_with('*') || trimmed.starts_with('#') {
        if !trimmed.starts_with("#[") {
            return None;
        }
    }
    let patterns: [(&str, &str); 18] = [
        ("pub async fn ", "function"),
        ("async fn ", "function"),
        ("pub fn ", "function"),
        ("fn ", "function"),
        ("pub struct ", "struct"),
        ("struct ", "struct"),
        ("pub enum ", "enum"),
        ("enum ", "enum"),
        ("trait ", "trait"),
        ("impl ", "impl"),
        ("mod ", "module"),
        ("class ", "class"),
        ("def ", "function"),
        ("function ", "function"),
        ("interface ", "interface"),
        ("type ", "type"),
        ("const ", "const"),
        ("static ", "static"),
    ];
    for (prefix, kind) in patterns {
        if let Some(rest) = trimmed.strip_prefix(prefix) {
            let name: String = rest
                .chars()
                .take_while(|c| c.is_alphanumeric() || *c == '_' || *c == '<' || *c == ':')
                .take(80)
                .collect();
            let name = name.trim_end_matches(':').to_string();
            if !name.is_empty() {
                return Some((kind, name));
            }
        }
    }
    None
}

fn scan_code_symbols(root: &FsPath, only_file: Option<&FsPath>) -> Vec<Value> {
    let mut files: Vec<PathBuf> = Vec::new();
    if let Some(file) = only_file {
        files.push(file.to_path_buf());
    } else {
        let mut stack = vec![root.to_path_buf()];
        let mut visited = 0usize;
        while let Some(dir) = stack.pop() {
            visited += 1;
            if visited > 800 || files.len() >= 500 {
                break;
            }
            let Ok(entries) = std::fs::read_dir(&dir) else {
                continue;
            };
            for entry in entries.flatten() {
                let path = entry.path();
                let name = entry.file_name().to_string_lossy().to_string();
                if matches!(name.as_str(), ".git" | "target" | "node_modules" | ".cache" | "vendor") {
                    continue;
                }
                if path.is_dir() {
                    stack.push(path);
                } else if path
                    .to_str()
                    .map(|p| code_language(p).is_some())
                    .unwrap_or(false)
                    && files.len() < 500
                {
                    files.push(path);
                }
            }
        }
        files.sort();
    }
    let mut symbols = Vec::new();
    for path in files {
        let Ok(text) = std::fs::read_to_string(&path) else {
            continue;
        };
        if text.len() > 2 * 1024 * 1024 {
            continue;
        }
        let rel = path
            .strip_prefix(root)
            .unwrap_or(&path)
            .to_string_lossy()
            .to_string();
        let language = code_language(&rel).unwrap_or("text");
        for (index, line) in text.lines().enumerate() {
            if let Some((kind, name)) = extract_symbols_from_line(line) {
                symbols.push(json!({
                    "path": rel,
                    "language": language,
                    "line": index + 1,
                    "kind": kind,
                    "name": name,
                    "text": line.trim().chars().take(200).collect::<String>(),
                }));
            }
        }
    }
    symbols
}

fn apply_unified_patch_text(ctx: &ToolContext, patch: &str) -> Result<Vec<(PathBuf, String)>, Error> {
    let mut results: Vec<(PathBuf, String)> = Vec::new();
    let mut target: Option<PathBuf> = None;
    let mut base_lines: Vec<String> = Vec::new();
    let mut hunks: Vec<(Vec<String>, Vec<String>)> = Vec::new();
    let mut current_old: Vec<String> = Vec::new();
    let mut current_new: Vec<String> = Vec::new();
    let mut in_hunk = false;

    fn flush_hunk(
        hunks: &mut Vec<(Vec<String>, Vec<String>)>,
        current_old: &mut Vec<String>,
        current_new: &mut Vec<String>,
        in_hunk: &mut bool,
    ) {
        if *in_hunk {
            hunks.push((std::mem::take(current_old), std::mem::take(current_new)));
            *in_hunk = false;
        }
    }

    fn apply_hunks(
        ctx: &ToolContext,
        target: PathBuf,
        mut lines: Vec<String>,
        hunks: &[(Vec<String>, Vec<String>)],
    ) -> Result<String, Error> {
        for (old, new) in hunks {
            if old.is_empty() {
                lines.extend(new.iter().cloned());
                continue;
            }
            let position = lines
                .windows(old.len())
                .position(|window| window == old.as_slice());
            let Some(position) = position else {
                return Err(tool_string_error(
                    "PATCH_CONTEXT_NOT_FOUND",
                    format!("补丁上下文不匹配: {}", target.display()),
                ));
            };
            lines.splice(position..position + old.len(), new.iter().cloned());
        }
        let _ = ctx;
        Ok(lines.join("\n"))
    }

    for line in patch.lines() {
        if let Some(rest) = line.strip_prefix("+++ ") {
            flush_hunk(&mut hunks, &mut current_old, &mut current_new, &mut in_hunk);
            if let Some(old_target) = target.take() {
                let content = apply_hunks(ctx, old_target.clone(), base_lines.clone(), &hunks)?;
                results.push((old_target, content));
            }
            let path = rest.split('\t').next().unwrap_or("").trim();
            let path = path.strip_prefix("b/").unwrap_or(path);
            if path.is_empty() || path == "/dev/null" {
                target = None;
                base_lines.clear();
                hunks.clear();
                continue;
            }
            let path_buf = resolve_ctx_path(ctx, path)?;
            let content = std::fs::read_to_string(&path_buf).unwrap_or_default();
            base_lines = content.split('\n').map(str::to_string).collect();
            target = Some(path_buf);
            hunks.clear();
            continue;
        }
        if line.starts_with("--- ") || line.starts_with("diff ") {
            continue;
        }
        if line.starts_with("@@") {
            flush_hunk(&mut hunks, &mut current_old, &mut current_new, &mut in_hunk);
            in_hunk = true;
            continue;
        }
        if target.is_none() {
            continue;
        }
        if !in_hunk {
            continue;
        }
        if let Some(rest) = line.strip_prefix(' ') {
            current_old.push(rest.to_string());
            current_new.push(rest.to_string());
        } else if let Some(rest) = line.strip_prefix('-') {
            current_old.push(rest.to_string());
        } else if let Some(rest) = line.strip_prefix('+') {
            current_new.push(rest.to_string());
        } else if line.starts_with("\\ No newline") {
            continue;
        }
    }
    flush_hunk(&mut hunks, &mut current_old, &mut current_new, &mut in_hunk);
    if let Some(old_target) = target.take() {
        let content = apply_hunks(ctx, old_target.clone(), base_lines.clone(), &hunks)?;
        results.push((old_target, content));
    }
    if results.is_empty() {
        return Err(tool_string_error("INVALID_PATCH", "补丁中没有可应用的 +++ 文件段"));
    }
    Ok(results)
}

pub fn build_tools() -> Vec<ToolDef> {
    let mut out = Vec::new();
    let path_prop = |extra: Value| -> Value {
        let mut map = serde_json::Map::new();
        map.insert("path".into(), json!({"type": "string", "description": "工作目录内路径"}));
        if let Some(extra) = extra.as_object() {
            for (k, v) in extra {
                map.insert(k.clone(), v.clone());
            }
        }
        Value::Object(map)
    };
    out.push(adv_tool("apply_patch", "应用补丁", "在工作目录中应用 unified diff 补丁。", path_prop(json!({"patch": {"type": "string"}, "old_text": {"type": "string"}, "new_text": {"type": "string"}, "replace_all": {"type": "boolean"}})), &[], true, TrustLevel::Act, 20_000));
    out.push(adv_tool("code_map", "代码地图", "扫描工作区源码文件与符号数量。", json!({}), &[], false, TrustLevel::Read, 20_000));
    out.push(adv_tool("code_symbols", "代码符号", "列出工作区或指定文件的代码符号。", json!({"path": {"type": "string"}, "query": {"type": "string"}}), &[], false, TrustLevel::Read, 20_000));
    out.push(adv_tool("code_outline", "文件大纲", "列出指定文件的代码符号大纲。", path_prop(json!({})), &["path"], false, TrustLevel::Read, 20_000));
    out.push(adv_tool("code_navigate", "代码导航", "查找符号定义与引用。", json!({"symbol": {"type": "string"}, "kind": {"type": "string"}}), &["symbol"], false, TrustLevel::Read, 20_000));
    out.push(adv_tool("browser_request", "浏览器请求", "发起 HTTP 请求（受域名/私网审批策略约束）。", json!({"method": {"type": "string"}, "url": {"type": "string"}, "headers": {"type": "object"}, "body": {}}), &["url"], true, TrustLevel::Act, 30_000));
    out.push(adv_tool("browser_upload", "浏览器上传", "向页面文件输入框上传工作区文件（CDP）。", json!({"selector": {"type": "string"}, "path": {"type": "string"}}), &["selector", "path"], true, TrustLevel::Submit, 30_000));
    out.push(adv_tool("browser_download", "浏览器下载", "下载 URL 内容到工作区文件。", json!({"url": {"type": "string"}, "path": {"type": "string"}}), &["url"], true, TrustLevel::Act, 30_000));
    out.push(adv_tool("browser_cookies", "浏览器 Cookie", "读取浏览器当前 Cookie 元数据。", json!({}), &[], false, TrustLevel::Read, 15_000));
    out.push(adv_tool("browser_new_tab", "新建标签", "新建浏览器标签并切换过去。", json!({"url": {"type": "string"}}), &["url"], true, TrustLevel::Act, 30_000));
    out.push(adv_tool("browser_switch_tab", "切换标签", "切换到指定浏览器标签。", json!({"tabId": {"type": "string"}}), &["tabId"], true, TrustLevel::Act, 20_000));
    out.push(adv_tool("computer_status", "桌面适配器", "列出可用桌面自动化后端/适配器。", json!({}), &[], false, TrustLevel::Read, 10_000));
    out.push(adv_tool("office_template", "文档模板填充", "用 {{key}} 替换 DOCX/XLSX/PPTX/文本模板变量。", json!({"path": {"type": "string"}, "outputPath": {"type": "string"}, "values": {"type": "object"}}), &["path", "values"], true, TrustLevel::Act, 30_000));
    out.push(adv_tool("office_render_check", "文档渲染检查", "检查 Office/PDF 结构、文本非空与基本可渲染性。", path_prop(json!({})), &["path"], false, TrustLevel::Read, 30_000));
    out.push(adv_tool("office_to_pdf", "生成 PDF", "把文档转换为 PDF（内置 PDF 生成器）。", json!({"path": {"type": "string"}, "outputPath": {"type": "string"}}), &["path"], true, TrustLevel::Act, 30_000));
    out.push(adv_tool("memory_link", "关联记忆", "在两条记忆之间建立关系。", json!({"fromId": {"type": "string"}, "toId": {"type": "string"}, "relation": {"type": "string"}}), &["fromId", "toId"], true, TrustLevel::Act, 10_000));
    out.push(adv_tool("memory_relations", "记忆关系", "列出记忆关系图或指定记忆的关系。", json!({"memoryId": {"type": "string"}}), &[], false, TrustLevel::Read, 10_000));
    out.push(adv_tool("memory_merge", "合并记忆", "合并重复/冲突记忆并归档旧项。", json!({"id": {"type": "string"}, "otherId": {"type": "string"}}), &["id", "otherId"], true, TrustLevel::Act, 10_000));
    out.push(adv_tool("memory_extract", "提炼记忆", "从文本提炼记忆候选（本地或命令适配器；persist=true 会写入记忆）。", json!({"text": {"type": "string"}, "persist": {"type": "boolean"}}), &["text"], true, TrustLevel::Act, 15_000));
    out.push(adv_tool("memory_sync_project", "同步项目记忆", "从 AGENTS.md 双向同步项目记忆。", json!({"workdir": {"type": "string"}}), &[], true, TrustLevel::Act, 15_000));
    out.push(adv_tool("skill_run", "运行技能", "在沙箱工作目录中运行技能 entrypoint。", json!({"skillId": {"type": "string"}, "input": {"type": "string"}, "env": {"type": "object"}}), &["skillId"], true, TrustLevel::Act, 40_000));
    out.push(adv_tool("ask_bot", "询问 Bot", "向其他 Bot 发送消息并触发其运行（需首次联系授权）。", json!({"toBotId": {"type": "string"}, "body": {"type": "string"}}), &["toBotId", "body"], true, TrustLevel::Submit, 30_000));
    out.push(adv_tool("send_to_bot", "发送给 Bot", "向其他 Bot 发送消息（需首次联系授权）。", json!({"toBotId": {"type": "string"}, "body": {"type": "string"}}), &["toBotId", "body"], true, TrustLevel::Submit, 15_000));
    out.push(adv_tool("read_bot_chats", "Bot 消息", "读取当前 Bot 与其他 Bot 的消息。", json!({"targetBotId": {"type": "string"}}), &[], false, TrustLevel::Read, 10_000));
    out.push(adv_tool("group_plan", "创建群计划", "在当前群聊中创建并立即启动协作计划与任务分派。", json!({"title": {"type": "string"}, "tasks": {"type": "array"}, "maxConcurrent": {"type": "integer"}, "timeoutSeconds": {"type": "integer"}}), &["tasks"], true, TrustLevel::Act, 20_000));
    out.push(adv_tool("group_plan_status", "群计划状态", "查询协作计划状态。", json!({"planId": {"type": "string"}}), &["planId"], false, TrustLevel::Read, 10_000));
    out.push(adv_tool("group_pause", "暂停群计划", "暂停协作计划执行。", json!({"planId": {"type": "string"}}), &["planId"], true, TrustLevel::Act, 10_000));
    out.push(adv_tool("task_spawn", "派发子任务", "创建并启动子任务运行。", json!({"title": {"type": "string"}, "instruction": {"type": "string"}, "assigneeBotId": {"type": "string"}}), &["instruction"], true, TrustLevel::Act, 30_000));
    out.push(adv_tool("assign_task", "指派任务", "把任务指派给指定 Bot 并启动。", json!({"title": {"type": "string"}, "instruction": {"type": "string"}, "assigneeBotId": {"type": "string"}}), &["instruction", "assigneeBotId"], true, TrustLevel::Act, 30_000));
    out.push(adv_tool("task_status", "任务状态", "查询子任务状态与结果。", json!({"taskId": {"type": "string"}}), &["taskId"], false, TrustLevel::Read, 10_000));
    out.push(adv_tool("task_message", "任务消息", "向子任务会话发送新消息。", json!({"taskId": {"type": "string"}, "text": {"type": "string"}}), &["taskId", "text"], true, TrustLevel::Act, 30_000));
    out.push(adv_tool("task_cancel", "取消任务", "取消子任务活动运行。", json!({"taskId": {"type": "string"}}), &["taskId"], true, TrustLevel::Act, 15_000));
    out.push(adv_tool("provider_list", "Provider 列表", "列出模型 Provider 目录。", json!({}), &[], false, TrustLevel::Read, 10_000));
    out.push(adv_tool("usage_query", "用量查询", "查询 token/费用统计。", json!({"sessionId": {"type": "string"}}), &[], false, TrustLevel::Read, 10_000));
    out.push(adv_tool("comfyui_workflow", "ComfyUI 工作流", "提交 ComfyUI 工作流并等待或异步轮询。", json!({"workflow": {"type": "object"}, "endpoint": {"type": "string"}, "wait": {"type": "boolean"}, "timeoutSeconds": {"type": "integer"}}), &["workflow"], true, TrustLevel::Act, 130_000));
    out.push(adv_tool("media_job_status", "媒体任务状态", "查询异步媒体任务状态。", json!({"jobId": {"type": "string"}}), &["jobId"], false, TrustLevel::Read, 20_000));
    out.push(adv_tool("auto_check_list", "自动检查", "列出自动检查任务。", json!({}), &[], false, TrustLevel::Read, 10_000));
    out.push(adv_tool("attachment_store", "保存附件", "把工作区文件登记为会话附件并提取文本。", json!({"path": {"type": "string"}, "name": {"type": "string"}, "mime": {"type": "string"}}), &["path"], true, TrustLevel::Act, 30_000));
    out.push(adv_tool("attachments_list", "附件列表", "列出当前会话附件。", json!({}), &[], false, TrustLevel::Read, 10_000));
    out.push(adv_tool("attachment_read", "读取附件", "读取附件元数据与提取文本。", json!({"attachmentId": {"type": "string"}}), &["attachmentId"], false, TrustLevel::Read, 10_000));
    out.push(adv_tool("work_location_add", "添加工作位置", "给当前会话添加额外工作目录。", json!({"path": {"type": "string"}, "label": {"type": "string"}, "readOnly": {"type": "boolean"}}), &["path"], true, TrustLevel::Act, 10_000));
    out.push(adv_tool("work_location_list", "工作位置列表", "列出当前会话工作位置。", json!({}), &[], false, TrustLevel::Read, 10_000));
    out.push(adv_tool("work_location_remove", "移除工作位置", "移除工作位置。", json!({"id": {"type": "string"}}), &["id"], true, TrustLevel::Act, 10_000));
    out.push(adv_tool("folder_lock_acquire", "获取目录锁", "锁定目录防止其他会话写入。", json!({"path": {"type": "string"}, "ttlSeconds": {"type": "integer"}}), &["path"], true, TrustLevel::Act, 10_000));
    out.push(adv_tool("folder_lock_release", "释放目录锁", "释放目录写锁。", json!({"path": {"type": "string"}}), &["path"], true, TrustLevel::Act, 10_000));
    out.push(adv_tool("folder_lock_status", "目录锁状态", "列出目录锁。", json!({}), &[], false, TrustLevel::Read, 10_000));
    out.push(adv_tool("calendar_list", "日程列表", "列出日历事件。", json!({}), &[], false, TrustLevel::Read, 10_000));
    out.push(adv_tool("calendar_add", "新增日程", "创建日历事件。", json!({"title": {"type": "string"}, "startAt": {"type": "string"}, "endAt": {"type": "string"}, "location": {"type": "string"}, "notes": {"type": "string"}}), &["title", "startAt"], true, TrustLevel::Act, 10_000));
    out.push(adv_tool("calendar_delete", "删除日程", "删除日历事件。", json!({"id": {"type": "string"}}), &["id"], true, TrustLevel::Act, 10_000));
    out.push(adv_tool("contacts_list", "通讯录列表", "列出或搜索联系人。", json!({"q": {"type": "string"}}), &[], false, TrustLevel::Read, 10_000));
    out.push(adv_tool("contacts_add", "新增联系人", "创建联系人。", json!({"name": {"type": "string"}, "email": {"type": "string"}, "phone": {"type": "string"}, "notes": {"type": "string"}}), &["name"], true, TrustLevel::Act, 10_000));
    out.push(adv_tool("contacts_search", "搜索联系人", "按关键词搜索联系人。", json!({"q": {"type": "string"}}), &[], false, TrustLevel::Read, 10_000));
    out.push(adv_tool("contacts_delete", "删除联系人", "删除联系人。", json!({"id": {"type": "string"}}), &["id"], true, TrustLevel::Act, 10_000));
    out.push(adv_tool("connector_call", "调用连接器", "调用通用 HTTP 连接器。", json!({"connectorId": {"type": "string"}, "path": {"type": "string"}, "method": {"type": "string"}, "body": {}}), &["connectorId"], true, TrustLevel::Act, 30_000));
    out.push(adv_tool("plugin_list", "插件列表", "列出已安装插件。", json!({}), &[], false, TrustLevel::Read, 10_000));
    out.push(adv_tool("channel_send", "渠道发送", "通过渠道 replyUrl 发送格式化消息。", json!({"channelId": {"type": "string"}, "text": {"type": "string"}}), &["channelId", "text"], true, TrustLevel::Submit, 20_000));
    out.push(adv_tool("remote_status", "远程配对状态", "列出本机回环远程配对与命令能力。", json!({}), &[], false, TrustLevel::Read, 10_000));
    out.push(adv_tool("acp_status", "ACP 状态", "列出外部 Agent 与 ACP 会话。", json!({}), &[], false, TrustLevel::Read, 10_000));
    out.push(adv_tool("chat_search", "搜索聊天", "搜索会话消息历史。", json!({"q": {"type": "string"}, "sessionId": {"type": "string"}, "limit": {"type": "integer"}}), &["q"], false, TrustLevel::Read, 10_000));
    out.push(adv_tool("sandbox_adapters", "沙箱适配器", "列出沙箱/运行环境适配器能力。", json!({}), &[], false, TrustLevel::Read, 10_000));
    out.push(adv_tool("python_run", "运行 Python", "在沙箱中运行 Python 代码片段。", json!({"code": {"type": "string"}, "timeoutSeconds": {"type": "integer"}}), &["code"], true, TrustLevel::Act, 60_000));
    out.push(adv_tool("js_run", "运行 JS", "在沙箱中运行 JavaScript 代码片段。", json!({"code": {"type": "string"}, "timeoutSeconds": {"type": "integer"}}), &["code"], true, TrustLevel::Act, 60_000));
    out.push(adv_tool("background_recover", "恢复后台任务", "以相同命令重新启动已丢失的后台任务。", json!({"taskId": {"type": "string"}}), &["taskId"], true, TrustLevel::Act, 20_000));
    out
}

// @@APPEND@@

// ─────────────────────────── Secret vault ───────────────────────────

static SECRET_VAULT: LazyLock<StdMutex<HashMap<String, String>>> =
    LazyLock::new(|| StdMutex::new(HashMap::new()));

fn valid_secret_name(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 128
        && name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '-' | '.'))
}

pub fn secret_set(name: &str, value: &str) -> Result<(), String> {
    if !valid_secret_name(name) {
        return Err("密钥名只能包含字母、数字、_、-、.，长度 1-128".into());
    }
    if value.len() > 16 * 1024 {
        return Err("密钥值不能超过 16KB".into());
    }
    SECRET_VAULT
        .lock()
        .map_err(|_| "密钥库锁失败".to_string())?
        .insert(name.to_string(), value.to_string());
    Ok(())
}

pub fn secret_delete(name: &str) -> bool {
    SECRET_VAULT
        .lock()
        .map(|mut vault| vault.remove(name).is_some())
        .unwrap_or(false)
}

pub fn secret_names() -> Vec<String> {
    let mut names: Vec<String> = SECRET_VAULT
        .lock()
        .map(|vault| vault.keys().cloned().collect())
        .unwrap_or_default();
    names.sort();
    names
}

/// Resolve a secret from the in-memory vault first, then the process environment.
pub fn lookup_secret(name: &str) -> Option<String> {
    if let Ok(vault) = SECRET_VAULT.lock() {
        if let Some(value) = vault.get(name) {
            if !value.is_empty() {
                return Some(value.clone());
            }
        }
    }
    std::env::var(name).ok().filter(|value| !value.is_empty())
}

pub fn masked_vault_info() -> Value {
    let entries: Vec<Value> = secret_names()
        .into_iter()
        .map(|name| json!({"name": name, "masked": "********"}))
        .collect();
    json!({"entries": entries, "storage": "memory"})
}

// ─────────────────────────── Local embedding ───────────────────────────

pub fn local_embedding(text: &str) -> Vec<f32> {
    let dim = 64usize;
    let mut vector = vec![0.0f32; dim];
    let lower = text.to_lowercase();
    let mut token = String::new();
    let mut tokens: Vec<String> = Vec::new();
    for ch in lower.chars() {
        if ch.is_alphanumeric() || ch == '_' || ('\u{4e00}'..='\u{9fff}').contains(&ch) {
            token.push(ch);
        } else if !token.is_empty() {
            tokens.push(std::mem::take(&mut token));
        }
    }
    if !token.is_empty() {
        tokens.push(token);
    }
    for token in tokens {
        let mut hash: u64 = 0xcbf29ce484222325;
        for byte in token.as_bytes() {
            hash ^= *byte as u64;
            hash = hash.wrapping_mul(0x100000001b3);
        }
        vector[(hash as usize) % dim] += 1.0;
    }
    let norm = vector.iter().map(|v| v * v).sum::<f32>().sqrt();
    if norm > 0.0 {
        for value in &mut vector {
            *value /= norm;
        }
    }
    vector
}

pub fn cosine_similarity(a: &[f32], b: &[f32]) -> f32 {
    let len = a.len().min(b.len());
    let mut dot = 0.0f32;
    let mut na = 0.0f32;
    let mut nb = 0.0f32;
    for i in 0..len {
        dot += a[i] * b[i];
        na += a[i] * a[i];
        nb += b[i] * b[i];
    }
    if na == 0.0 || nb == 0.0 {
        0.0
    } else {
        dot / (na.sqrt() * nb.sqrt())
    }
}

// ─────────────────────────── Schema ───────────────────────────

pub async fn migrate(pool: &SqlitePool) -> Result<(), sqlx::Error> {
    let statements = [
        "CREATE TABLE IF NOT EXISTS providers(\
            id TEXT PRIMARY KEY, name TEXT NOT NULL, kind TEXT NOT NULL DEFAULT 'openai',\
            base_url TEXT, token_env TEXT, models_json TEXT NOT NULL DEFAULT '[]',\
            default_model TEXT, enabled INTEGER NOT NULL DEFAULT 1,\
            input_price_micros_per_1k INTEGER NOT NULL DEFAULT 0,\
            output_price_micros_per_1k INTEGER NOT NULL DEFAULT 0,\
            created_at TEXT NOT NULL, updated_at TEXT NOT NULL)",
        "CREATE TABLE IF NOT EXISTS usage_records(\
            id TEXT PRIMARY KEY, run_id TEXT NOT NULL UNIQUE, session_id TEXT NOT NULL,\
            bot_id TEXT, engine TEXT, model_id TEXT,\
            input_tokens INTEGER NOT NULL DEFAULT 0, output_tokens INTEGER NOT NULL DEFAULT 0,\
            total_tokens INTEGER NOT NULL DEFAULT 0, cost_micros INTEGER NOT NULL DEFAULT 0,\
            created_at TEXT NOT NULL)",
        "CREATE INDEX IF NOT EXISTS idx_usage_session ON usage_records(session_id, created_at)",
        "CREATE TABLE IF NOT EXISTS attachments(\
            id TEXT PRIMARY KEY, session_id TEXT NOT NULL, name TEXT NOT NULL,\
            mime TEXT NOT NULL DEFAULT 'application/octet-stream', size INTEGER NOT NULL,\
            sha256 TEXT NOT NULL, path TEXT NOT NULL, kind TEXT NOT NULL DEFAULT 'binary',\
            extracted_text TEXT NOT NULL DEFAULT '', metadata_json TEXT NOT NULL DEFAULT '{}',\
            created_at TEXT NOT NULL)",
        "CREATE INDEX IF NOT EXISTS idx_attachments_session ON attachments(session_id, created_at)",
        "CREATE TABLE IF NOT EXISTS memory_relations(\
            id TEXT PRIMARY KEY, from_id TEXT NOT NULL, to_id TEXT NOT NULL,\
            relation TEXT NOT NULL DEFAULT 'related', created_at TEXT NOT NULL,\
            UNIQUE(from_id, to_id, relation))",
        "CREATE TABLE IF NOT EXISTS skill_files(\
            skill_id TEXT NOT NULL, path TEXT NOT NULL, content TEXT NOT NULL DEFAULT '',\
            executable INTEGER NOT NULL DEFAULT 0, PRIMARY KEY(skill_id, path))",
        "CREATE TABLE IF NOT EXISTS bot_contacts(\
            id TEXT PRIMARY KEY, bot_id TEXT NOT NULL, target_bot_id TEXT NOT NULL,\
            status TEXT NOT NULL DEFAULT 'pending', created_at TEXT NOT NULL,\
            updated_at TEXT NOT NULL, UNIQUE(bot_id, target_bot_id))",
        "CREATE TABLE IF NOT EXISTS bot_messages(\
            id TEXT PRIMARY KEY, from_bot TEXT NOT NULL, to_bot TEXT NOT NULL,\
            session_id TEXT, body TEXT NOT NULL, reply_to TEXT,\
            status TEXT NOT NULL DEFAULT 'pending', created_at TEXT NOT NULL)",
        "CREATE TABLE IF NOT EXISTS group_plans(\
            id TEXT PRIMARY KEY, group_id TEXT NOT NULL, session_id TEXT,\
            title TEXT NOT NULL, status TEXT NOT NULL DEFAULT 'draft',\
            created_at TEXT NOT NULL, updated_at TEXT NOT NULL)",
        "CREATE TABLE IF NOT EXISTS group_tasks(\
            id TEXT PRIMARY KEY, plan_id TEXT NOT NULL, group_id TEXT NOT NULL,\
            title TEXT NOT NULL, instruction TEXT NOT NULL, assignee_bot_id TEXT,\
            status TEXT NOT NULL DEFAULT 'pending', depends_on TEXT NOT NULL DEFAULT '[]',\
            session_id TEXT, run_id TEXT, result TEXT, error TEXT,\
            created_at TEXT NOT NULL, updated_at TEXT NOT NULL)",
        "CREATE INDEX IF NOT EXISTS idx_group_tasks_plan ON group_tasks(plan_id, created_at)",
        "CREATE TABLE IF NOT EXISTS tasks(\
            id TEXT PRIMARY KEY, title TEXT NOT NULL, instruction TEXT NOT NULL,\
            parent_session_id TEXT, parent_run_id TEXT, assignee_bot_id TEXT,\
            group_id TEXT, plan_id TEXT, session_id TEXT, run_id TEXT,\
            status TEXT NOT NULL DEFAULT 'pending', result TEXT, error TEXT,\
            created_at TEXT NOT NULL, updated_at TEXT NOT NULL)",
        "CREATE INDEX IF NOT EXISTS idx_tasks_parent ON tasks(parent_session_id, created_at)",
        "CREATE TABLE IF NOT EXISTS work_locations(\
            id TEXT PRIMARY KEY, session_id TEXT NOT NULL, path TEXT NOT NULL,\
            label TEXT NOT NULL DEFAULT '', read_only INTEGER NOT NULL DEFAULT 0,\
            created_at TEXT NOT NULL, UNIQUE(session_id, path))",
        "CREATE TABLE IF NOT EXISTS folder_locks(\
            path TEXT PRIMARY KEY, session_id TEXT NOT NULL,\
            acquired_at TEXT NOT NULL, expires_at TEXT)",
        "CREATE TABLE IF NOT EXISTS auto_checks(\
            id TEXT PRIMARY KEY, bot_id TEXT, group_id TEXT, session_id TEXT,\
            title TEXT NOT NULL, prompt TEXT NOT NULL, schedule TEXT NOT NULL,\
            timezone TEXT NOT NULL DEFAULT 'local', enabled INTEGER NOT NULL DEFAULT 1,\
            last_run_at TEXT, next_run_at TEXT, last_status TEXT, last_error TEXT,\
            created_at TEXT NOT NULL, updated_at TEXT NOT NULL)",
        "CREATE TABLE IF NOT EXISTS media_jobs(\
            id TEXT PRIMARY KEY, session_id TEXT NOT NULL, kind TEXT NOT NULL DEFAULT 'comfyui',\
            endpoint TEXT NOT NULL, prompt_id TEXT, status TEXT NOT NULL DEFAULT 'submitted',\
            result_json TEXT NOT NULL DEFAULT '{}', created_at TEXT NOT NULL,\
            updated_at TEXT NOT NULL)",
        "CREATE TABLE IF NOT EXISTS plugins(\
            id TEXT PRIMARY KEY, name TEXT NOT NULL UNIQUE, version TEXT NOT NULL DEFAULT '0.0.0',\
            description TEXT NOT NULL DEFAULT '', install_dir TEXT NOT NULL DEFAULT '',\
            manifest_json TEXT NOT NULL DEFAULT '{}', mcp_json TEXT NOT NULL DEFAULT '{}',\
            skills_json TEXT NOT NULL DEFAULT '[]', enabled INTEGER NOT NULL DEFAULT 1,\
            created_at TEXT NOT NULL, updated_at TEXT NOT NULL)",
        "CREATE TABLE IF NOT EXISTS connectors(\
            id TEXT PRIMARY KEY, name TEXT NOT NULL UNIQUE, kind TEXT NOT NULL DEFAULT 'http',\
            endpoint TEXT NOT NULL DEFAULT '', token_env TEXT,\
            enabled INTEGER NOT NULL DEFAULT 1, config_json TEXT NOT NULL DEFAULT '{}',\
            created_at TEXT NOT NULL, updated_at TEXT NOT NULL)",
        "CREATE TABLE IF NOT EXISTS calendar_events(\
            id TEXT PRIMARY KEY, title TEXT NOT NULL, start_at TEXT NOT NULL,\
            end_at TEXT, location TEXT NOT NULL DEFAULT '', notes TEXT NOT NULL DEFAULT '',\
            created_at TEXT NOT NULL, updated_at TEXT NOT NULL)",
        "CREATE TABLE IF NOT EXISTS contacts(\
            id TEXT PRIMARY KEY, name TEXT NOT NULL, email TEXT NOT NULL DEFAULT '',\
            phone TEXT NOT NULL DEFAULT '', notes TEXT NOT NULL DEFAULT '',\
            created_at TEXT NOT NULL, updated_at TEXT NOT NULL)",
        "CREATE TABLE IF NOT EXISTS remote_pairs(\
            id TEXT PRIMARY KEY, code_hash TEXT NOT NULL, token_hash TEXT,\
            device_name TEXT NOT NULL DEFAULT 'phone', status TEXT NOT NULL DEFAULT 'pending',\
            created_at TEXT NOT NULL, approved_at TEXT, expires_at TEXT)",
        "CREATE TABLE IF NOT EXISTS remote_commands(\
            id TEXT PRIMARY KEY, pair_id TEXT NOT NULL, kind TEXT NOT NULL,\
            payload_json TEXT NOT NULL DEFAULT '{}', status TEXT NOT NULL DEFAULT 'pending',\
            result_json TEXT NOT NULL DEFAULT '{}', created_at TEXT NOT NULL,\
            updated_at TEXT NOT NULL)",
        "CREATE TABLE IF NOT EXISTS external_agents(\
            id TEXT PRIMARY KEY, name TEXT NOT NULL, command TEXT NOT NULL,\
            args_json TEXT NOT NULL DEFAULT '[]', env_json TEXT NOT NULL DEFAULT '{}',\
            enabled INTEGER NOT NULL DEFAULT 1, created_at TEXT NOT NULL, updated_at TEXT NOT NULL)",
        "CREATE TABLE IF NOT EXISTS acp_sessions(\
            id TEXT PRIMARY KEY, agent_id TEXT, session_id TEXT, status TEXT NOT NULL DEFAULT 'open',\
            created_at TEXT NOT NULL, updated_at TEXT NOT NULL)",
    ];
    for statement in statements {
        sqlx::query(statement).execute(pool).await?;
    }
    crate::ensure_column(pool, "routines", "preauth_tools", "TEXT NOT NULL DEFAULT '[]'").await?;
    crate::ensure_column(pool, "routines", "notify_url", "TEXT").await?;
    crate::ensure_column(pool, "mcp_servers", "transport", "TEXT NOT NULL DEFAULT 'stdio'").await?;
    crate::ensure_column(pool, "mcp_servers", "url", "TEXT").await?;
    crate::ensure_column(pool, "mcp_servers", "sandbox", "INTEGER NOT NULL DEFAULT 0").await?;
    crate::ensure_column(pool, "channels", "config_json", "TEXT NOT NULL DEFAULT '{}'").await?;
    crate::ensure_column(pool, "background_tasks", "workdir", "TEXT").await?;
    crate::ensure_column(pool, "background_tasks", "pty", "INTEGER NOT NULL DEFAULT 0").await?;
    crate::ensure_column(pool, "background_tasks", "recovered_from", "TEXT").await?;
    crate::ensure_column(pool, "skills", "files_json", "TEXT NOT NULL DEFAULT '[]'").await?;
    crate::ensure_column(pool, "skills", "entrypoint", "TEXT").await?;
    crate::ensure_column(pool, "bot_messages", "parent_session_id", "TEXT").await?;
    crate::ensure_column(pool, "bot_messages", "parent_run_id", "TEXT").await?;
    crate::ensure_column(pool, "group_plans", "max_concurrent", "INTEGER NOT NULL DEFAULT 0").await?;
    crate::ensure_column(pool, "group_plans", "timeout_seconds", "INTEGER NOT NULL DEFAULT 0").await?;
    crate::ensure_column(pool, "group_plans", "deadline_at", "TEXT").await?;
    crate::ensure_column(pool, "group_plans", "error", "TEXT").await?;
    Ok(())
}

// ─────────────────────────── Tool execution ───────────────────────────

pub async fn execute_tool(
    def: &ToolDef,
    args: &Value,
    ctx: &ToolContext,
) -> Result<Value, Error> {
    let Some(obj) = args.as_object() else {
        return Err(crate::tools::tool_error(
            "INVALID_TOOL_ARGS",
            "工具参数必须是 JSON 对象",
            true,
        ));
    };
    let reject = |allowed: &[&str]| crate::tools::reject_unknown_args(obj, allowed);
    match def.name.as_str() {
        "apply_patch" => {
            reject(&["patch", "path", "old_text", "new_text", "replace_all"])?;
            let mut applied = Vec::new();
            if let Some(patch) = crate::tools::string_arg(args, "patch") {
                let patched = apply_unified_patch_text(ctx, patch)?;
                for (path, content) in patched {
                    crate::advanced::check_folder_lock(ctx, &path).await?;
                    if let Some(parent) = path.parent() {
                        tokio::fs::create_dir_all(parent)
                            .await
                            .map_err(|e| tool_string_error("PATCH_WRITE_FAILED", format!("创建目录失败: {e}")))?;
                    }
                    tokio::fs::write(&path, content.as_bytes())
                        .await
                        .map_err(|e| tool_string_error("PATCH_WRITE_FAILED", format!("写入补丁失败: {e}")))?;
                    applied.push(json!({"path": path.to_string_lossy(), "bytes": content.len()}));
                }
            } else {
                let raw = crate::tools::string_arg(args, "path")
                    .ok_or_else(|| tool_string_error("INVALID_PATCH", "需要 path 或 patch"))?;
                let old_text = crate::tools::string_arg(args, "old_text")
                    .filter(|v| !v.is_empty())
                    .ok_or_else(|| tool_string_error("INVALID_PATCH", "缺少 old_text"))?;
                let new_text = crate::tools::string_arg(args, "new_text")
                    .ok_or_else(|| tool_string_error("INVALID_PATCH", "缺少 new_text"))?;
                let path = resolve_ctx_path(ctx, raw)?;
                check_folder_lock(ctx, &path).await?;
                let content = tokio::fs::read_to_string(&path)
                    .await
                    .map_err(|e| tool_string_error("FILE_READ_FAILED", format!("读取文件失败: {e}")))?;
                let replace_all = crate::tools::bool_arg(args, "replace_all").unwrap_or(false);
                let count = content.matches(old_text).count();
                if count == 0 {
                    return Err(tool_string_error("PATCH_CONTEXT_NOT_FOUND", "找不到 old_text"));
                }
                if count > 1 && !replace_all {
                    return Err(tool_string_error("PATCH_NOT_UNIQUE", "old_text 多处匹配"));
                }
                let updated = if replace_all {
                    content.replace(old_text, new_text)
                } else {
                    content.replacen(old_text, new_text, 1)
                };
                tokio::fs::write(&path, updated.as_bytes())
                    .await
                    .map_err(|e| tool_string_error("PATCH_WRITE_FAILED", format!("写入失败: {e}")))?;
                applied.push(json!({"path": raw, "replaced": if replace_all { count } else { 1 }}));
            }
            Ok(json!({"ok": true, "files": applied}))
        }
        "code_map" => {
            reject(&[])?;
            let symbols = scan_code_symbols(&ctx.workdir, None);
            let mut files: HashMap<String, (String, usize)> = HashMap::new();
            for symbol in &symbols {
                let path = symbol["path"].as_str().unwrap_or("").to_string();
                let language = symbol["language"].as_str().unwrap_or("").to_string();
                let entry = files.entry(path).or_insert((language, 0));
                entry.1 += 1;
            }
            let mut list: Vec<Value> = files
                .into_iter()
                .map(|(path, (language, count))| json!({"path": path, "language": language, "symbols": count}))
                .collect();
            list.sort_by(|a, b| a["path"].as_str().cmp(&b["path"].as_str()));
            Ok(json!({"ok": true, "files": list, "totalSymbols": symbols.len()}))
        }
        "code_symbols" => {
            reject(&["path", "query"])?;
            let only = match crate::tools::string_arg(args, "path") {
                Some(path) => Some(resolve_ctx_path(ctx, path)?),
                None => None,
            };
            let mut symbols = scan_code_symbols(&ctx.workdir, only.as_deref());
            if let Some(query) = crate::tools::string_arg(args, "query") {
                let q = query.to_lowercase();
                symbols.retain(|s| s["name"].as_str().unwrap_or("").to_lowercase().contains(&q));
            }
            Ok(json!({"ok": true, "symbols": symbols}))
        }
        "code_outline" => {
            reject(&["path"])?;
            let raw = crate::tools::string_arg(args, "path")
                .ok_or_else(|| tool_string_error("INVALID_TOOL_ARGS", "缺少 path"))?;
            let path = resolve_ctx_path(ctx, raw)?;
            if !path.exists() {
                return Err(tool_string_error("FILE_NOT_FOUND", "文件不存在"));
            }
            let symbols = scan_code_symbols(&ctx.workdir, Some(&path));
            Ok(json!({"ok": true, "path": raw, "symbols": symbols}))
        }
        "code_navigate" => {
            reject(&["symbol", "kind"])?;
            let symbol = crate::tools::string_arg(args, "symbol")
                .filter(|v| !v.is_empty())
                .ok_or_else(|| tool_string_error("INVALID_TOOL_ARGS", "缺少 symbol"))?;
            let kind = crate::tools::string_arg(args, "kind").unwrap_or("both");
            let symbols = scan_code_symbols(&ctx.workdir, None);
            let definitions: Vec<Value> = if kind == "references" {
                Vec::new()
            } else {
                symbols
                    .iter()
                    .filter(|s| {
                        s["name"]
                            .as_str()
                            .map(|name| name == symbol || name.starts_with(&format!("{symbol}(")))
                            .unwrap_or(false)
                    })
                    .cloned()
                    .collect()
            };
            let refs: Vec<Value> = if kind == "definition" {
                Vec::new()
            } else {
                let mut matched = Vec::new();
                let mut stack = vec![ctx.workdir.clone()];
                let mut visited = 0usize;
                while let Some(dir) = stack.pop() {
                    visited += 1;
                    if visited > 800 || matched.len() >= 100 {
                        break;
                    }
                    let Ok(entries) = std::fs::read_dir(&dir) else { continue };
                    for entry in entries.flatten() {
                        let path = entry.path();
                        let name = entry.file_name().to_string_lossy().to_string();
                        if matches!(name.as_str(), ".git" | "target" | "node_modules" | ".cache") {
                            continue;
                        }
                        if path.is_dir() {
                            stack.push(path);
                        } else if path.to_str().map(|p| code_language(p).is_some()).unwrap_or(false) {
                            if let Ok(text) = std::fs::read_to_string(&path) {
                                let rel = path.strip_prefix(&ctx.workdir).unwrap_or(&path).to_string_lossy().to_string();
                                for (index, line) in text.lines().enumerate() {
                                    if line.contains(symbol) {
                                        matched.push(json!({"path": rel, "line": index + 1, "text": line.trim().chars().take(200).collect::<String>()}));
                                        if matched.len() >= 100 {
                                            break;
                                        }
                                    }
                                }
                            }
                        }
                    }
                }
                matched
            };
            Ok(json!({"ok": true, "symbol": symbol, "definitions": definitions, "references": refs}))
        }
        "browser_request" => {
            reject(&["method", "url", "headers", "body"])?;
            let url = crate::tools::string_arg(args, "url")
                .filter(|v| !v.is_empty())
                .ok_or_else(|| tool_string_error("INVALID_TOOL_ARGS", "缺少 url"))?;
            let method = crate::tools::string_arg(args, "method").unwrap_or("GET").to_ascii_uppercase();
            let builder = match method.as_str() {
                "GET" => ctx.http.get(url),
                "POST" => ctx.http.post(url),
                "PUT" => ctx.http.put(url),
                "PATCH" => ctx.http.patch(url),
                "DELETE" => ctx.http.delete(url),
                other => return Err(tool_string_error("INVALID_TOOL_ARGS", format!("不支持的 method: {other}"))),
            };
            let mut builder = builder.timeout(Duration::from_secs(20));
            if let Some(headers) = args.get("headers").and_then(Value::as_object) {
                for (key, value) in headers {
                    if let Some(value) = value.as_str() {
                        builder = builder.header(key, value);
                    }
                }
            }
            if let Some(body) = args.get("body") {
                if !body.is_null() {
                    builder = builder.json(body);
                }
            }
            let response = builder
                .send()
                .await
                .map_err(|e| tool_string_error("HTTP_REQUEST_FAILED", format!("HTTP 请求失败: {e}")))?;
            let status = response.status().as_u16();
            let headers: HashMap<String, String> = response
                .headers()
                .iter()
                .filter_map(|(k, v)| v.to_str().ok().map(|v| (k.to_string(), v.to_string())))
                .collect();
            let text = response.text().await.unwrap_or_default();
            let parsed = serde_json::from_str::<Value>(&text).ok();
            Ok(json!({
                "ok": (200..300).contains(&status),
                "status": status,
                "headers": headers,
                "text": text.chars().take(20_000).collect::<String>(),
                "json": parsed,
                "truncated": text.chars().count() > 20_000
            }))
        }
        "browser_upload" => {
            reject(&["selector", "path"])?;
            let selector = crate::tools::string_arg(args, "selector")
                .ok_or_else(|| tool_string_error("INVALID_TOOL_ARGS", "缺少 selector"))?;
            let raw = crate::tools::string_arg(args, "path")
                .ok_or_else(|| tool_string_error("INVALID_TOOL_ARGS", "缺少 path"))?;
            let path = resolve_ctx_path(ctx, raw)?;
            if !path.exists() {
                return Err(tool_string_error("FILE_NOT_FOUND", "上传文件不存在"));
            }
            ctx.browser
                .upload(selector, &path)
                .await
                .map_err(|e| tool_string_error("BROWSER_UPLOAD_FAILED", e))
        }
        "browser_download" => {
            reject(&["url", "path"])?;
            let url = crate::tools::string_arg(args, "url")
                .ok_or_else(|| tool_string_error("INVALID_TOOL_ARGS", "缺少 url"))?;
            let response = ctx
                .http
                .get(url)
                .timeout(Duration::from_secs(30))
                .send()
                .await
                .map_err(|e| tool_string_error("DOWNLOAD_FAILED", format!("下载失败: {e}")))?;
            if !response.status().is_success() {
                return Err(tool_string_error("DOWNLOAD_FAILED", format!("下载 HTTP {}", response.status())));
            }
            let bytes = response
                .bytes()
                .await
                .map_err(|e| tool_string_error("DOWNLOAD_FAILED", format!("读取下载内容失败: {e}")))?;
            let filename = url
                .split('?')
                .next()
                .unwrap_or("download.bin")
                .rsplit('/')
                .next()
                .unwrap_or("download.bin")
                .replace(['/', '\\'], "_");
            let path = match crate::tools::string_arg(args, "path") {
                Some(raw) => resolve_ctx_path(ctx, raw)?,
                None => ctx.workdir.join(format!("download-{filename}")),
            };
            check_folder_lock(ctx, &path).await?;
            if let Some(parent) = path.parent() {
                let _ = tokio::fs::create_dir_all(parent).await;
            }
            tokio::fs::write(&path, &bytes)
                .await
                .map_err(|e| tool_string_error("DOWNLOAD_FAILED", format!("保存下载失败: {e}")))?;
            Ok(json!({"ok": true, "url": url, "path": path.to_string_lossy(), "bytes": bytes.len()}))
        }
        "browser_cookies" => {
            reject(&[])?;
            ctx.browser
                .cookies()
                .await
                .map_err(|e| tool_string_error("BROWSER_COOKIES_FAILED", e))
        }
        "browser_new_tab" => {
            reject(&["url"])?;
            let url = crate::tools::string_arg(args, "url").unwrap_or("about:blank");
            ctx.browser
                .new_tab(url)
                .await
                .map_err(|e| tool_string_error("BROWSER_NEW_TAB_FAILED", e))
        }
        "browser_switch_tab" => {
            reject(&["tabId"])?;
            let tab_id = crate::tools::string_arg(args, "tabId")
                .ok_or_else(|| tool_string_error("INVALID_TOOL_ARGS", "缺少 tabId"))?;
            ctx.browser
                .switch_tab(tab_id)
                .await
                .map_err(|e| tool_string_error("BROWSER_SWITCH_TAB_FAILED", e))
        }
        "computer_status" => {
            reject(&[])?;
            let (blocked, allowed) = crate::cua::effective_rules(&ctx.pool)
                .await
                .unwrap_or_default();
            let a11y_status = crate::a11y::accessibility_status().await;
            let a11y_available = a11y_status
                .get("available")
                .and_then(Value::as_bool)
                .unwrap_or(false);
            let mut adapters = crate::computer::detect_backends();
            if let Some(map) = adapters.as_object_mut() {
                map.insert("blockedApps".into(), json!(blocked));
                map.insert("allowedApps".into(), json!(allowed));
                map.insert("screenshotTtlSeconds".into(), json!(300));
                map.insert("visionDetection".into(), crate::vision::status_json());
                map.insert("accessibility".into(), a11y_status);
                map.insert(
                    "features".into(),
                    json!({
                        "windowTargeting": true,
                        "regionCapture": true,
                        "screenshotFreshness": true,
                        "drag": true,
                        "comboKeys": true,
                        "accessibilityTree": a11y_available,
                        "elementActions": true,
                        "foregroundConfirm": true,
                        "pauseResume": true,
                        "emergencyStopAll": true,
                        "appRules": true,
                        "runStop": true,
                        "stepLog": true,
                        "visionImages": false,
                        "visionDetection": crate::vision::is_configured()
                    }),
                );
            }
            Ok(json!({"ok": true, "adapters": adapters}))
        }
        "office_template" => {
            reject(&["path", "outputPath", "values"])?;
            let raw = crate::tools::string_arg(args, "path")
                .ok_or_else(|| tool_string_error("INVALID_TOOL_ARGS", "缺少 path"))?;
            let path = resolve_ctx_path(ctx, raw)?;
            let values = args
                .get("values")
                .and_then(Value::as_object)
                .ok_or_else(|| tool_string_error("INVALID_TOOL_ARGS", "缺少 values 对象"))?;
            let output = match crate::tools::string_arg(args, "outputPath") {
                Some(raw) => Some(resolve_ctx_path(ctx, raw)?),
                None => None,
            };
            if let Some(output) = &output {
                check_folder_lock(ctx, output).await?;
            }
            crate::office::apply_template(&path, values, output.as_deref())
                .await
                .map_err(|e| tool_string_error("OFFICE_TEMPLATE_FAILED", e.message))
        }
        "office_render_check" => {
            reject(&["path"])?;
            let raw = crate::tools::string_arg(args, "path")
                .ok_or_else(|| tool_string_error("INVALID_TOOL_ARGS", "缺少 path"))?;
            let path = resolve_ctx_path(ctx, raw)?;
            crate::office::render_check(&path)
                .await
                .map_err(|e| tool_string_error("OFFICE_RENDER_CHECK_FAILED", e.message))
        }
        "office_to_pdf" => {
            reject(&["path", "outputPath"])?;
            let raw = crate::tools::string_arg(args, "path")
                .ok_or_else(|| tool_string_error("INVALID_TOOL_ARGS", "缺少 path"))?;
            let path = resolve_ctx_path(ctx, raw)?;
            let output = match crate::tools::string_arg(args, "outputPath") {
                Some(raw) => Some(resolve_ctx_path(ctx, raw)?),
                None => None,
            };
            if let Some(output) = &output {
                check_folder_lock(ctx, output).await?;
            }
            crate::office::to_pdf(&path, output.as_deref())
                .await
                .map_err(|e| tool_string_error("OFFICE_PDF_FAILED", e.message))
        }
        "memory_link" => {
            reject(&["fromId", "toId", "relation"])?;
            let from_id = crate::tools::string_arg(args, "fromId")
                .ok_or_else(|| tool_string_error("INVALID_TOOL_ARGS", "缺少 fromId"))?;
            let to_id = crate::tools::string_arg(args, "toId")
                .ok_or_else(|| tool_string_error("INVALID_TOOL_ARGS", "缺少 toId"))?;
            let relation = crate::tools::string_arg(args, "relation").unwrap_or("related");
            link_memories(&ctx.pool, from_id, to_id, relation)
                .await
                .map_err(|e| tool_string_error("MEMORY_LINK_FAILED", e))
        }
        "memory_relations" => {
            reject(&["memoryId"])?;
            let id = crate::tools::string_arg(args, "memoryId");
            let relations = list_memory_relations(&ctx.pool, id)
                .await
                .map_err(db_err)?;
            Ok(json!({"ok": true, "relations": relations}))
        }
        "memory_merge" => {
            reject(&["id", "otherId"])?;
            let id = crate::tools::string_arg(args, "id")
                .ok_or_else(|| tool_string_error("INVALID_TOOL_ARGS", "缺少 id"))?;
            let other_id = crate::tools::string_arg(args, "otherId")
                .ok_or_else(|| tool_string_error("INVALID_TOOL_ARGS", "缺少 otherId"))?;
            let keep = crate::capabilities::get_memory(&ctx.pool, id)
                .await
                .map_err(db_err)?
                .ok_or_else(|| tool_string_error("MEMORY_NOT_FOUND", "记忆不存在"))?;
            let other = crate::capabilities::get_memory(&ctx.pool, other_id)
                .await
                .map_err(db_err)?
                .ok_or_else(|| tool_string_error("MEMORY_NOT_FOUND", "待合并记忆不存在"))?;
            let now = crate::iso_now();
            let why = format!("{}；{}", keep.why.trim(), other.why.trim()).trim_matches('；').to_string();
            let how = format!("{}；{}", keep.how.trim(), other.how.trim()).trim_matches('；').to_string();
            sqlx::query("UPDATE memories SET why=?, how=?, updated_at=? WHERE id=?")
                .bind(&why)
                .bind(&how)
                .bind(&now)
                .bind(id)
                .execute(&ctx.pool)
                .await
                .map_err(db_err)?;
            sqlx::query("UPDATE memories SET archived=1, updated_at=? WHERE id=?")
                .bind(&now)
                .bind(other_id)
                .execute(&ctx.pool)
                .await
                .map_err(db_err)?;
            let _ = sqlx::query("UPDATE memory_relations SET to_id=? WHERE to_id=?")
                .bind(id)
                .bind(other_id)
                .execute(&ctx.pool)
                .await;
            Ok(json!({"ok": true, "keptId": id, "archivedId": other_id, "why": why, "how": how}))
        }
        "memory_extract" => {
            reject(&["text", "persist"])?;
            let text = crate::tools::string_arg(args, "text")
                .filter(|v| !v.trim().is_empty())
                .ok_or_else(|| tool_string_error("INVALID_TOOL_ARGS", "缺少 text"))?;
            let candidates = extract_memory_candidates(text).await;
            let persist = crate::tools::bool_arg(args, "persist").unwrap_or(false);
            let mut stored = Vec::new();
            if persist {
                for candidate in &candidates {
                    let memory_text = candidate.get("text").and_then(Value::as_str).unwrap_or("");
                    if memory_text.trim().is_empty() {
                        continue;
                    }
                    let input = crate::capabilities::MemoryInput {
                        scope: Some("bot".into()),
                        owner_id: ctx.bot_id.clone(),
                        category: candidate.get("category").and_then(Value::as_str).map(str::to_string),
                        text: Some(memory_text.to_string()),
                        source: Some("memory_extract".into()),
                        ..Default::default()
                    };
                    if let Ok(memory) = crate::capabilities::add_memory(&ctx.pool, &input).await {
                        stored.push(memory);
                    }
                }
            }
            Ok(json!({"ok": true, "candidates": candidates, "stored": stored}))
        }
        "memory_sync_project" => {
            reject(&["workdir"])?;
            let workdir = crate::tools::string_arg(args, "workdir")
                .map(str::to_string)
                .unwrap_or_else(|| ctx.workdir.to_string_lossy().to_string());
            let result = sync_project_memories_from_file(&ctx.pool, &workdir)
                .await
                .map_err(|e| tool_string_error("PROJECT_MEMORY_SYNC_FAILED", e))?;
            Ok(result)
        }
        "skill_run" => {
            reject(&["skillId", "input", "env"])?;
            let skill_id = crate::tools::string_arg(args, "skillId")
                .ok_or_else(|| tool_string_error("INVALID_TOOL_ARGS", "缺少 skillId"))?;
            let input = crate::tools::string_arg(args, "input");
            let env = args.get("env");
            run_skill(&ctx.pool, &ctx.data_dir, &ctx.sandbox, skill_id, input, env)
                .await
                .map_err(|e| tool_string_error("SKILL_RUN_FAILED", e))
        }
        "ask_bot" | "send_to_bot" => {
            reject(&["toBotId", "body"])?;
            let state = require_state(ctx)?;
            let to_bot = crate::tools::string_arg(args, "toBotId")
                .ok_or_else(|| tool_string_error("INVALID_TOOL_ARGS", "缺少 toBotId"))?;
            let body = crate::tools::string_arg(args, "body")
                .filter(|v| !v.trim().is_empty())
                .ok_or_else(|| tool_string_error("INVALID_TOOL_ARGS", "缺少 body"))?;
            let from_bot = ctx.bot_id.clone().unwrap_or_else(|| "pi".into());
            let spawn = def.name == "ask_bot";
            send_bot_message(
                &state,
                &from_bot,
                to_bot,
                body,
                spawn,
                Some(&ctx.session_id),
                Some(&ctx.run_id),
            )
            .await
            .map_err(app_error_to_tool)
        }
        "read_bot_chats" => {
            reject(&["targetBotId"])?;
            let from_bot = ctx.bot_id.clone().unwrap_or_else(|| "pi".into());
            let target = crate::tools::string_arg(args, "targetBotId").unwrap_or("");
            let rows = sqlx::query(
                "SELECT * FROM bot_messages WHERE (from_bot = ? OR to_bot = ?) \
                 AND (? = '' OR from_bot = ? OR to_bot = ?) \
                 ORDER BY created_at DESC LIMIT 100",
            )
            .bind(&from_bot)
            .bind(&from_bot)
            .bind(target)
            .bind(target)
            .bind(target)
            .fetch_all(&ctx.pool)
            .await
            .map_err(db_err)?;
            let messages: Vec<Value> = rows
                .iter()
                .map(|row| {
                    json!({
                        "id": row.try_get::<String, _>("id").unwrap_or_default(),
                        "fromBotId": row.try_get::<String, _>("from_bot").unwrap_or_default(),
                        "toBotId": row.try_get::<String, _>("to_bot").unwrap_or_default(),
                        "sessionId": row.try_get::<Option<String>, _>("session_id").ok().flatten(),
                        "body": row.try_get::<String, _>("body").unwrap_or_default(),
                        "status": row.try_get::<String, _>("status").unwrap_or_default(),
                        "createdAt": row.try_get::<String, _>("created_at").unwrap_or_default(),
                    })
                })
                .collect();
            Ok(json!({"ok": true, "messages": messages}))
        }
        "group_plan" => {
            reject(&["groupId", "title", "tasks", "maxConcurrent", "timeoutSeconds"])?;
            let state = require_state(ctx)?;
            let group_id = crate::tools::string_arg(args, "groupId")
                .map(str::to_string)
                .or_else(|| ctx.group_id.clone())
                .ok_or_else(|| tool_string_error("INVALID_TOOL_ARGS", "当前不是群聊且缺少 groupId"))?;
            let group = crate::capabilities::get_group(&state.inner.pool, &group_id)
                .await
                .map_err(db_err)?
                .ok_or_else(|| tool_string_error("GROUP_NOT_FOUND", "群聊不存在"))?;
            let title = crate::tools::string_arg(args, "title").unwrap_or("协作计划");
            let steps = args
                .get("tasks")
                .and_then(Value::as_array)
                .cloned()
                .ok_or_else(|| tool_string_error("INVALID_TOOL_ARGS", "缺少 tasks 数组"))?;
            if steps.is_empty() {
                return Err(tool_string_error("INVALID_TOOL_ARGS", "tasks 不能为空"));
            }
            let plan_id = new_id("gplan");
            let now = crate::iso_now();
            let max_concurrent = match args.get("maxConcurrent") {
                None | Some(Value::Null) => 0_i64,
                Some(value) => value
                    .as_i64()
                    .filter(|value| (1..=50).contains(value))
                    .ok_or_else(|| {
                        tool_string_error(
                            "INVALID_TOOL_ARGS",
                            "maxConcurrent 需为 1–50 的整数（省略或 0 表示不限）",
                        )
                    })?,
            };
            let timeout_seconds = match args.get("timeoutSeconds") {
                None | Some(Value::Null) => 0_i64,
                Some(value) => value
                    .as_i64()
                    .filter(|value| (1..=86_400).contains(value))
                    .ok_or_else(|| {
                        tool_string_error(
                            "INVALID_TOOL_ARGS",
                            "timeoutSeconds 需为 1–86400 的整数（省略或 0 表示不限）",
                        )
                    })?,
            };
            let deadline_at = group_plan_deadline_after(timeout_seconds);
            sqlx::query(
                "INSERT INTO group_plans(id, group_id, session_id, title, status, max_concurrent, \
                 timeout_seconds, deadline_at, created_at, updated_at) \
                 VALUES(?,?,?,?, 'draft', ?, ?, ?, ?, ?)",
            )
            .bind(&plan_id)
            .bind(&group_id)
            .bind(&ctx.session_id)
            .bind(title)
            .bind(max_concurrent)
            .bind(timeout_seconds)
            .bind(&deadline_at)
            .bind(&now)
            .bind(&now)
            .execute(&state.inner.pool)
            .await
            .map_err(db_err)?;
            let mut ids = Vec::new();
            let mut pending_deps: Vec<(String, Vec<Value>)> = Vec::new();
            for (index, step) in steps.iter().enumerate() {
                let task_id = new_id("gtask");
                ids.push(task_id.clone());
                let step_title = step
                    .get("title")
                    .and_then(Value::as_str)
                    .unwrap_or("任务");
                let instruction = step
                    .get("instruction")
                    .and_then(Value::as_str)
                    .unwrap_or(step_title);
                let assignee = step
                    .get("assigneeBotId")
                    .or_else(|| step.get("botId"))
                    .and_then(Value::as_str)
                    .map(str::to_string)
                    .or_else(|| {
                        if index == 0 {
                            group.coordinator_bot_id.clone()
                        } else {
                            None
                        }
                    });
                sqlx::query(
                    "INSERT INTO group_tasks(id, plan_id, group_id, title, instruction, assignee_bot_id, \
                     status, depends_on, created_at, updated_at) VALUES(?,?,?,?,?,?,'pending','[]',?,?)",
                )
                .bind(&task_id)
                .bind(&plan_id)
                .bind(&group_id)
                .bind(step_title)
                .bind(instruction)
                .bind(&assignee)
                .bind(&now)
                .bind(&now)
                .execute(&state.inner.pool)
                .await
                .map_err(db_err)?;
                if let Some(deps) = step.get("dependsOn").and_then(Value::as_array) {
                    pending_deps.push((task_id.clone(), deps.clone()));
                }
            }
            for (task_id, deps) in pending_deps {
                let resolved: Vec<String> = deps
                    .iter()
                    .filter_map(|dep| {
                        dep.as_u64()
                            .and_then(|v| v.checked_sub(1))
                            .and_then(|i| ids.get(i as usize).cloned())
                            .or_else(|| dep.as_str().map(str::to_string))
                    })
                    .collect();
                sqlx::query("UPDATE group_tasks SET depends_on = ? WHERE id = ?")
                    .bind(serde_json::to_string(&resolved).unwrap_or_else(|_| "[]".into()))
                    .bind(&task_id)
                    .execute(&state.inner.pool)
                    .await
                    .map_err(db_err)?;
            }
            sqlx::query(
                "UPDATE group_plans SET status = 'running', updated_at = ? \
                 WHERE id = ? AND status = 'draft'",
            )
            .bind(crate::iso_now())
            .bind(&plan_id)
            .execute(&state.inner.pool)
            .await
            .map_err(db_err)?;
            ensure_group_plan_monitor(state.clone(), plan_id.clone()).await;
            let plan = get_group_plan_view(&state.inner.pool, &plan_id)
                .await
                .map_err(db_err)?
                .ok_or_else(|| tool_string_error("GROUP_PLAN_FAILED", "计划创建失败"))?;
            Ok(json!({"ok": true, "plan": plan}))
        }
        "group_plan_status" => {
            reject(&["planId"])?;
            let plan_id = crate::tools::string_arg(args, "planId")
                .ok_or_else(|| tool_string_error("INVALID_TOOL_ARGS", "缺少 planId"))?;
            let plan = get_group_plan_view(&ctx.pool, plan_id)
                .await
                .map_err(db_err)?
                .ok_or_else(|| tool_string_error("GROUP_PLAN_NOT_FOUND", "协作计划不存在"))?;
            Ok(json!({"ok": true, "plan": plan}))
        }
        "group_pause" => {
            reject(&["planId"])?;
            let plan_id = crate::tools::string_arg(args, "planId")
                .ok_or_else(|| tool_string_error("INVALID_TOOL_ARGS", "缺少 planId"))?;
            let updated = sqlx::query("UPDATE group_plans SET status='paused', updated_at=? WHERE id=?")
                .bind(crate::iso_now())
                .bind(plan_id)
                .execute(&ctx.pool)
                .await
                .map_err(db_err)?;
            if updated.rows_affected() == 0 {
                return Err(tool_string_error("GROUP_PLAN_NOT_FOUND", "协作计划不存在"));
            }
            Ok(json!({"ok": true, "planId": plan_id, "status": "paused"}))
        }
        "task_spawn" | "assign_task" => {
            reject(&["title", "instruction", "assigneeBotId"])?;
            let state = require_state(ctx)?;
            let instruction = crate::tools::string_arg(args, "instruction")
                .filter(|v| !v.trim().is_empty())
                .ok_or_else(|| tool_string_error("INVALID_TOOL_ARGS", "缺少 instruction"))?;
            let title = crate::tools::string_arg(args, "title").unwrap_or("子任务");
            let assignee = crate::tools::string_arg(args, "assigneeBotId");
            if def.name == "assign_task" && assignee.is_none() {
                return Err(tool_string_error("INVALID_TOOL_ARGS", "assign_task 需要 assigneeBotId"));
            }
            let task = create_subtask(
                &state,
                title,
                instruction,
                assignee,
                Some(&ctx.session_id),
                None,
                ctx.group_id.as_deref(),
                None,
                true,
            )
            .await
            .map_err(app_error_to_tool)?;
            Ok(json!({"ok": true, "task": task}))
        }
        "task_status" => {
            reject(&["taskId"])?;
            let task_id = crate::tools::string_arg(args, "taskId")
                .ok_or_else(|| tool_string_error("INVALID_TOOL_ARGS", "缺少 taskId"))?;
            let row = sqlx::query("SELECT * FROM tasks WHERE id = ?")
                .bind(task_id)
                .fetch_optional(&ctx.pool)
                .await
                .map_err(db_err)?
                .ok_or_else(|| tool_string_error("TASK_NOT_FOUND", "任务不存在"))?;
            Ok(json!({"ok": true, "task": task_from_row(&row)}))
        }
        "task_message" => {
            reject(&["taskId", "text"])?;
            let state = require_state(ctx)?;
            let task_id = crate::tools::string_arg(args, "taskId")
                .ok_or_else(|| tool_string_error("INVALID_TOOL_ARGS", "缺少 taskId"))?;
            let text = crate::tools::string_arg(args, "text")
                .filter(|v| !v.trim().is_empty())
                .ok_or_else(|| tool_string_error("INVALID_TOOL_ARGS", "缺少 text"))?;
            let row = sqlx::query("SELECT * FROM tasks WHERE id = ?")
                .bind(task_id)
                .fetch_optional(&state.inner.pool)
                .await
                .map_err(db_err)?
                .ok_or_else(|| tool_string_error("TASK_NOT_FOUND", "任务不存在"))?;
            let session_id: String = row
                .try_get::<Option<String>, _>("session_id")
                .ok()
                .flatten()
                .ok_or_else(|| tool_string_error("TASK_NO_SESSION", "任务尚未创建会话"))?;
            let started = crate::start_run_for_session(&state, &session_id, text)
                .await
                .map_err(app_error_to_tool)?;
            let run_id = started.get("runId").and_then(Value::as_str).unwrap_or("").to_string();
            let _ = sqlx::query("UPDATE tasks SET run_id=?, status='running', updated_at=? WHERE id=?")
                .bind(&run_id)
                .bind(crate::iso_now())
                .bind(task_id)
                .execute(&state.inner.pool)
                .await;
            ensure_task_monitor(state.clone(), task_id.to_string(), run_id.clone()).await;
            Ok(json!({"ok": true, "taskId": task_id, "runId": run_id, "status": "running"}))
        }
        "task_cancel" => {
            reject(&["taskId"])?;
            let state = require_state(ctx)?;
            let task_id = crate::tools::string_arg(args, "taskId")
                .ok_or_else(|| tool_string_error("INVALID_TOOL_ARGS", "缺少 taskId"))?;
            let row = sqlx::query("SELECT run_id FROM tasks WHERE id = ?")
                .bind(task_id)
                .fetch_optional(&state.inner.pool)
                .await
                .map_err(db_err)?
                .ok_or_else(|| tool_string_error("TASK_NOT_FOUND", "任务不存在"))?;
            if let Some(run_id) = row.try_get::<Option<String>, _>("run_id").ok().flatten() {
                let _ = crate::cancel_run_internal(&state, &run_id).await;
            }
            let _ = sqlx::query("UPDATE tasks SET status='cancelled', updated_at=? WHERE id=?")
                .bind(crate::iso_now())
                .bind(task_id)
                .execute(&state.inner.pool)
                .await;
            Ok(json!({"ok": true, "taskId": task_id, "status": "cancelled"}))
        }
        "provider_list" => {
            reject(&[])?;
            let providers = list_providers(&ctx.pool).await.map_err(db_err)?;
            Ok(json!({"ok": true, "providers": providers}))
        }
        "usage_query" => {
            reject(&["sessionId"])?;
            let session_id = crate::tools::string_arg(args, "sessionId").unwrap_or("");
            let rows = sqlx::query(
                "SELECT * FROM usage_records WHERE (? = '' OR session_id = ?) ORDER BY created_at DESC LIMIT 200",
            )
            .bind(session_id)
            .bind(session_id)
            .fetch_all(&ctx.pool)
            .await
            .map_err(db_err)?;
            let mut input = 0i64;
            let mut output = 0i64;
            let mut cost = 0i64;
            for row in &rows {
                input += row.try_get::<i64, _>("input_tokens").unwrap_or(0);
                output += row.try_get::<i64, _>("output_tokens").unwrap_or(0);
                cost += row.try_get::<i64, _>("cost_micros").unwrap_or(0);
            }
            Ok(json!({
                "ok": true,
                "summary": {"inputTokens": input, "outputTokens": output, "totalTokens": input + output, "costMicros": cost, "count": rows.len()}
            }))
        }
        "comfyui_workflow" => {
            reject(&["workflow", "endpoint", "wait", "timeoutSeconds"])?;
            let state = require_state(ctx)?;
            let workflow = args
                .get("workflow")
                .filter(|v| v.is_object())
                .ok_or_else(|| tool_string_error("INVALID_TOOL_ARGS", "缺少 workflow 对象"))?;
            let endpoint = crate::tools::string_arg(args, "endpoint");
            let wait = crate::tools::bool_arg(args, "wait").unwrap_or(true);
            let timeout = crate::tools::int_arg(args, "timeoutSeconds").unwrap_or(30).clamp(1, 120) as u64;
            comfyui_execute(&state, ctx, workflow, endpoint, wait, timeout)
                .await
                .map_err(app_error_to_tool)
        }
        "media_job_status" => {
            reject(&["jobId"])?;
            let state = require_state(ctx)?;
            let job_id = crate::tools::string_arg(args, "jobId")
                .ok_or_else(|| tool_string_error("INVALID_TOOL_ARGS", "缺少 jobId"))?;
            let row = sqlx::query("SELECT * FROM media_jobs WHERE id = ?")
                .bind(job_id)
                .fetch_optional(&state.inner.pool)
                .await
                .map_err(db_err)?
                .ok_or_else(|| tool_string_error("MEDIA_JOB_NOT_FOUND", "媒体任务不存在"))?;
            Ok(json!({
                "ok": true,
                "job": {
                    "id": row.try_get::<String, _>("id").unwrap_or_default(),
                    "status": row.try_get::<String, _>("status").unwrap_or_default(),
                    "promptId": row.try_get::<Option<String>, _>("prompt_id").ok().flatten(),
                    "result": row.try_get::<String, _>("result_json").ok().and_then(|t| serde_json::from_str::<Value>(&t).ok()),
                }
            }))
        }
        "auto_check_list" => {
            reject(&[])?;
            let rows = sqlx::query("SELECT * FROM auto_checks ORDER BY created_at DESC")
                .fetch_all(&ctx.pool)
                .await
                .map_err(db_err)?;
            Ok(json!({"ok": true, "autoChecks": rows.iter().map(auto_check_from_row).collect::<Vec<_>>()}))
        }
        "attachment_store" => {
            reject(&["path", "name", "mime"])?;
            let raw = crate::tools::string_arg(args, "path")
                .ok_or_else(|| tool_string_error("INVALID_TOOL_ARGS", "缺少 path"))?;
            let path = resolve_ctx_path(ctx, raw)?;
            let bytes = tokio::fs::read(&path)
                .await
                .map_err(|e| tool_string_error("FILE_READ_FAILED", format!("读取附件失败: {e}")))?;
            let name = crate::tools::string_arg(args, "name")
                .map(str::to_string)
                .unwrap_or_else(|| path.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_else(|| "attachment.bin".into()));
            let attachment = store_attachment(
                &ctx.pool,
                &ctx.data_dir,
                &ctx.session_id,
                &name,
                crate::tools::string_arg(args, "mime"),
                &bytes,
            )
            .await
            .map_err(app_error_to_tool)?;
            Ok(json!({"ok": true, "attachment": attachment}))
        }
        "attachments_list" => {
            reject(&[])?;
            let rows = sqlx::query("SELECT * FROM attachments WHERE session_id = ? ORDER BY created_at DESC")
                .bind(&ctx.session_id)
                .fetch_all(&ctx.pool)
                .await
                .map_err(db_err)?;
            Ok(json!({"ok": true, "attachments": rows.iter().map(attachment_from_row).collect::<Vec<_>>()}))
        }
        "attachment_read" => {
            reject(&["attachmentId"])?;
            let id = crate::tools::string_arg(args, "attachmentId")
                .ok_or_else(|| tool_string_error("INVALID_TOOL_ARGS", "缺少 attachmentId"))?;
            let row = sqlx::query("SELECT * FROM attachments WHERE id = ? AND session_id = ?")
                .bind(id)
                .bind(&ctx.session_id)
                .fetch_optional(&ctx.pool)
                .await
                .map_err(db_err)?
                .ok_or_else(|| tool_string_error("ATTACHMENT_NOT_FOUND", "附件不存在"))?;
            let mut view = attachment_from_row(&row);
            let text: String = row.try_get("extracted_text").unwrap_or_default();
            if let Some(map) = view.as_object_mut() {
                map.insert("extractedText".into(), json!(text));
            }
            Ok(json!({"ok": true, "attachment": view}))
        }
        "work_location_add" => {
            reject(&["path", "label", "readOnly"])?;
            let raw = crate::tools::string_arg(args, "path")
                .filter(|v| !v.trim().is_empty())
                .ok_or_else(|| tool_string_error("INVALID_TOOL_ARGS", "缺少 path"))?;
            let path = if FsPath::new(raw).is_absolute() {
                PathBuf::from(raw)
            } else {
                ctx.workdir.join(raw)
            };
            tokio::fs::create_dir_all(&path)
                .await
                .map_err(|e| tool_string_error("WORK_LOCATION_FAILED", format!("创建工作位置失败: {e}")))?;
            let canonical = std::fs::canonicalize(&path).unwrap_or(path);
            let id = new_id("wloc");
            let now = crate::iso_now();
            let read_only = crate::tools::bool_arg(args, "readOnly").unwrap_or(false);
            sqlx::query(
                "INSERT INTO work_locations(id, session_id, path, label, read_only, created_at) \
                 VALUES(?,?,?,?,?,?) ON CONFLICT(session_id, path) DO UPDATE SET label=excluded.label, read_only=excluded.read_only",
            )
            .bind(&id)
            .bind(&ctx.session_id)
            .bind(canonical.to_string_lossy().to_string())
            .bind(crate::tools::string_arg(args, "label").unwrap_or(""))
            .bind(if read_only { 1_i64 } else { 0 })
            .bind(&now)
            .execute(&ctx.pool)
            .await
            .map_err(db_err)?;
            let locations = session_work_locations(&ctx.pool, &ctx.session_id).await.map_err(app_error_to_tool)?;
            Ok(json!({"ok": true, "locations": locations}))
        }
        "work_location_list" => {
            reject(&[])?;
            let locations = session_work_locations(&ctx.pool, &ctx.session_id).await.map_err(app_error_to_tool)?;
            Ok(json!({"ok": true, "locations": locations}))
        }
        "work_location_remove" => {
            reject(&["id"])?;
            let id = crate::tools::string_arg(args, "id")
                .ok_or_else(|| tool_string_error("INVALID_TOOL_ARGS", "缺少 id"))?;
            let result = sqlx::query("DELETE FROM work_locations WHERE id = ? AND session_id = ?")
                .bind(id)
                .bind(&ctx.session_id)
                .execute(&ctx.pool)
                .await
                .map_err(db_err)?;
            Ok(json!({"ok": true, "removed": result.rows_affected() > 0}))
        }
        "folder_lock_acquire" => {
            reject(&["path", "ttlSeconds"])?;
            let raw = crate::tools::string_arg(args, "path")
                .ok_or_else(|| tool_string_error("INVALID_TOOL_ARGS", "缺少 path"))?;
            let path = canonical_lock_path(raw, &ctx.data_dir);
            let ttl = crate::tools::int_arg(args, "ttlSeconds").unwrap_or(3600).clamp(1, 86400);
            let now = crate::iso_now();
            let expires = crate::iso_seconds(chrono::Utc::now() + chrono::Duration::seconds(ttl));
            if let Some(row) = sqlx::query("SELECT * FROM folder_locks WHERE path = ?")
                .bind(&path)
                .fetch_optional(&ctx.pool)
                .await
                .map_err(db_err)?
            {
                let owner: String = row.try_get("session_id").unwrap_or_default();
                let expiry: Option<String> = row.try_get("expires_at").ok().flatten();
                let expired = expiry.as_deref().map(|e| e <= now.as_str()).unwrap_or(false);
                if owner != ctx.session_id && !expired {
                    return Err(tool_string_error(
                        "FOLDER_LOCKED",
                        format!("目录已被会话 {owner} 锁定: {path}"),
                    ));
                }
                sqlx::query("UPDATE folder_locks SET session_id=?, acquired_at=?, expires_at=? WHERE path=?")
                    .bind(&ctx.session_id)
                    .bind(&now)
                    .bind(&expires)
                    .bind(&path)
                    .execute(&ctx.pool)
                    .await
                    .map_err(db_err)?;
            } else {
                sqlx::query("INSERT INTO folder_locks(path, session_id, acquired_at, expires_at) VALUES(?,?,?,?)")
                    .bind(&path)
                    .bind(&ctx.session_id)
                    .bind(&now)
                    .bind(&expires)
                    .execute(&ctx.pool)
                    .await
                    .map_err(db_err)?;
            }
            Ok(json!({"ok": true, "path": path, "sessionId": ctx.session_id, "expiresAt": expires}))
        }
        "folder_lock_release" => {
            reject(&["path"])?;
            let raw = crate::tools::string_arg(args, "path")
                .ok_or_else(|| tool_string_error("INVALID_TOOL_ARGS", "缺少 path"))?;
            let path = canonical_lock_path(raw, &ctx.data_dir);
            let result = sqlx::query("DELETE FROM folder_locks WHERE path = ? AND session_id = ?")
                .bind(&path)
                .bind(&ctx.session_id)
                .execute(&ctx.pool)
                .await
                .map_err(db_err)?;
            Ok(json!({"ok": true, "released": result.rows_affected() > 0}))
        }
        "folder_lock_status" => {
            reject(&[])?;
            let rows = sqlx::query("SELECT * FROM folder_locks ORDER BY acquired_at DESC")
                .fetch_all(&ctx.pool)
                .await
                .map_err(db_err)?;
            let locks: Vec<Value> = rows
                .iter()
                .map(|row| {
                    json!({
                        "path": row.try_get::<String, _>("path").unwrap_or_default(),
                        "sessionId": row.try_get::<String, _>("session_id").unwrap_or_default(),
                        "expiresAt": row.try_get::<Option<String>, _>("expires_at").ok().flatten(),
                    })
                })
                .collect();
            Ok(json!({"ok": true, "locks": locks}))
        }
        "calendar_list" => {
            reject(&[])?;
            let rows = sqlx::query("SELECT * FROM calendar_events ORDER BY start_at ASC")
                .fetch_all(&ctx.pool)
                .await
                .map_err(db_err)?;
            Ok(json!({"ok": true, "events": rows.iter().map(calendar_from_row).collect::<Vec<_>>()}))
        }
        "calendar_add" => {
            reject(&["title", "startAt", "endAt", "location", "notes"])?;
            let title = crate::tools::string_arg(args, "title")
                .ok_or_else(|| tool_string_error("INVALID_TOOL_ARGS", "缺少 title"))?;
            let start_at = crate::tools::string_arg(args, "startAt")
                .ok_or_else(|| tool_string_error("INVALID_TOOL_ARGS", "缺少 startAt"))?;
            let id = new_id("evt");
            let now = crate::iso_now();
            sqlx::query(
                "INSERT INTO calendar_events(id, title, start_at, end_at, location, notes, created_at, updated_at) \
                 VALUES(?,?,?,?,?,?,?,?)",
            )
            .bind(&id)
            .bind(title)
            .bind(start_at)
            .bind(crate::tools::string_arg(args, "endAt"))
            .bind(crate::tools::string_arg(args, "location").unwrap_or(""))
            .bind(crate::tools::string_arg(args, "notes").unwrap_or(""))
            .bind(&now)
            .bind(&now)
            .execute(&ctx.pool)
            .await
            .map_err(db_err)?;
            let row = sqlx::query("SELECT * FROM calendar_events WHERE id = ?")
                .bind(&id)
                .fetch_one(&ctx.pool)
                .await
                .map_err(db_err)?;
            Ok(json!({"ok": true, "event": calendar_from_row(&row)}))
        }
        "calendar_delete" => {
            reject(&["id"])?;
            let id = crate::tools::string_arg(args, "id")
                .ok_or_else(|| tool_string_error("INVALID_TOOL_ARGS", "缺少 id"))?;
            let result = sqlx::query("DELETE FROM calendar_events WHERE id = ?")
                .bind(id)
                .execute(&ctx.pool)
                .await
                .map_err(db_err)?;
            Ok(json!({"ok": true, "removed": result.rows_affected() > 0}))
        }
        "contacts_list" | "contacts_search" => {
            reject(&["q"])?;
            let q = crate::tools::string_arg(args, "q").unwrap_or("");
            let pattern = format!("%{q}%");
            let rows = sqlx::query(
                "SELECT * FROM contacts WHERE (? = '' OR name LIKE ? OR email LIKE ? OR phone LIKE ? OR notes LIKE ?) ORDER BY name ASC",
            )
            .bind(q)
            .bind(&pattern)
            .bind(&pattern)
            .bind(&pattern)
            .bind(&pattern)
            .fetch_all(&ctx.pool)
            .await
            .map_err(db_err)?;
            Ok(json!({"ok": true, "contacts": rows.iter().map(contact_entry_from_row).collect::<Vec<_>>()}))
        }
        "contacts_add" => {
            reject(&["name", "email", "phone", "notes"])?;
            let name = crate::tools::string_arg(args, "name")
                .ok_or_else(|| tool_string_error("INVALID_TOOL_ARGS", "缺少 name"))?;
            let id = new_id("ctc");
            let now = crate::iso_now();
            sqlx::query(
                "INSERT INTO contacts(id, name, email, phone, notes, created_at, updated_at) VALUES(?,?,?,?,?,?,?)",
            )
            .bind(&id)
            .bind(name)
            .bind(crate::tools::string_arg(args, "email").unwrap_or(""))
            .bind(crate::tools::string_arg(args, "phone").unwrap_or(""))
            .bind(crate::tools::string_arg(args, "notes").unwrap_or(""))
            .bind(&now)
            .bind(&now)
            .execute(&ctx.pool)
            .await
            .map_err(db_err)?;
            let row = sqlx::query("SELECT * FROM contacts WHERE id = ?")
                .bind(&id)
                .fetch_one(&ctx.pool)
                .await
                .map_err(db_err)?;
            Ok(json!({"ok": true, "contact": contact_entry_from_row(&row)}))
        }
        "contacts_delete" => {
            reject(&["id"])?;
            let id = crate::tools::string_arg(args, "id")
                .ok_or_else(|| tool_string_error("INVALID_TOOL_ARGS", "缺少 id"))?;
            let result = sqlx::query("DELETE FROM contacts WHERE id = ?")
                .bind(id)
                .execute(&ctx.pool)
                .await
                .map_err(db_err)?;
            Ok(json!({"ok": true, "removed": result.rows_affected() > 0}))
        }
        "connector_call" => {
            reject(&["connectorId", "path", "method", "body"])?;
            let state = require_state(ctx)?;
            let connector_id = crate::tools::string_arg(args, "connectorId")
                .ok_or_else(|| tool_string_error("INVALID_TOOL_ARGS", "缺少 connectorId"))?;
            call_connector(
                &state,
                connector_id,
                crate::tools::string_arg(args, "path"),
                crate::tools::string_arg(args, "method"),
                args.get("body"),
            )
            .await
            .map_err(app_error_to_tool)
        }
        "plugin_list" => {
            reject(&[])?;
            let rows = sqlx::query("SELECT * FROM plugins ORDER BY name ASC")
                .fetch_all(&ctx.pool)
                .await
                .map_err(db_err)?;
            Ok(json!({"ok": true, "plugins": rows.iter().map(plugin_from_row).collect::<Vec<_>>()}))
        }
        "channel_send" => {
            reject(&["channelId", "text"])?;
            let state = require_state(ctx)?;
            let channel_id = crate::tools::string_arg(args, "channelId")
                .ok_or_else(|| tool_string_error("INVALID_TOOL_ARGS", "缺少 channelId"))?;
            let text = crate::tools::string_arg(args, "text")
                .ok_or_else(|| tool_string_error("INVALID_TOOL_ARGS", "缺少 text"))?;
            let row = sqlx::query("SELECT kind, reply_url FROM channels WHERE id = ?")
                .bind(channel_id)
                .fetch_optional(&state.inner.pool)
                .await
                .map_err(db_err)?
                .ok_or_else(|| tool_string_error("CHANNEL_NOT_FOUND", "渠道不存在"))?;
            let kind = channel_kind_from_row(&row);
            let payload = channel_reply_payload(&kind, text, &json!({}));
            let mut delivered = false;
            if let Some(url) = row.try_get::<Option<String>, _>("reply_url").ok().flatten() {
                delivered = state
                    .inner
                    .http
                    .post(&url)
                    .timeout(Duration::from_secs(10))
                    .json(&payload)
                    .send()
                    .await
                    .map(|r| r.status().is_success())
                    .unwrap_or(false);
            }
            Ok(json!({"ok": true, "delivered": delivered, "payload": payload}))
        }
        "remote_status" => {
            reject(&[])?;
            let rows = sqlx::query("SELECT id, device_name, status, created_at, approved_at FROM remote_pairs ORDER BY created_at DESC LIMIT 100")
                .fetch_all(&ctx.pool)
                .await
                .map_err(db_err)?;
            let pairs: Vec<Value> = rows
                .iter()
                .map(|row| json!({
                    "id": row.try_get::<String, _>("id").unwrap_or_default(),
                    "deviceName": row.try_get::<String, _>("device_name").unwrap_or_default(),
                    "status": row.try_get::<String, _>("status").unwrap_or_default(),
                    "createdAt": row.try_get::<String, _>("created_at").unwrap_or_default(),
                    "approvedAt": row.try_get::<Option<String>, _>("approved_at").ok().flatten(),
                }))
                .collect();
            Ok(json!({"ok": true, "pairs": pairs, "transport": "loopback-stub"}))
        }
        "acp_status" => {
            reject(&[])?;
            let agents = sqlx::query("SELECT * FROM external_agents ORDER BY name ASC")
                .fetch_all(&ctx.pool)
                .await
                .map_err(db_err)?;
            let sessions = sqlx::query("SELECT * FROM acp_sessions ORDER BY created_at DESC LIMIT 50")
                .fetch_all(&ctx.pool)
                .await
                .map_err(db_err)?;
            Ok(json!({
                "ok": true,
                "agents": agents.iter().map(agent_from_row).collect::<Vec<_>>(),
                "sessions": sessions.iter().map(|row| json!({
                    "id": row.try_get::<String, _>("id").unwrap_or_default(),
                    "agentId": row.try_get::<Option<String>, _>("agent_id").ok().flatten(),
                    "sessionId": row.try_get::<Option<String>, _>("session_id").ok().flatten(),
                    "status": row.try_get::<String, _>("status").unwrap_or_default(),
                })).collect::<Vec<_>>()
            }))
        }
        "chat_search" => {
            reject(&["q", "sessionId", "limit"])?;
            let q = crate::tools::string_arg(args, "q").unwrap_or("");
            let session_id = crate::tools::string_arg(args, "sessionId").unwrap_or("");
            let limit = crate::tools::int_arg(args, "limit").unwrap_or(20).clamp(1, 100);
            let pattern = format!("%{q}%");
            let rows = sqlx::query(
                "SELECT m.id, m.session_id, m.role, m.text, m.created_at, s.title FROM messages m \
                 LEFT JOIN sessions s ON s.id = m.session_id \
                 WHERE (? = '' OR m.text LIKE ?) AND (? = '' OR m.session_id = ?) \
                 ORDER BY m.created_at DESC, m.rowid DESC LIMIT ?",
            )
            .bind(q)
            .bind(&pattern)
            .bind(session_id)
            .bind(session_id)
            .bind(limit)
            .fetch_all(&ctx.pool)
            .await
            .map_err(db_err)?;
            let matches: Vec<Value> = rows
                .iter()
                .map(|row| json!({
                    "messageId": row.try_get::<String, _>("id").unwrap_or_default(),
                    "sessionId": row.try_get::<String, _>("session_id").unwrap_or_default(),
                    "sessionTitle": row.try_get::<Option<String>, _>("title").ok().flatten(),
                    "role": row.try_get::<String, _>("role").unwrap_or_default(),
                    "text": row.try_get::<String, _>("text").unwrap_or_default(),
                    "createdAt": row.try_get::<String, _>("created_at").unwrap_or_default(),
                }))
                .collect();
            Ok(json!({"ok": true, "matches": matches}))
        }
        "sandbox_adapters" => {
            reject(&[])?;
            Ok(json!({"ok": true, "adapters": crate::sandbox::platform_adapters()}))
        }
        "python_run" | "js_run" => {
            reject(&["code", "timeoutSeconds"])?;
            let code = crate::tools::string_arg(args, "code")
                .ok_or_else(|| tool_string_error("INVALID_TOOL_ARGS", "缺少 code"))?;
            let timeout = crate::tools::int_arg(args, "timeoutSeconds").unwrap_or(30).clamp(1, 120) as u64;
            let (program, ext, runtime_code, command_prefix) = if def.name == "python_run" {
                let (program, prefix) = if crate::platform::command_exists("python3") {
                    ("python3", "")
                } else if crate::platform::command_exists("python") {
                    ("python", "")
                } else if crate::platform::command_exists("py") {
                    ("py", "-3 ")
                } else {
                    return Err(tool_string_error(
                        "RUNTIME_UNAVAILABLE",
                        "未找到 python3/python/py",
                    ));
                };
                (
                    program,
                    "py",
                    "import sys\nexec(compile(sys.stdin.read(), '<pibot>', 'exec'))",
                    prefix,
                )
            } else {
                let Some(candidate) = ["node", "bun", "deno"]
                    .into_iter()
                    .find(|candidate| crate::platform::command_exists(candidate))
                else {
                    return Err(tool_string_error("RUNTIME_UNAVAILABLE", "未找到 node/bun/deno"));
                };
                (
                    candidate,
                    "js",
                    "eval(require('fs').readFileSync(0, 'utf8'))",
                    "",
                )
            };
            let file_name = format!(".pibot-run-{}.{ext}", uuid::Uuid::new_v4().simple());
            let script_path = ctx.workdir.join(&file_name);
            tokio::fs::create_dir_all(&ctx.workdir)
                .await
                .map_err(|e| tool_string_error("RUNTIME_FAILED", format!("创建工作目录失败: {e}")))?;
            tokio::fs::write(&script_path, runtime_code)
                .await
                .map_err(|e| tool_string_error("RUNTIME_FAILED", format!("写入运行脚本失败: {e}")))?;
            let command_str = format!("{program} {command_prefix}{file_name}");
            let prepared = crate::sandbox::prepare_shell_command(&ctx.sandbox, &ctx.workdir, &command_str, false)
                .map_err(|e| tool_string_error("SANDBOX_FAILED", e))?;
            let mut builder = prepared.command;
            builder
                .stdin(std::process::Stdio::piped())
                .stdout(std::process::Stdio::piped())
                .stderr(std::process::Stdio::piped())
                .kill_on_drop(true);
            let mut child = builder
                .spawn()
                .map_err(|e| tool_string_error("RUNTIME_FAILED", format!("启动运行时失败: {e}")))?;
            if let Some(mut stdin) = child.stdin.take() {
                let _ = stdin.write_all(code.as_bytes()).await;
            }
            let output = tokio::time::timeout(Duration::from_secs(timeout), child.wait_with_output())
                .await
                .map_err(|_| tool_string_error("RUNTIME_TIMEOUT", "运行超时"))?
                .map_err(|e| tool_string_error("RUNTIME_FAILED", format!("等待运行失败: {e}")))?;
            let _ = tokio::fs::remove_file(&script_path).await;
            Ok(json!({
                "ok": output.status.success(),
                "exitCode": output.status.code(),
                "stdout": String::from_utf8_lossy(&output.stdout).chars().take(50_000).collect::<String>(),
                "stderr": String::from_utf8_lossy(&output.stderr).chars().take(50_000).collect::<String>(),
                "sandboxed": prepared.sandboxed,
                "runtime": program
            }))
        }
        "background_recover" => {
            reject(&["taskId"])?;
            let state = require_state(ctx)?;
            let task_id = crate::tools::string_arg(args, "taskId")
                .ok_or_else(|| tool_string_error("INVALID_TOOL_ARGS", "缺少 taskId"))?;
            let row = sqlx::query("SELECT * FROM background_tasks WHERE id = ? AND status IN ('lost','failed')")
                .bind(task_id)
                .fetch_optional(&state.inner.pool)
                .await
                .map_err(db_err)?
                .ok_or_else(|| tool_string_error("TASK_NOT_RECOVERABLE", "后台任务不存在或不是 lost/failed"))?;
            let session_id: String = row.try_get("session_id").unwrap_or_default();
            let bot_id: Option<String> = row.try_get("bot_id").ok().flatten();
            let command: String = row.try_get("command").unwrap_or_default();
            let pty: i64 = row.try_get("pty").unwrap_or(0);
            let workdir = row
                .try_get::<Option<String>, _>("workdir")
                .ok()
                .flatten()
                .filter(|v| !v.trim().is_empty())
                .map(PathBuf::from)
                .unwrap_or_else(|| state.inner.cfg.data_dir.join("workspaces").join(&session_id));
            let sandbox = state.inner.settings.read().await.sandbox.clone();
            let value = state
                .inner
                .background
                .spawn_task(
                    &state.inner.pool,
                    &state.inner.cfg.data_dir,
                    &workdir,
                    &session_id,
                    bot_id.as_deref(),
                    &command,
                    &sandbox,
                    pty != 0,
                )
                .await
                .map_err(|e| tool_string_error("BACKGROUND_RECOVER_FAILED", e))?;
            if let Some(new_id) = value.get("taskId").and_then(Value::as_str) {
                let _ = sqlx::query("UPDATE background_tasks SET recovered_from = ? WHERE id = ?")
                    .bind(task_id)
                    .bind(new_id)
                    .execute(&state.inner.pool)
                    .await;
            }
            Ok(json!({"ok": true, "recoveredFrom": task_id, "task": value}))
        }
        other => Err(crate::tools::tool_error(
            "TOOL_NOT_REGISTERED",
            format!("平台未注册工具 {other}"),
            false,
        )),
    }
}

pub fn routes() -> Router<AppState> {
    Router::new()
        .route("/api/agent-providers", get(agent_providers_overview_handler))
        .route("/api/providers", get(list_providers_handler).post(create_provider_handler))
        .route(
            "/api/providers/{id}",
            get(get_provider_handler)
                .patch(update_provider_handler)
                .delete(delete_provider_handler),
        )
        .route("/api/models", get(list_models_handler))
        .route("/api/secrets", get(list_secrets_handler))
        .route(
            "/api/secrets/{name}",
            put(put_secret_handler).delete(delete_secret_handler),
        )
        .route("/api/usage", get(list_usage_handler))
        .route(
            "/api/sessions/{id}/attachments",
            get(list_attachments_handler).post(upload_attachment_handler),
        )
        .route(
            "/api/attachments/{id}",
            get(get_attachment_handler).delete(delete_attachment_handler),
        )
        .route("/api/memories/search", get(search_memories_handler))
        .route("/api/knowledge/search", get(knowledge_search_handler))
        .route("/api/memory-graph", get(memory_graph_handler))
        .route(
            "/api/memories/{id}/links",
            get(list_memory_links_handler).post(link_memory_handler),
        )
        .route("/api/memories/{id}/merge", post(merge_memory_handler))
        .route("/api/memory-extract", post(extract_memory_handler))
        .route("/api/project-memory/sync", post(sync_project_memory_handler))
        .route("/api/skills/import-package", post(import_skill_package_handler))
        .route(
            "/api/skills/{id}/files",
            get(list_skill_files_handler).put(put_skill_files_handler),
        )
        .route("/api/skills/{id}/run", post(run_skill_handler))
        .route("/api/skills/{id}/assign", post(assign_skill_handler))
        .route("/api/bot-roles", get(list_bot_roles_handler))
        .route("/api/bots/from-role", post(create_bot_from_role_handler))
        .route(
            "/api/bot-contacts",
            get(list_bot_contacts_handler).post(request_bot_contact_handler),
        )
        .route("/api/bot-contacts/request", post(request_bot_contact_handler))
        .route("/api/bot-contacts/{id}/{action}", post(decide_bot_contact_handler))
        .route("/api/bot-messages", get(list_bot_messages_handler))
        .route("/api/groups/{id}/plans", post(create_group_plan_handler))
        .route("/api/group-plans", get(list_group_plans_handler))
        .route("/api/collaboration/overview", get(collaboration_overview_handler))
        .route("/api/group-plans/{id}", get(get_group_plan_handler))
        .route("/api/group-plans/{id}/run", post(run_group_plan_handler))
        .route("/api/group-plans/{id}/pause", post(pause_group_plan_handler))
        .route("/api/group-plans/{id}/resume", post(resume_group_plan_handler))
        .route("/api/group-plans/{id}/cancel", post(cancel_group_plan_handler))
        .route("/api/group-plans/{id}/retry", post(retry_group_plan_handler))
        .route("/api/tasks", get(list_tasks_handler).post(create_task_handler))
        .route(
            "/api/tasks/{id}",
            get(get_task_handler).delete(cancel_task_handler),
        )
        .route("/api/tasks/{id}/message", post(task_message_handler))
        .route("/api/tasks/{id}/cancel", post(cancel_task_handler))
        .route(
            "/api/sessions/{id}/work-locations",
            get(list_work_locations_handler).post(add_work_location_handler),
        )
        .route(
            "/api/work-locations/{id}",
            axum::routing::delete(remove_work_location_handler),
        )
        .route("/api/folder-locks", get(folder_lock_status_handler))
        .route("/api/folder-locks/acquire", post(acquire_folder_lock_handler))
        .route("/api/folder-locks/release", post(release_folder_lock_handler))
        .route(
            "/api/auto-checks",
            get(list_auto_checks_handler).post(create_auto_check_handler),
        )
        .route(
            "/api/auto-checks/{id}",
            axum::routing::patch(update_auto_check_handler)
                .delete(delete_auto_check_handler),
        )
        .route("/api/auto-checks/{id}/run", post(run_auto_check_handler))
        .route("/api/media-jobs/{id}", get(media_job_status_handler))
        .route("/api/plugins", get(list_plugins_handler))
        .route("/api/plugins/install", post(install_plugin_handler))
        .route(
            "/api/plugins/{id}",
            axum::routing::delete(delete_plugin_handler),
        )
        .route("/api/plugins/{id}/update", post(update_plugin_handler))
        .route("/api/plugins/{id}/enable", post(enable_plugin_handler))
        .route("/api/plugins/{id}/disable", post(disable_plugin_handler))
        .route(
            "/api/connectors",
            get(list_connectors_handler).post(create_connector_handler),
        )
        .route(
            "/api/connectors/{id}",
            axum::routing::delete(delete_connector_handler),
        )
        .route("/api/connectors/{id}/call", post(call_connector_handler))
        .route("/api/calendar", get(list_calendar_handler).post(create_calendar_handler))
        .route(
            "/api/calendar/{id}",
            axum::routing::delete(delete_calendar_handler),
        )
        .route(
            "/api/contacts",
            get(list_contacts_handler).post(create_contact_handler),
        )
        .route(
            "/api/contacts/{id}",
            axum::routing::delete(delete_contact_handler),
        )
        .route(
            "/api/channels/{id}/native/{adapter}",
            post(channel_native_inbound_handler),
        )
        .route("/api/channels/{id}/send", post(channel_send_handler))
        .route("/api/chat/search", get(chat_search_handler))
        .route("/api/sessions/{id}/export", get(export_session_handler))
        .route("/api/sessions/import", post(import_session_handler))
        .route("/api/export/logs", get(export_logs_handler))
        .route("/api/remote/pair/request", post(remote_pair_request_handler))
        .route("/api/remote/pair/approve", post(remote_pair_approve_handler))
        .route("/api/remote/commands", post(remote_commands_handler))
        .route("/api/remote/status", get(remote_status_handler))
        .route(
            "/api/external-agents",
            get(list_external_agents_handler).post(create_external_agent_handler),
        )
        .route(
            "/api/external-agents/{id}",
            axum::routing::delete(delete_external_agent_handler),
        )
        .route(
            "/api/external-agents/{id}/prompt",
            post(acp_external_prompt_handler),
        )
        .route("/api/acp", post(acp_server_handler))
}

pub async fn startup(state: AppState) {
    let _ = background_recover(&state).await;
    if let Ok(plan_ids) =
        sqlx::query_scalar::<_, String>("SELECT id FROM group_plans WHERE status = 'running'")
            .fetch_all(&state.inner.pool)
            .await
    {
        for plan_id in plan_ids {
            ensure_group_plan_monitor(state.clone(), plan_id).await;
        }
    }
    if let Ok(rows) = sqlx::query(
        "SELECT id, run_id FROM tasks \
         WHERE status IN ('running','dispatched') AND run_id IS NOT NULL AND run_id != ''",
    )
    .fetch_all(&state.inner.pool)
    .await
    {
        for row in rows {
            let task_id: String = row.try_get("id").unwrap_or_default();
            let run_id: String = row.try_get("run_id").unwrap_or_default();
            if !task_id.is_empty() && !run_id.is_empty() {
                ensure_task_monitor(state.clone(), task_id, run_id).await;
            }
        }
    }
    let state_clone = state.clone();
    tokio::spawn(async move {
        loop {
            tokio::time::sleep(Duration::from_secs(2)).await;
            if state_clone
                .inner
                .shutdown
                .load(std::sync::atomic::Ordering::Relaxed)
            {
                return;
            }
            let now = crate::iso_now();
            let due: Vec<String> = sqlx::query_scalar(
                "SELECT id FROM auto_checks WHERE enabled = 1 AND next_run_at IS NOT NULL AND next_run_at <= ?",
            )
            .bind(&now)
            .fetch_all(&state_clone.inner.pool)
            .await
            .unwrap_or_default();
            for id in due {
                let _ = run_auto_check_once(&state_clone, &id).await;
            }
        }
    });
}

async fn background_recover(state: &AppState) -> Result<(), AppError> {
    if !state.inner.cfg.background.recover_on_start {
        return Ok(());
    }
    let limit = state.inner.cfg.background.max_recover.clamp(1, 100) as i64;
    let rows = sqlx::query(
        "SELECT * FROM background_tasks WHERE status = 'lost' AND recovered_from IS NULL \
         ORDER BY created_at ASC LIMIT ?",
    )
    .bind(limit)
    .fetch_all(&state.inner.pool)
    .await
    .map_err(|e| db_error("list lost background tasks", e))?;
    for row in rows {
        let old_id: String = row.try_get("id").unwrap_or_default();
        let session_id: String = row.try_get("session_id").unwrap_or_default();
        let bot_id: Option<String> = row.try_get("bot_id").ok().flatten();
        let command: String = row.try_get("command").unwrap_or_default();
        let pty: i64 = row.try_get("pty").unwrap_or(0);
        let workdir: Option<String> = row.try_get("workdir").ok().flatten();
        let workdir_path = workdir
            .filter(|p| !p.trim().is_empty())
            .map(PathBuf::from)
            .unwrap_or_else(|| state.inner.cfg.data_dir.join("workspaces").join(&session_id));
        let sandbox = state.inner.settings.read().await.sandbox.clone();
        if let Ok(value) = state
            .inner
            .background
            .spawn_task(
                &state.inner.pool,
                &state.inner.cfg.data_dir,
                &workdir_path,
                &session_id,
                bot_id.as_deref(),
                &command,
                &sandbox,
                pty != 0,
            )
            .await
        {
            if let Some(new_id) = value.get("taskId").and_then(Value::as_str) {
                let _ = sqlx::query("UPDATE background_tasks SET recovered_from = ? WHERE id = ?")
                    .bind(&old_id)
                    .bind(new_id)
                    .execute(&state.inner.pool)
                    .await;
            }
        }
    }
    Ok(())
}

pub async fn routine_preauth_for_session(
    pool: &SqlitePool,
    session_id: &str,
    tool_name: &str,
) -> bool {
    let rows = sqlx::query(
        "SELECT preauth_tools FROM routines WHERE session_id = ? AND enabled = 1",
    )
    .bind(session_id)
    .fetch_all(pool)
    .await
    .unwrap_or_default();
    for row in rows {
        let text: String = row.try_get("preauth_tools").unwrap_or_default();
        let tools: Vec<String> = serde_json::from_str(&text).unwrap_or_default();
        if tools.iter().any(|tool| tool == tool_name || tool == "*") {
            return true;
        }
    }
    false
}
