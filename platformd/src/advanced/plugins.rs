//! Plugin package installation, enablement, and resource lifecycle.

use super::*;

// ─────────────────────────── Plugins ───────────────────────────

pub(super) fn read_plugin_package(body: &Value) -> Result<(Value, Value, Vec<Value>), AppError> {
    if let Some(path) = body.get("path").and_then(Value::as_str).filter(|p| !p.trim().is_empty()) {
        let root = PathBuf::from(path);
        if !root.is_dir() {
            return Err(AppError::bad_request("INVALID_PLUGIN", format!("插件目录不存在: {path}")));
        }
        let manifest_path = root.join(".claude-plugin/plugin.json");
        let manifest_path = if manifest_path.exists() {
            manifest_path
        } else {
            root.join("plugin.json")
        };
        let manifest: Value = std::fs::read_to_string(&manifest_path)
            .map_err(|e| AppError::bad_request("INVALID_PLUGIN", format!("读取 plugin.json 失败: {e}")))?
            .parse::<Value>()
            .map_err(|e| AppError::bad_request("INVALID_PLUGIN", format!("解析 plugin.json 失败: {e}")))?;
        let mcp_path = root.join(".mcp.json");
        let mcp: Value = std::fs::read_to_string(&mcp_path)
            .ok()
            .and_then(|text| serde_json::from_str(&text).ok())
            .unwrap_or_else(|| json!({}));
        let mut skills = Vec::new();
        let skills_dir = root.join("skills");
        if let Ok(entries) = std::fs::read_dir(&skills_dir) {
            let mut dirs: Vec<_> = entries.flatten().map(|entry| entry.path()).collect();
            dirs.sort();
            for dir in dirs {
                if !dir.is_dir() {
                    continue;
                }
                let skill_md = dir.join("SKILL.md");
                let Ok(content) = std::fs::read_to_string(&skill_md) else {
                    continue;
                };
                let (fm_name, fm_desc) = crate::capabilities::parse_skill_front_matter(&content);
                let name = fm_name.unwrap_or_else(|| {
                    dir.file_name()
                        .map(|s| s.to_string_lossy().to_string())
                        .unwrap_or_else(|| "skill".into())
                });
                let mut files = Vec::new();
                let mut entrypoint = None;
                if let Ok(children) = std::fs::read_dir(&dir) {
                    for child in children.flatten() {
                        let path = child.path();
                        if path.is_file() && path.file_name().map(|n| n != "SKILL.md").unwrap_or(true) {
                            if let Ok(bytes) = std::fs::read(&path) {
                                if let Ok(text) = String::from_utf8(bytes) {
                                    let rel = path
                                        .file_name()
                                        .map(|n| n.to_string_lossy().to_string())
                                        .unwrap_or_default();
                                    #[cfg(unix)]
                                    let executable = {
                                        use std::os::unix::fs::PermissionsExt;
                                        std::fs::metadata(&path)
                                            .map(|m| m.permissions().mode() & 0o111 != 0)
                                            .unwrap_or(false)
                                    };
                                    #[cfg(not(unix))]
                                    let executable = false;
                                    if executable && entrypoint.is_none() {
                                        entrypoint = Some(rel.clone());
                                    }
                                    files.push(json!({"path": rel, "content": text, "executable": executable}));
                                }
                            }
                        }
                    }
                }
                skills.push(json!({
                    "name": name,
                    "description": fm_desc.unwrap_or_default(),
                    "content": content,
                    "files": files,
                    "entrypoint": entrypoint,
                }));
            }
        }
        Ok((manifest, mcp, skills))
    } else {
        let manifest = body.get("manifest").cloned().unwrap_or_else(|| json!({}));
        let mcp = body
            .get("mcpServers")
            .cloned()
            .or_else(|| body.get("mcp").cloned())
            .unwrap_or_else(|| json!({}));
        let skills = body
            .get("skills")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
        Ok((manifest, mcp, skills))
    }
}

pub(super) async fn install_plugin_package(
    state: &AppState,
    body: &Value,
    update_id: Option<&str>,
) -> Result<Value, AppError> {
    let (manifest, mcp_group, skills_group) = read_plugin_package(body)?;
    let name = manifest
        .get("name")
        .and_then(Value::as_str)
        .filter(|v| !v.trim().is_empty())
        .ok_or_else(|| AppError::bad_request("INVALID_PLUGIN", "插件 manifest 缺少 name"))?;
    let version = manifest
        .get("version")
        .and_then(Value::as_str)
        .unwrap_or("0.0.0");
    let description = manifest.get("description").and_then(Value::as_str).unwrap_or("");
    let plugin_id = if let Some(id) = update_id {
        id.to_string()
    } else {
        let existing: Option<String> = sqlx::query_scalar("SELECT id FROM plugins WHERE name = ?")
            .bind(name)
            .fetch_optional(&state.inner.pool)
            .await
            .map_err(|e| db_error("find plugin by name", e))?;
        existing.unwrap_or_else(|| new_id("plugin"))
    };
    if let Some(old_id) = update_id {
        let _ = uninstall_plugin_resources(state, old_id).await;
    }
    let now = crate::iso_now();
    sqlx::query(
        "INSERT INTO plugins(id, name, version, description, install_dir, manifest_json, mcp_json, \
         skills_json, enabled, created_at, updated_at) VALUES(?,?,?,?,?,?,'[]','[]',1,?,?) \
         ON CONFLICT(id) DO UPDATE SET name=excluded.name, version=excluded.version, \
         description=excluded.description, install_dir=excluded.install_dir, \
         manifest_json=excluded.manifest_json, updated_at=excluded.updated_at",
    )
    .bind(&plugin_id)
    .bind(name)
    .bind(version)
    .bind(description)
    .bind(body.get("path").and_then(Value::as_str).unwrap_or(""))
    .bind(serde_json::to_string(&manifest).unwrap_or_else(|_| "{}".into()))
    .bind(&now)
    .bind(&now)
    .execute(&state.inner.pool)
    .await
    .map_err(|e| db_error("insert plugin", e))?;
    let mut created_mcp = Vec::new();
    if let Some(servers) = mcp_group
        .get("mcpServers")
        .cloned()
        .unwrap_or_else(|| mcp_group.clone())
        .as_object()
        .cloned()
    {
        for (server_name, config) in servers {
            let mcp_id = new_id("mcp");
            let command = config.get("command").and_then(Value::as_str).unwrap_or("").to_string();
            let args = config.get("args").cloned().unwrap_or_else(|| json!([]));
            let env = config.get("env").cloned().unwrap_or_else(|| json!({}));
            let transport = config
                .get("transport")
                .or_else(|| config.get("type"))
                .and_then(Value::as_str)
                .unwrap_or_else(|| if config.get("url").is_some() { "http" } else { "stdio" });
            let url = config.get("url").and_then(Value::as_str);
            let sandbox_flag = config.get("sandbox").and_then(Value::as_bool).unwrap_or(false);
            let auto_approve = config.get("autoApprove").and_then(Value::as_bool).unwrap_or(false);
            sqlx::query(
                "INSERT INTO mcp_servers(id, name, command, args, env, auto_approve, enabled, \
                 transport, url, sandbox, created_at, updated_at) VALUES(?,?,?,?,?,?,1,?,?,?,?,?)",
            )
            .bind(&mcp_id)
            .bind(format!("{name}:{server_name}"))
            .bind(command)
            .bind(serde_json::to_string(&args).unwrap_or_else(|_| "[]".into()))
            .bind(serde_json::to_string(&env).unwrap_or_else(|_| "{}".into()))
            .bind(if auto_approve { 1_i64 } else { 0 })
            .bind(transport)
            .bind(url)
            .bind(if sandbox_flag { 1_i64 } else { 0 })
            .bind(&now)
            .bind(&now)
            .execute(&state.inner.pool)
            .await
            .map_err(|e| db_error("insert plugin mcp server", e))?;
            created_mcp.push(mcp_id);
        }
    }
    let mut created_skills = Vec::new();
    for skill in &skills_group {
        let skill_name = skill
            .get("name")
            .and_then(Value::as_str)
            .unwrap_or("plugin-skill");
        let content = skill.get("content").and_then(Value::as_str).unwrap_or("");
        let input = crate::capabilities::SkillInput {
            name: Some(skill_name.to_string()),
            description: skill.get("description").and_then(Value::as_str).map(str::to_string),
            content: Some(content.to_string()),
            source: Some(format!("plugin:{name}")),
            enabled: Some(true),
        };
        let created = crate::capabilities::create_skill(&state.inner.pool, &input)
            .await
            .map_err(|e| db_error("create plugin skill", e))?;
        let files = skill
            .get("files")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
        let entrypoint = skill.get("entrypoint").and_then(Value::as_str);
        if !files.is_empty() || entrypoint.is_some() {
            let _ = set_skill_files(&state.inner.pool, &created.id, &files, entrypoint).await;
        }
        created_skills.push(created.id);
    }
    let full = json!({"manifest": manifest, "mcpServers": mcp_group, "skills": skills_group});
    sqlx::query(
        "UPDATE plugins SET manifest_json = ?, mcp_json = ?, skills_json = ?, updated_at = ? WHERE id = ?",
    )
    .bind(serde_json::to_string(&full).unwrap_or_else(|_| "{}".into()))
    .bind(serde_json::to_string(&created_mcp).unwrap_or_else(|_| "[]".into()))
    .bind(serde_json::to_string(&created_skills).unwrap_or_else(|_| "[]".into()))
    .bind(&now)
    .bind(&plugin_id)
    .execute(&state.inner.pool)
    .await
    .map_err(|e| db_error("update plugin resources", e))?;
    get_plugin_view(&state.inner.pool, &plugin_id)
        .await
        .map_err(|e| db_error("get plugin", e))?
        .ok_or_else(|| AppError::internal())
}

pub(super) fn plugin_from_row(row: &sqlx::sqlite::SqliteRow) -> Value {
    let parse = |col: &str| -> Value {
        row.try_get::<String, _>(col)
            .ok()
            .and_then(|text| serde_json::from_str(&text).ok())
            .unwrap_or(Value::Null)
    };
    json!({
        "id": row.try_get::<String, _>("id").unwrap_or_default(),
        "name": row.try_get::<String, _>("name").unwrap_or_default(),
        "version": row.try_get::<String, _>("version").unwrap_or_default(),
        "description": row.try_get::<String, _>("description").unwrap_or_default(),
        "installDir": row.try_get::<String, _>("install_dir").unwrap_or_default(),
        "manifest": parse("manifest_json"),
        "mcpServerIds": parse("mcp_json"),
        "skillIds": parse("skills_json"),
        "enabled": row.try_get::<i64, _>("enabled").unwrap_or(0) != 0,
        "createdAt": row.try_get::<String, _>("created_at").unwrap_or_default(),
        "updatedAt": row.try_get::<String, _>("updated_at").unwrap_or_default(),
    })
}

pub(super) async fn get_plugin_view(pool: &SqlitePool, id: &str) -> Result<Option<Value>, sqlx::Error> {
    let row = sqlx::query("SELECT * FROM plugins WHERE id = ?")
        .bind(id)
        .fetch_optional(pool)
        .await?;
    Ok(row.as_ref().map(plugin_from_row))
}

pub(super) async fn uninstall_plugin_resources(state: &AppState, id: &str) -> Result<(), AppError> {
    let row = sqlx::query("SELECT mcp_json, skills_json FROM plugins WHERE id = ?")
        .bind(id)
        .fetch_optional(&state.inner.pool)
        .await
        .map_err(|e| db_error("load plugin resources", e))?;
    if let Some(row) = row {
        let mcp_ids: Vec<String> = row
            .try_get::<String, _>("mcp_json")
            .ok()
            .and_then(|text| serde_json::from_str(&text).ok())
            .unwrap_or_default();
        let skill_ids: Vec<String> = row
            .try_get::<String, _>("skills_json")
            .ok()
            .and_then(|text| serde_json::from_str(&text).ok())
            .unwrap_or_default();
        for mcp_id in mcp_ids {
            let _ = sqlx::query("DELETE FROM mcp_servers WHERE id = ?")
                .bind(mcp_id)
                .execute(&state.inner.pool)
                .await;
        }
        for skill_id in skill_ids {
            let _ = sqlx::query("DELETE FROM skill_files WHERE skill_id = ?")
                .bind(&skill_id)
                .execute(&state.inner.pool)
                .await;
            let _ = sqlx::query("DELETE FROM skills WHERE id = ?")
                .bind(&skill_id)
                .execute(&state.inner.pool)
                .await;
        }
    }
    Ok(())
}

pub(super) async fn list_plugins_handler(State(state): State<AppState>) -> Result<Json<Value>, AppError> {
    let rows = sqlx::query("SELECT * FROM plugins ORDER BY name ASC")
        .fetch_all(&state.inner.pool)
        .await
        .map_err(|e| db_error("list plugins", e))?;
    Ok(Json(json!({"plugins": rows.iter().map(plugin_from_row).collect::<Vec<_>>()})))
}

pub(super) async fn install_plugin_handler(
    State(state): State<AppState>,
    Json(body): Json<Value>,
) -> Result<Response, AppError> {
    let plugin = install_plugin_package(&state, &body, None).await?;
    Ok((StatusCode::CREATED, Json(json!({"plugin": plugin}))).into_response())
}

pub(super) async fn update_plugin_handler(
    State(state): State<AppState>,
    Path(id): Path<String>,
    Json(body): Json<Value>,
) -> Result<Json<Value>, AppError> {
    let plugin = install_plugin_package(&state, &body, Some(&id)).await?;
    Ok(Json(json!({"plugin": plugin})))
}

pub(super) async fn set_plugin_enabled(
    state: &AppState,
    id: &str,
    enabled: bool,
) -> Result<Value, AppError> {
    let row = sqlx::query("SELECT mcp_json, skills_json FROM plugins WHERE id = ?")
        .bind(id)
        .fetch_optional(&state.inner.pool)
        .await
        .map_err(|e| db_error("load plugin", e))?
        .ok_or_else(|| AppError::not_found("PLUGIN_NOT_FOUND", "插件不存在"))?;
    let mcp_ids: Vec<String> = row
        .try_get::<String, _>("mcp_json")
        .ok()
        .and_then(|text| serde_json::from_str(&text).ok())
        .unwrap_or_default();
    let skill_ids: Vec<String> = row
        .try_get::<String, _>("skills_json")
        .ok()
        .and_then(|text| serde_json::from_str(&text).ok())
        .unwrap_or_default();
    let flag = if enabled { 1_i64 } else { 0 };
    for mcp_id in mcp_ids {
        let _ = sqlx::query("UPDATE mcp_servers SET enabled = ?, updated_at = ? WHERE id = ?")
            .bind(flag)
            .bind(crate::iso_now())
            .bind(mcp_id)
            .execute(&state.inner.pool)
            .await;
    }
    for skill_id in skill_ids {
        let _ = sqlx::query("UPDATE skills SET enabled = ?, updated_at = ? WHERE id = ?")
            .bind(flag)
            .bind(crate::iso_now())
            .bind(skill_id)
            .execute(&state.inner.pool)
            .await;
    }
    sqlx::query("UPDATE plugins SET enabled = ?, updated_at = ? WHERE id = ?")
        .bind(flag)
        .bind(crate::iso_now())
        .bind(id)
        .execute(&state.inner.pool)
        .await
        .map_err(|e| db_error("update plugin enabled", e))?;
    get_plugin_view(&state.inner.pool, id)
        .await
        .map_err(|e| db_error("get plugin", e))?
        .ok_or_else(|| AppError::internal())
}

pub(super) async fn enable_plugin_handler(
    State(state): State<AppState>,
    Path(id): Path<String>,
) -> Result<Json<Value>, AppError> {
    Ok(Json(json!({"plugin": set_plugin_enabled(&state, &id, true).await?})))
}

pub(super) async fn disable_plugin_handler(
    State(state): State<AppState>,
    Path(id): Path<String>,
) -> Result<Json<Value>, AppError> {
    Ok(Json(json!({"plugin": set_plugin_enabled(&state, &id, false).await?})))
}

pub(super) async fn delete_plugin_handler(
    State(state): State<AppState>,
    Path(id): Path<String>,
) -> Result<Json<Value>, AppError> {
    uninstall_plugin_resources(&state, &id).await?;
    let result = sqlx::query("DELETE FROM plugins WHERE id = ?")
        .bind(&id)
        .execute(&state.inner.pool)
        .await
        .map_err(|e| db_error("delete plugin", e))?;
    if result.rows_affected() == 0 {
        return Err(AppError::not_found("PLUGIN_NOT_FOUND", "插件不存在"));
    }
    Ok(Json(json!({"ok": true})))
}
