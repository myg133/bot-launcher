//! Cross-OS platform helpers shared by sandbox, desktop adapters, and tools.
//!
//! The daemon targets Linux, macOS, and Windows. This module keeps the
//! OS-specific choices (PATH/PATHEXT lookup, default shell, PTY wrappers,
//! environment-based home/temp directories) in pure functions so they can be
//! unit-tested on any host.

use std::ffi::OsString;
use std::path::{Path, PathBuf};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PlatformKind {
    Linux,
    MacOs,
    Windows,
    Other,
}

impl PlatformKind {
    pub const fn current() -> Self {
        if cfg!(target_os = "linux") {
            Self::Linux
        } else if cfg!(target_os = "macos") {
            Self::MacOs
        } else if cfg!(target_os = "windows") {
            Self::Windows
        } else {
            Self::Other
        }
    }

    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Linux => "linux",
            Self::MacOs => "macos",
            Self::Windows => "windows",
            Self::Other => "other",
        }
    }

    pub const fn path_list_separator(self) -> char {
        match self {
            Self::Windows => ';',
            _ => ':',
        }
    }
}

pub fn current() -> PlatformKind {
    PlatformKind::current()
}

fn default_pathext() -> Vec<String> {
    [".exe", ".cmd", ".bat", ".com"]
        .iter()
        .map(|value| (*value).to_string())
        .collect()
}

fn parse_pathext(raw: Option<OsString>) -> Vec<String> {
    let Some(raw) = raw else {
        return default_pathext();
    };
    let list: Vec<String> = raw
        .to_string_lossy()
        .split(';')
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .map(|value| {
            if value.starts_with('.') {
                value.to_ascii_lowercase()
            } else {
                format!(".{}", value.to_ascii_lowercase())
            }
        })
        .collect();
    if list.is_empty() {
        default_pathext()
    } else {
        list
    }
}

fn candidate_files_for(
    platform: PlatformKind,
    base: &Path,
    pathext: &[String],
) -> Vec<PathBuf> {
    if platform != PlatformKind::Windows {
        return vec![base.to_path_buf()];
    }
    let mut candidates = Vec::new();
    let raw_ext = base
        .extension()
        .map(|value| value.to_string_lossy().to_ascii_lowercase());
    if raw_ext.is_some() {
        candidates.push(base.to_path_buf());
        return candidates;
    }
    for ext in pathext {
        let mut value = base.as_os_str().to_os_string();
        value.push(ext);
        candidates.push(PathBuf::from(value));
    }
    candidates
}

fn resolve_local_candidate(
    platform: PlatformKind,
    base: &Path,
    pathext: &[String],
) -> Option<PathBuf> {
    for candidate in candidate_files_for(platform, base, pathext) {
        if candidate.is_file() {
            return Some(candidate);
        }
    }
    None
}

/// Locate an executable without spawning it. On Windows this honors PATHEXT
/// and the `;` PATH separator; on Unix it uses `:` and checks executable files.
pub fn find_executable_for(
    platform: PlatformKind,
    name: &str,
    path_env: Option<OsString>,
    pathext_env: Option<OsString>,
) -> Option<PathBuf> {
    let name = name.trim().trim_matches('"');
    if name.is_empty() {
        return None;
    }
    let pathext = parse_pathext(pathext_env);
    let direct = Path::new(name);
    let has_separator = name.contains('/') || name.contains('\\');
    if has_separator || direct.is_absolute() {
        return resolve_local_candidate(platform, direct, &pathext);
    }
    let path_env = path_env?;
    for raw_dir in path_env
        .to_string_lossy()
        .split(platform.path_list_separator())
    {
        let dir = raw_dir.trim().trim_matches('"');
        let base = if dir.is_empty() {
            Path::new(".")
        } else {
            Path::new(dir)
        };
        let candidate = base.join(name);
        if let Some(found) = resolve_local_candidate(platform, &candidate, &pathext) {
            return Some(found);
        }
    }
    None
}

pub fn find_executable(name: &str) -> Option<PathBuf> {
    find_executable_for(
        current(),
        name,
        std::env::var_os("PATH"),
        std::env::var_os("PATHEXT"),
    )
}

pub fn command_exists(name: &str) -> bool {
    find_executable(name).is_some()
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LaunchSpec {
    pub program: String,
    pub args: Vec<String>,
}

/// Build the default shell invocation for a platform.
///
/// - Unix non-PTY: `sh -c <command>` (or `$BOT_LAUNCHER_SHELL`/`SHELL` override when provided)
/// - Windows non-PTY: `cmd.exe /C <command>` (or `%BOT_LAUNCHER_WINDOWS_SHELL%`)
/// - PTY:
///   - Linux/other Unix: `script -qefc <command> /dev/null`
///   - macOS: `script -q /dev/null <shell> -c <command>`
///   - Windows: `winpty -- cmd.exe /C <command>` when `winpty` is available,
///     or an explicit wrapper via `BOT_LAUNCHER_PTY_WRAPPER`
pub fn shell_launch(
    platform: PlatformKind,
    shell_override: Option<&str>,
    pty_wrapper_override: Option<&str>,
    command: &str,
    pty: bool,
    winpty_available: bool,
) -> Result<LaunchSpec, String> {
    let shell = shell_override
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .unwrap_or(if platform == PlatformKind::Windows {
            "cmd.exe"
        } else {
            "sh"
        });
    let shell_lower = shell.to_ascii_lowercase();
    let non_pty_args: Vec<String> = if platform == PlatformKind::Windows {
        if shell_lower.contains("powershell") || shell_lower.ends_with("pwsh") || shell_lower.ends_with("pwsh.exe") {
            vec![
                "-NoProfile".to_string(),
                "-NonInteractive".to_string(),
                "-Command".to_string(),
                command.to_string(),
            ]
        } else {
            vec!["/C".to_string(), command.to_string()]
        }
    } else {
        vec!["-c".to_string(), command.to_string()]
    };
    if !pty {
        return Ok(LaunchSpec {
            program: shell.to_string(),
            args: non_pty_args,
        });
    }
    if let Some(wrapper) = pty_wrapper_override
        .map(str::trim)
        .filter(|value| !value.is_empty())
    {
        let mut tokens = split_command_line(wrapper)?;
        if tokens.is_empty() {
            return Err("PTY 适配器命令为空".into());
        }
        let program = tokens.remove(0);
        let mut args = tokens;
        args.push(shell.to_string());
        args.extend(non_pty_args);
        return Ok(LaunchSpec { program, args });
    }
    match platform {
        PlatformKind::Windows => {
            if winpty_available {
                let mut args = vec!["--".to_string(), shell.to_string()];
                args.extend(non_pty_args);
                Ok(LaunchSpec {
                    program: "winpty".to_string(),
                    args,
                })
            } else {
                Err(
                    "Windows PTY 需要 winpty（加入 PATH）或设置 BOT_LAUNCHER_PTY_WRAPPER 适配器"
                        .to_string(),
                )
            }
        }
        PlatformKind::MacOs => {
            let mut args = vec![
                "-q".to_string(),
                "/dev/null".to_string(),
                shell.to_string(),
            ];
            args.extend(non_pty_args);
            Ok(LaunchSpec {
                program: "script".to_string(),
                args,
            })
        }
        PlatformKind::Linux | PlatformKind::Other => Ok(LaunchSpec {
            program: "script".to_string(),
            args: vec![
                "-qefc".to_string(),
                command.to_string(),
                "/dev/null".to_string(),
            ],
        }),
    }
}

pub fn default_shell_launch(command: &str) -> Result<LaunchSpec, String> {
    let platform = current();
    let shell_override = if platform == PlatformKind::Windows {
        std::env::var("BOT_LAUNCHER_WINDOWS_SHELL").ok()
    } else {
        std::env::var("BOT_LAUNCHER_SHELL").ok()
    };
    shell_launch(
        platform,
        shell_override.as_deref(),
        std::env::var("BOT_LAUNCHER_PTY_WRAPPER").ok().as_deref(),
        command,
        false,
        command_exists("winpty"),
    )
}

/// Split an adapter command line into argv while preserving Windows path
/// backslashes unless used before a quote inside double quotes.
pub fn split_command_line(input: &str) -> Result<Vec<String>, String> {
    let chars: Vec<char> = input.chars().collect();
    let mut args: Vec<String> = Vec::new();
    let mut current = String::new();
    let mut in_single = false;
    let mut in_double = false;
    let mut has_token = false;
    let mut index = 0usize;
    while index < chars.len() {
        let ch = chars[index];
        if in_single {
            if ch == '\'' {
                in_single = false;
            } else {
                current.push(ch);
            }
            has_token = true;
            index += 1;
            continue;
        }
        if in_double {
            if ch == '"' {
                in_double = false;
                has_token = true;
                index += 1;
                continue;
            }
            if ch == '\\' && index + 1 < chars.len() {
                let next = chars[index + 1];
                if next == '"' || next == '\\' {
                    current.push(next);
                    has_token = true;
                    index += 2;
                    continue;
                }
            }
            current.push(ch);
            has_token = true;
            index += 1;
            continue;
        }
        if ch.is_whitespace() {
            if has_token {
                args.push(std::mem::take(&mut current));
                has_token = false;
            }
            index += 1;
            continue;
        }
        if ch == '\'' {
            in_single = true;
            has_token = true;
            index += 1;
            continue;
        }
        if ch == '"' {
            in_double = true;
            has_token = true;
            index += 1;
            continue;
        }
        current.push(ch);
        has_token = true;
        index += 1;
    }
    if in_single || in_double {
        return Err("适配器命令引号未闭合".into());
    }
    if has_token {
        args.push(current);
    }
    Ok(args)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use uuid::Uuid;

    fn temp_dir(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("bot-launcher-platform-{name}-{}", Uuid::new_v4().simple()));
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn splits_quoted_commands_and_preserves_windows_paths() {
        let tokens = split_command_line(
            r#""C:\Program Files\BotLauncher\sandbox.exe" --flag value "quoted arg" 'single arg'"#,
        )
        .unwrap();
        assert_eq!(
            tokens,
            vec![
                r"C:\Program Files\BotLauncher\sandbox.exe",
                "--flag",
                "value",
                "quoted arg",
                "single arg"
            ]
        );
        assert!(split_command_line("\"unterminated").is_err());
        assert!(split_command_line("").unwrap().is_empty());
    }

    #[test]
    fn finds_unix_and_windows_executables_without_spawning() {
        let dir = temp_dir("find");
        let unix_dir = dir.join("unix-bin");
        let win_dir = dir.join("win-bin");
        fs::create_dir_all(&unix_dir).unwrap();
        fs::create_dir_all(&win_dir).unwrap();
        let unix_tool = unix_dir.join("tool");
        fs::write(&unix_tool, b"#!/bin/sh\n").unwrap();
        let win_tool = win_dir.join("tool.exe");
        fs::write(&win_tool, b"").unwrap();
        assert_eq!(
            find_executable_for(
                PlatformKind::Linux,
                "tool",
                Some(OsString::from(unix_dir.to_string_lossy().to_string())),
                None
            ),
            Some(unix_tool)
        );
        assert_eq!(
            find_executable_for(
                PlatformKind::Windows,
                "tool",
                Some(OsString::from(format!(
                    "{};{}",
                    unix_dir.display(),
                    win_dir.display()
                ))),
                Some(OsString::from(".EXE;.CMD"))
            ),
            Some(win_tool)
        );
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn builds_shell_and_pty_launches_per_platform() {
        let linux = shell_launch(PlatformKind::Linux, None, None, "printf hi", false, false).unwrap();
        assert_eq!(linux.program, "sh");
        assert_eq!(linux.args, vec!["-c", "printf hi"]);
        let linux_pty =
            shell_launch(PlatformKind::Linux, None, None, "tty", true, false).unwrap();
        assert_eq!(linux_pty.program, "script");
        assert_eq!(linux_pty.args, vec!["-qefc", "tty", "/dev/null"]);
        let mac_pty = shell_launch(PlatformKind::MacOs, None, None, "tty", true, false).unwrap();
        assert_eq!(mac_pty.program, "script");
        assert_eq!(mac_pty.args, vec!["-q", "/dev/null", "sh", "-c", "tty"]);
        let windows = shell_launch(
            PlatformKind::Windows,
            None,
            None,
            "dir",
            false,
            false,
        )
        .unwrap();
        assert_eq!(windows.program, "cmd.exe");
        assert_eq!(windows.args, vec!["/C", "dir"]);
        let windows_pty = shell_launch(
            PlatformKind::Windows,
            None,
            None,
            "dir",
            true,
            true,
        )
        .unwrap();
        assert_eq!(windows_pty.program, "winpty");
        assert_eq!(
            windows_pty.args,
            vec!["--", "cmd.exe", "/C", "dir"]
        );
        assert!(shell_launch(
            PlatformKind::Windows,
            None,
            None,
            "dir",
            true,
            false
        )
        .is_err());
        let custom_wrapper = shell_launch(
            PlatformKind::Windows,
            Some("powershell.exe"),
            Some("custom-pty --mode conpty"),
            "Get-Date",
            true,
            false,
        )
        .unwrap();
        assert_eq!(custom_wrapper.program, "custom-pty");
        assert_eq!(
            custom_wrapper.args,
            vec![
                "--mode",
                "conpty",
                "powershell.exe",
                "-NoProfile",
                "-NonInteractive",
                "-Command",
                "Get-Date"
            ]
        );
    }
}
