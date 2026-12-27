//! ACP client/server and external agent handlers.

use super::*;

// ─────────────────────────── ACP client / server ───────────────────────────

pub(super) async fn acp_write(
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

pub(super) async fn acp_request(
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
                            "error": {"code": -32601, "message": "method not supported by bot-launcher client"}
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

pub(super) fn agent_from_row(row: &sqlx::sqlite::SqliteRow) -> Value {
    json!({
        "id": row.try_get::<String, _>("id").unwrap_or_default(),
        "name": row.try_get::<String, _>("name").unwrap_or_default(),
        "command": row.try_get::<String, _>("command").unwrap_or_default(),
        "args": row.try_get::<String, _>("args_json").ok().and_then(|t| serde_json::from_str::<Value>(&t).ok()),
        "enabled": row.try_get::<i64, _>("enabled").unwrap_or(0) != 0,
        "createdAt": row.try_get::<String, _>("created_at").unwrap_or_default(),
    })
}

pub(super) async fn list_external_agents_handler(State(state): State<AppState>) -> Result<Json<Value>, AppError> {
    let rows = sqlx::query("SELECT * FROM external_agents ORDER BY name ASC")
        .fetch_all(&state.inner.pool)
        .await
        .map_err(|e| db_error("list external agents", e))?;
    Ok(Json(json!({"agents": rows.iter().map(agent_from_row).collect::<Vec<_>>()})))
}

pub(super) async fn create_external_agent_handler(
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

pub(super) async fn delete_external_agent_handler(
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

pub(super) async fn acp_external_prompt_handler(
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

pub(super) async fn acp_server_handler(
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
