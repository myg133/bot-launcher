//! Skill packages, skill files, assignment, and sandboxed skill execution.

use super::*;

// ─────────────────────────── Skill packages ───────────────────────────

pub(super) fn validate_skill_file_path(path: &str) -> Result<(), AppError> {
    let path = path.trim();
    if path.is_empty() || path.len() > 240 {
        return Err(AppError::bad_request("INVALID_SKILL_FILE", "技能文件路径为空或过长"));
    }
    let p = FsPath::new(path);
    if p.is_absolute() || p.components().any(|c| matches!(c, std::path::Component::ParentDir)) {
        return Err(AppError::bad_request("INVALID_SKILL_FILE", "技能文件路径不能越出根目录"));
    }
    Ok(())
}

pub(super) async fn set_skill_files(
    pool: &SqlitePool,
    skill_id: &str,
    files: &[Value],
    entrypoint: Option<&str>,
) -> Result<Vec<Value>, AppError> {
    let mut total_bytes = 0usize;
    for file in files {
        let path = file
            .get("path")
            .and_then(Value::as_str)
            .ok_or_else(|| AppError::bad_request("INVALID_SKILL_FILE", "技能文件缺少 path"))?;
        validate_skill_file_path(path)?;
        let content = file.get("content").and_then(Value::as_str).unwrap_or("");
        total_bytes += content.len();
    }
    if total_bytes > 2 * 1024 * 1024 {
        return Err(AppError::bad_request("SKILL_TOO_LARGE", "技能文件总大小不能超过 2MB"));
    }
    sqlx::query("DELETE FROM skill_files WHERE skill_id = ?")
        .bind(skill_id)
        .execute(pool)
        .await
        .map_err(|e| db_error("clear skill files", e))?;
    let now = crate::iso_now();
    for file in files {
        let path = file.get("path").and_then(Value::as_str).unwrap_or("");
        let content = file.get("content").and_then(Value::as_str).unwrap_or("");
        let executable = file.get("executable").and_then(Value::as_bool).unwrap_or(false);
        sqlx::query(
            "INSERT INTO skill_files(skill_id, path, content, executable) VALUES(?,?,?,?)",
        )
        .bind(skill_id)
        .bind(path)
        .bind(content)
        .bind(if executable { 1_i64 } else { 0 })
        .execute(pool)
        .await
        .map_err(|e| db_error("insert skill file", e))?;
    }
    let metadata: Vec<Value> = files
        .iter()
        .map(|file| {
            json!({
                "path": file.get("path").cloned().unwrap_or(Value::Null),
                "bytes": file.get("content").and_then(Value::as_str).map(str::len).unwrap_or(0),
                "executable": file.get("executable").and_then(Value::as_bool).unwrap_or(false),
            })
        })
        .collect();
    sqlx::query("UPDATE skills SET files_json = ?, entrypoint = ?, updated_at = ? WHERE id = ?")
        .bind(serde_json::to_string(&metadata).unwrap_or_else(|_| "[]".into()))
        .bind(entrypoint)
        .bind(&now)
        .bind(skill_id)
        .execute(pool)
        .await
        .map_err(|e| db_error("update skill files metadata", e))?;
    Ok(metadata)
}

pub(super) async fn get_skill_files(pool: &SqlitePool, skill_id: &str) -> Result<Vec<Value>, AppError> {
    let rows = sqlx::query("SELECT * FROM skill_files WHERE skill_id = ? ORDER BY path ASC")
        .bind(skill_id)
        .fetch_all(pool)
        .await
        .map_err(|e| db_error("list skill files", e))?;
    Ok(rows
        .iter()
        .map(|row| {
            json!({
                "path": row.try_get::<String, _>("path").unwrap_or_default(),
                "content": row.try_get::<String, _>("content").unwrap_or_default(),
                "executable": row.try_get::<i64, _>("executable").unwrap_or(0) != 0,
            })
        })
        .collect())
}

pub(super) async fn list_skill_files_handler(
    State(state): State<AppState>,
    Path(id): Path<String>,
) -> Result<Json<Value>, AppError> {
    let skill = crate::capabilities::get_skill(&state.inner.pool, &id)
        .await
        .map_err(|e| db_error("get skill", e))?
        .ok_or_else(|| AppError::not_found("SKILL_NOT_FOUND", "技能不存在"))?;
    let files = get_skill_files(&state.inner.pool, &skill.id).await?;
    let entry: Option<String> = sqlx::query_scalar("SELECT entrypoint FROM skills WHERE id = ?")
        .bind(&skill.id)
        .fetch_optional(&state.inner.pool)
        .await
        .ok()
        .flatten();
    Ok(Json(json!({"skill": skill, "entrypoint": entry, "files": files})))
}

pub(super) async fn put_skill_files_handler(
    State(state): State<AppState>,
    Path(id): Path<String>,
    Json(body): Json<Value>,
) -> Result<Json<Value>, AppError> {
    let skill = crate::capabilities::get_skill(&state.inner.pool, &id)
        .await
        .map_err(|e| db_error("get skill", e))?
        .ok_or_else(|| AppError::not_found("SKILL_NOT_FOUND", "技能不存在"))?;
    let files = body
        .get("files")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    let entrypoint = body.get("entrypoint").and_then(Value::as_str);
    let metadata = set_skill_files(&state.inner.pool, &skill.id, &files, entrypoint).await?;
    Ok(Json(json!({"ok": true, "files": metadata, "entrypoint": entrypoint})))
}

pub(super) async fn import_skill_package_handler(
    State(state): State<AppState>,
    Json(body): Json<Value>,
) -> Result<Response, AppError> {
    let content = body.get("content").and_then(Value::as_str).unwrap_or("");
    let input = crate::capabilities::SkillInput {
        name: body.get("name").and_then(Value::as_str).map(str::to_string),
        description: body
            .get("description")
            .and_then(Value::as_str)
            .map(str::to_string),
        content: Some(content.to_string()),
        source: Some(
            body.get("source")
                .and_then(Value::as_str)
                .unwrap_or("package")
                .to_string(),
        ),
        enabled: body.get("enabled").and_then(Value::as_bool),
    };
    let skill = crate::capabilities::create_skill(&state.inner.pool, &input)
        .await
        .map_err(|e| db_error("create skill package", e))?;
    let files = body
        .get("files")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    let entrypoint = body.get("entrypoint").and_then(Value::as_str);
    let metadata = set_skill_files(&state.inner.pool, &skill.id, &files, entrypoint).await?;
    Ok((
        StatusCode::CREATED,
        Json(json!({"skill": skill, "files": metadata, "entrypoint": entrypoint})),
    )
        .into_response())
}

pub(super) async fn assign_skill_handler(
    State(state): State<AppState>,
    Path(id): Path<String>,
    Json(body): Json<Value>,
) -> Result<Json<Value>, AppError> {
    let skill = crate::capabilities::get_skill(&state.inner.pool, &id)
        .await
        .map_err(|e| db_error("get skill", e))?
        .ok_or_else(|| AppError::not_found("SKILL_NOT_FOUND", "技能不存在"))?;
    let bot_ids: Vec<String> = body
        .get("botIds")
        .and_then(Value::as_array)
        .map(|items| items.iter().filter_map(Value::as_str).map(str::to_string).collect())
        .unwrap_or_default();
    let remove = body.get("remove").and_then(Value::as_bool).unwrap_or(false);
    let mut updated = Vec::new();
    for bot_id in bot_ids {
        let Some(mut bot) = crate::capabilities::get_bot(&state.inner.pool, &bot_id)
            .await
            .map_err(|e| db_error("get bot", e))?
        else {
            continue;
        };
        if remove {
            bot.skills.retain(|s| s != &skill.id && s != &skill.name);
        } else if !bot.skills.iter().any(|s| s == &skill.id || s == &skill.name) {
            bot.skills.push(skill.id.clone());
        }
        let input = crate::capabilities::BotInput {
            skills: Some(bot.skills.clone()),
            ..Default::default()
        };
        if let Ok(Some(updated_bot)) =
            crate::capabilities::update_bot(&state.inner.pool, &bot_id, &input).await
        {
            updated.push(json!({"botId": updated_bot.id, "skills": updated_bot.skills}));
        }
    }
    Ok(Json(json!({"ok": true, "assignments": updated})))
}

pub(super) async fn run_skill(
    pool: &SqlitePool,
    data_dir: &FsPath,
    sandbox: &crate::config::SandboxConfig,
    skill_id: &str,
    input: Option<&str>,
    extra_env: Option<&Value>,
) -> Result<Value, String> {
    let Some(skill) = crate::capabilities::get_skill(pool, skill_id)
        .await
        .map_err(|e| e.to_string())?
    else {
        return Err("技能不存在".into());
    };
    if !skill.enabled {
        return Err("技能未启用".into());
    }
    let entrypoint: Option<String> = sqlx::query_scalar("SELECT entrypoint FROM skills WHERE id = ?")
        .bind(&skill.id)
        .fetch_optional(pool)
        .await
        .map_err(|e| e.to_string())?
        .flatten();
    let Some(entrypoint) = entrypoint.filter(|e| !e.trim().is_empty()) else {
        return Ok(json!({
            "ok": false,
            "code": "SKILL_NO_ENTRYPOINT",
            "message": "技能没有配置 entrypoint",
            "skill": skill
        }));
    };
    let files = get_skill_files(pool, &skill.id)
        .await
        .map_err(|e| e.message)?;
    let run_id = new_id("skillrun");
    let run_dir = data_dir.join("skill-runs").join(&run_id);
    tokio::fs::create_dir_all(&run_dir)
        .await
        .map_err(|e| format!("创建技能运行目录失败: {e}"))?;
    for file in &files {
        let rel = file.get("path").and_then(Value::as_str).unwrap_or("");
        if validate_skill_file_path(rel).is_err() {
            continue;
        }
        let target = run_dir.join(rel);
        if let Some(parent) = target.parent() {
            tokio::fs::create_dir_all(parent)
                .await
                .map_err(|e| format!("创建技能目录失败: {e}"))?;
        }
        tokio::fs::write(
            &target,
            file.get("content").and_then(Value::as_str).unwrap_or(""),
        )
        .await
        .map_err(|e| format!("写入技能文件失败: {e}"))?;
        #[cfg(unix)]
        if file.get("executable").and_then(Value::as_bool).unwrap_or(false) {
            use std::os::unix::fs::PermissionsExt;
            let _ = tokio::fs::set_permissions(&target, std::fs::Permissions::from_mode(0o755)).await;
        }
    }
    let platform = crate::platform::current();
    let command = match platform {
        crate::platform::PlatformKind::Windows => {
            let lower = entrypoint.to_ascii_lowercase();
            if lower.ends_with(".py") {
                let python = if crate::platform::command_exists("python3") {
                    "python3"
                } else if crate::platform::command_exists("python") {
                    "python"
                } else if crate::platform::command_exists("py") {
                    "py -3"
                } else {
                    "python"
                };
                format!("{python} {entrypoint}")
            } else if lower.ends_with(".js") {
                format!("node {entrypoint}")
            } else if lower.ends_with(".ps1") {
                format!("powershell -NoProfile -ExecutionPolicy Bypass -File {entrypoint}")
            } else {
                entrypoint.clone()
            }
        }
        _ => format!("sh {entrypoint}"),
    };
    let prepared = crate::sandbox::prepare_shell_command(sandbox, &run_dir, &command, false)?;
    let mut builder = prepared.command;
    builder
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .kill_on_drop(true);
    if let Some(env_map) = extra_env.and_then(Value::as_object) {
        for (key, value) in env_map {
            if let Some(value) = value.as_str() {
                builder.env(key, value);
            }
        }
    }
    let mut child = builder
        .spawn()
        .map_err(|e| format!("启动技能脚本失败: {e}"))?;
    if let Some(mut stdin) = child.stdin.take() {
        if let Some(input) = input {
            use tokio::io::AsyncWriteExt;
            let _ = stdin.write_all(input.as_bytes()).await;
        }
    }
    let output = tokio::time::timeout(Duration::from_secs(30), child.wait_with_output())
        .await
        .map_err(|_| "技能运行超时（30 秒）".to_string())?
        .map_err(|e| format!("等待技能运行失败: {e}"))?;
    Ok(json!({
        "ok": output.status.success(),
        "skillId": skill.id,
        "entrypoint": entrypoint,
        "exitCode": output.status.code(),
        "stdout": String::from_utf8_lossy(&output.stdout).chars().take(20_000).collect::<String>(),
        "stderr": String::from_utf8_lossy(&output.stderr).chars().take(20_000).collect::<String>(),
        "runDir": run_dir.to_string_lossy(),
        "sandboxed": prepared.sandboxed
    }))
}

pub(super) async fn run_skill_handler(
    State(state): State<AppState>,
    Path(id): Path<String>,
    Json(body): Json<Value>,
) -> Result<Json<Value>, AppError> {
    let sandbox = state.inner.settings.read().await.sandbox.clone();
    let input = body.get("input").and_then(Value::as_str);
    let env = body.get("env");
    let result = run_skill(
        &state.inner.pool,
        &state.inner.cfg.data_dir,
        &sandbox,
        &id,
        input,
        env,
    )
    .await
    .map_err(|message| AppError::bad_request("SKILL_RUN_FAILED", message))?;
    Ok(Json(result))
}
