#[cfg(unix)]
use std::fs::{File, OpenOptions};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicBool, Ordering};
#[cfg(windows)]
use std::sync::OnceLock;
use std::time::{Duration, Instant};

static STOP_REQUESTED: AtomicBool = AtomicBool::new(false);

#[derive(Debug)]
pub enum LockError {
    AlreadyRunning,
    Other(String),
}

#[cfg(unix)]
pub struct InstanceLock {
    _file: File,
}

#[cfg(windows)]
pub struct InstanceLock {
    handle: usize,
}

#[cfg(windows)]
impl Drop for InstanceLock {
    fn drop(&mut self) {
        unsafe {
            windows_sys::Win32::Foundation::CloseHandle(self.handle as windows_sys::Win32::Foundation::HANDLE);
        }
    }
}

pub fn reset_stop_flag() {
    STOP_REQUESTED.store(false, Ordering::SeqCst);
}

#[cfg(windows)]
pub fn request_local_stop() {
    STOP_REQUESTED.store(true, Ordering::SeqCst);
}

pub fn configure_hidden(command: &mut Command) {
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        unsafe {
            command.pre_exec(|| {
                libc::setsid();
                Ok(())
            });
        }
    }
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        command.creation_flags(windows_sys::Win32::System::Threading::CREATE_NO_WINDOW);
    }
}

pub fn attach_parent_console() {
    #[cfg(windows)]
    unsafe {
        windows_sys::Win32::System::Console::AttachConsole(
            windows_sys::Win32::System::Console::ATTACH_PARENT_PROCESS,
        );
    }
}

pub fn ensure_user_path() {
    let Some(home) = std::env::var_os("HOME")
        .filter(|value| !value.is_empty())
        .or_else(|| std::env::var_os("USERPROFILE").filter(|value| !value.is_empty()))
    else {
        return;
    };
    let home = PathBuf::from(home);
    let dirs = [
        home.join(".bun/bin"),
        home.join(".local/bin"),
        home.join(".cargo/bin"),
        home.join(".local/share/pnpm"),
        home.join(".npm-global/bin"),
        home.join(".volta/bin"),
        home.join(".local/share/mise/shims"),
    ];
    let current = std::env::var_os("PATH").unwrap_or_default();
    let mut parts: Vec<PathBuf> = std::env::split_paths(&current).collect();
    let mut changed = false;
    for dir in dirs.into_iter().rev() {
        if dir.is_dir() && !parts.iter().any(|part| part == &dir) {
            parts.insert(0, dir);
            changed = true;
        }
    }
    if changed {
        if let Ok(joined) = std::env::join_paths(parts) {
            std::env::set_var("PATH", joined);
        }
    }
}

pub fn acquire_instance_lock(data_dir: &Path) -> Result<InstanceLock, LockError> {
    #[cfg(unix)]
    {
        use std::os::unix::io::AsRawFd;
        std::fs::create_dir_all(data_dir)
            .map_err(|error| LockError::Other(format!("无法创建数据目录: {error}")))?;
        let file = OpenOptions::new()
            .create(true)
            .read(true)
            .write(true)
            .open(data_dir.join("supervisor.lock"))
            .map_err(|error| LockError::Other(format!("无法打开 supervisor 锁文件: {error}")))?;
        let rc = unsafe { libc::flock(file.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) };
        if rc != 0 {
            let error = std::io::Error::last_os_error();
            if error.raw_os_error() == Some(libc::EWOULDBLOCK) {
                return Err(LockError::AlreadyRunning);
            }
            return Err(LockError::Other(format!("获取 supervisor 锁失败: {error}")));
        }
        Ok(InstanceLock { _file: file })
    }
    #[cfg(windows)]
    {
        use windows_sys::Win32::Foundation::{CloseHandle, GetLastError, ERROR_ALREADY_EXISTS};
        use windows_sys::Win32::System::Threading::CreateMutexW;
        let _ = data_dir;
        let name: Vec<u16> = "Local\\bot-launcher-supervisor"
            .encode_utf16()
            .chain(std::iter::once(0))
            .collect();
        let handle = unsafe { CreateMutexW(std::ptr::null(), 0, name.as_ptr()) };
        if handle.is_null() {
            return Err(LockError::Other(format!(
                "创建 supervisor 单实例锁失败 (error {})",
                unsafe { GetLastError() }
            )));
        }
        if unsafe { GetLastError() } == ERROR_ALREADY_EXISTS {
            unsafe {
                CloseHandle(handle);
            }
            return Err(LockError::AlreadyRunning);
        }
        Ok(InstanceLock {
            handle: handle as usize,
        })
    }
}

#[cfg(unix)]
extern "C" fn stop_signal_handler(_signal: libc::c_int) {
    STOP_REQUESTED.store(true, Ordering::SeqCst);
}

#[cfg(windows)]
static STOP_EVENT: OnceLock<usize> = OnceLock::new();

#[cfg(windows)]
fn stop_event_name() -> Vec<u16> {
    "Local\\bot-launcher-supervisor-stop"
        .encode_utf16()
        .chain(std::iter::once(0))
        .collect()
}

pub fn install_stop_handler() {
    #[cfg(unix)]
    unsafe {
        libc::signal(
            libc::SIGTERM,
            stop_signal_handler as *const () as libc::sighandler_t,
        );
        libc::signal(
            libc::SIGINT,
            stop_signal_handler as *const () as libc::sighandler_t,
        );
    }
    #[cfg(windows)]
    {
        use windows_sys::Win32::System::Threading::CreateEventW;
        let name = stop_event_name();
        let handle = unsafe { CreateEventW(std::ptr::null(), 1, 0, name.as_ptr()) };
        if !handle.is_null() {
            let _ = STOP_EVENT.set(handle as usize);
        }
    }
}

pub fn stop_requested() -> bool {
    if STOP_REQUESTED.load(Ordering::SeqCst) {
        return true;
    }
    #[cfg(windows)]
    if let Some(handle) = STOP_EVENT.get() {
        use windows_sys::Win32::Foundation::WAIT_OBJECT_0;
        use windows_sys::Win32::System::Threading::WaitForSingleObject;
        let event = *handle as windows_sys::Win32::Foundation::HANDLE;
        return unsafe { WaitForSingleObject(event, 0) == WAIT_OBJECT_0 };
    }
    false
}

pub fn request_supervisor_stop(pid: u32) -> bool {
    if pid == 0 {
        return false;
    }
    #[cfg(unix)]
    {
        if unsafe { libc::kill(pid as i32, libc::SIGTERM) } == 0 {
            return true;
        }
        false
    }
    #[cfg(windows)]
    {
        use windows_sys::Win32::Foundation::CloseHandle;
        use windows_sys::Win32::System::Threading::{OpenEventW, SetEvent, EVENT_MODIFY_STATE};
        let name = stop_event_name();
        let handle = unsafe { OpenEventW(EVENT_MODIFY_STATE, 0, name.as_ptr()) };
        if !handle.is_null() {
            let ok = unsafe { SetEvent(handle) };
            unsafe {
                CloseHandle(handle);
            }
            if ok != 0 {
                return true;
            }
        }
        if process_alive(pid) {
            terminate_process(pid);
            return true;
        }
        false
    }
}

pub fn process_alive(pid: u32) -> bool {
    if pid == 0 {
        return false;
    }
    #[cfg(unix)]
    {
        let rc = unsafe { libc::kill(pid as i32, 0) };
        rc == 0 || std::io::Error::last_os_error().raw_os_error() == Some(libc::EPERM)
    }
    #[cfg(windows)]
    {
        use windows_sys::Win32::Foundation::{CloseHandle, STILL_ACTIVE};
        use windows_sys::Win32::System::Threading::{
            GetExitCodeProcess, OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION,
        };
        let handle = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid) };
        if handle.is_null() {
            return false;
        }
        let mut code = 0u32;
        let ok = unsafe { GetExitCodeProcess(handle, &mut code) };
        unsafe {
            CloseHandle(handle);
        }
        ok != 0 && code == STILL_ACTIVE as u32
    }
}

pub fn terminate_process(pid: u32) {
    if pid == 0 {
        return;
    }
    #[cfg(unix)]
    {
        unsafe {
            libc::kill(pid as i32, libc::SIGTERM);
        }
        let deadline = Instant::now() + Duration::from_secs(2);
        while Instant::now() < deadline {
            if !process_alive(pid) {
                return;
            }
            std::thread::sleep(Duration::from_millis(50));
        }
        unsafe {
            libc::kill(pid as i32, libc::SIGKILL);
        }
    }
    #[cfg(windows)]
    {
        use windows_sys::Win32::Foundation::CloseHandle;
        use windows_sys::Win32::System::Threading::{OpenProcess, TerminateProcess, PROCESS_TERMINATE};
        let handle = unsafe { OpenProcess(PROCESS_TERMINATE, 0, pid) };
        if !handle.is_null() {
            unsafe {
                TerminateProcess(handle, 1);
                CloseHandle(handle);
            }
        }
        let deadline = Instant::now() + Duration::from_secs(2);
        while Instant::now() < deadline {
            if !process_alive(pid) {
                return;
            }
            std::thread::sleep(Duration::from_millis(50));
        }
    }
}

pub fn read_pid(path: &Path) -> Option<u32> {
    let text = std::fs::read_to_string(path).ok()?;
    text.trim().parse::<u32>().ok().filter(|pid| *pid > 0)
}

pub fn write_pid(path: &Path, pid: u32) -> Result<(), String> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)
            .map_err(|error| format!("创建 PID 目录失败: {error}"))?;
    }
    std::fs::write(path, format!("{pid}\n"))
        .map_err(|error| format!("写入 PID 文件 {} 失败: {error}", path.display()))
}

pub fn remove_pid(path: &Path) {
    let _ = std::fs::remove_file(path);
}

pub fn install_autostart(exe: &Path) -> Result<String, String> {
    #[cfg(windows)]
    {
        use windows_sys::Win32::Foundation::ERROR_SUCCESS;
        use windows_sys::Win32::System::Registry::{
            RegCloseKey, RegOpenKeyExW, RegSetValueExW, HKEY, HKEY_CURRENT_USER, KEY_SET_VALUE,
            REG_SZ,
        };
        let subkey = wide("Software\\Microsoft\\Windows\\CurrentVersion\\Run");
        let mut key: HKEY = std::ptr::null_mut();
        let rc = unsafe { RegOpenKeyExW(HKEY_CURRENT_USER, subkey.as_ptr(), 0, KEY_SET_VALUE, &mut key) };
        if rc != ERROR_SUCCESS {
            return Err(format!("打开 Windows Run 注册表项失败 (error {rc})"));
        }
        let value = wide(&format!("\"{}\"", exe.display()));
        let name = wide("BotLauncher");
        let rc = unsafe {
            RegSetValueExW(
                key,
                name.as_ptr(),
                0,
                REG_SZ,
                value.as_ptr() as *const u8,
                (value.len() * 2) as u32,
            )
        };
        unsafe {
            RegCloseKey(key);
        }
        if rc != ERROR_SUCCESS {
            return Err(format!("写入 Windows 自启动项失败 (error {rc})"));
        }
        Ok("HKCU\\Software\\Microsoft\\Windows\\CurrentVersion\\Run\\BotLauncher".to_string())
    }
    #[cfg(not(windows))]
    {
        let home = std::env::var("HOME")
            .ok()
            .filter(|value| !value.trim().is_empty())
            .ok_or_else(|| "缺少 HOME，无法确定自启动目录".to_string())?;
        let base = std::env::var("XDG_CONFIG_HOME")
            .ok()
            .filter(|value| !value.trim().is_empty())
            .map(PathBuf::from)
            .unwrap_or_else(|| PathBuf::from(home).join(".config"));
        let dir = base.join("autostart");
        std::fs::create_dir_all(&dir)
            .map_err(|error| format!("创建自启动目录失败: {error}"))?;
        let path = dir.join("bot-launcher.desktop");
        let escaped = exe.to_string_lossy().replace('"', "\\\"");
        let content = format!(
            "[Desktop Entry]\nType=Application\nName=Bot Launcher\nExec=\"{escaped}\" start\nX-GNOME-Autostart-enabled=true\nTerminal=false\n"
        );
        std::fs::write(&path, content)
            .map_err(|error| format!("写入自启动文件 {} 失败: {error}", path.display()))?;
        Ok(path.display().to_string())
    }
}

pub fn uninstall_autostart() -> Result<Option<String>, String> {
    #[cfg(windows)]
    {
        use windows_sys::Win32::Foundation::{ERROR_FILE_NOT_FOUND, ERROR_SUCCESS};
        use windows_sys::Win32::System::Registry::{
            RegCloseKey, RegDeleteValueW, RegOpenKeyExW, HKEY, HKEY_CURRENT_USER, KEY_SET_VALUE,
        };
        let subkey = wide("Software\\Microsoft\\Windows\\CurrentVersion\\Run");
        let mut key: HKEY = std::ptr::null_mut();
        let rc = unsafe { RegOpenKeyExW(HKEY_CURRENT_USER, subkey.as_ptr(), 0, KEY_SET_VALUE, &mut key) };
        if rc == ERROR_FILE_NOT_FOUND {
            return Ok(None);
        }
        if rc != ERROR_SUCCESS {
            return Err(format!("打开 Windows Run 注册表项失败 (error {rc})"));
        }
        let name = wide("BotLauncher");
        let rc = unsafe { RegDeleteValueW(key, name.as_ptr()) };
        unsafe {
            RegCloseKey(key);
        }
        if rc == ERROR_SUCCESS {
            return Ok(Some("HKCU\\Software\\Microsoft\\Windows\\CurrentVersion\\Run\\BotLauncher".to_string()));
        }
        if rc == ERROR_FILE_NOT_FOUND {
            return Ok(None);
        }
        Err(format!("删除 Windows 自启动项失败 (error {rc})"))
    }
    #[cfg(not(windows))]
    {
        let home = std::env::var("HOME")
            .ok()
            .filter(|value| !value.trim().is_empty())
            .ok_or_else(|| "缺少 HOME，无法确定自启动目录".to_string())?;
        let base = std::env::var("XDG_CONFIG_HOME")
            .ok()
            .filter(|value| !value.trim().is_empty())
            .map(PathBuf::from)
            .unwrap_or_else(|| PathBuf::from(home).join(".config"));
        let path = base.join("autostart").join("bot-launcher.desktop");
        if path.exists() {
            std::fs::remove_file(&path)
                .map_err(|error| format!("删除自启动文件 {} 失败: {error}", path.display()))?;
            Ok(Some(path.display().to_string()))
        } else {
            Ok(None)
        }
    }
}

#[cfg(not(windows))]
const BOT_LAUNCHER_ICON_SVG: &str = include_str!("../../assets/bot-launcher.svg");

#[cfg(not(windows))]
fn xdg_data_home() -> Result<PathBuf, String> {
    if let Some(value) = std::env::var_os("XDG_DATA_HOME") {
        let path = PathBuf::from(value);
        if !path.as_os_str().is_empty() {
            return Ok(path);
        }
    }
    let home = std::env::var("HOME")
        .ok()
        .filter(|value| !value.trim().is_empty())
        .ok_or_else(|| "缺少 HOME，无法确定应用启动器目录".to_string())?;
    Ok(PathBuf::from(home).join(".local").join("share"))
}

#[cfg(not(windows))]
fn desktop_quote(value: &str) -> String {
    let escaped = value
        .replace('%', "%%")
        .replace('\\', "\\\\")
        .replace('"', "\\\"");
    format!("\"{escaped}\"")
}

#[cfg(not(windows))]
fn desktop_launcher_content(exe: &Path, config_path: &Path) -> String {
    let exe = desktop_quote(&exe.to_string_lossy());
    let config = desktop_quote(&config_path.to_string_lossy());
    format!(
        "[Desktop Entry]\n\
Type=Application\n\
Version=1.0\n\
Name=Bot Launcher\n\
Name[zh_CN]=Bot Launcher\n\
Comment=Local AI desktop agent, quick chat and companion pet\n\
Comment[zh_CN]=本地 AI 桌面助手、快捷对话与桌宠\n\
Exec={exe} launch --config {config}\n\
Icon=bot-launcher\n\
Terminal=false\n\
StartupNotify=true\n\
Categories=Utility;\n\
Keywords=BotLauncher;AI;Agent;Chat;Bot;\n\
Actions=Quick;Settings;Quit;\n\
\n\
[Desktop Action Quick]\n\
Name=Quick Chat\n\
Name[zh_CN]=快捷对话\n\
Exec={exe} toggle-quick --config {config}\n\
\n\
[Desktop Action Settings]\n\
Name=Settings\n\
Name[zh_CN]=设置\n\
Exec={exe} show-settings --config {config}\n\
\n\
[Desktop Action Quit]\n\
Name=Quit Bot Launcher\n\
Name[zh_CN]=完全退出 Bot Launcher\n\
Exec={exe} stop --config {config}\n"
    )
}

#[cfg(not(windows))]
pub fn desktop_launcher_path() -> Option<PathBuf> {
    xdg_data_home()
        .ok()
        .map(|base| base.join("applications").join("bot-launcher.desktop"))
}

#[cfg(not(windows))]
pub fn install_desktop_launcher(exe: &Path, config_path: &Path) -> Result<Option<String>, String> {
    let base = xdg_data_home()?;
    let applications = base.join("applications");
    let icons = base.join("icons").join("hicolor").join("scalable").join("apps");
    std::fs::create_dir_all(&applications)
        .map_err(|error| format!("创建应用启动器目录失败: {error}"))?;
    std::fs::create_dir_all(&icons)
        .map_err(|error| format!("创建应用图标目录失败: {error}"))?;
    let path = applications.join("bot-launcher.desktop");
    std::fs::write(&path, desktop_launcher_content(exe, config_path))
        .map_err(|error| format!("写入应用启动器 {} 失败: {error}", path.display()))?;
    std::fs::write(icons.join("bot-launcher.svg"), BOT_LAUNCHER_ICON_SVG)
        .map_err(|error| format!("写入应用图标失败: {error}"))?;
    Ok(Some(path.display().to_string()))
}

#[cfg(windows)]
pub fn install_desktop_launcher(_exe: &Path, _config_path: &Path) -> Result<Option<String>, String> {
    Ok(None)
}

#[cfg(not(windows))]
pub fn uninstall_desktop_launcher() -> Result<Option<String>, String> {
    let base = xdg_data_home()?;
    let path = base.join("applications").join("bot-launcher.desktop");
    let removed = if path.exists() {
        std::fs::remove_file(&path)
            .map_err(|error| format!("删除应用启动器 {} 失败: {error}", path.display()))?;
        Some(path.display().to_string())
    } else {
        None
    };
    let icon = base.join("icons").join("hicolor").join("scalable").join("apps").join("bot-launcher.svg");
    if icon.exists() {
        let _ = std::fs::remove_file(icon);
    }
    Ok(removed)
}

#[cfg(windows)]
pub fn uninstall_desktop_launcher() -> Result<Option<String>, String> {
    Ok(None)
}

#[cfg(windows)]
fn wide(value: &str) -> Vec<u16> {
    value.encode_utf16().chain(std::iter::once(0)).collect()
}

#[cfg(target_os = "linux")]
fn xfce_desktop() -> bool {
    ["XDG_CURRENT_DESKTOP", "DESKTOP_SESSION"]
        .iter()
        .any(|key| {
            std::env::var(key)
                .map(|value| value.to_ascii_lowercase().contains("xfce"))
                .unwrap_or(false)
        })
}

#[cfg(target_os = "linux")]
fn xfce_value(channel: &str, property: &str) -> Option<String> {
    let output = Command::new("xfconf-query")
        .args(["-c", channel, "-p", property])
        .output()
        .ok()?;
    if !output.status.success() {
        return None;
    }
    Some(String::from_utf8_lossy(&output.stdout).trim().to_string())
}

#[cfg(target_os = "linux")]
fn xfce_quote(value: &str) -> String {
    format!("\"{}\"", value.replace('\\', "\\\\").replace('"', "\\\""))
}

#[cfg(target_os = "linux")]
pub fn ensure_xfce_integration(
    exe: &Path,
    config_path: &Path,
    hotkey: &str,
) -> Option<String> {
    if !xfce_desktop() || std::env::var_os("DISPLAY").is_none() {
        return None;
    }
    let accelerator = crate::config::xfce_accelerator(hotkey)?;
    let property = format!("/commands/custom/{accelerator}");
    let command = format!(
        "{} toggle-quick --config {}",
        xfce_quote(&exe.to_string_lossy()),
        xfce_quote(&config_path.to_string_lossy())
    );
    let current = xfce_value("xfce4-keyboard-shortcuts", &property);
    if current.as_deref() == Some(command.as_str()) {
        return Some(accelerator);
    }
    let mut setter = Command::new("xfconf-query");
    setter.args(["-c", "xfce4-keyboard-shortcuts", "-p", &property]);
    if current.is_some() {
        setter.arg("-s").arg(&command);
    } else {
        setter.args(["-n", "-t", "string", "-s"]).arg(&command);
    }
    setter
        .status()
        .ok()
        .is_some_and(|status| status.success())
        .then_some(accelerator)
}

#[cfg(target_os = "linux")]
pub fn remove_xfce_integration(
    exe: &Path,
    config_path: &Path,
    hotkey: &str,
) -> bool {
    if !xfce_desktop() || std::env::var_os("DISPLAY").is_none() {
        return false;
    }
    let Some(accelerator) = crate::config::xfce_accelerator(hotkey) else {
        return false;
    };
    let property = format!("/commands/custom/{accelerator}");
    let command = format!(
        "{} toggle-quick --config {}",
        xfce_quote(&exe.to_string_lossy()),
        xfce_quote(&config_path.to_string_lossy())
    );
    if xfce_value("xfce4-keyboard-shortcuts", &property).as_deref() != Some(command.as_str()) {
        return false;
    }
    Command::new("xfconf-query")
        .args(["-c", "xfce4-keyboard-shortcuts", "-p", &property, "-r"])
        .status()
        .ok()
        .is_some_and(|status| status.success())
}

#[cfg(target_os = "linux")]
pub fn ensure_xfce_compositing() -> bool {
    if !xfce_desktop() || std::env::var_os("DISPLAY").is_none() {
        return false;
    }
    let current = xfce_value("xfwm4", "/general/use_compositing");
    if current.as_deref() == Some("true") {
        return false;
    }
    let mut setter = Command::new("xfconf-query");
    setter.args(["-c", "xfwm4", "-p", "/general/use_compositing"]);
    if current.is_some() {
        setter.args(["-s", "true"]);
    } else {
        setter.args(["-n", "-t", "bool", "-s", "true"]);
    }
    setter
        .status()
        .ok()
        .is_some_and(|status| status.success())
}

#[cfg(not(target_os = "linux"))]
pub fn ensure_xfce_integration(
    _exe: &Path,
    _config_path: &Path,
    _hotkey: &str,
) -> Option<String> {
    None
}

#[cfg(not(target_os = "linux"))]
pub fn remove_xfce_integration(
    _exe: &Path,
    _config_path: &Path,
    _hotkey: &str,
) -> bool {
    false
}

#[cfg(not(target_os = "linux"))]
pub fn ensure_xfce_compositing() -> bool {
    false
}

#[cfg(all(test, not(windows)))]
mod tests {
    use super::*;

    #[test]
    fn desktop_launcher_entry_supports_launch_and_actions() {
        let entry = desktop_launcher_content(
            Path::new("/opt/Bot Launcher/bot-launcher"),
            Path::new("/opt/Bot Launcher/config.json"),
        );
        assert!(entry.contains(
            "Exec=\"/opt/Bot Launcher/bot-launcher\" launch --config \"/opt/Bot Launcher/config.json\""
        ));
        assert!(entry.contains("[Desktop Action Quick]"));
        assert!(entry.contains("[Desktop Action Quit]"));
        assert!(entry.contains("Icon=bot-launcher"));
        assert!(!entry.contains("pi-bot"));
    }
}
