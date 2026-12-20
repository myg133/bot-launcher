//! Office document support: DOCX/XLSX/PPTX read, create, edit, validate, and
//! basic conversion, plus PDF text extraction via system poppler tools.
//!
//! OOXML containers are handled with a small built-in ZIP reader/writer so the
//! daemon does not depend on external office suites. All paths are resolved by
//! the tool layer inside the session workdir before reaching this module.

use flate2::read::DeflateDecoder;
use roxmltree::{Document, Node};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::collections::HashMap;
use std::io::Read;
use std::path::Path;
use std::process::Stdio;
use std::time::Duration;

const MAX_FILE_BYTES: usize = 20 * 1024 * 1024;
const MAX_XML_BYTES: usize = 20 * 1024 * 1024;
const MAX_UNZIPPED_BYTES: usize = 80 * 1024 * 1024;
const MAX_ZIP_ENTRIES: usize = 500;

pub struct OfficeError {
    pub code: &'static str,
    pub message: String,
    pub retryable: bool,
}

pub type OfficeResult<T = Value> = Result<T, OfficeError>;

fn error(code: &'static str, message: impl Into<String>, retryable: bool) -> OfficeError {
    OfficeError {
        code,
        message: message.into(),
        retryable,
    }
}

fn invalid_args(message: impl Into<String>) -> OfficeError {
    error("OFFICE_INVALID_ARGS", message, true)
}

fn invalid_document(message: impl Into<String>) -> OfficeError {
    error("OFFICE_INVALID_DOCUMENT", message, false)
}

fn io_error(context: &str, err: std::io::Error) -> OfficeError {
    error("OFFICE_IO_ERROR", format!("{context}: {err}"), true)
}

fn revision_of(bytes: &[u8]) -> String {
    let digest = Sha256::digest(bytes);
    let mut out = String::with_capacity(64);
    for byte in digest {
        use std::fmt::Write;
        let _ = write!(out, "{byte:02x}");
    }
    out
}

fn check_revision(bytes: &[u8], expected: Option<&str>) -> OfficeResult<String> {
    let revision = revision_of(bytes);
    if let Some(expected) = expected.filter(|value| !value.trim().is_empty()) {
        if !expected.eq_ignore_ascii_case(&revision) {
            return Err(error(
                "OFFICE_REVISION_CONFLICT",
                format!("文件版本已变化：期望 {expected}，当前 {revision}"),
                true,
            ));
        }
    }
    Ok(revision)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Format {
    Docx,
    Xlsx,
    Pptx,
    Pdf,
    Markdown,
    Text,
    Csv,
}

impl Format {
    fn from_path(path: &Path) -> Option<Self> {
        let ext = path
            .extension()
            .and_then(|value| value.to_str())?
            .to_ascii_lowercase();
        match ext.as_str() {
            "docx" => Some(Format::Docx),
            "xlsx" => Some(Format::Xlsx),
            "pptx" => Some(Format::Pptx),
            "pdf" => Some(Format::Pdf),
            "md" | "markdown" => Some(Format::Markdown),
            "txt" => Some(Format::Text),
            "csv" => Some(Format::Csv),
            _ => None,
        }
    }

    fn name(self) -> &'static str {
        match self {
            Format::Docx => "docx",
            Format::Xlsx => "xlsx",
            Format::Pptx => "pptx",
            Format::Pdf => "pdf",
            Format::Markdown => "markdown",
            Format::Text => "text",
            Format::Csv => "csv",
        }
    }
}

pub fn capabilities(format: Option<&str>) -> OfficeResult<Value> {
    let all = json!([
        {
            "id": "docx",
            "read": true,
            "create": true,
            "edit": true,
            "validate": true,
            "convert_to": ["markdown", "docx"]
        },
        {
            "id": "xlsx",
            "read": true,
            "create": true,
            "edit": true,
            "validate": true,
            "convert_to": ["markdown", "csv", "xlsx"]
        },
        {
            "id": "pptx",
            "read": true,
            "create": true,
            "edit": true,
            "validate": true,
            "convert_to": ["markdown", "pptx"]
        },
        {
            "id": "pdf",
            "read": true,
            "create": false,
            "edit": false,
            "validate": true,
            "convert_to": ["markdown", "txt"]
        },
        {
            "id": "markdown",
            "read": true,
            "create": true,
            "edit": false,
            "validate": true,
            "convert_to": ["markdown", "docx", "txt"]
        },
        {
            "id": "text",
            "read": true,
            "create": true,
            "edit": false,
            "validate": true,
            "convert_to": ["markdown", "docx", "txt"]
        },
        {
            "id": "csv",
            "read": true,
            "create": true,
            "edit": false,
            "validate": true,
            "convert_to": ["markdown", "docx", "xlsx", "csv"]
        }
    ]);
    let formats = match format.filter(|value| !value.trim().is_empty()) {
        Some(wanted) => {
            let wanted = wanted.trim().to_ascii_lowercase();
            if wanted == "md" {
                "markdown"
            } else {
                wanted.as_str()
            };
            let matched: Vec<Value> = all
                .as_array()
                .map(|items| {
                    items
                        .iter()
                        .filter(|item| {
                            item.get("id")
                                .and_then(Value::as_str)
                                .map(|id| id == wanted)
                                .unwrap_or(false)
                        })
                        .cloned()
                        .collect()
                })
                .unwrap_or_default();
            if matched.is_empty() {
                return Err(invalid_args(format!("不支持的格式: {wanted}")));
            }
            Value::Array(matched)
        }
        None => all,
    };
    Ok(json!({
        "ok": true,
        "formats": formats,
        "notes": [
            "OOXML 读写基于内置 ZIP/XML 实现，覆盖基础文本/表格/幻灯片结构",
            "PDF 文本读取依赖系统 pdftotext/pdfinfo",
            "未实现模板字段填充、复杂渲染检查与 PDF 生成"
        ]
    }))
}

pub async fn inspect(path: &Path, expected_revision: Option<&str>) -> OfficeResult<Value> {
    let bytes = load_file(path).await?;
    let revision = check_revision(&bytes, expected_revision)?;
    let format = Format::from_path(path)
        .ok_or_else(|| error("OFFICE_UNSUPPORTED_FORMAT", "不支持的文件格式", false))?;
    let summary = match format {
        Format::Docx => {
            let blocks = parse_docx(&bytes)?;
            json!({"blocks": blocks.len()})
        }
        Format::Xlsx => {
            let sheets = parse_xlsx(&bytes)?;
            let rows: usize = sheets
                .iter()
                .map(|sheet| sheet.rows.len())
                .sum();
            json!({"sheets": sheets.len(), "rows": rows,
                   "sheetNames": sheets.iter().map(|s| s.name.clone()).collect::<Vec<_>>()})
        }
        Format::Pptx => {
            let slides = parse_pptx(&bytes)?;
            json!({"slides": slides.len()})
        }
        Format::Pdf => {
            let pdf = extract_pdf(path, &bytes).await?;
            json!({"pages": pdf.pages})
        }
        Format::Markdown | Format::Text | Format::Csv => {
            let text = decode_text(&bytes, format)?;
            json!({"chars": text.chars().count(), "lines": text.lines().count()})
        }
    };
    Ok(json!({
        "ok": true,
        "path": path.to_string_lossy(),
        "format": format.name(),
        "size": bytes.len(),
        "revision": revision,
        "summary": summary
    }))
}

pub async fn read(
    path: &Path,
    expected_revision: Option<&str>,
    section: Option<&str>,
    sheet: Option<usize>,
    limit: Option<usize>,
) -> OfficeResult<Value> {
    let bytes = load_file(path).await?;
    let revision = check_revision(&bytes, expected_revision)?;
    let format = Format::from_path(path)
        .ok_or_else(|| error("OFFICE_UNSUPPORTED_FORMAT", "不支持的文件格式", false))?;
    let limit = limit.unwrap_or(2000).clamp(1, 5000);
    let section = section.unwrap_or("content");
    if !matches!(section, "content" | "structure") {
        return Err(invalid_args("section 只能是 content 或 structure"));
    }
    let content = match format {
        Format::Docx => {
            let blocks = parse_docx(&bytes)?;
            let truncated = blocks.len() > limit;
            let blocks: Vec<Value> = blocks.into_iter().take(limit).collect();
            let mut value = if section == "structure" {
                json!({"kind": "docx", "blocks": blocks.iter().map(block_summary).collect::<Vec<_>>()})
            } else {
                json!({"kind": "docx", "blocks": blocks, "text": docx_blocks_text(&blocks)})
            };
            if let Some(map) = value.as_object_mut() {
                map.insert("truncated".into(), json!(truncated));
            }
            value
        }
        Format::Xlsx => {
            let mut sheets = parse_xlsx(&bytes)?;
            if let Some(index) = sheet {
                if index >= sheets.len() {
                    return Err(invalid_args(format!("sheet 索引超出范围: {index}")));
                }
                sheets = vec![sheets.swap_remove(index)];
            }
            let truncated = sheets.iter().any(|item| item.rows.len() > limit);
            for item in &mut sheets {
                item.rows.truncate(limit);
            }
            if section == "structure" {
                json!({
                    "kind": "xlsx",
                    "sheets": sheets.iter().map(|item| json!({
                        "name": item.name,
                        "rows": item.rows.len(),
                        "columns": item.rows.iter().map(Vec::len).max().unwrap_or(0)
                    })).collect::<Vec<_>>(),
                    "truncated": truncated
                })
            } else {
                json!({
                    "kind": "xlsx",
                    "sheets": sheets.iter().map(|item| json!({"name": item.name, "rows": item.rows})).collect::<Vec<_>>(),
                    "text": xlsx_text(&sheets),
                    "truncated": truncated
                })
            }
        }
        Format::Pptx => {
            let slides = parse_pptx(&bytes)?;
            let truncated = slides.len() > limit;
            let mut slides = slides;
            slides.truncate(limit);
            if section == "structure" {
                json!({"kind": "pptx", "slides": slides.iter().map(|slide| json!({
                    "index": slide.index, "title": slide.title, "paragraphs": slide.paragraphs.len()
                })).collect::<Vec<_>>(), "truncated": truncated})
            } else {
                json!({"kind": "pptx", "slides": slides.iter().map(|slide| json!({
                    "index": slide.index, "title": slide.title,
                    "text": slide.paragraphs.join("\n"), "paragraphs": slide.paragraphs
                })).collect::<Vec<_>>(), "text": pptx_text(&slides), "truncated": truncated})
            }
        }
        Format::Pdf => {
            let pdf = extract_pdf(path, &bytes).await?;
            json!({
                "kind": "pdf",
                "pages": pdf.pages,
                "text": truncate_text(&pdf.text, 200_000),
                "truncated": pdf.text.chars().count() > 200_000
            })
        }
        Format::Markdown | Format::Text | Format::Csv => {
            let text = decode_text(&bytes, format)?;
            let truncated = text.chars().count() > 200_000;
            json!({
                "kind": "text",
                "text": truncate_text(&text, 200_000),
                "truncated": truncated
            })
        }
    };
    Ok(json!({
        "ok": true,
        "format": format.name(),
        "revision": revision,
        "content": content,
        "warnings": []
    }))
}

pub async fn preview(path: &Path, limit: Option<usize>) -> OfficeResult<Value> {
    let mut value = read(
        path,
        None,
        Some("content"),
        None,
        Some(limit.unwrap_or(20).clamp(1, 200)),
    )
    .await?;
    if let Some(obj) = value.as_object_mut() {
        obj.insert("preview".into(), json!(true));
    }
    Ok(value)
}

pub async fn validate(path: &Path, expected_revision: Option<&str>) -> OfficeResult<Value> {
    let bytes = load_file(path).await?;
    let revision = check_revision(&bytes, expected_revision)?;
    let format = Format::from_path(path)
        .ok_or_else(|| error("OFFICE_UNSUPPORTED_FORMAT", "不支持的文件格式", false))?;
    let mut errors: Vec<String> = Vec::new();
    match format {
        Format::Docx => {
            if let Err(message) = parse_docx(&bytes) {
                errors.push(message.message);
            }
        }
        Format::Xlsx => {
            if let Err(message) = parse_xlsx(&bytes) {
                errors.push(message.message);
            }
        }
        Format::Pptx => {
            if let Err(message) = parse_pptx(&bytes) {
                errors.push(message.message);
            }
        }
        Format::Pdf => {
            if !bytes.starts_with(b"%PDF-") {
                errors.push("缺少 PDF 文件头".into());
            }
            let tail = String::from_utf8_lossy(&bytes[bytes.len().saturating_sub(2048)..]);
            if !tail.contains("%%EOF") {
                errors.push("缺少 PDF 结束标记".into());
            }
        }
        Format::Markdown | Format::Text | Format::Csv => {
            if std::str::from_utf8(&bytes).is_err() {
                errors.push("文件不是合法的 UTF-8 文本".into());
            }
        }
    }
    let valid = errors.is_empty();
    Ok(json!({
        "ok": valid,
        "valid": valid,
        "format": format.name(),
        "revision": revision,
        "errors": errors
    }))
}

pub async fn create(path: &Path, content: &Value) -> OfficeResult<Value> {
    let existing_format = Format::from_path(path);
    if matches!(
        existing_format,
        Some(Format::Markdown | Format::Text | Format::Csv)
    ) {
        let text = match content {
            Value::String(text) => text.clone(),
            Value::Object(map) => map
                .get("text")
                .and_then(Value::as_str)
                .map(str::to_string)
                .ok_or_else(|| invalid_args("文本内容需要 content 字符串或 {text}"))?,
            _ => return Err(invalid_args("文本内容需要字符串或 {text}")),
        };
        let bytes = text.as_bytes();
        write_file(path, bytes).await?;
        return Ok(json!({
            "ok": true,
            "path": path.to_string_lossy(),
            "format": existing_format.unwrap().name(),
            "bytes": bytes.len(),
            "revision": revision_of(bytes)
        }));
    }
    let serialized_len = serde_json::to_vec(content).map(|v| v.len()).unwrap_or(0);
    if serialized_len > 2 * 1024 * 1024 {
        return Err(error("OFFICE_CONTENT_LIMIT", "文档内容超过 2MB 上限", false));
    }
    let object = content
        .as_object()
        .ok_or_else(|| invalid_args("content 必须是对象或文本"))?;
    let kind = object
        .get("kind")
        .and_then(Value::as_str)
        .ok_or_else(|| invalid_args("content 缺少 kind"))?;
    let format = match kind {
        "docx" => Format::Docx,
        "xlsx" => Format::Xlsx,
        "pptx" => Format::Pptx,
        other => return Err(invalid_args(format!("content.kind 不支持: {other}"))),
    };
    if let Some(existing) = existing_format {
        if existing != format {
            return Err(invalid_args(format!(
                "文件扩展名格式 {} 与 content.kind {} 不一致",
                existing.name(),
                format.name()
            )));
        }
    }
    let bytes = match format {
        Format::Docx => build_docx(content)?,
        Format::Xlsx => build_xlsx(content)?,
        Format::Pptx => build_pptx(content)?,
        _ => unreachable!(),
    };
    write_file(path, &bytes).await?;
    Ok(json!({
        "ok": true,
        "path": path.to_string_lossy(),
        "format": format.name(),
        "bytes": bytes.len(),
        "revision": revision_of(&bytes)
    }))
}

pub async fn edit(
    path: &Path,
    output_path: Option<&Path>,
    expected_revision: Option<&str>,
    operations: &Value,
) -> OfficeResult<Value> {
    let bytes = load_file(path).await?;
    check_revision(&bytes, expected_revision)?;
    let format = Format::from_path(path)
        .ok_or_else(|| error("OFFICE_UNSUPPORTED_FORMAT", "不支持的文件格式", false))?;
    let ops = operations
        .as_array()
        .ok_or_else(|| invalid_args("operations 必须是数组"))?;
    if ops.is_empty() || ops.len() > 100 {
        return Err(invalid_args("operations 数量应为 1–100"));
    }
    let (new_bytes, summary) = match format {
        Format::Docx => {
            let mut blocks = parse_docx(&bytes)?;
            apply_docx_ops(&mut blocks, ops)?;
            let content = json!({"kind": "docx", "blocks": blocks});
            (build_docx(&content)?, json!({"blocks": blocks.len()}))
        }
        Format::Xlsx => {
            let mut sheets = parse_xlsx(&bytes)?;
            apply_xlsx_ops(&mut sheets, ops)?;
            let content = json!({
                "kind": "xlsx",
                "sheets": sheets.iter().map(|sheet| json!({"name": sheet.name, "rows": sheet.rows})).collect::<Vec<_>>()
            });
            (build_xlsx(&content)?, json!({"sheets": sheets.len()}))
        }
        Format::Pptx => {
            let mut slides = parse_pptx(&bytes)?;
            apply_pptx_ops(&mut slides, ops)?;
            let content = json!({
                "kind": "pptx",
                "slides": slides.iter().map(|slide| json!({
                    "title": slide.title,
                    "text": slide.paragraphs.join("\n")
                })).collect::<Vec<_>>()
            });
            (build_pptx(&content)?, json!({"slides": slides.len()}))
        }
        Format::Pdf | Format::Markdown | Format::Text | Format::Csv => {
            return Err(error(
                "OFFICE_UNSUPPORTED_FORMAT",
                "该格式暂不支持 office_edit 操作",
                false,
            ));
        }
    };
    let target = output_path.unwrap_or(path);
    if let Some(target_format) = Format::from_path(target) {
        if target_format != format {
            return Err(invalid_args("outputPath 扩展名必须与源文档格式一致"));
        }
    }
    write_file(target, &new_bytes).await?;
    Ok(json!({
        "ok": true,
        "path": path.to_string_lossy(),
        "outputPath": target.to_string_lossy(),
        "format": format.name(),
        "bytes": new_bytes.len(),
        "revision": revision_of(&new_bytes),
        "summary": summary,
        "operations": ops.len()
    }))
}

pub async fn convert(
    path: &Path,
    to: &str,
    output_path: Option<&Path>,
    expected_revision: Option<&str>,
) -> OfficeResult<Value> {
    let bytes = load_file(path).await?;
    check_revision(&bytes, expected_revision)?;
    let source = Format::from_path(path)
        .ok_or_else(|| error("OFFICE_UNSUPPORTED_FORMAT", "不支持的文件格式", false))?;
    let to = to.trim().to_ascii_lowercase();
    let to = match to.as_str() {
        "md" | "markdown" => "markdown",
        "txt" | "text" => "text",
        "csv" => "csv",
        "docx" => "docx",
        "xlsx" => "xlsx",
        "pptx" => "pptx",
        "pdf" => "pdf",
        other => return Err(invalid_args(format!("to 不支持: {other}"))),
    };
    let output = output_path
        .map(Path::to_path_buf)
        .unwrap_or_else(|| default_convert_path(path, to));
    let (written, format_name) = match to {
        "markdown" => {
            let markdown = match source {
                Format::Docx => docx_blocks_markdown(&parse_docx(&bytes)?),
                Format::Xlsx => xlsx_markdown(&parse_xlsx(&bytes)?),
                Format::Pptx => pptx_markdown(&parse_pptx(&bytes)?),
                Format::Pdf => extract_pdf(path, &bytes).await?.text,
                Format::Markdown | Format::Text | Format::Csv => decode_text(&bytes, source)?,
            };
            (markdown.into_bytes(), "markdown")
        }
        "text" => {
            let text = match source {
                Format::Docx => docx_blocks_text(&parse_docx(&bytes)?),
                Format::Xlsx => xlsx_text(&parse_xlsx(&bytes)?),
                Format::Pptx => pptx_text(&parse_pptx(&bytes)?),
                Format::Pdf => extract_pdf(path, &bytes).await?.text,
                Format::Markdown | Format::Text | Format::Csv => decode_text(&bytes, source)?,
            };
            (text.into_bytes(), "text")
        }
        "csv" => {
            let text = match source {
                Format::Xlsx => xlsx_csv(&parse_xlsx(&bytes)?),
                Format::Csv => decode_text(&bytes, source)?,
                _ => {
                    return Err(error(
                        "OFFICE_UNSUPPORTED_CONVERT",
                        format!("{} -> csv 暂不支持", source.name()),
                        false,
                    ))
                }
            };
            (text.into_bytes(), "csv")
        }
        "docx" => {
            let content = match source {
                Format::Docx => {
                    let blocks = parse_docx(&bytes)?;
                    json!({"kind": "docx", "blocks": blocks})
                }
                Format::Markdown | Format::Text | Format::Csv => {
                    let text = decode_text(&bytes, source)?;
                    json!({"kind": "docx", "blocks": text_to_docx_blocks(&text)})
                }
                _ => {
                    return Err(error(
                        "OFFICE_UNSUPPORTED_CONVERT",
                        format!("{} -> docx 暂不支持", source.name()),
                        false,
                    ))
                }
            };
            (build_docx(&content)?, "docx")
        }
        "xlsx" => {
            let content = match source {
                Format::Xlsx => {
                    let sheets = parse_xlsx(&bytes)?;
                    json!({
                        "kind": "xlsx",
                        "sheets": sheets.iter().map(|sheet| json!({"name": sheet.name, "rows": sheet.rows})).collect::<Vec<_>>()
                    })
                }
                Format::Csv => {
                    let text = decode_text(&bytes, source)?;
                    let rows = parse_csv(&text);
                    json!({"kind": "xlsx", "sheets": [{"name": "Sheet1", "rows": rows}]})
                }
                _ => {
                    return Err(error(
                        "OFFICE_UNSUPPORTED_CONVERT",
                        format!("{} -> xlsx 暂不支持", source.name()),
                        false,
                    ))
                }
            };
            (build_xlsx(&content)?, "xlsx")
        }
        "pptx" => match source {
            Format::Pptx => (bytes.clone(), "pptx"),
            _ => {
                return Err(error(
                    "OFFICE_UNSUPPORTED_CONVERT",
                    format!("{} -> pptx 暂不支持", source.name()),
                    false,
                ))
            }
        },
        "pdf" => {
            return Err(error(
                "OFFICE_UNSUPPORTED_CONVERT",
                "PDF 生成暂未实现（没有可用的本地转换器）",
                false,
            ))
        }
        _ => unreachable!(),
    };
    write_file(&output, &written).await?;
    Ok(json!({
        "ok": true,
        "path": path.to_string_lossy(),
        "outputPath": output.to_string_lossy(),
        "format": format_name,
        "bytes": written.len(),
        "revision": revision_of(&written)
    }))
}

fn default_convert_path(path: &Path, to: &str) -> std::path::PathBuf {
    let extension = match to {
        "markdown" => "md",
        "text" => "txt",
        other => other,
    };
    path.with_extension(extension)
}

async fn load_file(path: &Path) -> OfficeResult<Vec<u8>> {
    let metadata = tokio::fs::metadata(path).await.map_err(|err| {
        if err.kind() == std::io::ErrorKind::NotFound {
            error("OFFICE_FILE_NOT_FOUND", format!("文件不存在: {}", path.display()), true)
        } else {
            io_error("读取文件元数据失败", err)
        }
    })?;
    if metadata.len() > MAX_FILE_BYTES as u64 {
        return Err(error("OFFICE_FILE_LIMIT", "文件超过 20MB 上限", false));
    }
    tokio::fs::read(path)
        .await
        .map_err(|err| io_error("读取文档失败", err))
}

async fn write_file(path: &Path, bytes: &[u8]) -> OfficeResult<()> {
    if let Some(parent) = path.parent() {
        tokio::fs::create_dir_all(parent)
            .await
            .map_err(|err| io_error("创建输出目录失败", err))?;
    }
    tokio::fs::write(path, bytes)
        .await
        .map_err(|err| io_error("写入文档失败", err))
}

fn truncate_text(text: &str, max_chars: usize) -> String {
    if text.chars().count() <= max_chars {
        return text.to_string();
    }
    let mut out: String = text.chars().take(max_chars).collect();
    out.push_str("\n…（已截断）");
    out
}

// ─────────────────────────── ZIP container ───────────────────────────

fn read_u16(bytes: &[u8], offset: usize) -> Option<u16> {
    bytes
        .get(offset..offset + 2)
        .and_then(|slice| slice.try_into().ok())
        .map(u16::from_le_bytes)
}

fn read_u32(bytes: &[u8], offset: usize) -> Option<u32> {
    bytes
        .get(offset..offset + 4)
        .and_then(|slice| slice.try_into().ok())
        .map(u32::from_le_bytes)
}

fn read_zip(bytes: &[u8]) -> OfficeResult<HashMap<String, Vec<u8>>> {
    if bytes.len() < 22 {
        return Err(invalid_document("ZIP 文件过短"));
    }
    let search_start = bytes.len().saturating_sub(65_557);
    let mut eocd = None;
    for offset in (search_start..=bytes.len() - 22).rev() {
        if &bytes[offset..offset + 4] == b"PK\x05\x06" {
            eocd = Some(offset);
            break;
        }
    }
    let eocd = eocd.ok_or_else(|| invalid_document("找不到 ZIP 中央目录结尾"))?;
    let total_entries = read_u16(bytes, eocd + 10)
        .ok_or_else(|| invalid_document("ZIP EOCD 损坏"))? as usize;
    if total_entries > MAX_ZIP_ENTRIES {
        return Err(error("OFFICE_ARCHIVE_LIMIT", "ZIP 条目数超过上限", false));
    }
    if total_entries == 0xFFFF {
        return Err(error("OFFICE_UNSUPPORTED_FORMAT", "暂不支持 ZIP64", false));
    }
    let cd_size = read_u32(bytes, eocd + 12).ok_or_else(|| invalid_document("ZIP EOCD 损坏"))? as usize;
    let cd_offset = read_u32(bytes, eocd + 16).ok_or_else(|| invalid_document("ZIP EOCD 损坏"))? as usize;
    let cd_end = cd_offset
        .checked_add(cd_size)
        .ok_or_else(|| invalid_document("ZIP 中央目录越界"))?;
    if cd_end > bytes.len() {
        return Err(invalid_document("ZIP 中央目录越界"));
    }
    let mut entries = HashMap::new();
    let mut cursor = cd_offset;
    let mut total_unzipped = 0usize;
    for _ in 0..total_entries {
        if cursor + 46 > cd_end || &bytes[cursor..cursor + 4] != b"PK\x01\x02" {
            return Err(invalid_document("ZIP 中央目录条目损坏"));
        }
        let method = read_u16(bytes, cursor + 10).unwrap_or(0);
        let compressed_size = read_u32(bytes, cursor + 20).unwrap_or(0) as usize;
        let uncompressed_size = read_u32(bytes, cursor + 24).unwrap_or(0) as usize;
        let name_len = read_u16(bytes, cursor + 28).unwrap_or(0) as usize;
        let extra_len = read_u16(bytes, cursor + 30).unwrap_or(0) as usize;
        let comment_len = read_u16(bytes, cursor + 32).unwrap_or(0) as usize;
        let local_offset = read_u32(bytes, cursor + 42).unwrap_or(0) as usize;
        let name_start = cursor + 46;
        let name_end = name_start + name_len;
        if name_end > cd_end {
            return Err(invalid_document("ZIP 条目标志越界"));
        }
        let name = String::from_utf8_lossy(&bytes[name_start..name_end]).to_string();
        cursor = name_end + extra_len + comment_len;
        if local_offset + 30 > bytes.len() || &bytes[local_offset..local_offset + 4] != b"PK\x03\x04" {
            return Err(invalid_document("ZIP 本地文件头损坏"));
        }
        let local_name_len = read_u16(bytes, local_offset + 26).unwrap_or(0) as usize;
        let local_extra_len = read_u16(bytes, local_offset + 28).unwrap_or(0) as usize;
        let data_start = local_offset
            .checked_add(30 + local_name_len + local_extra_len)
            .ok_or_else(|| invalid_document("ZIP 数据偏移越界"))?;
        let data_end = data_start
            .checked_add(compressed_size)
            .ok_or_else(|| invalid_document("ZIP 数据大小越界"))?;
        if data_end > bytes.len() {
            return Err(invalid_document("ZIP 数据超出文件范围"));
        }
        if uncompressed_size > MAX_XML_BYTES {
            return Err(error("OFFICE_ARCHIVE_LIMIT", "ZIP 条目解压后过大", false));
        }
        total_unzipped = total_unzipped.saturating_add(uncompressed_size);
        if total_unzipped > MAX_UNZIPPED_BYTES {
            return Err(error("OFFICE_ARCHIVE_LIMIT", "ZIP 解压总大小超过上限", false));
        }
        let compressed = &bytes[data_start..data_end];
        let data = match method {
            0 => compressed.to_vec(),
            8 => {
                let mut decoder = DeflateDecoder::new(compressed);
                let mut out = Vec::with_capacity(uncompressed_size.min(1024 * 1024));
                let mut buffer = [0u8; 8192];
                loop {
                    let read = decoder
                        .read(&mut buffer)
                        .map_err(|err| invalid_document(format!("ZIP 解压失败: {err}")))?;
                    if read == 0 {
                        break;
                    }
                    if out.len() + read > MAX_XML_BYTES {
                        return Err(error("OFFICE_ARCHIVE_LIMIT", "ZIP 条目解压后过大", false));
                    }
                    out.extend_from_slice(&buffer[..read]);
                }
                out
            }
            other => {
                return Err(error(
                    "OFFICE_UNSUPPORTED_FORMAT",
                    format!("不支持的 ZIP 压缩方式: {other}"),
                    false,
                ))
            }
        };
        entries.insert(name, data);
    }
    Ok(entries)
}

fn write_zip(entries: &[(String, Vec<u8>)]) -> OfficeResult<Vec<u8>> {
    if entries.len() > MAX_ZIP_ENTRIES {
        return Err(error("OFFICE_ARCHIVE_LIMIT", "ZIP 条目数超过上限", false));
    }
    let mut out = Vec::new();
    let mut central = Vec::new();
    for (name, data) in entries {
        let name_bytes = name.as_bytes();
        let crc = crc32fast::hash(data);
        let offset = out.len() as u32;
        // Local file header
        out.extend_from_slice(b"PK\x03\x04");
        out.extend_from_slice(&20u16.to_le_bytes());
        out.extend_from_slice(&0x0800u16.to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes()); // stored
        out.extend_from_slice(&0u16.to_le_bytes());
        out.extend_from_slice(&0x0021u16.to_le_bytes());
        out.extend_from_slice(&crc.to_le_bytes());
        out.extend_from_slice(&(data.len() as u32).to_le_bytes());
        out.extend_from_slice(&(data.len() as u32).to_le_bytes());
        out.extend_from_slice(&(name_bytes.len() as u16).to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes());
        out.extend_from_slice(name_bytes);
        out.extend_from_slice(data);
        // Central directory header
        central.extend_from_slice(b"PK\x01\x02");
        central.extend_from_slice(&20u16.to_le_bytes());
        central.extend_from_slice(&20u16.to_le_bytes());
        central.extend_from_slice(&0x0800u16.to_le_bytes());
        central.extend_from_slice(&0u16.to_le_bytes());
        central.extend_from_slice(&0u16.to_le_bytes());
        central.extend_from_slice(&0x0021u16.to_le_bytes());
        central.extend_from_slice(&crc.to_le_bytes());
        central.extend_from_slice(&(data.len() as u32).to_le_bytes());
        central.extend_from_slice(&(data.len() as u32).to_le_bytes());
        central.extend_from_slice(&(name_bytes.len() as u16).to_le_bytes());
        central.extend_from_slice(&0u16.to_le_bytes());
        central.extend_from_slice(&0u16.to_le_bytes());
        central.extend_from_slice(&0u16.to_le_bytes());
        central.extend_from_slice(&0u16.to_le_bytes());
        central.extend_from_slice(&0u32.to_le_bytes());
        central.extend_from_slice(&offset.to_le_bytes());
        central.extend_from_slice(name_bytes);
    }
    let cd_offset = out.len() as u32;
    let cd_size = central.len() as u32;
    out.extend_from_slice(&central);
    out.extend_from_slice(b"PK\x05\x06");
    out.extend_from_slice(&0u16.to_le_bytes());
    out.extend_from_slice(&0u16.to_le_bytes());
    out.extend_from_slice(&(entries.len() as u16).to_le_bytes());
    out.extend_from_slice(&(entries.len() as u16).to_le_bytes());
    out.extend_from_slice(&cd_size.to_le_bytes());
    out.extend_from_slice(&cd_offset.to_le_bytes());
    out.extend_from_slice(&0u16.to_le_bytes());
    Ok(out)
}

// ─────────────────────────── XML helpers ───────────────────────────

fn xml_escape_text(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for ch in text.chars() {
        match ch {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '\r' => {}
            other => out.push(other),
        }
    }
    out
}

fn xml_escape_attr(text: &str) -> String {
    xml_escape_text(text).replace('"', "&quot;")
}

fn parse_xml<'a>(bytes: &'a [u8], part: &str) -> OfficeResult<Document<'a>> {
    let text = std::str::from_utf8(bytes)
        .map_err(|_| invalid_document(format!("{part} 不是合法 UTF-8")))?;
    if text.contains("<!DOCTYPE") || text.contains("<!ENTITY") {
        return Err(error(
            "OFFICE_XML_ENTITIES_FORBIDDEN",
            "OOXML 中不允许 DOCTYPE/ENTITY",
            false,
        ));
    }
    Document::parse(text).map_err(|err| invalid_document(format!("{part} XML 无效: {err}")))
}

fn attr_any_ns<'a>(node: Node<'a, 'a>, name: &str) -> Option<&'a str> {
    node.attributes()
        .find(|attr| attr.name() == name)
        .map(|attr| attr.value())
}

fn child_text(node: Node<'_, '_>) -> String {
    node.children()
        .filter(|child| child.is_text())
        .filter_map(|child| child.text())
        .collect::<String>()
}

// ─────────────────────────── DOCX ───────────────────────────

#[derive(Clone, Debug)]
struct DocxBlock {
    kind: String,
    text: String,
    level: Option<u8>,
    rows: Vec<Vec<String>>,
}

fn parse_docx(bytes: &[u8]) -> OfficeResult<Vec<Value>> {
    let zip = read_zip(bytes)?;
    let document = zip
        .get("word/document.xml")
        .ok_or_else(|| invalid_document("DOCX 缺少 word/document.xml"))?;
    let doc = parse_xml(document, "word/document.xml")?;
    let mut blocks = Vec::new();
    let root = doc.root_element();
    collect_docx_blocks(root, &mut blocks)?;
    blocks
        .into_iter()
        .map(|block| match block.kind.as_str() {
            "heading" => Ok(json!({
                "type": "heading",
                "text": block.text,
                "level": block.level.unwrap_or(1)
            })),
            "table" => Ok(json!({"type": "table", "rows": block.rows})),
            _ => Ok(json!({"type": "paragraph", "text": block.text})),
        })
        .collect()
}

fn collect_docx_blocks(node: Node<'_, '_>, blocks: &mut Vec<DocxBlock>) -> OfficeResult<()> {
    for child in node.children().filter(Node::is_element) {
        let name = child.tag_name().name();
        match name {
            "p" => {
                let text = docx_paragraph_text(child);
                if text.trim().is_empty() {
                    continue;
                }
                let style = child
                    .children()
                    .filter(Node::is_element)
                    .find(|node| node.tag_name().name() == "pPr")
                    .and_then(|p_pr| {
                        p_pr.children()
                            .filter(Node::is_element)
                            .find(|node| node.tag_name().name() == "pStyle")
                    })
                    .and_then(|style| attr_any_ns(style, "val"))
                    .unwrap_or("");
                let lower = style.to_ascii_lowercase();
                if let Some(rest) = lower.strip_prefix("heading") {
                    let level = rest
                        .chars()
                        .find(|ch| ch.is_ascii_digit())
                        .and_then(|ch| ch.to_digit(10))
                        .unwrap_or(1)
                        .clamp(1, 6) as u8;
                    blocks.push(DocxBlock {
                        kind: "heading".into(),
                        text,
                        level: Some(level),
                        rows: Vec::new(),
                    });
                } else {
                    blocks.push(DocxBlock {
                        kind: "paragraph".into(),
                        text,
                        level: None,
                        rows: Vec::new(),
                    });
                }
            }
            "tbl" => {
                let mut rows = Vec::new();
                for row in child
                    .children()
                    .filter(|node| node.is_element() && node.tag_name().name() == "tr")
                {
                    let mut cells = Vec::new();
                    for cell in row
                        .children()
                        .filter(|node| node.is_element() && node.tag_name().name() == "tc")
                    {
                        let mut parts = Vec::new();
                        for paragraph in cell
                            .descendants()
                            .filter(|node| node.is_element() && node.tag_name().name() == "p")
                        {
                            let text = docx_paragraph_text(paragraph);
                            if !text.trim().is_empty() {
                                parts.push(text);
                            }
                        }
                        cells.push(parts.join("\n"));
                    }
                    if !cells.is_empty() {
                        rows.push(cells);
                    }
                }
                if !rows.is_empty() {
                    blocks.push(DocxBlock {
                        kind: "table".into(),
                        text: String::new(),
                        level: None,
                        rows,
                    });
                }
            }
            _ => collect_docx_blocks(child, blocks)?,
        }
    }
    Ok(())
}

fn docx_paragraph_text(paragraph: Node<'_, '_>) -> String {
    let mut text = String::new();
    for node in paragraph.descendants().filter(Node::is_element) {
        match node.tag_name().name() {
            "t" => text.push_str(&child_text(node)),
            "tab" => text.push('\t'),
            "br" | "cr" => text.push('\n'),
            _ => {}
        }
    }
    text
}

fn block_summary(block: &Value) -> Value {
    json!({
        "type": block.get("type").cloned().unwrap_or(json!("paragraph")),
        "text": block.get("text").and_then(Value::as_str).map(|t| truncate_text(t, 120)),
        "level": block.get("level").cloned().unwrap_or(Value::Null),
        "rows": block.get("rows").and_then(Value::as_array).map(Vec::len).unwrap_or(0)
    })
}

fn docx_blocks_text(blocks: &[Value]) -> String {
    let mut out = Vec::new();
    for block in blocks {
        match block.get("type").and_then(Value::as_str).unwrap_or("paragraph") {
            "table" => {
                if let Some(rows) = block.get("rows").and_then(Value::as_array) {
                    for row in rows {
                        if let Some(cells) = row.as_array() {
                            out.push(
                                cells
                                    .iter()
                                    .map(|cell| cell.as_str().unwrap_or("").to_string())
                                    .collect::<Vec<_>>()
                                    .join("\t"),
                            );
                        }
                    }
                }
            }
            _ => out.push(
                block
                    .get("text")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_string(),
            ),
        }
    }
    out.join("\n\n")
}

fn build_docx(content: &Value) -> OfficeResult<Vec<u8>> {
    let object = content
        .as_object()
        .ok_or_else(|| invalid_args("content 必须是对象"))?;
    let blocks = object
        .get("blocks")
        .and_then(Value::as_array)
        .ok_or_else(|| invalid_args("docx content 缺少 blocks 数组"))?;
    if blocks.len() > 2000 {
        return Err(error("OFFICE_CONTENT_LIMIT", "blocks 超过 2000 项", false));
    }
    let mut body = String::new();
    for (index, block) in blocks.iter().enumerate() {
        let block_obj = block
            .as_object()
            .ok_or_else(|| invalid_args(format!("blocks[{index}] 必须是对象")))?;
        let block_type = block_obj
            .get("type")
            .and_then(Value::as_str)
            .unwrap_or("paragraph");
        match block_type {
            "paragraph" => {
                let text = block_obj
                    .get("text")
                    .and_then(Value::as_str)
                    .ok_or_else(|| invalid_args(format!("blocks[{index}] 缺少 text")))?;
                body.push_str(&docx_paragraph_xml(None, text));
            }
            "heading" => {
                let text = block_obj
                    .get("text")
                    .and_then(Value::as_str)
                    .ok_or_else(|| invalid_args(format!("blocks[{index}] 缺少 text")))?;
                let level = block_obj
                    .get("level")
                    .and_then(Value::as_u64)
                    .unwrap_or(1)
                    .clamp(1, 6) as u8;
                body.push_str(&docx_paragraph_xml(Some(level), text));
            }
            "table" => {
                let rows = block_obj
                    .get("rows")
                    .and_then(Value::as_array)
                    .ok_or_else(|| invalid_args(format!("blocks[{index}] 缺少 rows")))?;
                if rows.is_empty() || rows.len() > 1000 {
                    return Err(error("OFFICE_CONTENT_LIMIT", "表格行数应为 1–1000", false));
                }
                body.push_str("<w:tbl><w:tblPr><w:tblW w:w=\"0\" w:type=\"auto\"/></w:tblPr>");
                for row in rows {
                    let cells = row
                        .as_array()
                        .ok_or_else(|| invalid_args("表格行必须是数组"))?;
                    if cells.len() > 50 {
                        return Err(error("OFFICE_CONTENT_LIMIT", "表格列数最多 50", false));
                    }
                    body.push_str("<w:tr>");
                    for cell in cells {
                        let text = cell.as_str().unwrap_or("");
                        body.push_str("<w:tc><w:p><w:r><w:t xml:space=\"preserve\">");
                        body.push_str(&xml_escape_text(text));
                        body.push_str("</w:t></w:r></w:p></w:tc>");
                    }
                    body.push_str("</w:tr>");
                }
                body.push_str("</w:tbl>");
            }
            other => {
                return Err(invalid_args(format!(
                    "不支持的 docx block 类型: {other}"
                )))
            }
        }
    }
    let document_xml = format!(
        "<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"yes\"?>\
         <w:document xmlns:w=\"http://schemas.openxmlformats.org/wordprocessingml/2006/main\">\
         <w:body>{body}<w:sectPr><w:pgSz w:w=\"12240\" w:h=\"15840\"/>\
         <w:pgMar w:top=\"1440\" w:right=\"1440\" w:bottom=\"1440\" w:left=\"1440\" \
         w:header=\"720\" w:footer=\"720\" w:gutter=\"0\"/></w:sectPr></w:body></w:document>"
    );
    let styles = docx_styles_xml();
    let content_types = content_types_xml(&[
        ("/word/document.xml", "application/vnd.openxmlformats-officedocument.wordprocessingml.document.main+xml"),
        ("/word/styles.xml", "application/vnd.openxmlformats-officedocument.wordprocessingml.styles+xml"),
    ]);
    let root_rels = relationships_xml(&[(
        "rId1",
        "http://schemas.openxmlformats.org/officeDocument/2006/relationships/officeDocument",
        "word/document.xml",
    )]);
    let document_rels = relationships_xml(&[(
        "rId1",
        "http://schemas.openxmlformats.org/officeDocument/2006/relationships/styles",
        "styles.xml",
    )]);
    write_zip(&[
        ("[Content_Types].xml".into(), content_types.into_bytes()),
        ("_rels/.rels".into(), root_rels.into_bytes()),
        ("word/document.xml".into(), document_xml.into_bytes()),
        ("word/styles.xml".into(), styles.into_bytes()),
        ("word/_rels/document.xml.rels".into(), document_rels.into_bytes()),
    ])
}

fn docx_paragraph_xml(level: Option<u8>, text: &str) -> String {
    let mut xml = String::from("<w:p>");
    if let Some(level) = level {
        xml.push_str(&format!(
            "<w:pPr><w:pStyle w:val=\"Heading{}\"/></w:pPr>",
            level.clamp(1, 6)
        ));
    }
    let mut first = true;
    for line in text.split('\n') {
        if !first {
            xml.push_str("<w:r><w:br/></w:r>");
        }
        first = false;
        if !line.is_empty() {
            xml.push_str("<w:r><w:t xml:space=\"preserve\">");
            xml.push_str(&xml_escape_text(line));
            xml.push_str("</w:t></w:r>");
        }
    }
    xml.push_str("</w:p>");
    xml
}

fn docx_styles_xml() -> String {
    let mut styles = String::from(
        "<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"yes\"?>\
         <w:styles xmlns:w=\"http://schemas.openxmlformats.org/wordprocessingml/2006/main\">\
         <w:style w:type=\"paragraph\" w:default=\"1\" w:styleId=\"Normal\">\
         <w:name w:val=\"Normal\"/></w:style>",
    );
    let sizes = [32, 28, 24, 22, 20, 20];
    for (index, size) in sizes.iter().enumerate() {
        let level = index + 1;
        styles.push_str(&format!(
            "<w:style w:type=\"paragraph\" w:styleId=\"Heading{level}\">\
             <w:name w:val=\"heading {level}\"/><w:basedOn w:val=\"Normal\"/>\
             <w:next w:val=\"Normal\"/><w:qFormat/><w:rPr><w:b/><w:sz w:val=\"{size}\"/></w:rPr></w:style>"
        ));
    }
    styles.push_str("</w:styles>");
    styles
}

fn apply_docx_ops(blocks: &mut Vec<Value>, ops: &[Value]) -> OfficeResult<()> {
    for (index, op) in ops.iter().enumerate() {
        let obj = op
            .as_object()
            .ok_or_else(|| invalid_args(format!("operations[{index}] 必须是对象")))?;
        let op_type = obj
            .get("type")
            .and_then(Value::as_str)
            .ok_or_else(|| invalid_args(format!("operations[{index}] 缺少 type")))?;
        match op_type {
            "append_paragraph" | "append_heading" => {
                let text = obj
                    .get("text")
                    .and_then(Value::as_str)
                    .ok_or_else(|| invalid_args("append 操作缺少 text"))?;
                if op_type == "append_heading" {
                    let level = obj.get("level").and_then(Value::as_u64).unwrap_or(1).clamp(1, 6);
                    blocks.push(json!({"type": "heading", "text": text, "level": level}));
                } else {
                    blocks.push(json!({"type": "paragraph", "text": text}));
                }
            }
            "replace_text" => {
                let old_text = obj
                    .get("oldText")
                    .and_then(Value::as_str)
                    .filter(|value| !value.is_empty())
                    .ok_or_else(|| invalid_args("replace_text 需要 oldText"))?;
                let new_text = obj.get("newText").and_then(Value::as_str).unwrap_or("");
                let mut replaced = 0usize;
                for block in blocks.iter_mut() {
                    match block.get("type").and_then(Value::as_str).unwrap_or("paragraph") {
                        "paragraph" | "heading" => {
                            if let Some(text) = block.get("text").and_then(Value::as_str) {
                                if text.contains(old_text) {
                                    replaced += text.matches(old_text).count();
                                    let updated = text.replace(old_text, new_text);
                                    block["text"] = json!(updated);
                                }
                            }
                        }
                        "table" => {
                            if let Some(rows) = block.get_mut("rows").and_then(Value::as_array_mut) {
                                for row in rows {
                                    if let Some(cells) = row.as_array_mut() {
                                        for cell in cells {
                                            if let Some(text) = cell.as_str() {
                                                if text.contains(old_text) {
                                                    replaced += text.matches(old_text).count();
                                                    *cell = json!(text.replace(old_text, new_text));
                                                }
                                            }
                                        }
                                    }
                                }
                            }
                        }
                        _ => {}
                    }
                }
                if replaced == 0 {
                    return Err(error("OFFICE_TARGET_MISSING", "没有找到要替换的文本", true));
                }
            }
            other => return Err(invalid_args(format!("不支持的 docx 操作: {other}"))),
        }
    }
    Ok(())
}

// ─────────────────────────── XLSX ───────────────────────────

#[derive(Clone, Debug, Default)]
struct Sheet {
    name: String,
    rows: Vec<Vec<Value>>,
}

fn parse_xlsx(bytes: &[u8]) -> OfficeResult<Vec<Sheet>> {
    let zip = read_zip(bytes)?;
    let workbook = zip
        .get("xl/workbook.xml")
        .ok_or_else(|| invalid_document("XLSX 缺少 xl/workbook.xml"))?;
    let workbook_doc = parse_xml(workbook, "xl/workbook.xml")?;
    let rels = zip
        .get("xl/_rels/workbook.xml.rels")
        .map(|bytes| parse_xml(bytes, "xl/_rels/workbook.xml.rels"))
        .transpose()?;
    let mut rel_map: HashMap<String, String> = HashMap::new();
    if let Some(doc) = rels.as_ref() {
        for node in doc.descendants().filter(Node::is_element) {
            if node.tag_name().name() != "Relationship" {
                continue;
            }
            if let (Some(id), Some(target)) = (attr_any_ns(node, "Id"), attr_any_ns(node, "Target")) {
                rel_map.insert(id.to_string(), target.to_string());
            }
        }
    }
    let shared = parse_shared_strings(zip.get("xl/sharedStrings.xml"))?;
    let mut sheet_defs: Vec<(String, Option<String>)> = Vec::new();
    for node in workbook_doc
        .descendants()
        .filter(|node| node.is_element() && node.tag_name().name() == "sheet")
    {
        let name = attr_any_ns(node, "name").unwrap_or("Sheet").to_string();
        let rel_id = attr_any_ns(node, "id").map(str::to_string);
        sheet_defs.push((name, rel_id));
    }
    if sheet_defs.is_empty() {
        return Err(invalid_document("XLSX 中没有工作表"));
    }
    let mut sheets = Vec::new();
    for (index, (name, rel_id)) in sheet_defs.into_iter().enumerate() {
        let part = rel_id
            .as_deref()
            .and_then(|id| rel_map.get(id))
            .map(|target| normalize_xlsx_target(target))
            .unwrap_or_else(|| format!("xl/worksheets/sheet{}.xml", index + 1));
        let Some(data) = zip.get(&part) else {
            return Err(invalid_document(format!("XLSX 缺少工作表文件 {part}")));
        };
        let doc = parse_xml(data, &part)?;
        let rows = parse_xlsx_sheet(&doc, &shared)?;
        sheets.push(Sheet { name, rows });
    }
    Ok(sheets)
}

fn normalize_xlsx_target(target: &str) -> String {
    let target = target.trim();
    if let Some(rest) = target.strip_prefix('/') {
        rest.to_string()
    } else if target.starts_with("xl/") {
        target.to_string()
    } else {
        format!("xl/{}", target.trim_start_matches("./"))
    }
}

fn parse_shared_strings(bytes: Option<&Vec<u8>>) -> OfficeResult<Vec<String>> {
    let Some(bytes) = bytes else {
        return Ok(Vec::new());
    };
    let doc = parse_xml(bytes, "xl/sharedStrings.xml")?;
    let mut shared = Vec::new();
    for item in doc
        .descendants()
        .filter(|node| node.is_element() && node.tag_name().name() == "si")
    {
        let mut text = String::new();
        for node in item.descendants().filter(Node::is_element) {
            if node.tag_name().name() == "t" {
                text.push_str(&child_text(node));
            }
        }
        shared.push(text);
    }
    Ok(shared)
}

fn parse_xlsx_sheet(doc: &Document<'_>, shared: &[String]) -> OfficeResult<Vec<Vec<Value>>> {
    let mut rows: Vec<Vec<Value>> = Vec::new();
    for row_node in doc
        .descendants()
        .filter(|node| node.is_element() && node.tag_name().name() == "row")
    {
        let row_index = attr_any_ns(row_node, "r")
            .and_then(|value| value.parse::<usize>().ok())
            .map(|value| value.saturating_sub(1))
            .unwrap_or(rows.len());
        if row_index > 5000 {
            return Err(error("OFFICE_CONTENT_LIMIT", "工作表行数超过上限", false));
        }
        while rows.len() <= row_index {
            rows.push(Vec::new());
        }
        let mut row = Vec::new();
        let mut next_col = 0usize;
        for cell in row_node
            .children()
            .filter(|node| node.is_element() && node.tag_name().name() == "c")
        {
            let col_index = attr_any_ns(cell, "r")
                .and_then(cell_ref_column)
                .unwrap_or(next_col);
            next_col = col_index + 1;
            if col_index >= 100 {
                return Err(error("OFFICE_CONTENT_LIMIT", "工作表列数超过 100", false));
            }
            while row.len() <= col_index {
                row.push(Value::Null);
            }
            row[col_index] = parse_xlsx_cell(cell, shared)?;
        }
        if row_index < rows.len() {
            rows[row_index] = row;
        }
    }
    while rows.last().map(|row| row.iter().all(Value::is_null)).unwrap_or(false) {
        rows.pop();
    }
    Ok(rows)
}

fn cell_ref_column(reference: &str) -> Option<usize> {
    let mut value = 0usize;
    let mut seen = false;
    for ch in reference.chars() {
        if ch.is_ascii_alphabetic() {
            value = value * 26 + (ch.to_ascii_uppercase() as usize - 'A' as usize + 1);
            seen = true;
        } else {
            break;
        }
    }
    if seen {
        Some(value.saturating_sub(1))
    } else {
        None
    }
}

fn parse_xlsx_cell(cell: Node<'_, '_>, shared: &[String]) -> OfficeResult<Value> {
    let cell_type = attr_any_ns(cell, "t").unwrap_or("");
    let mut formula = None;
    let mut raw = None;
    let mut inline = None;
    for child in cell.children().filter(Node::is_element) {
        match child.tag_name().name() {
            "f" => formula = Some(child_text(child)),
            "v" => raw = Some(child_text(child)),
            "is" => {
                let mut text = String::new();
                for node in child.descendants().filter(Node::is_element) {
                    if node.tag_name().name() == "t" {
                        text.push_str(&child_text(node));
                    }
                }
                inline = Some(text);
            }
            _ => {}
        }
    }
    let value = match cell_type {
        "s" => {
            let index = raw
                .as_deref()
                .and_then(|value| value.trim().parse::<usize>().ok())
                .unwrap_or(usize::MAX);
            shared
                .get(index)
                .cloned()
                .map(Value::String)
                .unwrap_or(Value::Null)
        }
        "inlineStr" => inline.map(Value::String).unwrap_or(Value::Null),
        "b" => raw
            .as_deref()
            .map(|value| json!(value.trim() == "1"))
            .unwrap_or(Value::Null),
        "str" | "d" => raw.map(Value::String).unwrap_or(Value::Null),
        _ => match raw {
            Some(text) => {
                let trimmed = text.trim();
                if trimmed.is_empty() {
                    Value::Null
                } else if let Ok(number) = trimmed.parse::<i64>() {
                    json!(number)
                } else if let Ok(number) = trimmed.parse::<f64>() {
                    json!(number)
                } else {
                    Value::String(trimmed.to_string())
                }
            }
            None => Value::Null,
        },
    };
    if let Some(formula) = formula.filter(|value| !value.trim().is_empty()) {
        Ok(json!({"formula": formula, "cachedValue": value}))
    } else {
        Ok(value)
    }
}

fn xlsx_text(sheets: &[Sheet]) -> String {
    let mut out = Vec::new();
    for sheet in sheets {
        out.push(format!("## {}", sheet.name));
        for row in &sheet.rows {
            out.push(
                row.iter()
                    .map(cell_display_text)
                    .collect::<Vec<_>>()
                    .join("\t"),
            );
        }
    }
    out.join("\n")
}

fn cell_display_text(cell: &Value) -> String {
    match cell {
        Value::Null => String::new(),
        Value::String(value) => value.clone(),
        Value::Bool(value) => value.to_string(),
        Value::Number(value) => value.to_string(),
        Value::Object(map) => {
            if let Some(cached) = map.get("cachedValue") {
                cell_display_text(cached)
            } else {
                map.get("formula")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_string()
            }
        }
        other => other.to_string(),
    }
}

fn column_letters(mut index: usize) -> String {
    let mut letters = Vec::new();
    loop {
        letters.push((b'A' + (index % 26) as u8) as char);
        if index < 26 {
            break;
        }
        index = index / 26 - 1;
    }
    letters.iter().rev().collect()
}

fn build_xlsx(content: &Value) -> OfficeResult<Vec<u8>> {
    let object = content
        .as_object()
        .ok_or_else(|| invalid_args("content 必须是对象"))?;
    let sheets = object
        .get("sheets")
        .and_then(Value::as_array)
        .ok_or_else(|| invalid_args("xlsx content 缺少 sheets 数组"))?;
    if sheets.is_empty() || sheets.len() > 50 {
        return Err(invalid_args("sheets 数量应为 1–50"));
    }
    let mut entries: Vec<(String, Vec<u8>)> = Vec::new();
    let mut workbook_sheets = String::new();
    let mut workbook_rels = Vec::new();
    let mut content_overrides = Vec::new();
    let mut total_cells = 0usize;
    for (index, sheet) in sheets.iter().enumerate() {
        let sheet_obj = sheet
            .as_object()
            .ok_or_else(|| invalid_args(format!("sheets[{index}] 必须是对象")))?;
        let name = sheet_obj
            .get("name")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|value| !value.is_empty())
            .ok_or_else(|| invalid_args(format!("sheets[{index}] 缺少 name")))?;
        if name.chars().count() > 31
            || name.contains(['[', ']', ':', '*', '?', '/', '\\'])
        {
            return Err(invalid_args(format!("工作表名称不合法: {name}")));
        }
        let rows = sheet_obj
            .get("rows")
            .and_then(Value::as_array)
            .ok_or_else(|| invalid_args(format!("sheets[{index}] 缺少 rows")))?;
        if rows.len() > 5000 {
            return Err(error("OFFICE_CONTENT_LIMIT", "每个工作表最多 5000 行", false));
        }
        let mut sheet_xml = String::from(
            "<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"yes\"?>\
             <worksheet xmlns=\"http://schemas.openxmlformats.org/spreadsheetml/2006/main\"><sheetData>",
        );
        for (row_index, row) in rows.iter().enumerate() {
            let cells = row
                .as_array()
                .ok_or_else(|| invalid_args(format!("sheets[{index}].rows[{row_index}] 必须是数组")))?;
            if cells.len() > 100 {
                return Err(error("OFFICE_CONTENT_LIMIT", "每行最多 100 列", false));
            }
            sheet_xml.push_str(&format!("<row r=\"{}\">", row_index + 1));
            for (col_index, cell) in cells.iter().enumerate() {
                total_cells += 1;
                if total_cells > 100_000 {
                    return Err(error("OFFICE_CONTENT_LIMIT", "单元格总数超过 100000", false));
                }
                let reference = format!("{}{}", column_letters(col_index), row_index + 1);
                match cell {
                    Value::Null => {}
                    Value::String(text) => {
                        sheet_xml.push_str(&format!(
                            "<c r=\"{reference}\" t=\"inlineStr\"><is><t xml:space=\"preserve\">{}</t></is></c>",
                            xml_escape_text(text)
                        ));
                    }
                    Value::Bool(value) => {
                        sheet_xml.push_str(&format!(
                            "<c r=\"{reference}\" t=\"b\"><v>{}</v></c>",
                            if *value { 1 } else { 0 }
                        ));
                    }
                    Value::Number(number) => {
                        sheet_xml.push_str(&format!(
                            "<c r=\"{reference}\"><v>{number}</v></c>"
                        ));
                    }
                    Value::Object(map) => {
                        let formula = map
                            .get("formula")
                            .and_then(Value::as_str)
                            .filter(|value| !value.trim().is_empty())
                            .ok_or_else(|| invalid_args("单元格对象需要 formula"))?;
                        let cached = map.get("cachedValue").cloned().unwrap_or(Value::Null);
                        match &cached {
                            Value::String(text) => sheet_xml.push_str(&format!(
                                "<c r=\"{reference}\" t=\"str\"><f>{}</f><v>{}</v></c>",
                                xml_escape_text(formula),
                                xml_escape_text(text)
                            )),
                            Value::Bool(value) => sheet_xml.push_str(&format!(
                                "<c r=\"{reference}\" t=\"b\"><f>{}</f><v>{}</v></c>",
                                xml_escape_text(formula),
                                if *value { 1 } else { 0 }
                            )),
                            Value::Number(number) => sheet_xml.push_str(&format!(
                                "<c r=\"{reference}\"><f>{}</f><v>{number}</v></c>",
                                xml_escape_text(formula)
                            )),
                            _ => sheet_xml.push_str(&format!(
                                "<c r=\"{reference}\"><f>{}</f></c>",
                                xml_escape_text(formula)
                            )),
                        }
                    }
                    _ => return Err(invalid_args("不支持的单元格类型")),
                }
            }
            sheet_xml.push_str("</row>");
        }
        sheet_xml.push_str("</sheetData></worksheet>");
        let sheet_number = index + 1;
        let path = format!("xl/worksheets/sheet{sheet_number}.xml");
        entries.push((path.clone(), sheet_xml.into_bytes()));
        workbook_sheets.push_str(&format!(
            "<sheet name=\"{}\" sheetId=\"{sheet_number}\" r:id=\"rId{}\"/>",
            xml_escape_attr(name),
            sheet_number
        ));
        workbook_rels.push(format!(
            "<Relationship Id=\"rId{}\" Type=\"http://schemas.openxmlformats.org/officeDocument/2006/relationships/worksheet\" Target=\"worksheets/sheet{sheet_number}.xml\"/>",
            sheet_number
        ));
        content_overrides.push((
            format!("/xl/worksheets/sheet{sheet_number}.xml"),
            "application/vnd.openxmlformats-officedocument.spreadsheetml.worksheet+xml".to_string(),
        ));
    }
    let workbook_xml = format!(
        "<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"yes\"?>\
         <workbook xmlns=\"http://schemas.openxmlformats.org/spreadsheetml/2006/main\" \
         xmlns:r=\"http://schemas.openxmlformats.org/officeDocument/2006/relationships\">\
         <sheets>{workbook_sheets}</sheets></workbook>"
    );
    let workbook_rels_xml = format!(
        "<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"yes\"?>\
         <Relationships xmlns=\"http://schemas.openxmlformats.org/package/2006/relationships\">{}</Relationships>",
        workbook_rels.join("")
    );
    let mut all_overrides: Vec<(&str, &str)> = vec![(
        "/xl/workbook.xml",
        "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet.main+xml",
    )];
    let override_refs: Vec<(String, String)> = content_overrides;
    for (part, kind) in &override_refs {
        all_overrides.push((part.as_str(), kind.as_str()));
    }
    let content_types = content_types_xml(&all_overrides);
    let root_rels = relationships_xml(&[(
        "rId1",
        "http://schemas.openxmlformats.org/officeDocument/2006/relationships/officeDocument",
        "xl/workbook.xml",
    )]);
    let mut all_entries = vec![
        ("[Content_Types].xml".to_string(), content_types.into_bytes()),
        ("_rels/.rels".to_string(), root_rels.into_bytes()),
        ("xl/workbook.xml".to_string(), workbook_xml.into_bytes()),
        (
            "xl/_rels/workbook.xml.rels".to_string(),
            workbook_rels_xml.into_bytes(),
        ),
    ];
    all_entries.extend(entries);
    write_zip(&all_entries)
}

fn apply_xlsx_ops(sheets: &mut Vec<Sheet>, ops: &[Value]) -> OfficeResult<()> {
    for (index, op) in ops.iter().enumerate() {
        let obj = op
            .as_object()
            .ok_or_else(|| invalid_args(format!("operations[{index}] 必须是对象")))?;
        let op_type = obj
            .get("type")
            .and_then(Value::as_str)
            .ok_or_else(|| invalid_args(format!("operations[{index}] 缺少 type")))?;
        match op_type {
            "set_cell" => {
                let sheet_spec = obj.get("sheet");
                let sheet_index = match sheet_spec {
                    None | Some(Value::Null) => 0,
                    Some(Value::Number(number)) => {
                        number.as_u64().unwrap_or(u64::MAX) as usize
                    }
                    Some(Value::String(name)) => sheets
                        .iter()
                        .position(|sheet| sheet.name == *name)
                        .ok_or_else(|| invalid_args(format!("找不到工作表: {name}")))?,
                    Some(_) => return Err(invalid_args("sheet 必须是名称或索引")),
                };
                let sheet = sheets
                    .get_mut(sheet_index)
                    .ok_or_else(|| invalid_args("sheet 索引超出范围"))?;
                let reference = obj
                    .get("cell")
                    .and_then(Value::as_str)
                    .ok_or_else(|| invalid_args("set_cell 需要 cell 引用，如 A1"))?;
                let (row, col) = parse_cell_ref(reference)
                    .ok_or_else(|| invalid_args(format!("无效单元格引用: {reference}")))?;
                if row >= 5000 || col >= 100 {
                    return Err(error("OFFICE_CONTENT_LIMIT", "单元格位置超出上限", false));
                }
                let value = obj
                    .get("value")
                    .cloned()
                    .ok_or_else(|| invalid_args("set_cell 需要 value"))?;
                while sheet.rows.len() <= row {
                    sheet.rows.push(Vec::new());
                }
                let row_values = &mut sheet.rows[row];
                while row_values.len() <= col {
                    row_values.push(Value::Null);
                }
                row_values[col] = value;
            }
            other => return Err(invalid_args(format!("不支持的 xlsx 操作: {other}"))),
        }
    }
    Ok(())
}

fn parse_cell_ref(reference: &str) -> Option<(usize, usize)> {
    let mut letters = String::new();
    let mut digits = String::new();
    for ch in reference.chars() {
        if ch.is_ascii_alphabetic() && digits.is_empty() {
            letters.push(ch);
        } else if ch.is_ascii_digit() {
            digits.push(ch);
        } else {
            return None;
        }
    }
    if letters.is_empty() || digits.is_empty() || letters.len() > 3 {
        return None;
    }
    let mut col = 0usize;
    for ch in letters.chars() {
        col = col * 26 + (ch.to_ascii_uppercase() as usize - 'A' as usize + 1);
    }
    let row = digits.parse::<usize>().ok()?.checked_sub(1)?;
    Some((row, col - 1))
}

fn xlsx_csv(sheets: &[Sheet]) -> String {
    let Some(sheet) = sheets.first() else {
        return String::new();
    };
    let mut out = String::new();
    for row in &sheet.rows {
        let cells: Vec<String> = row
            .iter()
            .map(|cell| {
                let text = cell_display_text(cell);
                if text.contains([',', '"', '\n']) {
                    format!("\"{}\"", text.replace('"', "\"\""))
                } else {
                    text
                }
            })
            .collect();
        out.push_str(&cells.join(","));
        out.push('\n');
    }
    out
}

fn parse_csv(text: &str) -> Vec<Vec<Value>> {
    let mut rows = Vec::new();
    for line in text.lines().take(5000) {
        let mut cells = Vec::new();
        let mut current = String::new();
        let mut chars = line.chars().peekable();
        let mut in_quotes = false;
        while let Some(ch) = chars.next() {
            if in_quotes {
                if ch == '"' {
                    if chars.peek() == Some(&'"') {
                        chars.next();
                        current.push('"');
                    } else {
                        in_quotes = false;
                    }
                } else {
                    current.push(ch);
                }
            } else if ch == '"' {
                in_quotes = true;
            } else if ch == ',' {
                cells.push(csv_value(&current));
                current.clear();
            } else {
                current.push(ch);
            }
        }
        cells.push(csv_value(&current));
        if cells.len() > 100 {
            cells.truncate(100);
        }
        rows.push(cells);
    }
    rows
}

fn csv_value(text: &str) -> Value {
    if text.is_empty() {
        Value::Null
    } else if let Ok(number) = text.parse::<f64>() {
        if number.fract() == 0.0 && number.abs() < 9_000_000_000_000_000.0 {
            json!(number as i64)
        } else {
            json!(number)
        }
    } else {
        Value::String(text.to_string())
    }
}

fn xlsx_markdown(sheets: &[Sheet]) -> String {
    let mut out = String::new();
    for sheet in sheets {
        if !out.is_empty() {
            out.push_str("\n\n");
        }
        out.push_str(&format!("## {}\n\n", sheet.name));
        let width = sheet.rows.iter().map(Vec::len).max().unwrap_or(0);
        if width == 0 {
            continue;
        }
        for (index, row) in sheet.rows.iter().enumerate() {
            let mut cells: Vec<String> = (0..width)
                .map(|col| {
                    cell_display_text(row.get(col).unwrap_or(&Value::Null))
                        .replace('|', "\\|")
                        .replace('\n', " ")
                })
                .collect();
            while cells.len() < width {
                cells.push(String::new());
            }
            out.push_str(&format!("| {} |\n", cells.join(" | ")));
            if index == 0 {
                out.push_str(&format!(
                    "| {} |\n",
                    vec!["---"; width].join(" | ")
                ));
            }
        }
    }
    out
}

// ─────────────────────────── PPTX ───────────────────────────

#[derive(Clone, Debug, Default)]
struct Slide {
    index: usize,
    title: String,
    paragraphs: Vec<String>,
}

fn parse_pptx(bytes: &[u8]) -> OfficeResult<Vec<Slide>> {
    let zip = read_zip(bytes)?;
    let mut slide_parts: Vec<(usize, String)> = zip
        .keys()
        .filter_map(|name| {
            let rest = name.strip_prefix("ppt/slides/slide")?;
            let number = rest.strip_suffix(".xml")?.parse::<usize>().ok()?;
            Some((number, name.clone()))
        })
        .collect();
    slide_parts.sort_by_key(|(number, _)| *number);
    if slide_parts.is_empty() {
        return Err(invalid_document("PPTX 中没有幻灯片"));
    }
    let mut slides = Vec::new();
    for (number, part) in slide_parts {
        let data = &zip[&part];
        let doc = parse_xml(data, &part)?;
        let mut paragraphs = Vec::new();
        for paragraph in doc
            .descendants()
            .filter(|node| node.is_element() && node.tag_name().name() == "p")
        {
            let mut text = String::new();
            for node in paragraph.descendants().filter(Node::is_element) {
                if node.tag_name().name() == "t" {
                    text.push_str(&child_text(node));
                }
            }
            let text = text.trim().to_string();
            if !text.is_empty() {
                paragraphs.push(text);
            }
        }
        let title = paragraphs.first().cloned().unwrap_or_default();
        slides.push(Slide {
            index: number,
            title,
            paragraphs,
        });
    }
    slides.sort_by_key(|slide| slide.index);
    Ok(slides)
}

fn pptx_text(slides: &[Slide]) -> String {
    let mut out = Vec::new();
    for slide in slides {
        out.push(format!("## Slide {}\n{}", slide.index, slide.paragraphs.join("\n")));
    }
    out.join("\n\n")
}

fn pptx_markdown(slides: &[Slide]) -> String {
    let mut out = Vec::new();
    for slide in slides {
        out.push(format!("## Slide {}: {}", slide.index, slide.title));
        for paragraph in slide.paragraphs.iter().skip(1) {
            out.push(format!("- {paragraph}"));
        }
    }
    out.join("\n\n")
}

fn build_pptx(content: &Value) -> OfficeResult<Vec<u8>> {
    let object = content
        .as_object()
        .ok_or_else(|| invalid_args("content 必须是对象"))?;
    let slides = object
        .get("slides")
        .and_then(Value::as_array)
        .ok_or_else(|| invalid_args("pptx content 缺少 slides 数组"))?;
    if slides.is_empty() || slides.len() > 200 {
        return Err(invalid_args("slides 数量应为 1–200"));
    }
    let mut entries: Vec<(String, Vec<u8>)> = Vec::new();
    let mut presentation_slides = String::new();
    let mut presentation_rels = vec![(
        "rId1".to_string(),
        "http://schemas.openxmlformats.org/officeDocument/2006/relationships/slideMaster"
            .to_string(),
        "slideMasters/slideMaster1.xml".to_string(),
    )];
    let mut content_overrides: Vec<(String, String)> = vec![
        (
            "/ppt/presentation.xml".to_string(),
            "application/vnd.openxmlformats-officedocument.presentationml.presentation.main+xml"
                .to_string(),
        ),
        (
            "/ppt/slideMasters/slideMaster1.xml".to_string(),
            "application/vnd.openxmlformats-officedocument.presentationml.slideMaster+xml".to_string(),
        ),
        (
            "/ppt/slideLayouts/slideLayout1.xml".to_string(),
            "application/vnd.openxmlformats-officedocument.presentationml.slideLayout+xml".to_string(),
        ),
        (
            "/ppt/theme/theme1.xml".to_string(),
            "application/vnd.openxmlformats-officedocument.theme+xml".to_string(),
        ),
    ];
    for (index, slide) in slides.iter().enumerate() {
        let slide_obj = slide
            .as_object()
            .ok_or_else(|| invalid_args(format!("slides[{index}] 必须是对象")))?;
        let title = slide_obj
            .get("title")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();
        let text = slide_obj
            .get("text")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();
        let mut paragraphs: Vec<String> = Vec::new();
        if !title.trim().is_empty() {
            paragraphs.push(title.clone());
        }
        for line in text.split('\n') {
            let trimmed = line.trim();
            if !trimmed.is_empty() {
                paragraphs.push(trimmed.to_string());
            }
        }
        let slide_number = index + 1;
        let part = format!("ppt/slides/slide{slide_number}.xml");
        let slide_xml = pptx_slide_xml(&paragraphs);
        entries.push((part.clone(), slide_xml.into_bytes()));
        entries.push((
            format!("ppt/slides/_rels/slide{slide_number}.xml.rels"),
            relationships_xml(&[(
                "rId1",
                "http://schemas.openxmlformats.org/officeDocument/2006/relationships/slideLayout",
                "../slideLayouts/slideLayout1.xml",
            )])
            .into_bytes(),
        ));
        let rel_id = format!("rId{}", slide_number + 1);
        presentation_rels.push((
            rel_id.clone(),
            "http://schemas.openxmlformats.org/officeDocument/2006/relationships/slide"
                .to_string(),
            format!("slides/slide{slide_number}.xml"),
        ));
        presentation_slides.push_str(&format!(
            "<p:sldId id=\"{}\" r:id=\"{rel_id}\"/>",
            255 + slide_number
        ));
        content_overrides.push((
            format!("/{part}"),
            "application/vnd.openxmlformats-officedocument.presentationml.slide+xml".to_string(),
        ));
    }
    let presentation_xml = format!(
        "<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"yes\"?>\
         <p:presentation xmlns:a=\"http://schemas.openxmlformats.org/drawingml/2006/main\" \
         xmlns:r=\"http://schemas.openxmlformats.org/officeDocument/2006/relationships\" \
         xmlns:p=\"http://schemas.openxmlformats.org/presentationml/2006/main\">\
         <p:sldMasterIdLst><p:sldMasterId id=\"2147483648\" r:id=\"rId1\"/></p:sldMasterIdLst>\
         <p:sldIdLst>{presentation_slides}</p:sldIdLst>\
         <p:sldSz cx=\"9144000\" cy=\"6858000\"/><p:notesSz cx=\"6858000\" cy=\"9144000\"/>\
         </p:presentation>"
    );
    let presentation_rels_xml = format!(
        "<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"yes\"?>\
         <Relationships xmlns=\"http://schemas.openxmlformats.org/package/2006/relationships\">{}</Relationships>",
        presentation_rels
            .iter()
            .map(|(id, kind, target)| format!(
                "<Relationship Id=\"{id}\" Type=\"{kind}\" Target=\"{target}\"/>"
            ))
            .collect::<String>()
    );
    let slide_master_xml = "<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"yes\"?>\
         <p:sldMaster xmlns:a=\"http://schemas.openxmlformats.org/drawingml/2006/main\" \
         xmlns:r=\"http://schemas.openxmlformats.org/officeDocument/2006/relationships\" \
         xmlns:p=\"http://schemas.openxmlformats.org/presentationml/2006/main\">\
         <p:cSld><p:spTree><p:nvGrpSpPr><p:cNvPr id=\"1\" name=\"\"/><p:cNvGrpSpPr/><p:nvPr/></p:nvGrpSpPr>\
         <p:grpSpPr/></p:spTree></p:cSld>\
         <p:clrMap bg1=\"lt1\" tx1=\"dk1\" bg2=\"lt2\" tx2=\"dk2\" accent1=\"accent1\" \
         accent2=\"accent2\" accent3=\"accent3\" accent4=\"accent4\" accent5=\"accent5\" \
         accent6=\"accent6\" hlink=\"hlink\" folHlink=\"folHlink\"/>\
         <p:sldLayoutIdLst><p:sldLayoutId id=\"2147483649\" r:id=\"rId1\"/></p:sldLayoutIdLst>\
         </p:sldMaster>"
        .to_string();
    let slide_master_rels = relationships_xml(&[
        (
            "rId1",
            "http://schemas.openxmlformats.org/officeDocument/2006/relationships/slideLayout",
            "../slideLayouts/slideLayout1.xml",
        ),
        (
            "rId2",
            "http://schemas.openxmlformats.org/officeDocument/2006/relationships/theme",
            "../theme/theme1.xml",
        ),
    ]);
    let slide_layout_xml = "<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"yes\"?>\
         <p:sldLayout xmlns:a=\"http://schemas.openxmlformats.org/drawingml/2006/main\" \
         xmlns:r=\"http://schemas.openxmlformats.org/officeDocument/2006/relationships\" \
         xmlns:p=\"http://schemas.openxmlformats.org/presentationml/2006/main\" \
         type=\"blank\" preserve=\"1\"><p:cSld name=\"Blank\"><p:spTree>\
         <p:nvGrpSpPr><p:cNvPr id=\"1\" name=\"\"/><p:cNvGrpSpPr/><p:nvPr/></p:nvGrpSpPr>\
         <p:grpSpPr/></p:spTree></p:cSld><p:clrMapOvr><a:masterClrMapping/></p:clrMapOvr>\
         </p:sldLayout>"
        .to_string();
    let slide_layout_rels = relationships_xml(&[(
        "rId1",
        "http://schemas.openxmlformats.org/officeDocument/2006/relationships/slideMaster",
        "../slideMasters/slideMaster1.xml",
    )]);
    let theme_xml = pptx_theme_xml();
    let mut all_entries = vec![
        ("[Content_Types].xml".to_string(), content_types_xml(&content_overrides.iter().map(|(a, b)| (a.as_str(), b.as_str())).collect::<Vec<_>>()).into_bytes()),
        ("_rels/.rels".to_string(), relationships_xml(&[(
            "rId1",
            "http://schemas.openxmlformats.org/officeDocument/2006/relationships/officeDocument",
            "ppt/presentation.xml",
        )]).into_bytes()),
        ("ppt/presentation.xml".to_string(), presentation_xml.into_bytes()),
        ("ppt/_rels/presentation.xml.rels".to_string(), presentation_rels_xml.into_bytes()),
        ("ppt/slideMasters/slideMaster1.xml".to_string(), slide_master_xml.into_bytes()),
        ("ppt/slideMasters/_rels/slideMaster1.xml.rels".to_string(), slide_master_rels.into_bytes()),
        ("ppt/slideLayouts/slideLayout1.xml".to_string(), slide_layout_xml.into_bytes()),
        ("ppt/slideLayouts/_rels/slideLayout1.xml.rels".to_string(), slide_layout_rels.into_bytes()),
        ("ppt/theme/theme1.xml".to_string(), theme_xml.into_bytes()),
    ];
    all_entries.extend(entries);
    write_zip(&all_entries)
}

fn pptx_slide_xml(paragraphs: &[String]) -> String {
    let mut shapes = String::new();
    let (title, body) = match paragraphs.first() {
        Some(title) if paragraphs.len() > 1 || !title.is_empty() => (title.as_str(), &paragraphs[1..]),
        _ => ("", paragraphs),
    };
    if !title.is_empty() {
        shapes.push_str(&pptx_text_shape_xml(2, "Title 1", title, 300000, 200000, 7000000, 1000000, 2800));
    }
    if !body.is_empty() {
        shapes.push_str(&pptx_text_shape_xml(
            3,
            "Content 2",
            &body.join("\n"),
            300000,
            1500000,
            7000000,
            4000000,
            1800,
        ));
    }
    format!(
        "<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"yes\"?>\
         <p:sld xmlns:a=\"http://schemas.openxmlformats.org/drawingml/2006/main\" \
         xmlns:r=\"http://schemas.openxmlformats.org/officeDocument/2006/relationships\" \
         xmlns:p=\"http://schemas.openxmlformats.org/presentationml/2006/main\">\
         <p:cSld><p:spTree><p:nvGrpSpPr><p:cNvPr id=\"1\" name=\"\"/><p:cNvGrpSpPr/><p:nvPr/></p:nvGrpSpPr>\
         <p:grpSpPr><a:xfrm><a:off x=\"0\" y=\"0\"/><a:ext cx=\"0\" cy=\"0\"/>\
         <a:chOff x=\"0\" y=\"0\"/><a:chExt cx=\"0\" cy=\"0\"/></a:xfrm></p:grpSpPr>\
         {shapes}</p:spTree></p:cSld><p:clrMapOvr><a:masterClrMapping/></p:clrMapOvr></p:sld>"
    )
}

fn pptx_text_shape_xml(
    id: u32,
    name: &str,
    text: &str,
    x: i64,
    y: i64,
    cx: i64,
    cy: i64,
    font_size: i64,
) -> String {
    let mut paragraphs = String::new();
    for line in text.split('\n') {
        paragraphs.push_str(&format!(
            "<a:p><a:r><a:rPr lang=\"zh-CN\" sz=\"{font_size}\"/><a:t>{}</a:t></a:r></a:p>",
            xml_escape_text(line)
        ));
    }
    format!(
        "<p:sp><p:nvSpPr><p:cNvPr id=\"{id}\" name=\"{name}\"/>\
         <p:cNvSpPr><a:spLocks noGrp=\"1\"/></p:cNvSpPr><p:nvPr/></p:nvSpPr>\
         <p:spPr><a:xfrm><a:off x=\"{x}\" y=\"{y}\"/><a:ext cx=\"{cx}\" cy=\"{cy}\"/></a:xfrm>\
         <a:prstGeom prst=\"rect\"><a:avLst/></a:prstGeom></p:spPr>\
         <p:txBody><a:bodyPr/><a:lstStyle/>{paragraphs}</p:txBody></p:sp>"
    )
}

fn pptx_theme_xml() -> String {
    let mut colors = String::new();
    for (name, value) in [
        ("dk1", "000000"),
        ("lt1", "FFFFFF"),
        ("dk2", "1F497D"),
        ("lt2", "EEECE1"),
        ("accent1", "4F81BD"),
        ("accent2", "C0504D"),
        ("accent3", "9BBB59"),
        ("accent4", "8064A2"),
        ("accent5", "4BACC6"),
        ("accent6", "F79646"),
        ("hlink", "0000FF"),
        ("folHlink", "800080"),
    ] {
        colors.push_str(&format!(
            "<a:{name}><a:srgbClr val=\"{value}\"/></a:{name}>"
        ));
    }
    format!(
        "<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"yes\"?>\
         <a:theme xmlns:a=\"http://schemas.openxmlformats.org/drawingml/2006/main\" name=\"Office Theme\">\
         <a:themeElements>\
         <a:clrScheme name=\"Office\">{colors}</a:clrScheme>\
         <a:fontScheme name=\"Office\">\
         <a:majorFont><a:latin typeface=\"Calibri\"/><a:ea typeface=\"\"/><a:cs typeface=\"\"/></a:majorFont>\
         <a:minorFont><a:latin typeface=\"Calibri\"/><a:ea typeface=\"\"/><a:cs typeface=\"\"/></a:minorFont>\
         </a:fontScheme>\
         <a:fmtScheme name=\"Office\">\
         <a:fillStyleLst><a:solidFill><a:schemeClr val=\"phClr\"/></a:solidFill>\
         <a:solidFill><a:schemeClr val=\"phClr\"/></a:solidFill>\
         <a:solidFill><a:schemeClr val=\"phClr\"/></a:solidFill></a:fillStyleLst>\
         <a:lnStyleLst><a:ln w=\"6350\"><a:solidFill><a:schemeClr val=\"phClr\"/></a:solidFill></a:ln>\
         <a:ln w=\"12700\"><a:solidFill><a:schemeClr val=\"phClr\"/></a:solidFill></a:ln>\
         <a:ln w=\"19050\"><a:solidFill><a:schemeClr val=\"phClr\"/></a:solidFill></a:ln></a:lnStyleLst>\
         <a:effectStyleLst><a:effectStyle><a:effectLst/></a:effectStyle>\
         <a:effectStyle><a:effectLst/></a:effectStyle>\
         <a:effectStyle><a:effectLst/></a:effectStyle></a:effectStyleLst>\
         <a:bgFillStyleLst><a:solidFill><a:schemeClr val=\"phClr\"/></a:solidFill>\
         <a:solidFill><a:schemeClr val=\"phClr\"/></a:solidFill>\
         <a:solidFill><a:schemeClr val=\"phClr\"/></a:solidFill></a:bgFillStyleLst>\
         </a:fmtScheme></a:themeElements></a:theme>"
    )
}

fn apply_pptx_ops(slides: &mut Vec<Slide>, ops: &[Value]) -> OfficeResult<()> {
    for (index, op) in ops.iter().enumerate() {
        let obj = op
            .as_object()
            .ok_or_else(|| invalid_args(format!("operations[{index}] 必须是对象")))?;
        let op_type = obj
            .get("type")
            .and_then(Value::as_str)
            .ok_or_else(|| invalid_args(format!("operations[{index}] 缺少 type")))?;
        match op_type {
            "set_slide_text" => {
                let slide_number = obj
                    .get("slide")
                    .and_then(Value::as_u64)
                    .ok_or_else(|| invalid_args("set_slide_text 需要 slide 序号"))? as usize;
                let position = slides
                    .iter()
                    .position(|slide| slide.index == slide_number)
                    .or_else(|| {
                        if slide_number >= 1 && slide_number <= slides.len() {
                            Some(slide_number - 1)
                        } else {
                            None
                        }
                    })
                    .ok_or_else(|| invalid_args("slide 序号超出范围"))?;
                let slide = &mut slides[position];
                let mut paragraphs = Vec::new();
                if let Some(title) = obj.get("title").and_then(Value::as_str) {
                    slide.title = title.to_string();
                }
                if !slide.title.is_empty() {
                    paragraphs.push(slide.title.clone());
                }
                if let Some(text) = obj.get("text").and_then(Value::as_str) {
                    for line in text.split('\n') {
                        let trimmed = line.trim();
                        if !trimmed.is_empty() {
                            paragraphs.push(trimmed.to_string());
                        }
                    }
                } else {
                    paragraphs.extend(slide.paragraphs.iter().skip(1).cloned());
                }
                slide.paragraphs = paragraphs;
            }
            other => return Err(invalid_args(format!("不支持的 pptx 操作: {other}"))),
        }
    }
    Ok(())
}

// ─────────────────────────── PDF ───────────────────────────

struct PdfText {
    pages: Option<u64>,
    text: String,
}

async fn extract_pdf(path: &Path, bytes: &[u8]) -> OfficeResult<PdfText> {
    if !bytes.starts_with(b"%PDF-") {
        return Err(invalid_document("不是合法的 PDF 文件"));
    }
    let text_output = run_pdf_tool(
        "pdftotext",
        &[
            "-layout".to_string(),
            "-enc".to_string(),
            "UTF-8".to_string(),
            path.to_string_lossy().to_string(),
            "-".to_string(),
        ],
    )
    .await?;
    let text = String::from_utf8_lossy(&text_output).to_string();
    let pages = match run_pdf_tool(
        "pdfinfo",
        &[path.to_string_lossy().to_string()],
    )
    .await
    {
        Ok(info) => String::from_utf8_lossy(&info)
            .lines()
            .find_map(|line| line.strip_prefix("Pages:").and_then(|rest| rest.trim().parse::<u64>().ok())),
        Err(_) => None,
    };
    Ok(PdfText { pages, text })
}

async fn run_pdf_tool(program: &str, args: &[String]) -> OfficeResult<Vec<u8>> {
    let mut command = tokio::process::Command::new(program);
    command
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    let output = tokio::time::timeout(Duration::from_secs(20), command.output())
        .await
        .map_err(|_| error("OFFICE_TIMEOUT", format!("{program} 执行超时"), true))?
        .map_err(|err| {
            if err.kind() == std::io::ErrorKind::NotFound {
                error(
                    "OFFICE_PDF_UNAVAILABLE",
                    format!("缺少系统工具 {program}（poppler-utils）"),
                    false,
                )
            } else {
                error("OFFICE_IO_ERROR", format!("启动 {program} 失败: {err}"), true)
            }
        })?;
    if !output.status.success() {
        let message = String::from_utf8_lossy(&output.stderr).trim().to_string();
        return Err(invalid_document(if message.is_empty() {
            format!("{program} 退出码 {:?}", output.status.code())
        } else {
            format!("{program} 失败: {message}")
        }));
    }
    Ok(output.stdout)
}

// ─────────────────────────── text / conversions ───────────────────────────

fn decode_text(bytes: &[u8], format: Format) -> OfficeResult<String> {
    match String::from_utf8(bytes.to_vec()) {
        Ok(text) => Ok(text),
        Err(_) => Err(invalid_document(format!(
            "{} 文件不是合法 UTF-8 文本",
            format.name()
        ))),
    }
}

fn docx_blocks_markdown(blocks: &[Value]) -> String {
    let mut out = Vec::new();
    for block in blocks {
        match block.get("type").and_then(Value::as_str).unwrap_or("paragraph") {
            "heading" => {
                let level = block.get("level").and_then(Value::as_u64).unwrap_or(1).clamp(1, 6) as usize;
                let text = block.get("text").and_then(Value::as_str).unwrap_or("");
                out.push(format!("{} {}", "#".repeat(level), text));
            }
            "table" => {
                if let Some(rows) = block.get("rows").and_then(Value::as_array) {
                    let width = rows
                        .iter()
                        .filter_map(Value::as_array)
                        .map(Vec::len)
                        .max()
                        .unwrap_or(0);
                    if width > 0 {
                        for (index, row) in rows.iter().enumerate() {
                            let cells = row.as_array().cloned().unwrap_or_default();
                            let mut line = Vec::new();
                            for col in 0..width {
                                let text = cells
                                    .get(col)
                                    .and_then(Value::as_str)
                                    .unwrap_or("")
                                    .replace('|', "\\|")
                                    .replace('\n', " ");
                                line.push(text);
                            }
                            out.push(format!("| {} |", line.join(" | ")));
                            if index == 0 {
                                out.push(format!("| {} |", vec!["---"; width].join(" | ")));
                            }
                        }
                    }
                }
            }
            _ => out.push(
                block
                    .get("text")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_string(),
            ),
        }
    }
    out.join("\n\n")
}

fn text_to_docx_blocks(text: &str) -> Vec<Value> {
    let mut blocks = Vec::new();
    for line in text.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        let mut heading_level = None;
        if let Some(rest) = trimmed.strip_prefix('#') {
            let mut count = 1;
            let mut rest = rest;
            while let Some(next) = rest.strip_prefix('#') {
                count += 1;
                rest = next;
            }
            if rest.starts_with(' ') {
                heading_level = Some(count.clamp(1, 6));
            }
        }
        if let Some(level) = heading_level {
            let text = trimmed.trim_start_matches('#').trim();
            blocks.push(json!({"type": "heading", "text": text, "level": level}));
        } else {
            blocks.push(json!({"type": "paragraph", "text": trimmed}));
        }
        if blocks.len() >= 2000 {
            break;
        }
    }
    if blocks.is_empty() {
        blocks.push(json!({"type": "paragraph", "text": ""}));
    }
    blocks
}

fn content_types_xml(overrides: &[(&str, &str)]) -> String {
    let mut xml = String::from(
        "<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"yes\"?>\
         <Types xmlns=\"http://schemas.openxmlformats.org/package/2006/content-types\">\
         <Default Extension=\"rels\" ContentType=\"application/vnd.openxmlformats-package.relationships+xml\"/>\
         <Default Extension=\"xml\" ContentType=\"application/xml\"/>",
    );
    for (part, kind) in overrides {
        xml.push_str(&format!(
            "<Override PartName=\"{}\" ContentType=\"{}\"/>",
            xml_escape_attr(part),
            xml_escape_attr(kind)
        ));
    }
    xml.push_str("</Types>");
    xml
}

fn relationships_xml(entries: &[(&str, &str, &str)]) -> String {
    let mut xml = String::from(
        "<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"yes\"?>\
         <Relationships xmlns=\"http://schemas.openxmlformats.org/package/2006/relationships\">",
    );
    for (id, kind, target) in entries {
        xml.push_str(&format!(
            "<Relationship Id=\"{}\" Type=\"{}\" Target=\"{}\"/>",
            xml_escape_attr(id),
            xml_escape_attr(kind),
            xml_escape_attr(target)
        ));
    }
    xml.push_str("</Relationships>");
    xml
}

pub async fn apply_template(
    path: &Path,
    values: &serde_json::Map<String, Value>,
    output_path: Option<&Path>,
) -> OfficeResult<Value> {
    let bytes = load_file(path).await?;
    let format = Format::from_path(path)
        .ok_or_else(|| error("OFFICE_UNSUPPORTED_FORMAT", "不支持的文件格式", false))?;
    let output = output_path.map(Path::to_path_buf).unwrap_or_else(|| {
        let stem = path
            .file_stem()
            .map(|s| s.to_string_lossy().to_string())
            .unwrap_or_else(|| "document".into());
        let ext = path
            .extension()
            .map(|s| s.to_string_lossy().to_string())
            .unwrap_or_default();
        let name = if ext.is_empty() {
            format!("{stem}-filled")
        } else {
            format!("{stem}-filled.{ext}")
        };
        path.with_file_name(name)
    });
    let mut replaced = 0usize;
    let written = match format {
        Format::Docx | Format::Xlsx | Format::Pptx => {
            let entries = read_zip(&bytes)?;
            let mut keys: Vec<String> = entries.keys().cloned().collect();
            keys.sort();
            let mut out_entries: Vec<(String, Vec<u8>)> = Vec::with_capacity(keys.len());
            for name in keys {
                let content = entries.get(&name).cloned().unwrap_or_default();
                if name.ends_with(".xml") || name.ends_with(".rels") {
                    let mut text = String::from_utf8_lossy(&content).to_string();
                    for (key, value) in values {
                        let needle = format!("{{{{{key}}}}}");
                        let rendered = match value {
                            Value::String(s) => s.clone(),
                            other => other.to_string(),
                        };
                        let count = text.matches(&needle).count();
                        if count > 0 {
                            text = text.replace(&needle, &xml_escape_text(&rendered));
                            replaced += count;
                        }
                    }
                    out_entries.push((name, text.into_bytes()));
                } else {
                    out_entries.push((name, content));
                }
            }
            write_zip(&out_entries)?
        }
        Format::Markdown | Format::Text | Format::Csv => {
            let mut text = decode_text(&bytes, format)?;
            for (key, value) in values {
                let needle = format!("{{{{{key}}}}}");
                let rendered = match value {
                    Value::String(s) => s.clone(),
                    other => other.to_string(),
                };
                let count = text.matches(&needle).count();
                if count > 0 {
                    text = text.replace(&needle, &rendered);
                    replaced += count;
                }
            }
            text.into_bytes()
        }
        Format::Pdf => {
            return Err(error(
                "OFFICE_UNSUPPORTED_TEMPLATE",
                "PDF 不支持模板替换",
                false,
            ))
        }
    };
    write_file(&output, &written).await?;
    Ok(json!({
        "ok": true,
        "path": path.to_string_lossy(),
        "outputPath": output.to_string_lossy(),
        "format": format.name(),
        "replaced": replaced,
        "bytes": written.len(),
        "revision": revision_of(&written)
    }))
}

pub async fn render_check(path: &Path) -> OfficeResult<Value> {
    let bytes = load_file(path).await?;
    let format = Format::from_path(path)
        .ok_or_else(|| error("OFFICE_UNSUPPORTED_FORMAT", "不支持的文件格式", false))?;
    let validation = validate(path, None).await?;
    let valid = validation.get("valid").and_then(Value::as_bool).unwrap_or(false);
    let (text, structure_detail) = match format {
        Format::Docx => {
            let mut blocks = parse_docx(&bytes)?;
            if blocks.is_empty() {
                blocks.push(json!({"type": "paragraph", "text": ""}));
            }
            (docx_blocks_text(&blocks), json!({"blocks": blocks.len()}))
        }
        Format::Xlsx => {
            let sheets = parse_xlsx(&bytes)?;
            let detail = json!({"sheets": sheets.len(), "rows": sheets.iter().map(|s| s.rows.len()).sum::<usize>()});
            (xlsx_text(&sheets), detail)
        }
        Format::Pptx => {
            let slides = parse_pptx(&bytes)?;
            (pptx_text(&slides), json!({"slides": slides.len()}))
        }
        Format::Pdf => {
            let pdf = extract_pdf(path, &bytes).await?;
            (pdf.text, json!({"pages": pdf.pages}))
        }
        Format::Markdown | Format::Text | Format::Csv => {
            (decode_text(&bytes, format)?, json!({"format": format.name()}))
        }
    };
    let non_empty = !text.trim().is_empty();
    let ok = valid && (format == Format::Pdf || non_empty);
    Ok(json!({
        "ok": ok,
        "format": format.name(),
        "valid": valid,
        "nonEmptyText": non_empty,
        "characters": text.chars().count(),
        "structure": structure_detail,
        "checks": [
            {"name": "structure", "ok": valid},
            {"name": "non_empty_text", "ok": non_empty || format == Format::Pdf},
        ],
        "renderer": "internal"
    }))
}

pub async fn to_pdf(path: &Path, output_path: Option<&Path>) -> OfficeResult<Value> {
    let bytes = load_file(path).await?;
    let format = Format::from_path(path)
        .ok_or_else(|| error("OFFICE_UNSUPPORTED_FORMAT", "不支持的文件格式", false))?;
    let output = output_path
        .map(Path::to_path_buf)
        .unwrap_or_else(|| path.with_extension("pdf"));
    let text = match format {
        Format::Docx => docx_blocks_text(&parse_docx(&bytes)?),
        Format::Xlsx => xlsx_text(&parse_xlsx(&bytes)?),
        Format::Pptx => pptx_text(&parse_pptx(&bytes)?),
        Format::Pdf => extract_pdf(path, &bytes).await?.text,
        Format::Markdown | Format::Text | Format::Csv => decode_text(&bytes, format)?,
    };
    let written = build_simple_pdf(&text);
    write_file(&output, &written).await?;
    Ok(json!({
        "ok": true,
        "path": path.to_string_lossy(),
        "outputPath": output.to_string_lossy(),
        "format": "pdf",
        "bytes": written.len(),
        "renderer": "internal-pdf",
        "revision": revision_of(&written)
    }))
}

fn build_simple_pdf(text: &str) -> Vec<u8> {
    fn ascii_clean(input: &str) -> String {
        input
            .chars()
            .map(|ch| match ch {
                '\n' | '\r' | '\t' => ' ',
                c if (' '..='~').contains(&c) => c,
                _ => '?',
            })
            .collect()
    }
    let mut lines: Vec<String> = Vec::new();
    for raw in text.lines() {
        let clean = ascii_clean(raw);
        if clean.is_empty() {
            lines.push(String::new());
            continue;
        }
        let chars: Vec<char> = clean.chars().collect();
        for chunk in chars.chunks(90) {
            lines.push(chunk.iter().collect());
        }
    }
    if lines.is_empty() {
        lines.push(String::new());
    }
    let pages: Vec<&[String]> = lines.chunks(50).collect();
    let mut objects: Vec<String> = Vec::new();
    // 1: catalog, 2: pages, 3: font
    let page_count = pages.len();
    let first_page_obj = 4usize;
    let mut page_objects: Vec<String> = Vec::new();
    let mut content_objects: Vec<String> = Vec::new();
    let mut page_ids: Vec<usize> = Vec::new();
    for (index, page_lines) in pages.iter().enumerate() {
        let page_id = first_page_obj + index * 2;
        let content_id = page_id + 1;
        page_ids.push(page_id);
        let mut stream = String::from("BT /F1 11 Tf 50 750 Td 14 TL\n");
        for line in *page_lines {
            let safe = line.replace('\\', "\\\\").replace('(', "\\(").replace(')', "\\)");
            stream.push_str(&format!("({safe}) Tj T*\n"));
        }
        stream.push_str("ET");
        page_objects.push(format!(
            "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] /Resources << /Font << /F1 3 0 R >> >> /Contents {content_id} 0 R >>"
        ));
        content_objects.push(format!(
            "<< /Length {} >>\nstream\n{}\nendstream",
            stream.len(),
            stream
        ));
    }
    objects.push("<< /Type /Catalog /Pages 2 0 R >>".into());
    let kids: Vec<String> = page_ids.iter().map(|id| format!("{id} 0 R")).collect();
    objects.push(format!("<< /Type /Pages /Kids [{}] /Count {page_count} >>", kids.join(" ")));
    objects.push("<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>".into());
    for (index, _) in pages.iter().enumerate() {
        objects.push(page_objects[index].clone());
        objects.push(content_objects[index].clone());
    }
    let mut pdf = String::from("%PDF-1.4\n");
    let mut offsets: Vec<usize> = Vec::new();
    for (index, object) in objects.iter().enumerate() {
        offsets.push(pdf.len());
        pdf.push_str(&format!("{} 0 obj\n{}\nendobj\n", index + 1, object));
    }
    let xref_offset = pdf.len();
    pdf.push_str(&format!("xref\n0 {}\n", objects.len() + 1));
    pdf.push_str("0000000000 65535 f \n");
    for offset in offsets {
        pdf.push_str(&format!("{offset:010} 00000 n \n"));
    }
    pdf.push_str(&format!(
        "trailer\n<< /Size {} /Root 1 0 R >>\nstartxref\n{xref_offset}\n%%EOF\n",
        objects.len() + 1
    ));
    pdf.into_bytes()
}
