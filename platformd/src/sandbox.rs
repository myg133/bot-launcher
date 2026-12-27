//! Cross-OS command sandboxing and shell launch.
//!
//! Backends:
//! - Linux: bubblewrap (`bwrap`) with read-only root, writable workdir, isolated
//!   `/tmp`, PID namespace and optional network namespace.
//! - macOS: `sandbox-exec` (Seatbelt profile) or `BOT_LAUNCHER_MACOS_SANDBOX_CMD`.
//! - Windows: `BOT_LAUNCHER_WINDOWS_SANDBOX_CMD` adapter (or direct when `auto`/unconfigured).
//! - Any platform: `sandbox.mode = "adapter"` with `BOT_LAUNCHER_SANDBOX_ADAPTER_CMD`
//!   (or OS-specific adapter env var) using the contract:
//!   `<adapter...> --workdir <dir> --network <true|false> -- <shell> <args...>`.
//!
//! `mode = "off"` runs directly, `"bwrap"` requires bubblewrap, `"seatbelt"`
//! requires macOS sandbox-exec, `"adapter"` requires an adapter command.
//! `"auto"` selects the native backend available for the current OS and falls
//! back to direct execution when no isolation tool is available.

use crate::config::SandboxConfig;
use crate::platform::{self, LaunchSpec, PlatformKind};
use std::path::{Path, PathBuf};
use tokio::process::Command;

pub struct PreparedShell {
    pub command: Command,
    pub sandboxed: bool,
}

#[derive(Clone, Debug)]
struct HostCapabilities {
    platform: PlatformKind,
    bwrap_available: bool,
    sandbox_exec_available: bool,
    winpty_available: bool,
    windows_adapter: Option<String>,
    macos_adapter: Option<String>,
    generic_adapter: Option<String>,
    pty_wrapper: Option<String>,
    shell_override: Option<String>,
}

impl HostCapabilities {
    #[cfg(test)]
    fn empty(platform: PlatformKind) -> Self {
        Self {
            platform,
            bwrap_available: false,
            sandbox_exec_available: false,
            winpty_available: false,
            windows_adapter: None,
            macos_adapter: None,
            generic_adapter: None,
            pty_wrapper: None,
            shell_override: None,
        }
    }

    fn from_env() -> Self {
        let platform = platform::current();
        let clean_env = |key: &str| {
            std::env::var(key)
                .ok()
                .map(|value| value.trim().to_string())
                .filter(|value| !value.is_empty())
        };
        Self {
            platform,
            bwrap_available: platform == PlatformKind::Linux && platform::command_exists("bwrap"),
            sandbox_exec_available: platform == PlatformKind::MacOs
                && platform::command_exists("sandbox-exec"),
            winpty_available: platform::command_exists("winpty"),
            windows_adapter: clean_env("BOT_LAUNCHER_WINDOWS_SANDBOX_CMD"),
            macos_adapter: clean_env("BOT_LAUNCHER_MACOS_SANDBOX_CMD"),
            generic_adapter: clean_env("BOT_LAUNCHER_SANDBOX_ADAPTER_CMD"),
            pty_wrapper: clean_env("BOT_LAUNCHER_PTY_WRAPPER"),
            shell_override: if platform == PlatformKind::Windows {
                clean_env("BOT_LAUNCHER_WINDOWS_SHELL").or_else(|| clean_env("BOT_LAUNCHER_SHELL"))
            } else {
                clean_env("BOT_LAUNCHER_SHELL")
            },
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum SelectedBackend {
    Direct,
    Bwrap,
    Seatbelt,
    Adapter(String),
}

fn adapter_command_for(platform: PlatformKind, host: &HostCapabilities) -> Option<String> {
    match platform {
        PlatformKind::Windows => host
            .windows_adapter
            .clone()
            .or_else(|| host.generic_adapter.clone()),
        PlatformKind::MacOs => host
            .macos_adapter
            .clone()
            .or_else(|| host.generic_adapter.clone()),
        PlatformKind::Linux | PlatformKind::Other => host.generic_adapter.clone(),
    }
}

fn select_backend(
    platform: PlatformKind,
    mode: &str,
    host: &HostCapabilities,
) -> Result<SelectedBackend, String> {
    let mode = mode.trim().to_ascii_lowercase();
    match mode.as_str() {
        "off" => Ok(SelectedBackend::Direct),
        "auto" => match platform {
            PlatformKind::Linux => {
                if host.bwrap_available {
                    Ok(SelectedBackend::Bwrap)
                } else if let Some(command) = host.generic_adapter.clone() {
                    Ok(SelectedBackend::Adapter(command))
                } else {
                    Ok(SelectedBackend::Direct)
                }
            }
            PlatformKind::MacOs => {
                if let Some(command) = adapter_command_for(platform, host) {
                    Ok(SelectedBackend::Adapter(command))
                } else if host.sandbox_exec_available {
                    Ok(SelectedBackend::Seatbelt)
                } else {
                    Ok(SelectedBackend::Direct)
                }
            }
            PlatformKind::Windows => {
                if let Some(command) = adapter_command_for(platform, host) {
                    Ok(SelectedBackend::Adapter(command))
                } else {
                    Ok(SelectedBackend::Direct)
                }
            }
            PlatformKind::Other => {
                if let Some(command) = adapter_command_for(platform, host) {
                    Ok(SelectedBackend::Adapter(command))
                } else {
                    Ok(SelectedBackend::Direct)
                }
            }
        },
        "bwrap" => {
            if platform != PlatformKind::Linux {
                return Err("sandbox.mode=bwrap 仅支持 Linux".into());
            }
            if !host.bwrap_available {
                return Err("sandbox.mode=bwrap 但系统未安装可用的 bwrap".into());
            }
            Ok(SelectedBackend::Bwrap)
        }
        "seatbelt" => {
            if platform != PlatformKind::MacOs {
                return Err("sandbox.mode=seatbelt 仅支持 macOS".into());
            }
            if !host.sandbox_exec_available {
                return Err("sandbox.mode=seatbelt 但系统未找到 sandbox-exec".into());
            }
            Ok(SelectedBackend::Seatbelt)
        }
        "adapter" => {
            let Some(command) = adapter_command_for(platform, host) else {
                return Err(
                    "sandbox.mode=adapter 但未配置适配器命令（BOT_LAUNCHER_SANDBOX_ADAPTER_CMD / BOT_LAUNCHER_WINDOWS_SANDBOX_CMD / BOT_LAUNCHER_MACOS_SANDBOX_CMD）"
                        .into(),
                );
            };
            Ok(SelectedBackend::Adapter(command))
        }
        other => Err(format!("未知 sandbox.mode: {other}")),
    }
}

fn backend_name(backend: &SelectedBackend) -> &'static str {
    match backend {
        SelectedBackend::Direct => "direct",
        SelectedBackend::Bwrap => "linux-bwrap",
        SelectedBackend::Seatbelt => "macos-seatbelt",
        SelectedBackend::Adapter(_) => "adapter",
    }
}

fn shell_launch_for_host(
    host: &HostCapabilities,
    command: &str,
    pty: bool,
) -> Result<LaunchSpec, String> {
    platform::shell_launch(
        host.platform,
        host.shell_override.as_deref(),
        host.pty_wrapper.as_deref(),
        command,
        pty,
        host.winpty_available,
    )
}

fn scheme_escape(value: &str) -> String {
    value
        .replace('\\', "\\\\")
        .replace('"', "\\\"")
        .replace('\n', "\\n")
        .replace('\r', "\\r")
}

fn seatbelt_profile(workdir: &Path, network: bool) -> String {
    let workdir = scheme_escape(&workdir.to_string_lossy());
    let mut profile = String::from("(version 1)\n(allow default)\n(deny file-write*)\n");
    profile.push_str(&format!(
        "(allow file-write* (subpath \"{workdir}\") (subpath \"/private/tmp\") \
         (subpath \"/private/var/tmp\") (subpath \"/private/var/folders\") \
         (literal \"/dev/null\"))\n"
    ));
    if !network {
        profile.push_str("(deny network*)\n");
    }
    profile
}

fn adapter_argv(
    adapter_command: &str,
    workdir: &Path,
    network: bool,
    inner: &LaunchSpec,
) -> Result<(String, Vec<String>), String> {
    let mut tokens = platform::split_command_line(adapter_command)?;
    if tokens.is_empty() {
        return Err("沙箱适配器命令为空".into());
    }
    let program = tokens.remove(0);
    let mut args = tokens;
    args.push("--workdir".to_string());
    args.push(workdir.to_string_lossy().to_string());
    args.push("--network".to_string());
    args.push(if network { "true" } else { "false" }.to_string());
    args.push("--".to_string());
    args.push(inner.program.clone());
    args.extend(inner.args.iter().cloned());
    Ok((program, args))
}

fn canonical_workdir(workdir: &Path) -> PathBuf {
    std::fs::canonicalize(workdir).unwrap_or_else(|_| workdir.to_path_buf())
}

fn prepare_shell_with_host(
    host: &HostCapabilities,
    config: &SandboxConfig,
    workdir: &Path,
    shell_command: &str,
    pty: bool,
) -> Result<PreparedShell, String> {
    let backend = select_backend(host.platform, &config.mode, host)?;
    let inner = shell_launch_for_host(host, shell_command, pty)?;
    let workdir = canonical_workdir(workdir);
    let workdir_str = workdir.to_string_lossy().to_string();

    match backend {
        SelectedBackend::Direct => {
            let mut command = Command::new(&inner.program);
            command.args(&inner.args).current_dir(&workdir);
            Ok(PreparedShell {
                command,
                sandboxed: false,
            })
        }
        SelectedBackend::Bwrap => {
            if workdir_str == "/" {
                let mut command = Command::new(&inner.program);
                command.args(&inner.args).current_dir(&workdir);
                return Ok(PreparedShell {
                    command,
                    sandboxed: false,
                });
            }
            let mut command = Command::new("bwrap");
            command
                .arg("--ro-bind")
                .arg("/")
                .arg("/")
                .arg("--dev")
                .arg("/dev")
                .arg("--proc")
                .arg("/proc");
            let workdir_under_tmp =
                workdir_str == "/tmp" || workdir_str.starts_with("/tmp/");
            if workdir_str == "/tmp" {
                command.arg("--bind").arg("/tmp").arg("/tmp");
            } else if !workdir_under_tmp {
                command.arg("--tmpfs").arg("/tmp");
            }
            command
                .arg("--bind")
                .arg(&workdir_str)
                .arg(&workdir_str)
                .arg("--chdir")
                .arg(&workdir_str)
                .arg("--unshare-pid")
                .arg("--die-with-parent");
            if workdir_under_tmp {
                command.env("TMPDIR", &workdir_str);
                command.env("TMP", &workdir_str);
                command.env("TEMP", &workdir_str);
            }
            if !config.network {
                command.arg("--unshare-net");
            }
            command
                .arg("--")
                .arg(&inner.program)
                .args(&inner.args);
            Ok(PreparedShell {
                command,
                sandboxed: true,
            })
        }
        SelectedBackend::Seatbelt => {
            let profile = seatbelt_profile(&workdir, config.network);
            let mut command = Command::new("sandbox-exec");
            command
                .arg("-p")
                .arg(profile)
                .arg(&inner.program)
                .args(&inner.args)
                .current_dir(&workdir);
            Ok(PreparedShell {
                command,
                sandboxed: true,
            })
        }
        SelectedBackend::Adapter(adapter_command) => {
            let (program, args) =
                adapter_argv(&adapter_command, &workdir, config.network, &inner)?;
            let mut command = Command::new(program);
            command.args(args).current_dir(&workdir);
            Ok(PreparedShell {
                command,
                sandboxed: true,
            })
        }
    }
}

pub fn prepare_shell_command(
    config: &SandboxConfig,
    workdir: &Path,
    shell_command: &str,
    pty: bool,
) -> Result<PreparedShell, String> {
    let host = HostCapabilities::from_env();
    prepare_shell_with_host(&host, config, workdir, shell_command, pty)
}

fn first_available(commands: &[&str]) -> Option<(String, Option<PathBuf>)> {
    for command in commands {
        if let Some(path) = platform::find_executable(command) {
            return Some(((*command).to_string(), Some(path)));
        }
    }
    None
}

pub fn platform_adapters() -> serde_json::Value {
    let host = HostCapabilities::from_env();
    let platform = host.platform;
    let adapter_configured = adapter_command_for(platform, &host).is_some();
    let active = std::env::var("BOT_LAUNCHER_SANDBOX_BACKEND")
        .ok()
        .map(|value| value.trim().to_string())
        .filter(|value| !value.is_empty())
        .unwrap_or_else(|| match select_backend(platform, "auto", &host) {
            Ok(backend) => backend_name(&backend).to_string(),
            Err(_) => "direct".to_string(),
        });
    let python = first_available(&["python3", "python", "py"]);
    let js = first_available(&["node", "bun", "deno"]);
    serde_json::json!({
        "platform": platform.as_str(),
        "active": active,
        "adapterCommandConfigured": adapter_configured,
        "shell": {
            "default": if platform == PlatformKind::Windows { "cmd.exe" } else { "sh" },
            "powershellOverride": platform == PlatformKind::Windows,
            "ptyWrapperConfigured": host.pty_wrapper.is_some() || host.winpty_available
        },
        "adapters": [
            {
                "id": "linux-bwrap",
                "platform": "linux",
                "available": host.bwrap_available,
                "isolation": ["filesystem-readonly-root", "workdir-rw", "tmpfs", "pid-namespace", "network-toggle"]
            },
            {
                "id": "windows-sandbox",
                "platform": "windows",
                "available": platform == PlatformKind::Windows || host.windows_adapter.is_some(),
                "adapterCommandConfigured": host.windows_adapter.is_some(),
                "adapterEnv": "BOT_LAUNCHER_WINDOWS_SANDBOX_CMD",
                "shell": "cmd.exe"
            },
            {
                "id": "macos-sandbox",
                "platform": "macos",
                "available": platform == PlatformKind::MacOs || host.macos_adapter.is_some(),
                "adapterCommandConfigured": host.macos_adapter.is_some(),
                "adapterEnv": "BOT_LAUNCHER_MACOS_SANDBOX_CMD",
                "native": "sandbox-exec",
                "nativeAvailable": host.sandbox_exec_available
            },
            {
                "id": "external-adapter",
                "platform": platform.as_str(),
                "available": adapter_configured,
                "adapterCommandConfigured": adapter_configured,
                "adapterEnv": "BOT_LAUNCHER_SANDBOX_ADAPTER_CMD",
                "contract": "<adapter...> --workdir <dir> --network <true|false> -- <shell> <args...>"
            },
            {
                "id": "python-runtime",
                "available": python.is_some(),
                "command": python.as_ref().map(|(name, _)| name.clone()),
                "commands": ["python3", "python", "py"]
            },
            {
                "id": "js-runtime",
                "available": js.is_some(),
                "command": js.as_ref().map(|(name, _)| name.clone()),
                "commands": ["node", "bun", "deno"]
            }
        ]
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn host(platform: PlatformKind) -> HostCapabilities {
        HostCapabilities::empty(platform)
    }

    #[test]
    fn selects_backends_per_platform_and_mode() {
        let mut linux = host(PlatformKind::Linux);
        assert_eq!(
            select_backend(PlatformKind::Linux, "auto", &linux).unwrap(),
            SelectedBackend::Direct
        );
        linux.bwrap_available = true;
        assert_eq!(
            select_backend(PlatformKind::Linux, "auto", &linux).unwrap(),
            SelectedBackend::Bwrap
        );
        linux.generic_adapter = Some("sandbox-host run".into());
        assert_eq!(
            select_backend(PlatformKind::Linux, "adapter", &linux).unwrap(),
            SelectedBackend::Adapter("sandbox-host run".into())
        );
        assert!(select_backend(PlatformKind::Linux, "seatbelt", &linux).is_err());

        let mut macos = host(PlatformKind::MacOs);
        macos.sandbox_exec_available = true;
        assert_eq!(
            select_backend(PlatformKind::MacOs, "auto", &macos).unwrap(),
            SelectedBackend::Seatbelt
        );
        macos.macos_adapter = Some("mac-sandbox --profile strict".into());
        assert_eq!(
            select_backend(PlatformKind::MacOs, "auto", &macos).unwrap(),
            SelectedBackend::Adapter("mac-sandbox --profile strict".into())
        );
        assert!(select_backend(PlatformKind::MacOs, "bwrap", &macos).is_err());

        let mut windows = host(PlatformKind::Windows);
        assert_eq!(
            select_backend(PlatformKind::Windows, "auto", &windows).unwrap(),
            SelectedBackend::Direct
        );
        windows.windows_adapter = Some("C:\\Tools\\sandbox.exe --strict".into());
        assert_eq!(
            select_backend(PlatformKind::Windows, "auto", &windows).unwrap(),
            SelectedBackend::Adapter("C:\\Tools\\sandbox.exe --strict".into())
        );
        assert!(select_backend(PlatformKind::Windows, "adapter", &host(PlatformKind::Windows)).is_err());
    }

    #[test]
    fn adapter_argv_and_seatbelt_profile_are_well_formed() {
        let inner = LaunchSpec {
            program: "cmd.exe".into(),
            args: vec!["/C".into(), "echo hi".into()],
        };
        let (program, args) = adapter_argv(
            r#""C:\Program Files\sandbox.exe" --strict"#,
            Path::new(r"C:\work dir"),
            false,
            &inner,
        )
        .unwrap();
        assert_eq!(program, r"C:\Program Files\sandbox.exe");
        assert_eq!(
            args,
            vec![
                "--strict",
                "--workdir",
                r"C:\work dir",
                "--network",
                "false",
                "--",
                "cmd.exe",
                "/C",
                "echo hi"
            ]
        );
        let profile = seatbelt_profile(Path::new("/Users/me/work space"), false);
        assert!(profile.contains("(version 1)"));
        assert!(profile.contains("(subpath \"/Users/me/work space\")"));
        assert!(profile.contains("(deny network*)"));
        let network_profile = seatbelt_profile(Path::new("/Users/me/work"), true);
        assert!(!network_profile.contains("(deny network*)"));
    }
}
