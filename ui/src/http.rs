//! Tiny blocking HTTP/1.1 client for the loopback platform daemon.
//! It keeps the launcher free of a TLS stack and its memory footprint.

use serde_json::Value;
use std::io::{Read, Write};
use std::net::{TcpStream, ToSocketAddrs};
use std::time::Duration;

#[derive(Clone, Debug)]
pub struct ApiError {
    pub status: u16,
    pub code: String,
    pub message: String,
}

impl ApiError {
    pub fn offline() -> Self {
        Self { status: 0, code: "OFFLINE".into(), message: "本地守护进程未连接".into() }
    }
    pub fn is_offline(&self) -> bool {
        self.status == 0
    }
    pub fn display(&self) -> String {
        if self.status == 0 {
            self.message.clone()
        } else {
            format!("{}（{}）", self.message, self.code)
        }
    }
}

struct Endpoint {
    host: String,
    addr: std::net::SocketAddr,
    prefix: String,
}

fn parse_endpoint(base: &str) -> Result<Endpoint, ApiError> {
    let base = base.trim().trim_end_matches('/');
    let rest = base.strip_prefix("http://").ok_or_else(|| ApiError {
        status: 0,
        code: "BAD_ENDPOINT".into(),
        message: "守护进程地址必须使用 http://".into(),
    })?;
    let (authority, prefix) = match rest.split_once('/') {
        Some((a, p)) => (a, format!("/{p}")),
        None => (rest, String::new()),
    };
    if authority.is_empty() || authority.contains('@') {
        return Err(ApiError { status: 0, code: "BAD_ENDPOINT".into(), message: "无效的守护进程地址".into() });
    }
    let host_port = if authority.contains(':') { authority.to_string() } else { format!("{authority}:80") };
    let addr = host_port
        .to_socket_addrs()
        .ok()
        .and_then(|mut it| it.next())
        .ok_or_else(|| ApiError { status: 0, code: "BAD_ENDPOINT".into(), message: "无法解析守护进程地址".into() })?;
    Ok(Endpoint { host: authority.to_string(), addr, prefix })
}

pub fn request(
    base: &str,
    method: &str,
    path: &str,
    body: Option<&Value>,
) -> Result<Value, ApiError> {
    let token = std::env::var("BOT_LAUNCHER_API_TOKEN").ok();
    request_with_token(base, method, path, body, token.as_deref())
}

/// Same as `request`, with an explicit optional bearer token. The launcher
/// reads `BOT_LAUNCHER_API_TOKEN` from its environment; callers/tests can pass one
/// directly without mutating global process state.
pub fn request_with_token(
    base: &str,
    method: &str,
    path: &str,
    body: Option<&Value>,
    token: Option<&str>,
) -> Result<Value, ApiError> {
    let ep = parse_endpoint(base)?;
    if let Some(token) = token {
        if token.trim().contains('\r') || token.trim().contains('\n') {
            return Err(ApiError {
                status: 0,
                code: "BAD_TOKEN".into(),
                message: "BOT_LAUNCHER_API_TOKEN 含有非法换行符".into(),
            });
        }
    }
    let mut stream = TcpStream::connect_timeout(&ep.addr, Duration::from_millis(900))
        .map_err(|_| ApiError::offline())?;
    let _ = stream.set_read_timeout(Some(Duration::from_millis(4500)));
    let _ = stream.set_write_timeout(Some(Duration::from_millis(1500)));
    let _ = stream.set_nodelay(true);

    let payload = match body {
        Some(v) => serde_json::to_vec(v).map_err(|e| ApiError {
            status: 0,
            code: "ENCODE".into(),
            message: e.to_string(),
        })?,
        None => Vec::new(),
    };
    let mut head = format!(
        "{method} {}{path} HTTP/1.1\r\nHost: {}\r\nAccept: application/json\r\nConnection: close\r\n",
        ep.prefix, ep.host
    );
    if let Some(token) = token.map(str::trim).filter(|token| !token.is_empty()) {
        head.push_str(&format!("Authorization: Bearer {token}\r\n"));
    }
    if body.is_some() {
        head.push_str("Content-Type: application/json\r\n");
        head.push_str(&format!("Content-Length: {}\r\n", payload.len()));
    }
    head.push_str("\r\n");
    stream
        .write_all(head.as_bytes())
        .and_then(|_| if payload.is_empty() { Ok(()) } else { stream.write_all(&payload) })
        .and_then(|_| stream.flush())
        .map_err(|_| ApiError::offline())?;

    let mut raw = Vec::with_capacity(2048);
    stream.read_to_end(&mut raw).map_err(|_| ApiError {
        status: 0,
        code: "TIMEOUT".into(),
        message: "守护进程响应超时".into(),
    })?;
    let split = raw.windows(4).position(|w| w == b"\r\n\r\n").ok_or_else(|| ApiError {
        status: 0,
        code: "BAD_RESPONSE".into(),
        message: "守护进程返回了无效响应".into(),
    })?;
    let head = String::from_utf8_lossy(&raw[..split]);
    let status: u16 = head
        .lines()
        .next()
        .and_then(|l| l.split_whitespace().nth(1))
        .and_then(|s| s.parse().ok())
        .ok_or_else(|| ApiError { status: 0, code: "BAD_RESPONSE".into(), message: "无法读取响应状态".into() })?;
    let chunked = head
        .lines()
        .any(|l| l.to_ascii_lowercase().starts_with("transfer-encoding:") && l.to_ascii_lowercase().contains("chunked"));
    let raw_body = &raw[split + 4..];
    let body_bytes: Vec<u8> = if chunked { decode_chunked(raw_body)? } else { raw_body.to_vec() };
    let parsed: Value = if body_bytes.is_empty() {
        Value::Null
    } else {
        serde_json::from_slice(&body_bytes).map_err(|_| ApiError {
            status: status,
            code: "BAD_JSON".into(),
            message: "守护进程返回的数据不是 JSON".into(),
        })?
    };
    if (200..300).contains(&status) {
        return Ok(parsed);
    }
    let err = parsed.get("error");
    let code = err.and_then(|e| e.get("code")).and_then(Value::as_str).unwrap_or("HTTP_ERROR").to_string();
    let message = err
        .and_then(|e| e.get("message"))
        .and_then(Value::as_str)
        .map(str::to_string)
        .unwrap_or_else(|| format!("请求失败（HTTP {status}）"));
    Err(ApiError { status, code, message })
}

#[cfg(test)]
mod tests {
    use super::request_with_token;
    use std::io::{Read, Write};
    use std::net::TcpListener;
    use std::time::Duration;

    #[test]
    fn sends_bearer_token_when_supplied() {
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind");
        let addr = listener.local_addr().expect("addr");
        let handle = std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().expect("accept");
            let _ = stream.set_read_timeout(Some(Duration::from_secs(2)));
            let mut buf = [0u8; 2048];
            let n = stream.read(&mut buf).unwrap_or(0);
            let head = String::from_utf8_lossy(&buf[..n]).to_string();
            let body = "{\"ok\":true}";
            let _ = stream.write_all(
                format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                    body.len(),
                    body
                )
                .as_bytes(),
            );
            head
        });
        let value = request_with_token(
            &format!("http://{}", addr),
            "GET",
            "/api/settings",
            None,
            Some("token-123"),
        )
        .expect("request");
        assert_eq!(value["ok"], true);
        let head = handle.join().expect("thread");
        assert!(head.contains("Authorization: Bearer token-123\r\n"), "{head}");
    }

    #[test]
    fn rejects_newline_in_token() {
        let err = request_with_token(
            "http://127.0.0.1:1",
            "GET",
            "/api/settings",
            None,
            Some("bad\r\nX-Test: 1"),
        )
        .expect_err("bad token");
        assert_eq!(err.code, "BAD_TOKEN");
    }
}

fn decode_chunked(mut data: &[u8]) -> Result<Vec<u8>, ApiError> {
    let mut out = Vec::new();
    loop {
        let line_end = data
            .windows(2)
            .position(|w| w == b"\r\n")
            .ok_or_else(|| ApiError { status: 0, code: "BAD_RESPONSE".into(), message: "分块响应损坏".into() })?;
        let line = String::from_utf8_lossy(&data[..line_end]);
        let size = usize::from_str_radix(line.split(';').next().unwrap_or("").trim(), 16)
            .map_err(|_| ApiError { status: 0, code: "BAD_RESPONSE".into(), message: "分块长度无效".into() })?;
        data = &data[line_end + 2..];
        if size == 0 {
            break;
        }
        if data.len() < size + 2 {
            return Err(ApiError { status: 0, code: "BAD_RESPONSE".into(), message: "分块响应截断".into() });
        }
        out.extend_from_slice(&data[..size]);
        data = &data[size + 2..];
    }
    Ok(out)
}
