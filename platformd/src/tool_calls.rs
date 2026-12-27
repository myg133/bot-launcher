//! Tool-call callback handling: MCP + local tool execution, approval gates,
//! audit trail, and run event tracing.

use super::*;
use crate::callback::{callback_id_for, load_and_verify_run};
use crate::run_events::{preview_json, record_run_event};

pub(super) async fn handle_tool_call_traced(
    state: &AppState,
    event: &Value,
    callback_id: Option<&str>,
) -> Result<Value, AppError> {
    let run_id = event
        .get("runId")
        .and_then(Value::as_str)
        .map(str::to_string);
    let session_hint = event
        .get("sessionId")
        .and_then(Value::as_str)
        .map(str::to_string);
    let tool_name = event
        .get("toolName")
        .and_then(Value::as_str)
        .map(str::to_string);
    let args = event.get("args").cloned();
    let cb_id = callback_id_for(callback_id);
    let outcome = handle_tool_call(state, event, callback_id).await;
    if let Some(run_id) = run_id {
        let session_id = match session_hint {
            Some(session_id) if !session_id.is_empty() => Some(session_id),
            _ => sqlx::query_scalar("SELECT session_id FROM runs WHERE run_id = ?")
                .bind(&run_id)
                .fetch_optional(&state.inner.pool)
                .await
                .ok()
                .flatten(),
        };
        if let Some(session_id) = session_id {
            let tool = tool_name.as_deref().unwrap_or("unknown");
            let key = format!("tool:{}:{}", run_id, cb_id);
            match &outcome {
                Ok(value) => {
                    let result = value.get("result").filter(|value| !value.is_null());
                    let error = value.get("error").filter(|value| !value.is_null());
                    let status = if error.is_none() && result.is_some() {
                        "completed"
                    } else if let Some(code) = error
                        .and_then(|value| value.get("code"))
                        .and_then(Value::as_str)
                    {
                        match code {
                            "APPROVAL_REQUIRED" => "approval_required",
                            "TOOL_DENIED" | "TOOL_NOT_ALLOWED" => "denied",
                            _ => "failed",
                        }
                    } else {
                        "failed"
                    };
                    record_run_event(
                        &state.inner.pool,
                        &session_id,
                        &run_id,
                        Some(&key),
                        "tool",
                        status,
                        Some(tool),
                        None,
                        args.as_ref(),
                        result,
                        error,
                    )
                    .await;
                }
                Err(error) => {
                    let error_value = json!({
                        "code": error.code,
                        "message": error.message,
                        "details": error.details,
                    });
                    record_run_event(
                        &state.inner.pool,
                        &session_id,
                        &run_id,
                        Some(&key),
                        "tool",
                        "failed",
                        Some(tool),
                        None,
                        args.as_ref(),
                        None,
                        Some(&error_value),
                    )
                    .await;
                }
            }
        }
    }
    outcome
}

async fn check_tool_approval(
    state: &AppState,
    run: &RunRow,
    tool_name: &str,
    args: &Value,
    callback_id: &str,
    approval_principal: &str,
    fresh_only: bool,
) -> Result<ApprovalCheck, AppError> {
    let outcome = if fresh_only {
        approvals::authorize_fresh(
            &state.inner.pool,
            &run.run_id,
            &run.session_id,
            approval_principal,
            tool_name,
            args,
            Some(callback_id),
        )
        .await
    } else {
        approvals::authorize(
            &state.inner.pool,
            &run.run_id,
            &run.session_id,
            approval_principal,
            tool_name,
            args,
            Some(callback_id),
        )
        .await
    }
    .map_err(|error| db_error("authorize tool call", error))?;
    match outcome {
        approvals::GateOutcome::Allowed { via, grant_id } => {
            let _ = approvals::record_audit(
                &state.inner.pool,
                "tool",
                "auto_allowed",
                "policy",
                Some(&run.session_id),
                Some(&run.run_id),
                Some(tool_name),
                None,
                json!({"via": via, "grantId": grant_id}),
            )
            .await;
            Ok(ApprovalCheck::Allowed(Some(via)))
        }
        approvals::GateOutcome::ApprovalRequired { approval, created } => {
            if created {
                let _ = approvals::record_audit(
                    &state.inner.pool,
                    "approval",
                    "requested",
                    "platform",
                    Some(&run.session_id),
                    Some(&run.run_id),
                    Some(tool_name),
                    Some(&approval.id),
                    json!({
                        "argsPreview": preview_json(args),
                        "callbackId": callback_id,
                        "botId": approval.bot_id
                    }),
                )
                .await;
            }
            let _ = approvals::record_audit(
                &state.inner.pool,
                "tool",
                "approval_required",
                "platform",
                Some(&run.session_id),
                Some(&run.run_id),
                Some(tool_name),
                Some(&approval.id),
                json!({"created": created}),
            )
            .await;
            Ok(ApprovalCheck::Blocked(Error {
                code: "APPROVAL_REQUIRED".into(),
                message: format!("工具 {tool_name} 需要用户批准；允许后请重试同一工具调用"),
                details: Some(json!({
                    "approvalId": approval.id,
                    "toolName": tool_name,
                    "runId": run.run_id,
                    "sessionId": run.session_id,
                    "status": "pending",
                    "argsPreview": preview_json(args)
                })),
                retryable: Some(true),
            }))
        }
        approvals::GateOutcome::Denied { approval_id } => {
            let _ = approvals::record_audit(
                &state.inner.pool,
                "tool",
                "denied",
                "user",
                Some(&run.session_id),
                Some(&run.run_id),
                Some(tool_name),
                Some(&approval_id),
                json!({"reason": "user_denied"}),
            )
            .await;
            Ok(ApprovalCheck::Blocked(Error {
                code: "TOOL_DENIED".into(),
                message: format!("用户已拒绝工具 {tool_name} 的执行"),
                details: Some(json!({"approvalId": approval_id})),
                retryable: Some(false),
            }))
        }
    }
}

async fn handle_tool_call(
    state: &AppState,
    event: &Value,
    callback_id: Option<&str>,
) -> Result<Value, AppError> {
    let run = load_and_verify_run(state, event).await?;
    let call: ToolCallEvent = serde_json::from_value(event.clone()).map_err(|e| {
        AppError::bad_request("INVALID_PAYLOAD", format!("tool_call 事件格式错误: {e}"))
    })?;
    let cb_id = callback_id_for(callback_id);
    let mut response = ToolResultEvent {
        protocol_version: PROTOCOL_VERSION,
        kind: "tool_result".into(),
        run_id: run.run_id.clone(),
        attempt_id: run.attempt_id.clone(),
        step_run_id: call.step_run_id.clone(),
        trace_id: call.trace_id.clone(),
        callback_id: cb_id.clone(),
        session_id: call.session_id.clone(),
        tool_name: Some(call.tool_name.clone()),
        result: None,
        error: None,
    };
    if run.is_terminal() || run.cancel_requested {
        response.error = Some(tools::tool_error(
            "RUN_NOT_ACTIVE",
            "run 正在结束或已取消，工具不再执行",
            false,
        ));
        return serde_json::to_value(response).map_err(|_| AppError::internal());
    }
    crate::run_activity::touch(&state.inner.pool, &run.run_id, "tool_call", "tool").await;

    const FORBIDDEN_KEYS: [&str; 7] = [
        "runId",
        "attemptId",
        "stepRunId",
        "sessionId",
        "callbackId",
        "callbackUrl",
        "traceId",
    ];
    if let Some(obj) = call.args.as_object() {
        if let Some(key) = FORBIDDEN_KEYS.iter().find(|k| obj.contains_key(**k)) {
            response.error = Some(tools::tool_error(
                "TOOL_ARGS_FORBIDDEN",
                format!("工具入参不得携带执行标识或回调地址: {key}"),
                true,
            ));
            return serde_json::to_value(response).map_err(|_| AppError::internal());
        }
    }

    let step = run.step()?;
    let declared = step.tools.iter().any(|t| t.name == call.tool_name);
    if !declared {
        response.error = Some(tools::tool_error(
            "TOOL_NOT_DECLARED",
            format!("工具未在本步声明: {}", call.tool_name),
            false,
        ));
        return serde_json::to_value(response).map_err(|_| AppError::internal());
    }
    let defs = tools::build_tools();
    let settings = state.inner.settings.read().await.clone();
    let session_row = sqlx::query(
        "SELECT bot_id, group_id, workdir FROM sessions WHERE id = ?",
    )
    .bind(&run.session_id)
    .fetch_optional(&state.inner.pool)
    .await
    .map_err(|e| db_error("load session for tool", e))?;
    let bot_id: Option<String> = session_row
        .as_ref()
        .and_then(|row| row.try_get("bot_id").ok().flatten());
    let group_id: Option<String> = session_row
        .as_ref()
        .and_then(|row| row.try_get("group_id").ok().flatten());
    let session_workdir: Option<String> = session_row
        .as_ref()
        .and_then(|row| row.try_get("workdir").ok().flatten());
    let overrides =
        capabilities::permission_overrides(&state.inner.pool, bot_id.as_deref(), group_id.as_deref())
            .await
            .unwrap_or_else(|_| json!({}));
    let approval_principal = bot_id
        .clone()
        .or_else(|| group_id.clone())
        .unwrap_or_else(|| "pi".to_string());
    let category = tools::tool_category(&call.tool_name);
    let tool_override = overrides
        .get(&call.tool_name)
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .unwrap_or("");
    let category_override = overrides
        .get(category)
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .unwrap_or("");
    let category_policy = settings
        .policy
        .category_permissions
        .get(category)
        .map(String::as_str)
        .unwrap_or("");
    let override_mode = if !tool_override.is_empty() {
        tool_override
    } else if !category_override.is_empty() {
        category_override
    } else {
        category_policy
    };

    if call.tool_name.starts_with("mcp__") {
        let (mcp_mode, mcp_explicit) =
            effective_mcp_mode(&settings, &overrides, &call.tool_name);
        if mcp_mode == "never" {
            let _ = approvals::record_audit(
                &state.inner.pool,
                "tool",
                "not_allowed",
                "policy",
                Some(&run.session_id),
                Some(&run.run_id),
                Some(&call.tool_name),
                None,
                json!({"mcpPermission": mcp_mode, "override": override_mode}),
            )
            .await;
            response.error = Some(tools::tool_error(
                "TOOL_NOT_ALLOWED",
                format!("MCP 工具权限未允许: {}", call.tool_name),
                false,
            ));
            return serde_json::to_value(response).map_err(|_| AppError::internal());
        }
        let Some(rest) = call.tool_name.strip_prefix("mcp__") else {
            response.error = Some(tools::tool_error("TOOL_NOT_REGISTERED", "无效的 MCP 工具名", false));
            return serde_json::to_value(response).map_err(|_| AppError::internal());
        };
        let Some((server_id, tool_name)) = rest.split_once("__") else {
            response.error = Some(tools::tool_error("TOOL_NOT_REGISTERED", "无效的 MCP 工具名", false));
            return serde_json::to_value(response).map_err(|_| AppError::internal());
        };
        let server = capabilities::get_mcp_server(&state.inner.pool, server_id)
            .await
            .map_err(|e| db_error("load mcp server", e))?;
        let Some(server) = server else {
            response.error = Some(tools::tool_error("TOOL_NOT_REGISTERED", "MCP server 不存在", false));
            return serde_json::to_value(response).map_err(|_| AppError::internal());
        };
        if !server.enabled {
            response.error = Some(tools::tool_error("TOOL_NOT_ALLOWED", "MCP server 已停用", false));
            return serde_json::to_value(response).map_err(|_| AppError::internal());
        }
        let read_only = step
            .tools
            .iter()
            .find(|tool| tool.name == call.tool_name)
            .and_then(|tool| tool.annotations.as_ref())
            .and_then(|annotations| annotations.read_only_hint)
            .unwrap_or(false);
        let needs_approval = if mcp_explicit {
            // Explicit tool/category override: `ask` asks on every call,
            // `always` trusts the server, matching static tool semantics.
            mcp_mode == "ask"
                || (!read_only && mcp_mode != "always" && !server.auto_approve)
        } else {
            // Preset policy: `ask` lets read-only MCP tools run and gates
            // mutating ones; `always` allows all calls. `never` handled above.
            mcp_mode == "ask" && !read_only && !server.auto_approve
        };
        let mut gate_via: Option<&'static str> = None;
        if needs_approval {
            match check_tool_approval(
                state,
                &run,
                &call.tool_name,
                &call.args,
                &cb_id,
                &approval_principal,
                false,
            )
            .await?
            {
                ApprovalCheck::Allowed(via) => gate_via = via,
                ApprovalCheck::Blocked(error) => {
                    response.error = Some(error);
                    return serde_json::to_value(response).map_err(|_| AppError::internal());
                }
            }
        }
        let _tool_activity =
            crate::run_activity::begin_tool(&state.inner.pool, &run.run_id, &call.tool_name).await;
        match mcp::call_tool(&server, tool_name, &call.args).await {
            Ok(value) => {
                let _ = approvals::record_audit(
                    &state.inner.pool,
                    "tool",
                    "executed",
                    "platform",
                    Some(&run.session_id),
                    Some(&run.run_id),
                    Some(&call.tool_name),
                    None,
                    json!({"via": gate_via, "resultPreview": preview_json(&value)}),
                )
                .await;
                let _ = sqlx::query("UPDATE runs SET updated_at = ? WHERE run_id = ?")
                    .bind(iso_now())
                    .bind(&run.run_id)
                    .execute(&state.inner.pool)
                    .await;
                response.result = Some(value);
            }
            Err(error) => {
                let _ = approvals::record_audit(
                    &state.inner.pool,
                    "tool",
                    "failed",
                    "platform",
                    Some(&run.session_id),
                    Some(&run.run_id),
                    Some(&call.tool_name),
                    None,
                    json!({"via": gate_via, "code": "MCP_TOOL_FAILED", "message": preview_json(&json!(error))}),
                )
                .await;
                response.error = Some(tools::tool_error("MCP_TOOL_FAILED", error, true));
            }
        }
        return serde_json::to_value(response).map_err(|_| AppError::internal());
    }

    let Some(def) = defs.iter().find(|d| d.name == call.tool_name) else {
        response.error = Some(tools::tool_error(
            "TOOL_NOT_REGISTERED",
            format!("平台未注册工具: {}", call.tool_name),
            false,
        ));
        return serde_json::to_value(response).map_err(|_| AppError::internal());
    };
    let danger_reason = match danger_reason_for_tool(&call.tool_name, &call.args, &settings.sandbox)
    {
        Ok(reason) => reason,
        Err(error) => {
            response.error = Some(tools::tool_error(error.code.as_str(), error.message, false));
            return serde_json::to_value(response).map_err(|_| AppError::internal());
        }
    };
    let allowed = override_mode == "always"
        || override_mode == "ask"
        || (override_mode != "never"
            && settings.policy.allowed_tools.contains(&call.tool_name));
    if !allowed {
        let _ = approvals::record_audit(
            &state.inner.pool,
            "tool",
            "not_allowed",
            "policy",
            Some(&run.session_id),
            Some(&run.run_id),
            Some(&call.tool_name),
            None,
            json!({"override": override_mode, "category": category}),
        )
        .await;
        response.error = Some(tools::tool_error(
            "TOOL_NOT_ALLOWED",
            format!("当前工具权限未允许: {}", call.tool_name),
            false,
        ));
        return serde_json::to_value(response).map_err(|_| AppError::internal());
    }
    let routine_preauth = advanced::routine_preauth_for_session(
        &state.inner.pool,
        &run.session_id,
        &call.tool_name,
    )
    .await;
    let mut needs_approval = override_mode == "ask"
        || danger_reason.is_some()
        || (def.mutating
            && override_mode != "always"
            && !settings
                .policy
                .auto_approve_tools
                .contains(&call.tool_name));
    let mut gate_via: Option<&'static str> = None;
    if routine_preauth && danger_reason.is_none() {
        needs_approval = false;
        gate_via = Some("routine_preauth");
    }
    if needs_approval {
        match check_tool_approval(
            state,
            &run,
            &call.tool_name,
            &call.args,
            &cb_id,
            &approval_principal,
            danger_reason == Some("sensitive_settings_change"),
        )
        .await?
        {
            ApprovalCheck::Allowed(via) => gate_via = via,
            ApprovalCheck::Blocked(error) => {
                response.error = Some(error);
                return serde_json::to_value(response).map_err(|_| AppError::internal());
            }
        }
    } else if override_mode == "always"
        || settings
            .policy
            .auto_approve_tools
            .contains(&call.tool_name)
    {
        gate_via = Some(if override_mode == "always" {
            "override_always"
        } else {
            "auto_approve"
        });
    }
    if let Some(reason) = danger_reason {
        let _ = approvals::record_audit(
            &state.inner.pool,
            "tool",
            "danger_checked",
            "policy",
            Some(&run.session_id),
            Some(&run.run_id),
            Some(&call.tool_name),
            None,
            json!({"reason": reason, "gate": gate_via}),
        )
        .await;
    }
    let notes_dir = state.inner.cfg.data_dir.join("notes");
    let workdir = session_workdir
        .filter(|path| !path.trim().is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(|| {
            state
                .inner
                .cfg
                .data_dir
                .join("workspaces")
                .join(&run.session_id)
        });
    if let Err(error) = tokio::fs::create_dir_all(&workdir).await {
        response.error = Some(tools::tool_error(
            "WORKDIR_FAILED",
            format!("无法创建会话工作目录: {error}"),
            false,
        ));
        return serde_json::to_value(response).map_err(|_| AppError::internal());
    }
    let workdir = tokio::fs::canonicalize(&workdir)
        .await
        .unwrap_or(workdir);
    let ctx = tools::ToolContext {
        pool: state.inner.pool.clone(),
        data_dir: state.inner.cfg.data_dir.clone(),
        workdir,
        session_id: run.session_id.clone(),
        run_id: run.run_id.clone(),
        bot_id,
        group_id,
        http: state.inner.http.clone(),
        browser: state.inner.browser.clone(),
        background: state.inner.background.clone(),
        sandbox: settings.sandbox.clone(),
        app: Some(state.clone()),
        extra_workdirs: advanced::work_location_roots(&state.inner.pool, &run.session_id).await,
    };
    let _tool_activity =
        crate::run_activity::begin_tool(&state.inner.pool, &run.run_id, &call.tool_name).await;
    match tools::execute_tool(def, &call.args, &notes_dir, &ctx).await {
        Ok(value) => {
            let _ = approvals::record_audit(
                &state.inner.pool,
                "tool",
                "executed",
                "platform",
                Some(&run.session_id),
                Some(&run.run_id),
                Some(&call.tool_name),
                None,
                json!({"via": gate_via, "resultPreview": preview_json(&value)}),
            )
            .await;
            let _ = sqlx::query("UPDATE runs SET updated_at = ? WHERE run_id = ?")
                .bind(iso_now())
                .bind(&run.run_id)
                .execute(&state.inner.pool)
                .await;
            response.result = Some(value);
        }
        Err(error) => {
            let _ = approvals::record_audit(
                &state.inner.pool,
                "tool",
                "failed",
                "platform",
                Some(&run.session_id),
                Some(&run.run_id),
                Some(&call.tool_name),
                None,
                json!({"via": gate_via, "code": error.code, "message": error.message}),
            )
            .await;
            response.error = Some(error);
        }
    }
    serde_json::to_value(response).map_err(|_| AppError::internal())
}
