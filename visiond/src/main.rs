//! Optional Rust ONNX vision worker for Bot Launcher.
//!
//! Implements the same stdio JSON/JSONL detector protocol as
//! `platformd/src/vision.rs` without Python or a Python ML runtime:
//!
//! request  line: {protocolVersion, imagePath, width, height, minConfidence, maxItems}
//! response line: {model, version, modelHash, backend, device, imageWidth, imageHeight, detections}
//!
//! The binary loads one ONNX model and serves all stdin lines (works for both
//! `once` and `worker` modes). YOLOv8/YOLO11-style detector heads are supported:
//! input `[1,3,S,S]`, output `[1,4+C,N]` or `[1,N,4+C]`.

mod ocr;
mod rfdetr;

use image::imageops::FilterType;
use image::GenericImageView;
use ort::environment::Environment;
use ort::session::builder::GraphOptimizationLevel;
use ort::session::Session;
use ort::value::Tensor;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::io::{self, BufRead, Write};
use std::path::{Path, PathBuf};

use ocr::{OcrLine, OcrSession};
use rfdetr::RfDetrSession;

const PROTOCOL_VERSION: u32 = 1;

#[derive(Clone, Debug)]
struct Config {
    model: Option<PathBuf>,
    labels: Vec<String>,
    backend: String,
    model_config: Option<PathBuf>,
    aux_model: Option<PathBuf>,
    aux_labels: Vec<String>,
    aux_confidence: f32,
    aux_input_size: u32,
    ocr_det: Option<PathBuf>,
    ocr_rec: Option<PathBuf>,
    ocr_dict: Option<PathBuf>,
    input_size: Option<u32>,
    confidence: f32,
    iou: f32,
    threads: usize,
    model_name: String,
    model_version: String,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct DetectRequest {
    #[serde(default)]
    protocol_version: Option<u32>,
    image_path: String,
    #[serde(default)]
    min_confidence: Option<f64>,
    #[serde(default)]
    max_items: Option<usize>,
}

#[derive(Clone, Debug)]
struct Candidate {
    x1: f32,
    y1: f32,
    x2: f32,
    y2: f32,
    score: f32,
    class_id: usize,
    label: String,
}

#[derive(Serialize)]
struct OutputDetections {
    model: String,
    version: String,
    #[serde(rename = "modelHash")]
    model_hash: String,
    backend: &'static str,
    device: &'static str,
    #[serde(rename = "imageWidth")]
    image_width: u32,
    #[serde(rename = "imageHeight")]
    image_height: u32,
    #[serde(rename = "ocrText", skip_serializing_if = "Option::is_none")]
    ocr_text: Option<String>,
    detections: Vec<Value>,
}

#[derive(Clone)]
struct DetOut {
    x1: f32,
    y1: f32,
    x2: f32,
    y2: f32,
    score: f32,
    label: String,
    text: Option<String>,
}

fn usage() -> &'static str {
    "bot-launcher-visiond [--model <model.onnx>] [--backend auto|yolo|rfdetr]\n\
     \x20 [--labels <labels.txt>] [--config <rfdetr-config.json>]\n\
     \x20 [--aux-model <extra.onnx> [--aux-labels <txt>] [--aux-confidence 0.2] [--aux-input-size 640]]\n\
     \x20 [--input-size 640|384] [--confidence 0.25] [--iou 0.45] [--threads 2]\n\
     \x20 [--ocr-det <det.onnx> --ocr-rec <rec.onnx> --ocr-dict <keys.txt>]\n\
     \x20 [--model-name <name>] [--model-version <version>]\n\
     Reads detector request JSON per stdin line, writes response JSON per stdout line."
}

fn parse_args() -> Result<Config, String> {
    let mut args = std::env::args().skip(1);
    let mut model: Option<PathBuf> = None;
    let mut labels_path: Option<PathBuf> = None;
    let mut backend = "auto".to_string();
    let mut model_config: Option<PathBuf> = None;
    let mut aux_model: Option<PathBuf> = None;
    let mut aux_labels_path: Option<PathBuf> = None;
    let mut aux_confidence: Option<f32> = None;
    let mut aux_input_size: Option<u32> = None;
    let mut ocr_det: Option<PathBuf> = None;
    let mut ocr_rec: Option<PathBuf> = None;
    let mut ocr_dict: Option<PathBuf> = None;
    let mut input_size: Option<u32> = None;
    let mut confidence: f32 = 0.25;
    let mut iou: f32 = 0.45;
    let mut threads: usize = 2;
    let mut model_name: Option<String> = None;
    let mut model_version = "1".to_string();
    while let Some(arg) = args.next() {
        let mut value = |name: &str| -> Result<String, String> {
            args.next()
                .ok_or_else(|| format!("{name} 缺少参数值；\n{}", usage()))
        };
        match arg.as_str() {
            "--help" | "-h" => {
                println!("{}", usage());
                std::process::exit(0);
            }
            "--model" => model = Some(PathBuf::from(value("--model")?)),
            "--labels" => labels_path = Some(PathBuf::from(value("--labels")?)),
            "--backend" => backend = value("--backend")?,
            "--config" => model_config = Some(PathBuf::from(value("--config")?)),
            "--aux-model" => aux_model = Some(PathBuf::from(value("--aux-model")?)),
            "--aux-labels" => aux_labels_path = Some(PathBuf::from(value("--aux-labels")?)),
            "--aux-confidence" => {
                aux_confidence = Some(
                    value("--aux-confidence")?
                        .parse()
                        .map_err(|_| "--aux-confidence 必须是数字".to_string())?,
                )
            }
            "--aux-input-size" => {
                aux_input_size = Some(
                    value("--aux-input-size")?
                        .parse()
                        .map_err(|_| "--aux-input-size 必须是正整数".to_string())?,
                )
            }
            "--ocr-det" => ocr_det = Some(PathBuf::from(value("--ocr-det")?)),
            "--ocr-rec" => ocr_rec = Some(PathBuf::from(value("--ocr-rec")?)),
            "--ocr-dict" => ocr_dict = Some(PathBuf::from(value("--ocr-dict")?)),
            "--input-size" => {
                input_size = Some(
                    value("--input-size")?
                        .parse()
                        .map_err(|_| "--input-size 必须是正整数".to_string())?,
                )
            }
            "--confidence" => {
                confidence = value("--confidence")?
                    .parse()
                    .map_err(|_| "--confidence 必须是数字".to_string())?
            }
            "--iou" => {
                iou = value("--iou")?
                    .parse()
                    .map_err(|_| "--iou 必须是数字".to_string())?
            }
            "--threads" => {
                threads = value("--threads")?
                    .parse()
                    .map_err(|_| "--threads 必须是正整数".to_string())?
            }
            "--model-name" => model_name = Some(value("--model-name")?),
            "--model-version" => model_version = value("--model-version")?,
            other => return Err(format!("未知参数 {other}；\n{}", usage())),
        }
    }
    let ocr_requested = ocr_det.is_some() || ocr_rec.is_some() || ocr_dict.is_some();
    if ocr_requested && (ocr_det.is_none() || ocr_rec.is_none() || ocr_dict.is_none()) {
        return Err("OCR 需要同时提供 --ocr-det、--ocr-rec 与 --ocr-dict".to_string());
    }
    if model.is_none() && !ocr_requested {
        return Err(format!("至少需要 --model 或 OCR 三件套；\n{}", usage()));
    }
    let backend = backend.trim().to_ascii_lowercase();
    if !matches!(backend.as_str(), "auto" | "yolo" | "rfdetr") {
        return Err("--backend 只支持 auto / yolo / rfdetr".to_string());
    }
    if let Some(size) = input_size {
        if !(64..=2048).contains(&size) || size % 32 != 0 {
            return Err(format!("--input-size 需在 64–2048 且为 32 的倍数（当前 {size}）"));
        }
    }
    if !(0.0..=1.0).contains(&confidence) || !(0.0..=1.0).contains(&iou) {
        return Err("--confidence / --iou 必须在 0–1 之间".to_string());
    }
    if threads == 0 || threads > 64 {
        return Err("--threads 需在 1–64 之间".to_string());
    }
    if let Some(path) = &model_config {
        if !path.is_file() {
            return Err(format!("配置文件不存在: {}", path.display()));
        }
    }
    if let Some(model) = &model {
        if !model.is_file() {
            return Err(format!("模型文件不存在: {}", model.display()));
        }
    }
    if let Some(path) = &aux_model {
        if !path.is_file() {
            return Err(format!("辅助模型文件不存在: {}", path.display()));
        }
    }
    let aux_confidence = aux_confidence.unwrap_or(confidence);
    if !(0.0..=1.0).contains(&aux_confidence) {
        return Err("--aux-confidence 必须在 0–1 之间".to_string());
    }
    let aux_input_size = aux_input_size.unwrap_or(input_size.unwrap_or(640));
    if !(64..=2048).contains(&aux_input_size) || aux_input_size % 32 != 0 {
        return Err(format!(
            "--aux-input-size 需在 64–2048 且为 32 的倍数（当前 {aux_input_size}）"
        ));
    }
    let aux_labels = match aux_labels_path {
        Some(path) => {
            let text = std::fs::read_to_string(&path)
                .map_err(|error| format!("读取辅助标签文件 {} 失败: {error}", path.display()))?;
            text.lines()
                .map(|line| line.trim().to_string())
                .filter(|line| !line.is_empty())
                .collect()
        }
        None => Vec::new(),
    };
    for (label, path) in [("OCR 检测", &ocr_det), ("OCR 识别", &ocr_rec), ("OCR 字典", &ocr_dict)] {
        if let Some(path) = path {
            if !path.is_file() {
                return Err(format!("{label}文件不存在: {}", path.display()));
            }
        }
    }
    let labels = match labels_path {
        Some(path) => {
            let text = std::fs::read_to_string(&path)
                .map_err(|error| format!("读取标签文件 {} 失败: {error}", path.display()))?;
            text.lines()
                .map(|line| line.trim().to_string())
                .filter(|line| !line.is_empty())
                .collect()
        }
        None => Vec::new(),
    };
    let model_name = model_name.unwrap_or_else(|| {
        let yolo_name = model.as_ref().and_then(|path| path.file_stem()).map(|name| name.to_string_lossy().to_string());
        match (yolo_name, ocr_requested) {
            (Some(yolo), true) => format!("{yolo}+ppocrv4"),
            (Some(yolo), false) => yolo,
            (None, _) => "ppocrv4".into(),
        }
    });
    Ok(Config {
        model,
        labels,
        backend,
        model_config,
        aux_model,
        aux_labels,
        aux_confidence,
        aux_input_size,
        ocr_det,
        ocr_rec,
        ocr_dict,
        input_size,
        confidence,
        iou,
        threads,
        model_name,
        model_version,
    })
}

fn model_hash_paths(paths: &[&Path]) -> Result<String, String> {
    let mut hasher = Sha256::new();
    for path in paths {
        let bytes = std::fs::read(path)
            .map_err(|error| format!("读取模型 {} 失败: {error}", path.display()))?;
        hasher.update(&bytes);
    }
    Ok(format!("sha256:{:x}", hasher.finalize()))
}

struct YoloSession {
    session: Session,
    input_name: String,
    input_size: usize,
}

impl YoloSession {
    fn from_session(session: Session, input_size: usize) -> Result<Self, String> {
        let input_name = session
            .inputs()
            .first()
            .map(|input| input.name().to_string())
            .ok_or_else(|| "ONNX 模型没有输入张量".to_string())?;
        Ok(Self {
            session,
            input_name,
            input_size,
        })
    }

    fn detect(
        &mut self,
        config: &Config,
        image_path: &Path,
        min_confidence: f32,
        max_items: usize,
    ) -> Result<(Vec<Candidate>, u32, u32), String> {
        let image = image::open(image_path)
            .map_err(|error| format!("读取图片 {} 失败: {error}", image_path.display()))?;
        let (orig_w, orig_h) = image.dimensions();
        if orig_w == 0 || orig_h == 0 {
            return Err("图片尺寸为 0".to_string());
        }
        let rgb = image.to_rgb8();
        let size = self.input_size;
        let size_f = size as f32;
        let scale = (size_f / orig_w as f32).min(size_f / orig_h as f32);
        let resized_w = ((orig_w as f32 * scale).round() as u32).clamp(1, size as u32);
        let resized_h = ((orig_h as f32 * scale).round() as u32).clamp(1, size as u32);
        let pad_x = ((size as i32 - resized_w as i32) / 2).max(0) as usize;
        let pad_y = ((size as i32 - resized_h as i32) / 2).max(0) as usize;
        let resized = image::imageops::resize(&rgb, resized_w, resized_h, FilterType::Triangle);
        let plane = size * size;
        let fill = 114.0_f32 / 255.0;
        let mut input = vec![fill; 3 * plane];
        for y in 0..resized_h as usize {
            for x in 0..resized_w as usize {
                let pixel = resized.get_pixel(x as u32, y as u32);
                let index = (y + pad_y) * size + (x + pad_x);
                input[index] = pixel[0] as f32 / 255.0;
                input[plane + index] = pixel[1] as f32 / 255.0;
                input[2 * plane + index] = pixel[2] as f32 / 255.0;
            }
        }
        let tensor = Tensor::<f32>::from_array(([1_usize, 3, size, size], input))
            .map_err(|error| format!("创建输入张量失败: {error}"))?;
        let input_name = self.input_name.as_str();
        let outputs = self
            .session
            .run(ort::inputs![input_name => tensor])
            .map_err(|error| format!("ONNX 推理失败: {error}"))?;
        let output = &outputs[0];
        let (shape, values) = output
            .try_extract_tensor::<f32>()
            .map_err(|error| format!("提取 ONNX 输出失败: {error}"))?;
        let dims: Vec<usize> = shape
            .iter()
            .map(|&dimension| usize::try_from(dimension).unwrap_or(0))
            .collect();
        let (channels, count, strides) = decode_layout(&dims)?;
        if channels <= 4 {
            return Err(format!("输出通道数不足（channels={channels}）"));
        }
        let classes = channels - 4;
        if values.len() < channels * count {
            return Err(format!(
                "输出数据长度不足: {} < {}",
                values.len(),
                channels * count
            ));
        }
        let mut boxes_normalized = true;
        for index in 0..count {
            for channel in 0..4 {
                let value = values[channel * strides.channel + index * strides.item];
                if value.is_finite() && value.abs() > 2.0 {
                    boxes_normalized = false;
                }
            }
        }
        if std::env::var_os("BOT_LAUNCHER_VISION_DEBUG").is_some() {
            let mut max_class = 0.0_f32;
            let mut best_item = 0usize;
            let mut best_class = 0usize;
            for item in 0..count {
                for class_id in 0..classes {
                    let score = values
                        [(4 + class_id) * strides.channel + item * strides.item];
                    if score.is_finite() && score > max_class {
                        max_class = score;
                        best_item = item;
                        best_class = class_id;
                    }
                }
            }
            let sample_box = (
                values[best_item * strides.item],
                values[strides.channel + best_item * strides.item],
                values[2 * strides.channel + best_item * strides.item],
                values[3 * strides.channel + best_item * strides.item],
            );
            eprintln!(
                "[visiond] dims={dims:?} channels={channels} count={count} item_stride={} channel_stride={} boxes_normalized={boxes_normalized} max_class={max_class} best_item={best_item} best_class={best_class} box={sample_box:?} inputSize={}",
                strides.item, strides.channel, size,
            );
        }
        let box_scale = if boxes_normalized { size_f } else { 1.0 };
        let threshold = config.confidence.max(min_confidence);
        let mut candidates = Vec::new();
        for item in 0..count {
            let mut best_score = 0.0_f32;
            let mut best_class = 0_usize;
            for class_id in 0..classes {
                let score = values
                    [(4 + class_id) * strides.channel + item * strides.item];
                if score > best_score {
                    best_score = score;
                    best_class = class_id;
                }
            }
            if best_score < threshold || !best_score.is_finite() {
                continue;
            }
            let cx = values[item * strides.item] * box_scale;
            let cy = values[strides.channel + item * strides.item] * box_scale;
            let width = values[2 * strides.channel + item * strides.item] * box_scale;
            let height = values[3 * strides.channel + item * strides.item] * box_scale;
            if [cx, cy, width, height].iter().any(|value| !value.is_finite())
                || width <= 0.0
                || height <= 0.0
            {
                continue;
            }
            let x1 = ((cx - width / 2.0) - pad_x as f32) / scale;
            let y1 = ((cy - height / 2.0) - pad_y as f32) / scale;
            let x2 = ((cx + width / 2.0) - pad_x as f32) / scale;
            let y2 = ((cy + height / 2.0) - pad_y as f32) / scale;
            let x1 = x1.clamp(0.0, orig_w as f32);
            let y1 = y1.clamp(0.0, orig_h as f32);
            let x2 = x2.clamp(0.0, orig_w as f32);
            let y2 = y2.clamp(0.0, orig_h as f32);
            if x2 - x1 < 1.0 || y2 - y1 < 1.0 {
                continue;
            }
            let label = config
                .labels
                .get(best_class)
                .cloned()
                .unwrap_or_else(|| format!("class_{best_class}"));
            candidates.push(Candidate {
                x1,
                y1,
                x2,
                y2,
                score: best_score.clamp(0.0, 1.0),
                class_id: best_class,
                label,
            });
        }
        let kept = nms(candidates, config.iou, max_items);
        Ok((kept, orig_w, orig_h))
    }
}

struct Strides {
    /// Index step between anchor points (items).
    item: usize,
    /// Index step between output channels (x, y, w, h, classes...).
    channel: usize,
}

fn decode_layout(dims: &[usize]) -> Result<(usize, usize, Strides), String> {
    match dims {
        [1, a, b] | [a, b] => {
            if a <= b {
                // [1, 4+C, N]: channel-major (channels are contiguous rows).
                Ok((
                    *a,
                    *b,
                    Strides {
                        item: 1,
                        channel: *b,
                    },
                ))
            } else {
                // [1, N, 4+C]: item-major (each anchor is contiguous).
                Ok((
                    *b,
                    *a,
                    Strides {
                        item: *b,
                        channel: 1,
                    },
                ))
            }
        }
        _ => Err(format!("不支持的 YOLO 输出维度: {dims:?}")),
    }
}

fn iou(first: &Candidate, second: &Candidate) -> f32 {
    let inter_x1 = first.x1.max(second.x1);
    let inter_y1 = first.y1.max(second.y1);
    let inter_x2 = first.x2.min(second.x2);
    let inter_y2 = first.y2.min(second.y2);
    let inter_w = (inter_x2 - inter_x1).max(0.0);
    let inter_h = (inter_y2 - inter_y1).max(0.0);
    let inter = inter_w * inter_h;
    if inter <= 0.0 {
        return 0.0;
    }
    let area_first = (first.x2 - first.x1) * (first.y2 - first.y1);
    let area_second = (second.x2 - second.x1) * (second.y2 - second.y1);
    inter / (area_first + area_second - inter).max(f32::EPSILON)
}

fn nms(mut candidates: Vec<Candidate>, iou_threshold: f32, max_items: usize) -> Vec<Candidate> {
    candidates.sort_by(|left, right| {
        right
            .score
            .partial_cmp(&left.score)
            .unwrap_or(std::cmp::Ordering::Equal)
    });
    let mut kept: Vec<Candidate> = Vec::new();
    for candidate in candidates {
        if kept.len() >= max_items {
            break;
        }
        if kept.iter().any(|existing| {
            existing.class_id == candidate.class_id && iou(existing, &candidate) > iou_threshold
        }) {
            continue;
        }
        kept.push(candidate);
    }
    kept
}

fn round2(value: f32) -> f64 {
    ((value as f64) * 100.0).round() / 100.0
}

fn error_json(message: impl AsRef<str>) -> Value {
    json!({"ok": false, "error": message.as_ref()})
}

enum Detector {
    Yolo(YoloSession),
    RfDetr(RfDetrSession),
}

struct Engine {
    detector: Option<Detector>,
    aux_detector: Option<YoloSession>,
    ocr: Option<OcrSession>,
    model_hash: String,
}

fn build_session(
    environment: &Environment,
    path: &Path,
    threads: usize,
) -> Result<Session, String> {
    Session::builder(environment)
        .map_err(|error| format!("创建 ONNX session builder 失败: {error}"))?
        .with_optimization_level(GraphOptimizationLevel::All)
        .map_err(|error| format!("设置 ONNX 优化级别失败: {error}"))?
        .with_intra_threads(threads)
        .map_err(|error| format!("设置 ONNX 线程数失败: {error}"))?
        .commit_from_file(path)
        .map_err(|error| format!("加载 ONNX 模型 {} 失败: {error}", path.display()))
}

impl Engine {
    fn load(config: &Config) -> Result<Self, String> {
        let environment = ort::init()
            .with_name("bot-launcher-visiond")
            .build()
            .map_err(|error| format!("初始化 ONNX Runtime 失败: {error}"))?;
        let detector = if let Some(path) = config.model.as_deref() {
            let session = build_session(&environment, path, config.threads)?;
            let is_rfdetr = match config.backend.as_str() {
                "rfdetr" => true,
                "yolo" => false,
                _ => {
                    let names: Vec<&str> = session.outputs().iter().map(|o| o.name()).collect();
                    names.contains(&"pred_boxes") && names.contains(&"logits")
                }
            };
            let default_size = if is_rfdetr { 384 } else { 640 };
            let input_size = config.input_size.unwrap_or(default_size) as usize;
            if is_rfdetr {
                Some(Detector::RfDetr(RfDetrSession::from_session(
                    session,
                    input_size,
                    config.model_config.as_deref(),
                )?))
            } else {
                Some(Detector::Yolo(YoloSession::from_session(session, input_size)?))
            }
        } else {
            None
        };
        let aux_detector = match config.aux_model.as_deref() {
            Some(path) => {
                let session = build_session(&environment, path, config.threads)?;
                Some(YoloSession::from_session(session, config.aux_input_size as usize)?)
            }
            None => None,
        };
        let ocr = match (
            config.ocr_det.as_deref(),
            config.ocr_rec.as_deref(),
            config.ocr_dict.as_deref(),
        ) {
            (Some(det), Some(rec), Some(dict)) => Some(OcrSession::load(
                &environment,
                det,
                rec,
                dict,
                config.threads,
            )?),
            _ => None,
        };
        let mut paths: Vec<&Path> = Vec::new();
        if let Some(model) = config.model.as_deref() {
            paths.push(model);
        }
        if let Some(aux) = config.aux_model.as_deref() {
            paths.push(aux);
        }
        if let Some(det) = config.ocr_det.as_deref() {
            paths.push(det);
        }
        if let Some(rec) = config.ocr_rec.as_deref() {
            paths.push(rec);
        }
        let model_hash = model_hash_paths(&paths)?;
        Ok(Self {
            detector,
            aux_detector,
            ocr,
            model_hash,
        })
    }
}

fn text_matches_detection(line: &OcrLine, detection: &DetOut) -> bool {
    let cx = (line.x1 + line.x2) * 0.5;
    let cy = (line.y1 + line.y2) * 0.5;
    if cx >= detection.x1 && cx <= detection.x2 && cy >= detection.y1 && cy <= detection.y2 {
        return true;
    }
    let inter_x1 = line.x1.max(detection.x1);
    let inter_y1 = line.y1.max(detection.y1);
    let inter_x2 = line.x2.min(detection.x2);
    let inter_y2 = line.y2.min(detection.y2);
    let inter = (inter_x2 - inter_x1).max(0.0) * (inter_y2 - inter_y1).max(0.0);
    let line_area = ((line.x2 - line.x1) * (line.y2 - line.y1)).max(1.0);
    inter / line_area >= 0.35
}

fn handle_request(engine: &mut Engine, config: &Config, line: &str) -> Value {
    let request: DetectRequest = match serde_json::from_str(line) {
        Ok(request) => request,
        Err(error) => return error_json(format!("请求 JSON 非法: {error}")),
    };
    if let Some(version) = request.protocol_version {
        if version != PROTOCOL_VERSION {
            return error_json(format!(
                "协议版本不一致: 期望 {PROTOCOL_VERSION}，收到 {version}"
            ));
        }
    }
    let image_path = Path::new(&request.image_path);
    if request.image_path.trim().is_empty() || !image_path.is_file() {
        return error_json(format!("图片不存在: {}", request.image_path));
    }
    let min_confidence = request.min_confidence.unwrap_or(0.0).clamp(0.0, 1.0) as f32;
    let max_items = request.max_items.unwrap_or(40).clamp(1, 100);
    let mut detections: Vec<DetOut> = Vec::new();
    let mut width = 0_u32;
    let mut height = 0_u32;
    if let Some(detector) = engine.detector.as_mut() {
        let outcome = match detector {
            Detector::Yolo(yolo) => yolo.detect(config, image_path, min_confidence, max_items),
            Detector::RfDetr(rfdetr) => rfdetr.detect(
                image_path,
                min_confidence.max(config.confidence),
                config.iou,
                max_items,
            ),
        };
        match outcome {
            Ok((candidates, image_w, image_h)) => {
                width = image_w;
                height = image_h;
                detections.extend(candidates.into_iter().map(|item| DetOut {
                    x1: item.x1,
                    y1: item.y1,
                    x2: item.x2,
                    y2: item.y2,
                    score: item.score,
                    label: item.label,
                    text: None,
                }));
            }
            Err(error) => return error_json(error),
        }
    }
    if let Some(aux) = engine.aux_detector.as_mut() {
        let mut aux_config = config.clone();
        aux_config.labels = config.aux_labels.clone();
        aux_config.confidence = config.aux_confidence;
        match aux.detect(&aux_config, image_path, min_confidence, max_items) {
            Ok((candidates, image_w, image_h)) => {
                if width == 0 || height == 0 {
                    width = image_w;
                    height = image_h;
                }
                detections.extend(candidates.into_iter().map(|item| DetOut {
                    x1: item.x1,
                    y1: item.y1,
                    x2: item.x2,
                    y2: item.y2,
                    score: item.score,
                    label: item.label,
                    text: None,
                }));
            }
            Err(error) => return error_json(error),
        }
    }
    let mut ocr_lines: Vec<OcrLine> = Vec::new();
    if let Some(ocr) = engine.ocr.as_mut() {
        match ocr.recognize_image(image_path, max_items) {
            Ok(lines) => ocr_lines = lines,
            Err(error) => return error_json(error),
        }
    }
    if width == 0 || height == 0 {
        match image::image_dimensions(image_path) {
            Ok((image_w, image_h)) => {
                width = image_w;
                height = image_h;
            }
            Err(error) => return error_json(format!("读取图片尺寸失败: {error}")),
        }
    }
    for line in &ocr_lines {
        let mut best_match: Option<(usize, f32)> = None;
        for (index, detection) in detections.iter().enumerate() {
            if !text_matches_detection(line, detection) {
                continue;
            }
            let area = ((detection.x2 - detection.x1) * (detection.y2 - detection.y1)).max(1.0);
            if best_match
                .as_ref()
                .map(|(_, best_area)| area < *best_area)
                .unwrap_or(true)
            {
                best_match = Some((index, area));
            }
        }
        if let Some((index, _)) = best_match {
            let detection = &mut detections[index];
            match detection.text.as_mut() {
                Some(existing) => {
                    if existing != &line.text {
                        existing.push(' ');
                        existing.push_str(&line.text);
                    }
                }
                None => detection.text = Some(line.text.clone()),
            }
        } else {
            detections.push(DetOut {
                x1: line.x1,
                y1: line.y1,
                x2: line.x2,
                y2: line.y2,
                score: line.score,
                label: "text".into(),
                text: Some(line.text.clone()),
            });
        }
    }
    detections.truncate(max_items);
    let items: Vec<Value> = detections
        .iter()
        .map(|item| {
            let mut value = json!({
                "box": {
                    "x": round2(item.x1),
                    "y": round2(item.y1),
                    "width": round2(item.x2 - item.x1),
                    "height": round2(item.y2 - item.y1),
                },
                "label": item.label,
                "confidence": (item.score as f64 * 10_000.0).round() / 10_000.0,
            });
            if let Some(text) = &item.text {
                value["text"] = json!(text);
            }
            value
        })
        .collect();
    let ocr_text = if ocr_lines.is_empty() {
        None
    } else {
        Some(
            ocr_lines
                .iter()
                .map(|line| line.text.as_str())
                .collect::<Vec<_>>()
                .join("\n"),
        )
    };
    let output = OutputDetections {
        model: config.model_name.clone(),
        version: config.model_version.clone(),
        model_hash: engine.model_hash.clone(),
        backend: "onnxruntime",
        device: "cpu",
        image_width: width,
        image_height: height,
        ocr_text,
        detections: items,
    };
    serde_json::to_value(output).unwrap_or_else(|error| error_json(error.to_string()))
}

fn main() {
    let config = match parse_args() {
        Ok(config) => config,
        Err(error) => {
            eprintln!("{error}");
            std::process::exit(2);
        }
    };
    let mut engine = match Engine::load(&config) {
        Ok(engine) => engine,
        Err(error) => {
            println!("{}", error_json(error));
            let _ = io::stdout().flush();
            std::process::exit(1);
        }
    };
    let stdin = io::stdin();
    let mut stdout = io::stdout().lock();
    for line in stdin.lock().lines() {
        let line = match line {
            Ok(line) => line,
            Err(error) => {
                let _ = writeln!(stdout, "{}", error_json(format!("读取 stdin 失败: {error}")));
                let _ = stdout.flush();
                break;
            }
        };
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        let response = handle_request(&mut engine, &config, trimmed);
        if writeln!(stdout, "{response}").is_err() || stdout.flush().is_err() {
            break;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn decodes_both_yolo_layouts_and_nms() {
        let (channels, count, strides) = decode_layout(&[1, 6, 10]).expect("channels first");
        assert_eq!((channels, count), (6, 10));
        assert_eq!(strides.channel, 10);
        assert_eq!(strides.item, 1);
        let (channels, count, strides) = decode_layout(&[1, 10, 6]).expect("items first");
        assert_eq!((channels, count), (6, 10));
        assert_eq!(strides.channel, 1);
        assert_eq!(strides.item, 6);

        let candidates = vec![
            Candidate {
                x1: 0.0,
                y1: 0.0,
                x2: 100.0,
                y2: 100.0,
                score: 0.9,
                class_id: 0,
                label: "person".into(),
            },
            Candidate {
                x1: 5.0,
                y1: 5.0,
                x2: 95.0,
                y2: 95.0,
                score: 0.8,
                class_id: 0,
                label: "person".into(),
            },
            Candidate {
                x1: 0.0,
                y1: 0.0,
                x2: 100.0,
                y2: 100.0,
                score: 0.7,
                class_id: 1,
                label: "car".into(),
            },
        ];
        let kept = nms(candidates, 0.45, 10);
        assert_eq!(kept.len(), 2);
        assert_eq!(kept[0].label, "person");
        assert_eq!(kept[1].label, "car");
    }
}
