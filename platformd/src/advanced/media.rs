//! ComfyUI workflow submission/polling and media job status.

use super::*;

// ─────────────────────────── Media / ComfyUI ───────────────────────────

pub(super) async fn comfyui_submit(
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
        .json(&json!({"prompt": workflow, "client_id": "bot-launcherd"}))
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

pub(super) async fn comfyui_poll(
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

pub(super) async fn comfyui_execute(
    state: &AppState,
    ctx: &ToolContext,
    workflow: &Value,
    endpoint: Option<&str>,
    wait: bool,
    timeout_seconds: u64,
) -> Result<Value, AppError> {
    let endpoint = endpoint
        .map(str::to_string)
        .or_else(|| std::env::var("BOT_LAUNCHER_COMFYUI_ENDPOINT").ok())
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
                            let safe = filename.replace(['/', '\\'], "_");
                            let raw = format!("comfyui-{}-{}", prompt_id, safe);
                            if let Ok(path) = crate::tools::resolve_work_write_path(ctx, Some(&raw)) {
                                if let Ok(()) = tokio::fs::write(&path, &bytes).await {
                                    saved.push(json!({"path": path.to_string_lossy(), "bytes": bytes.len()}));
                                }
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

pub(super) fn urlencode_simple(value: &str) -> String {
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

pub(super) async fn media_job_status_handler(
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
