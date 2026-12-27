//! Run dispatch, sidecar SSE polling/event routing, engine raw thinking/usage
//! collection, failure finalization, and cancellation.

use super::*;

const MAX_DISPATCH_ATTEMPTS: u32 = 4;

fn dispatch_retry_delay(attempt_index: u32, retry_after: Option<&str>) -> Duration {
    if let Some(seconds) = retry_after.and_then(|value| value.trim().parse::<u64>().ok()) {
        return Duration::from_millis(seconds.saturating_mul(1000).clamp(50, 2000));
    }
    match attempt_index {
        0 => Duration::from_millis(200),
        1 => Duration::from_millis(500),
        _ => Duration::from_millis(1000),
    }
}

pub(super) fn thinking_from_engine_raw(content: &str) -> String {
    let mut streamed = String::new();
    let mut fallback_blocks: Vec<String> = Vec::new();
    for line in content.lines() {
        let line = line.trim();
        if line.is_empty() {
            continue;
        }
        let Ok(record) = serde_json::from_str::<Value>(line) else {
            continue;
        };
        match record.get("type").and_then(Value::as_str) {
            Some("message_update") => {
                let Some(event) = record.get("assistantMessageEvent") else {
                    continue;
                };
                match event.get("type").and_then(Value::as_str) {
                    Some("thinking_start") => {
                        if !streamed.trim().is_empty() && !streamed.ends_with("\n\n") {
                            streamed.push_str("\n\n");
                        }
                    }
                    Some("thinking_delta") => {
                        if let Some(delta) = event.get("delta").and_then(Value::as_str) {
                            if !delta.is_empty() {
                                streamed.push_str(delta);
                            }
                        }
                    }
                    _ => {}
                }
            }
            Some("message_end") => {
                if let Some(blocks) = record
                    .get("message")
                    .and_then(|message| message.get("content"))
                    .and_then(Value::as_array)
                {
                    for block in blocks {
                        if block.get("type").and_then(Value::as_str) == Some("thinking") {
                            if let Some(text) = block
                                .get("thinking")
                                .and_then(Value::as_str)
                                .map(str::trim)
                                .filter(|text| !text.is_empty())
                            {
                                fallback_blocks.push(text.to_string());
                            }
                        }
                    }
                }
            }
            _ => {}
        }
    }
    if streamed.trim().is_empty() {
        fallback_blocks.join("\n\n")
    } else {
        streamed
    }
}

pub(super) fn usage_from_engine_raw(content: &str) -> Option<Value> {
    let mut input_tokens = 0u64;
    let mut output_tokens = 0u64;
    let mut cache_read = 0u64;
    let mut cache_write = 0u64;
    let mut cost = 0.0f64;
    let mut cost_seen = false;
    let mut seen = false;
    for line in content.lines() {
        let line = line.trim();
        if line.is_empty() {
            continue;
        }
        let Ok(record) = serde_json::from_str::<Value>(line) else {
            continue;
        };
        if record.get("type").and_then(Value::as_str) != Some("message_end") {
            continue;
        }
        let Some(message) = record.get("message") else {
            continue;
        };
        if message
            .get("role")
            .and_then(Value::as_str)
            .map(|role| role != "assistant")
            .unwrap_or(false)
        {
            continue;
        }
        let Some(usage) = message.get("usage").or_else(|| record.get("usage")) else {
            continue;
        };
        if !usage.is_object() {
            continue;
        }
        seen = true;
        let value = |keys: &[&str]| -> u64 {
            keys.iter()
                .find_map(|key| usage.get(*key).and_then(Value::as_u64))
                .unwrap_or(0)
        };
        input_tokens = input_tokens.saturating_add(value(&["input", "inputTokens", "promptTokens"]));
        output_tokens = output_tokens.saturating_add(value(&["output", "outputTokens", "completionTokens"]));
        cache_read = cache_read.saturating_add(value(&["cacheRead", "cacheReadTokens"]));
        cache_write = cache_write.saturating_add(value(&["cacheWrite", "cacheWriteTokens"]));
        match usage.get("cost") {
            Some(Value::Number(number)) => {
                if let Some(total) = number.as_f64() {
                    cost += total;
                    cost_seen = true;
                }
            }
            Some(Value::Object(map)) => {
                if let Some(total) = map.get("total").and_then(Value::as_f64) {
                    cost += total;
                    cost_seen = true;
                } else {
                    let sum: f64 = map.values().filter_map(Value::as_f64).sum();
                    if sum > 0.0 {
                        cost += sum;
                        cost_seen = true;
                    }
                }
            }
            _ => {}
        }
    }
    if !seen {
        return None;
    }
    let prompt_tokens = input_tokens
        .saturating_add(cache_read)
        .saturating_add(cache_write);
    let total_tokens = prompt_tokens.saturating_add(output_tokens);
    let mut result = json!({
        "inputTokens": prompt_tokens,
        "outputTokens": output_tokens,
        "totalTokens": total_tokens,
        "cacheReadTokens": cache_read,
        "cacheWriteTokens": cache_write,
        "source": "engine_raw"
    });
    if cost_seen {
        result["cost"] = json!(cost);
    }
    Some(result)
}

async fn collect_engine_thinking(dir: &std::path::Path) -> String {
    let Ok(mut entries) = tokio::fs::read_dir(dir).await else {
        return String::new();
    };
    let mut files = Vec::new();
    while let Ok(Some(entry)) = entries.next_entry().await {
        let path = entry.path();
        if path.extension().and_then(|ext| ext.to_str()) == Some("jsonl") {
            files.push(path);
        }
    }
    files.sort();
    let mut combined = String::new();
    for path in files {
        let Ok(content) = tokio::fs::read_to_string(&path).await else {
            continue;
        };
        let text = thinking_from_engine_raw(&content);
        let text = text.trim();
        if text.is_empty() {
            continue;
        }
        if !combined.is_empty() {
            combined.push_str("\n\n");
        }
        combined.push_str(text);
    }
    if combined.chars().count() > 200_000 {
        let mut truncated: String = combined.chars().take(200_000).collect();
        truncated.push_str("\n…");
        truncated
    } else {
        combined
    }
}

async fn collect_engine_usage(dir: &std::path::Path) -> Option<Value> {
    let Ok(mut entries) = tokio::fs::read_dir(dir).await else {
        return None;
    };
    let mut files = Vec::new();
    while let Ok(Some(entry)) = entries.next_entry().await {
        let path = entry.path();
        if path.extension().and_then(|ext| ext.to_str()) == Some("jsonl") {
            files.push(path);
        }
    }
    files.sort();
    let mut input_tokens = 0u64;
    let mut output_tokens = 0u64;
    let mut cache_read = 0u64;
    let mut cache_write = 0u64;
    let mut cost = 0.0f64;
    let mut cost_seen = false;
    let mut seen = false;
    for path in files {
        let Ok(content) = tokio::fs::read_to_string(&path).await else {
            continue;
        };
        let Some(usage) = usage_from_engine_raw(&content) else {
            continue;
        };
        seen = true;
        input_tokens = input_tokens
            .saturating_add(usage.get("inputTokens").and_then(Value::as_u64).unwrap_or(0));
        output_tokens = output_tokens
            .saturating_add(usage.get("outputTokens").and_then(Value::as_u64).unwrap_or(0));
        cache_read = cache_read
            .saturating_add(usage.get("cacheReadTokens").and_then(Value::as_u64).unwrap_or(0));
        cache_write = cache_write
            .saturating_add(usage.get("cacheWriteTokens").and_then(Value::as_u64).unwrap_or(0));
        if let Some(value) = usage.get("cost").and_then(Value::as_f64) {
            cost += value;
            cost_seen = true;
        }
    }
    if !seen {
        return None;
    }
    let mut result = json!({
        "inputTokens": input_tokens,
        "outputTokens": output_tokens,
        "totalTokens": input_tokens.saturating_add(output_tokens),
        "cacheReadTokens": cache_read,
        "cacheWriteTokens": cache_write,
        "source": "engine_raw"
    });
    if cost_seen {
        result["cost"] = json!(cost);
    }
    Some(result)
}

async fn sync_run_thinking(state: &AppState, run_id: &str, attempt_id: &str) {
    let Some(work_root) = state.inner.cfg.sidecar.work_root.as_ref() else {
        return;
    };
    let dir = work_root.join("runs").join(run_id).join("engine-raw");
    let thinking = collect_engine_thinking(&dir).await;
    if !thinking.is_empty() {
        let _ = sqlx::query(
            "UPDATE runs SET thinking_text = ?, updated_at = ? \
             WHERE run_id = ? AND attempt_id = ? AND thinking_text <> ?",
        )
        .bind(&thinking)
        .bind(iso_now())
        .bind(run_id)
        .bind(attempt_id)
        .bind(&thinking)
        .execute(&state.inner.pool)
        .await;
    }
    if let Some(usage) = collect_engine_usage(&dir).await {
        if let Ok(usage_json) = serde_json::to_string(&usage) {
            let _ = sqlx::query(
                "UPDATE runs SET usage_json = ?, updated_at = ? \
                 WHERE run_id = ? AND attempt_id = ? \
                   AND (usage_json IS NULL OR usage_json = '' OR usage_json = 'null')",
            )
            .bind(&usage_json)
            .bind(iso_now())
            .bind(run_id)
            .bind(attempt_id)
            .execute(&state.inner.pool)
            .await;
        }
    }
}

async fn thinking_tailer(state: AppState, run_id: String, attempt_id: String) {
    if state.inner.cfg.sidecar.work_root.is_none() {
        return;
    }
    loop {
        sync_run_thinking(&state, &run_id, &attempt_id).await;
        if state.inner.shutdown.load(Ordering::Relaxed) {
            return;
        }
        match fetch_run(&state.inner.pool, &run_id).await {
            Ok(Some(run)) if run.attempt_id == attempt_id && !run.is_terminal() => {}
            _ => break,
        }
        tokio::time::sleep(Duration::from_millis(120)).await;
    }
    tokio::time::sleep(Duration::from_millis(120)).await;
    sync_run_thinking(&state, &run_id, &attempt_id).await;
    // The pi MCP bridge does not forward usage in `complete_step`; when the
    // sidecar omitted usage, record the totals aggregated from pi's raw JSONL.
    if let Ok(Some(run)) = fetch_run(&state.inner.pool, &run_id).await {
        if run.attempt_id == attempt_id {
            if let Some(usage_json) = run
                .usage_json
                .as_deref()
                .filter(|text| !text.trim().is_empty() && *text != "null")
            {
                record_run_usage(&state, &run, Some(usage_json)).await;
            }
        }
    }
    if let Some(work_root) = state.inner.cfg.sidecar.work_root.as_ref() {
        let raw_dir = work_root.join("runs").join(&run_id).join("engine-raw");
        let _ = tokio::fs::remove_dir_all(&raw_dir).await;
    }
}

pub(crate) async fn dispatch_to_sidecar(state: AppState, run_id: String, request: RunRequest) {
    crate::engines::sync_sidecar_timeout_limit(&state, 86_400).await;
    let url = format!(
        "{}/v1/runs",
        state.inner.cfg.sidecar.url.trim_end_matches('/')
    );
    let attempt_id = request.attempt_id.clone();
    if let Some(work_root) = state.inner.cfg.sidecar.work_root.as_ref() {
        let raw_dir = work_root.join("runs").join(&run_id).join("engine-raw");
        let _ = tokio::fs::remove_dir_all(&raw_dir).await;
        let _ = sqlx::query(
            "UPDATE runs SET thinking_text = '' WHERE run_id = ? AND attempt_id = ?",
        )
        .bind(&run_id)
        .bind(&attempt_id)
        .execute(&state.inner.pool)
        .await;
    }
    let mut last_error: Option<Error> = None;
    for attempt_index in 0..MAX_DISPATCH_ATTEMPTS {
        match fetch_run(&state.inner.pool, &run_id).await {
            Ok(Some(local)) => {
                if local.attempt_id != attempt_id || local.is_terminal() {
                    return;
                }
                if local.cancel_requested {
                    let _ = notify_sidecar_cancel(&state, &run_id).await;
                    finalize_cancelled_run(
                        &state,
                        &run_id,
                        Some(&attempt_id),
                        "cancel_during_dispatch",
                    )
                    .await;
                    return;
                }
            }
            Ok(None) => return,
            Err(error) => eprintln!("读取派发 run {run_id} 状态失败: {error}"),
        }
        let mut builder = state
            .inner
            .http
            .post(&url)
            .timeout(Duration::from_secs(5))
            .json(&request);
        if let Some(token) = state.inner.cfg.sidecar.token.as_deref() {
            if !token.is_empty() {
                builder = builder.bearer_auth(token);
            }
        }
        match builder.send().await {
            Ok(resp) if resp.status().is_success() => {
                let now = iso_now();
                let updated = sqlx::query(
                    "UPDATE runs SET status = 'running', \
                     phase = CASE WHEN phase = 'dispatching' THEN 'running' ELSE phase END, \
                     updated_at = ? \
                     WHERE run_id = ? AND attempt_id = ? AND status = 'dispatching' \
                     AND cancel_requested = 0",
                )
                .bind(&now)
                .bind(&run_id)
                .bind(&attempt_id)
                .execute(&state.inner.pool)
                .await;
                match updated {
                    Ok(done) if done.rows_affected() > 0 => {
                        let tail_state = state.clone();
                        let tail_run = run_id.clone();
                        let tail_attempt = attempt_id.clone();
                        tokio::spawn(async move {
                            thinking_tailer(tail_state, tail_run, tail_attempt).await;
                        });
                        if state.inner.cfg.sidecar.delivery.eq_ignore_ascii_case("sse") {
                            let poller_state = state.clone();
                            let poller_run = run_id.clone();
                            let poller_attempt = attempt_id.clone();
                            tokio::spawn(async move {
                                sse_poll_run(poller_state, poller_run, poller_attempt).await;
                            });
                        }
                    }
                    Ok(_) => {
                        if let Ok(Some(local)) = fetch_run(&state.inner.pool, &run_id).await {
                            if local.attempt_id == attempt_id
                                && (local.cancel_requested || local.status == "cancelled")
                            {
                                let _ = notify_sidecar_cancel(&state, &run_id).await;
                                if !local.is_terminal() {
                                    finalize_cancelled_run(
                                        &state,
                                        &run_id,
                                        Some(&attempt_id),
                                        "cancel_during_dispatch",
                                    )
                                    .await;
                                }
                            }
                        }
                    }
                    Err(error) => eprintln!("标记 run {run_id} running 失败: {error}"),
                }
                return;
            }
            Ok(resp) => {
                let status = resp.status();
                let retry_after = resp
                    .headers()
                    .get("retry-after")
                    .and_then(|value| value.to_str().ok())
                    .map(str::to_string);
                let body = resp.text().await.unwrap_or_default();
                let short: String = body.chars().take(400).collect();
                let retryable = status.is_server_error() || status.as_u16() == 429;
                let error = Error {
                    code: format!("SIDECAR_HTTP_{}", status.as_u16()),
                    message: format!("sidecar 拒绝执行请求（HTTP {status}）: {short}"),
                    details: Some(json!({
                        "httpStatus": status.as_u16(),
                        "attempts": attempt_index + 1,
                    })),
                    retryable: Some(retryable),
                };
                if !retryable {
                    handle_dispatch_failure(&state, &run_id, &attempt_id, error).await;
                    return;
                }
                last_error = Some(error);
                if attempt_index + 1 < MAX_DISPATCH_ATTEMPTS {
                    tokio::time::sleep(dispatch_retry_delay(
                        attempt_index,
                        retry_after.as_deref(),
                    ))
                    .await;
                }
            }
            Err(e) => {
                let error = Error {
                    code: "SIDECAR_UNREACHABLE".into(),
                    message: "无法连接本地 sidecar，请确认它已启动并与 daemon 使用相同地址".into(),
                    details: Some(json!({
                        "reason": e.to_string(),
                        "attempts": attempt_index + 1,
                    })),
                    retryable: Some(true),
                };
                last_error = Some(error);
                if attempt_index + 1 < MAX_DISPATCH_ATTEMPTS {
                    tokio::time::sleep(dispatch_retry_delay(attempt_index, None)).await;
                }
            }
        }
    }
    let mut error = last_error.unwrap_or_else(|| Error {
        code: "SIDECAR_UNREACHABLE".into(),
        message: "无法连接本地 sidecar，请确认它已启动并与 daemon 使用相同地址".into(),
        details: None,
        retryable: Some(true),
    });
    if let Some(details) = error.details.as_mut() {
        if let Some(obj) = details.as_object_mut() {
            obj.insert("attempts".into(), json!(MAX_DISPATCH_ATTEMPTS));
            obj.insert("exhausted".into(), json!(true));
        }
    }
    handle_dispatch_failure(&state, &run_id, &attempt_id, error).await;
}

async fn sse_post_json(state: &AppState, url: &str, body: &Value) -> Result<(), String> {
    for attempt in 0..3u32 {
        let mut builder = state
            .inner
            .http
            .post(url)
            .timeout(Duration::from_secs(10))
            .json(body);
        if let Some(token) = state.inner.cfg.sidecar.token.as_deref() {
            if !token.is_empty() {
                builder = builder.bearer_auth(token);
            }
        }
        match builder.send().await {
            Ok(resp) if resp.status().is_success() => return Ok(()),
            Ok(resp) => {
                let status = resp.status();
                let text = resp.text().await.unwrap_or_default();
                if attempt == 2 {
                    return Err(format!(
                        "HTTP {status}: {}",
                        text.chars().take(300).collect::<String>()
                    ));
                }
            }
            Err(error) => {
                if attempt == 2 {
                    return Err(error.to_string());
                }
            }
        }
        tokio::time::sleep(Duration::from_millis(150)).await;
    }
    Ok(())
}

async fn sse_post_heartbeat_stop(state: &AppState, run_id: &str) {
    let url = format!(
        "{}/v1/runs/{run_id}/heartbeat",
        state.inner.cfg.sidecar.url.trim_end_matches('/')
    );
    let body = serde_json::to_value(HeartbeatRequest {
        command: Some(HeartbeatRequestCommand::Stop),
    })
    .unwrap_or_else(|_| json!({"command": "stop"}));
    let _ = sse_post_json(state, &url, &body).await;
}

fn sse_tool_error_body(event: &Value, callback_id: Option<&str>, error: &AppError) -> Value {
    json!({
        "protocolVersion": PROTOCOL_VERSION,
        "kind": "tool_result",
        "runId": event.get("runId").cloned().unwrap_or(json!("")),
        "attemptId": event.get("attemptId").cloned().unwrap_or(json!("")),
        "stepRunId": event.get("stepRunId").cloned().unwrap_or(Value::Null),
        "traceId": event.get("traceId").cloned().unwrap_or(Value::Null),
        "callbackId": callback_id_for(callback_id),
        "sessionId": event.get("sessionId").cloned().unwrap_or(Value::Null),
        "toolName": event.get("toolName").cloned().unwrap_or(Value::Null),
        "error": {
            "code": error.code,
            "message": error.message,
            "details": error.details.clone(),
            "retryable": false
        }
    })
}

async fn sse_process_event(state: &AppState, run_id: &str, event: &Value) {
    let kind = event.get("kind").and_then(Value::as_str).unwrap_or("");
    let callback_id = event.get("callbackId").and_then(Value::as_str);
    let base = state.inner.cfg.sidecar.url.trim_end_matches('/');
    match kind {
        KIND_TURN => {
            if let Err(error) = handle_turn(state, event, callback_id).await {
                eprintln!("SSE turn 处理失败: {}", error.message);
            }
        }
        KIND_TOOL_CALL => {
            let state = state.clone();
            let run_id = run_id.to_string();
            let event = event.clone();
            let callback_id = callback_id.map(str::to_string);
            tokio::spawn(async move {
                let body = match handle_tool_call_traced(&state, &event, callback_id.as_deref()).await {
                    Ok(value) => value,
                    Err(error) => sse_tool_error_body(&event, callback_id.as_deref(), &error),
                };
                let base = state.inner.cfg.sidecar.url.trim_end_matches('/');
                let url = format!("{base}/v1/runs/{run_id}/tool-result");
                if let Err(error) = sse_post_json(&state, &url, &body).await {
                    eprintln!("SSE tool-result 回执失败: {error}");
                }
            });
        }
        KIND_STEP_COMPLETED => {
            let body = match handle_step_completed(state, event, callback_id).await {
                Ok(value) => value,
                Err(error) => {
                    let error = Error {
                        code: error.code,
                        message: error.message,
                        details: error.details.clone(),
                        retryable: Some(false),
                    };
                    step_action_receipt(callback_id_for(callback_id), StepActionAction::Fail, Some(error))
                        .unwrap_or_else(|_| json!({}))
                }
            };
            let url = format!("{base}/v1/runs/{run_id}/step-action");
            if let Err(error) = sse_post_json(state, &url, &body).await {
                eprintln!("SSE step-action 回执失败: {error}");
            }
        }
        KIND_HEARTBEAT => match handle_heartbeat(state, event).await {
            Ok(receipt) => {
                if receipt.get("command").and_then(Value::as_str) == Some("stop") {
                    sse_post_heartbeat_stop(state, run_id).await;
                }
            }
            Err(error) => eprintln!("SSE heartbeat 处理失败: {}", error.message),
        },
        KIND_SETTLED => {
            if let Err(error) = handle_settled(state, event, callback_id).await {
                eprintln!("SSE settled 处理失败: {}", error.message);
            }
        }
        _ => {}
    }
}

async fn sse_poll_run(state: AppState, run_id: String, expected_attempt_id: String) {
    let base = state.inner.cfg.sidecar.url.trim_end_matches('/').to_string();
    let mut after: u64 = 0;
    let mut errors: u32 = 0;
    loop {
        if state.inner.shutdown.load(Ordering::Relaxed) {
            return;
        }
        let local = match fetch_run(&state.inner.pool, &run_id).await {
            Ok(Some(run)) => run,
            _ => return,
        };
        if local.is_terminal() || local.attempt_id != expected_attempt_id {
            return;
        }
        let url = format!("{base}/v1/runs/{run_id}/events?after={after}&wait=2000");
        let mut builder = state
            .inner
            .http
            .get(&url)
            .timeout(Duration::from_secs(10));
        if let Some(token) = state.inner.cfg.sidecar.token.as_deref() {
            if !token.is_empty() {
                builder = builder.bearer_auth(token);
            }
        }
        match builder.send().await {
            Ok(resp) if resp.status().is_success() => {
                errors = 0;
                let value: Value = match resp.json().await {
                    Ok(value) => value,
                    Err(error) => {
                        eprintln!("SSE 事件响应解析失败: {error}");
                        tokio::time::sleep(Duration::from_millis(200)).await;
                        continue;
                    }
                };
                let items = value
                    .get("items")
                    .and_then(Value::as_array)
                    .cloned()
                    .unwrap_or_default();
                let settled_flag = value
                    .get("settled")
                    .and_then(Value::as_bool)
                    .unwrap_or(false);
                let mut processed_settled = false;
                for item in items {
                    let seq = item.get("seq").and_then(Value::as_u64).unwrap_or(after);
                    if seq <= after {
                        continue;
                    }
                    if let Some(event) = item.get("event") {
                        if event.get("kind").and_then(Value::as_str) == Some(KIND_SETTLED) {
                            processed_settled = true;
                        }
                        sse_process_event(&state, &run_id, event).await;
                    }
                    after = seq;
                }
                if processed_settled || settled_flag {
                    return;
                }
            }
            Ok(resp) if resp.status() == StatusCode::NOT_FOUND => {
                match fetch_run(&state.inner.pool, &run_id).await {
                    Ok(Some(run)) if !run.is_terminal() => {
                        errors += 1;
                        if errors >= 3 {
                            let error = Error {
                                code: "SIDECAR_SSE_NOT_FOUND".into(),
                                message: "sidecar 已丢失该 run 的事件流".into(),
                                details: None,
                                retryable: Some(false),
                            };
                            fail_run(&state, &run_id, error).await;
                            return;
                        }
                        tokio::time::sleep(Duration::from_millis(200)).await;
                    }
                    _ => return,
                }
            }
            Ok(resp) => {
                errors += 1;
                eprintln!(
                    "SSE 事件流返回 HTTP {}",
                    resp.status().as_u16()
                );
                if errors >= 8 {
                    let error = Error {
                        code: "SIDECAR_SSE_HTTP_ERROR".into(),
                        message: format!(
                            "sidecar 事件流连续失败（HTTP {}）",
                            resp.status().as_u16()
                        ),
                        details: None,
                        retryable: Some(false),
                    };
                    fail_run(&state, &run_id, error).await;
                    return;
                }
                tokio::time::sleep(Duration::from_millis(300)).await;
            }
            Err(error) => {
                errors += 1;
                if errors >= 8 {
                    let failure = Error {
                        code: "SIDECAR_SSE_UNREACHABLE".into(),
                        message: "无法连接本地 sidecar 事件流".into(),
                        details: Some(json!({"reason": error.to_string()})),
                        retryable: Some(false),
                    };
                    fail_run(&state, &run_id, failure).await;
                    return;
                }
                tokio::time::sleep(Duration::from_millis(300)).await;
            }
        }
    }
}

async fn finalize_cancelled_run(
    state: &AppState,
    run_id: &str,
    expected_attempt: Option<&str>,
    reason: &str,
) -> bool {
    let now = iso_now();
    let result = match expected_attempt {
        Some(attempt_id) => sqlx::query(
            "UPDATE runs SET status = 'cancelled', phase = 'cancelled', error_json = NULL, \
             lease_until = NULL, budget_started_at = NULL, cancel_reason = ?, updated_at = ? \
             WHERE run_id = ? AND attempt_id = ? \
             AND status IN ('dispatching','running') AND cancel_requested = 1",
        )
        .bind(reason)
        .bind(&now)
        .bind(run_id)
        .bind(attempt_id)
        .execute(&state.inner.pool)
        .await,
        None => sqlx::query(
            "UPDATE runs SET status = 'cancelled', phase = 'cancelled', error_json = NULL, \
             lease_until = NULL, budget_started_at = NULL, cancel_reason = ?, updated_at = ? \
             WHERE run_id = ? AND status IN ('dispatching','running') AND cancel_requested = 1",
        )
        .bind(reason)
        .bind(&now)
        .bind(run_id)
        .execute(&state.inner.pool)
        .await,
    };
    match result {
        Ok(done) if done.rows_affected() > 0 => {
            state.inner.model_proxy.revoke_run(run_id);
            let _ = approvals::expire_for_run(&state.inner.pool, run_id, "run_cancelled").await;
            let _ = approvals::record_audit(
                &state.inner.pool,
                "run",
                "cancelled",
                "platform",
                None,
                Some(run_id),
                None,
                None,
                json!({ "reason": reason }),
            )
            .await;
            if let Ok(Some(run)) = fetch_run(&state.inner.pool, run_id).await {
                let _ = upsert_assistant_message(state, &run, "（已取消）").await;
            }
            true
        }
        Ok(_) => false,
        Err(error) => {
            eprintln!("标记 run {run_id} 取消失败: {error}");
            false
        }
    }
}

async fn handle_dispatch_failure(
    state: &AppState,
    run_id: &str,
    attempt_id: &str,
    error: Error,
) {
    if let Ok(Some(run)) = fetch_run(&state.inner.pool, run_id).await {
        if run.attempt_id != attempt_id || run.is_terminal() {
            return;
        }
        if run.cancel_requested {
            let _ = notify_sidecar_cancel(state, run_id).await;
            finalize_cancelled_run(
                state,
                run_id,
                Some(attempt_id),
                "cancel_during_dispatch",
            )
            .await;
            return;
        }
    }
    fail_run_for_attempt(state, run_id, Some(attempt_id), error).await;
}

async fn fail_run(state: &AppState, run_id: &str, error: Error) {
    fail_run_for_attempt(state, run_id, None, error).await;
}

async fn fail_run_for_attempt(
    state: &AppState,
    run_id: &str,
    expected_attempt: Option<&str>,
    error: Error,
) {
    if let Ok(Some(run)) = fetch_run(&state.inner.pool, run_id).await {
        if run.is_terminal() {
            return;
        }
        if let Some(attempt_id) = expected_attempt {
            if run.attempt_id != attempt_id {
                return;
            }
        }
        if run.cancel_requested {
            finalize_cancelled_run(state, run_id, expected_attempt, "cancel_requested").await;
            return;
        }
    }
    let now = iso_now();
    let error_text = serde_json::to_string(&error).unwrap_or_else(|_| "{}".into());
    let result = match expected_attempt {
        Some(attempt_id) => sqlx::query(
            "UPDATE runs SET status = 'failed', phase = 'failed', error_json = ?, \
             lease_until = NULL, budget_started_at = NULL, updated_at = ? \
             WHERE run_id = ? AND attempt_id = ? AND status IN ('dispatching','running') \
             AND cancel_requested = 0",
        )
        .bind(&error_text)
        .bind(&now)
        .bind(run_id)
        .bind(attempt_id)
        .execute(&state.inner.pool)
        .await,
        None => sqlx::query(
            "UPDATE runs SET status = 'failed', phase = 'failed', error_json = ?, \
             lease_until = NULL, budget_started_at = NULL, updated_at = ? \
             WHERE run_id = ? AND status IN ('dispatching','running') AND cancel_requested = 0",
        )
        .bind(&error_text)
        .bind(&now)
        .bind(run_id)
        .execute(&state.inner.pool)
        .await,
    };
    match result {
        Ok(done) if done.rows_affected() > 0 => {
            state.inner.model_proxy.revoke_run(run_id);
            let _ = approvals::expire_for_run(&state.inner.pool, run_id, "run_failed").await;
            if let Ok(Some(run)) = fetch_run(&state.inner.pool, run_id).await {
                let text = format!("⚠️ 运行失败（{}）：{}", error.code, error.message);
                let _ = upsert_assistant_message(state, &run, &text).await;
            }
        }
        Ok(_) => {
            if let Ok(Some(run)) = fetch_run(&state.inner.pool, run_id).await {
                if run.cancel_requested
                    && expected_attempt
                        .map(|attempt_id| attempt_id == run.attempt_id)
                        .unwrap_or(true)
                {
                    finalize_cancelled_run(state, run_id, expected_attempt, "cancel_requested").await;
                }
            }
        }
        Err(e) => eprintln!("failed to persist run failure: {e}"),
    }
}

pub(super) async fn get_run(
    State(state): State<AppState>,
    Path(run_id): Path<String>,
) -> Result<Json<Value>, AppError> {
    let run = fetch_run(&state.inner.pool, &run_id)
        .await
        .map_err(|e| db_error("fetch run", e))?
        .ok_or_else(|| AppError::not_found("RUN_NOT_FOUND", "运行记录不存在"))?;
    Ok(Json(json!({ "run": run_view(&run) })))
}

pub(crate) async fn notify_sidecar_cancel(state: &AppState, run_id: &str) -> bool {
    let url = format!(
        "{}/v1/runs/{}/cancel",
        state.inner.cfg.sidecar.url.trim_end_matches('/'),
        run_id
    );
    let mut builder = state
        .inner
        .http
        .post(&url)
        .timeout(Duration::from_secs(5));
    if let Some(token) = state.inner.cfg.sidecar.token.as_deref() {
        if !token.is_empty() {
            builder = builder.bearer_auth(token);
        }
    }
    match builder.send().await {
        Ok(resp) => resp.status().is_success(),
        Err(_) => false,
    }
}

pub(crate) async fn cancel_run_internal(
    state: &AppState,
    run_id: &str,
) -> Result<Value, AppError> {
    let run = fetch_run(&state.inner.pool, run_id)
        .await
        .map_err(|e| db_error("fetch run for cancel", e))?
        .ok_or_else(|| AppError::not_found("RUN_NOT_FOUND", "运行记录不存在"))?;
    if run.is_terminal() {
        return Ok(json!({
            "run": run_view(&run),
            "status": "already_terminal"
        }));
    }
    let now = iso_now();
    sqlx::query(
        "UPDATE runs SET cancel_requested = 1, updated_at = ? \
         WHERE run_id = ? AND status IN ('dispatching','running')",
    )
    .bind(&now)
    .bind(run_id)
    .execute(&state.inner.pool)
    .await
    .map_err(|e| db_error("mark cancel", e))?;
    state.inner.model_proxy.revoke_run(run_id);
    let _ = approvals::expire_for_run(&state.inner.pool, run_id, "cancel_requested").await;
    let _ = approvals::record_audit(
        &state.inner.pool,
        "run",
        "cancel_requested",
        "user",
        Some(&run.session_id),
        Some(run_id),
        None,
        None,
        json!({}),
    )
    .await;

    let sidecar_notified = notify_sidecar_cancel(state, run_id).await;
    let updated = fetch_run(&state.inner.pool, run_id)
        .await
        .map_err(|e| db_error("refetch run after cancel", e))?
        .unwrap_or(run);
    Ok(json!({
        "run": run_view(&updated),
        "sidecarNotified": sidecar_notified
    }))
}

pub(super) async fn cancel_run(
    State(state): State<AppState>,
    Path(run_id): Path<String>,
) -> Result<Json<Value>, AppError> {
    Ok(Json(cancel_run_internal(&state, &run_id).await?))
}
