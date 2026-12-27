use crate::config::Layout;
use crate::service;
use serde_json::{json, Value};
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

struct Check {
    name: &'static str,
    status: &'static str,
    detail: String,
}

fn check(name: &'static str, ok: bool, detail: impl Into<String>) -> Check {
    Check {
        name,
        status: if ok { "ok" } else { "fail" },
        detail: detail.into(),
    }
}

fn warn(name: &'static str, detail: impl Into<String>) -> Check {
    Check {
        name,
        status: "warn",
        detail: detail.into(),
    }
}

fn package_version(layout: &Layout) -> String {
    fs::read_to_string(layout.root.join("VERSION"))
        .ok()
        .map(|value| value.trim().to_string())
        .filter(|value| !value.is_empty())
        .unwrap_or_else(|| env!("CARGO_PKG_VERSION").to_string())
}

fn resolve_relative(base: &Path, raw: &str) -> PathBuf {
    let path = PathBuf::from(raw);
    if path.is_absolute() {
        path
    } else {
        base.join(path)
    }
}

fn writable_probe(dir: &Path) -> bool {
    let name = format!(
        ".bot-launcher-write-probe-{}-{}",
        std::process::id(),
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|duration| duration.as_nanos())
            .unwrap_or(0)
    );
    let path = dir.join(name);
    match fs::OpenOptions::new().create_new(true).write(true).open(&path) {
        Ok(mut file) => {
            let _ = file.write_all(b"ok");
            let _ = fs::remove_file(&path);
            true
        }
        Err(_) => false,
    }
}

pub fn run_doctor(layout: &Layout, json_output: bool) -> i32 {
    let version = package_version(layout);
    let mut checks = Vec::new();
    let config_text = fs::read_to_string(&layout.config_path).ok();
    let config: Value = config_text
        .as_deref()
        .and_then(|text| serde_json::from_str(text).ok())
        .unwrap_or(Value::Null);
    checks.push(check(
        "config",
        config.is_object(),
        format!("{}", layout.config_path.display()),
    ));
    checks.push(check(
        "platformd",
        layout.platformd_bin().is_ok(),
        layout
            .platformd_bin()
            .map(|path| path.display().to_string())
            .unwrap_or_else(|error| error),
    ));
    checks.push(check(
        "launcher",
        layout.launcher_bin().is_ok(),
        layout
            .launcher_bin()
            .map(|path| path.display().to_string())
            .unwrap_or_else(|error| error),
    ));
    let config_dir = layout
        .config_path
        .parent()
        .unwrap_or_else(|| Path::new("."));
    let sidecar_spawn = config
        .pointer("/sidecar/spawn")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    if sidecar_spawn {
        let bin = config
            .pointer("/sidecar/binary")
            .and_then(Value::as_str)
            .map(|raw| resolve_relative(config_dir, raw));
        let bin_ok = bin.as_ref().is_some_and(|path| path.is_file());
        checks.push(check(
            "sidecar",
            bin_ok,
            bin.map(|path| path.display().to_string())
                .unwrap_or_else(|| "sidecar.spawn=true 但未配置 sidecar.binary".to_string()),
        ));
        let sidecar_cfg = config
            .pointer("/sidecar/configPath")
            .and_then(Value::as_str)
            .map(|raw| resolve_relative(config_dir, raw));
        let cfg_ok = sidecar_cfg.as_ref().is_some_and(|path| path.is_file());
        checks.push(check(
            "sidecar-config",
            cfg_ok,
            sidecar_cfg
                .map(|path| path.display().to_string())
                .unwrap_or_else(|| "未配置 sidecar.configPath".to_string()),
        ));
    } else {
        let url = config
            .pointer("/sidecar/url")
            .and_then(Value::as_str)
            .unwrap_or("http://127.0.0.1:9100");
        checks.push(check("sidecar", true, format!("外部 sidecar: {url}")));
    }
    if let Some(worker) = config.pointer("/vision/workerBinary").and_then(Value::as_str) {
        let path = resolve_relative(config_dir, worker);
        checks.push(if path.is_file() {
            check("vision-worker", true, format!("{}", path.display()))
        } else {
            warn("vision-worker", format!("{} 不存在", path.display()))
        });
    }
    let dirs_ok = layout.ensure_dirs().is_ok()
        && writable_probe(&layout.data_dir)
        && writable_probe(&layout.logs_dir);
    checks.push(check(
        "directories",
        dirs_ok,
        format!(
            "data={} logs={}",
            layout.data_dir.display(),
            layout.logs_dir.display()
        ),
    ));
    let health = service::request(layout, "GET", "/healthz", None);
    let (healthy, health_detail) = match &health {
        Ok((200, body)) => {
            let platform = serde_json::from_str::<Value>(body)
                .ok()
                .and_then(|value| value.get("platform").and_then(Value::as_str).map(str::to_string));
            (
                true,
                format!(
                    "online {}",
                    platform.map(|value| format!("platform={value}")).unwrap_or_default()
                )
                .trim()
                .to_string(),
            )
        }
        Ok((status, _)) => (false, format!("HTTP {status}")),
        Err(error) => (false, error.clone()),
    };
    checks.push(if healthy {
        check("platformd-health", true, health_detail)
    } else {
        warn("platformd-health", format!("offline ({health_detail})"))
    });
    let supervisor_pid = crate::platform::read_pid(&layout.pid_file("supervisor"))
        .filter(|pid| crate::platform::process_alive(*pid));
    let ui_pid = crate::platform::read_pid(&layout.pid_file("ui"))
        .filter(|pid| crate::platform::process_alive(*pid));
    checks.push(match supervisor_pid {
        Some(pid) => check("supervisor-process", true, format!("pid={pid}")),
        None => warn("supervisor-process", "not running"),
    });
    checks.push(match ui_pid {
        Some(pid) => check("ui-process", true, format!("pid={pid} (launcher + pet)")),
        None if !healthy => check("ui-process", true, "not required while offline"),
        None => warn("ui-process", "not running"),
    });
    let retention = config.get("retention").cloned().unwrap_or_else(|| json!({}));
    checks.push(Check {
        name: "retention",
        status: "ok",
        detail: format!(
            "interval={}s callbacks={}d audit={}d runEvents={}d tasks={}d",
            retention
                .get("cleanupIntervalSeconds")
                .and_then(Value::as_u64)
                .unwrap_or(21_600),
            retention.get("callbacksDays").and_then(Value::as_u64).unwrap_or(7),
            retention.get("auditDays").and_then(Value::as_u64).unwrap_or(90),
            retention.get("runEventsDays").and_then(Value::as_u64).unwrap_or(30),
            retention
                .get("backgroundTasksDays")
                .and_then(Value::as_u64)
                .unwrap_or(30),
        ),
    });
    let log_files: Vec<String> = fs::read_dir(&layout.logs_dir)
        .map(|entries| {
            entries
                .filter_map(Result::ok)
                .map(|entry| entry.path())
                .filter(|path| path.is_file())
                .map(|path| {
                    let size = fs::metadata(&path).map(|meta| meta.len()).unwrap_or(0);
                    format!(
                        "{}={}B",
                        path.file_name()
                            .map(|name| name.to_string_lossy().to_string())
                            .unwrap_or_default(),
                        size
                    )
                })
                .collect()
        })
        .unwrap_or_default();
    checks.push(Check {
        name: "logs",
        status: "ok",
        detail: if log_files.is_empty() {
            "empty".to_string()
        } else {
            log_files.join(", ")
        },
    });
    #[cfg(not(windows))]
    if let Some(path) = crate::platform::desktop_launcher_path() {
        checks.push(if path.is_file() {
            check("desktop-launcher", true, path.display().to_string())
        } else {
            warn(
                "desktop-launcher",
                format!("not installed ({}, run bot-launcher install)", path.display()),
            )
        });
    }
    checks.push(Check {
        name: "api-token",
        status: "ok",
        detail: if layout.api_token.is_some() {
            "enabled".to_string()
        } else {
            "disabled".to_string()
        },
    });
    let failed = checks.iter().any(|item| item.status == "fail");
    if json_output {
        let report = json!({
            "version": version,
            "platform": std::env::consts::OS,
            "arch": std::env::consts::ARCH,
            "root": layout.root,
            "config": layout.config_path,
            "dataDir": layout.data_dir,
            "logsDir": layout.logs_dir,
            "ok": !failed,
            "checks": checks.iter().map(|item| {
                json!({"name": item.name, "status": item.status, "detail": item.detail})
            }).collect::<Vec<_>>(),
        });
        println!(
            "{}",
            serde_json::to_string_pretty(&report).unwrap_or_else(|_| "{}".to_string())
        );
    } else {
        println!("bot-launcher {version} ({}-{})", std::env::consts::OS, std::env::consts::ARCH);
        println!("root: {}", layout.root.display());
        println!("config: {}", layout.config_path.display());
        println!("data: {}", layout.data_dir.display());
        println!("logs: {}", layout.logs_dir.display());
        println!("url: {}", layout.base_url());
        println!("hotkey: {}", layout.hotkey);
        for item in &checks {
            println!("[{}] {}: {}", item.status, item.name, item.detail);
        }
        println!(
            "result: {}",
            if failed {
                "FAILED"
            } else {
                "OK (warnings do not fail doctor)"
            }
        );
    }
    if failed { 1 } else { 0 }
}

