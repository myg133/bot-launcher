//! Memory management and skill execution tools.

use super::*;

pub(super) async fn execute(
    def: &ToolDef,
    args: &Value,
    ctx: &ToolContext,
    obj: &serde_json::Map<String, Value>,
) -> Result<Value, Error> {
    let reject = |allowed: &[&str]| crate::tools::reject_unknown_args(obj, allowed);
    match def.name.as_str() {
        "memory_link" => {
            reject(&["fromId", "toId", "relation"])?;
            let from_id = crate::tools::string_arg(args, "fromId")
                .ok_or_else(|| tool_string_error("INVALID_TOOL_ARGS", "缺少 fromId"))?;
            let to_id = crate::tools::string_arg(args, "toId")
                .ok_or_else(|| tool_string_error("INVALID_TOOL_ARGS", "缺少 toId"))?;
            let relation = crate::tools::string_arg(args, "relation").unwrap_or("related");
            link_memories(&ctx.pool, from_id, to_id, relation)
                .await
                .map_err(|e| tool_string_error("MEMORY_LINK_FAILED", e))
        }
        "memory_relations" => {
            reject(&["memoryId"])?;
            let id = crate::tools::string_arg(args, "memoryId");
            let relations = list_memory_relations(&ctx.pool, id)
                .await
                .map_err(db_err)?;
            Ok(json!({"ok": true, "relations": relations}))
        }
        "memory_merge" => {
            reject(&["id", "otherId"])?;
            let id = crate::tools::string_arg(args, "id")
                .ok_or_else(|| tool_string_error("INVALID_TOOL_ARGS", "缺少 id"))?;
            let other_id = crate::tools::string_arg(args, "otherId")
                .ok_or_else(|| tool_string_error("INVALID_TOOL_ARGS", "缺少 otherId"))?;
            let keep = crate::capabilities::get_memory(&ctx.pool, id)
                .await
                .map_err(db_err)?
                .ok_or_else(|| tool_string_error("MEMORY_NOT_FOUND", "记忆不存在"))?;
            let other = crate::capabilities::get_memory(&ctx.pool, other_id)
                .await
                .map_err(db_err)?
                .ok_or_else(|| tool_string_error("MEMORY_NOT_FOUND", "待合并记忆不存在"))?;
            let now = crate::iso_now();
            let why = format!("{}；{}", keep.why.trim(), other.why.trim()).trim_matches('；').to_string();
            let how = format!("{}；{}", keep.how.trim(), other.how.trim()).trim_matches('；').to_string();
            sqlx::query("UPDATE memories SET why=?, how=?, updated_at=? WHERE id=?")
                .bind(&why)
                .bind(&how)
                .bind(&now)
                .bind(id)
                .execute(&ctx.pool)
                .await
                .map_err(db_err)?;
            sqlx::query("UPDATE memories SET archived=1, updated_at=? WHERE id=?")
                .bind(&now)
                .bind(other_id)
                .execute(&ctx.pool)
                .await
                .map_err(db_err)?;
            let _ = sqlx::query("UPDATE memory_relations SET to_id=? WHERE to_id=?")
                .bind(id)
                .bind(other_id)
                .execute(&ctx.pool)
                .await;
            Ok(json!({"ok": true, "keptId": id, "archivedId": other_id, "why": why, "how": how}))
        }
        "memory_extract" => {
            reject(&["text", "persist"])?;
            let text = crate::tools::string_arg(args, "text")
                .filter(|v| !v.trim().is_empty())
                .ok_or_else(|| tool_string_error("INVALID_TOOL_ARGS", "缺少 text"))?;
            let candidates = extract_memory_candidates(text).await;
            let persist = crate::tools::bool_arg(args, "persist").unwrap_or(false);
            let mut stored = Vec::new();
            if persist {
                for candidate in &candidates {
                    let memory_text = candidate.get("text").and_then(Value::as_str).unwrap_or("");
                    if memory_text.trim().is_empty() {
                        continue;
                    }
                    let input = crate::capabilities::MemoryInput {
                        scope: Some("bot".into()),
                        owner_id: ctx.bot_id.clone(),
                        category: candidate.get("category").and_then(Value::as_str).map(str::to_string),
                        text: Some(memory_text.to_string()),
                        source: Some("memory_extract".into()),
                        ..Default::default()
                    };
                    if let Ok(memory) = crate::capabilities::add_memory(&ctx.pool, &input).await {
                        stored.push(memory);
                    }
                }
            }
            Ok(json!({"ok": true, "candidates": candidates, "stored": stored}))
        }
        "memory_sync_project" => {
            reject(&["workdir"])?;
            let workdir = crate::tools::string_arg(args, "workdir")
                .map(str::to_string)
                .unwrap_or_else(|| ctx.workdir.to_string_lossy().to_string());
            let result = sync_project_memories_from_file(&ctx.pool, &workdir)
                .await
                .map_err(|e| tool_string_error("PROJECT_MEMORY_SYNC_FAILED", e))?;
            Ok(result)
        }
        "skill_run" => {
            reject(&["skillId", "input", "env"])?;
            let skill_id = crate::tools::string_arg(args, "skillId")
                .ok_or_else(|| tool_string_error("INVALID_TOOL_ARGS", "缺少 skillId"))?;
            let input = crate::tools::string_arg(args, "input");
            let env = args.get("env");
            run_skill(&ctx.pool, &ctx.data_dir, &ctx.sandbox, skill_id, input, env)
                .await
                .map_err(|e| tool_string_error("SKILL_RUN_FAILED", e))
        }
        other => Err(crate::tools::tool_error(
            "TOOL_NOT_REGISTERED",
            format!("平台未注册工具 {other}"),
            false,
        )),
    }
}
