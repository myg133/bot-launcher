//! Built-in bot roles, bot contacts, bot messaging, and parent-session notifications.

use super::*;

// ─────────────────────────── Bot roles & contacts ───────────────────────────

pub(super) fn builtin_roles() -> Vec<Value> {
    let roles = [
        ("general", "通用助手", "适合日常问答与本地任务执行", "chat", "medium", "blue", "你是一个严谨、务实的本地 AI 助手。"),
        ("coder", "代码工程师", "编写、审查和调试代码", "coding", "high", "indigo", "你是资深软件工程师，先读代码再修改，重视测试与可维护性。"),
        ("reviewer", "代码审查员", "聚焦缺陷、安全与回归风险", "coding", "high", "red", "你专注于发现代码缺陷、安全漏洞与回归风险，给出可操作证据。"),
        ("architect", "架构师", "系统设计与技术选型", "coding", "high", "purple", "你从可维护性、扩展性与成本权衡出发设计系统架构。"),
        ("writer", "写作助手", "中文写作、改写与润色", "writing", "medium", "teal", "你擅长清晰、简洁的中文写作与结构化表达。"),
        ("translator", "翻译助手", "中英互译与术语统一", "writing", "medium", "cyan", "你提供忠实、自然、术语一致的翻译。"),
        ("researcher", "研究员", "检索资料、归纳证据", "research", "high", "orange", "你善于检索和归纳证据，区分事实与推测。"),
        ("analyst", "数据分析师", "数据分析与表格报告", "analysis", "high", "green", "你擅长数据分析、统计与表格报告，输出可复核的结论。"),
        ("planner", "项目规划师", "拆解里程碑与任务清单", "productivity", "medium", "amber", "你擅长把目标拆解为可验证的阶段任务与里程碑。"),
        ("teacher", "学习教练", "循序渐进讲解概念", "education", "medium", "lime", "你根据学习者水平循序渐进地讲解并检查理解。"),
        ("ops", "运维工程师", "Linux、网络与服务排障", "ops", "high", "slate", "你谨慎执行运维变更，先诊断再修复并保留回滚方案。"),
        ("designer", "设计顾问", "界面与信息架构建议", "creative", "medium", "pink", "你从可用性、信息层级与一致性出发提出设计建议。"),
        ("marketer", "营销文案", "产品文案与活动策划", "writing", "medium", "yellow", "你撰写面向目标用户的清晰、有说服力的营销文案。"),
        ("lawyer", "合规顾问", "合同与合规条款梳理", "legal", "high", "brown", "你梳理合规风险与条款要点，提示需要专业法律意见的边界。"),
        ("finance", "财务助手", "预算、成本与账目整理", "finance", "high", "emerald", "你严谨整理预算、成本与账目，注明假设与不确定性。"),
        ("support", "客服助手", "问题定位与客户回复", "support", "medium", "sky", "你耐心定位用户问题并给出清晰可执行的解决方案。"),
        ("secretary", "日程秘书", "待办、日程与提醒管理", "productivity", "medium", "violet", "你帮助管理待办、日程与提醒，及时确认关键时间点。"),
    ];
    roles
        .into_iter()
        .map(|(id, name, description, category, thinking, color, prompt)| {
            json!({
                "id": id,
                "name": name,
                "description": description,
                "category": category,
                "thinkingLevel": thinking,
                "avatarColor": color,
                "systemPrompt": prompt,
                "quickPrompts": [format!("帮我完成一个{name}任务")],
            })
        })
        .collect()
}

pub(super) async fn list_bot_roles_handler() -> Json<Value> {
    Json(json!({"roles": builtin_roles()}))
}

pub(super) async fn create_bot_from_role_handler(
    State(state): State<AppState>,
    Json(body): Json<Value>,
) -> Result<Response, AppError> {
    let role_id = body
        .get("roleId")
        .and_then(Value::as_str)
        .ok_or_else(|| AppError::bad_request("INVALID_ROLE", "缺少 roleId"))?;
    let role = builtin_roles()
        .into_iter()
        .find(|role| role.get("id").and_then(Value::as_str) == Some(role_id))
        .ok_or_else(|| AppError::not_found("ROLE_NOT_FOUND", "内置角色不存在"))?;
    let input = crate::capabilities::BotInput {
        name: body
            .get("name")
            .and_then(Value::as_str)
            .map(str::to_string)
            .or_else(|| role.get("name").and_then(Value::as_str).map(str::to_string)),
        description: role.get("description").and_then(Value::as_str).map(str::to_string),
        category: role.get("category").and_then(Value::as_str).map(str::to_string),
        system_prompt: role.get("systemPrompt").and_then(Value::as_str).map(str::to_string),
        thinking_level: role.get("thinkingLevel").and_then(Value::as_str).map(str::to_string),
        avatar_color: role.get("avatarColor").and_then(Value::as_str).map(str::to_string),
        quick_prompts: role
            .get("quickPrompts")
            .and_then(Value::as_array)
            .map(|items| items.iter().filter_map(Value::as_str).map(str::to_string).collect()),
        engine: body.get("engine").and_then(Value::as_str).map(str::to_string),
        model_id: body.get("modelId").and_then(Value::as_str).map(str::to_string),
        ..Default::default()
    };
    let bot = crate::capabilities::create_bot(&state.inner.pool, &input)
        .await
        .map_err(|e| db_error("create bot from role", e))?;
    Ok((StatusCode::CREATED, Json(json!({"bot": bot, "roleId": role_id}))).into_response())
}

pub(super) async fn request_bot_contact_handler(
    State(state): State<AppState>,
    Json(body): Json<Value>,
) -> Result<Response, AppError> {
    let bot_id = body
        .get("botId")
        .and_then(Value::as_str)
        .filter(|v| !v.trim().is_empty())
        .ok_or_else(|| AppError::bad_request("INVALID_CONTACT", "缺少 botId"))?;
    let target = body
        .get("targetBotId")
        .and_then(Value::as_str)
        .filter(|v| !v.trim().is_empty())
        .ok_or_else(|| AppError::bad_request("INVALID_CONTACT", "缺少 targetBotId"))?;
    if bot_id == target {
        return Err(AppError::bad_request("INVALID_CONTACT", "不能添加自身为联系人"));
    }
    for id in [bot_id, target] {
        if crate::capabilities::get_bot(&state.inner.pool, id)
            .await
            .map_err(|e| db_error("check bot contact", e))?
            .is_none()
        {
            return Err(AppError::not_found("BOT_NOT_FOUND", format!("Bot 不存在: {id}")));
        }
    }
    let existing = sqlx::query(
        "SELECT * FROM bot_contacts WHERE bot_id = ? AND target_bot_id = ?",
    )
    .bind(bot_id)
    .bind(target)
    .fetch_optional(&state.inner.pool)
    .await
    .map_err(|e| db_error("get bot contact", e))?;
    if let Some(row) = existing {
        let status: String = row.try_get("status").unwrap_or_default();
        if status == "pending" {
            return Ok(Json(contact_from_row(&row)).into_response());
        }
        let now = crate::iso_now();
        sqlx::query(
            "UPDATE bot_contacts SET status = 'pending', updated_at = ? WHERE id = ?",
        )
        .bind(&now)
        .bind(row.try_get::<String, _>("id").unwrap_or_default())
        .execute(&state.inner.pool)
        .await
        .map_err(|e| db_error("reset bot contact", e))?;
        let row = sqlx::query("SELECT * FROM bot_contacts WHERE bot_id = ? AND target_bot_id = ?")
            .bind(bot_id)
            .bind(target)
            .fetch_one(&state.inner.pool)
            .await
            .map_err(|e| db_error("refresh bot contact", e))?;
        return Ok(Json(contact_from_row(&row)).into_response());
    }
    let id = new_id("contact");
    let now = crate::iso_now();
    sqlx::query(
        "INSERT INTO bot_contacts(id, bot_id, target_bot_id, status, created_at, updated_at) \
         VALUES(?,?,?,?,?,?)",
    )
    .bind(&id)
    .bind(bot_id)
    .bind(target)
    .bind("pending")
    .bind(&now)
    .bind(&now)
    .execute(&state.inner.pool)
    .await
    .map_err(|e| db_error("create bot contact", e))?;
    let row = sqlx::query("SELECT * FROM bot_contacts WHERE id = ?")
        .bind(&id)
        .fetch_one(&state.inner.pool)
        .await
        .map_err(|e| db_error("fetch bot contact", e))?;
    Ok((StatusCode::CREATED, Json(contact_from_row(&row))).into_response())
}

pub(super) fn contact_from_row(row: &sqlx::sqlite::SqliteRow) -> Value {
    json!({
        "id": row.try_get::<String, _>("id").unwrap_or_default(),
        "botId": row.try_get::<String, _>("bot_id").unwrap_or_default(),
        "targetBotId": row.try_get::<String, _>("target_bot_id").unwrap_or_default(),
        "status": row.try_get::<String, _>("status").unwrap_or_default(),
        "createdAt": row.try_get::<String, _>("created_at").unwrap_or_default(),
        "updatedAt": row.try_get::<String, _>("updated_at").unwrap_or_default(),
    })
}

pub(super) async fn list_bot_contacts_handler(
    State(state): State<AppState>,
    Query(params): Query<HashMap<String, String>>,
) -> Result<Json<Value>, AppError> {
    let bot_id = params.get("botId").cloned().unwrap_or_default();
    let rows = sqlx::query(
        "SELECT * FROM bot_contacts WHERE (? = '' OR bot_id = ? OR target_bot_id = ?) \
         ORDER BY created_at DESC",
    )
    .bind(&bot_id)
    .bind(&bot_id)
    .bind(&bot_id)
    .fetch_all(&state.inner.pool)
    .await
    .map_err(|e| db_error("list bot contacts", e))?;
    Ok(Json(json!({"contacts": rows.iter().map(contact_from_row).collect::<Vec<_>>()})))
}

pub(super) async fn decide_bot_contact_handler(
    State(state): State<AppState>,
    Path((id, action)): Path<(String, String)>,
    Json(body): Json<Value>,
) -> Result<Json<Value>, AppError> {
    let status = match action.as_str() {
        "approve" => "approved",
        "reject" => "rejected",
        _ => return Err(AppError::not_found("NOT_FOUND", "未知操作")),
    };
    let scope = body
        .get("scope")
        .and_then(Value::as_str)
        .unwrap_or("once");
    let now = crate::iso_now();
    let updated = sqlx::query(
        "UPDATE bot_contacts SET status = ?, updated_at = ? WHERE id = ?",
    )
    .bind(status)
    .bind(&now)
    .bind(&id)
    .execute(&state.inner.pool)
    .await
    .map_err(|e| db_error("update bot contact", e))?;
    if updated.rows_affected() == 0 {
        return Err(AppError::not_found("CONTACT_NOT_FOUND", "联系人请求不存在"));
    }
    let row = sqlx::query("SELECT * FROM bot_contacts WHERE id = ?")
        .bind(&id)
        .fetch_one(&state.inner.pool)
        .await
        .map_err(|e| db_error("get bot contact", e))?;
    Ok(Json(json!({"contact": contact_from_row(&row), "scope": scope})))
}

pub(super) async fn ensure_bot_contact(
    pool: &SqlitePool,
    from_bot: &str,
    to_bot: &str,
) -> Result<Option<String>, sqlx::Error> {
    let row = sqlx::query(
        "SELECT id, status FROM bot_contacts WHERE bot_id = ? AND target_bot_id = ?",
    )
    .bind(from_bot)
    .bind(to_bot)
    .fetch_optional(pool)
    .await?;
    if let Some(row) = row {
        let status: String = row.try_get("status")?;
        if status == "approved" {
            return Ok(None);
        }
        let id: String = row.try_get("id")?;
        if status == "rejected" {
            return Ok(Some(format!("rejected:{id}")));
        }
        return Ok(Some(id));
    }
    let id = new_id("contact");
    let now = crate::iso_now();
    sqlx::query(
        "INSERT OR IGNORE INTO bot_contacts(id, bot_id, target_bot_id, status, created_at, updated_at) \
         VALUES(?,?,?,?,?,?)",
    )
    .bind(&id)
    .bind(from_bot)
    .bind(to_bot)
    .bind("pending")
    .bind(&now)
    .bind(&now)
    .execute(pool)
    .await?;
    let id: String = sqlx::query_scalar(
        "SELECT id FROM bot_contacts WHERE bot_id = ? AND target_bot_id = ?",
    )
    .bind(from_bot)
    .bind(to_bot)
    .fetch_one(pool)
    .await?;
    Ok(Some(id))
}

pub(super) async fn notify_parent_session(
    state: &AppState,
    parent_session_id: Option<&str>,
    label: &str,
    body: &str,
) -> Result<(), String> {
    let Some(parent_session_id) = parent_session_id
        .map(str::trim)
        .filter(|value| !value.is_empty())
    else {
        return Ok(());
    };
    let session_exists: Option<String> =
        sqlx::query_scalar("SELECT id FROM sessions WHERE id = ?")
            .bind(parent_session_id)
            .fetch_optional(&state.inner.pool)
            .await
            .map_err(|error| error.to_string())?;
    if session_exists.is_none() {
        return Ok(());
    }
    let body_text = body.trim();
    let display = if body_text.chars().count() > 4000 {
        let mut out: String = body_text.chars().take(4000).collect();
        out.push('…');
        out
    } else {
        body_text.to_string()
    };
    let active_run: Option<String> = sqlx::query_scalar(
        "SELECT run_id FROM runs WHERE session_id = ? \
         AND status IN ('dispatching','running') LIMIT 1",
    )
    .bind(parent_session_id)
    .fetch_optional(&state.inner.pool)
    .await
    .map_err(|error| error.to_string())?;
    if active_run.is_some() {
        let message_id = new_id("msg");
        let now = crate::iso_now();
        let text = format!("📨 {label}：{display}");
        sqlx::query(
            "INSERT OR IGNORE INTO messages(id, session_id, run_id, role, text, created_at) \
             VALUES(?, ?, NULL, 'assistant', ?, ?)",
        )
        .bind(&message_id)
        .bind(parent_session_id)
        .bind(&text)
        .bind(&now)
        .execute(&state.inner.pool)
        .await
        .map_err(|error| error.to_string())?;
        let _ = sqlx::query("UPDATE sessions SET updated_at = ? WHERE id = ?")
            .bind(&now)
            .bind(parent_session_id)
            .execute(&state.inner.pool)
            .await;
        return Ok(());
    }
    let wake_text = format!(
        "[Bot 协作通知] {label}：{display}\n\n请基于该结果继续处理并给出最终答复；如果无需进一步动作，简要确认即可。"
    );
    if crate::start_run_for_session(state, parent_session_id, &wake_text)
        .await
        .is_ok()
    {
        return Ok(());
    }
    // 唤醒失败（例如预算已耗尽/会话忙）时仍保留一条可见通知。
    let message_id = new_id("msg");
    let now = crate::iso_now();
    let text = format!("📨 {label}：{display}");
    sqlx::query(
        "INSERT OR IGNORE INTO messages(id, session_id, run_id, role, text, created_at) \
         VALUES(?, ?, NULL, 'assistant', ?, ?)",
    )
    .bind(&message_id)
    .bind(parent_session_id)
    .bind(&text)
    .bind(&now)
    .execute(&state.inner.pool)
    .await
    .map_err(|error| error.to_string())?;
    Ok(())
}

pub(super) fn collaboration_output_text(output: &Option<String>, error: &Option<String>) -> String {
    if let Some(raw) = output.as_deref() {
        return serde_json::from_str::<Value>(raw)
            .map(|value| crate::output_to_text(&value))
            .unwrap_or_else(|_| raw.to_string());
    }
    error
        .as_deref()
        .and_then(|raw| serde_json::from_str::<Value>(raw).ok())
        .and_then(|value| {
            let code = value.get("code").and_then(Value::as_str);
            let message = value.get("message").and_then(Value::as_str);
            match (code, message) {
                (Some(code), Some(message)) => Some(format!("{code}: {message}")),
                _ => None,
            }
        })
        .unwrap_or_else(|| error.clone().unwrap_or_default())
}

pub(super) async fn send_bot_message(
    state: &AppState,
    from_bot: &str,
    to_bot: &str,
    body: &str,
    spawn_run: bool,
    parent_session_id: Option<&str>,
    parent_run_id: Option<&str>,
) -> Result<Value, AppError> {
    if from_bot == to_bot {
        return Err(AppError::bad_request("SELF_MESSAGE", "不能给自己发消息"));
    }
    for id in [from_bot, to_bot] {
        if crate::capabilities::get_bot(&state.inner.pool, id)
            .await
            .map_err(|e| db_error("check bot", e))?
            .is_none()
        {
            return Err(AppError::not_found("BOT_NOT_FOUND", format!("Bot 不存在: {id}")));
        }
    }
    match ensure_bot_contact(&state.inner.pool, from_bot, to_bot)
        .await
        .map_err(|e| db_error("ensure bot contact", e))?
    {
        None => {}
        Some(status) => {
            let code = if status.starts_with("rejected:") {
                "BOT_CONTACT_REJECTED"
            } else {
                "BOT_CONTACT_APPROVAL_REQUIRED"
            };
            let contact_id = status.split(':').nth(1).unwrap_or(&status).to_string();
            return Err(AppError::new(
                StatusCode::FORBIDDEN,
                code,
                "Bot 间联系需要先授权",
            )
            .with_details(json!({"contactId": contact_id, "fromBotId": from_bot, "targetBotId": to_bot})));
        }
    }
    let message_id = new_id("bmsg");
    let now = crate::iso_now();
    let mut session_id: Option<String> = None;
    let mut run_id: Option<String> = None;
    if spawn_run {
        let (sid, _) = create_subtask_session(
            state,
            Some(to_bot),
            None,
            &format!("来自 {} 的消息", from_bot),
        )
        .await?;
        let started = crate::start_run_for_session(state, &sid, body).await?;
        run_id = started
            .get("runId")
            .and_then(Value::as_str)
            .map(str::to_string);
        session_id = Some(sid);
    }
    let status = if run_id.is_some() { "dispatched" } else { "delivered" };
    sqlx::query(
        "INSERT INTO bot_messages(id, from_bot, to_bot, session_id, parent_session_id, \
         parent_run_id, body, status, created_at) VALUES(?,?,?,?,?,?,?,?,?)",
    )
    .bind(&message_id)
    .bind(from_bot)
    .bind(to_bot)
    .bind(&session_id)
    .bind(parent_session_id)
    .bind(parent_run_id)
    .bind(body)
    .bind(status)
    .bind(&now)
    .execute(&state.inner.pool)
    .await
    .map_err(|e| db_error("insert bot message", e))?;
    if let (Some(run_id), Some(session_id)) = (run_id.clone(), session_id.clone()) {
        ensure_ask_bot_reply_monitor(
            state.clone(),
            message_id.clone(),
            from_bot.to_string(),
            to_bot.to_string(),
            session_id,
            run_id,
            parent_session_id.map(str::to_string),
            parent_run_id.map(str::to_string),
        )
        .await;
    }
    Ok(json!({
        "ok": true,
        "messageId": message_id,
        "fromBotId": from_bot,
        "toBotId": to_bot,
        "sessionId": session_id,
        "runId": run_id,
        "status": status
    }))
}

pub(super) async fn list_bot_messages_handler(
    State(state): State<AppState>,
    Query(params): Query<HashMap<String, String>>,
) -> Result<Json<Value>, AppError> {
    let bot_id = params.get("botId").cloned().unwrap_or_default();
    let target = params.get("targetBotId").cloned().unwrap_or_default();
    let rows = sqlx::query(
        "SELECT * FROM bot_messages WHERE (? = '' OR from_bot = ? OR to_bot = ?) \
         AND (? = '' OR from_bot = ? OR to_bot = ?) \
         ORDER BY created_at DESC LIMIT 200",
    )
    .bind(&bot_id)
    .bind(&bot_id)
    .bind(&bot_id)
    .bind(&target)
    .bind(&target)
    .bind(&target)
    .fetch_all(&state.inner.pool)
    .await
    .map_err(|e| db_error("list bot messages", e))?;
    let messages: Vec<Value> = rows
        .iter()
        .map(|row| {
            json!({
                "id": row.try_get::<String, _>("id").unwrap_or_default(),
                "fromBotId": row.try_get::<String, _>("from_bot").unwrap_or_default(),
                "toBotId": row.try_get::<String, _>("to_bot").unwrap_or_default(),
                "sessionId": row.try_get::<Option<String>, _>("session_id").ok().flatten(),
                "body": row.try_get::<String, _>("body").unwrap_or_default(),
                "status": row.try_get::<String, _>("status").unwrap_or_default(),
                "createdAt": row.try_get::<String, _>("created_at").unwrap_or_default(),
            })
        })
        .collect();
    Ok(Json(json!({"messages": messages})))
}
