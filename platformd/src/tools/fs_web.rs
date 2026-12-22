//! File, command, web, and browser tool handlers.

use super::*;
use crate::net::is_private_host;

pub(super) async fn execute(
    name: &str,
    obj: &serde_json::Map<String, Value>,
    args: &Value,
    notes_dir: &Path,
    ctx: &ToolContext,
) -> Result<Value, Error> {
    match name {
        "get_time" => {
            reject_unknown_args(obj, &["timezone"])?;
            let now: chrono::DateTime<FixedOffset> = match string_arg(args, "timezone") {
                None | Some("local") => Local::now().fixed_offset(),
                Some("UTC") => Utc::now().fixed_offset(),
                Some("Asia/Shanghai") => {
                    let offset = FixedOffset::east_opt(8 * 3600)
                        .ok_or_else(|| tool_error("INTERNAL_ERROR", "无法构造时区偏移", false))?;
                    Utc::now().with_timezone(&offset)
                }
                Some(_) => {
                    return Err(tool_error(
                        "UNSUPPORTED_TIMEZONE",
                        "当前仅支持 Asia/Shanghai、UTC 或 local",
                        true,
                    ));
                }
            };
            Ok(json!({
                "ok": true,
                "timezone": string_arg(args, "timezone").unwrap_or("local"),
                "iso": now.to_rfc3339(),
                "unix": now.timestamp()
            }))
        }
        "list_notes" => {
            reject_unknown_args(obj, &[])?;
            tokio::fs::create_dir_all(notes_dir).await.map_err(|e| {
                tool_error("NOTES_IO_ERROR", format!("无法访问笔记目录: {e}"), false)
            })?;
            let mut entries = tokio::fs::read_dir(notes_dir).await.map_err(|e| {
                tool_error("NOTES_IO_ERROR", format!("无法读取笔记目录: {e}"), false)
            })?;
            let mut names = Vec::new();
            while let Some(entry) = entries.next_entry().await.map_err(|e| {
                tool_error("NOTES_IO_ERROR", format!("读取笔记目录失败: {e}"), false)
            })? {
                let file_name = entry.file_name().to_string_lossy().to_string();
                if file_name.ends_with(".md") {
                    names.push(file_name);
                }
            }
            names.sort();
            Ok(json!({ "ok": true, "notes": names }))
        }
        "write_note" => {
            reject_unknown_args(obj, &["title", "body"])?;
            let title = string_arg(args, "title")
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .ok_or_else(|| tool_error("INVALID_TOOL_ARGS", "缺少标题 title", true))?;
            let body = string_arg(args, "body")
                .ok_or_else(|| tool_error("INVALID_TOOL_ARGS", "缺少正文 body", true))?;
            if title.chars().count() > 120 {
                return Err(tool_error("INVALID_TOOL_ARGS", "标题不能超过 120 个字符", true));
            }
            if body.chars().count() > 100_000 {
                return Err(tool_error("INVALID_TOOL_ARGS", "正文不能超过 100000 个字符", true));
            }
            tokio::fs::create_dir_all(notes_dir).await.map_err(|e| {
                tool_error("NOTES_IO_ERROR", format!("无法创建笔记目录: {e}"), false)
            })?;
            let note_id = format!("note-{}", Uuid::new_v4().simple());
            let path = notes_dir.join(format!("{note_id}.md"));
            let content = format!("# {title}\n\n{body}\n");
            tokio::fs::write(&path, content.as_bytes()).await.map_err(|e| {
                tool_error("NOTES_IO_ERROR", format!("保存笔记失败: {e}"), false)
            })?;
            Ok(json!({
                "ok": true,
                "noteId": note_id,
                "title": title,
                "bytes": content.len()
            }))
        }
        "read_file" => {
            reject_unknown_args(obj, &["path", "start_line", "end_line"])?;
            let raw = string_arg(args, "path")
                .ok_or_else(|| tool_error("INVALID_TOOL_ARGS", "缺少 path", true))?;
            let path = resolve_work_read_path(ctx, Some(raw))?;
            let metadata = tokio::fs::metadata(&path)
                .await
                .map_err(|e| tool_error("FILE_NOT_FOUND", format!("无法读取文件: {e}"), true))?;
            if metadata.len() > 5 * 1024 * 1024 {
                return Err(tool_error("FILE_TOO_LARGE", "文件超过 5MB 上限", false));
            }
            let bytes = tokio::fs::read(&path)
                .await
                .map_err(|e| tool_error("FILE_READ_FAILED", format!("读取文件失败: {e}"), true))?;
            let content = String::from_utf8_lossy(&bytes);
            let lines: Vec<&str> = content.split('\n').collect();
            let total = lines.len();
            let start = int_arg(args, "start_line").unwrap_or(1).max(1) as usize;
            let end = int_arg(args, "end_line").unwrap_or(total as i64).max(start as i64) as usize;
            let end = end.min(total);
            let selected = if start <= total {
                lines[start - 1..end].join("\n")
            } else {
                String::new()
            };
            let text: String = selected.chars().take(200_000).collect();
            let truncated = text.len() < selected.len() || start > 1 || end < total;
            Ok(json!({
                "ok": true,
                "path": raw,
                "text": text,
                "startLine": start,
                "endLine": end,
                "totalLines": total,
                "truncated": truncated
            }))
        }
        "write_file" => {
            reject_unknown_args(obj, &["path", "content"])?;
            let raw = string_arg(args, "path")
                .ok_or_else(|| tool_error("INVALID_TOOL_ARGS", "缺少 path", true))?;
            let content = string_arg(args, "content")
                .ok_or_else(|| tool_error("INVALID_TOOL_ARGS", "缺少 content", true))?;
            let path = resolve_work_write_path(ctx, Some(raw))?;
            crate::advanced::check_folder_lock(ctx, &path).await?;
            if let Some(parent) = path.parent() {
                tokio::fs::create_dir_all(parent).await.map_err(|e| {
                    tool_error("FILE_WRITE_FAILED", format!("创建目录失败: {e}"), false)
                })?;
            }
            tokio::fs::write(&path, content.as_bytes())
                .await
                .map_err(|e| tool_error("FILE_WRITE_FAILED", format!("写入文件失败: {e}"), false))?;
            Ok(json!({"ok": true, "path": raw, "bytes": content.len()}))
        }
        "edit_file" => {
            reject_unknown_args(obj, &["path", "old_text", "new_text", "replace_all"])?;
            let raw = string_arg(args, "path")
                .ok_or_else(|| tool_error("INVALID_TOOL_ARGS", "缺少 path", true))?;
            let old_text = string_arg(args, "old_text")
                .filter(|s| !s.is_empty())
                .ok_or_else(|| tool_error("INVALID_TOOL_ARGS", "old_text 不能为空", true))?;
            let new_text = string_arg(args, "new_text")
                .ok_or_else(|| tool_error("INVALID_TOOL_ARGS", "缺少 new_text", true))?;
            let replace_all = bool_arg(args, "replace_all").unwrap_or(false);
            let path = resolve_work_write_path(ctx, Some(raw))?;
            crate::advanced::check_folder_lock(ctx, &path).await?;
            let content = tokio::fs::read_to_string(&path)
                .await
                .map_err(|e| tool_error("FILE_READ_FAILED", format!("读取文件失败: {e}"), true))?;
            let count = content.matches(old_text).count();
            if count == 0 {
                return Err(tool_error("EDIT_NOT_FOUND", "文件中找不到 old_text", true));
            }
            if count > 1 && !replace_all {
                return Err(tool_error(
                    "EDIT_NOT_UNIQUE",
                    format!("old_text 匹配到 {count} 处；请提供更多上下文或设置 replace_all=true"),
                    true,
                ));
            }
            let updated = if replace_all {
                content.replace(old_text, new_text)
            } else {
                content.replacen(old_text, new_text, 1)
            };
            tokio::fs::write(&path, updated.as_bytes())
                .await
                .map_err(|e| tool_error("FILE_WRITE_FAILED", format!("写入文件失败: {e}"), false))?;
            Ok(json!({"ok": true, "path": raw, "replaced": if replace_all { count } else { 1 }}))
        }
        "list_dir" => {
            reject_unknown_args(obj, &["path"])?;
            let raw = string_arg(args, "path").unwrap_or(".");
            let path = resolve_work_read_path(ctx, Some(raw))?;
            let mut dir = tokio::fs::read_dir(&path)
                .await
                .map_err(|e| tool_error("DIR_READ_FAILED", format!("读取目录失败: {e}"), true))?;
            let mut entries = Vec::new();
            while let Some(entry) = dir
                .next_entry()
                .await
                .map_err(|e| tool_error("DIR_READ_FAILED", format!("读取目录失败: {e}"), true))?
            {
                let metadata = entry.metadata().await.ok();
                entries.push(json!({
                    "name": entry.file_name().to_string_lossy(),
                    "isDir": metadata.as_ref().map(|m| m.is_dir()).unwrap_or(false),
                    "size": metadata.as_ref().map(|m| m.len()).unwrap_or(0),
                }));
            }
            entries.sort_by(|a, b| a["name"].as_str().cmp(&b["name"].as_str()));
            Ok(json!({"ok": true, "path": raw, "entries": entries}))
        }
        "find_files" => {
            reject_unknown_args(obj, &["pattern", "path"])?;
            let pattern = string_arg(args, "pattern")
                .filter(|s| !s.is_empty())
                .ok_or_else(|| tool_error("INVALID_TOOL_ARGS", "缺少 pattern", true))?;
            let root = resolve_work_read_path(ctx, string_arg(args, "path"))?;
            let mut matches = Vec::new();
            let mut stack = vec![root.clone()];
            let mut visited = 0usize;
            while let Some(dir) = stack.pop() {
                visited += 1;
                if visited > 500 {
                    break;
                }
                let Ok(mut entries) = tokio::fs::read_dir(&dir).await else {
                    continue;
                };
                while let Ok(Some(entry)) = entries.next_entry().await {
                    let name = entry.file_name().to_string_lossy().to_string();
                    if name == ".git" || name == "target" || name == "node_modules" {
                        continue;
                    }
                    let Ok(file_type) = entry.file_type().await else { continue };
                    if file_type.is_symlink() {
                        continue;
                    }
                    let path = entry.path();
                    let Ok(meta) = entry.metadata().await else { continue };
                    if meta.is_dir() {
                        stack.push(path);
                    } else {
                        let rel = path
                            .strip_prefix(&ctx.workdir)
                            .unwrap_or(&path)
                            .to_string_lossy()
                            .to_string();
                        if simple_glob_match(pattern, &rel) || simple_glob_match(pattern, &name) {
                            matches.push(rel);
                            if matches.len() >= 500 {
                                break;
                            }
                        }
                    }
                }
                if matches.len() >= 500 {
                    break;
                }
            }
            matches.sort();
            Ok(json!({"ok": true, "pattern": pattern, "matches": matches, "truncated": matches.len() >= 500}))
        }
        "search_text" => {
            reject_unknown_args(obj, &["query", "path", "case_sensitive"])?;
            let query = string_arg(args, "query")
                .filter(|s| !s.is_empty())
                .ok_or_else(|| tool_error("INVALID_TOOL_ARGS", "缺少 query", true))?;
            let case_sensitive = bool_arg(args, "case_sensitive").unwrap_or(false);
            let needle = if case_sensitive {
                query.to_string()
            } else {
                query.to_lowercase()
            };
            let root = resolve_work_read_path(ctx, string_arg(args, "path"))?;
            let mut results = Vec::new();
            let mut stack = vec![root];
            let mut visited = 0usize;
            while let Some(dir) = stack.pop() {
                visited += 1;
                if visited > 500 || results.len() >= 100 {
                    break;
                }
                let Ok(mut entries) = tokio::fs::read_dir(&dir).await else {
                    continue;
                };
                while let Ok(Some(entry)) = entries.next_entry().await {
                    let name = entry.file_name().to_string_lossy().to_string();
                    if name == ".git" || name == "target" || name == "node_modules" {
                        continue;
                    }
                    let Ok(file_type) = entry.file_type().await else { continue };
                    if file_type.is_symlink() {
                        continue;
                    }
                    let path = entry.path();
                    let Ok(meta) = entry.metadata().await else { continue };
                    if meta.is_dir() {
                        stack.push(path);
                        continue;
                    }
                    if meta.is_file() && meta.len() <= 1024 * 1024 && is_probably_text(&path) {
                        if let Ok(content) = tokio::fs::read_to_string(&path).await {
                            for (index, line) in content.lines().enumerate() {
                                let hit = if case_sensitive {
                                    line.contains(&needle)
                                } else {
                                    line.to_lowercase().contains(&needle)
                                };
                                if hit {
                                    let rel = path
                                        .strip_prefix(&ctx.workdir)
                                        .unwrap_or(&path)
                                        .to_string_lossy()
                                        .to_string();
                                    results.push(json!({
                                        "path": rel,
                                        "line": index + 1,
                                        "text": line.chars().take(400).collect::<String>()
                                    }));
                                    if results.len() >= 100 {
                                        break;
                                    }
                                }
                            }
                        }
                    }
                }
            }
            Ok(json!({"ok": true, "query": query, "matches": results, "truncated": results.len() >= 100}))
        }
        "trash_file" => {
            reject_unknown_args(obj, &["path"])?;
            let raw = string_arg(args, "path")
                .ok_or_else(|| tool_error("INVALID_TOOL_ARGS", "缺少 path", true))?;
            if raw == "." || raw.is_empty() {
                return Err(tool_error("INVALID_TOOL_ARGS", "不能移动工作目录根目录", true));
            }
            let path = resolve_work_write_path(ctx, Some(raw))?;
            if !path.exists() {
                return Err(tool_error("FILE_NOT_FOUND", "目标不存在", true));
            }
            let trash_dir = ctx.data_dir.join("trash");
            tokio::fs::create_dir_all(&trash_dir)
                .await
                .map_err(|e| tool_error("TRASH_FAILED", format!("创建回收站失败: {e}"), false))?;
            let name = path
                .file_name()
                .map(|n| n.to_string_lossy().to_string())
                .unwrap_or_else(|| "item".into());
            let dest = trash_dir.join(format!("{}_{}", Uuid::new_v4().simple(), name));
            tokio::fs::rename(&path, &dest)
                .await
                .map_err(|e| tool_error("TRASH_FAILED", format!("移入回收站失败: {e}"), false))?;
            Ok(json!({"ok": true, "path": raw, "trashPath": dest.to_string_lossy()}))
        }
        "run_command" => {
            reject_unknown_args(obj, &["command", "timeout_seconds", "pty"])?;
            let command = string_arg(args, "command")
                .filter(|s| !s.trim().is_empty())
                .ok_or_else(|| tool_error("INVALID_TOOL_ARGS", "缺少 command", true))?;
            let timeout_secs = int_arg(args, "timeout_seconds").unwrap_or(60).clamp(1, 300) as u64;
            let pty = bool_arg(args, "pty").unwrap_or(false);
            tokio::fs::create_dir_all(&ctx.workdir)
                .await
                .map_err(|e| tool_error("WORKDIR_FAILED", format!("创建工作目录失败: {e}"), false))?;
            let mut prepared = crate::sandbox::prepare_shell_command(
                &ctx.sandbox,
                &ctx.workdir,
                command,
                pty,
            )
            .map_err(|message| tool_error("SANDBOX_FAILED", message, false))?;
            let sandboxed = prepared.sandboxed;
            let future = prepared
                .command
                .stdin(Stdio::null())
                .stdout(Stdio::piped())
                .stderr(Stdio::piped())
                .kill_on_drop(true)
                .output();
            let output = tokio::time::timeout(Duration::from_secs(timeout_secs), future).await;
            match output {
                Ok(Ok(output)) => {
                    let stdout: String = truncate_text(&String::from_utf8_lossy(&output.stdout), 65_536);
                    let stderr: String = truncate_text(&String::from_utf8_lossy(&output.stderr), 65_536);
                    let exit_code = output.status.code();
                    Ok(json!({
                        "ok": output.status.success(),
                        "exitCode": exit_code,
                        "stdout": stdout,
                        "stderr": stderr,
                        "timedOut": false,
                        "sandboxed": sandboxed,
                        "pty": pty
                    }))
                }
                Ok(Err(error)) => Err(tool_error(
                    "COMMAND_FAILED",
                    format!("无法启动命令: {error}"),
                    false,
                )),
                Err(_) => Ok(json!({
                    "ok": false,
                    "timedOut": true,
                    "stdout": "",
                    "stderr": format!("命令超过 {timeout_secs} 秒未结束，已终止"),
                    "exitCode": null,
                    "sandboxed": sandboxed,
                    "pty": pty
                })),
            }
        }
        "web_fetch" => {
            reject_unknown_args(obj, &["url", "max_chars"])?;
            let url = string_arg(args, "url")
                .filter(|s| !s.is_empty())
                .ok_or_else(|| tool_error("INVALID_TOOL_ARGS", "缺少 url", true))?;
            let parsed = reqwest::Url::parse(url)
                .map_err(|_| tool_error("INVALID_URL", "URL 格式无效", true))?;
            if !matches!(parsed.scheme(), "http" | "https") {
                return Err(tool_error("INVALID_URL", "只支持 http/https", true));
            }
            if let Some(host) = parsed.host_str() {
                if is_private_host(host) {
                    return Err(tool_error(
                        "WEB_PRIVATE_BLOCKED",
                        "出于安全原因禁止访问本机或内网地址",
                        false,
                    ));
                }
            }
            let max_chars = int_arg(args, "max_chars").unwrap_or(20_000).clamp(100, 200_000) as usize;
            let response = ctx
                .http
                .get(parsed)
                .timeout(Duration::from_secs(20))
                .send()
                .await
                .map_err(|e| tool_error("WEB_FETCH_FAILED", format!("请求失败: {e}"), true))?;
            let status = response.status();
            let content_type = response
                .headers()
                .get(reqwest::header::CONTENT_TYPE)
                .and_then(|v| v.to_str().ok())
                .unwrap_or("")
                .to_string();
            let body = response
                .text()
                .await
                .map_err(|e| tool_error("WEB_FETCH_FAILED", format!("读取响应失败: {e}"), true))?;
            let body: String = body.chars().take(1_000_000).collect();
            let text = if content_type.contains("html") || body.trim_start().starts_with('<') {
                strip_html(&body)
            } else {
                body
            };
            Ok(json!({
                "ok": status.is_success(),
                "status": status.as_u16(),
                "contentType": content_type,
                "url": url,
                "text": truncate_text(text.trim(), max_chars)
            }))
        }
        "web_search" => {
            reject_unknown_args(obj, &["query", "max_results"])?;
            let query = string_arg(args, "query")
                .filter(|s| !s.trim().is_empty())
                .ok_or_else(|| tool_error("INVALID_TOOL_ARGS", "缺少 query", true))?;
            let max_results = int_arg(args, "max_results").unwrap_or(5).clamp(1, 20) as usize;
            let encoded = percent_encode(query);
            let url = format!("https://html.duckduckgo.com/html/?q={encoded}");
            let response = ctx
                .http
                .get(&url)
                .header("User-Agent", "Mozilla/5.0 (X11; Linux x86_64) AppleWebKit/537.36")
                .timeout(Duration::from_secs(20))
                .send()
                .await
                .map_err(|e| tool_error("WEB_SEARCH_FAILED", format!("搜索请求失败: {e}"), true))?;
            if !response.status().is_success() {
                return Err(tool_error(
                    "WEB_SEARCH_FAILED",
                    format!("搜索服务返回 HTTP {}", response.status().as_u16()),
                    true,
                ));
            }
            let html = response
                .text()
                .await
                .map_err(|e| tool_error("WEB_SEARCH_FAILED", format!("读取搜索结果失败: {e}"), true))?;
            let results = parse_duckduckgo_results(&html, max_results);
            if results.is_empty() {
                return Err(tool_error(
                    "WEB_SEARCH_EMPTY",
                    "搜索服务未返回可解析结果（可能被限流或网络受限）",
                    true,
                ));
            }
            Ok(json!({"ok": true, "query": query, "results": results}))
        }
        "browser_open" => {
            reject_unknown_args(obj, &["url"])?;
            ctx.browser
                .open(string_arg(args, "url"))
                .await
                .map_err(|message| tool_error("BROWSER_OPEN_FAILED", message, true))
        }
        "browser_navigate" => {
            reject_unknown_args(obj, &["url"])?;
            let url = string_arg(args, "url")
                .filter(|value| !value.trim().is_empty())
                .ok_or_else(|| tool_error("INVALID_TOOL_ARGS", "缺少 url", true))?;
            ctx.browser
                .navigate(url)
                .await
                .map_err(|message| tool_error("BROWSER_NAVIGATE_FAILED", message, true))
        }
        "browser_back" => {
            reject_unknown_args(obj, &[])?;
            ctx.browser
                .back()
                .await
                .map_err(|message| tool_error("BROWSER_BACK_FAILED", message, true))
        }
        "browser_snapshot" => {
            reject_unknown_args(obj, &[])?;
            ctx.browser
                .snapshot()
                .await
                .map_err(|message| tool_error("BROWSER_SNAPSHOT_FAILED", message, true))
        }
        "browser_click" => {
            reject_unknown_args(obj, &["ref", "selector"])?;
            ctx.browser
                .click(string_arg(args, "ref"), string_arg(args, "selector"))
                .await
                .map_err(|message| tool_error("BROWSER_CLICK_FAILED", message, true))
        }
        "browser_type" => {
            reject_unknown_args(obj, &["ref", "selector", "text"])?;
            let text = string_arg(args, "text")
                .ok_or_else(|| tool_error("INVALID_TOOL_ARGS", "缺少 text", true))?;
            ctx.browser
                .type_text(string_arg(args, "ref"), string_arg(args, "selector"), text)
                .await
                .map_err(|message| tool_error("BROWSER_TYPE_FAILED", message, true))
        }
        "browser_screenshot" => {
            reject_unknown_args(obj, &["path"])?;
            let default_name = format!(
                "browser-screenshot-{}.png",
                Utc::now().timestamp_millis()
            );
            let raw = string_arg(args, "path").unwrap_or(&default_name);
            let path = resolve_work_write_path(ctx, Some(raw))?;
            let result = ctx
                .browser
                .screenshot(&path)
                .await
                .map_err(|message| tool_error("BROWSER_SCREENSHOT_FAILED", message, true))?;
            Ok(json!({
                "ok": true,
                "path": raw,
                "bytes": result.get("bytes").cloned().unwrap_or(json!(0))
            }))
        }
        "browser_tabs" => {
            reject_unknown_args(obj, &[])?;
            ctx.browser
                .tabs()
                .await
                .map_err(|message| tool_error("BROWSER_TABS_FAILED", message, true))
        }
        "browser_wait" => {
            reject_unknown_args(obj, &["milliseconds"])?;
            let milliseconds = int_arg(args, "milliseconds")
                .ok_or_else(|| tool_error("INVALID_TOOL_ARGS", "缺少 milliseconds", true))?
                .clamp(0, 10_000) as u64;
            tokio::time::sleep(Duration::from_millis(milliseconds)).await;
            Ok(json!({"ok": true, "waitedMs": milliseconds}))
        }
        "browser_close" => {
            reject_unknown_args(obj, &[])?;
            ctx.browser
                .close()
                .await
                .map_err(|message| tool_error("BROWSER_CLOSE_FAILED", message, true))
        }
        _ => Err(tool_error(
            "INTERNAL_ERROR",
            format!("工具未分配到文件/Web模块: {name}"),
            false,
        )),
    }
}
