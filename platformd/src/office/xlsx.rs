use roxmltree::{Document, Node};
use serde_json::{json, Value};
use std::collections::HashMap;

use super::archive::{
    attr_any_ns, child_text, content_types_xml, parse_xml, read_zip, relationships_xml,
    write_zip, xml_escape_attr, xml_escape_text,
};
use super::shared::{error, invalid_args, invalid_document, OfficeResult};

// ─────────────────────────── XLSX ───────────────────────────

#[derive(Clone, Debug, Default)]
pub(crate) struct Sheet {
    pub(crate) name: String,
    pub(crate) rows: Vec<Vec<Value>>,
}

pub(crate) fn parse_xlsx(bytes: &[u8]) -> OfficeResult<Vec<Sheet>> {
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

pub(crate) fn xlsx_text(sheets: &[Sheet]) -> String {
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

pub(crate) fn build_xlsx(content: &Value) -> OfficeResult<Vec<u8>> {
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

pub(crate) fn apply_xlsx_ops(sheets: &mut Vec<Sheet>, ops: &[Value]) -> OfficeResult<()> {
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

pub(crate) fn xlsx_csv(sheets: &[Sheet]) -> String {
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

pub(crate) fn parse_csv(text: &str) -> Vec<Vec<Value>> {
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

pub(crate) fn xlsx_markdown(sheets: &[Sheet]) -> String {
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
