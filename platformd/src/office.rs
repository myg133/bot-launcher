//! Office document support: DOCX/XLSX/PPTX read, create, edit, validate, and
//! basic conversion, plus PDF text extraction via system poppler tools.
//!
//! OOXML containers are handled with a small built-in ZIP reader/writer so the
//! daemon does not depend on external office suites. All paths are resolved by
//! the tool layer inside the session workdir before reaching this module.

use serde_json::{json, Value};
use std::path::Path;

mod archive;
mod docx;
mod pdf;
mod pptx;
mod shared;
mod xlsx;

use archive::{read_zip, write_zip, xml_escape_text};
use docx::{
    apply_docx_ops, block_summary, build_docx, docx_blocks_markdown, docx_blocks_text,
    parse_docx, text_to_docx_blocks,
};
use pdf::{build_simple_pdf, decode_text, default_convert_path, extract_pdf};
use pptx::{apply_pptx_ops, build_pptx, parse_pptx, pptx_markdown, pptx_text};
use shared::{
    check_revision, error, invalid_args, load_file, revision_of, truncate_text, write_file,
    Format,
};
use xlsx::{apply_xlsx_ops, build_xlsx, parse_csv, parse_xlsx, xlsx_csv, xlsx_markdown, xlsx_text};

#[allow(unused_imports)]
pub use shared::{OfficeError, OfficeResult};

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
