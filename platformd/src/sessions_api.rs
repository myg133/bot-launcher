//! Session API: list/create/get/rename/delete sessions, workflow graph projection,
//! attachment resolution, and message submission.

use super::*;

pub(super) async fn list_sessions(
    State(state): State<AppState>,
) -> Result<Json<Value>, AppError> {
    let rows = sqlx::query(
        "SELECT id, title, bot_id, group_id, kind, created_at, updated_at FROM sessions \
         ORDER BY updated_at DESC, rowid DESC",
    )
    .fetch_all(&state.inner.pool)
    .await
    .map_err(|e| db_error("list sessions", e))?;
    let mut sessions = Vec::with_capacity(rows.len());
    for row in rows {
        let id: String = row.try_get("id").map_err(|e| db_error("session id", e))?;
        let title: String = row.try_get("title").map_err(|e| db_error("session title", e))?;
        let bot_id: Option<String> = row.try_get("bot_id").map_err(|e| db_error("session bot", e))?;
        let group_id: Option<String> = row
            .try_get("group_id")
            .map_err(|e| db_error("session group", e))?;
        let kind: String = row
            .try_get("kind")
            .map_err(|e| db_error("session kind", e))?;
        let created_at: String = row
            .try_get("created_at")
            .map_err(|e| db_error("session created_at", e))?;
        let updated_at: String = row
            .try_get("updated_at")
            .map_err(|e| db_error("session updated_at", e))?;
        let preview: Option<String> = sqlx::query_scalar(
            "SELECT text FROM messages WHERE session_id = ? \
             ORDER BY created_at DESC, rowid DESC LIMIT 1",
        )
        .bind(&id)
        .fetch_optional(&state.inner.pool)
        .await
        .map_err(|e| db_error("session preview", e))?;
        let active: bool = sqlx::query_scalar(
            "SELECT EXISTS(SELECT 1 FROM runs WHERE session_id = ? \
             AND status IN ('dispatching','running'))",
        )
        .bind(&id)
        .fetch_one(&state.inner.pool)
        .await
        .map_err(|e| db_error("session active", e))?;
        sessions.push(SessionSummary {
            id,
            title,
            preview,
            active,
            bot_id,
            group_id,
            kind,
            created_at,
            updated_at,
        });
    }
    Ok(Json(json!({ "sessions": sessions })))
}

pub(super) async fn ensure_scope_exists(
    state: &AppState,
    bot_id: Option<&str>,
    group_id: Option<&str>,
) -> Result<(), AppError> {
    if let Some(group_id) = group_id.filter(|s| !s.is_empty()) {
        if capabilities::get_group(&state.inner.pool, group_id)
            .await
            .map_err(|e| db_error("check group", e))?
            .is_none()
        {
            return Err(AppError::not_found("GROUP_NOT_FOUND", "群聊不存在"));
        }
    }
    if let Some(bot_id) = bot_id.filter(|s| !s.is_empty()) {
        if capabilities::get_bot(&state.inner.pool, bot_id)
            .await
            .map_err(|e| db_error("check bot", e))?
            .is_none()
        {
            return Err(AppError::not_found("BOT_NOT_FOUND", "Bot 不存在"));
        }
    }
    Ok(())
}

pub(super) async fn resolve_session_workdir(
    state: &AppState,
    raw: Option<String>,
    session_id: &str,
) -> Result<PathBuf, AppError> {
    let path = match raw.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
        Some(raw) => {
            let candidate = PathBuf::from(raw);
            if candidate.is_absolute() {
                candidate
            } else {
                state.inner.cfg.data_dir.join(candidate)
            }
        }
        None => state
            .inner
            .cfg
            .data_dir
            .join("workspaces")
            .join(session_id),
    };
    tokio::fs::create_dir_all(&path)
        .await
        .map_err(|e| {
            AppError::bad_request("INVALID_WORKDIR", format!("无法创建会话工作目录: {e}"))
        })?;
    Ok(path)
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct CreateSessionBody {
    #[serde(default)]
    title: Option<String>,
    #[serde(default)]
    bot_id: Option<String>,
    #[serde(default)]
    group_id: Option<String>,
    #[serde(default)]
    kind: Option<String>,
    #[serde(default)]
    workdir: Option<String>,
    #[serde(default)]
    workflow: Option<Vec<Value>>,
    #[serde(default)]
    task_policy: Option<TaskPolicy>,
}

pub(super) async fn create_session(
    State(state): State<AppState>,
    Json(body): Json<CreateSessionBody>,
) -> Result<Response, AppError> {
    let title = body
        .title
        .map(|t| t.trim().to_string())
        .filter(|t| !t.is_empty())
        .unwrap_or_else(|| "新对话".to_string());
    if title.chars().count() > 120 {
        return Err(AppError::bad_request(
            "INVALID_TITLE",
            "会话标题不能超过 120 个字符",
        ));
    }
    let mut bot_id = body.bot_id.filter(|s| !s.trim().is_empty());
    let group_id = body.group_id.filter(|s| !s.trim().is_empty());
    let mut kind = body
        .kind
        .unwrap_or_else(|| if group_id.is_some() { "group".into() } else { "chat".into() });
    if kind == "group" && group_id.is_none() {
        return Err(AppError::bad_request("INVALID_KIND", "群聊会话需要 groupId"));
    }
    if group_id.is_none() && bot_id.is_none() {
        bot_id = Some("pi".into());
    }
    if group_id.is_some() {
        kind = "group".into();
    }
    ensure_scope_exists(&state, bot_id.as_deref(), group_id.as_deref()).await?;
    let id = new_id("sess");
    let workdir = resolve_session_workdir(&state, body.workdir, &id).await?;
    let workdir_text = workdir.to_string_lossy().to_string();
    let workflow_json = match body.workflow {
        Some(steps) if !steps.is_empty() => Some(
            serde_json::to_string(&steps)
                .map_err(|_| AppError::bad_request("INVALID_WORKFLOW", "workflow 无法序列化"))?,
        ),
        _ => None,
    };
    let task_policy_json = match body.task_policy {
        Some(policy) => {
            let policy = policy.normalized();
            policy.validate()?;
            Some(
                serde_json::to_string(&policy)
                    .map_err(|_| AppError::bad_request("INVALID_TASK_POLICY", "taskPolicy 无法序列化"))?,
            )
        }
        None => None,
    };
    let now = iso_now();
    sqlx::query(
        "INSERT INTO sessions(id, title, bot_id, group_id, kind, workdir, workflow_json, \
         task_policy_json, created_at, updated_at) VALUES(?, ?, ?, ?, ?, ?, ?, ?, ?, ?)",
    )
    .bind(&id)
    .bind(&title)
    .bind(&bot_id)
    .bind(&group_id)
    .bind(&kind)
    .bind(&workdir_text)
    .bind(&workflow_json)
    .bind(&task_policy_json)
    .bind(&now)
    .bind(&now)
    .execute(&state.inner.pool)
    .await
    .map_err(|e| db_error("create session", e))?;
    Ok((
        StatusCode::CREATED,
        Json(json!({
            "session": SessionView {
                id,
                title,
                bot_id,
                group_id,
                kind,
                workdir: Some(workdir_text),
                created_at: now.clone(),
                updated_at: now,
            }
        })),
    )
        .into_response())
}

pub(crate) async fn fetch_session(pool: &SqlitePool, id: &str) -> Result<Option<SessionView>, AppError> {
    let row = sqlx::query(
        "SELECT id, title, bot_id, group_id, kind, workdir, created_at, updated_at \
         FROM sessions WHERE id = ?",
    )
    .bind(id)
    .fetch_optional(pool)
    .await
    .map_err(|e| db_error("fetch session", e))?;
    let Some(row) = row else {
        return Ok(None);
    };
    Ok(Some(SessionView {
        id: row.try_get("id").map_err(|e| db_error("session id", e))?,
        title: row.try_get("title").map_err(|e| db_error("session title", e))?,
        bot_id: row.try_get("bot_id").map_err(|e| db_error("session bot", e))?,
        group_id: row.try_get("group_id").map_err(|e| db_error("session group", e))?,
        kind: row.try_get("kind").map_err(|e| db_error("session kind", e))?,
        workdir: row.try_get("workdir").map_err(|e| db_error("session workdir", e))?,
        created_at: row
            .try_get("created_at")
            .map_err(|e| db_error("session created_at", e))?,
        updated_at: row
            .try_get("updated_at")
            .map_err(|e| db_error("session updated_at", e))?,
    }))
}

pub(super) async fn get_session(
    State(state): State<AppState>,
    Path(id): Path<String>,
) -> Result<Json<Value>, AppError> {
    let session = fetch_session(&state.inner.pool, &id)
        .await?
        .ok_or_else(|| AppError::not_found("SESSION_NOT_FOUND", "会话不存在"))?;
    let rows = sqlx::query(
        "SELECT m.id, m.role, m.text, m.run_id, m.created_at, \
         CASE WHEN m.role = 'assistant' THEN COALESCE(r.thinking_text, '') ELSE '' END AS thinking_text \
         FROM messages m LEFT JOIN runs r ON r.run_id = m.run_id \
         WHERE m.session_id = ? ORDER BY m.created_at ASC, m.rowid ASC",
    )
    .bind(&id)
    .fetch_all(&state.inner.pool)
    .await
    .map_err(|e| db_error("list messages", e))?;
    let event_rows = sqlx::query(
        "SELECT run_id, kind, status, tool_name, text, args_json, result_json, error_json, \
         created_at FROM run_events WHERE session_id = ? AND kind = 'tool' ORDER BY id ASC",
    )
    .bind(&id)
    .fetch_all(&state.inner.pool)
    .await
    .map_err(|e| db_error("list message tool events", e))?;
    let event_json = |row: &sqlx::sqlite::SqliteRow| -> Value {
        let parse = |column: &str| -> Option<Value> {
            row.try_get::<Option<String>, _>(column)
                .ok()
                .flatten()
                .and_then(|raw| serde_json::from_str::<Value>(&raw).ok())
        };
        json!({
            "kind": row.try_get::<String, _>("kind").unwrap_or_default(),
            "status": row.try_get::<String, _>("status").unwrap_or_default(),
            "toolName": row.try_get::<Option<String>, _>("tool_name").ok().flatten(),
            "text": row.try_get::<Option<String>, _>("text").ok().flatten(),
            "args": parse("args_json"),
            "result": parse("result_json"),
            "error": parse("error_json"),
            "createdAt": row.try_get::<String, _>("created_at").unwrap_or_default(),
        })
    };
    let mut tool_events_by_run: HashMap<String, Vec<Value>> = HashMap::new();
    for row in &event_rows {
        let run_id: String = row.try_get("run_id").unwrap_or_default();
        if run_id.is_empty() {
            continue;
        }
        tool_events_by_run
            .entry(run_id)
            .or_default()
            .push(event_json(row));
    }
    let mut messages = Vec::with_capacity(rows.len());
    for row in rows {
        let role: String = row.try_get("role").map_err(|e| db_error("message role", e))?;
        let run_id: Option<String> = row.try_get("run_id").map_err(|e| db_error("message run_id", e))?;
        let events = if role == "assistant" {
            run_id
                .as_ref()
                .and_then(|run_id| tool_events_by_run.get(run_id))
                .cloned()
                .unwrap_or_default()
        } else {
            Vec::new()
        };
        messages.push(MessageView {
            id: row.try_get("id").map_err(|e| db_error("message id", e))?,
            role,
            text: row.try_get("text").map_err(|e| db_error("message text", e))?,
            thinking_text: row.try_get("thinking_text").unwrap_or_default(),
            run_id,
            events,
            created_at: row
                .try_get("created_at")
                .map_err(|e| db_error("message created_at", e))?,
        });
    }
    let latest_run_row = sqlx::query(
        "SELECT * FROM runs WHERE session_id = ? ORDER BY created_at DESC, rowid DESC LIMIT 1",
    )
    .bind(&id)
    .fetch_optional(&state.inner.pool)
    .await
    .map_err(|e| db_error("latest run", e))?;
    let latest_run_view = latest_run_row
        .as_ref()
        .map(run_from_row)
        .transpose()
        .map_err(|e| db_error("parse latest run", e))?
        .map(|r| run_view(&r));
    let latest_run = match latest_run_view {
        Some(view) => {
            let mut rows = sqlx::query(
                "SELECT kind, status, tool_name, text, args_json, result_json, error_json, \
                 created_at FROM run_events WHERE run_id = ? ORDER BY id DESC LIMIT 100",
            )
            .bind(&view.run_id)
            .fetch_all(&state.inner.pool)
            .await
            .map_err(|e| db_error("list run events", e))?;
            rows.reverse();
            let events: Vec<Value> = rows.iter().map(&event_json).collect();
            let mut value = serde_json::to_value(&view).map_err(|_| AppError::internal())?;
            if let Some(object) = value.as_object_mut() {
                object.insert("events".into(), Value::Array(events));
                let control = crate::cua::control_state(&state.inner.pool, &view.run_id)
                    .await
                    .unwrap_or_default();
                object.insert("computerStopped".into(), json!(control.stopped));
                object.insert("computerPaused".into(), json!(control.paused));
                object.insert(
                    "computerForegroundMode".into(),
                    match control.foreground_mode {
                        Some(mode) => json!(mode),
                        None => Value::Null,
                    },
                );
                object.insert(
                    "computerActivityState".into(),
                    match control.activity_state {
                        Some(state) => json!(state),
                        None => Value::Null,
                    },
                );
                object.insert(
                    "computerActivityAt".into(),
                    match control.activity_at {
                        Some(at) => json!(at),
                        None => Value::Null,
                    },
                );
                object.insert(
                    "computerConfirmation".into(),
                    control.pending_confirmation.unwrap_or(Value::Null),
                );
                let user_question = crate::handoff::pending_question(&state.inner.pool, &view.run_id)
                    .await
                    .unwrap_or(None)
                    .unwrap_or(Value::Null);
                object.insert("userQuestion".into(), user_question);
            }
            Some(value)
        }
        None => None,
    };
    let computer_steps = crate::cua::session_steps(&state.inner.pool, &id, 30)
        .await
        .unwrap_or_default();
    let tasks = advanced::session_task_values(&state.inner.pool, &id)
        .await
        .map_err(|e| db_error("list session tasks", e))?;
    let plans = advanced::session_plan_values(&state.inner.pool, &id)
        .await
        .map_err(|e| db_error("list session plans", e))?;
    let session_meta = sqlx::query(
        "SELECT workflow_json, task_policy_json FROM sessions WHERE id = ?",
    )
    .bind(&id)
    .fetch_one(&state.inner.pool)
    .await
    .map_err(|e| db_error("load session workflow", e))?;
    let workflow_raw: Option<String> = session_meta.try_get("workflow_json").ok().flatten();
    let workflow = parse_workflow_json(workflow_raw.as_deref());
    let task_policy_raw: Option<String> = session_meta
        .try_get("task_policy_json")
        .ok()
        .flatten();
    let task_policy = task_policy_raw
        .as_deref()
        .and_then(|raw| serde_json::from_str::<TaskPolicy>(raw).ok());
    let workflow_graph =
        build_workflow_graph(&workflow, task_policy.as_ref(), latest_run_row.as_ref());
    let work_locations = advanced::session_work_locations(&state.inner.pool, &id).await?;
    Ok(Json(json!({
        "session": session,
        "messages": messages,
        "latestRun": latest_run,
        "computerSteps": computer_steps,
        "tasks": tasks,
        "plans": plans,
        "workflowGraph": workflow_graph,
        "workLocations": work_locations,
    })))
}

fn build_workflow_graph(
    workflow: &[Value],
    task_policy: Option<&TaskPolicy>,
    latest_run: Option<&sqlx::sqlite::SqliteRow>,
) -> Option<Value> {
    if workflow.is_empty() {
        return None;
    }
    let mut run_status: Option<String> = None;
    let mut run_id: Option<String> = None;
    let mut run_workflow_len = 0usize;
    let mut outputs_count = 0usize;
    let mut step_index = 0usize;
    let mut step_attempt = 0i64;
    let mut has_pending_step = false;
    if let Some(row) = latest_run {
        let workflow_raw: Option<String> = row.try_get("workflow_json").ok().flatten();
        let run_workflow = parse_workflow_json(workflow_raw.as_deref());
        if !run_workflow.is_empty() {
            run_status = row.try_get::<String, _>("status").ok();
            run_id = row.try_get::<Option<String>, _>("run_id").ok().flatten();
            run_workflow_len = run_workflow.len();
            outputs_count = row
                .try_get::<Option<String>, _>("step_outputs_json")
                .ok()
                .flatten()
                .and_then(|raw| serde_json::from_str::<Vec<Value>>(&raw).ok())
                .map(|items| items.len())
                .unwrap_or(0);
            step_index = row
                .try_get::<i64, _>("step_index")
                .unwrap_or(0)
                .max(0) as usize;
            step_attempt = row.try_get::<i64, _>("step_attempt").unwrap_or(0);
            has_pending_step = row
                .try_get::<Option<String>, _>("pending_step_json")
                .ok()
                .flatten()
                .map(|raw| !raw.trim().is_empty())
                .unwrap_or(false);
        }
    }
    let completed_limit = outputs_count.min(run_workflow_len);
    let has_run_state = run_status.is_some();
    let mut nodes: Vec<Value> = Vec::with_capacity(workflow.len());
    let mut edges: Vec<Value> = Vec::new();
    let mut layers: Vec<Value> = Vec::with_capacity(workflow.len());
    for (index, def) in workflow.iter().enumerate() {
        let step_id = def
            .get("stepId")
            .or_else(|| def.get("step_id"))
            .and_then(Value::as_str)
            .filter(|value| !value.trim().is_empty())
            .map(str::to_string)
            .unwrap_or_else(|| format!("step{}", index + 1));
        let stage_id = def
            .get("stageId")
            .or_else(|| def.get("stage_id"))
            .and_then(Value::as_str)
            .filter(|value| !value.trim().is_empty())
            .map(str::to_string)
            .unwrap_or_else(|| "chat".to_string());
        let mut status = "pending";
        if let Some(run_state) = run_status.as_deref() {
            if index < completed_limit {
                status = "completed";
            } else if run_state == "completed" {
                if index < run_workflow_len {
                    status = "completed";
                }
            } else if run_state == "suspended" {
                let approval_index = if has_pending_step {
                    step_index + 1
                } else {
                    step_index
                };
                if index == approval_index {
                    status = "waiting_approval";
                } else if index < approval_index {
                    status = "completed";
                }
            } else if run_state == "failed" || run_state == "cancelled" {
                if index == step_index {
                    status = if run_state == "cancelled" {
                        "cancelled"
                    } else {
                        "failed"
                    };
                } else if index < step_index {
                    status = "completed";
                }
            } else if run_state == "running"
                || run_state == "dispatching"
                || run_state == "waking"
            {
                if index == step_index {
                    status = if run_state == "dispatching" {
                        "dispatching"
                    } else {
                        "running"
                    };
                } else if index < step_index {
                    status = "completed";
                }
            }
        }
        let approval_required = task_policy
            .map(|policy| policy.requires_approval(&step_id))
            .unwrap_or(false);
        let instruction_preview: String = def
            .get("instruction")
            .and_then(Value::as_str)
            .unwrap_or("")
            .chars()
            .take(120)
            .collect();
        let node_id = format!("wf-step-{index}");
        let attempt_value = if has_run_state && index == step_index {
            Some(step_attempt + 1)
        } else {
            None
        };
        nodes.push(json!({
            "id": node_id,
            "stepId": step_id,
            "stageId": stage_id,
            "title": step_id,
            "status": status,
            "layer": index,
            "approvalRequired": approval_required,
            "instructionPreview": instruction_preview,
            "attempt": attempt_value,
        }));
        layers.push(json!([format!("wf-step-{index}")]));
        if index > 0 {
            edges.push(json!({
                "from": format!("wf-step-{}", index - 1),
                "to": format!("wf-step-{index}"),
            }));
        }
    }
    Some(json!({
        "nodes": nodes,
        "edges": edges,
        "layers": layers,
        "hasCycle": false,
        "hasMissingDependencies": false,
        "runId": run_id,
        "stepIndex": if has_run_state { Some(step_index) } else { None },
    }))
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct RenameSessionBody {
    #[serde(default)]
    title: Option<String>,
    #[serde(default)]
    bot_id: Option<String>,
    #[serde(default)]
    group_id: Option<String>,
    #[serde(default)]
    kind: Option<String>,
    #[serde(default)]
    workdir: Option<String>,
}

pub(super) async fn rename_session(
    State(state): State<AppState>,
    Path(id): Path<String>,
    Json(body): Json<RenameSessionBody>,
) -> Result<Json<Value>, AppError> {
    let Some(mut session) = fetch_session(&state.inner.pool, &id).await? else {
        return Err(AppError::not_found("SESSION_NOT_FOUND", "会话不存在"));
    };
    if let Some(raw_title) = &body.title {
        let title = raw_title.trim().to_string();
        if title.is_empty() || title.chars().count() > 120 {
            return Err(AppError::bad_request(
                "INVALID_TITLE",
                "会话标题应为 1–120 个字符",
            ));
        }
        session.title = title;
    }
    if body.title.is_none()
        && body.bot_id.is_none()
        && body.group_id.is_none()
        && body.kind.is_none()
        && body.workdir.is_none()
    {
        return Err(AppError::bad_request("EMPTY_UPDATE", "没有需要更新的字段"));
    }
    if let Some(bot_id) = &body.bot_id {
        session.bot_id = if bot_id.trim().is_empty() {
            None
        } else {
            Some(bot_id.trim().to_string())
        };
    }
    if let Some(group_id) = &body.group_id {
        session.group_id = if group_id.trim().is_empty() {
            None
        } else {
            Some(group_id.trim().to_string())
        };
    }
    if let Some(kind) = &body.kind {
        session.kind = kind.clone();
    }
    if session.group_id.is_some() {
        session.kind = "group".into();
    } else if session.bot_id.is_none() {
        session.bot_id = Some("pi".into());
        if session.kind == "group" {
            session.kind = "chat".into();
        }
    }
    if let Some(workdir) = &body.workdir {
        let path = resolve_session_workdir(&state, Some(workdir.clone()), &id).await?;
        session.workdir = Some(path.to_string_lossy().to_string());
    }
    ensure_scope_exists(
        &state,
        session.bot_id.as_deref(),
        session.group_id.as_deref(),
    )
    .await?;
    let now = iso_now();
    sqlx::query(
        "UPDATE sessions SET title = ?, bot_id = ?, group_id = ?, kind = ?, workdir = ?, \
         updated_at = ? WHERE id = ?",
    )
    .bind(&session.title)
    .bind(&session.bot_id)
    .bind(&session.group_id)
    .bind(&session.kind)
    .bind(&session.workdir)
    .bind(&now)
    .bind(&id)
    .execute(&state.inner.pool)
    .await
    .map_err(|e| db_error("update session", e))?;
    session.updated_at = now;
    Ok(Json(json!({ "session": session })))
}

pub(super) async fn delete_session(
    State(state): State<AppState>,
    Path(id): Path<String>,
) -> Result<Json<Value>, AppError> {
    let Some(session) = fetch_session(&state.inner.pool, &id).await? else {
        return Err(AppError::not_found("SESSION_NOT_FOUND", "会话不存在"));
    };
    let active: bool = sqlx::query_scalar(
        "SELECT EXISTS(SELECT 1 FROM runs WHERE session_id = ?1 \
         AND status IN ('dispatching','running'))",
    )
    .bind(&id)
    .fetch_one(&state.inner.pool)
    .await
    .map_err(|e| db_error("check active session runs", e))?;
    if active {
        return Err(AppError::conflict(
            "SESSION_BUSY",
            "当前会话仍有运行中的请求，请先取消或等待完成",
        ));
    }
    let running_tasks: Vec<String> = sqlx::query_scalar(
        "SELECT id FROM background_tasks WHERE session_id = ?1 \
         AND status IN ('starting','running')",
    )
    .bind(&id)
    .fetch_all(&state.inner.pool)
    .await
    .map_err(|e| db_error("list session background tasks", e))?;
    for task_id in running_tasks {
        let _ = state.inner.background.kill(&task_id).await;
    }

    let mut tx = state
        .inner
        .pool
        .begin()
        .await
        .map_err(|e| db_error("begin delete session", e))?;
    let statements = [
        "DELETE FROM group_tasks WHERE session_id = ?1 OR plan_id IN (SELECT id FROM group_plans WHERE session_id = ?1)",
        "DELETE FROM group_plans WHERE session_id = ?1",
        "DELETE FROM tasks WHERE session_id = ?1 OR parent_session_id = ?1",
        "DELETE FROM bot_messages WHERE session_id = ?1 OR parent_session_id = ?1",
        "DELETE FROM todos WHERE session_id = ?1",
        "DELETE FROM memory_proposals WHERE session_id = ?1",
        "DELETE FROM media_jobs WHERE session_id = ?1",
        "DELETE FROM acp_sessions WHERE session_id = ?1",
        "DELETE FROM routine_runs WHERE session_id = ?1",
        "UPDATE channels SET session_id = NULL WHERE session_id = ?1",
        "UPDATE routines SET session_id = NULL WHERE session_id = ?1",
        "UPDATE auto_checks SET session_id = NULL WHERE session_id = ?1",
        "DELETE FROM work_locations WHERE session_id = ?1",
        "DELETE FROM folder_locks WHERE session_id = ?1",
        "DELETE FROM background_tasks WHERE session_id = ?1",
        "DELETE FROM approvals WHERE session_id = ?1",
        "DELETE FROM usage_records WHERE session_id = ?1",
        "DELETE FROM attachments WHERE session_id = ?1",
        "DELETE FROM run_events WHERE session_id = ?1",
        "DELETE FROM runs WHERE session_id = ?1",
        "DELETE FROM messages WHERE session_id = ?1",
        "DELETE FROM tool_grants WHERE scope = 'session' AND scope_id = ?1",
        "DELETE FROM sessions WHERE id = ?1",
    ];
    for statement in statements {
        sqlx::query(statement)
            .bind(&id)
            .execute(&mut *tx)
            .await
            .map_err(|e| db_error("delete session data", e))?;
    }
    tx.commit()
        .await
        .map_err(|e| db_error("commit delete session", e))?;

    let default_workdir = state.inner.cfg.data_dir.join("workspaces").join(&id);
    if session
        .workdir
        .as_ref()
        .map(PathBuf::from)
        .as_deref()
        == Some(default_workdir.as_path())
    {
        let _ = tokio::fs::remove_dir_all(&default_workdir).await;
    }
    Ok(Json(json!({ "ok": true, "deleted": id })))
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct SendMessageBody {
    text: String,
    #[serde(default, alias = "attachment_ids")]
    attachment_ids: Vec<String>,
}

async fn resolve_message_attachments(
    pool: &SqlitePool,
    session_id: &str,
    ids: &[String],
) -> Result<Vec<Attachment>, AppError> {
    if ids.len() > 16 {
        return Err(AppError::bad_request(
            "INVALID_ATTACHMENT",
            "单条消息最多附带 16 个附件",
        ));
    }
    let mut attachments = Vec::with_capacity(ids.len());
    for raw_id in ids {
        let id = raw_id.trim();
        if id.is_empty() {
            return Err(AppError::bad_request(
                "INVALID_ATTACHMENT",
                "attachmentIds 不能包含空值",
            ));
        }
        let row = sqlx::query(
            "SELECT name, mime, path FROM attachments WHERE id = ? AND session_id = ?",
        )
        .bind(id)
        .bind(session_id)
        .fetch_optional(pool)
        .await
        .map_err(|e| db_error("load message attachment", e))?
        .ok_or_else(|| {
            AppError::not_found(
                "ATTACHMENT_NOT_FOUND",
                format!("会话附件不存在或不属于当前会话: {id}"),
            )
        })?;
        let name: String = row.try_get("name").unwrap_or_else(|_| "attachment.bin".into());
        let mime: String = row
            .try_get("mime")
            .unwrap_or_else(|_| "application/octet-stream".into());
        let path: String = row.try_get("path").unwrap_or_default();
        let metadata = tokio::fs::metadata(&path)
            .await
            .map_err(|_| AppError::not_found("ATTACHMENT_NOT_FOUND", "附件文件已不存在"))?;
        if !metadata.is_file() {
            return Err(AppError::bad_request(
                "INVALID_ATTACHMENT",
                "附件路径不是文件",
            ));
        }
        if metadata.len() > 32 * 1024 * 1024 {
            return Err(AppError::bad_request(
                "ATTACHMENT_TOO_LARGE",
                "单个附件不能超过 32MB",
            ));
        }
        attachments.push(Attachment {
            name,
            mime_type: if mime.trim().is_empty() {
                "application/octet-stream".into()
            } else {
                mime
            },
            data_base64: None,
            path: Some(path),
        });
    }
    Ok(attachments)
}

pub(super) async fn post_message(
    State(state): State<AppState>,
    Path(session_id): Path<String>,
    Json(body): Json<SendMessageBody>,
) -> Result<Response, AppError> {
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
    let attachments =
        resolve_message_attachments(&state.inner.pool, &session_id, &body.attachment_ids).await?;
    let started =
        start_run_for_session_with_attachments(&state, &session_id, &text, attachments).await?;
    Ok((StatusCode::ACCEPTED, Json(started)).into_response())
}
