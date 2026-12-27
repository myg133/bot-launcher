use crate::platform::{self, PlatformKind};
use serde_json::{json, Value};
use std::collections::HashMap;
use std::path::Path;
use std::sync::{LazyLock, Mutex};
use std::time::{Duration, Instant};

use super::backend::{
    computer_adapter_call, output_error, require_display, run_command, stub_backend,
    windows_screenshot_script,
};
use super::types::{ResolvedPointer, ScreenshotRequest, WindowTarget};
use super::window::resolve_window_target;

#[derive(Clone, Debug)]
struct ScreenshotRecord {
    run_id: String,
    width: u32,
    height: u32,
    origin_x: i64,
    origin_y: i64,
    created_at: Instant,
}

static SCREENSHOT_REGISTRY: LazyLock<Mutex<HashMap<String, ScreenshotRecord>>> =
    LazyLock::new(|| Mutex::new(HashMap::new()));

const SCREENSHOT_TTL_SECS: u64 = 300;

pub(super) fn register_screenshot(
    run_id: Option<&str>,
    width: u32,
    height: u32,
    origin_x: i64,
    origin_y: i64,
) -> String {
    let id = format!("shot_{}", uuid::Uuid::new_v4().simple());
    let run_key = run_id.unwrap_or("").trim().to_string();
    let record = ScreenshotRecord {
        run_id: run_key.clone(),
        width,
        height,
        origin_x,
        origin_y,
        created_at: Instant::now(),
    };
    if let Ok(mut registry) = SCREENSHOT_REGISTRY.lock() {
        let now = Instant::now();
        registry.retain(|_, item| now.duration_since(item.created_at).as_secs() <= SCREENSHOT_TTL_SECS);
        if !run_key.is_empty() {
            registry.retain(|_, item| item.run_id != run_key);
        }
        if registry.len() >= 128 {
            if let Some(oldest) = registry
                .iter()
                .min_by_key(|(_, item)| item.created_at)
                .map(|(key, _)| key.clone())
            {
                registry.remove(&oldest);
            }
        }
        registry.insert(id.clone(), record);
    }
    id
}

pub fn invalidate_screenshots(run_id: &str) {
    let run_key = run_id.trim();
    if run_key.is_empty() {
        return;
    }
    if let Ok(mut registry) = SCREENSHOT_REGISTRY.lock() {
        registry.retain(|_, item| item.run_id != run_key);
    }
}

pub fn resolve_pointer(
    run_id: &str,
    screenshot_id: Option<&str>,
    x: i64,
    y: i64,
    to: Option<(i64, i64)>,
) -> Result<ResolvedPointer, String> {
    let Some(raw_id) = screenshot_id.map(str::trim).filter(|value| !value.is_empty()) else {
        if x < 0 || y < 0 || x > 100_000 || y > 100_000 {
            return Err("鼠标坐标超出允许范围（0–100000）".into());
        }
        if let Some((to_x, to_y)) = to {
            if to_x < 0 || to_y < 0 || to_x > 100_000 || to_y > 100_000 {
                return Err("拖拽终点坐标超出允许范围（0–100000）".into());
            }
        }
        return Ok(ResolvedPointer {
            x,
            y,
            to,
            screenshot_id: None,
            origin: None,
            width: None,
            height: None,
        });
    };
    let record = {
        let Ok(registry) = SCREENSHOT_REGISTRY.lock() else {
            return Err("截图状态不可用，请重新截图".into());
        };
        registry.get(raw_id).cloned()
    };
    let Some(record) = record else {
        return Err("截图已失效或不存在，请重新调用 screenshot".into());
    };
    if record.created_at.elapsed().as_secs() > SCREENSHOT_TTL_SECS {
        return Err("截图已过期，请重新调用 screenshot".into());
    }
    if !record.run_id.is_empty() && record.run_id != run_id.trim() {
        return Err("该截图不属于当前运行，请重新截图".into());
    }
    if x < 0 || y < 0 || x >= record.width as i64 || y >= record.height as i64 {
        return Err(format!(
            "坐标 ({x}, {y}) 超出截图范围（{}x{}），请使用 screenshot 返回的截图内坐标",
            record.width, record.height
        ));
    }
    let translated_to = if let Some((to_x, to_y)) = to {
        if to_x < 0 || to_y < 0 || to_x >= record.width as i64 || to_y >= record.height as i64 {
            return Err(format!(
                "拖拽终点 ({to_x}, {to_y}) 超出截图范围（{}x{}）",
                record.width, record.height
            ));
        }
        Some((record.origin_x + to_x, record.origin_y + to_y))
    } else {
        None
    };
    Ok(ResolvedPointer {
        x: record.origin_x + x,
        y: record.origin_y + y,
        to: translated_to,
        screenshot_id: Some(raw_id.to_string()),
        origin: Some((record.origin_x, record.origin_y)),
        width: Some(record.width),
        height: Some(record.height),
    })
}

async fn crop_screenshot_file(
    path: &Path,
    region: (i64, i64, u32, u32),
    current_width: u32,
    current_height: u32,
) -> Result<(u32, u32), String> {
    let (x, y, width, height) = region;
    if x < 0 || y < 0 || width == 0 || height == 0 {
        return Err("region 需要非负 x/y 和正的 width/height".into());
    }
    if current_width > 0 && current_height > 0 {
        let right = x + width as i64;
        let bottom = y + height as i64;
        if right > current_width as i64 || bottom > current_height as i64 {
            return Err(format!(
                "region ({x},{y},{width}x{height}) 超出截图范围（{current_width}x{current_height}）"
            ));
        }
    }
    let program = if platform::command_exists("magick") {
        "magick"
    } else if platform::command_exists("convert") {
        "convert"
    } else {
        return Err("区域截图需要 ImageMagick（magick 或 convert）".into());
    };
    let temp = path.with_file_name(format!(
        ".{}.crop-{}.png",
        path.file_name()
            .map(|name| name.to_string_lossy().to_string())
            .unwrap_or_else(|| "screenshot".into()),
        uuid::Uuid::new_v4().simple()
    ));
    let args = vec![
        path.to_string_lossy().to_string(),
        "-crop".to_string(),
        format!("{width}x{height}+{x}+{y}"),
        "+repage".to_string(),
        temp.to_string_lossy().to_string(),
    ];
    let output = run_command(program, &args, Duration::from_secs(15)).await?;
    if !output.status.success() {
        let _ = tokio::fs::remove_file(&temp).await;
        return Err(output_error(program, &output));
    }
    tokio::fs::rename(&temp, path)
        .await
        .map_err(|error| format!("写入裁剪后截图失败: {error}"))?;
    let bytes = tokio::fs::read(path)
        .await
        .map_err(|error| format!("读取裁剪后截图失败: {error}"))?;
    let (cropped_width, cropped_height) = png_dimensions(&bytes);
    Ok((
        cropped_width.unwrap_or(width),
        cropped_height.unwrap_or(height),
    ))
}

pub async fn screenshot_with_options(req: ScreenshotRequest<'_>) -> Result<Value, String> {
    let path = req.path;
    let target = WindowTarget {
        window_id: req.window_id,
        title: req.title,
        app: req.app,
    };
    let target_supplied = !target.is_empty();
    if let Some(backend) = stub_backend() {
        if let Some(parent) = path.parent() {
            let _ = tokio::fs::create_dir_all(parent).await;
        }
        let minimal_png: &[u8] = &[
            0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a, 0x00, 0x00, 0x00, 0x0d, 0x49, 0x48,
            0x44, 0x52, 0x00, 0x00, 0x00, 0x01, 0x00, 0x00, 0x00, 0x01, 0x08, 0x06, 0x00, 0x00,
            0x00, 0x1f, 0x15, 0xc4, 0x89, 0x00, 0x00, 0x00, 0x0a, 0x49, 0x44, 0x41, 0x54, 0x78,
            0x9c, 0x63, 0x00, 0x01, 0x00, 0x00, 0x05, 0x00, 0x01, 0x0d, 0x0a, 0x2d, 0xb4, 0x00,
            0x00, 0x00, 0x00, 0x49, 0x45, 0x4e, 0x44, 0xae, 0x42, 0x60, 0x82,
        ];
        let _ = tokio::fs::write(path, minimal_png).await;
        let origin = req
            .region
            .map(|(x, y, _, _)| (x, y))
            .unwrap_or((0, 0));
        let screenshot_id = register_screenshot(req.run_id, 1, 1, origin.0, origin.1);
        return Ok(json!({
            "ok": true,
            "backend": backend,
            "bytes": minimal_png.len(),
            "width": 1,
            "height": 1,
            "path": path.to_string_lossy(),
            "screenshotId": screenshot_id,
            "origin": {"x": origin.0, "y": origin.1},
            "coordinateSpace": "screenshot",
            "targeted": target_supplied,
        }));
    }
    if let Some(result) = computer_adapter_call(
        "screenshot",
        json!({
            "path": path.to_string_lossy(),
            "windowId": req.window_id,
            "title": req.title,
            "app": req.app,
            "region": req.region.map(|(x, y, width, height)| {
                json!({"x": x, "y": y, "width": width, "height": height})
            }),
        }),
        Duration::from_secs(20),
    )
    .await?
    {
        let width = result.get("width").and_then(Value::as_u64).unwrap_or(0) as u32;
        let height = result.get("height").and_then(Value::as_u64).unwrap_or(0) as u32;
        let origin_x = result
            .pointer("/origin/x")
            .and_then(Value::as_i64)
            .or_else(|| req.region.map(|(x, _, _, _)| x))
            .unwrap_or(0);
        let origin_y = result
            .pointer("/origin/y")
            .and_then(Value::as_i64)
            .or_else(|| req.region.map(|(_, y, _, _)| y))
            .unwrap_or(0);
        let screenshot_id = result
            .get("screenshotId")
            .and_then(Value::as_str)
            .map(str::to_string)
            .unwrap_or_else(|| register_screenshot(req.run_id, width, height, origin_x, origin_y));
        let mut value = result;
        if let Some(object) = value.as_object_mut() {
            object.insert("screenshotId".into(), json!(screenshot_id));
            object
                .entry("origin".to_string())
                .or_insert_with(|| json!({"x": origin_x, "y": origin_y}));
            object.insert("coordinateSpace".into(), json!("screenshot"));
        }
        return Ok(value);
    }
    let platform = platform::current();
    if let Some(parent) = path.parent() {
        tokio::fs::create_dir_all(parent)
            .await
            .map_err(|error| format!("无法创建截图目录: {error}"))?;
    }
    if target_supplied && platform != PlatformKind::Linux {
        return Err("指定窗口截图需要配置 BOT_LAUNCHER_COMPUTER_ADAPTER_CMD 桌面适配器".into());
    }
    let mut origin = (0i64, 0i64);
    let mut window_json: Option<Value> = None;
    let backend: String;
    if platform == PlatformKind::MacOs {
        let program = platform::find_executable("screencapture")
            .map(|value| value.to_string_lossy().to_string())
            .unwrap_or_else(|| "/usr/sbin/screencapture".to_string());
        let args = vec!["-x".to_string(), path.to_string_lossy().to_string()];
        let output = run_command(&program, &args, Duration::from_secs(15)).await?;
        if !output.status.success() {
            return Err(output_error(&program, &output));
        }
        backend = "macos".into();
    } else if platform == PlatformKind::Windows {
        let script = windows_screenshot_script(path);
        let args = vec![
            "-NoProfile".to_string(),
            "-NonInteractive".to_string(),
            "-Command".to_string(),
            script,
        ];
        let output = run_command("powershell.exe", &args, Duration::from_secs(20)).await?;
        if !output.status.success() {
            return Err(output_error("powershell.exe", &output));
        }
        backend = "windows".into();
    } else if platform == PlatformKind::Linux
        && std::env::var("DISPLAY")
            .map(|value| value.trim().is_empty())
            .unwrap_or(true)
        && std::env::var("WAYLAND_DISPLAY")
            .map(|value| !value.trim().is_empty())
            .unwrap_or(false)
    {
        if !platform::command_exists("grim") {
            return Err(
                "Wayland 截图需要安装 grim，或配置 BOT_LAUNCHER_COMPUTER_ADAPTER_CMD 桌面适配器"
                    .to_string(),
            );
        }
        let args = vec![path.to_string_lossy().to_string()];
        let output = run_command("grim", &args, Duration::from_secs(15)).await?;
        if !output.status.success() {
            return Err(output_error("grim", &output));
        }
        backend = "wayland".into();
    } else {
        require_display()?;
        if target_supplied {
            let Some(info) = resolve_window_target(target).await? else {
                return Err("未找到目标窗口".into());
            };
            let args = vec![
                "-window".to_string(),
                info.id.clone(),
                path.to_string_lossy().to_string(),
            ];
            let output = run_command("import", &args, Duration::from_secs(15)).await?;
            if !output.status.success() {
                return Err(output_error("import", &output));
            }
            origin = (info.x, info.y);
            window_json = Some(info.to_json());
        } else {
            let args = vec![
                "-window".to_string(),
                "root".to_string(),
                path.to_string_lossy().to_string(),
            ];
            let output = run_command("import", &args, Duration::from_secs(15)).await?;
            if !output.status.success() {
                return Err(output_error("import", &output));
            }
        }
        backend = "x11".into();
    }
    let initial_bytes = tokio::fs::read(path)
        .await
        .map_err(|error| format!("读取截图文件失败: {error}"))?;
    let (initial_width, initial_height) = png_dimensions(&initial_bytes);
    let mut width = initial_width;
    let mut height = initial_height;
    if let Some(region) = req.region {
        let (cropped_width, cropped_height) = crop_screenshot_file(
            path,
            region,
            initial_width.unwrap_or(0),
            initial_height.unwrap_or(0),
        )
        .await?;
        width = Some(cropped_width);
        height = Some(cropped_height);
        origin.0 += region.0;
        origin.1 += region.1;
    }
    let bytes = tokio::fs::read(path)
        .await
        .map_err(|error| format!("读取截图文件失败: {error}"))?;
    let screenshot_id = register_screenshot(
        req.run_id,
        width.unwrap_or(0),
        height.unwrap_or(0),
        origin.0,
        origin.1,
    );
    let mut value = json!({
        "ok": true,
        "backend": backend,
        "bytes": bytes.len(),
        "width": width,
        "height": height,
        "path": path.to_string_lossy(),
        "screenshotId": screenshot_id,
        "origin": {"x": origin.0, "y": origin.1},
        "coordinateSpace": "screenshot",
    });
    if let Some(window) = window_json {
        if let Some(object) = value.as_object_mut() {
            object.insert("window".into(), window);
        }
    }
    Ok(value)
}

fn png_dimensions(bytes: &[u8]) -> (Option<u32>, Option<u32>) {
    if bytes.len() >= 24 && &bytes[..8] == b"\x89PNG\r\n\x1a\n" {
        let width = u32::from_be_bytes([bytes[16], bytes[17], bytes[18], bytes[19]]);
        let height = u32::from_be_bytes([bytes[20], bytes[21], bytes[22], bytes[23]]);
        (Some(width), Some(height))
    } else {
        (None, None)
    }
}
