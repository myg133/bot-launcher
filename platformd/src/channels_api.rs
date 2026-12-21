//! Channel API handlers: CRUD, webhook inbound authentication/dispatch,
//! session binding, and completion/reply delivery.

use super::*;

fn sha256_hex(value: &str) -> String {
    let digest = Sha256::digest(value.as_bytes());
    let mut out = String::with_capacity(64);
    for byte in digest {
        use std::fmt::Write;
        let _ = write!(out, "{byte:02x}");
    }
    out
}

fn validate_channel_reply_url(value: Option<&str>) -> Result<Option<String>, AppError> {
    let Some(raw) = value.map(str::trim).filter(|value| !value.is_empty()) else {
        return Ok(None);
    };
    if raw.len() > 2048 {
        return Err(AppError::bad_request(
            "INVALID_CHANNEL",
            "replyUrl 不能超过 2048 字符",
        ));
    }
    let parsed = reqwest::Url::parse(raw)
        .map_err(|_| AppError::bad_request("INVALID_CHANNEL", "replyUrl 格式无效"))?;
    if !matches!(parsed.scheme(), "http" | "https") {
        return Err(AppError::bad_request(
            "INVALID_CHANNEL",
            "replyUrl 只支持 http/https",
        ));
    }
    Ok(Some(raw.to_string()))
}

fn validate_channel_input(
    state: &AppState,
    input: &capabilities::ChannelInput,
    creating: bool,
) -> Result<(), AppError> {
    if creating || input.name.is_some() {
        let name = input.name.as_deref().map(str::trim).unwrap_or("");
        if name.is_empty() || name.chars().count() > 80 {
            return Err(AppError::bad_request(
                "INVALID_CHANNEL",
                "渠道名称应为 1–80 个字符",
            ));
        }
    }
    if let Some(kind) = input.kind.as_deref() {
        if !matches!(kind.trim(), "webhook" | "feishu" | "wecom" | "slack" | "wechat") {
            return Err(AppError::bad_request(
                "INVALID_CHANNEL",
                "kind 只支持 webhook/feishu/wecom/slack/wechat",
            ));
        }
    }
    validate_channel_reply_url(input.reply_url.as_deref())?;
    let _ = state;
    Ok(())
}

async fn ensure_channel_session(
    state: &AppState,
    channel: &capabilities::ChannelRow,
    requested_session: Option<&str>,
) -> Result<String, AppError> {
    if let Some(existing) = channel.session_id.as_deref() {
        if fetch_session(&state.inner.pool, existing).await?.is_some() {
            return Ok(existing.to_string());
        }
    }
    if let Some(requested) = requested_session.map(str::trim).filter(|v| !v.is_empty()) {
        if fetch_session(&state.inner.pool, requested).await?.is_none() {
            return Err(AppError::not_found("SESSION_NOT_FOUND", "会话不存在"));
        }
        capabilities::set_channel_session(&state.inner.pool, &channel.id, requested)
            .await
            .map_err(|e| db_error("bind channel session", e))?;
        return Ok(requested.to_string());
    }
    let session_id = new_id("sess");
    let mut title = format!("渠道 · {}", channel.name);
    if title.chars().count() > 120 {
        title = title.chars().take(120).collect();
    }
    let workdir = resolve_session_workdir(state, None, &session_id).await?;
    let now = iso_now();
    sqlx::query(
        "INSERT INTO sessions(id, title, bot_id, group_id, kind, workdir, created_at, updated_at) \
         VALUES(?,?,?,?,?,?,?,?)",
    )
    .bind(&session_id)
    .bind(&title)
    .bind(Some("pi"))
    .bind(Option::<String>::None)
    .bind("chat")
    .bind(workdir.to_string_lossy().to_string())
    .bind(&now)
    .bind(&now)
    .execute(&state.inner.pool)
    .await
    .map_err(|e| db_error("create channel session", e))?;
    capabilities::set_channel_session(&state.inner.pool, &channel.id, &session_id)
        .await
        .map_err(|e| db_error("bind channel session", e))?;
    Ok(session_id)
}

pub(super) async fn list_channels_handler(
    State(state): State<AppState>,
) -> Result<Json<Value>, AppError> {
    let channels = capabilities::list_channels(&state.inner.pool)
        .await
        .map_err(|e| db_error("list channels", e))?;
    Ok(Json(json!({ "channels": channels })))
}

pub(super) async fn create_channel_handler(
    State(state): State<AppState>,
    Json(payload): Json<Value>,
) -> Result<Response, AppError> {
    let input: capabilities::ChannelInput = parse_input(payload, "INVALID_CHANNEL")?;
    validate_channel_input(&state, &input, true)?;
    if let Some(session_id) = input.session_id.as_deref().filter(|v| !v.trim().is_empty()) {
        if fetch_session(&state.inner.pool, session_id.trim()).await?.is_none() {
            return Err(AppError::not_found("SESSION_NOT_FOUND", "会话不存在"));
        }
    }
    let secret = format!("chn_{}", Uuid::new_v4().simple());
    let secret_hash = sha256_hex(&secret);
    let input = input;
    let channel = capabilities::create_channel(&state.inner.pool, &input, &secret_hash)
        .await
        .map_err(|e| db_error("create channel", e))?;
    Ok((
        StatusCode::CREATED,
        Json(json!({
            "channel": channel,
            "secret": secret,
            "inboundPath": format!("/api/channels/{}/inbound", channel.id)
        })),
    )
        .into_response())
}

pub(super) async fn get_channel_handler(
    State(state): State<AppState>,
    Path(id): Path<String>,
) -> Result<Json<Value>, AppError> {
    let channel = capabilities::get_channel(&state.inner.pool, &id)
        .await
        .map_err(|e| db_error("get channel", e))?
        .ok_or_else(|| AppError::not_found("CHANNEL_NOT_FOUND", "渠道不存在"))?;
    Ok(Json(json!({ "channel": channel })))
}

pub(super) async fn update_channel_handler(
    State(state): State<AppState>,
    Path(id): Path<String>,
    Json(payload): Json<Value>,
) -> Result<Json<Value>, AppError> {
    let input: capabilities::ChannelInput = parse_input(payload, "INVALID_CHANNEL")?;
    validate_channel_input(&state, &input, false)?;
    if input.name.is_none()
        && input.kind.is_none()
        && input.session_id.is_none()
        && input.reply_url.is_none()
        && input.enabled.is_none()
    {
        return Err(AppError::bad_request("EMPTY_UPDATE", "没有需要更新的字段"));
    }
    if let Some(session_id) = input.session_id.as_deref().filter(|v| !v.trim().is_empty()) {
        if fetch_session(&state.inner.pool, session_id.trim()).await?.is_none() {
            return Err(AppError::not_found("SESSION_NOT_FOUND", "会话不存在"));
        }
    }
    let channel = capabilities::update_channel(&state.inner.pool, &id, &input)
        .await
        .map_err(|e| db_error("update channel", e))?
        .ok_or_else(|| AppError::not_found("CHANNEL_NOT_FOUND", "渠道不存在"))?;
    Ok(Json(json!({ "channel": channel })))
}

pub(super) async fn delete_channel_handler(
    State(state): State<AppState>,
    Path(id): Path<String>,
) -> Result<Json<Value>, AppError> {
    let deleted = capabilities::delete_channel(&state.inner.pool, &id)
        .await
        .map_err(|e| db_error("delete channel", e))?;
    if !deleted {
        return Err(AppError::not_found("CHANNEL_NOT_FOUND", "渠道不存在"));
    }
    Ok(Json(json!({ "deleted": true })))
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct ChannelInboundBody {
    text: String,
    #[serde(default)]
    session_id: Option<String>,
}

pub(super) async fn channel_inbound_handler(
    State(state): State<AppState>,
    Path(id): Path<String>,
    headers: HeaderMap,
    Json(body): Json<ChannelInboundBody>,
) -> Result<Response, AppError> {
    let channel = capabilities::get_channel(&state.inner.pool, &id)
        .await
        .map_err(|e| db_error("get channel", e))?
        .ok_or_else(|| AppError::not_found("CHANNEL_NOT_FOUND", "渠道不存在"))?;
    if !channel.enabled {
        return Err(AppError::new(
            StatusCode::FORBIDDEN,
            "CHANNEL_DISABLED",
            "渠道已停用",
        ));
    }
    let supplied = headers
        .get(header::AUTHORIZATION)
        .and_then(|value| value.to_str().ok())
        .and_then(|value| value.strip_prefix("Bearer "))
        .unwrap_or("");
    let expected_hash = capabilities::get_channel_secret_hash(&state.inner.pool, &id)
        .await
        .map_err(|e| db_error("channel secret", e))?
        .unwrap_or_default();
    let supplied_hash = sha256_hex(supplied);
    if supplied.is_empty() || !constant_time_eq(supplied_hash.as_bytes(), expected_hash.as_bytes()) {
        return Err(AppError::new(
            StatusCode::UNAUTHORIZED,
            "UNAUTHORIZED",
            "渠道密钥无效",
        ));
    }
    let text = body.text.trim().to_string();
    if text.is_empty() {
        return Err(AppError::bad_request("EMPTY_MESSAGE", "消息不能为空"));
    }
    if text.chars().count() > 32_000 {
        return Err(AppError::bad_request(
            "MESSAGE_TOO_LONG",
            "单条消息不能超过 32000 个字符",
        ));
    }
    if let (Some(bound), Some(requested)) = (
        channel.session_id.as_deref(),
        body.session_id.as_deref().map(str::trim).filter(|v| !v.is_empty()),
    ) {
        if bound != requested {
            return Err(AppError::bad_request(
                "CHANNEL_SESSION_MISMATCH",
                "渠道已绑定其他会话",
            ));
        }
    }
    let session_id =
        ensure_channel_session(&state, &channel, body.session_id.as_deref()).await?;
    let started = start_run_for_session(&state, &session_id, &text).await?;
    Ok((
        StatusCode::ACCEPTED,
        Json(json!({
            "channelId": id,
            "sessionId": session_id,
            "started": started
        })),
    )
        .into_response())
}

pub(crate) async fn deliver_channel_reply(
    state: AppState,
    session_id: String,
    run_id: String,
    status: String,
    text: Option<String>,
    output_json: Option<String>,
    error_json: Option<String>,
) {
    let channels = match capabilities::channels_for_session(&state.inner.pool, &session_id).await {
        Ok(channels) => channels,
        Err(error) => {
            eprintln!("渠道回复查询失败: {error}");
            return;
        }
    };
    let output = output_json
        .as_deref()
        .and_then(|value| serde_json::from_str::<Value>(value).ok());
    let error = error_json
        .as_deref()
        .and_then(|value| serde_json::from_str::<Value>(value).ok());
    for channel in channels {
        let Some(reply_url) = channel.reply_url.clone() else {
            continue;
        };
        let payload = json!({
            "channelId": channel.id,
            "sessionId": session_id,
            "runId": run_id,
            "status": status,
            "text": text,
            "output": output,
            "error": error
        });
        let result = state
            .inner
            .http
            .post(&reply_url)
            .timeout(Duration::from_secs(10))
            .header("X-Pibot-Channel", &channel.id)
            .json(&payload)
            .send()
            .await;
        match result {
            Ok(response) if response.status().is_success() => {}
            Ok(response) => eprintln!(
                "渠道 {} 回复投递失败: HTTP {}",
                channel.id,
                response.status().as_u16()
            ),
            Err(error) => eprintln!("渠道 {} 回复投递失败: {error}", channel.id),
        }
    }
}
