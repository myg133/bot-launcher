#!/usr/bin/env bash
set -euo pipefail

# Download optional local ONNX demo models for bot-launcher-visiond:
# - YOLOv8n / YOLO11n (COCO object detection, PyTorch-free Rust ONNX runtime)
# - RF-DETR nano int8 (COCO object detection, Apache-2.0 model card)
# - PP-OCRv4 mobile detection + recognition + Chinese/English dictionary (Apache-2.0)
# Demo assets are stored under .cache/vision-models (ignored by git).
# Replace with properly licensed UI-specific models in production.
ROOT="$(cd "$(dirname "$0")/.." && pwd)"
DEST="${1:-$ROOT/.cache/vision-models}"
COCO_YAML_URL="https://raw.githubusercontent.com/ultralytics/ultralytics/main/ultralytics/cfg/datasets/coco.yaml"
SAMPLE_URL="https://raw.githubusercontent.com/ultralytics/ultralytics/main/ultralytics/assets/bus.jpg"

mkdir -p "$DEST/ocr" "$DEST/rfdetr"

fetch() {
  local target="$1" url="$2"
  if [ -s "$target" ]; then
    return 0
  fi
  echo "下载 $url"
  curl --http1.1 -fsSL --retry 3 --connect-timeout 15 --max-time 420 -o "$target.tmp" "$url"
  mv "$target.tmp" "$target"
}

verify() {
  local path="$1" expected="$2"
  local actual
  actual="$(sha256sum "$path" | awk '{print $1}')"
  if [ "$actual" != "$expected" ]; then
    echo "SHA-256 不匹配: $path" >&2
    echo "  期望 $expected" >&2
    echo "  实际 $actual" >&2
    exit 1
  fi
}

fetch "$DEST/yolov8n.onnx" "https://huggingface.co/s1777/yolo-v8n-onnx/resolve/main/yolov8n.onnx"
fetch "$DEST/yolo11n.onnx" "https://huggingface.co/aaurelions/yolo11n.onnx/resolve/main/yolo11n.onnx"
fetch "$DEST/ocr/ppocrv4_det.onnx" "https://huggingface.co/SWHL/RapidOCR/resolve/main/PP-OCRv4/ch_PP-OCRv4_det_infer.onnx"
fetch "$DEST/ocr/ppocrv4_rec.onnx" "https://huggingface.co/SWHL/RapidOCR/resolve/main/PP-OCRv4/ch_PP-OCRv4_rec_infer.onnx"
fetch "$DEST/ocr/ppocr_keys_v1.txt" "https://huggingface.co/webnn/PP-OCRv4-ONNX/resolve/main/ch_PP-OCR_keys_v1.txt"
fetch "$DEST/rfdetr/model_int8.onnx" "https://huggingface.co/onnx-community/rfdetr_nano-ONNX/resolve/main/onnx/model_int8.onnx"
fetch "$DEST/rfdetr/config.json" "https://huggingface.co/onnx-community/rfdetr_nano-ONNX/raw/main/config.json"
fetch "$DEST/rfdetr/preprocessor_config.json" "https://huggingface.co/onnx-community/rfdetr_nano-ONNX/raw/main/preprocessor_config.json"
fetch "$DEST/omniparser/icon_detect.onnx" "https://huggingface.co/onnx-community/OmniParser-v2.0_icon_detect/resolve/main/onnx/model.onnx"
fetch "$DEST/coco.yaml" "$COCO_YAML_URL"
fetch "$DEST/bus.jpg" "$SAMPLE_URL"

verify "$DEST/yolov8n.onnx" "dd48a79dd7fec8ca25fde4eca742ff7bca23b27e2e903eb23bc1d9f83a459bd2"
verify "$DEST/yolo11n.onnx" "5ad2aa77f7f678c06880f024444cb02f5eb53f991b4a64c819805c6c701fc9b8"
verify "$DEST/ocr/ppocrv4_det.onnx" "d2a7720d45a54257208b1e13e36a8479894cb74155a5efe29462512d42f49da9"
verify "$DEST/ocr/ppocrv4_rec.onnx" "48fc40f24f6d2a207a2b1091d3437eb3cc3eb6b676dc3ef9c37384005483683b"
verify "$DEST/ocr/ppocr_keys_v1.txt" "28b2362ad4ab2dc38769aa72feb535e3a9ddb3fd2a7585a05920e6393b1dc7f7"
verify "$DEST/rfdetr/model_int8.onnx" "b7ac65b911fdb07b2f3f17b4a4e3bfada76e202f8b9c536b91159945c9fea7e1"
verify "$DEST/omniparser/icon_detect.onnx" "c0d3d261e3368a5e51fe0d632c5d62e4bd4da489ac4b95fbbee450eb640e36fe"

if [ ! -s "$DEST/coco.names" ]; then
  awk '
    /^names:[[:space:]]*$/ { in_names=1; next }
    in_names && /^[[:space:]]+[0-9]+:/ {
      line=$0
      sub(/^[[:space:]]+[0-9]+:[[:space:]]*/, "", line)
      gsub(/^["'\'']|["'\'']$/, "", line)
      print line
      next
    }
    in_names && /^[^[:space:]]/ { exit }
  ' "$DEST/coco.yaml" > "$DEST/coco.names"
fi
labels="$(wc -l < "$DEST/coco.names" | tr -d '[:space:]')"
if [ "$labels" != "80" ]; then
  echo "COCO 标签数量异常: $labels（期望 80）" >&2
  exit 1
fi
ocr_dict_lines="$(awk 'END { print NR }' "$DEST/ocr/ppocr_keys_v1.txt")"
if [ "$ocr_dict_lines" != "6623" ]; then
  echo "PP-OCR 字典行数异常: $ocr_dict_lines（期望 6623）" >&2
  exit 1
fi
echo "视觉检测模型已就绪: $DEST（YOLOv8n / YOLO11n / RF-DETR nano int8 / OmniParser icon_detect / PP-OCRv4，COCO labels=$labels）"
