//! Session attachments: hashing, kind detection, text extraction, upload and retrieval.

use super::*;

// ─────────────────────────── Attachments ───────────────────────────

pub(super) fn sha256_hex(bytes: &[u8]) -> String {
    let mut hasher = Sha256::new();
    hasher.update(bytes);
    format!("{:x}", hasher.finalize())
}

pub(super) fn attachment_kind(name: &str, mime: &str) -> &'static str {
    let ext = name.rsplit('.').next().unwrap_or("").to_ascii_lowercase();
    if mime.starts_with("image/") || matches!(ext.as_str(), "png" | "jpg" | "jpeg" | "gif" | "webp" | "bmp") {
        return "image";
    }
    if matches!(ext.as_str(), "pdf") || mime == "application/pdf" {
        return "pdf";
    }
    if matches!(ext.as_str(), "docx" | "xlsx" | "pptx") {
        return "office";
    }
    if mime.starts_with("text/")
        || mime.contains("json")
        || matches!(
            ext.as_str(),
            "txt" | "md" | "csv" | "tsv" | "json" | "yaml" | "yml" | "toml" | "log" | "rs"
                | "py" | "js" | "ts" | "html" | "xml" | "css" | "sh"
        )
    {
        return "text";
    }
    "binary"
}

pub(super) fn image_dimensions(bytes: &[u8]) -> Value {
    if bytes.len() >= 24 && &bytes[..8] == b"\x89PNG\r\n\x1a\n" {
        let width = u32::from_be_bytes([bytes[16], bytes[17], bytes[18], bytes[19]]);
        let height = u32::from_be_bytes([bytes[20], bytes[21], bytes[22], bytes[23]]);
        return json!({"width": width, "height": height, "format": "png"});
    }
    if bytes.len() >= 10 && (&bytes[..6] == b"GIF87a" || &bytes[..6] == b"GIF89a") {
        let width = u16::from_le_bytes([bytes[6], bytes[7]]);
        let height = u16::from_le_bytes([bytes[8], bytes[9]]);
        return json!({"width": width, "height": height, "format": "gif"});
    }
    if bytes.len() >= 4 && bytes[..2] == [0xff, 0xd8] {
        let mut index = 2usize;
        while index + 9 < bytes.len() {
            if bytes[index] != 0xff {
                index += 1;
                continue;
            }
            let marker = bytes[index + 1];
            if matches!(marker, 0xc0 | 0xc1 | 0xc2 | 0xc3) {
                let height = u16::from_be_bytes([bytes[index + 5], bytes[index + 6]]) as u32;
                let width = u16::from_be_bytes([bytes[index + 7], bytes[index + 8]]) as u32;
                return json!({"width": width, "height": height, "format": "jpeg"});
            }
            let len = u16::from_be_bytes([bytes[index + 2], bytes[index + 3]]) as usize;
            if len < 2 {
                break;
            }
            index += 2 + len;
        }
        return json!({"format": "jpeg"});
    }
    json!({})
}

pub(super) async fn extract_attachment_text(
    path: &FsPath,
    kind: &str,
) -> Result<(String, Value), String> {
    match kind {
        "text" => {
            let bytes = tokio::fs::read(path)
                .await
                .map_err(|e| format!("读取附件失败: {e}"))?;
            let text = String::from_utf8_lossy(&bytes);
            let truncated: String = text.chars().take(200_000).collect();
            Ok((truncated, json!({"characters": text.chars().count()})))
        }
        "image" => {
            let bytes = tokio::fs::read(path)
                .await
                .map_err(|e| format!("读取图片失败: {e}"))?;
            Ok((String::new(), image_dimensions(&bytes)))
        }
        "pdf" | "office" => {
            match crate::office::read(path, None, Some("content"), None, Some(120)).await {
                Ok(value) => {
                    let text = value
                        .get("content")
                        .and_then(|content| content.get("text"))
                        .and_then(Value::as_str)
                        .unwrap_or("")
                        .chars()
                        .take(200_000)
                        .collect::<String>();
                    let mut meta = json!({});
                    if let Some(obj) = meta.as_object_mut() {
                        obj.insert("format".into(), value.get("format").cloned().unwrap_or(Value::Null));
                        obj.insert("revision".into(), value.get("revision").cloned().unwrap_or(Value::Null));
                    }
                    Ok((text, meta))
                }
                Err(error) => Ok((
                    String::new(),
                    json!({"extractError": error.message}),
                )),
            }
        }
        _ => Ok((String::new(), json!({"binary": true}))),
    }
}

pub(super) fn attachment_from_row(row: &sqlx::sqlite::SqliteRow) -> Value {
    let metadata: Value = row
        .try_get::<String, _>("metadata_json")
        .ok()
        .and_then(|text| serde_json::from_str(&text).ok())
        .unwrap_or_else(|| json!({}));
    json!({
        "id": row.try_get::<String, _>("id").unwrap_or_default(),
        "sessionId": row.try_get::<String, _>("session_id").unwrap_or_default(),
        "name": row.try_get::<String, _>("name").unwrap_or_default(),
        "mime": row.try_get::<String, _>("mime").unwrap_or_default(),
        "size": row.try_get::<i64, _>("size").unwrap_or(0),
        "sha256": row.try_get::<String, _>("sha256").unwrap_or_default(),
        "path": row.try_get::<String, _>("path").unwrap_or_default(),
        "kind": row.try_get::<String, _>("kind").unwrap_or_default(),
        "hasText": !row.try_get::<String, _>("extracted_text").unwrap_or_default().is_empty(),
        "metadata": metadata,
        "createdAt": row.try_get::<String, _>("created_at").unwrap_or_default(),
    })
}

pub async fn store_attachment(
    pool: &SqlitePool,
    data_dir: &FsPath,
    session_id: &str,
    name: &str,
    mime: Option<&str>,
    bytes: &[u8],
) -> Result<Value, AppError> {
    if bytes.len() > 20 * 1024 * 1024 {
        return Err(AppError::bad_request("ATTACHMENT_TOO_LARGE", "附件不能超过 20MB"));
    }
    let safe_name = name
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-') { c } else { '_' })
        .collect::<String>();
    let safe_name = if safe_name.is_empty() { "attachment.bin".to_string() } else { safe_name };
    let id = new_id("att");
    let dir = data_dir.join("attachments");
    tokio::fs::create_dir_all(&dir)
        .await
        .map_err(|e| db_error("prepare attachments dir", sqlx::Error::Io(e)))?;
    let path = dir.join(format!("{id}_{safe_name}"));
    tokio::fs::write(&path, bytes)
        .await
        .map_err(|e| db_error("write attachment", sqlx::Error::Io(e)))?;
    let mime = mime.filter(|m| !m.trim().is_empty()).unwrap_or_else(|| {
        let ext = safe_name.rsplit('.').next().unwrap_or("").to_ascii_lowercase();
        match ext.as_str() {
            "png" => "image/png",
            "jpg" | "jpeg" => "image/jpeg",
            "gif" => "image/gif",
            "pdf" => "application/pdf",
            "json" => "application/json",
            "md" => "text/markdown",
            "csv" => "text/csv",
            "txt" => "text/plain",
            "docx" => "application/vnd.openxmlformats-officedocument.wordprocessingml.document",
            "xlsx" => "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet",
            "pptx" => "application/vnd.openxmlformats-officedocument.presentationml.presentation",
            _ => "application/octet-stream",
        }
    });
    let kind = attachment_kind(&safe_name, mime);
    let (text, metadata) = extract_attachment_text(&path, kind).await.unwrap_or_else(|e| (String::new(), json!({"error": e})));
    let digest = sha256_hex(bytes);
    let now = crate::iso_now();
    sqlx::query(
        "INSERT INTO attachments(id, session_id, name, mime, size, sha256, path, kind, \
         extracted_text, metadata_json, created_at) VALUES(?,?,?,?,?,?,?,?,?,?,?)",
    )
    .bind(&id)
    .bind(session_id)
    .bind(name)
    .bind(mime)
    .bind(bytes.len() as i64)
    .bind(&digest)
    .bind(path.to_string_lossy().to_string())
    .bind(kind)
    .bind(&text)
    .bind(serde_json::to_string(&metadata).unwrap_or_else(|_| "{}".into()))
    .bind(&now)
    .execute(pool)
    .await
    .map_err(|e| db_error("insert attachment", e))?;
    let row = sqlx::query("SELECT * FROM attachments WHERE id = ?")
        .bind(&id)
        .fetch_one(pool)
        .await
        .map_err(|e| db_error("fetch attachment", e))?;
    Ok(attachment_from_row(&row))
}

pub(super) async fn upload_attachment_handler(
    State(state): State<AppState>,
    Path(session_id): Path<String>,
    Json(body): Json<Value>,
) -> Result<Response, AppError> {
    let exists = sqlx::query_scalar::<_, i64>("SELECT COUNT(*) FROM sessions WHERE id = ?")
        .bind(&session_id)
        .fetch_one(&state.inner.pool)
        .await
        .map_err(|e| db_error("check attachment session", e))?;
    if exists == 0 {
        return Err(AppError::not_found("SESSION_NOT_FOUND", "会话不存在"));
    }
    let name = body
        .get("name")
        .and_then(Value::as_str)
        .filter(|s| !s.trim().is_empty())
        .ok_or_else(|| AppError::bad_request("INVALID_ATTACHMENT", "缺少 name"))?;
    let encoded = body
        .get("contentBase64")
        .or_else(|| body.get("content_base64"))
        .and_then(Value::as_str)
        .ok_or_else(|| AppError::bad_request("INVALID_ATTACHMENT", "缺少 contentBase64"))?;
    let bytes = base64::engine::general_purpose::STANDARD
        .decode(encoded)
        .map_err(|_| AppError::bad_request("INVALID_ATTACHMENT", "contentBase64 不是合法 base64"))?;
    let mime = body.get("mime").and_then(Value::as_str);
    let attachment = store_attachment(
        &state.inner.pool,
        &state.inner.cfg.data_dir,
        &session_id,
        name,
        mime,
        &bytes,
    )
    .await?;
    Ok((StatusCode::CREATED, Json(json!({"attachment": attachment}))).into_response())
}

pub(super) async fn list_attachments_handler(
    State(state): State<AppState>,
    Path(session_id): Path<String>,
) -> Result<Json<Value>, AppError> {
    let rows = sqlx::query("SELECT * FROM attachments WHERE session_id = ? ORDER BY created_at DESC")
        .bind(&session_id)
        .fetch_all(&state.inner.pool)
        .await
        .map_err(|e| db_error("list attachments", e))?;
    let attachments: Vec<Value> = rows.iter().map(attachment_from_row).collect();
    Ok(Json(json!({"attachments": attachments})))
}

pub(super) async fn get_attachment_handler(
    State(state): State<AppState>,
    Path(id): Path<String>,
) -> Result<Json<Value>, AppError> {
    let row = sqlx::query("SELECT * FROM attachments WHERE id = ?")
        .bind(&id)
        .fetch_optional(&state.inner.pool)
        .await
        .map_err(|e| db_error("get attachment", e))?
        .ok_or_else(|| AppError::not_found("ATTACHMENT_NOT_FOUND", "附件不存在"))?;
    let mut view = attachment_from_row(&row);
    let text: String = row.try_get("extracted_text").unwrap_or_default();
    if let Some(obj) = view.as_object_mut() {
        obj.insert("extractedText".into(), json!(text));
    }
    Ok(Json(json!({"attachment": view})))
}

pub(super) async fn delete_attachment_handler(
    State(state): State<AppState>,
    Path(id): Path<String>,
) -> Result<Json<Value>, AppError> {
    let row = sqlx::query("SELECT path FROM attachments WHERE id = ?")
        .bind(&id)
        .fetch_optional(&state.inner.pool)
        .await
        .map_err(|e| db_error("find attachment", e))?
        .ok_or_else(|| AppError::not_found("ATTACHMENT_NOT_FOUND", "附件不存在"))?;
    let path: String = row.try_get("path").unwrap_or_default();
    sqlx::query("DELETE FROM attachments WHERE id = ?")
        .bind(&id)
        .execute(&state.inner.pool)
        .await
        .map_err(|e| db_error("delete attachment", e))?;
    let _ = tokio::fs::remove_file(path).await;
    Ok(Json(json!({"ok": true})))
}
