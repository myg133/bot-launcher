//! Workspace, sandbox runtime, and background task tools.

use super::*;

pub(super) async fn execute(
    def: &ToolDef,
    args: &Value,
    ctx: &ToolContext,
    obj: &serde_json::Map<String, Value>,
) -> Result<Value, Error> {
    let reject = |allowed: &[&str]| crate::tools::reject_unknown_args(obj, allowed);
    match def.name.as_str() {
        "apply_patch" => {
            reject(&["patch", "path", "old_text", "new_text", "replace_all"])?;
            let mut applied = Vec::new();
            if let Some(patch) = crate::tools::string_arg(args, "patch") {
                let patched = apply_unified_patch_text(ctx, patch)?;
                for (path, content) in patched {
                    crate::advanced::check_folder_lock(ctx, &path).await?;
                    if let Some(parent) = path.parent() {
                        tokio::fs::create_dir_all(parent)
                            .await
                            .map_err(|e| tool_string_error("PATCH_WRITE_FAILED", format!("创建目录失败: {e}")))?;
                    }
                    tokio::fs::write(&path, content.as_bytes())
                        .await
                        .map_err(|e| tool_string_error("PATCH_WRITE_FAILED", format!("写入补丁失败: {e}")))?;
                    applied.push(json!({"path": path.to_string_lossy(), "bytes": content.len()}));
                }
            } else {
                let raw = crate::tools::string_arg(args, "path")
                    .ok_or_else(|| tool_string_error("INVALID_PATCH", "需要 path 或 patch"))?;
                let old_text = crate::tools::string_arg(args, "old_text")
                    .filter(|v| !v.is_empty())
                    .ok_or_else(|| tool_string_error("INVALID_PATCH", "缺少 old_text"))?;
                let new_text = crate::tools::string_arg(args, "new_text")
                    .ok_or_else(|| tool_string_error("INVALID_PATCH", "缺少 new_text"))?;
                let path = resolve_ctx_write_path(ctx, raw)?;
                check_folder_lock(ctx, &path).await?;
                let content = tokio::fs::read_to_string(&path)
                    .await
                    .map_err(|e| tool_string_error("FILE_READ_FAILED", format!("读取文件失败: {e}")))?;
                let replace_all = crate::tools::bool_arg(args, "replace_all").unwrap_or(false);
                let count = content.matches(old_text).count();
                if count == 0 {
                    return Err(tool_string_error("PATCH_CONTEXT_NOT_FOUND", "找不到 old_text"));
                }
                if count > 1 && !replace_all {
                    return Err(tool_string_error("PATCH_NOT_UNIQUE", "old_text 多处匹配"));
                }
                let updated = if replace_all {
                    content.replace(old_text, new_text)
                } else {
                    content.replacen(old_text, new_text, 1)
                };
                tokio::fs::write(&path, updated.as_bytes())
                    .await
                    .map_err(|e| tool_string_error("PATCH_WRITE_FAILED", format!("写入失败: {e}")))?;
                applied.push(json!({"path": raw, "replaced": if replace_all { count } else { 1 }}));
            }
            Ok(json!({"ok": true, "files": applied}))
        }
        "sandbox_adapters" => {
            reject(&[])?;
            Ok(json!({"ok": true, "adapters": crate::sandbox::platform_adapters()}))
        }
        "python_run" | "js_run" => {
            reject(&["code", "timeoutSeconds"])?;
            let code = crate::tools::string_arg(args, "code")
                .ok_or_else(|| tool_string_error("INVALID_TOOL_ARGS", "缺少 code"))?;
            let timeout = crate::tools::int_arg(args, "timeoutSeconds").unwrap_or(30).clamp(1, 120) as u64;
            let (program, ext, runtime_code, command_prefix) = if def.name == "python_run" {
                let (program, prefix) = if crate::platform::command_exists("python3") {
                    ("python3", "")
                } else if crate::platform::command_exists("python") {
                    ("python", "")
                } else if crate::platform::command_exists("py") {
                    ("py", "-3 ")
                } else {
                    return Err(tool_string_error(
                        "RUNTIME_UNAVAILABLE",
                        "未找到 python3/python/py",
                    ));
                };
                (
                    program,
                    "py",
                    "import sys\nexec(compile(sys.stdin.read(), '<bot-launcher>', 'exec'))",
                    prefix,
                )
            } else {
                let Some(candidate) = ["node", "bun", "deno"]
                    .into_iter()
                    .find(|candidate| crate::platform::command_exists(candidate))
                else {
                    return Err(tool_string_error("RUNTIME_UNAVAILABLE", "未找到 node/bun/deno"));
                };
                (
                    candidate,
                    "js",
                    "eval(require('fs').readFileSync(0, 'utf8'))",
                    "",
                )
            };
            let file_name = format!(".bot-launcher-run-{}.{ext}", uuid::Uuid::new_v4().simple());
            let script_path = resolve_ctx_write_path(ctx, &file_name)?;
            tokio::fs::create_dir_all(&ctx.workdir)
                .await
                .map_err(|e| tool_string_error("RUNTIME_FAILED", format!("创建工作目录失败: {e}")))?;
            tokio::fs::write(&script_path, runtime_code)
                .await
                .map_err(|e| tool_string_error("RUNTIME_FAILED", format!("写入运行脚本失败: {e}")))?;
            let command_str = format!("{program} {command_prefix}{file_name}");
            let prepared = crate::sandbox::prepare_shell_command(&ctx.sandbox, &ctx.workdir, &command_str, false)
                .map_err(|e| tool_string_error("SANDBOX_FAILED", e))?;
            let mut builder = prepared.command;
            builder
                .stdin(std::process::Stdio::piped())
                .stdout(std::process::Stdio::piped())
                .stderr(std::process::Stdio::piped())
                .kill_on_drop(true);
            let mut child = builder
                .spawn()
                .map_err(|e| tool_string_error("RUNTIME_FAILED", format!("启动运行时失败: {e}")))?;
            if let Some(mut stdin) = child.stdin.take() {
                let _ = stdin.write_all(code.as_bytes()).await;
            }
            let output = tokio::time::timeout(Duration::from_secs(timeout), child.wait_with_output())
                .await
                .map_err(|_| tool_string_error("RUNTIME_TIMEOUT", "运行超时"))?
                .map_err(|e| tool_string_error("RUNTIME_FAILED", format!("等待运行失败: {e}")))?;
            let _ = tokio::fs::remove_file(&script_path).await;
            Ok(json!({
                "ok": output.status.success(),
                "exitCode": output.status.code(),
                "stdout": String::from_utf8_lossy(&output.stdout).chars().take(50_000).collect::<String>(),
                "stderr": String::from_utf8_lossy(&output.stderr).chars().take(50_000).collect::<String>(),
                "sandboxed": prepared.sandboxed,
                "runtime": program
            }))
        }
        "background_recover" => {
            reject(&["taskId"])?;
            let state = require_state(ctx)?;
            let task_id = crate::tools::string_arg(args, "taskId")
                .ok_or_else(|| tool_string_error("INVALID_TOOL_ARGS", "缺少 taskId"))?;
            let row = sqlx::query("SELECT * FROM background_tasks WHERE id = ? AND status IN ('lost','failed')")
                .bind(task_id)
                .fetch_optional(&state.inner.pool)
                .await
                .map_err(db_err)?
                .ok_or_else(|| tool_string_error("TASK_NOT_RECOVERABLE", "后台任务不存在或不是 lost/failed"))?;
            let session_id: String = row.try_get("session_id").unwrap_or_default();
            let bot_id: Option<String> = row.try_get("bot_id").ok().flatten();
            let command: String = row.try_get("command").unwrap_or_default();
            let pty: i64 = row.try_get("pty").unwrap_or(0);
            let workdir = row
                .try_get::<Option<String>, _>("workdir")
                .ok()
                .flatten()
                .filter(|v| !v.trim().is_empty())
                .map(PathBuf::from)
                .unwrap_or_else(|| state.inner.cfg.data_dir.join("workspaces").join(&session_id));
            let sandbox = state.inner.settings.read().await.sandbox.clone();
            let value = state
                .inner
                .background
                .spawn_task(
                    &state.inner.pool,
                    &state.inner.cfg.data_dir,
                    &workdir,
                    &session_id,
                    bot_id.as_deref(),
                    &command,
                    &sandbox,
                    pty != 0,
                )
                .await
                .map_err(|e| tool_string_error("BACKGROUND_RECOVER_FAILED", e))?;
            if let Some(new_id) = value.get("taskId").and_then(Value::as_str) {
                let _ = sqlx::query("UPDATE background_tasks SET recovered_from = ? WHERE id = ?")
                    .bind(task_id)
                    .bind(new_id)
                    .execute(&state.inner.pool)
                    .await;
            }
            Ok(json!({"ok": true, "recoveredFrom": task_id, "task": value}))
        }
        other => Err(crate::tools::tool_error(
            "TOOL_NOT_REGISTERED",
            format!("平台未注册工具 {other}"),
            false,
        )),
    }
}
