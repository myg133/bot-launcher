//! Capability CRUD API handlers: bots, groups, skills/proposals, memories,
//! knowledge items, and MCP servers/tools.

use super::*;

pub(super) async fn list_bots_handler(State(state): State<AppState>) -> Result<Json<Value>, AppError> {
    let bots = capabilities::list_bots(&state.inner.pool, true)
        .await
        .map_err(|e| db_error("list bots", e))?;
    Ok(Json(json!({ "bots": bots })))
}

pub(super) async fn create_bot_handler(
    State(state): State<AppState>,
    Json(payload): Json<Value>,
) -> Result<Response, AppError> {
    let input: capabilities::BotInput = parse_input(payload, "INVALID_BOT")?;
    let name = input.name.as_deref().map(str::trim).unwrap_or("");
    if name.is_empty() || name.chars().count() > 80 {
        return Err(AppError::bad_request(
            "INVALID_BOT",
            "Bot 名称应为 1–80 个字符",
        ));
    }
    if let Some(category) = input.category.as_deref() {
        if !matches!(category, "chat" | "image") {
            return Err(AppError::bad_request(
                "INVALID_BOT",
                "Bot category 只能是 chat 或 image",
            ));
        }
    }
    validate_permission_overrides(&input.permission_overrides)?;
    let bot = capabilities::create_bot(&state.inner.pool, &input)
        .await
        .map_err(|e| db_error("create bot", e))?;
    Ok((StatusCode::CREATED, Json(json!({ "bot": bot }))).into_response())
}

pub(super) async fn get_bot_handler(
    State(state): State<AppState>,
    Path(id): Path<String>,
) -> Result<Json<Value>, AppError> {
    let bot = capabilities::get_bot(&state.inner.pool, &id)
        .await
        .map_err(|e| db_error("get bot", e))?
        .ok_or_else(|| AppError::not_found("BOT_NOT_FOUND", "Bot 不存在"))?;
    Ok(Json(json!({ "bot": bot })))
}

pub(super) async fn update_bot_handler(
    State(state): State<AppState>,
    Path(id): Path<String>,
    Json(payload): Json<Value>,
) -> Result<Json<Value>, AppError> {
    let input: capabilities::BotInput = parse_input(payload, "INVALID_BOT")?;
    if let Some(name) = input.name.as_deref() {
        let trimmed = name.trim();
        if trimmed.is_empty() || trimmed.chars().count() > 80 {
            return Err(AppError::bad_request(
                "INVALID_BOT",
                "Bot 名称应为 1–80 个字符",
            ));
        }
    }
    if let Some(category) = input.category.as_deref() {
        if !matches!(category, "chat" | "image") {
            return Err(AppError::bad_request(
                "INVALID_BOT",
                "Bot category 只能是 chat 或 image",
            ));
        }
    }
    validate_permission_overrides(&input.permission_overrides)?;
    let bot = capabilities::update_bot(&state.inner.pool, &id, &input)
        .await
        .map_err(|e| db_error("update bot", e))?
        .ok_or_else(|| AppError::not_found("BOT_NOT_FOUND", "Bot 不存在"))?;
    Ok(Json(json!({ "bot": bot })))
}

pub(super) async fn delete_bot_handler(
    State(state): State<AppState>,
    Path(id): Path<String>,
) -> Result<Json<Value>, AppError> {
    let existing = capabilities::get_bot(&state.inner.pool, &id)
        .await
        .map_err(|e| db_error("get bot", e))?
        .ok_or_else(|| AppError::not_found("BOT_NOT_FOUND", "Bot 不存在"))?;
    if existing.builtin {
        return Err(AppError::bad_request("BUILTIN_BOT", "内置 Bot 不能删除"));
    }
    let deleted = capabilities::delete_bot(&state.inner.pool, &id)
        .await
        .map_err(|e| db_error("delete bot", e))?;
    Ok(Json(json!({ "deleted": deleted })))
}

pub(super) async fn list_groups_handler(State(state): State<AppState>) -> Result<Json<Value>, AppError> {
    let groups = capabilities::list_groups(&state.inner.pool)
        .await
        .map_err(|e| db_error("list groups", e))?;
    Ok(Json(json!({ "groups": groups })))
}

pub(super) async fn create_group_handler(
    State(state): State<AppState>,
    Json(payload): Json<Value>,
) -> Result<Response, AppError> {
    let input: capabilities::GroupInput = parse_input(payload, "INVALID_GROUP")?;
    let name = input.name.as_deref().map(str::trim).unwrap_or("");
    if name.is_empty() || name.chars().count() > 80 {
        return Err(AppError::bad_request(
            "INVALID_GROUP",
            "群名应为 1–80 个字符",
        ));
    }
    if let Some(coordinator) = input.coordinator_bot_id.as_deref() {
        ensure_scope_exists(&state, Some(coordinator), None).await?;
    }
    if let Some(members) = &input.member_ids {
        for member in members {
            ensure_scope_exists(&state, Some(member), None).await?;
        }
    }
    validate_permission_overrides(&input.permission_overrides)?;
    let group = capabilities::create_group(&state.inner.pool, &input)
        .await
        .map_err(|e| db_error("create group", e))?;
    Ok((StatusCode::CREATED, Json(json!({ "group": group }))).into_response())
}

pub(super) async fn get_group_handler(
    State(state): State<AppState>,
    Path(id): Path<String>,
) -> Result<Json<Value>, AppError> {
    let group = capabilities::get_group(&state.inner.pool, &id)
        .await
        .map_err(|e| db_error("get group", e))?
        .ok_or_else(|| AppError::not_found("GROUP_NOT_FOUND", "群聊不存在"))?;
    Ok(Json(json!({ "group": group })))
}

pub(super) async fn update_group_handler(
    State(state): State<AppState>,
    Path(id): Path<String>,
    Json(payload): Json<Value>,
) -> Result<Json<Value>, AppError> {
    let input: capabilities::GroupInput = parse_input(payload, "INVALID_GROUP")?;
    if let Some(name) = input.name.as_deref() {
        let trimmed = name.trim();
        if trimmed.is_empty() || trimmed.chars().count() > 80 {
            return Err(AppError::bad_request(
                "INVALID_GROUP",
                "群名应为 1–80 个字符",
            ));
        }
    }
    if let Some(coordinator) = input.coordinator_bot_id.as_deref() {
        if !coordinator.trim().is_empty() {
            ensure_scope_exists(&state, Some(coordinator), None).await?;
        }
    }
    if let Some(members) = &input.member_ids {
        for member in members {
            ensure_scope_exists(&state, Some(member), None).await?;
        }
    }
    validate_permission_overrides(&input.permission_overrides)?;
    let group = capabilities::update_group(&state.inner.pool, &id, &input)
        .await
        .map_err(|e| db_error("update group", e))?
        .ok_or_else(|| AppError::not_found("GROUP_NOT_FOUND", "群聊不存在"))?;
    Ok(Json(json!({ "group": group })))
}

pub(super) async fn delete_group_handler(
    State(state): State<AppState>,
    Path(id): Path<String>,
) -> Result<Json<Value>, AppError> {
    let deleted = capabilities::delete_group(&state.inner.pool, &id)
        .await
        .map_err(|e| db_error("delete group", e))?;
    if !deleted {
        return Err(AppError::not_found("GROUP_NOT_FOUND", "群聊不存在"));
    }
    Ok(Json(json!({ "deleted": true })))
}

pub(super) async fn list_skills_handler(State(state): State<AppState>) -> Result<Json<Value>, AppError> {
    let skills = capabilities::list_skills(&state.inner.pool)
        .await
        .map_err(|e| db_error("list skills", e))?;
    Ok(Json(json!({ "skills": skills })))
}

fn validate_skill_input(input: &capabilities::SkillInput) -> Result<(), AppError> {
    if let Some(name) = input.name.as_deref() {
        let trimmed = name.trim();
        if trimmed.is_empty() || trimmed.chars().count() > 80 {
            return Err(AppError::bad_request(
                "INVALID_SKILL",
                "技能名称应为 1–80 个字符",
            ));
        }
    }
    if let Some(content) = input.content.as_deref() {
        if content.trim().is_empty() {
            return Err(AppError::bad_request("INVALID_SKILL", "技能内容不能为空"));
        }
        if content.len() > 2 * 1024 * 1024 {
            return Err(AppError::bad_request("INVALID_SKILL", "技能内容超过 2MB 上限"));
        }
    }
    Ok(())
}

pub(super) async fn create_skill_handler(
    State(state): State<AppState>,
    Json(payload): Json<Value>,
) -> Result<Response, AppError> {
    let input: capabilities::SkillInput = parse_input(payload, "INVALID_SKILL")?;
    validate_skill_input(&input)?;
    if input.content.as_deref().map(str::trim).unwrap_or("").is_empty() {
        return Err(AppError::bad_request("INVALID_SKILL", "缺少技能内容 content"));
    }
    let skill = capabilities::create_skill(&state.inner.pool, &input)
        .await
        .map_err(|e| unique_error(e, "SKILL_NAME_EXISTS", "已存在同名技能"))?;
    Ok((StatusCode::CREATED, Json(json!({ "skill": skill }))).into_response())
}

pub(super) async fn get_skill_handler(
    State(state): State<AppState>,
    Path(id): Path<String>,
) -> Result<Json<Value>, AppError> {
    let skill = capabilities::get_skill(&state.inner.pool, &id)
        .await
        .map_err(|e| db_error("get skill", e))?
        .ok_or_else(|| AppError::not_found("SKILL_NOT_FOUND", "技能不存在"))?;
    Ok(Json(json!({ "skill": skill })))
}

pub(super) async fn update_skill_handler(
    State(state): State<AppState>,
    Path(id): Path<String>,
    Json(payload): Json<Value>,
) -> Result<Json<Value>, AppError> {
    let input: capabilities::SkillInput = parse_input(payload, "INVALID_SKILL")?;
    validate_skill_input(&input)?;
    let skill = capabilities::update_skill(&state.inner.pool, &id, &input)
        .await
        .map_err(|e| unique_error(e, "SKILL_NAME_EXISTS", "已存在同名技能"))?
        .ok_or_else(|| AppError::not_found("SKILL_NOT_FOUND", "技能不存在"))?;
    Ok(Json(json!({ "skill": skill })))
}

pub(super) async fn delete_skill_handler(
    State(state): State<AppState>,
    Path(id): Path<String>,
) -> Result<Json<Value>, AppError> {
    let existing = capabilities::get_skill(&state.inner.pool, &id)
        .await
        .map_err(|e| db_error("get skill", e))?
        .ok_or_else(|| AppError::not_found("SKILL_NOT_FOUND", "技能不存在"))?;
    if existing.builtin {
        return Err(AppError::bad_request("BUILTIN_SKILL", "内置技能不能删除"));
    }
    let deleted = capabilities::delete_skill(&state.inner.pool, &id)
        .await
        .map_err(|e| db_error("delete skill", e))?;
    Ok(Json(json!({ "deleted": deleted })))
}

pub(super) async fn import_skill_handler(
    State(state): State<AppState>,
    Json(payload): Json<Value>,
) -> Result<Response, AppError> {
    let obj = payload
        .as_object()
        .ok_or_else(|| AppError::bad_request("INVALID_SKILL", "请求体必须是 JSON 对象"))?;
    let content = if let Some(content) = obj.get("content").and_then(Value::as_str) {
        content.to_string()
    } else if let Some(path) = obj.get("path").and_then(Value::as_str) {
        let path = PathBuf::from(path);
        let file = if path.is_dir() {
            path.join("SKILL.md")
        } else {
            path
        };
        tokio::fs::read_to_string(&file).await.map_err(|e| {
            AppError::bad_request("SKILL_IMPORT_FAILED", format!("读取技能文件失败: {e}"))
        })?
    } else {
        return Err(AppError::bad_request(
            "INVALID_SKILL",
            "需要 content 或 path",
        ));
    };
    if content.len() > 2 * 1024 * 1024 {
        return Err(AppError::bad_request("INVALID_SKILL", "技能文件超过 2MB 上限"));
    }
    let input = capabilities::skill_import_from_content(&content);
    if input.name.as_deref().map(str::trim).unwrap_or("").is_empty() {
        return Err(AppError::bad_request(
            "INVALID_SKILL",
            "SKILL.md 缺少 front matter name",
        ));
    }
    let skill = capabilities::create_skill(&state.inner.pool, &input)
        .await
        .map_err(|e| unique_error(e, "SKILL_NAME_EXISTS", "已存在同名技能"))?;
    Ok((StatusCode::CREATED, Json(json!({ "skill": skill }))).into_response())
}

pub(super) async fn list_skill_proposals_handler(
    State(state): State<AppState>,
) -> Result<Json<Value>, AppError> {
    let proposals = capabilities::list_skill_proposals(&state.inner.pool)
        .await
        .map_err(|e| db_error("list skill proposals", e))?;
    Ok(Json(json!({ "proposals": proposals })))
}

pub(super) async fn approve_skill_proposal_handler(
    State(state): State<AppState>,
    Path(id): Path<String>,
) -> Result<Json<Value>, AppError> {
    let skill = capabilities::approve_skill_proposal(&state.inner.pool, &id)
        .await
        .map_err(|e| unique_error(e, "SKILL_NAME_EXISTS", "已存在同名技能"))?
        .ok_or_else(|| AppError::not_found("PROPOSAL_NOT_FOUND", "技能提议不存在或已处理"))?;
    Ok(Json(json!({ "skill": skill })))
}

pub(super) async fn reject_skill_proposal_handler(
    State(state): State<AppState>,
    Path(id): Path<String>,
) -> Result<Json<Value>, AppError> {
    let result = sqlx::query(
        "UPDATE skill_proposals SET status = 'rejected', updated_at = ? WHERE id = ? AND status = 'pending'",
    )
    .bind(iso_now())
    .bind(&id)
    .execute(&state.inner.pool)
    .await
    .map_err(|e| db_error("reject skill proposal", e))?;
    if result.rows_affected() == 0 {
        return Err(AppError::not_found("PROPOSAL_NOT_FOUND", "技能提议不存在或已处理"));
    }
    Ok(Json(json!({ "rejected": true })))
}

pub(super) async fn list_memories_handler(
    State(state): State<AppState>,
    Query(params): Query<HashMap<String, String>>,
) -> Result<Json<Value>, AppError> {
    let include_archived = params
        .get("includeArchived")
        .map(|v| v == "1" || v == "true")
        .unwrap_or(false);
    let memories = capabilities::list_memories(
        &state.inner.pool,
        params.get("scope").map(String::as_str),
        params.get("ownerId").map(String::as_str),
        params.get("q").map(String::as_str),
        include_archived,
    )
    .await
    .map_err(|e| db_error("list memories", e))?;
    Ok(Json(json!({ "memories": memories })))
}

fn validate_memory_input(input: &capabilities::MemoryInput, creating: bool) -> Result<(), AppError> {
    if creating {
        if input.text.as_deref().map(str::trim).unwrap_or("").is_empty() {
            return Err(AppError::bad_request("INVALID_MEMORY", "缺少 text"));
        }
    }
    if let Some(category) = input.category.as_deref() {
        if !matches!(category, "about_you" | "work" | "how_to") {
            return Err(AppError::bad_request(
                "INVALID_MEMORY",
                "category 只能是 about_you / work / how_to",
            ));
        }
    }
    if let Some(scope) = input.scope.as_deref() {
        if !matches!(scope, "bot" | "group" | "project" | "global") {
            return Err(AppError::bad_request(
                "INVALID_MEMORY",
                "scope 只能是 bot / group / project / global",
            ));
        }
    }
    for value in [input.why.as_deref(), input.how.as_deref()].into_iter().flatten() {
        if value.chars().count() > 300 {
            return Err(AppError::bad_request("INVALID_MEMORY", "why/how 各限 300 字符"));
        }
    }
    Ok(())
}

pub(super) async fn create_memory_handler(
    State(state): State<AppState>,
    Json(payload): Json<Value>,
) -> Result<Response, AppError> {
    let input: capabilities::MemoryInput = parse_input(payload, "INVALID_MEMORY")?;
    validate_memory_input(&input, true)?;
    if input.scope.as_deref() == Some("project")
        && input.owner_id.as_deref().map(str::trim).unwrap_or("").is_empty()
    {
        return Err(AppError::bad_request(
            "INVALID_MEMORY",
            "scope=project 需要提供 ownerId（工作目录绝对路径）",
        ));
    }
    let memory = capabilities::add_memory(&state.inner.pool, &input)
        .await
        .map_err(|e| db_error("add memory", e))?;
    if memory.scope == "project" {
        if let Some(owner) = memory.owner_id.as_deref() {
            capabilities::sync_project_memory_file(&state.inner.pool, owner)
                .await
                .map_err(|message| {
                    AppError::new(
                        StatusCode::INTERNAL_SERVER_ERROR,
                        "PROJECT_MEMORY_SYNC_FAILED",
                        message,
                    )
                })?;
        }
    }
    Ok((StatusCode::CREATED, Json(json!({ "memory": memory }))).into_response())
}

pub(super) async fn update_memory_handler(
    State(state): State<AppState>,
    Path(id): Path<String>,
    Json(payload): Json<Value>,
) -> Result<Json<Value>, AppError> {
    let input: capabilities::MemoryInput = parse_input(payload, "INVALID_MEMORY")?;
    validate_memory_input(&input, false)?;
    let old_owner = capabilities::get_memory(&state.inner.pool, &id)
        .await
        .map_err(|e| db_error("get memory before update", e))?
        .filter(|memory| memory.scope == "project")
        .and_then(|memory| memory.owner_id);
    let memory = capabilities::update_memory(&state.inner.pool, &id, &input)
        .await
        .map_err(|e| db_error("update memory", e))?
        .ok_or_else(|| AppError::not_found("MEMORY_NOT_FOUND", "记忆不存在"))?;
    let mut owners: Vec<String> = Vec::new();
    if let Some(owner) = old_owner {
        owners.push(owner);
    }
    if memory.scope == "project" {
        if let Some(owner) = memory.owner_id.clone() {
            if !owners.contains(&owner) {
                owners.push(owner);
            }
        }
    }
    for owner in owners {
        capabilities::sync_project_memory_file(&state.inner.pool, &owner)
            .await
            .map_err(|message| {
                AppError::new(
                    StatusCode::INTERNAL_SERVER_ERROR,
                    "PROJECT_MEMORY_SYNC_FAILED",
                    message,
                )
            })?;
    }
    Ok(Json(json!({ "memory": memory })))
}

pub(super) async fn delete_memory_handler(
    State(state): State<AppState>,
    Path(id): Path<String>,
) -> Result<Json<Value>, AppError> {
    let old_owner = capabilities::get_memory(&state.inner.pool, &id)
        .await
        .map_err(|e| db_error("get memory before delete", e))?
        .filter(|memory| memory.scope == "project")
        .and_then(|memory| memory.owner_id);
    let deleted = capabilities::delete_memory(&state.inner.pool, &id)
        .await
        .map_err(|e| db_error("delete memory", e))?;
    if !deleted {
        return Err(AppError::not_found("MEMORY_NOT_FOUND", "记忆不存在"));
    }
    if let Some(owner) = old_owner {
        capabilities::sync_project_memory_file(&state.inner.pool, &owner)
            .await
            .map_err(|message| {
                AppError::new(
                    StatusCode::INTERNAL_SERVER_ERROR,
                    "PROJECT_MEMORY_SYNC_FAILED",
                    message,
                )
            })?;
    }
    Ok(Json(json!({ "deleted": true })))
}

pub(super) async fn list_knowledge_handler(
    State(state): State<AppState>,
    Query(params): Query<HashMap<String, String>>,
) -> Result<Json<Value>, AppError> {
    let items = capabilities::list_knowledge(
        &state.inner.pool,
        params.get("scope").map(String::as_str),
        params.get("ownerId").map(String::as_str),
        params.get("q").map(String::as_str),
    )
    .await
    .map_err(|e| db_error("list knowledge", e))?;
    Ok(Json(json!({ "knowledge": items })))
}

pub(super) async fn create_knowledge_handler(
    State(state): State<AppState>,
    Json(payload): Json<Value>,
) -> Result<Response, AppError> {
    let input: capabilities::KnowledgeInput = parse_input(payload, "INVALID_KNOWLEDGE")?;
    let title = input.title.as_deref().map(str::trim).unwrap_or("");
    if title.is_empty() || title.chars().count() > 200 {
        return Err(AppError::bad_request(
            "INVALID_KNOWLEDGE",
            "知识标题应为 1–200 个字符",
        ));
    }
    if input.content.is_none() {
        return Err(AppError::bad_request("INVALID_KNOWLEDGE", "缺少 content"));
    }
    let item = capabilities::create_knowledge(&state.inner.pool, &input)
        .await
        .map_err(|e| db_error("create knowledge", e))?;
    Ok((StatusCode::CREATED, Json(json!({ "item": item }))).into_response())
}

pub(super) async fn get_knowledge_handler(
    State(state): State<AppState>,
    Path(id): Path<String>,
) -> Result<Json<Value>, AppError> {
    let item = capabilities::get_knowledge(&state.inner.pool, &id)
        .await
        .map_err(|e| db_error("get knowledge", e))?
        .ok_or_else(|| AppError::not_found("KNOWLEDGE_NOT_FOUND", "知识条目不存在"))?;
    Ok(Json(json!({ "item": item })))
}

pub(super) async fn update_knowledge_handler(
    State(state): State<AppState>,
    Path(id): Path<String>,
    Json(payload): Json<Value>,
) -> Result<Json<Value>, AppError> {
    let input: capabilities::KnowledgeInput = parse_input(payload, "INVALID_KNOWLEDGE")?;
    if let Some(title) = input.title.as_deref() {
        if title.trim().is_empty() || title.chars().count() > 200 {
            return Err(AppError::bad_request(
                "INVALID_KNOWLEDGE",
                "知识标题应为 1–200 个字符",
            ));
        }
    }
    let item = capabilities::update_knowledge(&state.inner.pool, &id, &input)
        .await
        .map_err(|e| db_error("update knowledge", e))?
        .ok_or_else(|| AppError::not_found("KNOWLEDGE_NOT_FOUND", "知识条目不存在"))?;
    Ok(Json(json!({ "item": item })))
}

pub(super) async fn delete_knowledge_handler(
    State(state): State<AppState>,
    Path(id): Path<String>,
) -> Result<Json<Value>, AppError> {
    let deleted = capabilities::delete_knowledge(&state.inner.pool, &id)
        .await
        .map_err(|e| db_error("delete knowledge", e))?;
    if !deleted {
        return Err(AppError::not_found("KNOWLEDGE_NOT_FOUND", "知识条目不存在"));
    }
    Ok(Json(json!({ "deleted": true })))
}

pub(super) async fn list_mcp_servers_handler(
    State(state): State<AppState>,
) -> Result<Json<Value>, AppError> {
    let servers = capabilities::list_mcp_servers(&state.inner.pool)
        .await
        .map_err(|e| db_error("list mcp servers", e))?;
    Ok(Json(json!({ "servers": servers })))
}

pub(super) async fn create_mcp_server_handler(
    State(state): State<AppState>,
    Json(payload): Json<Value>,
) -> Result<Response, AppError> {
    let input: capabilities::McpServerInput = parse_input(payload, "INVALID_MCP_SERVER")?;
    let name = input.name.as_deref().map(str::trim).unwrap_or("");
    if name.is_empty() || name.chars().count() > 80 {
        return Err(AppError::bad_request(
            "INVALID_MCP_SERVER",
            "MCP server 名称应为 1–80 个字符",
        ));
    }
    let transport = input.transport.as_deref().unwrap_or("stdio");
    let remote = matches!(transport, "http" | "remote" | "sse");
    if remote {
        if input.url.as_deref().map(str::trim).unwrap_or("").is_empty() {
            return Err(AppError::bad_request("INVALID_MCP_SERVER", "remote MCP 缺少 url"));
        }
    } else if input.command.as_deref().map(str::trim).unwrap_or("").is_empty() {
        return Err(AppError::bad_request("INVALID_MCP_SERVER", "缺少 command"));
    }
    let server = capabilities::create_mcp_server(&state.inner.pool, &input)
        .await
        .map_err(|e| db_error("create mcp server", e))?;
    Ok((StatusCode::CREATED, Json(json!({ "server": server }))).into_response())
}

pub(super) async fn get_mcp_server_handler(
    State(state): State<AppState>,
    Path(id): Path<String>,
) -> Result<Json<Value>, AppError> {
    let server = capabilities::get_mcp_server(&state.inner.pool, &id)
        .await
        .map_err(|e| db_error("get mcp server", e))?
        .ok_or_else(|| AppError::not_found("MCP_SERVER_NOT_FOUND", "MCP server 不存在"))?;
    Ok(Json(json!({ "server": server })))
}

pub(super) async fn update_mcp_server_handler(
    State(state): State<AppState>,
    Path(id): Path<String>,
    Json(payload): Json<Value>,
) -> Result<Json<Value>, AppError> {
    let input: capabilities::McpServerInput = parse_input(payload, "INVALID_MCP_SERVER")?;
    if let Some(name) = input.name.as_deref() {
        if name.trim().is_empty() || name.chars().count() > 80 {
            return Err(AppError::bad_request(
                "INVALID_MCP_SERVER",
                "MCP server 名称应为 1–80 个字符",
            ));
        }
    }
    if let Some(command) = input.command.as_deref() {
        if command.trim().is_empty() {
            return Err(AppError::bad_request("INVALID_MCP_SERVER", "command 不能为空"));
        }
    }
    let server = capabilities::update_mcp_server(&state.inner.pool, &id, &input)
        .await
        .map_err(|e| db_error("update mcp server", e))?
        .ok_or_else(|| AppError::not_found("MCP_SERVER_NOT_FOUND", "MCP server 不存在"))?;
    Ok(Json(json!({ "server": server })))
}

pub(super) async fn delete_mcp_server_handler(
    State(state): State<AppState>,
    Path(id): Path<String>,
) -> Result<Json<Value>, AppError> {
    let deleted = capabilities::delete_mcp_server(&state.inner.pool, &id)
        .await
        .map_err(|e| db_error("delete mcp server", e))?;
    if !deleted {
        return Err(AppError::not_found("MCP_SERVER_NOT_FOUND", "MCP server 不存在"));
    }
    Ok(Json(json!({ "deleted": true })))
}

pub(super) async fn list_mcp_tools_handler(
    State(state): State<AppState>,
    Path(id): Path<String>,
) -> Result<Json<Value>, AppError> {
    let server = capabilities::get_mcp_server(&state.inner.pool, &id)
        .await
        .map_err(|e| db_error("get mcp server", e))?
        .ok_or_else(|| AppError::not_found("MCP_SERVER_NOT_FOUND", "MCP server 不存在"))?;
    let tools = mcp::list_tools(&server).await.map_err(|message| {
        AppError::new(StatusCode::BAD_GATEWAY, "MCP_DISCOVERY_FAILED", message)
    })?;
    let list: Vec<Value> = tools
        .into_iter()
        .map(|tool| {
            json!({
                "name": tool.name,
                "fullName": mcp::tool_full_name(&server.id, &tool.name),
                "description": tool.description,
                "inputSchema": tool.input_schema,
                "readOnlyHint": tool.read_only,
            })
        })
        .collect();
    Ok(Json(json!({ "tools": list })))
}
