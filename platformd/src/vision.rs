//! Optional local vision detector bridge for desktop automation.
//!
//! The platform stays memory-light and does not link an ML runtime. A local
//! detector process (YOLO / RF-DETR / OmniParser-style wrapper) is invoked on
//! demand via `PIBOT_VISION_DETECTOR_CMD`:
//!
//! stdin  JSON: { protocolVersion, imagePath, width, height, minConfidence, maxItems }
//! stdout JSON: { detections: [...], model?, imageWidth?, imageHeight?, normalized?, ocrText? }
//!
//! Boxes are returned to the model as text (the read-only agent-sidecar MCP
//! bridge is text-only), with screenshot-relative coordinates and IDs so the
//! model can call `pointer` with the screenshotId.

use serde_json::{json, Value};
use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{Mutex as StdMutex, OnceLock};
use std::time::{Duration, Instant};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::process::{Child, ChildStdin, ChildStdout};
use tokio::sync::Mutex as AsyncMutex;

pub const PROTOCOL_VERSION: u32 = 1;

static WORKER_SLOT: OnceLock<AsyncMutex<Option<VisionWorker>>> = OnceLock::new();
static WORKER_RUNNING: AtomicBool = AtomicBool::new(false);
static WORKER_PID: AtomicU32 = AtomicU32::new(0);
static LAST_DETECTOR: OnceLock<StdMutex<Option<Value>>> = OnceLock::new();
static RUNTIME_COMMAND: OnceLock<StdMutex<Option<Vec<String>>>> = OnceLock::new();
static RUNTIME_META: OnceLock<StdMutex<Option<Value>>> = OnceLock::new();

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DetectorMode {
    Once,
    Worker,
}

impl DetectorMode {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Once => "once",
            Self::Worker => "worker",
        }
    }
}

struct VisionWorker {
    pid: u32,
    child: Child,
    stdin: Option<ChildStdin>,
    stdout: BufReader<ChildStdout>,
    last_used: Instant,
}

#[derive(Clone, Debug)]
pub struct VisionError {
    pub code: &'static str,
    pub message: String,
    pub retryable: bool,
}

impl VisionError {
    fn new(code: &'static str, message: impl Into<String>, retryable: bool) -> Self {
        Self {
            code,
            message: message.into(),
            retryable,
        }
    }
}

fn runtime_command() -> Option<Vec<String>> {
    RUNTIME_COMMAND
        .get_or_init(|| StdMutex::new(None))
        .lock()
        .ok()
        .and_then(|guard| guard.clone())
}

pub fn runtime_status() -> Value {
    RUNTIME_META
        .get_or_init(|| StdMutex::new(None))
        .lock()
        .ok()
        .and_then(|guard| guard.clone())
        .unwrap_or(Value::Null)
}

pub fn set_runtime_command(tokens: Option<Vec<String>>, meta: Value) -> bool {
    let mut changed = false;
    if let Ok(mut guard) = RUNTIME_COMMAND
        .get_or_init(|| StdMutex::new(None))
        .lock()
    {
        if *guard != tokens {
            *guard = tokens;
            changed = true;
        }
    }
    if let Ok(mut guard) = RUNTIME_META.get_or_init(|| StdMutex::new(None)).lock() {
        *guard = Some(meta);
    }
    changed
}

pub fn detector_command() -> Option<Vec<String>> {
    if let Ok(raw) = std::env::var("PIBOT_VISION_DETECTOR_CMD") {
        let trimmed = raw.trim();
        if !trimmed.is_empty() {
            if let Some(tokens) = crate::platform::split_command_line(trimmed).ok() {
                if !tokens.is_empty() {
                    return Some(tokens);
                }
            }
        }
    }
    runtime_command()
}

pub fn is_configured() -> bool {
    detector_command().is_some()
}

pub fn timeout_duration() -> Duration {
    let seconds = std::env::var("PIBOT_VISION_TIMEOUT_SECS")
        .ok()
        .and_then(|raw| raw.trim().parse::<u64>().ok())
        .unwrap_or(20)
        .clamp(1, 120);
    Duration::from_secs(seconds)
}

pub fn worker_idle_duration() -> Duration {
    let seconds = std::env::var("PIBOT_VISION_WORKER_IDLE_SECS")
        .ok()
        .and_then(|raw| raw.trim().parse::<u64>().ok())
        .unwrap_or(60)
        .clamp(1, 3600);
    Duration::from_secs(seconds)
}

pub fn detector_mode() -> Result<DetectorMode, VisionError> {
    let raw = std::env::var("PIBOT_VISION_DETECTOR_MODE").unwrap_or_default();
    if raw.trim().is_empty() && runtime_command().is_some() {
        return Ok(DetectorMode::Worker);
    }
    match raw.trim().to_ascii_lowercase().as_str() {
        "" | "once" | "one-shot" | "oneshot" => Ok(DetectorMode::Once),
        "worker" | "persistent" | "stdio" => Ok(DetectorMode::Worker),
        other => Err(VisionError::new(
            "VISION_CONFIG_INVALID",
            format!("PIBOT_VISION_DETECTOR_MODE 只支持 once / worker（当前 {other}）"),
            false,
        )),
    }
}

fn last_detector_json() -> Value {
    LAST_DETECTOR
        .get_or_init(|| StdMutex::new(None))
        .lock()
        .ok()
        .and_then(|guard| guard.clone())
        .unwrap_or(Value::Null)
}

fn record_detector_metadata(result: &Value) {
    let mut metadata = serde_json::Map::new();
    for key in ["model", "version", "modelHash", "backend", "device"] {
        if let Some(value) = result.get(key).filter(|value| !value.is_null()) {
            metadata.insert(key.to_string(), value.clone());
        }
    }
    if metadata.is_empty() {
        return;
    }
    if let Ok(mut guard) = LAST_DETECTOR
        .get_or_init(|| StdMutex::new(None))
        .lock()
    {
        *guard = Some(Value::Object(metadata));
    }
}

pub fn status_json() -> Value {
    let mode = detector_mode();
    let pid = WORKER_PID.load(Ordering::SeqCst);
    let env_configured = std::env::var("PIBOT_VISION_DETECTOR_CMD")
        .map(|value| !value.trim().is_empty())
        .unwrap_or(false);
    let managed = runtime_command().is_some();
    let source = if env_configured {
        "env"
    } else if managed {
        "settings"
    } else {
        "none"
    };
    json!({
        "protocolVersion": PROTOCOL_VERSION,
        "configured": is_configured(),
        "source": source,
        "runtime": runtime_status(),
        "env": "PIBOT_VISION_DETECTOR_CMD",
        "mode": mode.as_ref().map(|value| value.as_str()).unwrap_or("invalid"),
        "modeEnv": "PIBOT_VISION_DETECTOR_MODE",
        "modeError": mode.err().map(|error| error.message),
        "timeoutSeconds": timeout_duration().as_secs(),
        "idleTimeoutSeconds": worker_idle_duration().as_secs(),
        "workerRunning": WORKER_RUNNING.load(Ordering::SeqCst),
        "workerPid": if pid == 0 { Value::Null } else { json!(pid) },
        "lastDetector": last_detector_json(),
        "outputMode": "text-detections",
    })
}

fn process_detector_output(
    stdout: &str,
    width: u32,
    height: u32,
    min_confidence: f64,
    max_items: usize,
) -> Result<Value, VisionError> {
    let Some(parsed) = parse_detector_json(stdout) else {
        return Err(VisionError::new(
            "VISION_DETECTOR_INVALID",
            "视觉检测器未返回合法 JSON",
            false,
        ));
    };
    if parsed.get("ok").and_then(Value::as_bool) == Some(false) {
        let message = parsed
            .get("error")
            .and_then(|value| {
                value
                    .as_str()
                    .or_else(|| value.get("message").and_then(Value::as_str))
            })
            .or_else(|| parsed.get("message").and_then(Value::as_str))
            .unwrap_or("视觉检测器返回失败");
        return Err(VisionError::new(
            "VISION_DETECTOR_FAILED",
            truncate_chars(message, 300),
            false,
        ));
    }
    let normalized =
        normalize_output(&parsed, width, height, min_confidence, max_items).ok_or_else(|| {
            VisionError::new(
                "VISION_DETECTOR_INVALID",
                "视觉检测器输出缺少 detections 数组",
                false,
            )
        })?;
    record_detector_metadata(&normalized);
    Ok(normalized)
}

pub async fn detect(
    image_path: &Path,
    width: u32,
    height: u32,
    min_confidence: f64,
    max_items: usize,
) -> Result<Value, VisionError> {
    let Some(tokens) = detector_command() else {
        return Err(VisionError::new(
            "VISION_NOT_CONFIGURED",
            "未配置本地视觉检测器：请在设置启用本地视觉模型并安装模型，或设置 PIBOT_VISION_DETECTOR_CMD（协议见 README；stdin JSON → stdout JSON）",
            false,
        ));
    };
    let mode = detector_mode()?;
    let request = json!({
        "protocolVersion": PROTOCOL_VERSION,
        "imagePath": image_path.to_string_lossy(),
        "width": width,
        "height": height,
        "minConfidence": min_confidence,
        "maxItems": max_items,
    });
    match mode {
        DetectorMode::Once => {
            detect_once(&tokens, &request, width, height, min_confidence, max_items).await
        }
        DetectorMode::Worker => {
            detect_worker(&tokens, &request, width, height, min_confidence, max_items).await
        }
    }
}

async fn detect_once(
    tokens: &[String],
    request: &Value,
    width: u32,
    height: u32,
    min_confidence: f64,
    max_items: usize,
) -> Result<Value, VisionError> {
    let mut command = tokio::process::Command::new(&tokens[0]);
    command
        .args(&tokens[1..])
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .kill_on_drop(true);
    let mut child = command.spawn().map_err(|error| {
        VisionError::new(
            "VISION_DETECTOR_FAILED",
            format!("无法启动视觉检测器 {}: {error}", tokens[0]),
            false,
        )
    })?;
    if let Some(mut stdin) = child.stdin.take() {
        let bytes = serde_json::to_vec(request).map_err(|error| {
            VisionError::new(
                "VISION_DETECTOR_FAILED",
                format!("序列化检测请求失败: {error}"),
                false,
            )
        })?;
        let _ = stdin.write_all(&bytes).await;
        let _ = stdin.shutdown().await;
    }
    let output = tokio::time::timeout(timeout_duration(), child.wait_with_output())
        .await
        .map_err(|_| {
            VisionError::new("VISION_DETECTOR_TIMEOUT", "视觉检测器执行超时", true)
        })?
        .map_err(|error| {
            VisionError::new(
                "VISION_DETECTOR_FAILED",
                format!("等待视觉检测器失败: {error}"),
                true,
            )
        })?;
    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        let message = stderr.trim();
        return Err(VisionError::new(
            "VISION_DETECTOR_FAILED",
            if message.is_empty() {
                format!("视觉检测器退出码 {:?}", output.status.code())
            } else {
                format!("视觉检测器失败: {}", truncate_chars(message, 300))
            },
            false,
        ));
    }
    let stdout = String::from_utf8_lossy(&output.stdout);
    process_detector_output(&stdout, width, height, min_confidence, max_items)
}

fn worker_slot() -> &'static AsyncMutex<Option<VisionWorker>> {
    WORKER_SLOT.get_or_init(|| AsyncMutex::new(None))
}

async fn spawn_worker(tokens: &[String]) -> Result<VisionWorker, VisionError> {
    let mut command = tokio::process::Command::new(&tokens[0]);
    command
        .args(&tokens[1..])
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::inherit())
        .kill_on_drop(true);
    let mut child = command.spawn().map_err(|error| {
        VisionError::new(
            "VISION_DETECTOR_FAILED",
            format!("无法启动视觉检测 worker {}: {error}", tokens[0]),
            false,
        )
    })?;
    let pid = child.id().unwrap_or(0);
    let stdin = child.stdin.take().ok_or_else(|| {
        VisionError::new("VISION_DETECTOR_FAILED", "视觉检测 worker 缺少 stdin 管道", false)
    })?;
    let stdout = child.stdout.take().ok_or_else(|| {
        VisionError::new("VISION_DETECTOR_FAILED", "视觉检测 worker 缺少 stdout 管道", false)
    })?;
    WORKER_PID.store(pid, Ordering::SeqCst);
    WORKER_RUNNING.store(true, Ordering::SeqCst);
    Ok(VisionWorker {
        pid,
        child,
        stdin: Some(stdin),
        stdout: BufReader::new(stdout),
        last_used: Instant::now(),
    })
}

async fn terminate_worker(mut worker: VisionWorker) {
    drop(worker.stdin.take());
    match tokio::time::timeout(Duration::from_millis(200), worker.child.wait()).await {
        Ok(_) => {}
        Err(_) => {
            let _ = worker.child.kill().await;
        }
    }
    if WORKER_PID.load(Ordering::SeqCst) == worker.pid {
        WORKER_RUNNING.store(false, Ordering::SeqCst);
        WORKER_PID.store(0, Ordering::SeqCst);
    }
}

fn schedule_idle_cleanup() {
    let idle = worker_idle_duration();
    tokio::spawn(async move {
        tokio::time::sleep(idle).await;
        let slot = worker_slot();
        let mut guard = slot.lock().await;
        let expired = guard
            .as_ref()
            .map(|worker| worker.last_used.elapsed() >= idle)
            .unwrap_or(false);
        if expired {
            if let Some(worker) = guard.take() {
                terminate_worker(worker).await;
            }
        }
    });
}

async fn detect_worker(
    tokens: &[String],
    request: &Value,
    width: u32,
    height: u32,
    min_confidence: f64,
    max_items: usize,
) -> Result<Value, VisionError> {
    let mut line = serde_json::to_string(request).map_err(|error| {
        VisionError::new(
            "VISION_DETECTOR_FAILED",
            format!("序列化检测请求失败: {error}"),
            false,
        )
    })?;
    line.push('\n');
    let slot = worker_slot();
    let mut guard = slot.lock().await;
    let mut last_error: Option<VisionError> = None;
    for _ in 0..2 {
        if guard.is_none() {
            *guard = Some(spawn_worker(tokens).await?);
        }
        let outcome = {
            let worker = guard.as_mut().expect("worker initialized");
            let exchange = async {
                let Some(stdin) = worker.stdin.as_mut() else {
                    return Err(std::io::Error::new(
                        std::io::ErrorKind::BrokenPipe,
                        "worker stdin closed",
                    ));
                };
                stdin.write_all(line.as_bytes()).await?;
                stdin.flush().await?;
                let mut response = String::new();
                let read = worker.stdout.read_line(&mut response).await?;
                if read == 0 {
                    return Err(std::io::Error::new(
                        std::io::ErrorKind::UnexpectedEof,
                        "worker stdout closed",
                    ));
                }
                Ok::<String, std::io::Error>(response)
            };
            tokio::time::timeout(timeout_duration(), exchange).await
        };
        match outcome {
            Err(_) => {
                if let Some(worker) = guard.take() {
                    terminate_worker(worker).await;
                }
                return Err(VisionError::new(
                    "VISION_DETECTOR_TIMEOUT",
                    "视觉检测 worker 响应超时",
                    true,
                ));
            }
            Ok(Ok(response)) => match process_detector_output(
                &response,
                width,
                height,
                min_confidence,
                max_items,
            ) {
                Ok(result) => {
                    if let Some(worker) = guard.as_mut() {
                        worker.last_used = Instant::now();
                    }
                    drop(guard);
                    schedule_idle_cleanup();
                    return Ok(result);
                }
                Err(error) if error.code == "VISION_DETECTOR_INVALID" => {
                    if let Some(worker) = guard.take() {
                        terminate_worker(worker).await;
                    }
                    last_error = Some(error);
                    continue;
                }
                Err(error) => return Err(error),
            },
            Ok(Err(error)) => {
                if let Some(worker) = guard.take() {
                    terminate_worker(worker).await;
                }
                last_error = Some(VisionError::new(
                    "VISION_DETECTOR_FAILED",
                    format!("视觉检测 worker 通信失败: {error}"),
                    true,
                ));
                continue;
            }
        }
    }
    Err(last_error.unwrap_or_else(|| {
        VisionError::new("VISION_DETECTOR_FAILED", "视觉检测 worker 不可用", true)
    }))
}

pub async fn shutdown_worker() {
    let slot = worker_slot();
    let mut guard = slot.lock().await;
    if let Some(worker) = guard.take() {
        terminate_worker(worker).await;
    }
}

fn truncate_chars(text: &str, max_chars: usize) -> String {
    if text.chars().count() <= max_chars {
        return text.to_string();
    }
    let mut out: String = text.chars().take(max_chars).collect();
    out.push('…');
    out
}

fn parse_detector_json(stdout: &str) -> Option<Value> {
    let trimmed = stdout.trim();
    if let Ok(value) = serde_json::from_str::<Value>(trimmed) {
        return Some(value);
    }
    for line in trimmed.lines().rev() {
        let line = line.trim();
        if line.is_empty() {
            continue;
        }
        if let Ok(value) = serde_json::from_str::<Value>(line) {
            return Some(value);
        }
    }
    None
}

fn round2(value: f64) -> f64 {
    (value * 100.0).round() / 100.0
}

fn round4(value: f64) -> f64 {
    (value * 10_000.0).round() / 10_000.0
}

fn finite(value: Option<&Value>) -> Option<f64> {
    value.and_then(Value::as_f64).filter(|value| value.is_finite())
}

fn read_box(
    detection: &Value,
    default_normalized: bool,
    scale_x: f64,
    scale_y: f64,
) -> Option<(f64, f64, f64, f64, bool)> {
    let map = detection.as_object();
    let box_obj = map.and_then(|obj| obj.get("box").or_else(|| obj.get("bbox")));
    let normalized = box_obj
        .and_then(Value::as_object)
        .and_then(|obj| obj.get("normalized"))
        .and_then(Value::as_bool)
        .or_else(|| {
            map.and_then(|obj| obj.get("normalized"))
                .and_then(Value::as_bool)
        })
        .unwrap_or(default_normalized);
    let source = box_obj.unwrap_or(detection);
    let (x, y, w, h) = if let Some(arr) = source.as_array() {
        if arr.len() != 4 {
            return None;
        }
        let vals: Vec<f64> = arr.iter().filter_map(Value::as_f64).collect();
        if vals.len() != 4 || vals.iter().any(|value| !value.is_finite()) {
            return None;
        }
        (vals[0], vals[1], vals[2], vals[3])
    } else {
        let obj = source.as_object()?;
        if let (Some(x), Some(y), Some(w), Some(h)) = (
            finite(obj.get("x")),
            finite(obj.get("y")),
            finite(obj.get("width")).or_else(|| finite(obj.get("w"))),
            finite(obj.get("height")).or_else(|| finite(obj.get("h"))),
        ) {
            (x, y, w, h)
        } else if let (Some(x1), Some(y1), Some(x2), Some(y2)) = (
            finite(obj.get("x1")).or_else(|| finite(obj.get("left"))),
            finite(obj.get("y1")).or_else(|| finite(obj.get("top"))),
            finite(obj.get("x2")).or_else(|| finite(obj.get("right"))),
            finite(obj.get("y2"))
                .or_else(|| finite(obj.get("bottom"))),
        ) {
            (x1, y1, x2 - x1, y2 - y1)
        } else {
            return None;
        }
    };
    if w <= 0.0 || h <= 0.0 {
        return None;
    }
    let (x, y, w, h) = if normalized {
        (x, y, w, h)
    } else {
        (x * scale_x, y * scale_y, w * scale_x, h * scale_y)
    };
    Some((x, y, w, h, normalized))
}

/// Pure normalization of detector output into bounded, text-friendly
/// detections. Kept public for unit tests and adapter authors.
pub fn normalize_output(
    output: &Value,
    width: u32,
    height: u32,
    min_confidence: f64,
    max_items: usize,
) -> Option<Value> {
    let (raw_items, default_normalized) = if let Some(items) = output.get("detections").and_then(Value::as_array) {
        (
            items.clone(),
            output
                .get("normalized")
                .and_then(Value::as_bool)
                .unwrap_or(false),
        )
    } else if let Some(items) = output.as_array() {
        (items.clone(), false)
    } else {
        return None;
    };
    let image_width = output
        .get("imageWidth")
        .and_then(Value::as_f64)
        .filter(|value| *value > 0.0)
        .unwrap_or(width.max(1) as f64);
    let image_height = output
        .get("imageHeight")
        .and_then(Value::as_f64)
        .filter(|value| *value > 0.0)
        .unwrap_or(height.max(1) as f64);
    let scale_x = (width.max(1) as f64) / image_width;
    let scale_y = (height.max(1) as f64) / image_height;
    let width_f = width.max(1) as f64;
    let height_f = height.max(1) as f64;
    let max_items = max_items.clamp(1, 100);
    let total = raw_items.len();
    let mut detections = Vec::new();
    let mut truncated = false;
    for detection in raw_items {
        let Some((raw_x, raw_y, raw_w, raw_h, normalized)) =
            read_box(&detection, default_normalized, scale_x, scale_y)
        else {
            continue;
        };
        let (mut x1, mut y1, mut x2, mut y2) = if normalized {
            (raw_x * width_f, raw_y * height_f, (raw_x + raw_w) * width_f, (raw_y + raw_h) * height_f)
        } else {
            (raw_x, raw_y, raw_x + raw_w, raw_y + raw_h)
        };
        x1 = x1.clamp(0.0, width_f);
        y1 = y1.clamp(0.0, height_f);
        x2 = x2.clamp(0.0, width_f);
        y2 = y2.clamp(0.0, height_f);
        let box_width = x2 - x1;
        let box_height = y2 - y1;
        if box_width < 0.5 || box_height < 0.5 {
            continue;
        }
        let raw_confidence = detection
            .get("confidence")
            .or_else(|| detection.get("score"))
            .and_then(Value::as_f64)
            .filter(|value| value.is_finite())
            .unwrap_or(1.0);
        let confidence = if raw_confidence > 1.0 && raw_confidence <= 100.0 {
            raw_confidence / 100.0
        } else {
            raw_confidence.clamp(0.0, 1.0)
        };
        if confidence < min_confidence {
            continue;
        }
        if detections.len() >= max_items {
            truncated = true;
            continue;
        }
        let label = detection
            .get("label")
            .or_else(|| detection.get("class"))
            .or_else(|| detection.get("name"))
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|value| !value.is_empty())
            .map(|value| truncate_chars(value, 64))
            .unwrap_or_else(|| "object".into());
        let text = detection
            .get("text")
            .or_else(|| detection.get("ocrText"))
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|value| !value.is_empty())
            .map(|value| truncate_chars(value, 200));
        let role = detection
            .get("role")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|value| !value.is_empty())
            .map(|value| truncate_chars(value, 32));
        let clickable = detection
            .get("clickable")
            .and_then(Value::as_bool)
            .unwrap_or(true);
        let center_x = x1 + box_width / 2.0;
        let center_y = y1 + box_height / 2.0;
        let mut item = json!({
            "id": format!("det_{}", detections.len() + 1),
            "label": label,
            "confidence": round4(confidence),
            "box": {
                "x": round2(x1),
                "y": round2(y1),
                "width": round2(box_width),
                "height": round2(box_height),
            },
            "center": {"x": center_x.round() as i64, "y": center_y.round() as i64},
            "normalized": {
                "x": round4(x1 / width_f),
                "y": round4(y1 / height_f),
                "width": round4(box_width / width_f),
                "height": round4(box_height / height_f),
            },
            "clickable": clickable,
        });
        if let Some(text) = text {
            item["text"] = json!(text);
        }
        if let Some(role) = role {
            item["role"] = json!(role);
        }
        detections.push(item);
    }
    let mut result = json!({
        "protocolVersion": PROTOCOL_VERSION,
        "detections": detections,
        "detectionCount": detections.len(),
        "totalDetections": total,
        "truncated": truncated,
    });
    if let Some(model) = output
        .get("model")
        .or_else(|| output.get("detector"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|value| !value.is_empty())
    {
        result["model"] = json!(truncate_chars(model, 80));
    }
    if let Some(version) = output
        .get("version")
        .or_else(|| output.get("modelVersion"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|value| !value.is_empty())
    {
        result["version"] = json!(truncate_chars(version, 80));
    }
    if let Some(hash) = output
        .get("modelHash")
        .or_else(|| output.get("weightsHash"))
        .or_else(|| output.get("sha256"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|value| !value.is_empty())
    {
        result["modelHash"] = json!(truncate_chars(hash, 128));
    }
    if let Some(backend) = output
        .get("backend")
        .or_else(|| output.get("runtime"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|value| !value.is_empty())
    {
        result["backend"] = json!(truncate_chars(backend, 80));
    }
    if let Some(device) = output
        .get("device")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|value| !value.is_empty())
    {
        result["device"] = json!(truncate_chars(device, 40));
    }
    if let Some(text) = output
        .get("ocrText")
        .or_else(|| output.get("fullText"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|value| !value.is_empty())
    {
        result["fullText"] = json!(truncate_chars(text, 8000));
    }
    Some(result)
}

#[cfg(test)]
mod tests {
    use super::normalize_output;
    use serde_json::json;

    #[test]
    fn normalizes_yolo_and_rf_detr_boxes_with_filtering() {
        let output = json!({
            "model": "ui-detector-v1",
            "version": "1.2.3",
            "modelHash": "sha256:abc123",
            "backend": "onnxruntime",
            "device": "cpu",
            "normalized": false,
            "imageWidth": 1000,
            "imageHeight": 500,
            "ocrText": "Save file",
            "detections": [
                {"box": {"x": 100, "y": 50, "width": 200, "height": 100}, "label": "button", "confidence": 0.9, "text": "Save"},
                {"x1": 500, "y1": 100, "x2": 700, "y2": 200, "label": "input", "confidence": 40},
                {"box": [10, 20, 30, 40], "label": "icon", "confidence": 0.2},
                {"box": {"x": 999, "y": 499, "width": 50, "height": 50}, "label": "clip", "confidence": 0.8},
                {"box": {"x": 999.9, "y": 499.9, "width": 0.1, "height": 0.1}, "label": "tiny", "confidence": 0.8},
                {"box": "bad", "label": "ignored", "confidence": 0.9}
            ]
        });
        let result = normalize_output(&output, 800, 400, 0.3, 10).expect("normalized");
        assert_eq!(result["detectionCount"], 3, "{result}");
        assert_eq!(result["totalDetections"], 6);
        assert_eq!(result["truncated"], false);
        assert_eq!(result["model"], "ui-detector-v1");
        assert_eq!(result["version"], "1.2.3");
        assert_eq!(result["modelHash"], "sha256:abc123");
        assert_eq!(result["backend"], "onnxruntime");
        assert_eq!(result["device"], "cpu");
        assert_eq!(result["fullText"], "Save file");
        let first = &result["detections"][0];
        assert_eq!(first["id"], "det_1");
        assert_eq!(first["label"], "button");
        assert_eq!(first["box"]["x"], 80.0);
        assert_eq!(first["box"]["width"], 160.0);
        assert_eq!(first["center"]["x"], 160);
        assert_eq!(first["text"], "Save");
        assert_eq!(first["clickable"], true);
        let second = &result["detections"][1];
        assert_eq!(second["confidence"], 0.4);
        assert!(second.get("role").is_none());
        assert_eq!(second["box"]["x"], 400.0);
        // Clipped to 800x400 and tiny box dropped.
        assert_eq!(result["detections"][2]["box"]["x"], 799.2);
        assert_eq!(result["detections"][2]["box"]["width"], 0.8);

        let limited = normalize_output(&output, 800, 400, 0.0, 1).expect("limited");
        assert_eq!(limited["detectionCount"], 1);
        assert_eq!(limited["truncated"], true);

        let normalized = normalize_output(
            &json!({
                "normalized": true,
                "detections": [{"box": {"x": 0.25, "y": 0.5, "width": 0.5, "height": 0.25}, "label": "icon"}]
            }),
            800,
            400,
            0.0,
            10,
        )
        .expect("normalized boxes");
        assert_eq!(normalized["detections"][0]["box"]["x"], 200.0);
        assert_eq!(normalized["detections"][0]["box"]["y"], 200.0);
        assert_eq!(normalized["detections"][0]["box"]["width"], 400.0);
        assert_eq!(normalized["detections"][0]["box"]["height"], 100.0);
        assert_eq!(normalized["detections"][0]["confidence"], 1.0);

        let array_form = normalize_output(
            &json!([{"box": [10, 20, 30, 40], "label": "icon", "confidence": 70}]),
            100,
            100,
            0.0,
            10,
        )
        .expect("array output");
        assert_eq!(array_form["detections"][0]["box"]["x"], 10.0);
        assert_eq!(array_form["detections"][0]["confidence"], 0.7);
        assert!(normalize_output(&json!({"foo": 1}), 10, 10, 0.0, 10).is_none());
    }
}
