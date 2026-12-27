use agent_sidecar_contracts::{Scope, ToolSpec, ToolSpecAnnotations, TrustLevel};
use serde_json::{json, Value};
use sqlx::sqlite::SqlitePool;
use std::process::Stdio;
use std::time::Duration;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::process::{Child, ChildStdin, ChildStdout, Command};

use crate::capabilities::{self, McpServerRow};

#[derive(Clone, Debug)]
pub struct McpTool {
    pub name: String,
    pub description: String,
    pub input_schema: Value,
    pub read_only: bool,
}

struct McpSession {
    child: Child,
    stdin: ChildStdin,
    stdout: BufReader<ChildStdout>,
    next_id: u64,
}

impl McpSession {
    async fn start(server: &McpServerRow) -> Result<Self, String> {
        if server.command.trim().is_empty() {
            return Err("MCP server command 不能为空".into());
        }
        let mut command = if server.sandbox {
            let workdir = std::env::temp_dir().join(format!("bot-launcher-mcp-{}", server.id));
            tokio::fs::create_dir_all(&workdir)
                .await
                .map_err(|e| format!("创建 MCP 沙箱目录失败: {e}"))?;
            let shell_line = std::iter::once(server.command.clone())
                .chain(server.args.iter().cloned())
                .map(|part| shell_quote(&part))
                .collect::<Vec<_>>()
                .join(" ");
            let config = crate::config::SandboxConfig {
                mode: "auto".into(),
                network: false,
                allowed_domains: Vec::new(),
            };
            let prepared = crate::sandbox::prepare_shell_command(&config, &workdir, &shell_line, false)?;
            let mut cmd = prepared.command;
            cmd.envs(&server.env);
            cmd
        } else {
            let mut cmd = Command::new(&server.command);
            cmd.args(&server.args).envs(&server.env);
            cmd
        };
        command
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .kill_on_drop(true);
        let mut child = command
            .spawn()
            .map_err(|e| format!("启动 MCP server {} 失败: {e}", server.name))?;
        let stdin = child
            .stdin
            .take()
            .ok_or_else(|| "MCP server 缺少 stdin".to_string())?;
        let stdout = child
            .stdout
            .take()
            .ok_or_else(|| "MCP server 缺少 stdout".to_string())?;
        let mut session = Self {
            child,
            stdin,
            stdout: BufReader::new(stdout),
            next_id: 0,
        };
        session
            .request(
                "initialize",
                json!({
                    "protocolVersion": "2024-11-05",
                    "capabilities": {},
                    "clientInfo": {"name": "bot-launcherd", "version": "0.1.0"}
                }),
            )
            .await?;
        session
            .notify("notifications/initialized", json!({}))
            .await?;
        Ok(session)
    }

    async fn write_json(&mut self, value: &Value) -> Result<(), String> {
        let mut line = serde_json::to_string(value).map_err(|e| e.to_string())?;
        line.push('\n');
        tokio::time::timeout(Duration::from_secs(5), self.stdin.write_all(line.as_bytes()))
            .await
            .map_err(|_| "写入 MCP 请求超时".to_string())?
            .map_err(|e| format!("写入 MCP 请求失败: {e}"))?;
        tokio::time::timeout(Duration::from_secs(5), self.stdin.flush())
            .await
            .map_err(|_| "刷新 MCP 请求超时".to_string())?
            .map_err(|e| format!("刷新 MCP 请求失败: {e}"))?;
        Ok(())
    }

    async fn notify(&mut self, method: &str, params: Value) -> Result<(), String> {
        self.write_json(&json!({
            "jsonrpc": "2.0",
            "method": method,
            "params": params
        }))
        .await
    }

    async fn request(&mut self, method: &str, params: Value) -> Result<Value, String> {
        self.next_id += 1;
        let id = self.next_id;
        self.write_json(&json!({
            "jsonrpc": "2.0",
            "id": id,
            "method": method,
            "params": params
        }))
        .await?;
        loop {
            let mut buffer = String::new();
            let read = tokio::time::timeout(
                Duration::from_secs(10),
                self.stdout.read_line(&mut buffer),
            )
            .await
            .map_err(|_| format!("等待 MCP 响应超时（{method}）"))?
            .map_err(|e| format!("读取 MCP 响应失败: {e}"))?;
            if read == 0 {
                return Err("MCP server 提前关闭 stdout".into());
            }
            let trimmed = buffer.trim();
            if trimmed.is_empty() {
                continue;
            }
            let Ok(value) = serde_json::from_str::<Value>(trimmed) else {
                continue;
            };
            if value.get("id").and_then(Value::as_u64) != Some(id) {
                continue;
            }
            if let Some(error) = value.get("error") {
                return Err(format!("MCP 返回错误: {error}"));
            }
            return Ok(value.get("result").cloned().unwrap_or(Value::Null));
        }
    }

    async fn close(mut self) {
        let _ = self.child.kill().await;
        let _ = self.child.wait().await;
    }
}

fn shell_quote(value: &str) -> String {
    format!("'{}'", value.replace('\'', "'\"'\"'"))
}

async fn http_rpc(server: &McpServerRow, method: &str, params: Value) -> Result<Value, String> {
    let url = server
        .url
        .as_deref()
        .filter(|url| !url.trim().is_empty())
        .ok_or_else(|| "remote MCP server 缺少 url".to_string())?;
    let client = reqwest::Client::builder()
        .no_proxy()
        .connect_timeout(Duration::from_secs(3))
        .timeout(Duration::from_secs(20))
        .build()
        .map_err(|e| e.to_string())?;
    let mut builder = client.post(url).json(&json!({
        "jsonrpc": "2.0",
        "id": 1,
        "method": method,
        "params": params
    }));
    for (key, value) in &server.env {
        builder = builder.header(key, value);
    }
    let response = builder
        .send()
        .await
        .map_err(|e| format!("remote MCP 请求失败: {e}"))?;
    if !response.status().is_success() {
        return Err(format!("remote MCP HTTP {}", response.status()));
    }
    let value: Value = response.json().await.map_err(|e| format!("解析 remote MCP 响应失败: {e}"))?;
    if let Some(error) = value.get("error") {
        return Err(format!("MCP 返回错误: {error}"));
    }
    Ok(value.get("result").cloned().unwrap_or(Value::Null))
}

fn parse_tools(result: Value) -> Vec<McpTool> {
    let tools = result
        .get("tools")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    tools
        .into_iter()
        .filter_map(|tool| {
            let name = tool.get("name").and_then(Value::as_str)?.to_string();
            let description = tool
                .get("description")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string();
            let input_schema = tool
                .get("inputSchema")
                .cloned()
                .unwrap_or_else(|| json!({"type": "object", "properties": {}, "additionalProperties": true}));
            let read_only = tool
                .get("annotations")
                .and_then(|a| a.get("readOnlyHint"))
                .and_then(Value::as_bool)
                .unwrap_or(false);
            Some(McpTool {
                name,
                description,
                input_schema,
                read_only,
            })
        })
        .collect()
}

pub async fn list_tools(server: &McpServerRow) -> Result<Vec<McpTool>, String> {
    if server.transport.eq_ignore_ascii_case("http")
        || server.transport.eq_ignore_ascii_case("remote")
        || server.transport.eq_ignore_ascii_case("sse")
    {
        let result = http_rpc(server, "tools/list", json!({})).await?;
        return Ok(parse_tools(result));
    }
    let mut session = McpSession::start(server).await?;
    let result = session.request("tools/list", json!({})).await;
    session.close().await;
    let result = result?;
    Ok(parse_tools(result))
}

pub async fn call_tool(
    server: &McpServerRow,
    tool_name: &str,
    arguments: &Value,
) -> Result<Value, String> {
    let result = if server.transport.eq_ignore_ascii_case("http")
        || server.transport.eq_ignore_ascii_case("remote")
        || server.transport.eq_ignore_ascii_case("sse")
    {
        http_rpc(
            server,
            "tools/call",
            json!({
                "name": tool_name,
                "arguments": arguments
            }),
        )
        .await?
    } else {
        let mut session = McpSession::start(server).await?;
        let result = session
            .request(
                "tools/call",
                json!({
                    "name": tool_name,
                    "arguments": arguments
                }),
            )
            .await;
        session.close().await;
        result?
    };
    let is_error = result
        .get("isError")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    Ok(json!({
        "ok": !is_error,
        "isError": is_error,
        "result": result
    }))
}

pub fn tool_full_name(server_id: &str, tool_name: &str) -> String {
    format!("mcp__{server_id}__{tool_name}")
}

pub async fn discover_tool_specs(pool: &SqlitePool) -> Vec<ToolSpec> {
    let servers = match capabilities::list_mcp_servers(pool).await {
        Ok(servers) => servers,
        Err(error) => {
            eprintln!("读取 MCP server 配置失败: {error}");
            return Vec::new();
        }
    };
    let mut specs = Vec::new();
    for server in servers.into_iter().filter(|server| server.enabled) {
        match list_tools(&server).await {
            Ok(tools) => {
                for tool in tools {
                    let full_name = tool_full_name(&server.id, &tool.name);
                    specs.push(ToolSpec {
                        name: full_name,
                        title: Some(tool.name.clone()),
                        description: format!("[MCP {}] {}", server.name, tool.description),
                        scope: Scope::Platform,
                        input_schema: tool.input_schema,
                        output_schema: None,
                        min_trust: if tool.read_only {
                            TrustLevel::Read
                        } else {
                            TrustLevel::Act
                        },
                        timeout_ms: Some(60_000),
                        annotations: Some(ToolSpecAnnotations {
                            read_only_hint: Some(tool.read_only),
                            idempotent_hint: Some(tool.read_only),
                            destructive_hint: Some(false),
                        }),
                    });
                }
            }
            Err(error) => {
                eprintln!("发现 MCP server {} 工具失败: {error}", server.name);
            }
        }
    }
    specs
}