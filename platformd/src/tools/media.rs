//! Web/media helper functions shared by the tool executor.

use super::*;

pub(super) fn media_token(env_name_var: &str, direct_var: &str) -> Option<String> {
    let env_name = std::env::var(env_name_var)
        .ok()
        .filter(|value| !value.trim().is_empty());
    if let Some(env_name) = env_name {
        if let Ok(token) = std::env::var(env_name) {
            if !token.is_empty() {
                return Some(token);
            }
        }
    }
    std::env::var(direct_var).ok().filter(|value| !value.is_empty())
}

pub(super) async fn media_request(
    http: &reqwest::Client,
    endpoint: &str,
    token: Option<&str>,
    payload: &Value,
    error_code: &str,
) -> Result<Vec<u8>, Error> {
    let parsed = reqwest::Url::parse(endpoint)
        .map_err(|_| tool_error("INVALID_TOOL_ARGS", "媒体端点 URL 无效", false))?;
    if !matches!(parsed.scheme(), "http" | "https") {
        return Err(tool_error(
            "INVALID_TOOL_ARGS",
            "媒体端点只支持 http/https",
            false,
        ));
    }
    let mut request = http
        .post(parsed)
        .timeout(Duration::from_secs(90))
        .json(payload);
    if let Some(token) = token {
        request = request.bearer_auth(token);
    }
    let response = request
        .send()
        .await
        .map_err(|error| tool_error(error_code, format!("媒体端点请求失败: {error}"), true))?;
    let status = response.status();
    if !status.is_success() {
        let body = response.text().await.unwrap_or_default();
        let snippet: String = body.chars().take(600).collect();
        return Err(tool_error(
            error_code,
            format!("媒体端点返回 HTTP {}: {snippet}", status.as_u16()),
            status.is_server_error(),
        ));
    }
    let value: Value = response
        .json()
        .await
        .map_err(|error| tool_error(error_code, format!("解析媒体响应失败: {error}"), true))?;
    extract_media_bytes(http, &value, error_code).await
}

pub(super) async fn extract_media_bytes(
    http: &reqwest::Client,
    value: &Value,
    error_code: &str,
) -> Result<Vec<u8>, Error> {
    let first = value
        .get("data")
        .and_then(Value::as_array)
        .and_then(|items| items.first());
    let candidates = [first.unwrap_or(value), value];
    for candidate in candidates {
        for key in ["b64_json", "videoBase64", "video_base64", "base64", "imageBase64"] {
            if let Some(encoded) = candidate.get(key).and_then(Value::as_str) {
                if !encoded.trim().is_empty() {
                    let bytes = base64::engine::general_purpose::STANDARD
                        .decode(encoded.trim())
                        .map_err(|error| {
                            tool_error(
                                error_code,
                                format!("媒体响应 base64 解码失败: {error}"),
                                true,
                            )
                        })?;
                    return Ok(bytes);
                }
            }
        }
    }
    for candidate in candidates {
        for key in ["url", "videoUrl", "video_url", "imageUrl"] {
            if let Some(url) = candidate.get(key).and_then(Value::as_str) {
                if url.trim().is_empty() {
                    continue;
                }
                let parsed = reqwest::Url::parse(url)
                    .map_err(|_| tool_error(error_code, "媒体下载 URL 无效", true))?;
                if !matches!(parsed.scheme(), "http" | "https") {
                    return Err(tool_error(error_code, "媒体下载只支持 http/https", false));
                }
                let response = http
                    .get(parsed)
                    .timeout(Duration::from_secs(90))
                    .send()
                    .await
                    .map_err(|error| {
                        tool_error(error_code, format!("下载媒体失败: {error}"), true)
                    })?;
                if !response.status().is_success() {
                    return Err(tool_error(
                        error_code,
                        format!("下载媒体返回 HTTP {}", response.status().as_u16()),
                        true,
                    ));
                }
                let bytes = response
                    .bytes()
                    .await
                    .map_err(|error| tool_error(error_code, format!("读取媒体失败: {error}"), true))?;
                if bytes.is_empty() || bytes.len() > 50 * 1024 * 1024 {
                    return Err(tool_error(
                        error_code,
                        format!("媒体文件大小超出范围: {} 字节", bytes.len()),
                        false,
                    ));
                }
                return Ok(bytes.to_vec());
            }
        }
    }
    Err(tool_error(
        error_code,
        "媒体响应中没有 data[0].b64_json 或可下载 URL",
        true,
    ))
}

pub(super) fn is_probably_text(path: &Path) -> bool {
    let Some(ext) = path.extension().and_then(|e| e.to_str()) else {
        return true;
    };
    !matches!(
        ext.to_ascii_lowercase().as_str(),
        "png" | "jpg" | "jpeg" | "gif" | "webp" | "pdf" | "zip" | "gz" | "xz" | "7z"
            | "tar" | "wasm" | "so" | "bin" | "mp3" | "mp4" | "mov" | "avi" | "ico" | "woff"
            | "woff2" | "ttf" | "otf"
    )
}

pub(super) fn simple_glob_match(pattern: &str, text: &str) -> bool {
    if !pattern.contains('*') && !pattern.contains('?') {
        return text.to_lowercase().contains(&pattern.to_lowercase());
    }
    let p: Vec<char> = pattern.to_lowercase().chars().collect();
    let t: Vec<char> = text.to_lowercase().chars().collect();
    let (mut pi, mut ti) = (0usize, 0usize);
    let (mut star, mut mark) = (None, 0usize);
    while ti < t.len() {
        if pi < p.len() && (p[pi] == '?' || p[pi] == t[ti]) {
            pi += 1;
            ti += 1;
        } else if pi < p.len() && p[pi] == '*' {
            star = Some(pi);
            mark = ti;
            pi += 1;
        } else if let Some(star_pos) = star {
            pi = star_pos + 1;
            mark += 1;
            ti = mark;
        } else {
            return false;
        }
    }
    while pi < p.len() && p[pi] == '*' {
        pi += 1;
    }
    pi == p.len()
}

pub(super) fn is_private_host(host: &str) -> bool {
    let host = host.trim_matches(['[', ']']).to_ascii_lowercase();
    if host == "localhost" || host.ends_with(".local") || host == "::1" || host == "0.0.0.0" {
        return true;
    }
    let parts: Vec<&str> = host.split('.').collect();
    if parts.len() == 4 && parts.iter().all(|p| p.parse::<u8>().is_ok()) {
        let a: u8 = parts[0].parse().unwrap_or(255);
        let b: u8 = parts[1].parse().unwrap_or(255);
        return a == 10
            || a == 127
            || (a == 172 && (16..=31).contains(&b))
            || (a == 192 && b == 168)
            || (a == 169 && b == 254);
    }
    false
}

pub(super) fn strip_html(html: &str) -> String {
    let mut out = String::with_capacity(html.len() / 2);
    let mut in_tag = false;
    let mut in_script = false;
    let mut tag = String::new();
    let mut chars = html.chars().peekable();
    while let Some(ch) = chars.next() {
        if in_tag {
            if ch == '>' {
                in_tag = false;
                let lower = tag.to_ascii_lowercase();
                if lower.starts_with("script") {
                    in_script = true;
                } else if lower.starts_with("/script") {
                    in_script = false;
                } else if lower.starts_with("br") || lower.starts_with("p") || lower.starts_with("/p") {
                    out.push('\n');
                }
                tag.clear();
            } else {
                tag.push(ch);
            }
        } else if ch == '<' {
            in_tag = true;
        } else if !in_script {
            out.push(ch);
        }
    }
    let decoded = out
        .replace("&nbsp;", " ")
        .replace("&amp;", "&")
        .replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&quot;", "\"")
        .replace("&#39;", "'");
    decoded
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty())
        .collect::<Vec<_>>()
        .join("\n")
}

pub(super) fn percent_encode(text: &str) -> String {
    let mut out = String::new();
    for byte in text.as_bytes() {
        match *byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                out.push(*byte as char)
            }
            b' ' => out.push('+'),
            other => out.push_str(&format!("%{other:02X}")),
        }
    }
    out
}

pub(super) fn parse_duckduckgo_results(html: &str, limit: usize) -> Vec<Value> {
    let mut results = Vec::new();
    let mut rest = html;
    while results.len() < limit {
        let Some(pos) = rest.find("class=\"result__a\"") else {
            break;
        };
        let segment = &rest[pos..];
        let Some(href_pos) = segment.find("href=\"") else {
            rest = &segment[1..];
            continue;
        };
        let after_href = &segment[href_pos + 6..];
        let Some(end_href) = after_href.find('"') else {
            break;
        };
        let href = decode_ddg_url(&after_href[..end_href]);
        let after = &after_href[end_href..];
        let title = after
            .find('>')
            .and_then(|start| {
                let title_rest = &after[start + 1..];
                title_rest
                    .find("</a>")
                    .map(|end| strip_html(&title_rest[..end]))
            })
            .unwrap_or_default();
        let snippet = segment
            .find("class=\"result__snippet\"")
            .and_then(|snippet_pos| {
                let snippet_rest = &segment[snippet_pos..];
                let start = snippet_rest.find('>')?;
                let body = &snippet_rest[start + 1..];
                let end = body.find("</a>").or_else(|| body.find("</div>"))?;
                Some(strip_html(&body[..end]))
            })
            .unwrap_or_default();
        if !href.is_empty() {
            results.push(json!({
                "title": title,
                "url": href,
                "snippet": truncate_text(&snippet, 300)
            }));
        }
        rest = &segment[1..];
    }
    results
}

pub(super) fn decode_ddg_url(url: &str) -> String {
    let url = url.replace("&amp;", "&");
    if let Some(pos) = url.find("uddg=") {
        let rest = &url[pos + 5..];
        let encoded = rest.split('&').next().unwrap_or(rest);
        let mut out = Vec::new();
        let bytes = encoded.as_bytes();
        let mut i = 0;
        while i < bytes.len() {
            if bytes[i] == b'%' && i + 2 < bytes.len() {
                if let Ok(value) = u8::from_str_radix(&encoded[i + 1..i + 3], 16) {
                    out.push(value);
                    i += 3;
                    continue;
                }
            }
            out.push(bytes[i]);
            i += 1;
        }
        return String::from_utf8_lossy(&out).to_string();
    }
    if url.starts_with("//") {
        format!("https:{url}")
    } else {
        url.to_string()
    }
}
