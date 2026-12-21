//! In-memory secret vault.

use super::*;

// ─────────────────────────── Secret vault ───────────────────────────

pub(super) static SECRET_VAULT: LazyLock<StdMutex<HashMap<String, String>>> =
    LazyLock::new(|| StdMutex::new(HashMap::new()));

pub(super) fn valid_secret_name(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 128
        && name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '-' | '.'))
}

pub fn secret_set(name: &str, value: &str) -> Result<(), String> {
    if !valid_secret_name(name) {
        return Err("密钥名只能包含字母、数字、_、-、.，长度 1-128".into());
    }
    if value.len() > 16 * 1024 {
        return Err("密钥值不能超过 16KB".into());
    }
    SECRET_VAULT
        .lock()
        .map_err(|_| "密钥库锁失败".to_string())?
        .insert(name.to_string(), value.to_string());
    Ok(())
}

pub fn secret_delete(name: &str) -> bool {
    SECRET_VAULT
        .lock()
        .map(|mut vault| vault.remove(name).is_some())
        .unwrap_or(false)
}

pub fn secret_names() -> Vec<String> {
    let mut names: Vec<String> = SECRET_VAULT
        .lock()
        .map(|vault| vault.keys().cloned().collect())
        .unwrap_or_default();
    names.sort();
    names
}

/// Resolve a secret from the in-memory vault first, then the process environment.
pub fn lookup_secret(name: &str) -> Option<String> {
    if let Ok(vault) = SECRET_VAULT.lock() {
        if let Some(value) = vault.get(name) {
            if !value.is_empty() {
                return Some(value.clone());
            }
        }
    }
    std::env::var(name).ok().filter(|value| !value.is_empty())
}

pub fn masked_vault_info() -> Value {
    let entries: Vec<Value> = secret_names()
        .into_iter()
        .map(|name| json!({"name": name, "masked": "********"}))
        .collect();
    json!({"entries": entries, "storage": "memory"})
}
