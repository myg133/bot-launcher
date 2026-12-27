//! Run creation and startup planning: workflow step construction, tool/MCP
//! permission resolution, domain/danger checks, and new run persistence.

use super::*;
use crate::net::url_host;

fn default_chat_output_schema() -> SchemaDocument {
    json!({
        "type": "object",
        "minProperties": 1,
        "properties": {
            "text": {
                "type": "string",
                "description": "给用户的最终中文答复"
            },
            "summary": {
                "type": "string",
                "description": "兼容摘要字段；没有 text 时作为答复显示"
            },
            "toolResult": {
                "description": "工具回路测试时可以附带工具结果"
            }
        },
        "additionalProperties": false
    })
}

pub(crate) fn parse_workflow_json(value: Option<&str>) -> Vec<Value> {
    value
        .and_then(|text| serde_json::from_str::<Vec<Value>>(text).ok())
        .unwrap_or_default()
}

pub(crate) fn build_workflow_step(
    def: &Value,
    step_run_id: String,
    available_tools: &[agent_sidecar_contracts::ToolSpec],
    fallback_instruction: &str,
    previous_output: Option<&Value>,
) -> Result<StepSpec, AppError> {
    let Some(obj) = def.as_object() else {
        return Err(AppError::bad_request(
            "INVALID_WORKFLOW",
            "workflow 步骤必须是 JSON 对象",
        ));
    };
    let step_id = obj
        .get("stepId")
        .or_else(|| obj.get("step_id"))
        .and_then(Value::as_str)
        .filter(|s| !s.trim().is_empty())
        .unwrap_or("chat")
        .to_string();
    let stage_id = obj
        .get("stageId")
        .or_else(|| obj.get("stage_id"))
        .and_then(Value::as_str)
        .filter(|s| !s.trim().is_empty())
        .unwrap_or("chat")
        .to_string();
    let raw_instruction = obj
        .get("instruction")
        .and_then(Value::as_str)
        .filter(|s| !s.trim().is_empty())
        .unwrap_or(fallback_instruction);
    let instruction = match previous_output {
        Some(prev) => raw_instruction.replace(
            "{{previousOutput}}",
            &serde_json::to_string(prev).unwrap_or_else(|_| "null".into()),
        ),
        None => raw_instruction.to_string(),
    };
    let input = match previous_output {
        Some(prev) => match obj.get("input") {
            Some(Value::Object(map)) => {
                let mut merged = map.clone();
                merged.insert("previousOutput".into(), prev.clone());
                Some(Value::Object(merged))
            }
            Some(other) => Some(json!({ "value": other, "previousOutput": prev })),
            None => Some(json!({ "previousOutput": prev })),
        },
        None => obj.get("input").cloned(),
    };
    let tools: Vec<agent_sidecar_contracts::ToolSpec> =
        if let Some(names) = obj.get("tools").and_then(Value::as_array) {
            let wanted: Vec<&str> = names.iter().filter_map(Value::as_str).collect();
            available_tools
                .iter()
                .filter(|tool| wanted.contains(&tool.name.as_str()))
                .cloned()
                .collect()
        } else {
            available_tools.to_vec()
        };
    let output_schema: SchemaDocument = obj
        .get("outputSchema")
        .or_else(|| obj.get("output_schema"))
        .cloned()
        .unwrap_or_else(default_chat_output_schema);
    let display = match obj.get("display").and_then(Value::as_str) {
        Some("none") => None,
        _ => Some(StepSpecDisplay::Provisional),
    };
    let retry = match obj.get("retry") {
        Some(value) if !value.is_null() => Some(
            serde_json::from_value::<StepSpecRetry>(value.clone())
                .map_err(|e| AppError::bad_request("INVALID_WORKFLOW", format!("retry 格式错误: {e}")))?,
        ),
        _ => None,
    };
    Ok(StepSpec {
        stage_id,
        step_id,
        step_run_id,
        instruction,
        input,
        input_schema: None,
        tools,
        output_schema,
        display,
        attachments: None,
        local_tools: None,
        retry,
    })
}

fn effective_tool_mode(
    settings: &MutableSettings,
    overrides: &Value,
    tool_name: &str,
    category: &str,
) -> String {
    if let Some(mode) = overrides
        .get(tool_name)
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
    {
        return mode.to_string();
    }
    if let Some(mode) = overrides
        .get(category)
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
    {
        return mode.to_string();
    }
    settings
        .policy
        .category_permissions
        .get(category)
        .cloned()
        .unwrap_or_default()
}

/// Returns `(mode, from_explicit_override)` for an MCP tool.
/// explicit layers: bot/group tool/category overrides and categoryPermissions.
/// fallback: global policy.mcpPermission (missing/empty -> never).
pub(crate) fn effective_mcp_mode(
    settings: &MutableSettings,
    overrides: &Value,
    tool_name: &str,
) -> (String, bool) {
    let tool_override = overrides
        .get(tool_name)
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty());
    if let Some(mode) = tool_override {
        return (mode.to_string(), true);
    }
    let category_override = overrides
        .get("connector")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty());
    if let Some(mode) = category_override {
        return (mode.to_string(), true);
    }
    if let Some(mode) = settings
        .policy
        .category_permissions
        .get("connector")
        .filter(|s| !s.is_empty())
    {
        return (mode.clone(), true);
    }
    let mode = settings.policy.mcp_permission.trim();
    if mode.is_empty() {
        ("never".to_string(), false)
    } else {
        (mode.to_string(), false)
    }
}

fn domain_allowed(host: &str, allowed: &[String]) -> bool {
    if allowed.is_empty() {
        return true;
    }
    let host = host.to_ascii_lowercase();
    allowed.iter().any(|entry| {
        let entry = entry.trim().to_ascii_lowercase();
        if entry.is_empty() {
            return false;
        }
        if let Some(suffix) = entry.strip_prefix("*.") {
            host == suffix || host.ends_with(&format!(".{suffix}"))
        } else if let Some(suffix) = entry.strip_prefix('.') {
            host == suffix || host.ends_with(&format!(".{suffix}"))
        } else {
            host == entry || host.ends_with(&format!(".{entry}"))
        }
    })
}

pub(crate) fn danger_reason_for_tool(
    tool_name: &str,
    args: &Value,
    sandbox: &config::SandboxConfig,
) -> Result<Option<&'static str>, AppError> {
    if tool_name == "settings_update" && config::settings_update_requires_fresh_approval(args) {
        return Ok(Some("sensitive_settings_change"));
    }
    if matches!(
        tool_name,
        "web_fetch" | "browser_open" | "browser_navigate" | "browser_request"
    ) {
        if let Some(url) = args.get("url").and_then(Value::as_str) {
            if let Some(host) = url_host(url) {
                if !domain_allowed(&host, &sandbox.allowed_domains) {
                    return Err(AppError::bad_request(
                        "DOMAIN_NOT_ALLOWED",
                        format!("域名不在 sandbox.allowedDomains 白名单内: {host}"),
                    ));
                }
            }
        }
    }
    if matches!(tool_name, "run_command" | "background_command") {
        if let Some(command) = args.get("command").and_then(Value::as_str) {
            let lower = command.to_ascii_lowercase();
            let danger_patterns = [
                "rm -rf",
                "rm -fr",
                "sudo ",
                "mkfs",
                "dd if=",
                "shutdown",
                "reboot",
                "chmod -r 777",
                "curl | sh",
                "curl|sh",
                "wget | sh",
                "wget|sh",
                "systemctl",
                "pkill",
                "kill -9",
                "> /dev/",
                ":(){",
                ":(){ :|:& };:",
            ];
            if danger_patterns.iter().any(|pattern| lower.contains(pattern)) {
                return Ok(Some("dangerous_command"));
            }
        }
    }
    Ok(None)
}

pub(crate) fn start_run_for_session<'a>(
    state: &'a AppState,
    session_id: &'a str,
    text: &'a str,
) -> Pin<Box<dyn Future<Output = Result<Value, AppError>> + Send + 'a>> {
    start_run_for_session_with_attachments(state, session_id, text, Vec::new())
}

pub(crate) fn start_run_for_session_with_attachments<'a>(
    state: &'a AppState,
    session_id: &'a str,
    text: &'a str,
    message_attachments: Vec<Attachment>,
) -> Pin<Box<dyn Future<Output = Result<Value, AppError>> + Send + 'a>> {
    Box::pin(async move {
    let _post_guard = state.inner.post_lock.lock().await;
    let session = fetch_session(&state.inner.pool, session_id)
        .await?
        .ok_or_else(|| AppError::not_found("SESSION_NOT_FOUND", "会话不存在"))?;
    if let Some(active_id) = sqlx::query_scalar::<_, String>(
        "SELECT run_id FROM runs WHERE session_id = ? \
         AND status IN ('dispatching','running') LIMIT 1",
    )
    .bind(session_id)
    .fetch_optional(&state.inner.pool)
    .await
    .map_err(|e| db_error("check active run", e))?
    {
        return Err(AppError::conflict(
            "SESSION_BUSY",
            format!("当前会话仍在运行（{active_id}），请等待完成或先取消"),
        )
        .with_details(json!({ "runId": active_id })));
    }
    let previous_agent_session: Option<String> = sqlx::query_scalar(
        "SELECT agent_session_id FROM runs WHERE session_id = ? \
         AND agent_session_id IS NOT NULL ORDER BY created_at DESC, rowid DESC LIMIT 1",
    )
    .bind(session_id)
    .fetch_optional(&state.inner.pool)
    .await
    .map_err(|e| db_error("previous agent session", e))?;

    let settings = state.inner.settings.read().await.clone();
    let task_policy = fetch_task_policy(&state.inner.pool, session_id).await?;
    if let Some(workdir) = session
        .workdir
        .as_deref()
        .filter(|path| !path.trim().is_empty())
    {
        let _ = advanced::sync_project_memories_from_file(&state.inner.pool, workdir).await;
    }
    let task_cost_limit = task_policy
        .as_ref()
        .and_then(|policy| policy.max_cost_micros);
    if settings.runtime.max_cost_micros.is_some() || task_cost_limit.is_some() {
        let spent = advanced::session_cost_micros(&state.inner.pool, session_id)
            .await
            .map_err(|e| db_error("check session cost", e))?;
        if let Some(limit) = settings.runtime.max_cost_micros {
            if spent >= limit as i64 {
                return Err(AppError::bad_request(
                    "BUDGET_EXCEEDED",
                    format!("会话累计费用 {spent} 微单位已达到预算上限 {limit}"),
                )
                .with_details(json!({"spentMicros": spent, "limitMicros": limit, "source": "settings"})));
            }
        }
        if let Some(limit) = task_cost_limit {
            if spent >= limit {
                return Err(AppError::bad_request(
                    "BUDGET_EXCEEDED",
                    format!("会话累计费用 {spent} 微单位已达到任务预算上限 {limit}"),
                )
                .with_details(json!({"spentMicros": spent, "limitMicros": limit, "source": "taskPolicy"})));
            }
        }
    }
    let effective_budget_seconds = task_policy
        .as_ref()
        .and_then(|policy| policy.max_budget_seconds)
        .map(|max| max.min(settings.runtime.budget_seconds))
        .unwrap_or(settings.runtime.budget_seconds);
    let idle_timeout_seconds = settings.runtime.idle_timeout_seconds;
    let task_deadline_dt = task_policy
        .as_ref()
        .and_then(|policy| policy.max_budget_seconds)
        .map(|max| Utc::now() + ChronoDuration::seconds(max as i64));
    let task_deadline_at_text = task_deadline_dt.map(iso_seconds);
    let prompt_session = capabilities::PromptSession {
        id: session.id.clone(),
        title: session.title.clone(),
        bot_id: session.bot_id.clone(),
        group_id: session.group_id.clone(),
        kind: session.kind.clone(),
        workdir: session.workdir.clone(),
    };
    let prompt = capabilities::build_prompt(
        &state.inner.pool,
        &prompt_session,
        text,
        &state.inner.cfg.data_dir,
    )
    .await
    .map_err(|e| db_error("build prompt", e))?;
    let overrides = prompt.permission_overrides.clone();
    let workflow_raw: Option<String> =
        sqlx::query_scalar("SELECT workflow_json FROM sessions WHERE id = ?")
            .bind(session_id)
            .fetch_optional(&state.inner.pool)
            .await
            .map_err(|e| db_error("load session workflow", e))?
            .flatten();
    let workflow = parse_workflow_json(workflow_raw.as_deref());
    let defs = tools::build_tools();
    let selected_defs: Vec<&tools::ToolDef> = defs
        .iter()
        .filter(|d| {
            let category = tools::tool_category(&d.name);
            let mode = effective_tool_mode(&settings, &overrides, &d.name, category);
            mode != "never"
                && (mode == "always"
                    || mode == "ask"
                    || settings.policy.allowed_tools.contains(&d.name))
        })
        .collect();
    let mut step_tools: Vec<agent_sidecar_contracts::ToolSpec> =
        selected_defs.iter().map(|d| d.spec.clone()).collect();
    for spec in mcp::discover_tool_specs(&state.inner.pool).await {
        let (mode, _) = effective_mcp_mode(&settings, &overrides, &spec.name);
        if mode != "never" {
            step_tools.push(spec);
        }
    }
    let run_id = new_id("run");
    let attempt_id = new_id("att");
    let step_run_id = new_id("step");
    let message_id = new_id("msg");
    let trace_id = new_id("trace");
    let now = iso_now();

    let instruction = prompt.instruction.clone();
    if !workflow.is_empty() {
        if let Err(error) =
            workspace::init_workflow_plan(&prompt.workdir, session_id, &run_id, &workflow).await
        {
            eprintln!("初始化工作区计划失败: {error}");
        }
    }
    let step = match workflow.first() {
        Some(first) => {
            let mut built = build_workflow_step(
                first,
                step_run_id.clone(),
                &step_tools,
                &instruction,
                None,
            )?;
            let context = workspace::stage_context_for_step(&prompt.workdir, &run_id, 0).await;
            if !context.is_empty() {
                built.instruction = format!("{}\n\n{}", built.instruction.trim_end(), context);
            }
            if !message_attachments.is_empty() {
                built.attachments = Some(message_attachments.clone());
            }
            built
        }
        None => StepSpec {
            stage_id: "chat".into(),
            step_id: "chat".into(),
            step_run_id: step_run_id.clone(),
            instruction: instruction.clone(),
            input: Some(json!({ "message": text, "sessionId": session_id })),
            input_schema: None,
            tools: step_tools,
            output_schema: default_chat_output_schema(),
            display: Some(StepSpecDisplay::Provisional),
            attachments: if message_attachments.is_empty() {
                None
            } else {
                Some(message_attachments.clone())
            },
            local_tools: None,
            retry: None,
        },
    };
    let initial_step_id = step.step_id.clone();
    let needs_initial_approval = !workflow.is_empty()
        && task_policy
            .as_ref()
            .map(|policy| policy.requires_approval(&initial_step_id))
            .unwrap_or(false);
    let initial_step_executions: i64 = if needs_initial_approval { 0 } else { 1 };
    let step_json = serde_json::to_string(&step).map_err(|_| AppError::internal())?;
    let workflow_json = if workflow.is_empty() {
        None
    } else {
        Some(serde_json::to_string(&workflow).map_err(|_| AppError::internal())?)
    };
    let hard_deadline = Utc::now() + ChronoDuration::seconds(HARD_SIDE_CAP_SECONDS as i64);
    let resolved = advanced::resolve_runtime(
        &state.inner.pool,
        &settings,
        prompt.engine.clone(),
        prompt.model_id.clone(),
    )
    .await;
    let model_access = crate::model_proxy::issue_model_access(
        &state,
        &run_id,
        &attempt_id,
        session_id,
        hard_deadline,
        resolved.base_url.as_deref(),
        resolved.model_token_env.as_deref(),
        resolved.model_id.as_deref(),
    )
    .map_err(|error| AppError::internal_with_message("MODEL_PROXY_ISSUE", error))?;
    let engine = resolved.engine;
    let model_id = model_access.model_id.or(resolved.model_id);
    let runtime_max_cost_micros = match (
        settings.runtime.max_cost_micros.map(|value| value as i64),
        task_cost_limit,
    ) {
        (Some(settings_limit), Some(task_limit)) => Some(settings_limit.min(task_limit)),
        (Some(settings_limit), None) => Some(settings_limit),
        (None, Some(task_limit)) => Some(task_limit),
        (None, None) => None,
    };
    let runtime = Runtime {
        engine,
        engine_version: None,
        model_id,
        base_url: model_access.base_url,
        model_token: model_access.token,
        budget_seconds: Some(HARD_SIDE_CAP_SECONDS),
        deadline_at: Some(iso_seconds(hard_deadline)),
        heartbeat_interval_seconds: Some(settings.runtime.heartbeat_interval_seconds),
        max_tokens: None,
        max_cost: runtime_max_cost_micros.map(|v| v as f64 / 1_000_000.0),
        agent_session_id: previous_agent_session,
    };
    let request = RunRequest {
        protocol_version: PROTOCOL_VERSION,
        run_id: run_id.clone(),
        attempt_id: attempt_id.clone(),
        session_id: session_id.to_string(),
        trace_id: Some(trace_id.clone()),
        runtime,
        agent: None,
        step,
    };

    let mut tx = state
        .inner
        .pool
        .begin()
        .await
        .map_err(|e| db_error("begin post message", e))?;
    sqlx::query(
        "INSERT INTO runs(run_id, attempt_id, session_id, trace_id, status, instruction, step_json, \
         workflow_json, step_index, step_attempt, task_deadline_at, step_executions, \
         budget_seconds, budget_active_ms, budget_started_at, idle_timeout_seconds, \
         phase, last_activity_at, last_activity_kind, budget_warned, created_at, updated_at) \
         VALUES(?, ?, ?, ?, 'dispatching', ?, ?, ?, 0, 0, ?, ?, ?, 0, ?, ?, 'dispatching', ?, 'queued', 0, ?, ?)",
    )
    .bind(&run_id)
    .bind(&attempt_id)
    .bind(session_id)
    .bind(&trace_id)
    .bind(&instruction)
    .bind(&step_json)
    .bind(&workflow_json)
    .bind(&task_deadline_at_text)
    .bind(initial_step_executions)
    .bind(effective_budget_seconds)
    .bind(&now)
    .bind(idle_timeout_seconds)
    .bind(&now)
    .bind(&now)
    .bind(&now)
    .execute(&mut *tx)
    .await
    .map_err(|e| {
        let text = e.to_string();
        if text.contains("idx_runs_active_session") || text.contains("UNIQUE constraint failed") {
            AppError::conflict("SESSION_BUSY", "当前会话仍在运行，请等待完成或先取消")
        } else {
            db_error("insert run", e)
        }
    })?;
    sqlx::query(
        "INSERT INTO messages(id, session_id, run_id, role, text, created_at) \
         VALUES(?, ?, ?, 'user', ?, ?)",
    )
    .bind(&message_id)
    .bind(session_id)
    .bind(&run_id)
    .bind(text)
    .bind(&now)
    .execute(&mut *tx)
    .await
    .map_err(|e| db_error("insert user message", e))?;
    sqlx::query("UPDATE sessions SET updated_at = ? WHERE id = ?")
        .bind(&now)
        .bind(session_id)
        .execute(&mut *tx)
        .await
        .map_err(|e| db_error("touch session", e))?;
    tx.commit()
        .await
        .map_err(|e| db_error("commit post message", e))?;
    record_run_event(
        &state.inner.pool,
        session_id,
        &run_id,
        Some(&format!("run:{}:queued", run_id)),
        "status",
        "queued",
        None,
        Some("已提交任务"),
        None,
        None,
        None,
    )
    .await;

    if needs_initial_approval {
        let approval_bot_id = prompt.bot_id.clone().unwrap_or_else(|| "pi".into());
        let approval_prompt = task_policy
            .as_ref()
            .and_then(|policy| policy.approval_prompt.clone())
            .unwrap_or_default();
        let approval = approvals::request_step_approval(
            &state.inner.pool,
            &run_id,
            session_id,
            &approval_bot_id,
            &initial_step_id,
            0,
            &approval_prompt,
        )
        .await
        .map_err(|e| db_error("request step approval", e))?;
        let suspended_at = iso_now();
        sqlx::query(
            "UPDATE runs SET status = 'suspended', phase = 'waiting_approval', \
             budget_started_at = NULL, last_activity_at = ?, last_activity_kind = 'waiting_approval', \
             updated_at = ? WHERE run_id = ? AND status = 'dispatching'",
        )
        .bind(&suspended_at)
        .bind(&suspended_at)
        .bind(&run_id)
        .execute(&state.inner.pool)
        .await
        .map_err(|e| db_error("suspend run for approval", e))?;
        let _ = workspace::set_step_progress(
            &prompt.workdir,
            &run_id,
            0,
            "waiting_approval",
        )
        .await;
        let _ = approvals::record_audit(
            &state.inner.pool,
            "step_approval",
            "requested",
            "platform",
            Some(session_id),
            Some(&run_id),
            Some(&initial_step_id),
            Some(&approval.id),
            json!({
                "stepId": initial_step_id,
                "stepIndex": 0,
                "prompt": approval_prompt,
            }),
        )
        .await;
        record_run_event(
            &state.inner.pool,
            session_id,
            &run_id,
            Some(&format!("approval:{}:requested", run_id)),
            "status",
            "suspended",
            Some(&initial_step_id),
            Some("等待步骤审批"),
            None,
            None,
            None,
        )
        .await;
        return Ok(json!({
            "runId": run_id,
            "attemptId": attempt_id,
            "stepRunId": step_run_id,
            "messageId": message_id,
            "status": "suspended",
            "approvalId": approval.id,
            "botId": prompt.bot_id,
            "workdir": prompt.workdir.to_string_lossy()
        }));
    }

    let state_for_dispatch = state.clone();
    let run_id_for_dispatch = run_id.clone();
    tokio::spawn(async move {
        dispatch_to_sidecar(state_for_dispatch, run_id_for_dispatch, request).await;
    });

    Ok(json!({
        "runId": run_id,
        "attemptId": attempt_id,
        "stepRunId": step_run_id,
        "messageId": message_id,
        "status": "dispatching",
        "botId": prompt.bot_id,
        "workdir": prompt.workdir.to_string_lossy()
    }))
    })
}
