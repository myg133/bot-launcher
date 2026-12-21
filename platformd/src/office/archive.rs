use flate2::read::DeflateDecoder;
use roxmltree::{Document, Node};
use std::collections::HashMap;
use std::io::Read;

use super::shared::{
    error, invalid_document, OfficeResult, MAX_UNZIPPED_BYTES, MAX_XML_BYTES, MAX_ZIP_ENTRIES,
};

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

pub(crate) fn read_zip(bytes: &[u8]) -> OfficeResult<HashMap<String, Vec<u8>>> {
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

pub(crate) fn write_zip(entries: &[(String, Vec<u8>)]) -> OfficeResult<Vec<u8>> {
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

pub(crate) fn xml_escape_text(text: &str) -> String {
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

pub(crate) fn xml_escape_attr(text: &str) -> String {
    xml_escape_text(text).replace('"', "&quot;")
}

pub(crate) fn parse_xml<'a>(bytes: &'a [u8], part: &str) -> OfficeResult<Document<'a>> {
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

pub(crate) fn attr_any_ns<'a>(node: Node<'a, 'a>, name: &str) -> Option<&'a str> {
    node.attributes()
        .find(|attr| attr.name() == name)
        .map(|attr| attr.value())
}

pub(crate) fn child_text(node: Node<'_, '_>) -> String {
    node.children()
        .filter(|child| child.is_text())
        .filter_map(|child| child.text())
        .collect::<String>()
}

pub(crate) fn content_types_xml(overrides: &[(&str, &str)]) -> String {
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

pub(crate) fn relationships_xml(entries: &[(&str, &str, &str)]) -> String {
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
