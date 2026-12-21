//! Generic HTTP connectors.

use super::*;

// ─────────────────────────── Connectors / calendar / contacts ───────────────────────────

pub(super) async fn list_connectors_handler(State(state): State<AppState>) -> Result<Json<Value>, AppError> {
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

pub(super) async fn create_connector_handler(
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

pub(super) async fn delete_connector_handler(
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

pub(super) async fn call_connector(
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

pub(super) async fn call_connector_handler(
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
