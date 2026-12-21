//! Memory, knowledge, skills, routines, and todo tool handlers.

use super::*;

pub(super) async fn execute(
    name: &str,
    obj: &serde_json::Map<String, Value>,
    args: &Value,
    _notes_dir: &Path,
    ctx: &ToolContext,
) -> Result<Value, Error> {
    match name {
        "memory_add" => {
            reject_unknown_args(obj, &["text", "category", "why", "how", "scope", "owner_id"])?;
            let text = string_arg(args, "text")
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .ok_or_else(|| tool_error("INVALID_TOOL_ARGS", "缺少 text", true))?;
            let category = string_arg(args, "category").unwrap_or("work");
            if !matches!(category, "about_you" | "work" | "how_to") {
                return Err(tool_error(
                    "INVALID_TOOL_ARGS",
                    "category 只能是 about_you / work / how_to",
                    true,
                ));
            }
            let why = string_arg(args, "why").unwrap_or("");
            let how = string_arg(args, "how").unwrap_or("");
            if why.chars().count() > 300 || how.chars().count() > 300 {
                return Err(tool_error("INVALID_TOOL_ARGS", "why/how 各限 300 字符", true));
            }
            let group = ctx.group_id.clone();
            let bot = ctx.bot_id.clone();
            let default_scope = if group.is_some() { "group" } else { "bot" };
            let scope = string_arg(args, "scope").unwrap_or(default_scope).to_string();
            let owner_id = string_arg(args, "owner_id")
                .map(str::to_string)
                .or_else(|| {
                    if scope == "group" {
                        group.clone()
                    } else if scope == "bot" {
                        bot.clone()
                    } else if scope == "project" {
                        Some(ctx.workdir.to_string_lossy().to_string())
                    } else {
                        None
                    }
                });
            let memory = capabilities::add_memory(
                &ctx.pool,
                &capabilities::MemoryInput {
                    scope: Some(scope),
                    owner_id,
                    category: Some(category.to_string()),
                    text: Some(text.to_string()),
                    why: Some(why.to_string()),
                    how: Some(how.to_string()),
                    source: Some(format!("session:{}", ctx.session_id)),
                    archived: None,
                },
            )
            .await
            .map_err(db_err)?;
            if memory.scope == "project" {
                if let Some(owner) = memory.owner_id.as_deref() {
                    capabilities::sync_project_memory_file(&ctx.pool, owner)
                        .await
                        .map_err(|message| {
                            tool_error("PROJECT_MEMORY_SYNC_FAILED", message, false)
                        })?;
                }
            }
            Ok(json!({"ok": true, "memory": memory}))
        }
        "memory_update" => {
            reject_unknown_args(obj, &["id", "category", "text", "why", "how", "archived"])?;
            let id = string_arg(args, "id")
                .ok_or_else(|| tool_error("INVALID_TOOL_ARGS", "缺少 id", true))?;
            if let Some(category) = string_arg(args, "category") {
                if !matches!(category, "about_you" | "work" | "how_to") {
                    return Err(tool_error(
                        "INVALID_TOOL_ARGS",
                        "category 只能是 about_you / work / how_to",
                        true,
                    ));
                }
            }
            let old_owner = capabilities::get_memory(&ctx.pool, id)
                .await
                .map_err(db_err)?
                .filter(|memory| memory.scope == "project")
                .and_then(|memory| memory.owner_id);
            let updated = capabilities::update_memory(
                &ctx.pool,
                id,
                &capabilities::MemoryInput {
                    category: string_arg(args, "category").map(str::to_string),
                    text: string_arg(args, "text").map(str::to_string),
                    why: string_arg(args, "why").map(str::to_string),
                    how: string_arg(args, "how").map(str::to_string),
                    archived: bool_arg(args, "archived"),
                    ..Default::default()
                },
            )
            .await
            .map_err(db_err)?;
            let memory = updated.ok_or_else(|| tool_error("MEMORY_NOT_FOUND", "记忆不存在", false))?;
            let mut owners = Vec::new();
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
                capabilities::sync_project_memory_file(&ctx.pool, &owner)
                    .await
                    .map_err(|message| {
                        tool_error("PROJECT_MEMORY_SYNC_FAILED", message, false)
                    })?;
            }
            Ok(json!({"ok": true, "memory": memory}))
        }
        "memory_remove" => {
            reject_unknown_args(obj, &["id"])?;
            let id = string_arg(args, "id")
                .ok_or_else(|| tool_error("INVALID_TOOL_ARGS", "缺少 id", true))?;
            let old_owner = capabilities::get_memory(&ctx.pool, id)
                .await
                .map_err(db_err)?
                .filter(|memory| memory.scope == "project")
                .and_then(|memory| memory.owner_id);
            let removed = capabilities::delete_memory(&ctx.pool, id)
                .await
                .map_err(db_err)?;
            if let Some(owner) = old_owner {
                capabilities::sync_project_memory_file(&ctx.pool, &owner)
                    .await
                    .map_err(|message| {
                        tool_error("PROJECT_MEMORY_SYNC_FAILED", message, false)
                    })?;
            }
            Ok(json!({"ok": removed, "id": id}))
        }
        "memory_search" => {
            reject_unknown_args(obj, &["query", "category", "limit"])?;
            let query = string_arg(args, "query").unwrap_or("");
            let limit = int_arg(args, "limit").unwrap_or(20).clamp(1, 100);
            let (scope, owner) = if ctx.group_id.is_some() {
                (Some("group"), ctx.group_id.clone())
            } else {
                (Some("bot"), ctx.bot_id.clone())
            };
            let mut memories = capabilities::search_memories(&ctx.pool, query, scope, owner.as_deref(), limit)
                .await
                .map_err(db_err)?;
            if let Some(category) = string_arg(args, "category") {
                memories.retain(|memory| memory.category == category);
            }
            Ok(json!({"ok": true, "memories": memories}))
        }
        "memory_get" => {
            reject_unknown_args(obj, &["id"])?;
            let id = string_arg(args, "id")
                .ok_or_else(|| tool_error("INVALID_TOOL_ARGS", "缺少 id", true))?;
            capabilities::get_memory(&ctx.pool, id)
                .await
                .map_err(db_err)?
                .map(|memory| json!({"ok": true, "memory": memory}))
                .ok_or_else(|| tool_error("MEMORY_NOT_FOUND", "记忆不存在", false))
        }
        "knowledge_search" => {
            reject_unknown_args(obj, &["query", "scope"])?;
            let query = string_arg(args, "query").unwrap_or("");
            let scope = string_arg(args, "scope").unwrap_or(if ctx.group_id.is_some() {
                "group"
            } else {
                "bot"
            });
            let owner = if scope == "group" {
                ctx.group_id.as_deref()
            } else {
                ctx.bot_id.as_deref()
            };
            let items = crate::advanced::semantic_knowledge_search(
                &ctx.pool,
                query,
                Some(scope),
                owner,
                20,
            )
            .await
            .map_err(db_err)?;
            let summary: Vec<Value> = items
                .into_iter()
                .map(|item| {
                    json!({
                        "id": item.id,
                        "title": item.title,
                        "tags": item.tags,
                        "snippet": truncate_text(item.content.trim(), 500)
                    })
                })
                .collect();
            Ok(json!({"ok": true, "items": summary}))
        }
        "knowledge_read" => {
            reject_unknown_args(obj, &["id"])?;
            let id = string_arg(args, "id")
                .ok_or_else(|| tool_error("INVALID_TOOL_ARGS", "缺少 id", true))?;
            capabilities::get_knowledge(&ctx.pool, id)
                .await
                .map_err(db_err)?
                .map(|item| json!({"ok": true, "item": item}))
                .ok_or_else(|| tool_error("KNOWLEDGE_NOT_FOUND", "知识条目不存在", false))
        }
        "knowledge_create" => {
            reject_unknown_args(obj, &["title", "content", "tags", "scope"])?;
            let title = string_arg(args, "title")
                .filter(|s| !s.trim().is_empty())
                .ok_or_else(|| tool_error("INVALID_TOOL_ARGS", "缺少 title", true))?;
            let content = string_arg(args, "content")
                .ok_or_else(|| tool_error("INVALID_TOOL_ARGS", "缺少 content", true))?;
            let scope = string_arg(args, "scope").unwrap_or(if ctx.group_id.is_some() {
                "group"
            } else {
                "bot"
            });
            let owner = if scope == "group" {
                ctx.group_id.clone()
            } else if scope == "bot" {
                ctx.bot_id.clone()
            } else {
                None
            };
            let item = capabilities::create_knowledge(
                &ctx.pool,
                &capabilities::KnowledgeInput {
                    scope: Some(scope.to_string()),
                    owner_id: owner,
                    title: Some(title.to_string()),
                    content: Some(content.to_string()),
                    tags: string_arg(args, "tags").map(str::to_string),
                },
            )
            .await
            .map_err(db_err)?;
            Ok(json!({"ok": true, "item": item}))
        }
        "knowledge_update" => {
            reject_unknown_args(obj, &["id", "title", "content", "tags"])?;
            let id = string_arg(args, "id")
                .ok_or_else(|| tool_error("INVALID_TOOL_ARGS", "缺少 id", true))?;
            capabilities::update_knowledge(
                &ctx.pool,
                id,
                &capabilities::KnowledgeInput {
                    title: string_arg(args, "title").map(str::to_string),
                    content: string_arg(args, "content").map(str::to_string),
                    tags: string_arg(args, "tags").map(str::to_string),
                    ..Default::default()
                },
            )
            .await
            .map_err(db_err)?
            .map(|item| json!({"ok": true, "item": item}))
            .ok_or_else(|| tool_error("KNOWLEDGE_NOT_FOUND", "知识条目不存在", false))
        }
        "knowledge_delete" => {
            reject_unknown_args(obj, &["id"])?;
            let id = string_arg(args, "id")
                .ok_or_else(|| tool_error("INVALID_TOOL_ARGS", "缺少 id", true))?;
            let removed = capabilities::delete_knowledge(&ctx.pool, id)
                .await
                .map_err(db_err)?;
            Ok(json!({"ok": removed, "id": id}))
        }
        "skill_list" => {
            reject_unknown_args(obj, &[])?;
            let skills = capabilities::list_skills(&ctx.pool).await.map_err(db_err)?;
            let list: Vec<Value> = skills
                .into_iter()
                .filter(|skill| skill.enabled)
                .map(|skill| {
                    json!({
                        "id": skill.id,
                        "name": skill.name,
                        "description": skill.description
                    })
                })
                .collect();
            Ok(json!({"ok": true, "skills": list}))
        }
        "skill_read" => {
            reject_unknown_args(obj, &["name"])?;
            let name = string_arg(args, "name")
                .ok_or_else(|| tool_error("INVALID_TOOL_ARGS", "缺少 name", true))?;
            capabilities::get_skill(&ctx.pool, name)
                .await
                .map_err(db_err)?
                .map(|skill| {
                    json!({
                        "ok": true,
                        "skill": {
                            "id": skill.id,
                            "name": skill.name,
                            "description": skill.description,
                            "content": truncate_text(&skill.content, 100_000),
                            "enabled": skill.enabled
                        }
                    })
                })
                .ok_or_else(|| tool_error("SKILL_NOT_FOUND", "技能不存在", false))
        }
        "skill_propose" => {
            reject_unknown_args(obj, &["name", "description", "content"])?;
            let content = string_arg(args, "content")
                .filter(|s| !s.trim().is_empty())
                .ok_or_else(|| tool_error("INVALID_TOOL_ARGS", "缺少 content", true))?;
            let result = capabilities::propose_skill(
                &ctx.pool,
                ctx.bot_id.as_deref(),
                &capabilities::SkillInput {
                    name: string_arg(args, "name").map(str::to_string),
                    description: string_arg(args, "description").map(str::to_string),
                    content: Some(content.to_string()),
                    source: Some("agent_proposal".into()),
                    enabled: Some(false),
                },
            )
            .await
            .map_err(db_err)?;
            Ok(json!({"ok": true, "proposal": result}))
        }
        "routine_query" => {
            reject_unknown_args(obj, &["id"])?;
            if let Some(id) = string_arg(args, "id") {
                let routine = capabilities::get_routine(&ctx.pool, id)
                    .await
                    .map_err(db_err)?
                    .ok_or_else(|| tool_error("ROUTINE_NOT_FOUND", "例行任务不存在", false))?;
                let runs = capabilities::list_routine_runs(&ctx.pool, id)
                    .await
                    .map_err(db_err)?;
                Ok(json!({"ok": true, "routine": routine, "runs": runs}))
            } else {
                let routines = capabilities::list_routines(&ctx.pool).await.map_err(db_err)?;
                let filtered: Vec<_> = routines
                    .into_iter()
                    .filter(|routine| {
                        if ctx.group_id.is_some() {
                            routine.group_id == ctx.group_id
                        } else {
                            routine.bot_id == ctx.bot_id
                        }
                    })
                    .collect();
                Ok(json!({"ok": true, "routines": filtered}))
            }
        }
        "routine_propose" => {
            reject_unknown_args(obj, &["title", "prompt", "schedule"])?;
            let title = string_arg(args, "title")
                .filter(|s| !s.trim().is_empty())
                .ok_or_else(|| tool_error("INVALID_TOOL_ARGS", "缺少 title", true))?;
            let prompt = string_arg(args, "prompt")
                .filter(|s| !s.trim().is_empty())
                .ok_or_else(|| tool_error("INVALID_TOOL_ARGS", "缺少 prompt", true))?;
            let schedule = string_arg(args, "schedule")
                .filter(|s| !s.trim().is_empty())
                .ok_or_else(|| tool_error("INVALID_TOOL_ARGS", "缺少 schedule", true))?;
            let routine = capabilities::create_routine(
                &ctx.pool,
                &capabilities::RoutineInput {
                    bot_id: ctx.bot_id.clone(),
                    group_id: ctx.group_id.clone(),
                    title: Some(title.to_string()),
                    prompt: Some(prompt.to_string()),
                    schedule: Some(schedule.to_string()),
                    timezone: Some("local".into()),
                    enabled: Some(false),
                    ..Default::default()
                },
            )
            .await
            .map_err(|message| tool_error("INVALID_ROUTINE", message, true))?;
            Ok(json!({"ok": true, "routine": routine, "message": "例行任务已创建为停用状态，等待用户确认启用"}))
        }
        "personal_todo" => {
            reject_unknown_args(obj, &["title", "due"])?;
            let title = string_arg(args, "title")
                .filter(|s| !s.trim().is_empty())
                .ok_or_else(|| tool_error("INVALID_TOOL_ARGS", "缺少 title", true))?;
            let todo = capabilities::add_todo(
                &ctx.pool,
                Some(&ctx.session_id),
                ctx.bot_id.as_deref(),
                title,
                string_arg(args, "due"),
            )
            .await
            .map_err(db_err)?;
            Ok(json!({"ok": true, "todo": todo}))
        }
        "todo_list" => {
            reject_unknown_args(obj, &[])?;
            let todos = capabilities::list_todos(
                &ctx.pool,
                Some(&ctx.session_id),
                ctx.bot_id.as_deref(),
            )
            .await
            .map_err(db_err)?;
            Ok(json!({"ok": true, "todos": todos}))
        }
        "todo_update" => {
            reject_unknown_args(obj, &["id", "title", "status", "due", "notes"])?;
            if let Some(id) = string_arg(args, "id") {
                let todo = capabilities::update_todo(
                    &ctx.pool,
                    id,
                    string_arg(args, "status"),
                    string_arg(args, "notes"),
                )
                .await
                .map_err(db_err)?
                .ok_or_else(|| tool_error("TODO_NOT_FOUND", "待办不存在", false))?;
                Ok(json!({"ok": true, "todo": todo}))
            } else {
                let title = string_arg(args, "title")
                    .filter(|s| !s.trim().is_empty())
                    .ok_or_else(|| tool_error("INVALID_TOOL_ARGS", "缺少 id 或 title", true))?;
                let todo = capabilities::add_todo(
                    &ctx.pool,
                    Some(&ctx.session_id),
                    ctx.bot_id.as_deref(),
                    title,
                    string_arg(args, "due"),
                )
                .await
                .map_err(db_err)?;
                if let Some(status) = string_arg(args, "status") {
                    if let Some(id) = todo.get("id").and_then(Value::as_str) {
                        let _ = capabilities::update_todo(&ctx.pool, id, Some(status), None).await;
                    }
                }
                Ok(json!({"ok": true, "todo": todo}))
            }
        }
        _ => Err(tool_error(
            "INTERNAL_ERROR",
            format!("工具未分配到记忆/知识/技能/例行/待办模块: {name}"),
            false,
        )),
    }
}
