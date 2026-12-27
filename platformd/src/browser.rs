//! Headless Chromium automation over the DevTools Protocol (CDP).
//!
//! A single browser instance is kept per platformd process and shared by all
//! tool calls. Browser processes and their temporary profile are cleaned up on
//! `close()` or when the daemon shuts down.

use base64::Engine;
use futures_util::{SinkExt, StreamExt};
use serde_json::{json, Value};
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::Duration;
use tokio::net::TcpListener;
use tokio::process::{Child, Command};
use tokio::sync::Mutex;
use tokio_tungstenite::tungstenite::Message;
use tokio_tungstenite::{connect_async, MaybeTlsStream, WebSocketStream};
use uuid::Uuid;

type Ws = WebSocketStream<MaybeTlsStream<tokio::net::TcpStream>>;

fn browser_candidates() -> Vec<String> {
    let platform = crate::platform::current();
    let mut explicit: Option<String> = None;
    if let Ok(binary) = std::env::var("BOT_LAUNCHER_BROWSER") {
        let trimmed = binary.trim();
        if !trimmed.is_empty() {
            explicit = Some(trimmed.to_string());
        }
    }
    if let Some(binary) = explicit {
        return vec![binary];
    }
    let mut named: Vec<&str> = Vec::new();
    let mut paths: Vec<PathBuf> = Vec::new();
    match platform {
        crate::platform::PlatformKind::MacOs => {
            named.extend(["chromium", "google-chrome", "chrome", "microsoft-edge"]);
            for app in [
                "/Applications/Google Chrome.app/Contents/MacOS/Google Chrome",
                "/Applications/Chromium.app/Contents/MacOS/Chromium",
                "/Applications/Microsoft Edge.app/Contents/MacOS/Microsoft Edge",
                "/Applications/Brave Browser.app/Contents/MacOS/Brave Browser",
            ] {
                paths.push(PathBuf::from(app));
            }
        }
        crate::platform::PlatformKind::Windows => {
            named.extend(["chrome", "msedge", "chromium"]);
            for key in ["PROGRAMFILES", "PROGRAMFILES(X86)", "LOCALAPPDATA"] {
                if let Ok(base) = std::env::var(key) {
                    let base = PathBuf::from(base);
                    for rel in [
                        r"Google\Chrome\Application\chrome.exe",
                        r"Chromium\Application\chrome.exe",
                        r"Microsoft\Edge\Application\msedge.exe",
                    ] {
                        paths.push(base.join(rel));
                    }
                }
            }
        }
        _ => {
            named.extend([
                "chromium",
                "chromium-browser",
                "google-chrome",
                "google-chrome-stable",
                "chrome",
                "microsoft-edge",
                "microsoft-edge-stable",
            ]);
        }
    }
    let mut resolved = Vec::new();
    for name in named {
        if let Some(path) = crate::platform::find_executable(name) {
            let text = path.to_string_lossy().to_string();
            if !resolved.contains(&text) {
                resolved.push(text);
            }
        }
    }
    for path in paths {
        if path.is_file() {
            let text = path.to_string_lossy().to_string();
            if !resolved.contains(&text) {
                resolved.push(text);
            }
        }
    }
    if resolved.is_empty() {
        // Keep a few names so the launch error reports a concrete missing binary.
        let fallback = if platform == crate::platform::PlatformKind::Windows {
            vec!["chrome".to_string(), "msedge".to_string()]
        } else {
            vec!["chromium".to_string(), "google-chrome".to_string()]
        };
        return fallback;
    }
    resolved
}

pub struct BrowserManager {
    state: Mutex<Option<BrowserSession>>,
    data_dir: PathBuf,
    http: reqwest::Client,
}

struct BrowserSession {
    child: Child,
    port: u16,
    ws: Ws,
    next_id: u64,
    profile_dir: PathBuf,
    persistent: bool,
}

impl BrowserManager {
    pub fn new(data_dir: PathBuf) -> Self {
        Self {
            state: Mutex::new(None),
            data_dir,
            http: reqwest::Client::builder()
                .no_proxy()
                .connect_timeout(Duration::from_secs(2))
                .timeout(Duration::from_secs(5))
                .build()
                .unwrap_or_else(|_| reqwest::Client::new()),
        }
    }

    async fn ensure<'a>(
        &'a self,
    ) -> Result<tokio::sync::MutexGuard<'a, Option<BrowserSession>>, String> {
        let mut guard = self.state.lock().await;
        if guard.is_none() {
            *guard = Some(self.launch().await?);
        }
        Ok(guard)
    }

    async fn launch(&self) -> Result<BrowserSession, String> {
        let listener = TcpListener::bind("127.0.0.1:0")
            .await
            .map_err(|e| format!("无法分配浏览器调试端口: {e}"))?;
        let port = listener
            .local_addr()
            .map_err(|e| format!("无法读取调试端口: {e}"))?
            .port();
        drop(listener);

        let persistent = std::env::var("BOT_LAUNCHER_BROWSER_PROFILE").map(|v| !v.trim().is_empty()).unwrap_or(false)
            || std::env::var("BOT_LAUNCHER_BROWSER_PERSIST").map(|v| v == "1").unwrap_or(false);
        let profile_dir = if let Ok(custom) = std::env::var("BOT_LAUNCHER_BROWSER_PROFILE") {
            if !custom.trim().is_empty() {
                PathBuf::from(custom)
            } else {
                self.data_dir.join("browser").join("persistent-profile")
            }
        } else if persistent {
            self.data_dir.join("browser").join("persistent-profile")
        } else {
            self.data_dir
                .join("browser")
                .join(format!("profile-{}", Uuid::new_v4().simple()))
        };
        tokio::fs::create_dir_all(&profile_dir)
            .await
            .map_err(|e| format!("无法创建浏览器临时目录: {e}"))?;

        let candidates = browser_candidates();

        let mut child = None;
        let mut last_error = String::new();
        for candidate in candidates {
            let mut command = Command::new(&candidate);
            let mut launch_args = vec![
                "--headless=new".to_string(),
                "--no-sandbox".to_string(),
                "--disable-gpu".to_string(),
                "--disable-dev-shm-usage".to_string(),
                "--disable-background-networking".to_string(),
                "--disable-sync".to_string(),
                "--disable-extensions".to_string(),
                "--mute-audio".to_string(),
                "--no-first-run".to_string(),
                "--no-default-browser-check".to_string(),
                "--window-size=1280,900".to_string(),
                format!("--remote-debugging-port={port}"),
                format!("--user-data-dir={}", profile_dir.display()),
                "about:blank".to_string(),
            ];
            if let Ok(extension) = std::env::var("BOT_LAUNCHER_BROWSER_EXTENSION") {
                let extension = extension.trim();
                if !extension.is_empty() {
                    launch_args.retain(|arg| arg != "--disable-extensions");
                    launch_args.push(format!("--load-extension={extension}"));
                }
            }
            command
                .args(&launch_args)
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .kill_on_drop(true);
            match command.spawn() {
                Ok(spawned) => {
                    child = Some(spawned);
                    break;
                }
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                    last_error = error.to_string();
                }
                Err(error) => {
                    last_error = error.to_string();
                }
            }
        }
        let Some(mut child) = child else {
            let _ = tokio::fs::remove_dir_all(&profile_dir).await;
            return Err(format!(
                "未找到可用的 Chromium 浏览器（可设置 BOT_LAUNCHER_BROWSER）: {last_error}"
            ));
        };

        let ws_url = match self.wait_for_page(port, &mut child).await {
            Ok(url) => url,
            Err(error) => {
                let _ = child.kill().await;
                let _ = tokio::fs::remove_dir_all(&profile_dir).await;
                return Err(error);
            }
        };
        let (ws, _) = match tokio::time::timeout(Duration::from_secs(8), connect_async(&ws_url)).await {
            Ok(Ok(connection)) => connection,
            Ok(Err(error)) => {
                let _ = child.kill().await;
                let _ = tokio::fs::remove_dir_all(&profile_dir).await;
                return Err(format!("连接浏览器调试通道失败: {error}"));
            }
            Err(_) => {
                let _ = child.kill().await;
                let _ = tokio::fs::remove_dir_all(&profile_dir).await;
                return Err("连接浏览器调试通道超时".into());
            }
        };
        let mut session = BrowserSession {
            child,
            port,
            ws,
            next_id: 0,
            profile_dir,
            persistent,
        };
        let _ = session.send("Page.enable", json!({})).await;
        let _ = session.send("Runtime.enable", json!({})).await;
        let _ = session.send("Network.enable", json!({})).await;
        Ok(session)
    }

    async fn wait_for_page(&self, port: u16, child: &mut Child) -> Result<String, String> {
        let deadline = tokio::time::Instant::now() + Duration::from_secs(15);
        let list_url = format!("http://127.0.0.1:{port}/json/list");
        loop {
            if let Ok(Some(status)) = child.try_wait() {
                return Err(format!("浏览器进程提前退出: {status}"));
            }
            if let Ok(response) = self.http.get(&list_url).send().await {
                if let Ok(value) = response.json::<Value>().await {
                    if let Some(targets) = value.as_array() {
                        for target in targets {
                            if target.get("type").and_then(Value::as_str) != Some("page") {
                                continue;
                            }
                            if let Some(url) =
                                target.get("webSocketDebuggerUrl").and_then(Value::as_str)
                            {
                                return Ok(url.to_string());
                            }
                        }
                    }
                }
            }
            if tokio::time::Instant::now() >= deadline {
                return Err("等待浏览器页面调试通道超时".into());
            }
            tokio::time::sleep(Duration::from_millis(120)).await;
        }
    }

    pub async fn open(&self, url: Option<&str>) -> Result<Value, String> {
        let url = url.unwrap_or("about:blank");
        validate_url(url)?;
        let mut guard = self.ensure().await?;
        let session = guard.as_mut().ok_or("浏览器会话未初始化")?;
        session.navigate(url).await?;
        session.page_info().await
    }

    pub async fn navigate(&self, url: &str) -> Result<Value, String> {
        validate_url(url)?;
        let mut guard = self.ensure().await?;
        let session = guard.as_mut().ok_or("浏览器会话未初始化")?;
        session.navigate(url).await?;
        session.page_info().await
    }

    pub async fn back(&self) -> Result<Value, String> {
        let mut guard = self.ensure().await?;
        let session = guard.as_mut().ok_or("浏览器会话未初始化")?;
        let history = session.send("Page.getNavigationHistory", json!({})).await?;
        let index = history
            .get("currentIndex")
            .and_then(Value::as_u64)
            .unwrap_or(0);
        if index == 0 {
            return Err("没有可后退的页面历史".into());
        }
        let entry_id = history
            .get("entries")
            .and_then(Value::as_array)
            .and_then(|entries| entries.get(index as usize - 1))
            .and_then(|entry| entry.get("id"))
            .and_then(Value::as_i64)
            .ok_or("读取浏览历史失败")?;
        session
            .send("Page.navigateToHistoryEntry", json!({"entryId": entry_id}))
            .await?;
        tokio::time::sleep(Duration::from_millis(250)).await;
        session.page_info().await
    }

    pub async fn snapshot(&self) -> Result<Value, String> {
        let mut guard = self.ensure().await?;
        let session = guard.as_mut().ok_or("浏览器会话未初始化")?;
        let script = r#"(() => {
            const selector = 'a,button,input,textarea,select,[role="button"],[role="link"],[contenteditable="true"],summary';
            const nodes = Array.from(document.querySelectorAll(selector)).slice(0, 200);
            const elements = nodes.map((el, index) => {
                const ref = String(index + 1);
                el.setAttribute('data-bot-launcher-ref', ref);
                const rect = el.getBoundingClientRect();
                const text = (el.innerText || el.value || el.getAttribute('aria-label') || el.getAttribute('placeholder') || '')
                    .toString().replace(/\s+/g, ' ').trim().slice(0, 200);
                return {
                    ref,
                    tag: el.tagName.toLowerCase(),
                    type: el.getAttribute('type') || '',
                    text,
                    name: el.getAttribute('name') || '',
                    placeholder: el.getAttribute('placeholder') || '',
                    href: el.tagName === 'A' ? el.href : '',
                    value: 'value' in el ? String(el.value).slice(0, 200) : '',
                    visible: !!(rect.width && rect.height)
                };
            });
            const bodyText = document.body ? document.body.innerText || '' : '';
            return {
                ok: true,
                url: location.href,
                title: document.title,
                text: bodyText.slice(0, 20000),
                truncated: bodyText.length > 20000,
                elements
            };
        })()"#;
        let value = session.eval(script).await?;
        Ok(value)
    }

    pub async fn click(
        &self,
        element_ref: Option<&str>,
        selector: Option<&str>,
    ) -> Result<Value, String> {
        let (target, selector) = resolve_target(element_ref, selector)?;
        let mut guard = self.ensure().await?;
        let session = guard.as_mut().ok_or("浏览器会话未初始化")?;
        let expression = format!(
            "(() => {{ const el = document.querySelector({}); if (!el) return null; el.scrollIntoView({{block:'center', inline:'center'}}); return el; }})()",
            js_string(&selector)
        );
        let object_id = session.eval_object(&expression).await?;
        let Some(object_id) = object_id else {
            return Err(format!("未找到可点击元素: {target}"));
        };
        let box_model = session
            .send("DOM.getBoxModel", json!({"objectId": object_id}))
            .await;
        if let Ok(model) = box_model {
            if let Some(quad) = model
                .get("model")
                .and_then(|m| m.get("border"))
                .and_then(Value::as_array)
            {
                let coords: Vec<f64> = quad.iter().filter_map(Value::as_f64).collect();
                if coords.len() >= 8 {
                    let x = (coords[0] + coords[2] + coords[4] + coords[6]) / 4.0;
                    let y = (coords[1] + coords[3] + coords[5] + coords[7]) / 4.0;
                    session
                        .send(
                            "Input.dispatchMouseEvent",
                            json!({"type": "mouseMoved", "x": x, "y": y}),
                        )
                        .await?;
                    session
                        .send(
                            "Input.dispatchMouseEvent",
                            json!({
                                "type": "mousePressed", "x": x, "y": y,
                                "button": "left", "clickCount": 1
                            }),
                        )
                        .await?;
                    session
                        .send(
                            "Input.dispatchMouseEvent",
                            json!({
                                "type": "mouseReleased", "x": x, "y": y,
                                "button": "left", "clickCount": 1
                            }),
                        )
                        .await?;
                    tokio::time::sleep(Duration::from_millis(150)).await;
                    return Ok(json!({"ok": true, "target": target, "method": "mouse"}));
                }
            }
        }
        // Fallback for elements without a layout box.
        session
            .send(
                "Runtime.callFunctionOn",
                json!({
                    "objectId": object_id,
                    "functionDeclaration": "function(){ this.click(); }",
                    "returnByValue": true
                }),
            )
            .await?;
        tokio::time::sleep(Duration::from_millis(150)).await;
        Ok(json!({"ok": true, "target": target, "method": "script"}))
    }

    pub async fn type_text(
        &self,
        element_ref: Option<&str>,
        selector: Option<&str>,
        text: &str,
    ) -> Result<Value, String> {
        let (target, selector) = resolve_target(element_ref, selector)?;
        let mut guard = self.ensure().await?;
        let session = guard.as_mut().ok_or("浏览器会话未初始化")?;
        let expression = format!(
            "(() => {{ const el = document.querySelector({}); if (!el) return null; el.scrollIntoView({{block:'center'}}); return el; }})()",
            js_string(&selector)
        );
        let object_id = session.eval_object(&expression).await?;
        let Some(object_id) = object_id else {
            return Err(format!("未找到输入元素: {target}"));
        };
        session
            .send(
                "Runtime.callFunctionOn",
                json!({
                    "objectId": object_id,
                    "functionDeclaration": "function(){ this.focus(); if (typeof this.select === 'function') { try { this.select(); } catch (_) {} } else if (this.isContentEditable) { const range = document.createRange(); range.selectNodeContents(this); const sel = window.getSelection(); sel.removeAllRanges(); sel.addRange(range); } }",
                    "returnByValue": true
                }),
            )
            .await?;
        if !text.is_empty() {
            session
                .send("Input.insertText", json!({"text": text}))
                .await?;
        }
        Ok(json!({"ok": true, "target": target, "chars": text.chars().count()}))
    }

    pub async fn screenshot(&self, output_path: &Path) -> Result<Value, String> {
        let mut guard = self.ensure().await?;
        let session = guard.as_mut().ok_or("浏览器会话未初始化")?;
        let result = session
            .send(
                "Page.captureScreenshot",
                json!({"format": "png", "fromSurface": true}),
            )
            .await?;
        let encoded = result
            .get("data")
            .and_then(Value::as_str)
            .ok_or("浏览器未返回截图数据")?;
        let bytes = base64::engine::general_purpose::STANDARD
            .decode(encoded)
            .map_err(|e| format!("截图数据解码失败: {e}"))?;
        if let Some(parent) = output_path.parent() {
            tokio::fs::create_dir_all(parent)
                .await
                .map_err(|e| format!("创建截图目录失败: {e}"))?;
        }
        tokio::fs::write(output_path, &bytes)
            .await
            .map_err(|e| format!("保存截图失败: {e}"))?;
        Ok(json!({
            "ok": true,
            "bytes": bytes.len()
        }))
    }

    pub async fn tabs(&self) -> Result<Value, String> {
        let guard = self.ensure().await?;
        let session = guard.as_ref().ok_or("浏览器会话未初始化")?;
        let list_url = format!("http://127.0.0.1:{}/json/list", session.port);
        let response = self
            .http
            .get(&list_url)
            .send()
            .await
            .map_err(|e| format!("读取浏览器标签失败: {e}"))?;
        let value: Value = response
            .json()
            .await
            .map_err(|e| format!("解析浏览器标签失败: {e}"))?;
        let tabs: Vec<Value> = value
            .as_array()
            .map(|items| {
                items
                    .iter()
                    .filter(|item| item.get("type").and_then(Value::as_str) == Some("page"))
                    .map(|item| {
                        json!({
                            "id": item.get("id").and_then(Value::as_str).unwrap_or(""),
                            "title": item.get("title").and_then(Value::as_str).unwrap_or(""),
                            "url": item.get("url").and_then(Value::as_str).unwrap_or("")
                        })
                    })
                    .collect()
            })
            .unwrap_or_default();
        Ok(json!({"ok": true, "tabs": tabs}))
    }

    pub async fn upload(&self, selector: &str, file: &Path) -> Result<Value, String> {
        let mut guard = self.ensure().await?;
        let session = guard.as_mut().ok_or("浏览器会话未初始化")?;
        let document = session.send("DOM.getDocument", json!({"depth": 1})).await?;
        let root_id = document
            .get("root")
            .and_then(|root| root.get("nodeId"))
            .and_then(Value::as_u64)
            .ok_or("读取 DOM 根节点失败")?;
        let queried = session
            .send(
                "DOM.querySelector",
                json!({"nodeId": root_id, "selector": selector}),
            )
            .await?;
        let node_id = queried
            .get("nodeId")
            .and_then(Value::as_u64)
            .unwrap_or(0);
        if node_id == 0 {
            return Err(format!("未找到文件输入元素: {selector}"));
        }
        session
            .send(
                "DOM.setFileInputFiles",
                json!({"files": [file.to_string_lossy().to_string()], "nodeId": node_id}),
            )
            .await?;
        Ok(json!({
            "ok": true,
            "selector": selector,
            "path": file.to_string_lossy(),
            "method": "cdp"
        }))
    }

    pub async fn cookies(&self) -> Result<Value, String> {
        let mut guard = self.ensure().await?;
        let session = guard.as_mut().ok_or("浏览器会话未初始化")?;
        let result = session.send("Network.getAllCookies", json!({})).await?;
        let cookies: Vec<Value> = result
            .get("cookies")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default()
            .into_iter()
            .map(|cookie| {
                json!({
                    "name": cookie.get("name").cloned().unwrap_or(Value::Null),
                    "domain": cookie.get("domain").cloned().unwrap_or(Value::Null),
                    "path": cookie.get("path").cloned().unwrap_or(Value::Null),
                    "secure": cookie.get("secure").cloned().unwrap_or(Value::Null),
                    "httpOnly": cookie.get("httpOnly").cloned().unwrap_or(Value::Null),
                    "expires": cookie.get("expires").cloned().unwrap_or(Value::Null),
                })
            })
            .collect();
        Ok(json!({"ok": true, "cookies": cookies, "count": cookies.len()}))
    }

    pub async fn switch_tab(&self, tab_id: &str) -> Result<Value, String> {
        let mut guard = self.ensure().await?;
        let session = guard.as_mut().ok_or("浏览器会话未初始化")?;
        let list_url = format!("http://127.0.0.1:{}/json/list", session.port);
        let response = self
            .http
            .get(&list_url)
            .send()
            .await
            .map_err(|e| format!("读取浏览器标签失败: {e}"))?;
        let value: Value = response.json().await.map_err(|e| format!("解析浏览器标签失败: {e}"))?;
        let target = value
            .as_array()
            .and_then(|items| {
                items
                    .iter()
                    .find(|item| item.get("id").and_then(Value::as_str) == Some(tab_id))
            })
            .cloned()
            .ok_or_else(|| format!("未找到浏览器标签: {tab_id}"))?;
        let ws_url = target
            .get("webSocketDebuggerUrl")
            .and_then(Value::as_str)
            .ok_or("标签缺少调试通道")?
            .to_string();
        let (ws, _) = tokio::time::timeout(Duration::from_secs(8), connect_async(&ws_url))
            .await
            .map_err(|_| "连接浏览器标签调试通道超时".to_string())?
            .map_err(|e| format!("连接浏览器标签调试通道失败: {e}"))?;
        let _ = session.ws.close(None).await;
        session.ws = ws;
        session.next_id = 0;
        let _ = session.send("Page.enable", json!({})).await;
        let _ = session.send("Runtime.enable", json!({})).await;
        let _ = session.send("Network.enable", json!({})).await;
        session.page_info().await
    }

    pub async fn new_tab(&self, url: &str) -> Result<Value, String> {
        validate_url(url)?;
        let port = {
            let guard = self.ensure().await?;
            guard.as_ref().ok_or("浏览器会话未初始化")?.port
        };
        let url = format!("http://127.0.0.1:{}/json/new?{}", port, url);
        let response = self
            .http
            .put(&url)
            .send()
            .await
            .map_err(|e| format!("创建浏览器标签失败: {e}"))?;
        if !response.status().is_success() {
            return Err(format!("创建浏览器标签失败: HTTP {}", response.status()));
        }
        let value: Value = response.json().await.unwrap_or_else(|_| json!({}));
        if let Some(id) = value.get("id").and_then(Value::as_str) {
            let mut info = self.switch_tab(id).await?;
            if let Some(obj) = info.as_object_mut() {
                obj.insert("tabId".into(), json!(id));
            }
            return Ok(info);
        }
        Ok(json!({"ok": true, "target": value}))
    }

    pub async fn close(&self) -> Result<Value, String> {
        let session = self.state.lock().await.take();
        if let Some(mut session) = session {
            let _ = session.ws.close(None).await;
            let _ = session.child.kill().await;
            let _ = session.child.wait().await;
            if !session.persistent {
                let _ = tokio::fs::remove_dir_all(&session.profile_dir).await;
            }
            Ok(json!({"ok": true, "closed": true}))
        } else {
            Ok(json!({"ok": true, "closed": false}))
        }
    }
}

impl BrowserSession {
    async fn send(&mut self, method: &str, params: Value) -> Result<Value, String> {
        self.next_id += 1;
        let id = self.next_id;
        let payload = json!({"id": id, "method": method, "params": params}).to_string();
        self.ws
            .send(Message::Text(payload.into()))
            .await
            .map_err(|e| format!("发送 CDP 请求失败: {e}"))?;
        let deadline = tokio::time::Instant::now() + Duration::from_secs(25);
        loop {
            let remaining = deadline.saturating_duration_since(tokio::time::Instant::now());
            if remaining.is_zero() {
                return Err(format!("CDP 请求超时: {method}"));
            }
            let next = tokio::time::timeout(remaining, self.ws.next())
                .await
                .map_err(|_| format!("CDP 请求超时: {method}"))?;
            match next {
                Some(Ok(Message::Text(text))) => {
                    let Ok(value) = serde_json::from_str::<Value>(&text) else {
                        continue;
                    };
                    if value.get("id").and_then(Value::as_u64) != Some(id) {
                        continue;
                    }
                    if let Some(error) = value.get("error") {
                        let message = error
                            .get("message")
                            .and_then(Value::as_str)
                            .unwrap_or("未知 CDP 错误");
                        return Err(format!("CDP {method} 失败: {message}"));
                    }
                    return Ok(value.get("result").cloned().unwrap_or(Value::Null));
                }
                Some(Ok(Message::Binary(_))) => continue,
                Some(Ok(Message::Ping(payload))) => {
                    let _ = self.ws.send(Message::Pong(payload)).await;
                }
                Some(Ok(Message::Close(_))) => {
                    return Err("浏览器调试连接已关闭".into());
                }
                Some(Ok(_)) => continue,
                Some(Err(error)) => return Err(format!("浏览器调试连接错误: {error}")),
                None => return Err("浏览器调试连接结束".into()),
            }
        }
    }

    async fn eval(&mut self, expression: &str) -> Result<Value, String> {
        let result = self
            .send(
                "Runtime.evaluate",
                json!({
                    "expression": expression,
                    "returnByValue": true,
                    "awaitPromise": true
                }),
            )
            .await?;
        if let Some(exception) = result.get("exceptionDetails") {
            let text = exception
                .get("exception")
                .and_then(|e| e.get("description"))
                .and_then(Value::as_str)
                .or_else(|| exception.get("text").and_then(Value::as_str))
                .unwrap_or("页面脚本执行失败");
            return Err(text.to_string());
        }
        Ok(result
            .get("result")
            .and_then(|r| r.get("value"))
            .cloned()
            .unwrap_or(Value::Null))
    }

    async fn eval_object(&mut self, expression: &str) -> Result<Option<String>, String> {
        let result = self
            .send(
                "Runtime.evaluate",
                json!({
                    "expression": expression,
                    "returnByValue": false,
                    "awaitPromise": true
                }),
            )
            .await?;
        if let Some(exception) = result.get("exceptionDetails") {
            let text = exception
                .get("exception")
                .and_then(|e| e.get("description"))
                .and_then(Value::as_str)
                .unwrap_or("页面脚本执行失败");
            return Err(text.to_string());
        }
        Ok(result
            .get("result")
            .and_then(|r| r.get("objectId"))
            .and_then(Value::as_str)
            .map(str::to_string))
    }

    async fn navigate(&mut self, url: &str) -> Result<(), String> {
        let result = self.send("Page.navigate", json!({"url": url})).await?;
        if let Some(error_text) = result.get("errorText").and_then(Value::as_str) {
            if !error_text.is_empty() {
                return Err(format!("页面导航失败: {error_text}"));
            }
        }
        tokio::time::sleep(Duration::from_millis(150)).await;
        let deadline = tokio::time::Instant::now() + Duration::from_secs(15);
        loop {
            match self.eval("document.readyState").await {
                Ok(value) if value.as_str() == Some("complete") => break,
                _ => {}
            }
            if tokio::time::Instant::now() >= deadline {
                return Err("页面加载超时".into());
            }
            tokio::time::sleep(Duration::from_millis(120)).await;
        }
        Ok(())
    }

    async fn page_info(&mut self) -> Result<Value, String> {
        let value = self
            .eval("({url: location.href, title: document.title})")
            .await?;
        Ok(json!({
            "ok": true,
            "url": value.get("url").and_then(Value::as_str).unwrap_or(""),
            "title": value.get("title").and_then(Value::as_str).unwrap_or("")
        }))
    }
}

fn validate_url(url: &str) -> Result<(), String> {
    if url == "about:blank" {
        return Ok(());
    }
    let parsed = reqwest::Url::parse(url).map_err(|_| "URL 格式无效".to_string())?;
    if !matches!(parsed.scheme(), "http" | "https" | "data") {
        return Err("浏览器只支持 http/https/data URL".into());
    }
    Ok(())
}

fn resolve_target(
    element_ref: Option<&str>,
    selector: Option<&str>,
) -> Result<(String, String), String> {
    let element_ref = element_ref.map(str::trim).filter(|s| !s.is_empty());
    let selector = selector.map(str::trim).filter(|s| !s.is_empty());
    match (element_ref, selector) {
        (Some(_), Some(_)) => Err("ref 和 selector 只能提供一个".into()),
        (Some(reference), None) => {
            let escaped = css_escape(reference);
            let css = format!("[data-bot-launcher-ref=\"{escaped}\"]");
            Ok((format!("ref={reference}"), css))
        }
        (None, Some(selector)) => Ok((format!("selector={selector}"), selector.to_string())),
        (None, None) => Err("缺少 ref 或 selector".into()),
    }
}

fn css_escape(value: &str) -> String {
    value.replace('\\', "\\\\").replace('"', "\\\"")
}

fn js_string(value: &str) -> String {
    serde_json::to_string(value).unwrap_or_else(|_| "\"\"".into())
}
