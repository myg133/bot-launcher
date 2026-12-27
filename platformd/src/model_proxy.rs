use super::*;
use axum::body::Body;
use axum::http::{Method, Uri};
use axum::response::Response;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use base64::Engine;
use chrono::{DateTime, Utc};
use rand::RngCore;
use std::collections::HashMap;
use std::sync::Mutex as StdMutex;

const PROXY_PREFIX: &str = "/model-proxy";

#[derive(Clone, Debug)]
pub(crate) struct ModelGrant {
    pub(crate) run_id: String,
    pub(crate) attempt_id: String,
    pub(crate) session_id: String,
    pub(crate) upstream_base_url: String,
    pub(crate) secret_name: Option<String>,
    pub(crate) real_model_id: Option<String>,
    pub(crate) expires_at: DateTime<Utc>,
    pub(crate) revoked: bool,
}

pub(crate) struct IssuedModelAccess {
    pub(crate) base_url: Option<String>,
    pub(crate) token: Option<String>,
    pub(crate) model_id: Option<String>,
}

#[derive(Default)]
pub(crate) struct ModelProxy {
    grants: StdMutex<HashMap<String, ModelGrant>>,
}

impl ModelProxy {
    pub(crate) fn new() -> Self {
        Self::default()
    }

    fn token_hash(token: &str) -> String {
        crate::crypto::sha256_hex(token.as_bytes())
    }

    pub(crate) fn issue(&self, grant: ModelGrant) -> Result<String, String> {
        let mut raw = [0u8; 32];
        rand::rngs::OsRng.fill_bytes(&mut raw);
        let token = URL_SAFE_NO_PAD.encode(raw);
        let key = Self::token_hash(&token);
        let now = Utc::now();
        let mut grants = self
            .grants
            .lock()
            .map_err(|_| "模型代理令牌表锁失败".to_string())?;
        grants.retain(|_, existing| {
            !existing.revoked
                && existing.expires_at > now
                && existing.session_id != grant.session_id
                && existing.run_id != grant.run_id
        });
        grants.insert(key, grant);
        Ok(token)
    }

    pub(crate) fn lookup(&self, token: &str) -> Option<ModelGrant> {
        let key = Self::token_hash(token);
        let now = Utc::now();
        let mut grants = self.grants.lock().ok()?;
        grants.retain(|_, grant| !grant.revoked && grant.expires_at > now);
        grants.get(&key).cloned()
    }

    pub(crate) fn revoke_run(&self, run_id: &str) -> usize {
        let Ok(mut grants) = self.grants.lock() else {
            return 0;
        };
        let before = grants.len();
        grants.retain(|_, grant| grant.run_id != run_id);
        before.saturating_sub(grants.len())
    }

    pub(crate) fn refresh_run(&self, run_id: &str, expires_at: DateTime<Utc>) {
        if let Ok(mut grants) = self.grants.lock() {
            for grant in grants.values_mut() {
                if grant.run_id == run_id && expires_at > grant.expires_at {
                    grant.expires_at = expires_at;
                }
            }
        }
    }
}

pub(crate) fn proxy_public_base(cfg: &crate::config::ConfigFile) -> String {
    if let Some(url) = cfg
        .model_proxy
        .advertise_url
        .as_deref()
        .map(str::trim)
        .filter(|value| !value.is_empty())
    {
        let base = url.trim_end_matches('/');
        if base.ends_with(PROXY_PREFIX) {
            return base.to_string();
        }
        return format!("{base}{PROXY_PREFIX}");
    }
    let listen = cfg.listen.trim();
    let host_port = if let Some(rest) = listen.strip_prefix("0.0.0.0") {
        format!("127.0.0.1{rest}")
    } else {
        listen.to_string()
    };
    format!("http://{host_port}{PROXY_PREFIX}")
}

pub(crate) fn issue_model_access(
    state: &AppState,
    run_id: &str,
    attempt_id: &str,
    session_id: &str,
    deadline: DateTime<Utc>,
    upstream_base_url: Option<&str>,
    token_env: Option<&str>,
    model_id: Option<&str>,
) -> Result<IssuedModelAccess, String> {
    let Some(upstream) = upstream_base_url
        .map(str::trim)
        .filter(|value| !value.is_empty())
    else {
        return Ok(IssuedModelAccess {
            base_url: None,
            token: None,
            model_id: None,
        });
    };
    let grace = state.inner.cfg.model_proxy.token_grace_seconds as i64;
    let now = Utc::now();
    let expires_at = (deadline + ChronoDuration::seconds(grace))
        .max(now + ChronoDuration::seconds(grace.max(60)));
    let secret_name = token_env
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .map(str::to_string);
    let real_model_id = model_id
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .map(str::to_string);
    let public_model_id = real_model_id.as_ref().map(|_| {
        let mut random = [0u8; 8];
        rand::rngs::OsRng.fill_bytes(&mut random);
        format!("bot-model-{}", crate::crypto::sha256_hex(&random)[..16].to_string())
    });
    let grant = ModelGrant {
        run_id: run_id.to_string(),
        attempt_id: attempt_id.to_string(),
        session_id: session_id.to_string(),
        upstream_base_url: upstream.trim_end_matches('/').to_string(),
        secret_name,
        real_model_id,
        expires_at,
        revoked: false,
    };
    let token = state.inner.model_proxy.issue(grant)?;
    Ok(IssuedModelAccess {
        base_url: Some(proxy_public_base(&state.inner.cfg)),
        token: Some(token),
        model_id: public_model_id,
    })
}

fn proxy_error(status: StatusCode, code: &str, message: impl Into<String>) -> Response {
    (
        status,
        Json(json!({
            "error": {
                "code": code,
                "message": message.into(),
            }
        })),
    )
        .into_response()
}

fn request_token(headers: &HeaderMap) -> Option<String> {
    if let Some(value) = headers
        .get(header::AUTHORIZATION)
        .and_then(|value| value.to_str().ok())
    {
        let trimmed = value.trim();
        for prefix in ["Bearer ", "bearer ", "Token "] {
            if let Some(rest) = trimmed.strip_prefix(prefix) {
                let token = rest.trim();
                if !token.is_empty() {
                    return Some(token.to_string());
                }
            }
        }
    }
    for name in ["x-api-key", "x-bot-launcher-model-token"] {
        if let Some(token) = headers
            .get(name)
            .and_then(|value| value.to_str().ok())
            .map(str::trim)
            .filter(|value| !value.is_empty())
        {
            return Some(token.to_string());
        }
    }
    None
}

fn skip_request_header(name: &str) -> bool {
    matches!(
        name,
        "host"
            | "content-length"
            | "connection"
            | "transfer-encoding"
            | "upgrade"
            | "proxy-authorization"
            | "proxy-authenticate"
            | "te"
            | "trailer"
            | "keep-alive"
            | "accept-encoding"
            | "authorization"
            | "x-api-key"
            | "x-bot-launcher-model-token"
    )
}

fn skip_response_header(name: &str) -> bool {
    matches!(
        name,
        "connection"
            | "transfer-encoding"
            | "content-length"
            | "keep-alive"
            | "proxy-authenticate"
            | "proxy-authorization"
            | "te"
            | "trailer"
            | "upgrade"
    )
}

pub(crate) async fn proxy_handler(
    State(state): State<AppState>,
    Path(_path): Path<String>,
    uri: Uri,
    method: Method,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    let Some(token) = request_token(&headers) else {
        return proxy_error(
            StatusCode::UNAUTHORIZED,
            "MODEL_TOKEN_MISSING",
            "缺少模型代理令牌",
        );
    };
    let Some(grant) = state.inner.model_proxy.lookup(&token) else {
        return proxy_error(
            StatusCode::UNAUTHORIZED,
            "MODEL_TOKEN_INVALID",
            "模型代理令牌无效或已过期",
        );
    };
    if Utc::now() >= grant.expires_at {
        let _ = state.inner.model_proxy.revoke_run(&grant.run_id);
        return proxy_error(
            StatusCode::UNAUTHORIZED,
            "MODEL_TOKEN_EXPIRED",
            "模型代理令牌已过期",
        );
    }
    let run_row = sqlx::query(
        "SELECT status, cancel_requested, attempt_id FROM runs WHERE run_id = ?",
    )
    .bind(&grant.run_id)
    .fetch_optional(&state.inner.pool)
    .await;
    let active = match run_row {
        Ok(Some(row)) => {
            let status: String = row.try_get("status").unwrap_or_default();
            let cancel: i64 = row.try_get("cancel_requested").unwrap_or(0);
            let attempt: String = row.try_get("attempt_id").unwrap_or_default();
            matches!(status.as_str(), "dispatching" | "running")
                && cancel == 0
                && attempt == grant.attempt_id
        }
        Ok(None) => false,
        Err(_) => {
            return proxy_error(
                StatusCode::SERVICE_UNAVAILABLE,
                "MODEL_PROXY_STATE_ERROR",
                "暂时无法校验运行状态",
            );
        }
    };
    if !active {
        let _ = state.inner.model_proxy.revoke_run(&grant.run_id);
        return proxy_error(
            StatusCode::UNAUTHORIZED,
            "MODEL_TOKEN_REVOKED",
            "模型代理令牌已作废（运行已结束或已取消）",
        );
    }

    let upstream_auth = match grant.secret_name.as_deref() {
        Some(name) => match crate::advanced::lookup_secret(name) {
            Some(value) if !value.is_empty() => Some(value),
            _ => {
                return proxy_error(
                    StatusCode::SERVICE_UNAVAILABLE,
                    "MODEL_CREDENTIAL_UNAVAILABLE",
                    format!("模型凭据 {name} 未配置或已被删除"),
                );
            }
        },
        None => None,
    };

    let uri_path = uri.path();
    let suffix = uri_path.strip_prefix(PROXY_PREFIX).unwrap_or(uri_path);
    let suffix = if suffix.is_empty() {
        "/".to_string()
    } else if suffix.starts_with('/') {
        suffix.to_string()
    } else {
        format!("/{suffix}")
    };
    let query = uri
        .query()
        .map(|value| format!("?{value}"))
        .unwrap_or_default();
    let target = format!(
        "{}{}{}",
        grant.upstream_base_url.trim_end_matches('/'),
        suffix,
        query
    );
    let mut body = body;
    if let Some(real_model) = grant.real_model_id.as_deref() {
        let content_type = headers
            .get(header::CONTENT_TYPE)
            .and_then(|value| value.to_str().ok())
            .unwrap_or("");
        if content_type.to_ascii_lowercase().contains("json") {
            if let Ok(mut value) = serde_json::from_slice::<Value>(&body) {
                if let Some(object) = value.as_object_mut() {
                    if object.contains_key("model") {
                        object.insert("model".into(), json!(real_model));
                        if let Ok(encoded) = serde_json::to_vec(&value) {
                            body = Bytes::from(encoded);
                        }
                    }
                }
            }
        }
    }
    let reqwest_method = match reqwest::Method::from_bytes(method.as_str().as_bytes()) {
        Ok(value) => value,
        Err(_) => {
            return proxy_error(
                StatusCode::METHOD_NOT_ALLOWED,
                "MODEL_PROXY_METHOD",
                "不支持的 HTTP 方法",
            );
        }
    };
    let mut builder = state
        .inner
        .proxy_http
        .request(reqwest_method, &target)
        .body(body);
    for (name, value) in headers.iter() {
        let lower = name.as_str().to_ascii_lowercase();
        if skip_request_header(&lower) {
            continue;
        }
        builder = builder.header(name.clone(), value.clone());
    }
    if let Some(key) = upstream_auth {
        builder = builder.bearer_auth(key);
    }
    let model_guard =
        crate::run_activity::begin_model(&state.inner.pool, &grant.run_id).await;
    let first_byte_timeout = Duration::from_secs(
        state.inner.cfg.model_proxy.first_byte_timeout_seconds.max(5) as u64,
    );
    let stream_idle_timeout = Duration::from_secs(
        state.inner.cfg.model_proxy.stream_idle_timeout_seconds.max(5) as u64,
    );
    let upstream = match tokio::time::timeout(first_byte_timeout, builder.send()).await {
        Ok(Ok(response)) => response,
        Ok(Err(_)) => {
            return proxy_error(
                StatusCode::BAD_GATEWAY,
                "MODEL_PROXY_UPSTREAM_ERROR",
                "转发请求到模型上游失败",
            );
        }
        Err(_) => {
            crate::run_activity::touch_model(
                &state.inner.pool,
                &grant.run_id,
                "model_first_byte_timeout",
            )
            .await;
            return proxy_error(
                StatusCode::GATEWAY_TIMEOUT,
                "MODEL_FIRST_BYTE_TIMEOUT",
                format!(
                    "模型上游 {} 秒内没有返回响应头，已中止请求",
                    first_byte_timeout.as_secs()
                ),
            );
        }
    };
    crate::run_activity::touch_model(&state.inner.pool, &grant.run_id, "model_response").await;
    let status = StatusCode::from_u16(upstream.status().as_u16())
        .unwrap_or(StatusCode::BAD_GATEWAY);
    let mut response_builder = Response::builder().status(status);
    for (name, value) in upstream.headers().iter() {
        let lower = name.as_str().to_ascii_lowercase();
        if skip_response_header(&lower) {
            continue;
        }
        response_builder = response_builder.header(name.clone(), value.clone());
    }
    let pool = state.inner.pool.clone();
    let run_id = grant.run_id.clone();
    let stream = futures_util::stream::unfold(
        (
            Some(upstream),
            model_guard,
            pool,
            run_id,
            stream_idle_timeout,
            std::time::Instant::now(),
        ),
        |(response, guard, pool, run_id, idle, last_touch)| async move {
            let Some(mut response) = response else {
                return None;
            };
            match tokio::time::timeout(idle, response.chunk()).await {
                Ok(Ok(Some(chunk))) => {
                    let now = std::time::Instant::now();
                    let should_touch = now.duration_since(last_touch) >= Duration::from_secs(2);
                    if should_touch {
                        crate::run_activity::touch_model(&pool, &run_id, "model_chunk").await;
                    }
                    let next_touch = if should_touch { now } else { last_touch };
                    Some((
                        Ok::<Bytes, std::io::Error>(chunk),
                        (Some(response), guard, pool, run_id, idle, next_touch),
                    ))
                }
                Ok(Ok(None)) => None,
                Ok(Err(error)) => Some((
                    Err(std::io::Error::other(error)),
                    (None, guard, pool, run_id, idle, last_touch),
                )),
                Err(_) => Some((
                    Err(std::io::Error::new(
                        std::io::ErrorKind::TimedOut,
                        "模型上游流式输出空闲超时",
                    )),
                    (None, guard, pool, run_id, idle, last_touch),
                )),
            }
        },
    );
    match response_builder.body(Body::from_stream(stream)) {
        Ok(response) => response,
        Err(_) => proxy_error(
            StatusCode::BAD_GATEWAY,
            "MODEL_PROXY_RESPONSE_ERROR",
            "构造模型上游响应失败",
        ),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn proxy_base_derives_from_listen_and_advertise_url() {
        let cfg = crate::config::ConfigFile {
            listen: "127.0.0.1:9300".into(),
            data_dir: PathBuf::from("."),
            callback_url: "http://127.0.0.1:9300/internal/callbacks".into(),
            callback_token: None,
            api_token: None,
            sidecar: Default::default(),
            model_proxy: Default::default(),
            sandbox: Default::default(),
            background: Default::default(),
            vision: Default::default(),
            retention: Default::default(),
            defaults: Default::default(),
            config_dir: PathBuf::from("."),
        };
        assert_eq!(proxy_public_base(&cfg), "http://127.0.0.1:9300/model-proxy");
        let mut cfg = cfg;
        cfg.model_proxy.advertise_url = Some("http://10.0.0.5:9300".into());
        assert_eq!(proxy_public_base(&cfg), "http://10.0.0.5:9300/model-proxy");
        cfg.model_proxy.advertise_url = Some("https://proxy.example/model-proxy".into());
        assert_eq!(proxy_public_base(&cfg), "https://proxy.example/model-proxy");
    }

    #[test]
    fn rotated_tokens_are_opaque_and_old_session_grant_is_revoked() {
        let proxy = ModelProxy::new();
        let base = ModelGrant {
            run_id: "run-1".into(),
            attempt_id: "att-1".into(),
            session_id: "sess-1".into(),
            upstream_base_url: "http://127.0.0.1:9".into(),
            secret_name: Some("KEY".into()),
            real_model_id: Some("model".into()),
            expires_at: Utc::now() + ChronoDuration::seconds(60),
            revoked: false,
        };
        let first = proxy.issue(base.clone()).expect("issue first");
        assert!(proxy.lookup(&first).is_some());
        let second = proxy
            .issue(ModelGrant {
                run_id: "run-2".into(),
                attempt_id: "att-2".into(),
                session_id: "sess-1".into(),
                ..base
            })
            .expect("issue second");
        assert_ne!(first, second);
        assert!(proxy.lookup(&first).is_none());
        assert!(proxy.lookup(&second).is_some());
    }
}
