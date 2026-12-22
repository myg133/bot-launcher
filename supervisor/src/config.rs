use serde_json::Value;
use std::net::{SocketAddr, ToSocketAddrs};
use std::path::{Path, PathBuf};

#[derive(Clone, Debug)]
pub struct Layout {
    pub root: PathBuf,
    pub config_path: PathBuf,
    pub data_dir: PathBuf,
    pub logs_dir: PathBuf,
    pub listen: String,
    pub api_token: Option<String>,
    #[cfg_attr(not(windows), allow(dead_code))]
    pub hotkey: String,
}

impl Layout {
    pub fn discover(config_arg: Option<&Path>) -> Result<Self, String> {
        let exe = std::env::current_exe()
            .map_err(|error| format!("无法定位当前可执行文件: {error}"))?;
        let exe_dir = exe
            .parent()
            .map(Path::to_path_buf)
            .unwrap_or_else(|| PathBuf::from("."));
        let root = env_nonempty("PIBOT_ROOT")
            .map(PathBuf::from)
            .unwrap_or_else(|| detect_root(&exe_dir));
        let config_path = if let Some(path) = config_arg {
            path.to_path_buf()
        } else if let Some(path) = env_nonempty("PIBOT_CONFIG") {
            PathBuf::from(path)
        } else if root.join("config").join("config.json").is_file() {
            root.join("config").join("config.json")
        } else {
            root.join("config.json")
        };
        let config_path = if config_path.is_absolute() {
            config_path
        } else {
            std::env::current_dir()
                .map_err(|error| format!("无法获取当前目录: {error}"))?
                .join(config_path)
        };
        let text = std::fs::read_to_string(&config_path)
            .map_err(|error| format!("读取配置 {} 失败: {error}", config_path.display()))?;
        let value: Value = serde_json::from_str(&text)
            .map_err(|error| format!("解析配置 {} 失败: {error}", config_path.display()))?;
        let listen = value
            .get("listen")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|value| !value.is_empty())
            .unwrap_or("127.0.0.1:9300")
            .to_string();
        let api_token = value
            .get("apiToken")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|value| !value.is_empty())
            .map(str::to_string);
        let hotkey = value
            .pointer("/defaults/ui/hotkey")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|value| !value.is_empty())
            .unwrap_or("$mod+Shift+p")
            .to_string();
        let config_dir = config_path
            .parent()
            .filter(|path| !path.as_os_str().is_empty())
            .unwrap_or_else(|| Path::new("."));
        let raw_data = value
            .get("dataDir")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|value| !value.is_empty())
            .unwrap_or(".platform-data");
        let data_path = PathBuf::from(raw_data);
        let data_dir = if data_path.is_absolute() {
            data_path
        } else {
            config_dir.join(data_path)
        };
        let logs_dir = root.join("logs");
        Ok(Self {
            root,
            config_path,
            data_dir,
            logs_dir,
            listen,
            api_token,
            hotkey,
        })
    }

    pub fn base_url(&self) -> String {
        format!("http://{}", self.listen)
    }

    pub fn socket_addrs(&self) -> Result<Vec<SocketAddr>, String> {
        self.listen
            .to_socket_addrs()
            .map(|iter| iter.collect())
            .map_err(|error| format!("解析监听地址 {} 失败: {error}", self.listen))
    }

    pub fn platformd_bin(&self) -> Result<PathBuf, String> {
        self.resolve_bin("pibot-platformd", "PIBOT_PLATFORMD_BIN", false)
            .ok_or_else(|| "未找到 pibot-platformd 可执行文件（bin/ 或开发构建目录）".to_string())
    }

    pub fn launcher_bin(&self) -> Result<PathBuf, String> {
        self.resolve_bin("pibot-launcher", "PIBOT_LAUNCHER_BIN", true)
            .ok_or_else(|| "未找到 pibot-launcher 可执行文件（bin/ 或开发构建目录）".to_string())
    }

    pub fn pet_bin(&self) -> Result<PathBuf, String> {
        self.resolve_bin("pibot-pet", "PIBOT_PET_BIN", true)
            .ok_or_else(|| "未找到 pibot-pet 可执行文件（bin/ 或开发构建目录）".to_string())
    }

    pub fn ensure_dirs(&self) -> Result<(), String> {
        std::fs::create_dir_all(&self.data_dir)
            .map_err(|error| format!("无法创建数据目录 {}: {error}", self.data_dir.display()))?;
        std::fs::create_dir_all(&self.logs_dir)
            .map_err(|error| format!("无法创建日志目录 {}: {error}", self.logs_dir.display()))?;
        Ok(())
    }

    pub fn pid_file(&self, name: &str) -> PathBuf {
        self.data_dir.join(format!("{name}.pid"))
    }

    fn resolve_bin(&self, name: &str, env_key: &str, ui: bool) -> Option<PathBuf> {
        if let Some(value) = env_nonempty(env_key) {
            let path = PathBuf::from(value);
            if path.is_file() {
                return Some(path);
            }
        }
        let exe_dir = std::env::current_exe().ok()?.parent()?.to_path_buf();
        let file_name = format!("{name}{}", std::env::consts::EXE_SUFFIX);
        for candidate in [
            self.root.join("bin").join(&file_name),
            exe_dir.join(&file_name),
        ] {
            if candidate.is_file() {
                return Some(candidate);
            }
        }
        let profile = exe_dir.file_name()?.to_string_lossy();
        let candidate = if ui {
            self.root
                .join("ui")
                .join("target")
                .join(profile.as_ref())
                .join(&file_name)
        } else {
            self.root
                .join("target")
                .join(profile.as_ref())
                .join(&file_name)
        };
        candidate.is_file().then_some(candidate)
    }
}

fn env_nonempty(key: &str) -> Option<String> {
    std::env::var(key)
        .ok()
        .map(|value| value.trim().to_string())
        .filter(|value| !value.is_empty())
}

fn detect_root(exe_dir: &Path) -> PathBuf {
    if exe_dir.join("bin").is_dir() || exe_dir.join("config").join("config.json").is_file() {
        return exe_dir.to_path_buf();
    }
    let profile = exe_dir.file_name().and_then(|value| value.to_str());
    if matches!(profile, Some("release" | "debug"))
        && exe_dir
            .parent()
            .and_then(Path::file_name)
            .is_some_and(|name| name == "target")
    {
        if let Some(root) = exe_dir.parent().and_then(Path::parent) {
            if root.join("platformd").is_dir() && root.join("ui").is_dir() {
                return root.to_path_buf();
            }
        }
    }
    exe_dir.to_path_buf()
}

#[cfg_attr(not(windows), allow(dead_code))]
pub fn parse_hotkey(raw: &str) -> Option<(u32, u32)> {
    let raw = raw.trim();
    let mut mods = 0u32;
    let mut key = None;
    for part in raw.split('+').map(str::trim).filter(|part| !part.is_empty()) {
        match part.to_ascii_lowercase().as_str() {
            "$mod" | "mod" | "super" | "win" | "windows" => mods |= 0x0008,
            "shift" => mods |= 0x0004,
            "ctrl" | "control" => mods |= 0x0002,
            "alt" => mods |= 0x0001,
            other => {
                key = virtual_key(other);
            }
        }
    }
    let key = key?;
    Some((mods | 0x4000, key))
}

#[cfg_attr(not(windows), allow(dead_code))]
fn virtual_key(name: &str) -> Option<u32> {
    let mut chars = name.chars();
    if let (Some(ch), None) = (chars.next(), chars.next()) {
        if ch.is_ascii_alphanumeric() {
            return Some(ch.to_ascii_uppercase() as u32);
        }
    }
    match name {
        "space" => Some(0x20),
        "enter" | "return" => Some(0x0D),
        "tab" => Some(0x09),
        "escape" | "esc" => Some(0x1B),
        "f1" => Some(0x70),
        "f2" => Some(0x71),
        "f3" => Some(0x72),
        "f4" => Some(0x73),
        "f5" => Some(0x74),
        "f6" => Some(0x75),
        "f7" => Some(0x76),
        "f8" => Some(0x77),
        "f9" => Some(0x78),
        "f10" => Some(0x79),
        "f11" => Some(0x7A),
        "f12" => Some(0x7B),
        _ => None,
    }
}

#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
pub fn xfce_accelerator(raw: &str) -> Option<String> {
    let mut output = String::new();
    let mut key = None;
    for part in raw.split('+').map(str::trim).filter(|part| !part.is_empty()) {
        match part.to_ascii_lowercase().as_str() {
            "$mod" | "mod" | "super" | "win" | "windows" => output.push_str("<Super>"),
            "shift" => output.push_str("<Shift>"),
            "ctrl" | "control" => output.push_str("<Primary>"),
            "alt" => output.push_str("<Alt>"),
            other => key = xfce_key(other),
        }
    }
    output.push_str(&key?);
    Some(output)
}

fn xfce_key(name: &str) -> Option<String> {
    let name = name.trim();
    let lower = name.to_ascii_lowercase();
    if lower.len() == 1 && lower.as_bytes()[0].is_ascii_alphanumeric() {
        return Some(lower);
    }
    let key = match lower.as_str() {
        "space" => "space",
        "enter" | "return" => "Return",
        "tab" => "Tab",
        "escape" | "esc" => "Escape",
        "delete" => "Delete",
        "backspace" => "BackSpace",
        "f1" => "F1",
        "f2" => "F2",
        "f3" => "F3",
        "f4" => "F4",
        "f5" => "F5",
        "f6" => "F6",
        "f7" => "F7",
        "f8" => "F8",
        "f9" => "F9",
        "f10" => "F10",
        "f11" => "F11",
        "f12" => "F12",
        _ => return None,
    };
    Some(key.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn builds_xfce_accelerators_from_hotkey() {
        assert_eq!(
            xfce_accelerator("$mod+Shift+p").as_deref(),
            Some("<Super><Shift>p")
        );
        assert_eq!(
            xfce_accelerator("$mod+Shift+space").as_deref(),
            Some("<Super><Shift>space")
        );
        assert_eq!(
            xfce_accelerator("Ctrl+Alt+F5").as_deref(),
            Some("<Primary><Alt>F5")
        );
        assert_eq!(xfce_accelerator("nonsense"), None);
    }

    #[test]
    fn parses_default_hotkey_with_mod_and_shift() {
        assert_eq!(parse_hotkey("$mod+Shift+p"), Some((0x4000 | 0x0008 | 0x0004, 0x50)));
        assert_eq!(parse_hotkey("$mod+Shift+space"), Some((0x4000 | 0x0008 | 0x0004, 0x20)));
        assert_eq!(parse_hotkey("Ctrl+Alt+F5"), Some((0x4000 | 0x0002 | 0x0001, 0x74)));
        assert_eq!(parse_hotkey("nonsense"), None);
    }
}
