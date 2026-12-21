use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::Duration;

use super::shared::{error, invalid_document, Format, OfficeResult};

// ─────────────────────────── PDF ───────────────────────────

pub(crate) struct PdfText {
    pub(crate) pages: Option<u64>,
    pub(crate) text: String,
}

pub(crate) async fn extract_pdf(path: &Path, bytes: &[u8]) -> OfficeResult<PdfText> {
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

pub(crate) fn decode_text(bytes: &[u8], format: Format) -> OfficeResult<String> {
    match String::from_utf8(bytes.to_vec()) {
        Ok(text) => Ok(text),
        Err(_) => Err(invalid_document(format!(
            "{} 文件不是合法 UTF-8 文本",
            format.name()
        ))),
    }
}

pub(crate) fn default_convert_path(path: &Path, to: &str) -> PathBuf {
    let extension = match to {
        "markdown" => "md",
        "text" => "txt",
        other => other,
    };
    path.with_extension(extension)
}

pub(crate) fn build_simple_pdf(text: &str) -> Vec<u8> {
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
