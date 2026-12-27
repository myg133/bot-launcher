use serde_json::{json, Value};
use std::collections::HashMap;

pub(crate) fn patch_touches_sensitive(args: &Value) -> bool {
    let Some(patch) = args.get("patch").and_then(Value::as_object) else {
        return false;
    };
    let non_empty_section = |key: &str| {
        patch
            .get(key)
            .map(|value| {
                value
                    .as_object()
                    .map(|object| !object.is_empty())
                    .unwrap_or(true)
            })
            .unwrap_or(false)
    };
    if non_empty_section("policy") || non_empty_section("sandbox") {
        return true;
    }
    const SENSITIVE_RUNTIME_KEYS: [&str; 8] = [
        "engine",
        "modelId",
        "baseUrl",
        "modelTokenEnv",
        "providerId",
        "maxCostMicros",
        "inputPriceMicrosPer1k",
        "outputPriceMicrosPer1k",
    ];
    patch
        .get("runtime")
        .and_then(Value::as_object)
        .is_some_and(|runtime| {
            SENSITIVE_RUNTIME_KEYS
                .iter()
                .any(|key| runtime.contains_key(*key))
        })
}

pub(crate) fn parse_mcp_args(input: &str) -> Result<Value, String> {
    let trimmed = input.trim();
    if trimmed.is_empty() {
        return Ok(json!([]));
    }
    if trimmed.starts_with('[') {
        let value: Value = serde_json::from_str(trimmed)
            .map_err(|error| format!("参数 JSON 解析失败: {error}"))?;
        let items = value
            .as_array()
            .ok_or_else(|| "参数应为每行一个，或为 JSON 字符串数组".to_string())?;
        let mut args = Vec::with_capacity(items.len());
        for item in items {
            let text = item
                .as_str()
                .ok_or_else(|| "参数数组只能包含字符串".to_string())?;
            args.push(text.to_string());
        }
        return Ok(json!(args));
    }
    let args: Vec<String> = trimmed
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty())
        .map(str::to_string)
        .collect();
    Ok(json!(args))
}

pub(crate) fn parse_price(label: &str, raw: String) -> Result<i64, String> {
    let raw = raw.trim();
    if raw.is_empty() {
        return Ok(0);
    }
    match raw.parse::<i64>() {
        Ok(value) if value >= 0 => Ok(value),
        _ => Err(format!("{label}必须是非负整数")),
    }
}

pub(crate) fn split_model_list(input: &str) -> Vec<String> {
    let mut models: Vec<String> = Vec::new();
    for part in input.split(|ch| matches!(ch, ',' | ';' | '\n' | '\r')) {
        let item = part.trim();
        if !item.is_empty() && !models.iter().any(|existing| existing == item) {
            models.push(item.to_string());
        }
    }
    models
}

pub(crate) fn default_provider_secret_name(name: &str) -> String {
    let mut out = String::from("PROVIDER_");
    for ch in name.chars() {
        if ch.is_ascii_alphanumeric() {
            out.push(ch.to_ascii_uppercase());
        } else {
            out.push('_');
        }
    }
    let mut result = out.trim_matches('_').to_string();
    if result == "PROVIDER" {
        result = "PROVIDER_API_KEY".to_string();
    }
    if result.len() > 128 {
        result.truncate(128);
    }
    result
}

pub(crate) fn valid_secret_name(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 128
        && name
            .chars()
            .all(|ch| ch.is_ascii_alphanumeric() || matches!(ch, '_' | '-' | '.'))
}

pub(crate) fn provider_form_presets() -> Vec<(&'static str, &'static str, &'static str, &'static str)> {
    vec![
        (
            "OpenAI",
            "openai",
            "https://api.openai.com/v1",
            "OPENAI_API_KEY",
        ),
        (
            "Anthropic",
            "anthropic",
            "https://api.anthropic.com",
            "ANTHROPIC_API_KEY",
        ),
        (
            "DeepSeek",
            "openai",
            "https://api.deepseek.com/v1",
            "DEEPSEEK_API_KEY",
        ),
        (
            "OpenRouter",
            "openai",
            "https://openrouter.ai/api/v1",
            "OPENROUTER_API_KEY",
        ),
        (
            "Gemini",
            "openai",
            "https://generativelanguage.googleapis.com/v1beta/openai/",
            "GEMINI_API_KEY",
        ),
        (
            "Ollama (本地)",
            "openai",
            "http://127.0.0.1:11434/v1",
            "",
        ),
    ]
}

pub(crate) fn parse_mcp_env(input: &str) -> Result<Value, String> {
    let trimmed = input.trim();
    if trimmed.is_empty() {
        return Ok(json!({}));
    }
    if trimmed.starts_with('{') {
        let value: Value = serde_json::from_str(trimmed)
            .map_err(|error| format!("环境变量 JSON 解析失败: {error}"))?;
        let map = value
            .as_object()
            .ok_or_else(|| "环境变量应为 KEY=VALUE，或为 JSON 对象".to_string())?;
        let mut env = serde_json::Map::new();
        for (key, item) in map {
            let text = item
                .as_str()
                .ok_or_else(|| format!("环境变量 {key} 的值必须是字符串"))?;
            env.insert(key.clone(), json!(text));
        }
        return Ok(Value::Object(env));
    }
    let mut env = serde_json::Map::new();
    for raw in trimmed.split(|ch| ch == '\n' || ch == ';') {
        let entry = raw.trim();
        if entry.is_empty() {
            continue;
        }
        let Some((key, value)) = entry.split_once('=') else {
            return Err(format!("环境变量项 `{entry}` 应为 KEY=VALUE"));
        };
        let key = key.trim();
        if key.is_empty() {
            return Err("环境变量名为空".into());
        }
        if key.chars().any(|ch| ch.is_whitespace() || ch == '=') {
            return Err(format!("环境变量名 `{key}` 不能包含空白或等号"));
        }
        if env.contains_key(key) {
            return Err(format!("环境变量重复: {key}"));
        }
        env.insert(key.to_string(), json!(value.trim()));
    }
    Ok(Value::Object(env))
}

pub(crate) fn one_line(text: &str) -> String {
    text.chars()
        .map(|ch| match ch {
            '\n' | '\r' => ' ',
            other => other,
        })
        .collect()
}

pub(crate) fn merge_missing_settings(target: &mut Value, base: &Value) {
    let (Some(target_obj), Some(base_obj)) = (target.as_object_mut(), base.as_object()) else {
        return;
    };
    for (key, value) in base_obj {
        match target_obj.get_mut(key) {
            None => {
                target_obj.insert(key.clone(), value.clone());
            }
            Some(existing) if existing.is_object() && value.is_object() => {
                merge_missing_settings(existing, value);
            }
            _ => {}
        }
    }
}

pub(crate) const PERMISSION_CATEGORIES: [(&str, &str); 8] = [
    ("read", "读取"),
    ("write", "文件写入"),
    ("command", "命令执行"),
    ("web", "网络/浏览器"),
    ("computer", "桌面操作"),
    ("connector", "连接器"),
    ("send_out", "对外发送"),
    ("config", "配置修改"),
];

pub(crate) fn apply_mcp_permission(current: &mut String, mode: &str) -> bool {
    if !matches!(mode, "never" | "ask" | "always") {
        return false;
    }
    *current = mode.to_string();
    true
}

pub(crate) fn apply_category_permission(
    permissions: &mut HashMap<String, String>,
    category: &str,
    mode: &str,
) -> bool {
    if !PERMISSION_CATEGORIES.iter().any(|(key, _)| *key == category) {
        return false;
    }
    match mode {
        "inherit" => {
            permissions.remove(category);
            true
        }
        "always" | "ask" | "never" => {
            permissions.insert(category.to_string(), mode.to_string());
            true
        }
        _ => false,
    }
}

pub(crate) fn apply_tool_policy(
    allowed: &mut Vec<String>,
    auto_approve: &mut Vec<String>,
    name: &str,
    mode: &str,
) -> bool {
    match mode {
        "deny" => {
            allowed.retain(|tool| tool != name);
            auto_approve.retain(|tool| tool != name);
        }
        "allow" => {
            if !allowed.iter().any(|tool| tool == name) {
                allowed.push(name.to_string());
            }
            auto_approve.retain(|tool| tool != name);
        }
        "auto" => {
            if !allowed.iter().any(|tool| tool == name) {
                allowed.push(name.to_string());
            }
            if !auto_approve.iter().any(|tool| tool == name) {
                auto_approve.push(name.to_string());
            }
        }
        _ => return false,
    }
    true
}

pub(crate) fn home_dir_string() -> Option<String> {
    if let Ok(home) = std::env::var("HOME") {
        if !home.trim().is_empty() {
            return Some(home);
        }
    }
    if let Ok(profile) = std::env::var("USERPROFILE") {
        if !profile.trim().is_empty() {
            return Some(profile);
        }
    }
    match (std::env::var("HOMEDRIVE"), std::env::var("HOMEPATH")) {
        (Ok(drive), Ok(path)) if !drive.trim().is_empty() || !path.trim().is_empty() => {
            Some(format!("{drive}{path}"))
        }
        _ => None,
    }
}

pub(crate) fn expand_home_path_with_home(path: &str, home: Option<&str>) -> String {
    let trimmed = path.trim();
    if trimmed == "~" {
        return home.unwrap_or("~").to_string();
    }
    if let Some(rest) = trimmed
        .strip_prefix("~/")
        .or_else(|| trimmed.strip_prefix("~\\"))
    {
        if let Some(home) = home {
            let separator = if home.contains('\\') { '\\' } else { '/' };
            return format!(
                "{}{}{}",
                home.trim_end_matches(['/', '\\']),
                separator,
                rest
            );
        }
    }
    trimmed.to_string()
}

pub(crate) fn expand_home_path(path: &str) -> String {
    let home = home_dir_string();
    expand_home_path_with_home(path, home.as_deref())
}

pub(crate) fn bot_choices(extra: Option<&Value>) -> Vec<(String, String)> {
    extra
        .and_then(|value| value.get("bots"))
        .and_then(Value::as_array)
        .map(|items| {
            items
                .iter()
                .filter_map(|bot| {
                    if bot
                        .get("archived")
                        .and_then(Value::as_bool)
                        .unwrap_or(false)
                    {
                        return None;
                    }
                    let id = bot.get("id").and_then(Value::as_str)?.to_string();
                    let name = bot
                        .get("name")
                        .and_then(Value::as_str)
                        .unwrap_or("")
                        .trim()
                        .to_string();
                    let label = if name.is_empty() {
                        id.clone()
                    } else {
                        name
                    };
                    Some((id, label))
                })
                .collect()
        })
        .unwrap_or_default()
}

pub(crate) fn model_choices(extra: Option<&Value>) -> Vec<(String, String)> {
    let mut choices: Vec<(String, String)> = Vec::new();
    let Some(providers) = extra
        .and_then(|value| value.get("providers"))
        .and_then(Value::as_array)
    else {
        return choices;
    };
    for provider in providers {
        if provider.get("enabled").and_then(Value::as_bool) == Some(false) {
            continue;
        }
        let provider_name = provider
            .get("providerName")
            .or_else(|| provider.get("providerId"))
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();
        let mut add_model = |model_id: &str| {
            if model_id.is_empty() || choices.iter().any(|(id, _)| id == model_id) {
                return;
            }
            let label = if provider_name.is_empty() {
                model_id.to_string()
            } else {
                format!("{provider_name} · {model_id}")
            };
            choices.push((model_id.to_string(), label));
        };
        if let Some(models) = provider.get("models").and_then(Value::as_array) {
            for model in models {
                if let Some(model_id) = model.as_str() {
                    add_model(model_id);
                }
            }
        }
        if let Some(default_model) = provider.get("defaultModel").and_then(Value::as_str) {
            add_model(default_model);
        }
    }
    choices
}

pub(crate) fn url_encode_segment(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    for byte in raw.as_bytes() {
        let ch = *byte as char;
        if ch.is_ascii_alphanumeric() || matches!(ch, '-' | '_' | '.' | '~') {
            out.push(ch);
        } else {
            out.push_str(&format!("%{byte:02X}"));
        }
    }
    out
}
