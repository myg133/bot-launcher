//! Code intelligence and browser automation tools.

use super::*;

pub(super) async fn execute(
    def: &ToolDef,
    args: &Value,
    ctx: &ToolContext,
    obj: &serde_json::Map<String, Value>,
) -> Result<Value, Error> {
    let reject = |allowed: &[&str]| crate::tools::reject_unknown_args(obj, allowed);
    match def.name.as_str() {
        "code_map" => {
            reject(&[])?;
            let symbols = scan_code_symbols(&ctx.workdir, None);
            let mut files: HashMap<String, (String, usize)> = HashMap::new();
            for symbol in &symbols {
                let path = symbol["path"].as_str().unwrap_or("").to_string();
                let language = symbol["language"].as_str().unwrap_or("").to_string();
                let entry = files.entry(path).or_insert((language, 0));
                entry.1 += 1;
            }
            let mut list: Vec<Value> = files
                .into_iter()
                .map(|(path, (language, count))| json!({"path": path, "language": language, "symbols": count}))
                .collect();
            list.sort_by(|a, b| a["path"].as_str().cmp(&b["path"].as_str()));
            Ok(json!({"ok": true, "files": list, "totalSymbols": symbols.len()}))
        }
        "code_symbols" => {
            reject(&["path", "query"])?;
            let only = match crate::tools::string_arg(args, "path") {
                Some(path) => Some(resolve_ctx_read_path(ctx, path)?),
                None => None,
            };
            let mut symbols = scan_code_symbols(&ctx.workdir, only.as_deref());
            if let Some(query) = crate::tools::string_arg(args, "query") {
                let q = query.to_lowercase();
                symbols.retain(|s| s["name"].as_str().unwrap_or("").to_lowercase().contains(&q));
            }
            Ok(json!({"ok": true, "symbols": symbols}))
        }
        "code_outline" => {
            reject(&["path"])?;
            let raw = crate::tools::string_arg(args, "path")
                .ok_or_else(|| tool_string_error("INVALID_TOOL_ARGS", "缺少 path"))?;
            let path = resolve_ctx_read_path(ctx, raw)?;
            if !path.exists() {
                return Err(tool_string_error("FILE_NOT_FOUND", "文件不存在"));
            }
            let symbols = scan_code_symbols(&ctx.workdir, Some(&path));
            Ok(json!({"ok": true, "path": raw, "symbols": symbols}))
        }
        "code_navigate" => {
            reject(&["symbol", "kind"])?;
            let symbol = crate::tools::string_arg(args, "symbol")
                .filter(|v| !v.is_empty())
                .ok_or_else(|| tool_string_error("INVALID_TOOL_ARGS", "缺少 symbol"))?;
            let kind = crate::tools::string_arg(args, "kind").unwrap_or("both");
            let symbols = scan_code_symbols(&ctx.workdir, None);
            let definitions: Vec<Value> = if kind == "references" {
                Vec::new()
            } else {
                symbols
                    .iter()
                    .filter(|s| {
                        s["name"]
                            .as_str()
                            .map(|name| name == symbol || name.starts_with(&format!("{symbol}(")))
                            .unwrap_or(false)
                    })
                    .cloned()
                    .collect()
            };
            let refs: Vec<Value> = if kind == "definition" {
                Vec::new()
            } else {
                let mut matched = Vec::new();
                let mut stack = vec![ctx.workdir.clone()];
                let mut visited = 0usize;
                while let Some(dir) = stack.pop() {
                    visited += 1;
                    if visited > 800 || matched.len() >= 100 {
                        break;
                    }
                    let Ok(entries) = std::fs::read_dir(&dir) else { continue };
                    for entry in entries.flatten() {
                        let Ok(file_type) = entry.file_type() else { continue };
                        if file_type.is_symlink() {
                            continue;
                        }
                        let path = entry.path();
                        let name = entry.file_name().to_string_lossy().to_string();
                        if matches!(name.as_str(), ".git" | "target" | "node_modules" | ".cache") {
                            continue;
                        }
                        if file_type.is_dir() {
                            stack.push(path);
                        } else if path.to_str().map(|p| code_language(p).is_some()).unwrap_or(false) {
                            if let Ok(text) = std::fs::read_to_string(&path) {
                                let rel = path.strip_prefix(&ctx.workdir).unwrap_or(&path).to_string_lossy().to_string();
                                for (index, line) in text.lines().enumerate() {
                                    if line.contains(symbol) {
                                        matched.push(json!({"path": rel, "line": index + 1, "text": line.trim().chars().take(200).collect::<String>()}));
                                        if matched.len() >= 100 {
                                            break;
                                        }
                                    }
                                }
                            }
                        }
                    }
                }
                matched
            };
            Ok(json!({"ok": true, "symbol": symbol, "definitions": definitions, "references": refs}))
        }
        "browser_request" => {
            reject(&["method", "url", "headers", "body"])?;
            let url = crate::tools::string_arg(args, "url")
                .filter(|v| !v.is_empty())
                .ok_or_else(|| tool_string_error("INVALID_TOOL_ARGS", "缺少 url"))?;
            let method = crate::tools::string_arg(args, "method").unwrap_or("GET").to_ascii_uppercase();
            let builder = match method.as_str() {
                "GET" => ctx.http.get(url),
                "POST" => ctx.http.post(url),
                "PUT" => ctx.http.put(url),
                "PATCH" => ctx.http.patch(url),
                "DELETE" => ctx.http.delete(url),
                other => return Err(tool_string_error("INVALID_TOOL_ARGS", format!("不支持的 method: {other}"))),
            };
            let mut builder = builder.timeout(Duration::from_secs(20));
            if let Some(headers) = args.get("headers").and_then(Value::as_object) {
                for (key, value) in headers {
                    if let Some(value) = value.as_str() {
                        builder = builder.header(key, value);
                    }
                }
            }
            if let Some(body) = args.get("body") {
                if !body.is_null() {
                    builder = builder.json(body);
                }
            }
            let response = builder
                .send()
                .await
                .map_err(|e| tool_string_error("HTTP_REQUEST_FAILED", format!("HTTP 请求失败: {e}")))?;
            let status = response.status().as_u16();
            let headers: HashMap<String, String> = response
                .headers()
                .iter()
                .filter_map(|(k, v)| v.to_str().ok().map(|v| (k.to_string(), v.to_string())))
                .collect();
            let text = response.text().await.unwrap_or_default();
            let parsed = serde_json::from_str::<Value>(&text).ok();
            Ok(json!({
                "ok": (200..300).contains(&status),
                "status": status,
                "headers": headers,
                "text": text.chars().take(20_000).collect::<String>(),
                "json": parsed,
                "truncated": text.chars().count() > 20_000
            }))
        }
        "browser_upload" => {
            reject(&["selector", "path"])?;
            let selector = crate::tools::string_arg(args, "selector")
                .ok_or_else(|| tool_string_error("INVALID_TOOL_ARGS", "缺少 selector"))?;
            let raw = crate::tools::string_arg(args, "path")
                .ok_or_else(|| tool_string_error("INVALID_TOOL_ARGS", "缺少 path"))?;
            let path = resolve_ctx_read_path(ctx, raw)?;
            if !path.exists() {
                return Err(tool_string_error("FILE_NOT_FOUND", "上传文件不存在"));
            }
            ctx.browser
                .upload(selector, &path)
                .await
                .map_err(|e| tool_string_error("BROWSER_UPLOAD_FAILED", e))
        }
        "browser_download" => {
            reject(&["url", "path"])?;
            let url = crate::tools::string_arg(args, "url")
                .ok_or_else(|| tool_string_error("INVALID_TOOL_ARGS", "缺少 url"))?;
            let response = ctx
                .http
                .get(url)
                .timeout(Duration::from_secs(30))
                .send()
                .await
                .map_err(|e| tool_string_error("DOWNLOAD_FAILED", format!("下载失败: {e}")))?;
            if !response.status().is_success() {
                return Err(tool_string_error("DOWNLOAD_FAILED", format!("下载 HTTP {}", response.status())));
            }
            let bytes = response
                .bytes()
                .await
                .map_err(|e| tool_string_error("DOWNLOAD_FAILED", format!("读取下载内容失败: {e}")))?;
            let filename = url
                .split('?')
                .next()
                .unwrap_or("download.bin")
                .rsplit('/')
                .next()
                .unwrap_or("download.bin")
                .replace(['/', '\\'], "_");
            let default_name = format!("download-{filename}");
            let raw = crate::tools::string_arg(args, "path").unwrap_or(&default_name);
            let path = resolve_ctx_write_path(ctx, raw)?;
            check_folder_lock(ctx, &path).await?;
            if let Some(parent) = path.parent() {
                let _ = tokio::fs::create_dir_all(parent).await;
            }
            tokio::fs::write(&path, &bytes)
                .await
                .map_err(|e| tool_string_error("DOWNLOAD_FAILED", format!("保存下载失败: {e}")))?;
            Ok(json!({"ok": true, "url": url, "path": path.to_string_lossy(), "bytes": bytes.len()}))
        }
        "browser_cookies" => {
            reject(&[])?;
            ctx.browser
                .cookies()
                .await
                .map_err(|e| tool_string_error("BROWSER_COOKIES_FAILED", e))
        }
        "browser_new_tab" => {
            reject(&["url"])?;
            let url = crate::tools::string_arg(args, "url").unwrap_or("about:blank");
            ctx.browser
                .new_tab(url)
                .await
                .map_err(|e| tool_string_error("BROWSER_NEW_TAB_FAILED", e))
        }
        "browser_switch_tab" => {
            reject(&["tabId"])?;
            let tab_id = crate::tools::string_arg(args, "tabId")
                .ok_or_else(|| tool_string_error("INVALID_TOOL_ARGS", "缺少 tabId"))?;
            ctx.browser
                .switch_tab(tab_id)
                .await
                .map_err(|e| tool_string_error("BROWSER_SWITCH_TAB_FAILED", e))
        }
        "computer_status" => {
            reject(&[])?;
            let (blocked, allowed) = crate::cua::effective_rules(&ctx.pool)
                .await
                .unwrap_or_default();
            let a11y_status = crate::a11y::accessibility_status().await;
            let a11y_available = a11y_status
                .get("available")
                .and_then(Value::as_bool)
                .unwrap_or(false);
            let mut adapters = crate::computer::detect_backends();
            if let Some(map) = adapters.as_object_mut() {
                map.insert("blockedApps".into(), json!(blocked));
                map.insert("allowedApps".into(), json!(allowed));
                map.insert("screenshotTtlSeconds".into(), json!(300));
                map.insert("visionDetection".into(), crate::vision::status_json());
                map.insert("accessibility".into(), a11y_status);
                map.insert(
                    "features".into(),
                    json!({
                        "windowTargeting": true,
                        "regionCapture": true,
                        "screenshotFreshness": true,
                        "drag": true,
                        "comboKeys": true,
                        "accessibilityTree": a11y_available,
                        "elementActions": true,
                        "foregroundConfirm": true,
                        "pauseResume": true,
                        "emergencyStopAll": true,
                        "appRules": true,
                        "runStop": true,
                        "stepLog": true,
                        "visionImages": false,
                        "visionDetection": crate::vision::is_configured()
                    }),
                );
            }
            Ok(json!({"ok": true, "adapters": adapters}))
        }
        other => Err(crate::tools::tool_error(
            "TOOL_NOT_REGISTERED",
            format!("平台未注册工具 {other}"),
            false,
        )),
    }
}
