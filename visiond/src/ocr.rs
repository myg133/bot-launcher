//! PP-OCRv4 mobile ONNX text detector + recognizer (pure Rust, via ort).
//!
//! Detection uses the DBNet probability map with a lightweight connected
//! component + line grouping pass (UI screenshots are mostly horizontal text).
//! Recognition resizes line crops to height 48 and uses CTC greedy decoding.

use image::imageops::FilterType;
use image::GenericImageView;
use ort::environment::Environment;
use ort::session::builder::GraphOptimizationLevel;
use ort::session::Session;
use ort::value::Tensor;
use std::path::Path;

const DET_LIMIT_SIDE: f32 = 960.0;
const DET_THRESHOLD: f32 = 0.3;
const REC_HEIGHT: usize = 48;
const REC_WIDTH: usize = 320;

pub struct OcrSession {
    det: Session,
    det_input: String,
    rec: Session,
    rec_input: String,
    dict: Vec<String>,
}

pub struct OcrLine {
    pub x1: f32,
    pub y1: f32,
    pub x2: f32,
    pub y2: f32,
    pub text: String,
    pub score: f32,
}

struct Component {
    x1: usize,
    y1: usize,
    x2: usize,
    y2: usize,
    weight: f32,
    area: usize,
}

fn load_session(
    environment: &Environment,
    path: &Path,
    threads: usize,
) -> Result<Session, String> {
    Session::builder(environment)
        .map_err(|error| format!("OCR session builder 失败: {error}"))?
        .with_optimization_level(GraphOptimizationLevel::All)
        .map_err(|error| format!("OCR 优化级别设置失败: {error}"))?
        .with_intra_threads(threads)
        .map_err(|error| format!("OCR 线程数设置失败: {error}"))?
        .commit_from_file(path)
        .map_err(|error| format!("加载 OCR 模型 {} 失败: {error}", path.display()))
}

impl OcrSession {
    pub fn load(
        environment: &Environment,
        det_path: &Path,
        rec_path: &Path,
        dict_path: &Path,
        threads: usize,
    ) -> Result<Self, String> {
        let det = load_session(environment, det_path, threads)
            .map_err(|error| format!("{error}（检测模型 {}）", det_path.display()))?;
        let rec = load_session(environment, rec_path, threads)
            .map_err(|error| format!("{error}（识别模型 {}）", rec_path.display()))?;
        let det_input = det
            .inputs()
            .first()
            .map(|input| input.name().to_string())
            .ok_or_else(|| "OCR 检测模型没有输入".to_string())?;
        let rec_input = rec
            .inputs()
            .first()
            .map(|input| input.name().to_string())
            .ok_or_else(|| "OCR 识别模型没有输入".to_string())?;
        let dict_raw = std::fs::read_to_string(dict_path)
            .map_err(|error| format!("读取 OCR 字典 {} 失败: {error}", dict_path.display()))?;
        let dict: Vec<String> = dict_raw.lines().map(str::to_string).collect();
        if dict.is_empty() {
            return Err("OCR 字典为空".to_string());
        }
        Ok(Self {
            det,
            det_input,
            rec,
            rec_input,
            dict,
        })
    }

    pub fn recognize_image(
        &mut self,
        image_path: &Path,
        max_lines: usize,
    ) -> Result<Vec<OcrLine>, String> {
        let image = image::open(image_path)
            .map_err(|error| format!("读取 OCR 图片 {} 失败: {error}", image_path.display()))?;
        let (orig_w, orig_h) = image.dimensions();
        if orig_w == 0 || orig_h == 0 {
            return Err("OCR 图片尺寸为 0".to_string());
        }
        let rgb = image.to_rgb8();
        let boxes = self.detect_boxes(&rgb, orig_w, orig_h, max_lines)?;
        let mut lines = Vec::new();
        for (x1, y1, x2, y2, det_score) in boxes {
            if lines.len() >= max_lines {
                break;
            }
            let crop_x = x1.max(0.0).floor() as u32;
            let crop_y = y1.max(0.0).floor() as u32;
            let crop_x2 = x2.min(orig_w as f32).ceil() as u32;
            let crop_y2 = y2.min(orig_h as f32).ceil() as u32;
            if crop_x2 <= crop_x + 1 || crop_y2 <= crop_y + 1 {
                continue;
            }
            let crop = image::imageops::crop_imm(&rgb, crop_x, crop_y, crop_x2 - crop_x, crop_y2 - crop_y)
                .to_image();
            let (text, rec_score) = self.recognize_crop(&crop)?;
            if text.trim().is_empty() {
                continue;
            }
            let score = if rec_score > 0.0 {
                (det_score * rec_score).sqrt()
            } else {
                det_score
            };
            lines.push(OcrLine {
                x1: crop_x as f32,
                y1: crop_y as f32,
                x2: crop_x2 as f32,
                y2: crop_y2 as f32,
                text,
                score,
            });
        }
        Ok(lines)
    }

    fn detect_boxes(
        &mut self,
        rgb: &image::RgbImage,
        orig_w: u32,
        orig_h: u32,
        max_lines: usize,
    ) -> Result<Vec<(f32, f32, f32, f32, f32)>, String> {
        let ratio = (DET_LIMIT_SIDE / orig_w.max(orig_h) as f32).min(1.0);
        let resize_w = (((orig_w as f32 * ratio) / 32.0).round() as u32 * 32).max(32);
        let resize_h = (((orig_h as f32 * ratio) / 32.0).round() as u32 * 32).max(32);
        let resized = image::imageops::resize(rgb, resize_w, resize_h, FilterType::Triangle);
        let plane = (resize_w * resize_h) as usize;
        let mean = [0.485_f32, 0.456, 0.406];
        let std = [0.229_f32, 0.224, 0.225];
        let mut input = vec![0.0_f32; 3 * plane];
        for y in 0..resize_h as usize {
            for x in 0..resize_w as usize {
                let pixel = resized.get_pixel(x as u32, y as u32);
                let index = y * resize_w as usize + x;
                for channel in 0..3 {
                    input[channel * plane + index] =
                        (pixel[channel] as f32 / 255.0 - mean[channel]) / std[channel];
                }
            }
        }
        let tensor = Tensor::<f32>::from_array(([1_usize, 3, resize_h as usize, resize_w as usize], input))
            .map_err(|error| format!("创建 OCR 检测输入失败: {error}"))?;
        let input_name = self.det_input.as_str();
        let outputs = self
            .det
            .run(ort::inputs![input_name => tensor])
            .map_err(|error| format!("OCR 检测推理失败: {error}"))?;
        let (shape, values) = outputs[0]
            .try_extract_tensor::<f32>()
            .map_err(|error| format!("提取 OCR 检测输出失败: {error}"))?;
        let dims: Vec<usize> = shape
            .iter()
            .map(|&dimension| usize::try_from(dimension).unwrap_or(0))
            .collect();
        let (map_h, map_w) = match dims.as_slice() {
            [1, 1, h, w] | [1, h, w] | [h, w] => (*h, *w),
            _ => return Err(format!("OCR 检测输出维度不支持: {dims:?}")),
        };
        if values.len() < map_h * map_w {
            return Err("OCR 检测输出长度不足".to_string());
        }
        let components = connected_components(values, map_w, map_h, DET_THRESHOLD);
        let scale_x = orig_w as f32 / map_w as f32;
        let scale_y = orig_h as f32 / map_h as f32;
        let mut boxes: Vec<(f32, f32, f32, f32, f32)> = Vec::new();
        for component in components {
            if component.area < 3 {
                continue;
            }
            let mean_prob = component.weight / component.area as f32;
            if mean_prob < 0.45 {
                continue;
            }
            let mut x1 = component.x1 as f32 * scale_x;
            let mut y1 = component.y1 as f32 * scale_y;
            let mut x2 = (component.x2 + 1) as f32 * scale_x;
            let mut y2 = (component.y2 + 1) as f32 * scale_y;
            let height = (y2 - y1).max(4.0);
            let pad_x = (height * 0.45).clamp(3.0, 32.0);
            let pad_y = (height * 0.40).clamp(3.0, 28.0);
            x1 = (x1 - pad_x).clamp(0.0, orig_w as f32);
            y1 = (y1 - pad_y).clamp(0.0, orig_h as f32);
            x2 = (x2 + pad_x).clamp(0.0, orig_w as f32);
            y2 = (y2 + pad_y).clamp(0.0, orig_h as f32);
            if x2 - x1 < 3.0 || y2 - y1 < 4.0 {
                continue;
            }
            boxes.push((x1, y1, x2, y2, mean_prob.clamp(0.0, 1.0)));
        }
        let boxes = merge_line_boxes(boxes);
        let mut boxes: Vec<_> = boxes
            .into_iter()
            .filter(|(x1, y1, x2, y2, _)| (x2 - x1) >= 3.0 && (y2 - y1) >= 4.0)
            .collect();
        boxes.sort_by(|left, right| {
            let left_line = (left.1 + left.3) * 0.5;
            let right_line = (right.1 + right.3) * 0.5;
            left_line
                .partial_cmp(&right_line)
                .unwrap_or(std::cmp::Ordering::Equal)
                .then_with(|| left.0.partial_cmp(&right.0).unwrap_or(std::cmp::Ordering::Equal))
        });
        boxes.truncate(max_lines);
        Ok(boxes)
    }

    fn recognize_crop(&mut self, crop: &image::RgbImage) -> Result<(String, f32), String> {
        let (crop_w, crop_h) = crop.dimensions();
        if crop_w == 0 || crop_h == 0 {
            return Ok((String::new(), 0.0));
        }
        let ratio = crop_w as f32 / crop_h as f32;
        let resized_w = ((REC_HEIGHT as f32 * ratio).ceil() as usize).clamp(1, REC_WIDTH);
        let resized = image::imageops::resize(
            crop,
            resized_w as u32,
            REC_HEIGHT as u32,
            FilterType::Triangle,
        );
        let plane = REC_HEIGHT * REC_WIDTH;
        let mut input = vec![0.0_f32; 3 * plane];
        for y in 0..REC_HEIGHT {
            for x in 0..resized_w {
                let pixel = resized.get_pixel(x as u32, y as u32);
                let index = y * REC_WIDTH + x;
                for channel in 0..3 {
                    input[channel * plane + index] = pixel[channel] as f32 / 127.5 - 1.0;
                }
            }
        }
        let tensor = Tensor::<f32>::from_array(([1_usize, 3, REC_HEIGHT, REC_WIDTH], input))
            .map_err(|error| format!("创建 OCR 识别输入失败: {error}"))?;
        let input_name = self.rec_input.as_str();
        let outputs = self
            .rec
            .run(ort::inputs![input_name => tensor])
            .map_err(|error| format!("OCR 识别推理失败: {error}"))?;
        let (shape, values) = outputs[0]
            .try_extract_tensor::<f32>()
            .map_err(|error| format!("提取 OCR 识别输出失败: {error}"))?;
        let dims: Vec<usize> = shape
            .iter()
            .map(|&dimension| usize::try_from(dimension).unwrap_or(0))
            .collect();
        let (steps, classes) = match dims.as_slice() {
            [1, steps, classes] | [steps, classes] => (*steps, *classes),
            _ => return Err(format!("OCR 识别输出维度不支持: {dims:?}")),
        };
        Ok(decode_ctc(values, steps, classes, &self.dict))
    }
}

fn connected_components(values: &[f32], width: usize, height: usize, threshold: f32) -> Vec<Component> {
    let mut visited = vec![false; width * height];
    let mut components = Vec::new();
    for y in 0..height {
        for x in 0..width {
            let start = y * width + x;
            if visited[start] || values[start] < threshold {
                continue;
            }
            let mut stack = vec![(x, y)];
            visited[start] = true;
            let mut component = Component {
                x1: x,
                y1: y,
                x2: x,
                y2: y,
                weight: 0.0,
                area: 0,
            };
            while let Some((cx, cy)) = stack.pop() {
                let index = cy * width + cx;
                component.x1 = component.x1.min(cx);
                component.y1 = component.y1.min(cy);
                component.x2 = component.x2.max(cx);
                component.y2 = component.y2.max(cy);
                component.weight += values[index].clamp(0.0, 1.0);
                component.area += 1;
                for dy in -1_i32..=1 {
                    for dx in -1_i32..=1 {
                        if dx == 0 && dy == 0 {
                            continue;
                        }
                        let nx = cx as i32 + dx;
                        let ny = cy as i32 + dy;
                        if nx < 0 || ny < 0 || nx >= width as i32 || ny >= height as i32 {
                            continue;
                        }
                        let nindex = ny as usize * width + nx as usize;
                        if !visited[nindex] && values[nindex] >= threshold {
                            visited[nindex] = true;
                            stack.push((nx as usize, ny as usize));
                        }
                    }
                }
            }
            components.push(component);
        }
    }
    components
}

fn merge_line_boxes(mut boxes: Vec<(f32, f32, f32, f32, f32)>) -> Vec<(f32, f32, f32, f32, f32)> {
    loop {
        let mut merged_any = false;
        let mut index = 0;
        while index < boxes.len() {
            let mut partner = None;
            for other in (index + 1)..boxes.len() {
                if should_merge(&boxes[index], &boxes[other]) {
                    partner = Some(other);
                    break;
                }
            }
            if let Some(other) = partner {
                let right = boxes.remove(other);
                let left = &mut boxes[index];
                let weight_left = (left.2 - left.0) * (left.3 - left.1);
                let weight_right = (right.2 - right.0) * (right.3 - right.1);
                let total = (weight_left + weight_right).max(1.0);
                left.4 = (left.4 * weight_left + right.4 * weight_right) / total;
                left.0 = left.0.min(right.0);
                left.1 = left.1.min(right.1);
                left.2 = left.2.max(right.2);
                left.3 = left.3.max(right.3);
                merged_any = true;
            } else {
                index += 1;
            }
        }
        if !merged_any {
            break;
        }
    }
    boxes
}

fn should_merge(left: &(f32, f32, f32, f32, f32), right: &(f32, f32, f32, f32, f32)) -> bool {
    let left_h = (left.3 - left.1).max(1.0);
    let right_h = (right.3 - right.1).max(1.0);
    let overlap_y = (left.3.min(right.3) - left.1.max(right.1)).max(0.0);
    if overlap_y < 0.45 * left_h.min(right_h) {
        return false;
    }
    let gap = if left.2 < right.0 {
        right.0 - left.2
    } else if right.2 < left.0 {
        left.0 - right.2
    } else {
        0.0
    };
    gap <= (1.2 * left_h.max(right_h)).max(8.0)
}

pub fn decode_ctc(values: &[f32], steps: usize, classes: usize, dict: &[String]) -> (String, f32) {
    if steps == 0 || classes == 0 || values.len() < steps * classes {
        return (String::new(), 0.0);
    }
    let mut text = String::new();
    let mut previous = usize::MAX;
    let mut score_sum = 0.0_f32;
    let mut emitted = 0_usize;
    for step in 0..steps {
        let row = &values[step * classes..(step + 1) * classes];
        let mut best_index = 0_usize;
        let mut best_score = f32::NEG_INFINITY;
        for (index, score) in row.iter().enumerate() {
            if score.is_finite() && *score > best_score {
                best_score = *score;
                best_index = index;
            }
        }
        if best_index != previous {
            if best_index != 0 {
                if best_index <= dict.len() {
                    text.push_str(&dict[best_index - 1]);
                } else if best_index == dict.len() + 1 {
                    text.push(' ');
                }
                score_sum += if row[best_index].is_finite() {
                    row[best_index].clamp(0.0, 1.0)
                } else {
                    0.0
                };
                emitted += 1;
            }
        }
        previous = best_index;
    }
    let confidence = if emitted > 0 {
        score_sum / emitted as f32
    } else {
        0.0
    };
    (text, confidence)
}

#[cfg(test)]
mod tests {
    use super::decode_ctc;

    #[test]
    fn decodes_ctc_with_blank_collapse_and_space() {
        let dict: Vec<String> = vec!["A".into(), "B".into()];
        // classes: 0 blank, 1 A, 2 B, 3 space
        let values = vec![
            0.9, 0.05, 0.05, 0.0, // blank
            0.1, 0.8, 0.1, 0.0, // A
            0.1, 0.7, 0.2, 0.0, // A repeat collapsed
            0.9, 0.05, 0.05, 0.0, // blank
            0.1, 0.8, 0.1, 0.0, // A again
            0.0, 0.05, 0.05, 0.9, // space
            0.05, 0.05, 0.9, 0.0, // B
        ];
        let (text, _score) = decode_ctc(&values, 7, 4, &dict);
        assert_eq!(text, "AA B");
    }
}
