//! Model provider catalog, runtime resolution, usage accounting, and secret HTTP handlers.

use super::*;

// ─────────────────────────── Providers & usage ───────────────────────────

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct ProviderRow {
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
pub(super) struct ProviderInput {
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

pub(super) fn provider_from_row(row: &sqlx::sqlite::SqliteRow) -> Result<ProviderRow, sqlx::Error> {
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

pub(super) async fn get_provider(pool: &SqlitePool, id: &str) -> Result<Option<ProviderRow>, sqlx::Error> {
    let row = sqlx::query("SELECT * FROM providers WHERE id = ?")
        .bind(id)
        .fetch_optional(pool)
        .await?;
    row.as_ref().map(provider_from_row).transpose()
}

pub(super) async fn list_providers(pool: &SqlitePool) -> Result<Vec<ProviderRow>, sqlx::Error> {
    let rows = sqlx::query("SELECT * FROM providers ORDER BY created_at ASC, rowid ASC")
        .fetch_all(pool)
        .await?;
    rows.iter().map(provider_from_row).collect()
}

pub(super) async fn create_provider(pool: &SqlitePool, input: &ProviderInput) -> Result<ProviderRow, sqlx::Error> {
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

pub(super) async fn update_provider(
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

pub(super) async fn delete_provider(pool: &SqlitePool, id: &str) -> Result<bool, sqlx::Error> {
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
    pub model_token_env: Option<String>,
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
    RuntimeResolution {
        engine,
        model_id,
        base_url,
        model_token_env: token_env.filter(|name| !name.trim().is_empty()),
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

pub(super) async fn list_providers_handler(State(state): State<AppState>) -> Result<Json<Value>, AppError> {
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

pub(super) async fn create_provider_handler(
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

pub(super) async fn get_provider_handler(
    State(state): State<AppState>,
    Path(id): Path<String>,
) -> Result<Json<Value>, AppError> {
    let provider = get_provider(&state.inner.pool, &id)
        .await
        .map_err(|e| db_error("get provider", e))?
        .ok_or_else(|| AppError::not_found("PROVIDER_NOT_FOUND", "provider 不存在"))?;
    Ok(Json(json!({"provider": provider})))
}

pub(super) async fn update_provider_handler(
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

pub(super) async fn delete_provider_handler(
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

pub(super) async fn list_models_handler(State(state): State<AppState>) -> Result<Json<Value>, AppError> {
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

pub(super) fn agent_provider_presets() -> Vec<Value> {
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

pub(super) async fn agent_providers_overview_handler(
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

pub(super) async fn list_secrets_handler() -> Json<Value> {
    Json(masked_vault_info())
}

pub(super) async fn put_secret_handler(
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

pub(super) async fn delete_secret_handler(Path(name): Path<String>) -> Result<Json<Value>, AppError> {
    let deleted = secret_delete(&name)
        .map_err(|message| AppError::internal_with_message("SECRET_VAULT_WRITE", message))?;
    Ok(Json(json!({"ok": true, "deleted": deleted})))
}

pub(super) async fn list_usage_handler(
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
