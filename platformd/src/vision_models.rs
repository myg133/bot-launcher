//! Local vision model catalog, download/install manager, and runtime command builder.
//!
//! The master switch is `settings.vision.enabled`; selected models are
//! `settings.vision.models`. Turning the switch on (with `autoInstall=true`)
//! or calling `POST /api/vision/models/{id}/install` downloads weights below
//! the 500 MiB budget, verifies SHA-256, and installs them under
//! `dataDir/vision-models/<id>/`. `platformd` then configures `pibot-visiond`
//! automatically without requiring `PIBOT_VISION_DETECTOR_CMD`.

use crate::config::{ConfigFile, VisionSettings};
use crate::{iso_now, AppError, AppState};
use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::Json;
use reqwest::Client;
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::Mutex;

pub const MAX_MODEL_BYTES: u64 = 500 * 1024 * 1024;

const COCO_NAMES: &str = "person\nbicycle\ncar\nmotorcycle\nairplane\nbus\ntrain\ntruck\nboat\ntraffic light\nfire hydrant\nstop sign\nparking meter\nbench\nbird\ncat\ndog\nhorse\nsheep\ncow\nelephant\nbear\nzebra\ngiraffe\nbackpack\numbrella\nhandbag\ntie\nsuitcase\nfrisbee\nskis\nsnowboard\nsports ball\nkite\nbaseball bat\nbaseball glove\nskateboard\nsurfboard\ntennis racket\nbottle\nwine glass\ncup\nfork\nknife\nspoon\nbowl\nbanana\napple\nsandwich\norange\nbroccoli\ncarrot\nhot dog\npizza\ndonut\ncake\nchair\ncouch\npotted plant\nbed\ndining table\ntoilet\ntv\nlaptop\nmouse\nremote\nkeyboard\ncell phone\nmicrowave\noven\ntoaster\nsink\nrefrigerator\nbook\nclock\nvase\nscissors\nteddy bear\nhair drier\ntoothbrush\n";

enum FileSource {
    Remote {
        cache_rel: &'static str,
        url: &'static str,
        sha256: &'static str,
        size: u64,
    },
    Static {
        content: &'static str,
    },
}

struct ModelFile {
    rel_path: &'static str,
    source: FileSource,
}

pub struct ModelDef {
    pub id: &'static str,
    pub title: &'static str,
    pub description: &'static str,
    pub license: &'static str,
    pub kind: &'static str,
    pub size_bytes: u64,
    files: &'static [ModelFile],
}

const YOLOV8N_FILES: &[ModelFile] = &[
    ModelFile {
        rel_path: "yolov8n.onnx",
        source: FileSource::Remote {
            cache_rel: "yolov8n.onnx",
            url: "https://huggingface.co/s1777/yolo-v8n-onnx/resolve/main/yolov8n.onnx",
            sha256: "dd48a79dd7fec8ca25fde4eca742ff7bca23b27e2e903eb23bc1d9f83a459bd2",
            size: 12_769_720,
        },
    },
    ModelFile {
        rel_path: "coco.names",
        source: FileSource::Static { content: COCO_NAMES },
    },
];
const YOLO11N_FILES: &[ModelFile] = &[
    ModelFile {
        rel_path: "yolo11n.onnx",
        source: FileSource::Remote {
            cache_rel: "yolo11n.onnx",
            url: "https://huggingface.co/aaurelions/yolo11n.onnx/resolve/main/yolo11n.onnx",
            sha256: "5ad2aa77f7f678c06880f024444cb02f5eb53f991b4a64c819805c6c701fc9b8",
            size: 10_720_346,
        },
    },
    ModelFile {
        rel_path: "coco.names",
        source: FileSource::Static { content: COCO_NAMES },
    },
];
const RFDETR_FILES: &[ModelFile] = &[
    ModelFile {
        rel_path: "model.onnx",
        source: FileSource::Remote {
            cache_rel: "rfdetr/model_int8.onnx",
            url: "https://huggingface.co/onnx-community/rfdetr_nano-ONNX/resolve/main/onnx/model_int8.onnx",
            sha256: "b7ac65b911fdb07b2f3f17b4a4e3bfada76e202f8b9c536b91159945c9fea7e1",
            size: 28_825_949,
        },
    },
    ModelFile {
        rel_path: "config.json",
        source: FileSource::Remote {
            cache_rel: "rfdetr/config.json",
            url: "https://huggingface.co/onnx-community/rfdetr_nano-ONNX/raw/main/config.json",
            sha256: "246ba9f59fb646d9c76de7a6b8d0b36babc06f03564bb68c5d46fa01eb21faac",
            size: 3213,
        },
    },
];
const PPOCR_FILES: &[ModelFile] = &[
    ModelFile {
        rel_path: "det.onnx",
        source: FileSource::Remote {
            cache_rel: "ocr/ppocrv4_det.onnx",
            url: "https://huggingface.co/SWHL/RapidOCR/resolve/main/PP-OCRv4/ch_PP-OCRv4_det_infer.onnx",
            sha256: "d2a7720d45a54257208b1e13e36a8479894cb74155a5efe29462512d42f49da9",
            size: 4_745_517,
        },
    },
    ModelFile {
        rel_path: "rec.onnx",
        source: FileSource::Remote {
            cache_rel: "ocr/ppocrv4_rec.onnx",
            url: "https://huggingface.co/SWHL/RapidOCR/resolve/main/PP-OCRv4/ch_PP-OCRv4_rec_infer.onnx",
            sha256: "48fc40f24f6d2a207a2b1091d3437eb3cc3eb6b676dc3ef9c37384005483683b",
            size: 10_857_958,
        },
    },
    ModelFile {
        rel_path: "keys.txt",
        source: FileSource::Remote {
            cache_rel: "ocr/ppocr_keys_v1.txt",
            url: "https://huggingface.co/webnn/PP-OCRv4-ONNX/resolve/main/ch_PP-OCR_keys_v1.txt",
            sha256: "28b2362ad4ab2dc38769aa72feb535e3a9ddb3fd2a7585a05920e6393b1dc7f7",
            size: 26_249,
        },
    },
];
const OMNIPARSER_FILES: &[ModelFile] = &[
    ModelFile {
        rel_path: "icon_detect.onnx",
        source: FileSource::Remote {
            cache_rel: "omniparser/icon_detect.onnx",
            url: "https://huggingface.co/onnx-community/OmniParser-v2.0_icon_detect/resolve/main/onnx/model.onnx",
            sha256: "c0d3d261e3368a5e51fe0d632c5d62e4bd4da489ac4b95fbbee450eb640e36fe",
            size: 80_305_670,
        },
    },
    ModelFile {
        rel_path: "labels.txt",
        source: FileSource::Static { content: "icon\n" },
    },
];

static CATALOG: &[ModelDef] = &[
    ModelDef {
        id: "yolo11n",
        title: "YOLO11n COCO",
        description: "本地通用目标检测（COCO 80 类），640px，ONNX Runtime CPU；可与其他模型组合 OCR。",
        license: "演示权重，请按上游许可确认",
        kind: "yolo",
        size_bytes: 10_720_967,
        files: YOLO11N_FILES,
    },
    ModelDef {
        id: "yolov8n",
        title: "YOLOv8n COCO",
        description: "轻量通用目标检测（COCO 80 类），640px，ONNX Runtime CPU。",
        license: "模型卡 creativeml-openrail-m",
        kind: "yolo",
        size_bytes: 12_770_341,
        files: YOLOV8N_FILES,
    },
    ModelDef {
        id: "rfdetr_nano_int8",
        title: "RF-DETR nano int8",
        description: "DETR 目标检测，384px、300 query、91 类 COCO head，int8 量化 ONNX。",
        license: "Apache-2.0",
        kind: "rfdetr",
        size_bytes: 28_829_162,
        files: RFDETR_FILES,
    },
    ModelDef {
        id: "ppocrv4",
        title: "PP-OCRv4 mobile",
        description: "中英文 OCR（DBNet 检测 + CRNN 识别 + 6623 行字典），可与 YOLO/RF-DETR 组合。",
        license: "Apache-2.0",
        kind: "ocr",
        size_bytes: 15_629_724,
        files: PPOCR_FILES,
    },
    ModelDef {
        id: "omniparser_icon_detect",
        title: "OmniParser v2 icon_detect",
        description: "UI 图标/控件检测（YOLO 结构，1 类 icon，640px），来自 OmniParser-v2.0 icon_detect ONNX。",
        license: "AGPL-3.0",
        kind: "omniparser",
        size_bytes: 80_305_675,
        files: OMNIPARSER_FILES,
    },
];

pub fn catalog() -> &'static [ModelDef] {
    CATALOG
}

pub fn find_model(id: &str) -> Option<&'static ModelDef> {
    CATALOG.iter().find(|model| model.id == id)
}

pub fn validate_models(ids: &[String]) -> Result<(), String> {
    for id in ids {
        if find_model(id).is_none() {
            return Err(format!("未知本地视觉模型: {id}"));
        }
    }
    Ok(())
}

#[derive(Clone, Debug)]
struct JobState {
    state: String,
    message: Option<String>,
    total_bytes: u64,
    completed_bytes: u64,
}

pub struct VisionModelManager {
    pub worker_binary: PathBuf,
    pub model_dir: PathBuf,
    pub cache_dir: PathBuf,
    http: Client,
    jobs: Mutex<HashMap<String, JobState>>,
    active: Mutex<HashSet<String>>,
}

pub struct BuiltCommand {
    pub tokens: Vec<String>,
    pub models: Vec<String>,
}

fn env_path(name: &str) -> Option<PathBuf> {
    std::env::var(name)
        .ok()
        .map(|value| value.trim().to_string())
        .filter(|value| !value.is_empty())
        .map(PathBuf::from)
}

impl VisionModelManager {
    pub fn new(cfg: &ConfigFile, http: Client) -> Self {
        let worker_binary = env_path("PIBOT_VISION_WORKER_BINARY")
            .or_else(|| cfg.vision.worker_binary.clone())
            .unwrap_or_else(|| cfg.config_dir.join("visiond").join("target").join("release").join("pibot-visiond"));
        let model_dir = env_path("PIBOT_VISION_MODEL_DIR")
            .or_else(|| cfg.vision.model_dir.clone())
            .unwrap_or_else(|| cfg.data_dir.join("vision-models"));
        let cache_dir = env_path("PIBOT_VISION_MODEL_CACHE")
            .or_else(|| cfg.vision.cache_dir.clone())
            .unwrap_or_else(|| cfg.config_dir.join(".cache").join("vision-models"));
        Self {
            worker_binary,
            model_dir,
            cache_dir,
            http,
            jobs: Mutex::new(HashMap::new()),
            active: Mutex::new(HashSet::new()),
        }
    }

    fn model_dir_for(&self, def: &ModelDef) -> PathBuf {
        self.model_dir.join(def.id)
    }

    fn is_installed(&self, def: &ModelDef) -> bool {
        let dir = self.model_dir_for(def);
        if !dir.join(".installed.json").is_file() {
            return false;
        }
        for file in def.files {
            let path = dir.join(file.rel_path);
            let Ok(meta) = std::fs::metadata(&path) else {
                return false;
            };
            let expected = match &file.source {
                FileSource::Remote { size, .. } => *size,
                FileSource::Static { content } => content.len() as u64,
            };
            if !meta.is_file() || meta.len() != expected {
                return false;
            }
        }
        true
    }

    fn job_status(&self, id: &str) -> Option<JobState> {
        self.jobs.lock().ok().and_then(|jobs| jobs.get(id).cloned())
    }

    fn set_job(&self, id: &str, state: &str, message: Option<String>, completed: u64, total: u64) {
        if let Ok(mut jobs) = self.jobs.lock() {
            jobs.insert(
                id.to_string(),
                JobState {
                    state: state.to_string(),
                    message,
                    total_bytes: total,
                    completed_bytes: completed,
                },
            );
        }
    }

    pub fn list_json(&self, settings: &VisionSettings) -> Value {
        let selected: HashSet<&str> = settings.models.iter().map(String::as_str).collect();
        let models: Vec<Value> = catalog()
            .iter()
            .map(|def| {
                let installed = self.is_installed(def);
                let job = self.job_status(def.id);
                let (state, message, completed, total) = if installed {
                    ("installed".to_string(), None, def.size_bytes, def.size_bytes)
                } else if let Some(job) = job {
                    (job.state, job.message, job.completed_bytes, job.total_bytes)
                } else {
                    ("not_installed".to_string(), None, 0, def.size_bytes)
                };
                json!({
                    "id": def.id,
                    "title": def.title,
                    "description": def.description,
                    "license": def.license,
                    "kind": def.kind,
                    "sizeBytes": def.size_bytes,
                    "installed": installed,
                    "selected": selected.contains(def.id),
                    "state": state,
                    "message": message,
                    "completedBytes": completed,
                    "totalBytes": total,
                    "path": if installed { Some(self.model_dir_for(def).to_string_lossy().to_string()) } else { None },
                })
            })
            .collect();
        let active = match self.build_detector_command(settings) {
            Ok(Some(command)) => json!({
                "ready": true,
                "models": command.models,
                "error": Value::Null,
            }),
            Ok(None) => json!({
                "ready": false,
                "models": [],
                "error": if !settings.enabled { "本地视觉模型开关未打开" } else { "尚未安装已选择的模型" },
            }),
            Err(error) => json!({
                "ready": false,
                "models": [],
                "error": error,
            }),
        };
        json!({
            "settings": settings,
            "maxWeightBytes": MAX_MODEL_BYTES,
            "worker": {
                "binary": self.worker_binary.to_string_lossy(),
                "available": self.worker_binary.is_file(),
            },
            "modelDir": self.model_dir.to_string_lossy(),
            "cacheDir": self.cache_dir.to_string_lossy(),
            "active": active,
            "models": models,
        })
    }

    pub fn build_detector_command(
        &self,
        settings: &VisionSettings,
    ) -> Result<Option<BuiltCommand>, String> {
        if !settings.enabled {
            return Ok(None);
        }
        let selected: HashSet<&str> = settings.models.iter().map(String::as_str).collect();
        let mut primary: Option<&ModelDef> = None;
        for id in [
            "rfdetr_nano_int8",
            "yolo11n",
            "yolov8n",
            "omniparser_icon_detect",
        ] {
            if selected.contains(id) {
                if let Some(def) = find_model(id) {
                    if self.is_installed(def) {
                        primary = Some(def);
                        break;
                    }
                }
            }
        }
        let ocr_enabled = selected.contains("ppocrv4")
            && find_model("ppocrv4").map(|def| self.is_installed(def)).unwrap_or(false);
        let omni_aux = primary.map(|def| def.id != "omniparser_icon_detect").unwrap_or(true)
            && selected.contains("omniparser_icon_detect")
            && find_model("omniparser_icon_detect")
                .map(|def| self.is_installed(def))
                .unwrap_or(false);
        if primary.is_none() && !ocr_enabled {
            return Ok(None);
        }
        if !self.worker_binary.is_file() {
            return Err(format!(
                "缺少本地视觉 worker 二进制: {}（请先构建 visiond/）",
                self.worker_binary.display()
            ));
        }
        let mut tokens = vec![self.worker_binary.to_string_lossy().to_string()];
        let mut models = Vec::new();
        let mut names = Vec::new();
        let mut versions = Vec::new();
        if let Some(def) = primary {
            let dir = self.model_dir_for(def);
            match def.id {
                "rfdetr_nano_int8" => {
                    tokens.extend([
                        "--model".into(),
                        dir.join("model.onnx").to_string_lossy().to_string(),
                        "--backend".into(),
                        "rfdetr".into(),
                        "--config".into(),
                        dir.join("config.json").to_string_lossy().to_string(),
                        "--input-size".into(),
                        "384".into(),
                        "--confidence".into(),
                        "0.5".into(),
                        "--threads".into(),
                        "2".into(),
                    ]);
                    names.push("rfdetr-nano-int8");
                    versions.push("1");
                }
                "yolo11n" => {
                    tokens.extend([
                        "--model".into(),
                        dir.join("yolo11n.onnx").to_string_lossy().to_string(),
                        "--labels".into(),
                        dir.join("coco.names").to_string_lossy().to_string(),
                        "--input-size".into(),
                        "640".into(),
                        "--confidence".into(),
                        "0.25".into(),
                        "--threads".into(),
                        "2".into(),
                    ]);
                    names.push("yolo11n");
                    versions.push("11");
                }
                "yolov8n" => {
                    tokens.extend([
                        "--model".into(),
                        dir.join("yolov8n.onnx").to_string_lossy().to_string(),
                        "--labels".into(),
                        dir.join("coco.names").to_string_lossy().to_string(),
                        "--input-size".into(),
                        "640".into(),
                        "--confidence".into(),
                        "0.25".into(),
                        "--threads".into(),
                        "2".into(),
                    ]);
                    names.push("yolov8n");
                    versions.push("8.3");
                }
                "omniparser_icon_detect" => {
                    tokens.extend([
                        "--model".into(),
                        dir.join("icon_detect.onnx").to_string_lossy().to_string(),
                        "--labels".into(),
                        dir.join("labels.txt").to_string_lossy().to_string(),
                        "--input-size".into(),
                        "640".into(),
                        "--confidence".into(),
                        "0.2".into(),
                        "--threads".into(),
                        "2".into(),
                    ]);
                    names.push("omniparser-icon-detect");
                    versions.push("2");
                }
                _ => {}
            }
            models.push(def.id.to_string());
        }
        if omni_aux {
            let dir = self.model_dir_for(find_model("omniparser_icon_detect").expect("catalog"));
            tokens.extend([
                "--aux-model".into(),
                dir.join("icon_detect.onnx").to_string_lossy().to_string(),
                "--aux-labels".into(),
                dir.join("labels.txt").to_string_lossy().to_string(),
                "--aux-confidence".into(),
                "0.2".into(),
                "--aux-input-size".into(),
                "640".into(),
            ]);
            names.push("omniparser-icon-detect");
            versions.push("2");
            models.push("omniparser_icon_detect".to_string());
        }
        if ocr_enabled {
            let dir = self.model_dir_for(find_model("ppocrv4").expect("catalog"));
            tokens.extend([
                "--ocr-det".into(),
                dir.join("det.onnx").to_string_lossy().to_string(),
                "--ocr-rec".into(),
                dir.join("rec.onnx").to_string_lossy().to_string(),
                "--ocr-dict".into(),
                dir.join("keys.txt").to_string_lossy().to_string(),
            ]);
            names.push("ppocrv4");
            versions.push("4");
            models.push("ppocrv4".to_string());
        }
        tokens.extend([
            "--model-name".into(),
            names.join("+"),
            "--model-version".into(),
            versions.join("+"),
        ]);
        Ok(Some(BuiltCommand { tokens, models }))
    }

    async fn install_definition(
        &self,
        http: &Client,
        def: &ModelDef,
    ) -> Result<(), String> {
        let target = self.model_dir_for(def);
        let staging = self
            .model_dir
            .join(format!("{}.installing-{}", def.id, std::process::id()));
        if staging.exists() {
            let _ = tokio::fs::remove_dir_all(&staging).await;
        }
        tokio::fs::create_dir_all(&staging)
            .await
            .map_err(|error| format!("创建模型安装目录失败: {error}"))?;
        let mut completed = 0_u64;
        let total = def
            .files
            .iter()
            .map(|file| match &file.source {
                FileSource::Remote { size, .. } => *size,
                FileSource::Static { content } => content.len() as u64,
            })
            .sum::<u64>();
        let mut marker_files = Vec::new();
        for file in def.files {
            let destination = staging.join(file.rel_path);
            if let Some(parent) = destination.parent() {
                tokio::fs::create_dir_all(parent)
                    .await
                    .map_err(|error| format!("创建模型子目录失败: {error}"))?;
            }
            match &file.source {
                FileSource::Static { content } => {
                    self.set_job(def.id, "installing", Some(format!("写入 {}", file.rel_path)), completed, total);
                    tokio::fs::write(&destination, content.as_bytes())
                        .await
                        .map_err(|error| format!("写入 {} 失败: {error}", file.rel_path))?;
                    completed += content.len() as u64;
                    marker_files.push(json!({
                        "path": file.rel_path,
                        "sha256": sha256_hex(content.as_bytes()),
                        "size": content.len(),
                    }));
                }
                FileSource::Remote {
                    cache_rel,
                    url,
                    sha256,
                    size,
                } => {
                    let cache_path = self.cache_dir.join(cache_rel);
                    let cache_ok = if cache_path.is_file() {
                        match tokio::fs::read(&cache_path).await {
                            Ok(bytes) => {
                                bytes.len() as u64 == *size && sha256_hex(&bytes) == *sha256
                            }
                            Err(_) => false,
                        }
                    } else {
                        false
                    };
                    if cache_ok {
                        self.set_job(
                            def.id,
                            "installing",
                            Some(format!("复制本地缓存 {}", file.rel_path)),
                            completed,
                            total,
                        );
                        tokio::fs::copy(&cache_path, &destination)
                            .await
                            .map_err(|error| format!("复制缓存 {} 失败: {error}", cache_path.display()))?;
                    } else {
                        let download_url = resolve_download_url(url);
                        self.set_job(
                            def.id,
                            "downloading",
                            Some(format!("下载 {} ({} MiB)", file.rel_path, (*size as f64) / 1_048_576.0)),
                            completed,
                            total,
                        );
                        let response = http
                            .get(&download_url)
                            .send()
                            .await
                            .map_err(|error| format!("下载 {} 失败: {error}", file.rel_path))?;
                        if !response.status().is_success() {
                            return Err(format!(
                                "下载 {} 失败: HTTP {}",
                                file.rel_path,
                                response.status()
                            ));
                        }
                        let bytes = response
                            .bytes()
                            .await
                            .map_err(|error| format!("读取下载 {} 失败: {error}", file.rel_path))?;
                        if bytes.len() as u64 != *size {
                            return Err(format!(
                                "{} 大小不匹配: 期望 {}，实际 {}",
                                file.rel_path,
                                size,
                                bytes.len()
                            ));
                        }
                        let actual = sha256_hex(&bytes);
                        if actual != *sha256 {
                            return Err(format!(
                                "{} SHA-256 不匹配: 期望 {}，实际 {}",
                                file.rel_path, sha256, actual
                            ));
                        }
                        tokio::fs::write(&destination, &bytes)
                            .await
                            .map_err(|error| format!("写入 {} 失败: {error}", file.rel_path))?;
                    }
                    completed += *size;
                    marker_files.push(json!({
                        "path": file.rel_path,
                        "sha256": sha256,
                        "size": size,
                    }));
                }
            }
        }
        let marker = json!({
            "model": def.id,
            "installedAt": iso_now(),
            "files": marker_files,
        });
        tokio::fs::write(
            staging.join(".installed.json"),
            serde_json::to_vec_pretty(&marker).unwrap_or_default(),
        )
        .await
        .map_err(|error| format!("写入安装标记失败: {error}"))?;
        if target.exists() {
            tokio::fs::remove_dir_all(&target)
                .await
                .map_err(|error| format!("清理旧模型目录失败: {error}"))?;
        }
        tokio::fs::rename(&staging, &target)
            .await
            .map_err(|error| format!("提交模型目录失败: {error}"))?;
        Ok(())
    }
}

fn resolve_download_url(url: &str) -> String {
    if let Ok(mirror) = std::env::var("PIBOT_VISION_HF_MIRROR") {
        let mirror = mirror.trim().trim_end_matches('/');
        if !mirror.is_empty() {
            if let Some(rest) = url.strip_prefix("https://huggingface.co") {
                return format!("{mirror}{rest}");
            }
        }
    }
    url.to_string()
}

fn sha256_hex(bytes: &[u8]) -> String {
    let mut hasher = Sha256::new();
    hasher.update(bytes);
    format!("{:x}", hasher.finalize())
}

pub fn spawn_install(state: &AppState, id: &str) -> Result<bool, String> {
    let def = find_model(id).ok_or_else(|| format!("未知本地视觉模型: {id}"))?;
    let manager = state.inner.vision_models.clone();
    if manager.is_installed(def) {
        return Ok(false);
    }
    {
        let mut active = manager
            .active
            .lock()
            .map_err(|_| "模型安装状态锁失败".to_string())?;
        if !active.insert(id.to_string()) {
            return Ok(false);
        }
    }
    manager.set_job(
        id,
        "downloading",
        Some("准备下载模型".to_string()),
        0,
        def.size_bytes,
    );
    let state_clone = state.clone();
    let manager_clone = manager.clone();
    let job_id = id.to_string();
    tokio::spawn(async move {
        let http = manager_clone.http.clone();
        let result = manager_clone.install_definition(&http, def).await;
        match result {
            Ok(()) => {
                if let Ok(mut jobs) = manager_clone.jobs.lock() {
                    jobs.remove(&job_id);
                }
            }
            Err(error) => {
                manager_clone.set_job(&job_id, "failed", Some(error), 0, def.size_bytes);
            }
        }
        if let Ok(mut active) = manager_clone.active.lock() {
            active.remove(&job_id);
        }
        apply_vision_settings(&state_clone, false).await;
    });
    Ok(true)
}

pub async fn apply_vision_settings(state: &AppState, install_missing: bool) {
    let settings = state.inner.settings.read().await.vision.clone();
    let manager = state.inner.vision_models.clone();
    if install_missing && settings.enabled && settings.auto_install {
        for id in &settings.models {
            if let Some(def) = find_model(id) {
                if !manager.is_installed(def) {
                    let _ = spawn_install(state, id);
                }
            }
        }
    }
    if !settings.enabled {
        let changed = crate::vision::set_runtime_command(
            None,
            json!({"source": "settings", "enabled": false}),
        );
        if changed {
            crate::vision::shutdown_worker().await;
        }
        return;
    }
    match manager.build_detector_command(&settings) {
        Ok(Some(command)) => {
            let meta = json!({
                "source": "settings",
                "enabled": true,
                "models": command.models,
                "worker": manager.worker_binary.to_string_lossy(),
            });
            let changed = crate::vision::set_runtime_command(Some(command.tokens), meta);
            if changed {
                crate::vision::shutdown_worker().await;
            }
        }
        Ok(None) => {
            let changed = crate::vision::set_runtime_command(
                None,
                json!({
                    "source": "settings",
                    "enabled": true,
                    "models": [],
                    "message": "尚无已选且已安装的模型",
                }),
            );
            if changed {
                crate::vision::shutdown_worker().await;
            }
        }
        Err(error) => {
            let changed = crate::vision::set_runtime_command(
                None,
                json!({
                    "source": "settings",
                    "enabled": true,
                    "models": [],
                    "error": error,
                }),
            );
            if changed {
                crate::vision::shutdown_worker().await;
            }
        }
    }
}

pub async fn list_models_handler(
    State(state): State<AppState>,
) -> Result<Json<Value>, AppError> {
    let settings = state.inner.settings.read().await.clone();
    Ok(Json(state.inner.vision_models.list_json(&settings.vision)))
}

pub async fn install_model_handler(
    State(state): State<AppState>,
    Path(id): Path<String>,
) -> Result<Response, AppError> {
    let Some(def) = find_model(&id) else {
        return Err(AppError::not_found(
            "MODEL_NOT_FOUND",
            format!("未知本地视觉模型: {id}"),
        ));
    };
    if state.inner.vision_models.is_installed(def) {
        return Ok((
            StatusCode::OK,
            Json(json!({
                "model": id,
                "state": "installed",
                "installed": true,
            })),
        )
            .into_response());
    }
    let started = spawn_install(&state, &id)
        .map_err(|error| AppError::bad_request("INVALID_MODEL", error))?;
    let job = state.inner.vision_models.job_status(&id);
    Ok((
        StatusCode::ACCEPTED,
        Json(json!({
            "model": id,
            "started": started,
            "state": job.map(|job| job.state).unwrap_or_else(|| "downloading".into()),
            "installed": false,
        })),
    )
        .into_response())
}
