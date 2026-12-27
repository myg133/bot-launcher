#![cfg_attr(all(target_os = "windows", not(test)), windows_subsystem = "windows")]

mod config;
mod doctor;
mod platform;
mod service;
#[cfg(windows)]
mod windows;

use config::Layout;
use std::path::PathBuf;
use std::process::Child;
use std::time::{Duration, Instant};

const HELP: &str = "Bot Launcher supervisor\n\nUsage:\n  bot-launcher [start] [--config PATH]     start resident supervisor, platformd and integrated UI/pet\n  bot-launcher launch [--config PATH]      start supervisor or focus the full Bot Launcher window\n  bot-launcher doctor [--json]             diagnose installation, services, logs and config\n  bot-launcher toggle-quick [--session ID] toggle quick chat bubble\n  bot-launcher show-quick | show-full | new-quick | show-settings | hide\n  bot-launcher show-pet | hide-pet | toggle-pet\n  bot-launcher stop | quit | exit          stop supervisor, platformd and integrated UI/pet\n  bot-launcher status                      show service status\n  bot-launcher install | uninstall         install or remove login autostart and app launcher\n  bot-launcher --version";

fn run_supervisor(layout: &Layout) -> Result<(), String> {
    platform::reset_stop_flag();
    layout.ensure_dirs()?;
    let _lock = match platform::acquire_instance_lock(&layout.data_dir) {
        Ok(lock) => lock,
        Err(platform::LockError::AlreadyRunning) => {
            service::log_line(layout, "supervisor 已在运行");
            return Ok(());
        }
        Err(platform::LockError::Other(error)) => return Err(error),
    };
    platform::install_stop_handler();
    let supervisor_pid_path = layout.pid_file("supervisor");
    platform::write_pid(&supervisor_pid_path, std::process::id())?;
    service::log_line(layout, "supervisor 已启动");
    if let Ok(exe) = std::env::current_exe() {
        if let Some(accelerator) =
            platform::ensure_xfce_integration(&exe, &layout.config_path, &layout.hotkey)
        {
            service::log_line(layout, &format!("XFCE 快捷键: {accelerator}"));
        }
    }
    if platform::ensure_xfce_compositing() {
        service::log_line(layout, "已启用 XFCE 合成器（桌宠透明背景）");
    }
    #[cfg(windows)]
    windows::spawn_tray(layout.clone());
    let mut platformd_child: Option<Child> = None;
    let mut ui_child: Option<Child> = None;
    let mut platform_retry_at = Instant::now();
    let mut ui_retry_at = Instant::now();
    let mut last_health = false;
    while !platform::stop_requested() {
        if let Some(child) = platformd_child.as_mut() {
            match child.try_wait() {
                Ok(Some(status)) => {
                    service::log_line(layout, &format!("platformd 已退出: {status}"));
                    platformd_child = None;
                    platform_retry_at = Instant::now() + Duration::from_secs(2);
                }
                Ok(None) => {}
                Err(error) => {
                    service::log_line(layout, &format!("检查 platformd 状态失败: {error}"));
                }
            }
        }
        let healthy = service::health_ok(layout);
        if healthy && !last_health {
            service::log_line(layout, "platformd 在线");
        } else if !healthy && last_health {
            service::log_line(layout, "platformd 离线");
        }
        last_health = healthy;
        if !healthy && platformd_child.is_none() && Instant::now() >= platform_retry_at {
            match service::start_platformd_once(layout) {
                Ok(child) => {
                    service::log_line(layout, &format!("platformd 已启动 pid={}", child.id()));
                    platformd_child = Some(child);
                    platform_retry_at = Instant::now();
                }
                Err(error) => {
                    service::log_line(layout, &format!("启动 platformd 失败: {error}"));
                    platform_retry_at = Instant::now() + Duration::from_secs(2);
                }
            }
        }
        if let Some(child) = ui_child.as_mut() {
            match child.try_wait() {
                Ok(Some(status)) => {
                    service::log_line(layout, &format!("UI 已退出: {status}"));
                    ui_child = None;
                    platform::remove_pid(&layout.pid_file("ui"));
                    if status.success() {
                        service::log_line(layout, "UI 请求完整退出");
                        break;
                    }
                    ui_retry_at = Instant::now() + Duration::from_secs(1);
                }
                Ok(None) => {}
                Err(error) => {
                    service::log_line(layout, &format!("检查 UI 状态失败: {error}"));
                }
            }
        }
        if ui_child.is_none()
            && healthy
            && !service::ui_running_from_pidfile(layout)
            && Instant::now() >= ui_retry_at
        {
            match service::start_ui_once(layout) {
                Ok(child) => {
                    service::log_line(
                        layout,
                        &format!("UI（launcher + pet）已启动 pid={}", child.id()),
                    );
                    ui_child = Some(child);
                    ui_retry_at = Instant::now();
                }
                Err(error) => {
                    service::log_line(layout, &format!("启动 UI 失败: {error}"));
                    ui_retry_at = Instant::now() + Duration::from_secs(1);
                }
            }
        }
        std::thread::sleep(Duration::from_millis(350));
    }
    service::log_line(layout, "正在停止服务");
    service::stop_services(layout, platformd_child, ui_child);
    platform::remove_pid(&supervisor_pid_path);
    service::log_line(layout, "supervisor 已停止");
    Ok(())
}

fn parse_args(raw: &[String]) -> Result<(Option<PathBuf>, Vec<String>), String> {
    let mut config = None;
    let mut rest = Vec::new();
    let mut index = 0;
    while index < raw.len() {
        match raw[index].as_str() {
            "--config" => {
                let value = raw
                    .get(index + 1)
                    .ok_or_else(|| "--config 需要配置文件路径".to_string())?;
                config = Some(PathBuf::from(value));
                index += 2;
            }
            "--root" => {
                let value = raw
                    .get(index + 1)
                    .ok_or_else(|| "--root 需要目录路径".to_string())?;
                std::env::set_var("BOT_LAUNCHER_ROOT", value);
                index += 2;
            }
            value => {
                rest.push(value.to_string());
                index += 1;
            }
        }
    }
    Ok((config, rest))
}

fn main() {
    platform::attach_parent_console();
    platform::ensure_user_path();
    let raw: Vec<String> = std::env::args().skip(1).collect();
    if raw.iter().any(|arg| matches!(arg.as_str(), "--help" | "-h")) {
        println!("{HELP}");
        return;
    }
    if raw.iter().any(|arg| matches!(arg.as_str(), "--version" | "-V")) {
        println!("bot-launcher {}", env!("CARGO_PKG_VERSION"));
        return;
    }
    let (config_arg, rest) = match parse_args(&raw) {
        Ok(parsed) => parsed,
        Err(error) => {
            eprintln!("bot-launcher: {error}");
            std::process::exit(2);
        }
    };
    let layout = match Layout::discover(config_arg.as_deref()) {
        Ok(layout) => layout,
        Err(error) => {
            eprintln!("bot-launcher: {error}");
            std::process::exit(2);
        }
    };
    let command = rest.first().map(String::as_str).unwrap_or("start");
    let session = rest
        .iter()
        .position(|value| value == "--session")
        .and_then(|index| rest.get(index + 1))
        .map(String::as_str);
    let result = match command {
        "start" | "run" | "supervise" => run_supervisor(&layout),
        "launch" => service::launch_cli(&layout),
        "stop" | "quit" | "exit" => service::stop_cli(&layout),
        "status" => {
            let code = service::status_cli(&layout);
            std::process::exit(code);
        }
        "doctor" => {
            let code = doctor::run_doctor(&layout, rest.iter().any(|arg| arg == "--json"));
            std::process::exit(code);
        }
        "toggle-quick" | "toggle" | "show-quick" | "show-full" | "new-quick"
        | "show-settings" | "show-pet" | "hide-pet" | "toggle-pet" | "hide" => {
            let action = match command {
                "toggle" => "toggle-quick",
                other => other,
            };
            match service::run_launcher_action(&layout, action, session) {
                Ok(code) => std::process::exit(code),
                Err(error) => Err(error),
            }
        }
        "install" => std::env::current_exe()
            .map_err(|error| format!("无法定位当前可执行文件: {error}"))
            .and_then(|exe| {
                let path = platform::install_autostart(&exe)?;
                println!("autostart: {path}");
                if let Some(path) =
                    platform::install_desktop_launcher(&exe, &layout.config_path)?
                {
                    println!("desktop launcher: {path}");
                }
                if let Some(accelerator) =
                    platform::ensure_xfce_integration(&exe, &layout.config_path, &layout.hotkey)
                {
                    println!("xfce shortcut: {accelerator}");
                }
                if platform::ensure_xfce_compositing() {
                    println!("xfce compositing: enabled");
                }
                Ok(())
            }),
        "uninstall" => (|| -> Result<(), String> {
            if let Ok(exe) = std::env::current_exe() {
                if platform::remove_xfce_integration(
                    &exe,
                    &layout.config_path,
                    &layout.hotkey,
                ) {
                    println!("removed xfce shortcut");
                }
            }
            if let Some(path) = platform::uninstall_desktop_launcher()? {
                println!("removed desktop launcher: {path}");
            }
            platform::uninstall_autostart().map(|path| {
                if let Some(path) = path {
                    println!("removed autostart: {path}");
                } else {
                    println!("autostart not installed");
                }
            })
        })(),
        other => Err(format!("未知命令 {other}\n{HELP}")),
    };
    if let Err(error) = result {
        service::log_line(&layout, &format!("错误: {error}"));
        std::process::exit(1);
    }
}
