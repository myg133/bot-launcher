mod zip;

use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::fs;
use std::path::{Path, PathBuf};

struct Options {
    root: PathBuf,
    out: PathBuf,
    platform: String,
    arch: String,
    version: String,
    profile: String,
    sidecar_bin: Option<PathBuf>,
    allow_missing_sidecar: bool,
    visiond_bin: Option<PathBuf>,
    models_dir: Option<PathBuf>,
    no_zip: bool,
}

fn default_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .map(Path::to_path_buf)
        .unwrap_or_else(|| PathBuf::from("."))
}

fn default_platform() -> String {
    match std::env::consts::OS {
        "linux" => "linux",
        "windows" => "windows",
        "macos" => "macos",
        other => other,
    }
    .to_string()
}

fn default_arch() -> String {
    match std::env::consts::ARCH {
        "x86_64" => "x64",
        "aarch64" => "arm64",
        "x86" => "x86",
        other => other,
    }
    .to_string()
}

fn parse_args() -> Result<Options, String> {
    let mut root = default_root();
    let mut out = PathBuf::new();
    let mut platform = default_platform();
    let mut arch = default_arch();
    let mut version = env!("CARGO_PKG_VERSION").to_string();
    let mut profile = "release".to_string();
    let mut sidecar_bin = None;
    let mut allow_missing_sidecar = false;
    let mut visiond_bin = None;
    let mut models_dir = None;
    let mut no_zip = false;
    let args: Vec<String> = std::env::args().skip(1).collect();
    let mut index = 0;
    while index < args.len() {
        let flag = args[index].as_str();
        let take = |index: &mut usize, flag: &str| -> Result<String, String> {
            let value = args
                .get(*index + 1)
                .ok_or_else(|| format!("{flag} 需要参数"))?;
            *index += 2;
            Ok(value.clone())
        };
        match flag {
            "--root" => root = PathBuf::from(take(&mut index, flag)?),
            "--out" => out = PathBuf::from(take(&mut index, flag)?),
            "--platform" => platform = take(&mut index, flag)?,
            "--arch" => arch = take(&mut index, flag)?,
            "--version" => version = take(&mut index, flag)?,
            "--profile" => profile = take(&mut index, flag)?,
            "--sidecar-bin" => sidecar_bin = Some(PathBuf::from(take(&mut index, flag)?)),
            "--visiond-bin" => visiond_bin = Some(PathBuf::from(take(&mut index, flag)?)),
            "--models-dir" => models_dir = Some(PathBuf::from(take(&mut index, flag)?)),
            "--allow-missing-sidecar" => {
                allow_missing_sidecar = true;
                index += 1;
            }
            "--no-zip" => {
                no_zip = true;
                index += 1;
            }
            "--help" | "-h" => {
                println!(
                    "bot-launcher-pack [--platform linux|windows|macos] [--arch x64|arm64] [--version X]\n  [--profile release] [--root PATH] [--out PATH] [--sidecar-bin PATH]\n  [--allow-missing-sidecar] [--visiond-bin PATH] [--models-dir PATH] [--no-zip]"
                );
                std::process::exit(0);
            }
            other => return Err(format!("未知参数: {other}")),
        }
    }
    if platform == "current" {
        platform = default_platform();
    }
    if out.as_os_str().is_empty() {
        out = root.join("dist");
    }
    Ok(Options {
        root,
        out,
        platform,
        arch,
        version,
        profile,
        sidecar_bin,
        allow_missing_sidecar,
        visiond_bin,
        models_dir,
        no_zip,
    })
}

fn exe_suffix(platform: &str) -> &'static str {
    if platform == "windows" {
        ".exe"
    } else {
        ""
    }
}

fn copy_file(source: &Path, destination: &Path, executable: bool) -> Result<(), String> {
    if !source.is_file() {
        return Err(format!("缺少文件: {}", source.display()));
    }
    if let Some(parent) = destination.parent() {
        fs::create_dir_all(parent)
            .map_err(|error| format!("创建目录 {} 失败: {error}", parent.display()))?;
    }
    fs::copy(source, destination)
        .map_err(|error| format!("复制 {} 失败: {error}", source.display()))?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = if executable { 0o755 } else { 0o644 };
        let _ = fs::set_permissions(destination, fs::Permissions::from_mode(mode));
    }
    #[cfg(not(unix))]
    let _ = executable;
    Ok(())
}

fn copy_tree(source: &Path, destination: &Path) -> Result<(), String> {
    if !source.is_dir() {
        return Err(format!("目录不存在: {}", source.display()));
    }
    fs::create_dir_all(destination)
        .map_err(|error| format!("创建目录 {} 失败: {error}", destination.display()))?;
    let mut children: Vec<_> = fs::read_dir(source)
        .map_err(|error| format!("读取目录 {} 失败: {error}", source.display()))?
        .filter_map(Result::ok)
        .collect();
    children.sort_by_key(|entry| entry.file_name());
    for child in children {
        let path = child.path();
        let target = destination.join(child.file_name());
        if path.is_dir() {
            copy_tree(&path, &target)?;
        } else if path.is_file() {
            copy_file(&path, &target, false)?;
        }
    }
    Ok(())
}

fn ensure_object<'a>(value: &'a mut Value, key: &str) -> Result<&'a mut Value, String> {
    if !value.get(key).is_some_and(Value::is_object) {
        if let Some(object) = value.as_object_mut() {
            object.insert(key.to_string(), json!({}));
        } else {
            return Err("配置根节点不是 JSON 对象".to_string());
        }
    }
    Ok(&mut value[key])
}

fn write_config(stage: &Path, options: &Options, visiond_included: bool) -> Result<(), String> {
    let text = fs::read_to_string(options.root.join("config.example.json"))
        .map_err(|error| format!("读取 config.example.json 失败: {error}"))?;
    let mut config: Value =
        serde_json::from_str(&text).map_err(|error| format!("解析 config.example.json 失败: {error}"))?;
    let suffix = exe_suffix(&options.platform);
    let listen = config
        .get("listen")
        .and_then(Value::as_str)
        .unwrap_or("127.0.0.1:9300")
        .to_string();
    config["dataDir"] = json!("../data");
    let sidecar = ensure_object(&mut config, "sidecar")?;
    sidecar["spawn"] = json!(true);
    sidecar["binary"] = json!(format!("../bin/agent-sidecar{suffix}"));
    sidecar["configPath"] = json!("sidecar.json");
    sidecar["workRoot"] = json!("../data/sidecar-work");
    let vision = ensure_object(&mut config, "vision")?;
    if visiond_included {
        vision["workerBinary"] = json!(format!("../bin/bot-launcher-visiond{suffix}"));
    }
    if options.models_dir.is_some() {
        vision["modelDir"] = json!("../models");
    }
    let config_dir = stage.join("config");
    fs::create_dir_all(&config_dir)
        .map_err(|error| format!("创建配置目录失败: {error}"))?;
    fs::write(
        config_dir.join("config.json"),
        format!(
            "{}\n",
            serde_json::to_string_pretty(&config)
                .map_err(|error| format!("序列化 config.json 失败: {error}"))?
        ),
    )
    .map_err(|error| format!("写入 config.json 失败: {error}"))?;
    let callback = format!("http://{listen}/internal/callbacks");
    let mut sidecar_config: Value = serde_json::from_str(
        &fs::read_to_string(options.root.join("sidecar.example.json"))
            .map_err(|error| format!("读取 sidecar.example.json 失败: {error}"))?,
    )
    .map_err(|error| format!("解析 sidecar.example.json 失败: {error}"))?;
    let platform = ensure_object(&mut sidecar_config, "platform")?;
    platform["callback_url"] = json!(callback);
    sidecar_config["discover_engines"] = json!(true);
    if options.platform == "windows" {
        sidecar_config["engines"] = json!({});
    } else if let Some(command) = sidecar_config
        .pointer_mut("/engines/pi/command")
        .and_then(Value::as_array_mut)
    {
        if !command.is_empty() {
            command[0] = json!("scripts/pi-mcp-bridge-filter.sh");
        }
    }
    fs::write(
        config_dir.join("sidecar.json"),
        format!(
            "{}\n",
            serde_json::to_string_pretty(&sidecar_config)
                .map_err(|error| format!("序列化 sidecar.json 失败: {error}"))?
        ),
    )
    .map_err(|error| format!("写入 sidecar.json 失败: {error}"))
}

fn write_readme(stage: &Path, options: &Options) -> Result<(), String> {
    let content = if options.platform == "windows" {
        format!(
            "BotLauncher {} ({}-{})\n\nQuick start:\n  bot-launcher.exe                      start supervisor, tray, platformd and integrated UI (with pet)\n  bot-launcher.exe doctor               diagnose install, config, logs and services\n  bot-launcher.exe doctor --json        machine-readable diagnostics\n  bot-launcher.exe toggle-quick         show/hide quick chat bubble\n  bot-launcher.exe show-full            open full window\n  bot-launcher.exe show-settings        open settings\n  bot-launcher.exe status               show service status\n  bot-launcher.exe stop                 stop supervisor and all services\n  bot-launcher.exe install              enable Windows login autostart\n  bot-launcher.exe uninstall            remove Windows login autostart\n\nPackage validation:\n  powershell -ExecutionPolicy Bypass -File scripts\\verify-package.ps1\n  powershell -ExecutionPolicy Bypass -File scripts\\verify-windows.ps1 -Exercise\n\nMove the whole folder to migrate configuration and data. Keep config/, data/,\nlogs/ and models/ together. Logs rotate automatically (default 5 MiB, 3 backups;\noverride with BOT_LAUNCHER_LOG_MAX_BYTES). External engines (pi, omp, mcode) are not\nbundled; install them separately and make sure they are on PATH.\nSee licenses/ for third-party and project licenses.\n",
            options.version, options.platform, options.arch
        )
    } else {
        format!(
            "BotLauncher {} ({}-{})\n\nQuick start:\n  ./bot-launcher                        start supervisor, platformd and integrated UI (with pet)\n  ./bot-launcher launch                 start supervisor or focus the full window\n  ./bot-launcher doctor                 diagnose install, config, logs and services\n  ./bot-launcher doctor --json          machine-readable diagnostics\n  ./bot-launcher toggle-quick           show/hide quick chat bubble\n  ./bot-launcher show-full              open full window\n  ./bot-launcher show-settings          open settings\n  ./bot-launcher status                 show service status\n  ./bot-launcher stop | quit | exit     completely exit supervisor, platformd and UI\n  ./bot-launcher install                create XDG autostart and app menu launcher\n  ./bot-launcher uninstall              remove XDG autostart and app menu launcher\n\nPackage validation:\n  ./scripts/verify-package.sh --root .\n\nOn XFCE, start/install registers the ui.hotkey shortcut automatically and\nenables the xfwm4 compositor when needed so the pet has no black background.\nLogs rotate automatically (default 5 MiB, 3 backups; override with\nBOT_LAUNCHER_LOG_MAX_BYTES). Keep config/, data/, logs/ and models/ together when\nmoving the package. External engines (pi, omp, mcode) are not bundled.\nSee licenses/ for third-party and project licenses.\n",
            options.version, options.platform, options.arch
        )
    };
    fs::write(stage.join("README.txt"), content)
        .map_err(|error| format!("写入 README.txt 失败: {error}"))
}

fn collect_stage_files(root: &Path) -> Result<Vec<PathBuf>, String> {
    fn walk(root: &Path, dir: &Path, files: &mut Vec<PathBuf>) -> Result<(), String> {
        let mut children: Vec<_> = fs::read_dir(dir)
            .map_err(|error| format!("读取目录 {} 失败: {error}", dir.display()))?
            .filter_map(Result::ok)
            .collect();
        children.sort_by_key(|entry| entry.file_name());
        for child in children {
            let path = child.path();
            if path.is_dir() {
                walk(root, &path, files)?;
            } else if path.is_file() {
                files.push(
                    path.strip_prefix(root)
                        .map_err(|error| format!("计算相对路径失败: {error}"))?
                        .to_path_buf(),
                );
            }
        }
        Ok(())
    }
    let mut files = Vec::new();
    walk(root, root, &mut files)?;
    Ok(files)
}

fn hex_digest(bytes: &[u8]) -> String {
    let digest = Sha256::digest(bytes);
    let mut output = String::with_capacity(digest.len() * 2);
    for byte in digest {
        output.push_str(&format!("{byte:02x}"));
    }
    output
}

fn write_sha256sums(stage: &Path) -> Result<(), String> {
    let mut files = collect_stage_files(stage)?;
    files.sort();
    let mut text = String::new();
    for relative in files {
        if relative == Path::new("SHA256SUMS") {
            continue;
        }
        let bytes = fs::read(stage.join(&relative))
            .map_err(|error| format!("读取 {} 失败: {error}", relative.display()))?;
        let path_text = relative
            .components()
            .map(|component| component.as_os_str().to_string_lossy())
            .collect::<Vec<_>>()
            .join("/");
        text.push_str(&format!("{}  {path_text}\n", hex_digest(&bytes)));
    }
    fs::write(stage.join("SHA256SUMS"), text)
        .map_err(|error| format!("写入 SHA256SUMS 失败: {error}"))
}

fn is_executable(path: &Path, relative: &Path) -> bool {
    #[cfg(not(unix))]
    let _ = path;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        if let Ok(metadata) = fs::metadata(path) {
            if metadata.permissions().mode() & 0o111 != 0 {
                return true;
            }
        }
    }
    let text = relative.to_string_lossy().replace('\\', "/");
    text == "bot-launcher"
        || text == "bot-launcher.exe"
        || text.starts_with("bin/")
        || text.starts_with("scripts/")
}

fn collect_zip_entries(stage: &Path, folder_name: &str) -> Result<Vec<zip::ZipEntry>, String> {
    fn walk(
        stage: &Path,
        dir: &Path,
        relative_dir: &str,
        folder: &str,
        entries: &mut Vec<zip::ZipEntry>,
    ) -> Result<(), String> {
        let mut children: Vec<_> = fs::read_dir(dir)
            .map_err(|error| format!("读取目录 {} 失败: {error}", dir.display()))?
            .filter_map(Result::ok)
            .collect();
        children.sort_by_key(|entry| entry.file_name());
        for child in children {
            let name = child.file_name().to_string_lossy().to_string();
            let relative = if relative_dir.is_empty() {
                name.clone()
            } else {
                format!("{relative_dir}/{name}")
            };
            let path = child.path();
            let zip_name = format!("{folder}/{relative}");
            if path.is_dir() {
                entries.push(zip::ZipEntry {
                    name: format!("{zip_name}/"),
                    data: Vec::new(),
                    executable: false,
                    directory: true,
                });
                walk(stage, &path, &relative, folder, entries)?;
            } else if path.is_file() {
                let data = fs::read(&path)
                    .map_err(|error| format!("读取 {} 失败: {error}", path.display()))?;
                let relative_path = path
                    .strip_prefix(stage)
                    .map_err(|error| format!("计算相对路径失败: {error}"))?;
                entries.push(zip::ZipEntry {
                    name: zip_name,
                    data,
                    executable: is_executable(&path, relative_path),
                    directory: false,
                });
            }
        }
        Ok(())
    }
    let mut entries = vec![zip::ZipEntry {
        name: format!("{folder_name}/"),
        data: Vec::new(),
        executable: false,
        directory: true,
    }];
    walk(stage, stage, "", folder_name, &mut entries)?;
    Ok(entries)
}

fn run(options: &Options) -> Result<(), String> {
    if !matches!(options.platform.as_str(), "linux" | "windows" | "macos") {
        return Err(format!("不支持的平台: {}", options.platform));
    }
    let suffix = exe_suffix(&options.platform);
    let target = options.root.join("target").join(&options.profile);
    let ui_target = options
        .root
        .join("ui")
        .join("target")
        .join(&options.profile);
    let core_bins = [
        ("bot-launcher", target.join(format!("bot-launcher{suffix}"))),
        (
            "bot-launcherd",
            target.join(format!("bot-launcherd{suffix}")),
        ),
        (
            "bot-launcher-ui",
            ui_target.join(format!("bot-launcher-ui{suffix}")),
        ),
    ];
    for (_, path) in &core_bins {
        if !path.is_file() {
            return Err(format!(
                "缺少构建产物 {}；请先构建 release 二进制",
                path.display()
            ));
        }
    }
    let folder_name = format!(
        "BotLauncher-{}-{}-{}",
        options.version, options.platform, options.arch
    );
    let stage = options.out.join(&folder_name);
    if stage.exists() {
        fs::remove_dir_all(&stage)
            .map_err(|error| format!("清理旧目录 {} 失败: {error}", stage.display()))?;
    }
    fs::create_dir_all(&stage)
        .map_err(|error| format!("创建打包目录 {} 失败: {error}", stage.display()))?;
    copy_file(
        &target.join(format!("bot-launcher{suffix}")),
        &stage.join(format!("bot-launcher{suffix}")),
        true,
    )?;
    for (name, path) in &core_bins {
        if *name == "bot-launcher" {
            continue;
        }
        copy_file(
            path,
            &stage.join("bin").join(format!("{name}{suffix}")),
            true,
        )?;
    }
    let sidecar_source = options
        .sidecar_bin
        .clone()
        .or_else(|| {
            std::env::var("BOT_LAUNCHER_SIDECAR_BIN")
                .ok()
                .filter(|value| !value.trim().is_empty())
                .map(PathBuf::from)
        })
        .unwrap_or_else(|| {
            options
                .root
                .parent()
                .map(Path::to_path_buf)
                .unwrap_or_else(|| options.root.clone())
                .join("agent_sidecar")
                .join("target")
                .join(&options.profile)
                .join(format!("agent-sidecar{suffix}"))
        });
    let sidecar_included = if sidecar_source.is_file() {
        copy_file(
            &sidecar_source,
            &stage.join("bin").join(format!("agent-sidecar{suffix}")),
            true,
        )?;
        true
    } else if options.allow_missing_sidecar {
        false
    } else {
        return Err(format!(
            "缺少 sidecar 二进制 {}；使用 --sidecar-bin 指定，或使用 --allow-missing-sidecar",
            sidecar_source.display()
        ));
    };
    let visiond_included = if let Some(path) = &options.visiond_bin {
        copy_file(
            path,
            &stage.join("bin").join(format!("bot-launcher-visiond{suffix}")),
            true,
        )?;
        true
    } else {
        false
    };
    if options.models_dir.is_some() {
        if let Some(source) = &options.models_dir {
            copy_tree(source, &stage.join("models"))?;
        }
    }
    if options.platform != "windows" {
        copy_file(
            &options.root.join("scripts").join("pi-mcp-bridge-filter.sh"),
            &stage.join("scripts").join("pi-mcp-bridge-filter.sh"),
            true,
        )?;
        let verify = options.root.join("scripts").join("verify-package.sh");
        if verify.is_file() {
            copy_file(
                &verify,
                &stage.join("scripts").join("verify-package.sh"),
                true,
            )?;
        }
    } else {
        for script in [
            "bot-launcher-daemon.ps1",
            "bot-launcher-toggle.ps1",
            "verify-package.ps1",
            "verify-windows.ps1",
        ] {
            copy_file(
                &options.root.join("scripts").join(script),
                &stage.join("scripts").join(script),
                false,
            )?;
        }
    }
    write_config(&stage, options, visiond_included)?;
    let licenses = stage.join("licenses");
    fs::create_dir_all(&licenses)
        .map_err(|error| format!("创建 licenses 目录失败: {error}"))?;
    copy_file(
        &options.root.join("LICENSE"),
        &licenses.join("AGPLNC-1.0-LICENSE"),
        false,
    )?;
    let sidecar_license = options
        .root
        .join("vendor")
        .join("agent-sidecar-contracts")
        .join("LICENSE");
    if sidecar_license.is_file() {
        copy_file(
            &sidecar_license,
            &licenses.join("sidecar-MITNC-1.0.txt"),
            false,
        )?;
    }
    fs::write(stage.join("VERSION"), format!("{}\n", options.version))
        .map_err(|error| format!("写入 VERSION 失败: {error}"))?;
    fs::write(
        stage.join("BUILD-INFO.txt"),
        format!(
            "version={}\nplatform={}\narch={}\nprofile={}\n",
            options.version, options.platform, options.arch, options.profile
        ),
    )
    .map_err(|error| format!("写入 BUILD-INFO 失败: {error}"))?;
    write_readme(&stage, options)?;
    for dir in ["data", "logs", "models"] {
        let _ = fs::create_dir_all(stage.join(dir));
    }
    write_sha256sums(&stage)?;
    if !sidecar_included {
        println!("warning: sidecar 二进制缺失，包内未包含 bin/agent-sidecar");
    }
    println!("staged: {}", stage.display());
    if !options.no_zip {
        let zip_path = options.out.join(format!("{folder_name}.zip"));
        let entries = collect_zip_entries(&stage, &folder_name)?;
        zip::write_zip(&zip_path, &entries)?;
        let size = fs::metadata(&zip_path)
            .map(|metadata| metadata.len())
            .unwrap_or(0);
        println!("archive: {} ({} bytes)", zip_path.display(), size);
    }
    Ok(())
}

fn main() {
    let options = match parse_args() {
        Ok(options) => options,
        Err(error) => {
            eprintln!("bot-launcher-pack: {error}");
            std::process::exit(2);
        }
    };
    if let Err(error) = run(&options) {
        eprintln!("bot-launcher-pack: {error}");
        std::process::exit(1);
    }
}
