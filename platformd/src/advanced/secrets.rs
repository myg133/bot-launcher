use super::*;
use base64::engine::general_purpose::STANDARD;
use rand::RngCore;
use ring::aead::{Aad, LessSafeKey, Nonce, UnboundKey, AES_256_GCM};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::path::PathBuf;

const VAULT_VERSION: u32 = 1;
const VAULT_ALGORITHM: &str = "aes-256-gcm";
const VAULT_AAD: &[u8] = b"bot-launcher-secrets-v1";
const VAULT_ENV_KEY: &str = "BOT_LAUNCHER_VAULT_KEY";

#[derive(Default)]
struct VaultState {
    path: Option<PathBuf>,
    key: Option<[u8; 32]>,
    values: HashMap<String, String>,
}

#[derive(Serialize, Deserialize)]
struct VaultFile {
    version: u32,
    algorithm: String,
    nonce: String,
    ciphertext: String,
}

static SECRET_VAULT: LazyLock<StdMutex<VaultState>> =
    LazyLock::new(|| StdMutex::new(VaultState::default()));

pub(super) fn valid_secret_name(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 128
        && name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '-' | '.'))
}

pub fn secret_vault_file(data_dir: &FsPath) -> PathBuf {
    data_dir.join("secrets.vault")
}

fn secret_key_file(data_dir: &FsPath) -> PathBuf {
    data_dir.join("secrets.key")
}

fn write_private(path: &FsPath, bytes: &[u8]) -> Result<(), String> {
    use std::io::Write;
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create(true).truncate(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let mut file = options
        .open(path)
        .map_err(|e| format!("打开 {} 失败: {e}", path.display()))?;
    file.write_all(bytes)
        .map_err(|e| format!("写入 {} 失败: {e}", path.display()))?;
    let _ = file.sync_all();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600))
            .map_err(|e| format!("设置 {} 权限失败: {e}", path.display()))?;
    }
    Ok(())
}

fn decode_key_text(text: &str) -> Result<[u8; 32], String> {
    let trimmed = text.trim();
    let raw = STANDARD
        .decode(trimmed)
        .map_err(|_| "密钥库主密钥必须是 base64 编码的 32 字节".to_string())?;
    let key: [u8; 32] = raw
        .try_into()
        .map_err(|_| "密钥库主密钥长度必须为 32 字节".to_string())?;
    Ok(key)
}

fn load_or_create_key(data_dir: &FsPath) -> Result<[u8; 32], String> {
    if let Ok(value) = std::env::var(VAULT_ENV_KEY) {
        if !value.trim().is_empty() {
            return decode_key_text(&value);
        }
    }
    let path = secret_key_file(data_dir);
    let vault_exists = secret_vault_file(data_dir).exists();
    if path.exists() {
        let text = std::fs::read_to_string(&path)
            .map_err(|e| format!("读取密钥库主密钥 {} 失败: {e}", path.display()))?;
        return decode_key_text(&text);
    }
    if vault_exists {
        return Err(format!(
            "密钥库文件已存在但缺少主密钥 {}；请恢复主密钥或设置环境变量 {VAULT_ENV_KEY}",
            path.display()
        ));
    }
    let mut key = [0u8; 32];
    rand::rngs::OsRng.fill_bytes(&mut key);
    std::fs::create_dir_all(data_dir)
        .map_err(|e| format!("创建数据目录 {} 失败: {e}", data_dir.display()))?;
    write_private(&path, STANDARD.encode(key).as_bytes())?;
    Ok(key)
}

fn encrypt_values(
    key: &[u8; 32],
    values: &BTreeMap<String, String>,
) -> Result<VaultFile, String> {
    let plaintext = serde_json::to_vec(values).map_err(|e| format!("序列化密钥库失败: {e}"))?;
    let key = LessSafeKey::new(
        UnboundKey::new(&AES_256_GCM, key).map_err(|_| "初始化密钥库加密器失败".to_string())?,
    );
    let mut nonce = [0u8; 12];
    rand::rngs::OsRng.fill_bytes(&mut nonce);
    let mut ciphertext = plaintext;
    key.seal_in_place_append_tag(
        Nonce::assume_unique_for_key(nonce),
        Aad::from(VAULT_AAD),
        &mut ciphertext,
    )
    .map_err(|_| "加密密钥库失败".to_string())?;
    Ok(VaultFile {
        version: VAULT_VERSION,
        algorithm: VAULT_ALGORITHM.to_string(),
        nonce: STANDARD.encode(nonce),
        ciphertext: STANDARD.encode(ciphertext),
    })
}

fn decrypt_values(key: &[u8; 32], file: &VaultFile) -> Result<BTreeMap<String, String>, String> {
    if file.version != VAULT_VERSION || file.algorithm != VAULT_ALGORITHM {
        return Err("密钥库文件版本或算法不受支持".into());
    }
    let nonce_raw = STANDARD
        .decode(file.nonce.trim())
        .map_err(|_| "密钥库 nonce 损坏".to_string())?;
    let nonce: [u8; 12] = nonce_raw
        .try_into()
        .map_err(|_| "密钥库 nonce 长度无效".to_string())?;
    let mut ciphertext = STANDARD
        .decode(file.ciphertext.trim())
        .map_err(|_| "密钥库密文损坏".to_string())?;
    let key = LessSafeKey::new(
        UnboundKey::new(&AES_256_GCM, key).map_err(|_| "初始化密钥库解密器失败".to_string())?,
    );
    let plaintext = key
        .open_in_place(
            Nonce::assume_unique_for_key(nonce),
            Aad::from(VAULT_AAD),
            &mut ciphertext,
        )
        .map_err(|_| "无法解密密钥库（主密钥不匹配或文件损坏）".to_string())?;
    serde_json::from_slice(plaintext).map_err(|e| format!("解析密钥库明文失败: {e}"))
}

fn persist_vault(state: &VaultState) -> Result<(), String> {
    let (Some(path), Some(key)) = (state.path.as_ref(), state.key.as_ref()) else {
        return Ok(());
    };
    let values: BTreeMap<String, String> = state
        .values
        .iter()
        .map(|(name, value)| (name.clone(), value.clone()))
        .collect();
    let file = encrypt_values(key, &values)?;
    let encoded =
        serde_json::to_vec_pretty(&file).map_err(|e| format!("序列化密钥库文件失败: {e}"))?;
    let temp = path.with_extension("vault.tmp");
    write_private(&temp, &encoded)?;
    if cfg!(windows) && path.exists() {
        let _ = std::fs::remove_file(path);
    }
    std::fs::rename(&temp, path)
        .map_err(|e| format!("替换密钥库文件 {} 失败: {e}", path.display()))?;
    Ok(())
}

pub fn init_secret_vault(data_dir: &FsPath) -> Result<(), String> {
    std::fs::create_dir_all(data_dir)
        .map_err(|e| format!("创建数据目录 {} 失败: {e}", data_dir.display()))?;
    let key = load_or_create_key(data_dir)?;
    let path = secret_vault_file(data_dir);
    let values = if path.exists() {
        let text = std::fs::read_to_string(&path)
            .map_err(|e| format!("读取密钥库 {} 失败: {e}", path.display()))?;
        let file: VaultFile = serde_json::from_str(&text)
            .map_err(|e| format!("解析密钥库文件 {} 失败: {e}", path.display()))?;
        decrypt_values(&key, &file)?
            .into_iter()
            .collect::<HashMap<_, _>>()
    } else {
        HashMap::new()
    };
    let mut state = SECRET_VAULT
        .lock()
        .map_err(|_| "密钥库锁失败".to_string())?;
    state.path = Some(path);
    state.key = Some(key);
    state.values = values;
    Ok(())
}

pub fn secret_set(name: &str, value: &str) -> Result<(), String> {
    if !valid_secret_name(name) {
        return Err("密钥名只能包含字母、数字、_、-、.，长度 1-128".into());
    }
    if value.len() > 16 * 1024 {
        return Err("密钥值不能超过 16KB".into());
    }
    let mut state = SECRET_VAULT
        .lock()
        .map_err(|_| "密钥库锁失败".to_string())?;
    let previous = state.values.insert(name.to_string(), value.to_string());
    if let Err(error) = persist_vault(&state) {
        match previous {
            Some(old) => {
                state.values.insert(name.to_string(), old);
            }
            None => {
                state.values.remove(name);
            }
        }
        return Err(error);
    }
    Ok(())
}

pub fn secret_delete(name: &str) -> Result<bool, String> {
    let mut state = SECRET_VAULT
        .lock()
        .map_err(|_| "密钥库锁失败".to_string())?;
    let previous = state.values.remove(name);
    if previous.is_none() {
        return Ok(false);
    }
    if let Err(error) = persist_vault(&state) {
        if let Some(old) = previous {
            state.values.insert(name.to_string(), old);
        }
        return Err(error);
    }
    Ok(true)
}

pub fn secret_names() -> Vec<String> {
    let mut names: Vec<String> = SECRET_VAULT
        .lock()
        .map(|state| state.values.keys().cloned().collect())
        .unwrap_or_default();
    names.sort();
    names
}

pub fn lookup_secret(name: &str) -> Option<String> {
    if let Ok(state) = SECRET_VAULT.lock() {
        if let Some(value) = state.values.get(name) {
            if !value.is_empty() {
                return Some(value.clone());
            }
        }
    }
    std::env::var(name).ok().filter(|value| !value.is_empty())
}

pub fn masked_vault_info() -> Value {
    let (persistent, file_name) = SECRET_VAULT
        .lock()
        .map(|state| {
            (
                state.path.is_some(),
                state
                    .path
                    .as_ref()
                    .and_then(|path| path.file_name())
                    .map(|name| name.to_string_lossy().to_string()),
            )
        })
        .unwrap_or((false, None));
    let entries: Vec<Value> = secret_names()
        .into_iter()
        .map(|name| json!({"name": name, "masked": "********"}))
        .collect();
    json!({
        "entries": entries,
        "storage": if persistent { "encrypted-file" } else { "memory" },
        "persistent": persistent,
        "algorithm": VAULT_ALGORITHM,
        "file": file_name,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn encrypted_vault_roundtrip_rejects_wrong_key() {
        let key = [7u8; 32];
        let mut values = BTreeMap::new();
        values.insert("API_KEY".to_string(), "secret-value".to_string());
        let file = encrypt_values(&key, &values).expect("encrypt");
        assert!(!file.ciphertext.contains("secret-value"));
        let decoded = decrypt_values(&key, &file).expect("decrypt");
        assert_eq!(decoded.get("API_KEY").map(String::as_str), Some("secret-value"));
        assert!(decrypt_values(&[8u8; 32], &file).is_err());
    }
}
