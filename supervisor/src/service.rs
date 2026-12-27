use crate::config::Layout;
use crate::platform;
use std::fs::OpenOptions;
use std::io::{Read, Write};
use std::net::{SocketAddr, TcpStream};
use std::path::Path;
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

const DEFAULT_LOG_MAX_BYTES: u64 = 5 * 1024 * 1024;
const LOG_BACKUPS: usize = 3;

fn log_max_bytes() -> u64 {
    std::env::var("BOT_LAUNCHER_LOG_MAX_BYTES")
        .ok()
        .and_then(|value| value.trim().parse::<u64>().ok())
        .filter(|value| *value >= 1024)
        .unwrap_or(DEFAULT_LOG_MAX_BYTES)
}

fn backup_path(path: &Path, index: usize) -> std::path::PathBuf {
    let mut name = path.as_os_str().to_os_string();
    name.push(format!(".{index}"));
    std::path::PathBuf::from(name)
}

pub fn rotate_log_if_needed(path: &Path) -> Result<bool, String> {
    rotate_log_with_limit(path, log_max_bytes(), LOG_BACKUPS)
}

fn rotate_log_with_limit(path: &Path, max_bytes: u64, keep: usize) -> Result<bool, String> {
    let len = match std::fs::metadata(path) {
        Ok(metadata) => metadata.len(),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(false),
        Err(error) => return Err(format!("读取日志 {} 失败: {error}", path.display())),
    };
    if len < max_bytes || keep == 0 {
        return Ok(false);
    }
    for index in (1..=keep).rev() {
        let target = backup_path(path, index);
        if index == keep {
            let _ = std::fs::remove_file(&target);
        }
        if index > 1 {
            let source = backup_path(path, index - 1);
            if source.is_file() {
                let _ = std::fs::remove_file(&target);
                std::fs::rename(&source, &target)
                    .map_err(|error| format!("轮转日志 {} 失败: {error}", source.display()))?;
            }
        }
    }
    let first = backup_path(path, 1);
    let _ = std::fs::remove_file(&first);
    std::fs::rename(path, &first)
        .map_err(|error| format!("轮转日志 {} 失败: {error}", path.display()))?;
    Ok(true)
}

pub fn log_line(layout: &Layout, message: &str) {
    let _ = layout.ensure_dirs();
    let secs = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_secs())
        .unwrap_or(0);
    let line = format!("{secs} pid={} {message}\n", std::process::id());
    let log_path = layout.logs_dir.join("supervisor.log");
    let _ = rotate_log_if_needed(&log_path);
    if let Ok(mut file) = OpenOptions::new()
        .create(true)
        .append(true)
        .open(&log_path)
    {
        let _ = file.write_all(line.as_bytes());
    }
    eprintln!("{}", message);
}

fn connect_addr(addrs: &[SocketAddr], timeout: Duration) -> Result<TcpStream, String> {
    let mut last_error = None;
    for addr in addrs {
        match TcpStream::connect_timeout(addr, timeout) {
            Ok(stream) => return Ok(stream),
            Err(error) => last_error = Some(error),
        }
    }
    Err(last_error
        .map(|error| error.to_string())
        .unwrap_or_else(|| "没有可用监听地址".to_string()))
}

pub fn request(
    layout: &Layout,
    method: &str,
    path: &str,
    body: Option<&str>,
) -> Result<(u16, String), String> {
    let addrs = layout.socket_addrs()?;
    let mut stream = connect_addr(&addrs, Duration::from_millis(600))?;
    let timeout = Duration::from_millis(1200);
    let _ = stream.set_read_timeout(Some(timeout));
    let _ = stream.set_write_timeout(Some(timeout));
    let body = body.unwrap_or("");
    let mut request = format!(
        "{method} {path} HTTP/1.1\r\nHost: {}\r\nConnection: close\r\n",
        layout.listen
    );
    if let Some(token) = layout.api_token.as_deref() {
        request.push_str(&format!("Authorization: Bearer {token}\r\n"));
    }
    if !body.is_empty() || method.eq_ignore_ascii_case("POST") || method.eq_ignore_ascii_case("PUT") {
        request.push_str("Content-Type: application/json\r\n");
    }
    request.push_str(&format!("Content-Length: {}\r\n\r\n{}", body.len(), body));
    stream
        .write_all(request.as_bytes())
        .map_err(|error| format!("发送 HTTP 请求失败: {error}"))?;
    let mut response = Vec::new();
    stream
        .read_to_end(&mut response)
        .map_err(|error| format!("读取 HTTP 响应失败: {error}"))?;
    let text = String::from_utf8_lossy(&response);
    let status_line = text.lines().next().unwrap_or("");
    let status = status_line
        .split_whitespace()
        .nth(1)
        .and_then(|value| value.parse::<u16>().ok())
        .ok_or_else(|| format!("无效 HTTP 状态行: {status_line}"))?;
    let body = text
        .split_once("\r\n\r\n")
        .map(|(_, body)| body.to_string())
        .unwrap_or_default();
    Ok((status, body))
}

pub fn health_ok(layout: &Layout) -> bool {
    matches!(request(layout, "GET", "/healthz", None), Ok((200, _)))
}

pub fn wait_health(layout: &Layout, online: bool, timeout: Duration) -> bool {
    let deadline = Instant::now() + timeout;
    loop {
        if health_ok(layout) == online {
            return true;
        }
        if Instant::now() >= deadline {
            return false;
        }
        std::thread::sleep(Duration::from_millis(150));
    }
}

pub fn request_shutdown(layout: &Layout) -> bool {
    matches!(request(layout, "POST", "/api/shutdown", None), Ok((200, _)))
}

fn spawn_logged(
    layout: &Layout,
    binary: &Path,
    args: &[String],
    log_name: &str,
) -> Result<Child, String> {
    layout.ensure_dirs()?;
    let log_path = layout.logs_dir.join(log_name);
    let _ = rotate_log_if_needed(&log_path);
    let log = OpenOptions::new()
        .create(true)
        .append(true)
        .open(&log_path)
        .map_err(|error| format!("无法打开日志 {}: {error}", log_path.display()))?;
    let log_err = log
        .try_clone()
        .map_err(|error| format!("无法复制日志句柄: {error}"))?;
    let mut command = Command::new(binary);
    command
        .args(args)
        .current_dir(&layout.root)
        .env("BOT_LAUNCHER_ROOT", &layout.root)
        .env("BOT_LAUNCHER_URL", layout.base_url())
        .stdin(Stdio::null())
        .stdout(Stdio::from(log))
        .stderr(Stdio::from(log_err));
    platform::configure_hidden(&mut command);
    command
        .spawn()
        .map_err(|error| format!("启动 {} 失败: {error}", binary.display()))
}

pub fn start_platformd_once(layout: &Layout) -> Result<Child, String> {
    let binary = layout.platformd_bin()?;
    let args = vec![layout.config_path.to_string_lossy().to_string()];
    let child = spawn_logged(layout, &binary, &args, "platformd.log")?;
    let pid = child.id();
    platform::write_pid(&layout.pid_file("platformd"), pid)?;
    let deadline = Instant::now() + Duration::from_secs(30);
    loop {
        if health_ok(layout) {
            return Ok(child);
        }
        if Instant::now() >= deadline {
            return Err(format!(
                "platformd 未在 30 秒内就绪，日志: {}",
                layout.logs_dir.join("platformd.log").display()
            ));
        }
        std::thread::sleep(Duration::from_millis(200));
    }
}

pub fn start_ui_once(layout: &Layout) -> Result<Child, String> {
    let binary = layout.launcher_bin()?;
    let args = vec!["--resident".to_string()];
    let child = spawn_logged(layout, &binary, &args, "ui.log")?;
    platform::write_pid(&layout.pid_file("ui"), child.id())?;
    Ok(child)
}

pub fn ui_running_from_pidfile(layout: &Layout) -> bool {
    let path = layout.pid_file("ui");
    match platform::read_pid(&path) {
        Some(pid) if platform::process_alive(pid) => true,
        Some(_) => {
            platform::remove_pid(&path);
            false
        }
        None => false,
    }
}

fn supervisor_running(layout: &Layout) -> bool {
    platform::read_pid(&layout.pid_file("supervisor"))
        .is_some_and(platform::process_alive)
}

pub fn ensure_services(layout: &Layout) -> Result<(), String> {
    layout.ensure_dirs()?;
    let supervisor_alive = supervisor_running(layout);
    if !health_ok(layout) {
        if supervisor_alive {
            if !wait_health(layout, true, Duration::from_secs(20)) {
                return Err("等待运行中的 platformd 就绪超时".to_string());
            }
        } else {
            let child = start_platformd_once(layout)?;
            std::mem::forget(child);
        }
    }
    if !ui_running_from_pidfile(layout) {
        if supervisor_alive {
            for _ in 0..20 {
                if ui_running_from_pidfile(layout) {
                    break;
                }
                std::thread::sleep(Duration::from_millis(150));
            }
        }
        if !ui_running_from_pidfile(layout) {
            let child = start_ui_once(layout)?;
            std::mem::forget(child);
        }
    }
    Ok(())
}

fn send_launcher_ctl(
    layout: &Layout,
    action: &str,
    session: Option<&str>,
) -> Result<i32, String> {
    let binary = layout.launcher_bin()?;
    let mut command = Command::new(binary);
    command
        .arg("--ctl")
        .arg(action)
        .current_dir(&layout.root)
        .env("BOT_LAUNCHER_ROOT", &layout.root)
        .env("BOT_LAUNCHER_URL", layout.base_url())
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    if let Some(session) = session.filter(|value| !value.trim().is_empty()) {
        command.arg("--session").arg(session);
    }
    platform::configure_hidden(&mut command);
    let status = command
        .status()
        .map_err(|error| format!("执行 launcher 控制失败: {error}"))?;
    Ok(status.code().unwrap_or(1))
}

pub fn run_launcher_action(
    layout: &Layout,
    action: &str,
    session: Option<&str>,
) -> Result<i32, String> {
    let idempotent_stop = matches!(action, "hide" | "quit" | "exit");
    if idempotent_stop && !ui_running_from_pidfile(layout) {
        return Ok(0);
    }
    if !idempotent_stop {
        ensure_services(layout)?;
    }
    let deadline = Instant::now()
        + Duration::from_secs(if idempotent_stop { 2 } else { 10 });
    let mut last_code = 1;
    let mut last_error = None;
    loop {
        match send_launcher_ctl(layout, action, session) {
            Ok(0) => return Ok(0),
            Ok(code) => last_code = code,
            Err(error) => last_error = Some(error),
        }
        if Instant::now() >= deadline {
            return match last_error {
                Some(error) if last_code == 1 => Err(error),
                _ => Ok(last_code),
            };
        }
        std::thread::sleep(Duration::from_millis(120));
    }
}

pub fn launch_cli(layout: &Layout) -> Result<(), String> {
    layout.ensure_dirs()?;
    let supervisor_alive = platform::read_pid(&layout.pid_file("supervisor"))
        .is_some_and(platform::process_alive);
    if !supervisor_alive {
        let exe = std::env::current_exe()
            .map_err(|error| format!("无法定位当前可执行文件: {error}"))?;
        let args = vec![
            "--config".to_string(),
            layout.config_path.to_string_lossy().to_string(),
            "start".to_string(),
        ];
        let child = spawn_logged(layout, &exe, &args, "supervisor-boot.log")?;
        drop(child);
    }
    let deadline = Instant::now() + Duration::from_secs(20);
    while Instant::now() < deadline {
        if health_ok(layout) && ui_running_from_pidfile(layout) {
            break;
        }
        std::thread::sleep(Duration::from_millis(150));
    }
    match run_launcher_action(layout, "show-full", None)? {
        0 => Ok(()),
        code => Err(format!("打开主窗口失败 (launcher exit {code})")),
    }
}

pub fn quit_launcher(layout: &Layout) {
    let Ok(binary) = layout.launcher_bin() else {
        return;
    };
    let mut command = Command::new(binary);
    command
        .arg("--ctl")
        .arg("quit")
        .current_dir(&layout.root)
        .env("BOT_LAUNCHER_ROOT", &layout.root)
        .env("BOT_LAUNCHER_URL", layout.base_url())
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    platform::configure_hidden(&mut command);
    let _ = command.status();
}

fn stop_ui(layout: &Layout, ui_child: &mut Option<Child>) {
    if let Some(child) = ui_child.as_mut() {
        let _ = child.kill();
        let _ = child.wait();
    }
    *ui_child = None;
    let path = layout.pid_file("ui");
    if let Some(pid) = platform::read_pid(&path) {
        if platform::process_alive(pid) {
            platform::terminate_process(pid);
        }
    }
    platform::remove_pid(&path);
}

pub fn stop_services(layout: &Layout, mut platformd_child: Option<Child>, mut ui_child: Option<Child>) {
    quit_launcher(layout);
    stop_ui(layout, &mut ui_child);
    if health_ok(layout) {
        let _ = request_shutdown(layout);
    }
    let _ = wait_health(layout, false, Duration::from_secs(5));
    let platformd_pid_path = layout.pid_file("platformd");
    let platformd_pid = platform::read_pid(&platformd_pid_path);
    if let Some(child) = platformd_child.as_mut() {
        match child.try_wait() {
            Ok(Some(_)) => {}
            _ => {
                let _ = child.kill();
                let _ = child.wait();
            }
        }
    }
    if health_ok(layout) {
        if let Some(pid) = platformd_pid {
            if platform::process_alive(pid) {
                platform::terminate_process(pid);
            }
        }
    }
    if let Some(pid) = platformd_pid {
        if platform::process_alive(pid) {
            platform::terminate_process(pid);
        }
    }
    platform::remove_pid(&platformd_pid_path);
    platform::remove_pid(&layout.pid_file("ui"));
}

pub fn stop_cli(layout: &Layout) -> Result<(), String> {
    let supervisor_pid_path = layout.pid_file("supervisor");
    if let Some(pid) = platform::read_pid(&supervisor_pid_path) {
        if platform::process_alive(pid) {
            let _ = platform::request_supervisor_stop(pid);
            let deadline = Instant::now() + Duration::from_secs(6);
            while platform::process_alive(pid) && Instant::now() < deadline {
                std::thread::sleep(Duration::from_millis(100));
            }
        }
    }
    stop_services(layout, None, None);
    platform::remove_pid(&supervisor_pid_path);
    Ok(())
}

pub fn status_cli(layout: &Layout) -> i32 {
    let healthy = health_ok(layout);
    let supervisor_pid = platform::read_pid(&layout.pid_file("supervisor"))
        .filter(|pid| platform::process_alive(*pid));
    let ui_pid = platform::read_pid(&layout.pid_file("ui"))
        .filter(|pid| platform::process_alive(*pid));
    println!("platformd: {}", if healthy { "online" } else { "offline" });
    println!("url: {}", layout.base_url());
    println!(
        "supervisor: {}",
        supervisor_pid
            .map(|pid| format!("running pid={pid}"))
            .unwrap_or_else(|| "stopped".to_string())
    );
    println!(
        "ui: {}",
        ui_pid
            .map(|pid| format!("running pid={pid} (launcher + pet)"))
            .unwrap_or_else(|| "stopped".to_string())
    );
    println!("data: {}", layout.data_dir.display());
    println!("logs: {}", layout.logs_dir.display());
    if healthy { 0 } else { 1 }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rotates_large_logs_and_keeps_backups() {
        let dir = std::env::temp_dir().join(format!(
            "bot-launcher-log-test-{}-{}",
            std::process::id(),
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map(|duration| duration.as_nanos())
                .unwrap_or(0)
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("platformd.log");
        std::fs::write(&path, vec![b'a'; 32]).unwrap();
        std::fs::write(backup_path(&path, 1), b"older").unwrap();
        assert!(rotate_log_with_limit(&path, 16, 2).unwrap());
        assert!(!path.exists());
        assert_eq!(std::fs::read(backup_path(&path, 1)).unwrap(), vec![b'a'; 32]);
        assert_eq!(std::fs::read(backup_path(&path, 2)).unwrap(), b"older");
        assert!(!rotate_log_with_limit(&path, 16, 2).unwrap());
        let _ = std::fs::remove_dir_all(&dir);
    }
}
