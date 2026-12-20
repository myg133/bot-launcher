//! RF-DETR ONNX detector (COCO 91-class sigmoid head / 300 queries).
//!
//! Matches the `onnx-community/rfdetr_nano-ONNX` export:
//! input `pixel_values` [1,3,384,384] (RGB 0..1), outputs
//! `pred_boxes` [1,300,4] normalized cx/cy/w/h and `logits` [1,300,91].

use image::imageops::FilterType;
use image::GenericImageView;
use ort::session::Session;
use ort::value::Tensor;
use serde_json::Value;
use std::collections::HashMap;
use std::path::Path;

use crate::Candidate;

pub struct RfDetrSession {
    session: Session,
    input_name: String,
    input_size: usize,
    labels: HashMap<usize, String>,
}

impl RfDetrSession {
    pub fn from_session(
        session: Session,
        input_size: usize,
        config_path: Option<&Path>,
    ) -> Result<Self, String> {
        let input_name = session
            .inputs()
            .first()
            .map(|input| input.name().to_string())
            .ok_or_else(|| "RF-DETR 模型没有输入".to_string())?;
        let mut labels = HashMap::new();
        if let Some(path) = config_path {
            let text = std::fs::read_to_string(path)
                .map_err(|error| format!("读取 RF-DETR 配置 {} 失败: {error}", path.display()))?;
            let value: Value = serde_json::from_str(&text)
                .map_err(|error| format!("解析 RF-DETR 配置失败: {error}"))?;
            if let Some(map) = value.get("id2label").and_then(Value::as_object) {
                for (key, label) in map {
                    if let (Ok(index), Some(label)) = (key.parse::<usize>(), label.as_str()) {
                        labels.insert(index, label.to_string());
                    }
                }
            }
        }
        Ok(Self {
            session,
            input_name,
            input_size,
            labels,
        })
    }

    pub fn detect(
        &mut self,
        image_path: &Path,
        min_confidence: f32,
        iou_threshold: f32,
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
        // HF RTDetrImageProcessor for this export: size 384, rescale 1/255,
        // do_normalize=false, do_pad=false -> direct resize (no letterbox).
        let resized = image::imageops::resize(&rgb, size as u32, size as u32, FilterType::Triangle);
        let plane = size * size;
        let mut input = vec![0.0_f32; 3 * plane];
        for y in 0..size {
            for x in 0..size {
                let pixel = resized.get_pixel(x as u32, y as u32);
                let index = y * size + x;
                input[index] = pixel[0] as f32 / 255.0;
                input[plane + index] = pixel[1] as f32 / 255.0;
                input[2 * plane + index] = pixel[2] as f32 / 255.0;
            }
        }
        let tensor = Tensor::<f32>::from_array(([1_usize, 3, size, size], input))
            .map_err(|error| format!("创建 RF-DETR 输入张量失败: {error}"))?;
        let input_name = self.input_name.as_str();
        let outputs = self
            .session
            .run(ort::inputs![input_name => tensor])
            .map_err(|error| format!("RF-DETR ONNX 推理失败: {error}"))?;
        let (box_shape, boxes) = outputs["pred_boxes"]
            .try_extract_tensor::<f32>()
            .map_err(|error| format!("提取 RF-DETR pred_boxes 失败: {error}"))?;
        let (logit_shape, logits) = outputs["logits"]
            .try_extract_tensor::<f32>()
            .map_err(|error| format!("提取 RF-DETR logits 失败: {error}"))?;
        let box_dims: Vec<usize> = shape_to_usize(box_shape);
        let logit_dims: Vec<usize> = shape_to_usize(logit_shape);
        let (queries, classes) = match (box_dims.as_slice(), logit_dims.as_slice()) {
            ([1, queries, 4], [1, logit_queries, classes]) if queries == logit_queries => {
                (*queries, *classes)
            }
            _ => {
                return Err(format!(
                    "RF-DETR 输出维度不支持: boxes={box_dims:?} logits={logit_dims:?}"
                ))
            }
        };
        if boxes.len() < queries * 4 || logits.len() < queries * classes {
            return Err("RF-DETR 输出长度不足".to_string());
        }
        let mut candidates = Vec::new();
        for query in 0..queries {
            let row = &logits[query * classes..(query + 1) * classes];
            let mut best_class = 0_usize;
            let mut best_logit = f32::NEG_INFINITY;
            // Class 0 is the background/no-object slot in the COCO export.
            for (class_id, logit) in row.iter().enumerate().skip(1) {
                if logit.is_finite() && *logit > best_logit {
                    best_logit = *logit;
                    best_class = class_id;
                }
            }
            if best_class == 0 || !best_logit.is_finite() {
                continue;
            }
            let confidence = 1.0 / (1.0 + (-best_logit).exp());
            if confidence < min_confidence {
                continue;
            }
            let base = query * 4;
            let cx = boxes[base];
            let cy = boxes[base + 1];
            let width = boxes[base + 2];
            let height = boxes[base + 3];
            if [cx, cy, width, height].iter().any(|value| !value.is_finite())
                || width <= 0.0
                || height <= 0.0
            {
                continue;
            }
            let x1 = ((cx - width / 2.0) * orig_w as f32).clamp(0.0, orig_w as f32);
            let y1 = ((cy - height / 2.0) * orig_h as f32).clamp(0.0, orig_h as f32);
            let x2 = ((cx + width / 2.0) * orig_w as f32).clamp(0.0, orig_w as f32);
            let y2 = ((cy + height / 2.0) * orig_h as f32).clamp(0.0, orig_h as f32);
            if x2 - x1 < 1.0 || y2 - y1 < 1.0 {
                continue;
            }
            let label = self
                .labels
                .get(&best_class)
                .cloned()
                .unwrap_or_else(|| format!("class_{best_class}"));
            candidates.push(Candidate {
                x1,
                y1,
                x2,
                y2,
                score: confidence.clamp(0.0, 1.0),
                class_id: best_class,
                label,
            });
        }
        let kept = crate::nms(candidates, iou_threshold, max_items);
        Ok((kept, orig_w, orig_h))
    }
}

fn shape_to_usize(shape: &ort::value::Shape) -> Vec<usize> {
    shape
        .iter()
        .map(|&dimension| usize::try_from(dimension).unwrap_or(0))
        .collect()
}
