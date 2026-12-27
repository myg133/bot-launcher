//! Memory enhancements, project memory sync, and semantic knowledge search.

use super::*;

// ─────────────────────────── Memory enhancements ───────────────────────────

pub(super) async fn memory_rows(
    pool: &SqlitePool,
    scope: Option<&str>,
    owner_id: Option<&str>,
) -> Result<Vec<crate::capabilities::MemoryRow>, sqlx::Error> {
    let scope = scope.unwrap_or("");
    let owner = owner_id.unwrap_or("");
    let rows = sqlx::query(
        "SELECT * FROM memories WHERE archived = 0 \
         AND (? = '' OR scope = ?) AND (? = '' OR owner_id = ?) \
         ORDER BY created_at DESC LIMIT 1000",
    )
    .bind(scope)
    .bind(scope)
    .bind(owner)
    .bind(owner)
    .fetch_all(pool)
    .await?;
    Ok(rows
        .iter()
        .filter_map(|row| {
            let archived: i64 = row.try_get("archived").ok()?;
            Some(crate::capabilities::MemoryRow {
                id: row.try_get("id").ok()?,
                scope: row.try_get("scope").ok()?,
                owner_id: row.try_get("owner_id").ok().flatten(),
                category: row.try_get("category").ok()?,
                text: row.try_get("text").ok()?,
                why: row.try_get("why").ok()?,
                how: row.try_get("how").ok()?,
                source: row.try_get("source").ok().flatten(),
                archived: archived != 0,
                created_at: row.try_get("created_at").ok()?,
                updated_at: row.try_get("updated_at").ok()?,
            })
        })
        .collect())
}

pub(super) fn token_overlap(a: &str, b: &str) -> f32 {
    let tokens = |text: &str| -> std::collections::HashSet<String> {
        text.to_lowercase()
            .split(|c: char| !c.is_alphanumeric() && !('\u{4e00}'..='\u{9fff}').contains(&c))
            .filter(|t| !t.is_empty())
            .map(str::to_string)
            .collect()
    };
    let left = tokens(a);
    let right = tokens(b);
    if left.is_empty() || right.is_empty() {
        return 0.0;
    }
    let common = left.intersection(&right).count();
    common as f32 / left.union(&right).count() as f32
}

pub async fn semantic_memory_search(
    pool: &SqlitePool,
    query: &str,
    scope: Option<&str>,
    owner_id: Option<&str>,
    limit: usize,
) -> Result<Vec<(crate::capabilities::MemoryRow, f32)>, sqlx::Error> {
    let rows = memory_rows(pool, scope, owner_id).await?;
    let query_vec = local_embedding(query);
    let query_lower = query.to_lowercase();
    let mut scored: Vec<(crate::capabilities::MemoryRow, f32)> = rows
        .into_iter()
        .map(|row| {
            let text = format!("{} {} {}", row.text, row.why, row.how);
            let cosine = cosine_similarity(&query_vec, &local_embedding(&text));
            let overlap = token_overlap(query, &text);
            let keyword_bonus = if !query_lower.trim().is_empty()
                && text.to_lowercase().contains(&query_lower)
            {
                0.3
            } else {
                0.0
            };
            (row, cosine + overlap * 0.5 + keyword_bonus)
        })
        .collect();
    scored.sort_by(|a, b| b.1.partial_cmp(&a.1).unwrap_or(std::cmp::Ordering::Equal));
    scored.truncate(limit.clamp(1, 100));
    Ok(scored)
}

pub(super) async fn memory_conflicts(
    pool: &SqlitePool,
    scope: &str,
    owner_id: Option<&str>,
    category: &str,
    text: &str,
) -> Result<Vec<Value>, sqlx::Error> {
    let rows = memory_rows(pool, Some(scope), owner_id).await?;
    let mut conflicts = Vec::new();
    for row in rows {
        if row.category != category || row.text.trim() == text.trim() {
            continue;
        }
        let similarity = cosine_similarity(&local_embedding(&row.text), &local_embedding(text));
        let overlap = token_overlap(&row.text, text);
        if similarity >= 0.72 || overlap >= 0.6 {
            conflicts.push(json!({
                "id": row.id,
                "text": row.text,
                "category": row.category,
                "similarity": (similarity * 1000.0).round() / 1000.0,
                "tokenOverlap": (overlap * 1000.0).round() / 1000.0,
            }));
        }
    }
    Ok(conflicts)
}

pub async fn link_memories(
    pool: &SqlitePool,
    from_id: &str,
    to_id: &str,
    relation: &str,
) -> Result<Value, String> {
    let exists: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM memories WHERE id IN (?, ?) AND archived = 0",
    )
    .bind(from_id)
    .bind(to_id)
    .fetch_one(pool)
    .await
    .map_err(|e| e.to_string())?;
    if exists < 2 {
        return Err("关联的记忆不存在".into());
    }
    let id = new_id("mrel");
    sqlx::query(
        "INSERT OR IGNORE INTO memory_relations(id, from_id, to_id, relation, created_at) \
         VALUES(?,?,?,?,?)",
    )
    .bind(&id)
    .bind(from_id)
    .bind(to_id)
    .bind(relation)
    .bind(crate::iso_now())
    .execute(pool)
    .await
    .map_err(|e| e.to_string())?;
    Ok(json!({"ok": true, "id": id, "fromId": from_id, "toId": to_id, "relation": relation}))
}

pub(super) async fn list_memory_relations(pool: &SqlitePool, memory_id: Option<&str>) -> Result<Vec<Value>, sqlx::Error> {
    let id = memory_id.unwrap_or("");
    let rows = sqlx::query(
        "SELECT * FROM memory_relations WHERE (? = '' OR from_id = ? OR to_id = ?) \
         ORDER BY created_at DESC LIMIT 500",
    )
    .bind(id)
    .bind(id)
    .bind(id)
    .fetch_all(pool)
    .await?;
    Ok(rows
        .iter()
        .map(|row| {
            json!({
                "id": row.try_get::<String, _>("id").unwrap_or_default(),
                "fromId": row.try_get::<String, _>("from_id").unwrap_or_default(),
                "toId": row.try_get::<String, _>("to_id").unwrap_or_default(),
                "relation": row.try_get::<String, _>("relation").unwrap_or_default(),
                "createdAt": row.try_get::<String, _>("created_at").unwrap_or_default(),
            })
        })
        .collect())
}

pub(super) async fn extract_memory_candidates(text: &str) -> Vec<Value> {
    if let Ok(command) = std::env::var("BOT_LAUNCHER_MEMORY_EXTRACT_COMMAND") {
        if !command.trim().is_empty() {
            if let Ok(launch) = crate::platform::default_shell_launch(&command) {
                if let Ok(mut child) = tokio::process::Command::new(&launch.program)
                    .args(&launch.args)
                    .stdin(std::process::Stdio::piped())
                    .stdout(std::process::Stdio::piped())
                    .stderr(std::process::Stdio::null())
                    .spawn()
                {
                    if let Some(mut stdin) = child.stdin.take() {
                        use tokio::io::AsyncWriteExt;
                        let _ = stdin.write_all(text.as_bytes()).await;
                    }
                    if let Ok(Ok(output)) =
                        tokio::time::timeout(Duration::from_secs(10), child.wait_with_output()).await
                    {
                        if output.status.success() {
                            if let Ok(parsed) = serde_json::from_slice::<Value>(&output.stdout) {
                                let items = parsed.as_array().cloned().or_else(|| {
                                    parsed.get("memories").and_then(Value::as_array).cloned()
                                });
                                if let Some(items) = items {
                                    return items;
                                }
                            }
                        }
                    }
                }
            }
        }
    }
    crate::memory_ext::extract_candidates(text)
        .into_iter()
        .map(|candidate| {
            let lower = candidate.to_lowercase();
            let category = if lower.contains("偏好") || lower.contains("喜欢") || lower.contains("prefer") {
                "about_you"
            } else if lower.contains("做法") || lower.contains("步骤") || lower.contains("how") {
                "how_to"
            } else {
                "work"
            };
            json!({"text": candidate, "category": category, "source": "local"})
        })
        .collect()
}

pub(super) async fn search_memories_handler(
    State(state): State<AppState>,
    Query(params): Query<HashMap<String, String>>,
) -> Result<Json<Value>, AppError> {
    let query = params.get("q").cloned().unwrap_or_default();
    let scope = params.get("scope").map(String::as_str);
    let owner = params.get("ownerId").map(String::as_str);
    let limit = params
        .get("limit")
        .and_then(|v| v.parse::<usize>().ok())
        .unwrap_or(20);
    let mode = params.get("mode").map(String::as_str).unwrap_or("semantic");
    let results = if mode == "keyword" {
        crate::capabilities::search_memories(&state.inner.pool, &query, scope, owner, limit as i64)
            .await
            .map_err(|e| db_error("search memories", e))?
            .into_iter()
            .map(|memory| json!({"memory": memory, "score": Value::Null}))
            .collect::<Vec<_>>()
    } else {
        semantic_memory_search(&state.inner.pool, &query, scope, owner, limit)
            .await
            .map_err(|e| db_error("semantic memory search", e))?
            .into_iter()
            .map(|(memory, score)| json!({"memory": memory, "score": score}))
            .collect()
    };
    Ok(Json(json!({"mode": mode, "query": query, "results": results})))
}

pub(super) async fn memory_graph_handler(State(state): State<AppState>) -> Result<Json<Value>, AppError> {
    let rows = sqlx::query("SELECT * FROM memories WHERE archived = 0 LIMIT 1000")
        .fetch_all(&state.inner.pool)
        .await
        .map_err(|e| db_error("memory graph nodes", e))?;
    let nodes: Vec<Value> = rows
        .iter()
        .map(|row| {
            json!({
                "id": row.try_get::<String, _>("id").unwrap_or_default(),
                "scope": row.try_get::<String, _>("scope").unwrap_or_default(),
                "ownerId": row.try_get::<Option<String>, _>("owner_id").ok().flatten(),
                "category": row.try_get::<String, _>("category").unwrap_or_default(),
                "text": row.try_get::<String, _>("text").unwrap_or_default(),
            })
        })
        .collect();
    let edges = list_memory_relations(&state.inner.pool, None)
        .await
        .map_err(|e| db_error("memory graph edges", e))?;
    Ok(Json(json!({"nodes": nodes, "edges": edges})))
}

pub(super) async fn link_memory_handler(
    State(state): State<AppState>,
    Path(id): Path<String>,
    Json(body): Json<Value>,
) -> Result<Json<Value>, AppError> {
    let to_id = body
        .get("toId")
        .and_then(Value::as_str)
        .ok_or_else(|| AppError::bad_request("INVALID_MEMORY_LINK", "缺少 toId"))?;
    let relation = body.get("relation").and_then(Value::as_str).unwrap_or("related");
    let linked = link_memories(&state.inner.pool, &id, to_id, relation)
        .await
        .map_err(|message| AppError::bad_request("INVALID_MEMORY_LINK", message))?;
    Ok(Json(linked))
}

pub(super) async fn list_memory_links_handler(
    State(state): State<AppState>,
    Path(id): Path<String>,
) -> Result<Json<Value>, AppError> {
    let links = list_memory_relations(&state.inner.pool, Some(&id))
        .await
        .map_err(|e| db_error("list memory relations", e))?;
    Ok(Json(json!({"relations": links})))
}

pub(super) async fn merge_memory_handler(
    State(state): State<AppState>,
    Path(id): Path<String>,
    Json(body): Json<Value>,
) -> Result<Json<Value>, AppError> {
    let other_id = body
        .get("otherId")
        .and_then(Value::as_str)
        .ok_or_else(|| AppError::bad_request("INVALID_MEMORY_MERGE", "缺少 otherId"))?;
    if id == other_id {
        return Err(AppError::bad_request("INVALID_MEMORY_MERGE", "不能合并自身"));
    }
    let keep = crate::capabilities::get_memory(&state.inner.pool, &id)
        .await
        .map_err(|e| db_error("get memory", e))?
        .ok_or_else(|| AppError::not_found("MEMORY_NOT_FOUND", "记忆不存在"))?;
    let other = crate::capabilities::get_memory(&state.inner.pool, other_id)
        .await
        .map_err(|e| db_error("get other memory", e))?
        .ok_or_else(|| AppError::not_found("MEMORY_NOT_FOUND", "待合并记忆不存在"))?;
    let now = crate::iso_now();
    let merged_why = if other.why.trim().is_empty() || keep.why.contains(&other.why) {
        keep.why.clone()
    } else if keep.why.trim().is_empty() {
        other.why.clone()
    } else {
        format!("{}；{}", keep.why.trim(), other.why.trim())
    };
    let merged_how = if other.how.trim().is_empty() || keep.how.contains(&other.how) {
        keep.how.clone()
    } else if keep.how.trim().is_empty() {
        other.how.clone()
    } else {
        format!("{}；{}", keep.how.trim(), other.how.trim())
    };
    sqlx::query("UPDATE memories SET why = ?, how = ?, updated_at = ? WHERE id = ?")
        .bind(&merged_why)
        .bind(&merged_how)
        .bind(&now)
        .bind(&id)
        .execute(&state.inner.pool)
        .await
        .map_err(|e| db_error("merge memory", e))?;
    sqlx::query("UPDATE memories SET archived = 1, updated_at = ? WHERE id = ?")
        .bind(&now)
        .bind(other_id)
        .execute(&state.inner.pool)
        .await
        .map_err(|e| db_error("archive merged memory", e))?;
    sqlx::query("UPDATE memory_relations SET to_id = ? WHERE to_id = ?")
        .bind(&id)
        .bind(other_id)
        .execute(&state.inner.pool)
        .await
        .map_err(|e| db_error("merge memory relations", e))?;
    if let Some(workdir) = keep.owner_id.as_deref().filter(|_| keep.scope == "project") {
        let _ = crate::capabilities::sync_project_memory_file(&state.inner.pool, workdir).await;
    }
    Ok(Json(json!({
        "ok": true,
        "keptId": id,
        "archivedId": other_id,
        "why": merged_why,
        "how": merged_how
    })))
}

pub(super) async fn extract_memory_handler(
    State(state): State<AppState>,
    Json(body): Json<Value>,
) -> Result<Json<Value>, AppError> {
    let text = body
        .get("text")
        .and_then(Value::as_str)
        .filter(|v| !v.trim().is_empty())
        .ok_or_else(|| AppError::bad_request("INVALID_MEMORY_EXTRACT", "缺少 text"))?;
    let candidates = extract_memory_candidates(text).await;
    let persist = body.get("persist").and_then(Value::as_bool).unwrap_or(false);
    let mut stored = Vec::new();
    if persist {
        let scope = body.get("scope").and_then(Value::as_str).unwrap_or("bot");
        let owner_id = body
            .get("ownerId")
            .and_then(Value::as_str)
            .or_else(|| body.get("botId").and_then(Value::as_str));
        for candidate in &candidates {
            let memory_text = candidate
                .get("text")
                .and_then(Value::as_str)
                .unwrap_or("")
                .trim();
            if memory_text.is_empty() {
                continue;
            }
            let category = candidate
                .get("category")
                .and_then(Value::as_str)
                .unwrap_or("work");
            let conflicts = memory_conflicts(
                &state.inner.pool,
                scope,
                owner_id,
                category,
                memory_text,
            )
            .await
            .map_err(|e| db_error("memory conflicts", e))?;
            if !conflicts.is_empty() {
                stored.push(json!({"candidate": candidate, "conflicts": conflicts, "stored": false}));
                continue;
            }
            let input = crate::capabilities::MemoryInput {
                scope: Some(scope.to_string()),
                owner_id: owner_id.map(str::to_string),
                category: Some(category.to_string()),
                text: Some(memory_text.to_string()),
                why: candidate.get("why").and_then(Value::as_str).map(str::to_string),
                how: candidate.get("how").and_then(Value::as_str).map(str::to_string),
                source: Some("memory_extract".into()),
                archived: None,
            };
            if let Ok(memory) = crate::capabilities::add_memory(&state.inner.pool, &input).await {
                stored.push(json!({"candidate": candidate, "stored": true, "memory": memory}));
            }
        }
    }
    Ok(Json(json!({
        "ok": true,
        "candidates": candidates,
        "stored": stored,
        "extractor": if std::env::var("BOT_LAUNCHER_MEMORY_EXTRACT_COMMAND").map(|v| !v.trim().is_empty()).unwrap_or(false) { "command" } else { "local" }
    })))
}

#[derive(Debug)]
pub(super) struct ParsedProjectMemory {
    category: String,
    text: String,
    why: String,
    how: String,
}

pub(super) fn parse_project_memory_line(line: &str) -> Option<ParsedProjectMemory> {
    let trimmed = line.trim().strip_prefix("- ")?.trim();
    let (category, rest) = if let Some(after) = trimmed.strip_prefix('[') {
        let (category, rest) = after.split_once(']')?;
        (category.trim().to_string(), rest.trim())
    } else {
        ("work".to_string(), trimmed)
    };
    let mut text = rest.to_string();
    let mut why = String::new();
    let mut how = String::new();
    if let Some(pos) = text.find("（原因：") {
        let tail = text[pos..].to_string();
        text = text[..pos].trim().to_string();
        if let Some(end) = tail.find("）") {
            why = tail["（原因：".len()..end].trim().to_string();
        }
    }
    if let Some(pos) = rest.find("（做法：") {
        let tail = rest[pos..].to_string();
        if why.is_empty() {
            if let Some(end) = tail.find("）") {
                how = tail["（做法：".len()..end].trim().to_string();
            }
            if !text.is_empty() && text.contains("（做法：") {
                if let Some(pos2) = text.find("（做法：") {
                    text = text[..pos2].trim().to_string();
                }
            }
        } else if let Some(end) = tail.find("）") {
            how = tail["（做法：".len()..end].trim().to_string();
        }
    }
    Some(ParsedProjectMemory { category, text, why, how })
}

pub async fn sync_project_memories_from_file(
    pool: &SqlitePool,
    workdir: &str,
) -> Result<Value, String> {
    let path = FsPath::new(workdir).join("AGENTS.md");
    let Ok(content) = tokio::fs::read_to_string(&path).await else {
        return Ok(json!({"ok": true, "changed": 0, "reason": "no AGENTS.md"}));
    };
    let Some(start) = content.find(crate::capabilities::AGENTS_MEMORY_START) else {
        return Ok(json!({"ok": true, "changed": 0, "reason": "no memory block"}));
    };
    let after_start = start + crate::capabilities::AGENTS_MEMORY_START.len();
    let Some(rel_end) = content[after_start..].find(crate::capabilities::AGENTS_MEMORY_END) else {
        return Ok(json!({"ok": true, "changed": 0, "reason": "unterminated block"}));
    };
    let section = &content[after_start..after_start + rel_end];
    let parsed: Vec<ParsedProjectMemory> = section
        .lines()
        .filter_map(parse_project_memory_line)
        .filter(|item| !item.text.is_empty())
        .collect();
    let existing = crate::capabilities::list_memories(
        pool,
        Some("project"),
        Some(workdir),
        None,
        false,
    )
    .await
    .map_err(|e| e.to_string())?;
    let mut changed = 0usize;
    let mut seen_ids: Vec<String> = Vec::new();
    for item in &parsed {
        if let Some(found) = existing.iter().find(|memory| memory.text.trim() == item.text) {
            if found.category != item.category || found.why != item.why || found.how != item.how {
                sqlx::query(
                    "UPDATE memories SET category = ?, why = ?, how = ?, updated_at = ?, \
                     archived = 0 WHERE id = ?",
                )
                .bind(&item.category)
                .bind(&item.why)
                .bind(&item.how)
                .bind(crate::iso_now())
                .bind(&found.id)
                .execute(pool)
                .await
                .map_err(|e| e.to_string())?;
                changed += 1;
            }
            seen_ids.push(found.id.clone());
        } else {
            let memory = crate::capabilities::add_memory(
                pool,
                &crate::capabilities::MemoryInput {
                    scope: Some("project".into()),
                    owner_id: Some(workdir.to_string()),
                    category: Some(item.category.clone()),
                    text: Some(item.text.clone()),
                    why: Some(item.why.clone()),
                    how: Some(item.how.clone()),
                    source: Some("AGENTS.md".into()),
                    archived: None,
                },
            )
            .await
            .map_err(|e| e.to_string())?;
            seen_ids.push(memory.id);
            changed += 1;
        }
    }
    for memory in &existing {
        if !seen_ids.contains(&memory.id) {
            sqlx::query("UPDATE memories SET archived = 1, updated_at = ? WHERE id = ?")
                .bind(crate::iso_now())
                .bind(&memory.id)
                .execute(pool)
                .await
                .map_err(|e| e.to_string())?;
            changed += 1;
        }
    }
    Ok(json!({"ok": true, "changed": changed, "parsed": parsed.len()}))
}

pub(super) async fn sync_project_memory_handler(
    State(state): State<AppState>,
    Json(body): Json<Value>,
) -> Result<Json<Value>, AppError> {
    let workdir = body
        .get("workdir")
        .and_then(Value::as_str)
        .filter(|v| !v.trim().is_empty())
        .ok_or_else(|| AppError::bad_request("INVALID_WORKDIR", "缺少 workdir"))?;
    let result = sync_project_memories_from_file(&state.inner.pool, workdir)
        .await
        .map_err(|message| AppError::bad_request("PROJECT_MEMORY_SYNC_FAILED", message))?;
    Ok(Json(result))
}

// ─────────────────────────── Knowledge semantic search ───────────────────────────

pub async fn semantic_knowledge_search(
    pool: &SqlitePool,
    query: &str,
    scope: Option<&str>,
    owner_id: Option<&str>,
    limit: usize,
) -> Result<Vec<crate::capabilities::KnowledgeRow>, sqlx::Error> {
    let items = crate::capabilities::list_knowledge(pool, scope, owner_id, None).await?;
    if query.trim().is_empty() {
        return Ok(items.into_iter().take(limit.max(1)).collect());
    }
    let query_vec = local_embedding(query);
    let query_lower = query.to_lowercase();
    let mut scored: Vec<(crate::capabilities::KnowledgeRow, f32)> = items
        .into_iter()
        .map(|item| {
            let haystack = format!("{} {} {}", item.title, item.content, item.tags);
            let cosine = cosine_similarity(&query_vec, &local_embedding(&haystack));
            let keyword = if haystack.to_lowercase().contains(&query_lower) {
                0.5
            } else {
                0.0
            };
            (item, cosine + keyword + token_overlap(query, &haystack) * 0.3)
        })
        .collect();
    scored.sort_by(|a, b| b.1.partial_cmp(&a.1).unwrap_or(std::cmp::Ordering::Equal));
    Ok(scored.into_iter().take(limit.max(1)).map(|(item, _)| item).collect())
}

pub(super) async fn knowledge_search_handler(
    State(state): State<AppState>,
    Query(params): Query<HashMap<String, String>>,
) -> Result<Json<Value>, AppError> {
    let query = params.get("q").cloned().unwrap_or_default();
    let scope = params.get("scope").map(String::as_str);
    let owner = params.get("ownerId").map(String::as_str);
    let limit = params
        .get("limit")
        .and_then(|value| value.parse::<usize>().ok())
        .unwrap_or(20)
        .clamp(1, 100);
    let items = semantic_knowledge_search(&state.inner.pool, &query, scope, owner, limit)
        .await
        .map_err(|e| db_error("semantic knowledge search", e))?;
    let results: Vec<Value> = items
        .into_iter()
        .map(|item| {
            json!({
                "id": item.id,
                "scope": item.scope,
                "ownerId": item.owner_id,
                "title": item.title,
                "tags": item.tags,
                "snippet": crate::text::truncate_text(item.content.trim(), 500),
            })
        })
        .collect();
    Ok(Json(json!({"query": query, "mode": "semantic", "items": results})))
}
