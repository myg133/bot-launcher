use serde_json::Value;
use sha2::{Digest, Sha256};
use std::path::Path;

pub(crate) const MAX_FILE_BYTES: usize = 20 * 1024 * 1024;
pub(crate) const MAX_XML_BYTES: usize = 20 * 1024 * 1024;
pub(crate) const MAX_UNZIPPED_BYTES: usize = 80 * 1024 * 1024;
pub(crate) const MAX_ZIP_ENTRIES: usize = 500;

pub struct OfficeError {
    pub code: &'static str,
    pub message: String,
    pub retryable: bool,
}

pub type OfficeResult<T = Value> = Result<T, OfficeError>;

pub(crate) fn error(code: &'static str, message: impl Into<String>, retryable: bool) -> OfficeError {
    OfficeError {
        code,
        message: message.into(),
        retryable,
    }
}

pub(crate) fn invalid_args(message: impl Into<String>) -> OfficeError {
    error("OFFICE_INVALID_ARGS", message, true)
}

pub(crate) fn invalid_document(message: impl Into<String>) -> OfficeError {
    error("OFFICE_INVALID_DOCUMENT", message, false)
}

pub(crate) fn io_error(context: &str, err: std::io::Error) -> OfficeError {
    error("OFFICE_IO_ERROR", format!("{context}: {err}"), true)
}

pub(crate) fn revision_of(bytes: &[u8]) -> String {
    let digest = Sha256::digest(bytes);
    let mut out = String::with_capacity(64);
    for byte in digest {
        use std::fmt::Write;
        let _ = write!(out, "{byte:02x}");
    }
    out
}

pub(crate) fn check_revision(bytes: &[u8], expected: Option<&str>) -> OfficeResult<String> {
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
pub(crate) enum Format {
    Docx,
    Xlsx,
    Pptx,
    Pdf,
    Markdown,
    Text,
    Csv,
}

impl Format {
    pub(crate) fn from_path(path: &Path) -> Option<Self> {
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

    pub(crate) fn name(self) -> &'static str {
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

pub(crate) async fn load_file(path: &Path) -> OfficeResult<Vec<u8>> {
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

pub(crate) async fn write_file(path: &Path, bytes: &[u8]) -> OfficeResult<()> {
    if let Some(parent) = path.parent() {
        tokio::fs::create_dir_all(parent)
            .await
            .map_err(|err| io_error("创建输出目录失败", err))?;
    }
    tokio::fs::write(path, bytes)
        .await
        .map_err(|err| io_error("写入文档失败", err))
}

pub(crate) fn truncate_text(text: &str, max_chars: usize) -> String {
    if text.chars().count() <= max_chars {
        return text.to_string();
    }
    let mut out: String = text.chars().take(max_chars).collect();
    out.push_str("\n…（已截断）");
    out
}
