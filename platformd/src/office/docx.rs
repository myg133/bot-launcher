use roxmltree::Node;
use serde_json::{json, Value};

use super::archive::{
    attr_any_ns, child_text, content_types_xml, parse_xml, read_zip, relationships_xml,
    write_zip, xml_escape_text,
};
use super::shared::{error, invalid_args, invalid_document, OfficeResult};
use crate::text::truncate_text;

// ─────────────────────────── DOCX ───────────────────────────

#[derive(Clone, Debug)]
struct DocxBlock {
    kind: String,
    text: String,
    level: Option<u8>,
    rows: Vec<Vec<String>>,
}

pub(crate) fn parse_docx(bytes: &[u8]) -> OfficeResult<Vec<Value>> {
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

pub(crate) fn block_summary(block: &Value) -> Value {
    json!({
        "type": block.get("type").cloned().unwrap_or(json!("paragraph")),
        "text": block.get("text").and_then(Value::as_str).map(|t| truncate_text(t, 120)),
        "level": block.get("level").cloned().unwrap_or(Value::Null),
        "rows": block.get("rows").and_then(Value::as_array).map(Vec::len).unwrap_or(0)
    })
}

pub(crate) fn docx_blocks_text(blocks: &[Value]) -> String {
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

pub(crate) fn build_docx(content: &Value) -> OfficeResult<Vec<u8>> {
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

pub(crate) fn apply_docx_ops(blocks: &mut Vec<Value>, ops: &[Value]) -> OfficeResult<()> {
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

pub(crate) fn docx_blocks_markdown(blocks: &[Value]) -> String {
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

pub(crate) fn text_to_docx_blocks(text: &str) -> Vec<Value> {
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
