//! Office, media job, attachment, provider, and usage tools.

use super::*;

pub(super) async fn execute(
    def: &ToolDef,
    args: &Value,
    ctx: &ToolContext,
    obj: &serde_json::Map<String, Value>,
) -> Result<Value, Error> {
    let reject = |allowed: &[&str]| crate::tools::reject_unknown_args(obj, allowed);
    match def.name.as_str() {
        "office_template" => {
            reject(&["path", "outputPath", "values"])?;
            let raw = crate::tools::string_arg(args, "path")
                .ok_or_else(|| tool_string_error("INVALID_TOOL_ARGS", "缺少 path"))?;
            let path = resolve_ctx_read_path(ctx, raw)?;
            let values = args
                .get("values")
                .and_then(Value::as_object)
                .ok_or_else(|| tool_string_error("INVALID_TOOL_ARGS", "缺少 values 对象"))?;
            let output = match crate::tools::string_arg(args, "outputPath").filter(|value| !value.trim().is_empty()) {
                Some(raw) => resolve_ctx_write_path(ctx, raw)?,
                None => {
                    let stem = path
                        .file_stem()
                        .map(|value| value.to_string_lossy().to_string())
                        .unwrap_or_else(|| "document".into());
                    let ext = path
                        .extension()
                        .map(|value| value.to_string_lossy().to_string())
                        .unwrap_or_default();
                    let name = if ext.is_empty() {
                        format!("{stem}-filled")
                    } else {
                        format!("{stem}-filled.{ext}")
                    };
                    let default_output = path.with_file_name(name);
                    resolve_ctx_write_path(ctx, &default_output.to_string_lossy())?
                }
            };
            check_folder_lock(ctx, &output).await?;
            crate::office::apply_template(&path, values, Some(&output))
                .await
                .map_err(|e| tool_string_error("OFFICE_TEMPLATE_FAILED", e.message))
        }
        "office_render_check" => {
            reject(&["path"])?;
            let raw = crate::tools::string_arg(args, "path")
                .ok_or_else(|| tool_string_error("INVALID_TOOL_ARGS", "缺少 path"))?;
            let path = resolve_ctx_read_path(ctx, raw)?;
            crate::office::render_check(&path)
                .await
                .map_err(|e| tool_string_error("OFFICE_RENDER_CHECK_FAILED", e.message))
        }
        "office_to_pdf" => {
            reject(&["path", "outputPath"])?;
            let raw = crate::tools::string_arg(args, "path")
                .ok_or_else(|| tool_string_error("INVALID_TOOL_ARGS", "缺少 path"))?;
            let path = resolve_ctx_read_path(ctx, raw)?;
            let output = match crate::tools::string_arg(args, "outputPath").filter(|value| !value.trim().is_empty()) {
                Some(raw) => resolve_ctx_write_path(ctx, raw)?,
                None => {
                    let default_output = path.with_extension("pdf");
                    resolve_ctx_write_path(ctx, &default_output.to_string_lossy())?
                }
            };
            check_folder_lock(ctx, &output).await?;
            crate::office::to_pdf(&path, Some(&output))
                .await
                .map_err(|e| tool_string_error("OFFICE_PDF_FAILED", e.message))
        }
        "provider_list" => {
            reject(&[])?;
            let providers = list_providers(&ctx.pool).await.map_err(db_err)?;
            Ok(json!({"ok": true, "providers": providers}))
        }
        "usage_query" => {
            reject(&["sessionId"])?;
            let session_id = crate::tools::string_arg(args, "sessionId").unwrap_or("");
            let rows = sqlx::query(
                "SELECT * FROM usage_records WHERE (? = '' OR session_id = ?) ORDER BY created_at DESC LIMIT 200",
            )
            .bind(session_id)
            .bind(session_id)
            .fetch_all(&ctx.pool)
            .await
            .map_err(db_err)?;
            let mut input = 0i64;
            let mut output = 0i64;
            let mut cost = 0i64;
            for row in &rows {
                input += row.try_get::<i64, _>("input_tokens").unwrap_or(0);
                output += row.try_get::<i64, _>("output_tokens").unwrap_or(0);
                cost += row.try_get::<i64, _>("cost_micros").unwrap_or(0);
            }
            Ok(json!({
                "ok": true,
                "summary": {"inputTokens": input, "outputTokens": output, "totalTokens": input + output, "costMicros": cost, "count": rows.len()}
            }))
        }
        "comfyui_workflow" => {
            reject(&["workflow", "endpoint", "wait", "timeoutSeconds"])?;
            let state = require_state(ctx)?;
            let workflow = args
                .get("workflow")
                .filter(|v| v.is_object())
                .ok_or_else(|| tool_string_error("INVALID_TOOL_ARGS", "缺少 workflow 对象"))?;
            let endpoint = crate::tools::string_arg(args, "endpoint");
            let wait = crate::tools::bool_arg(args, "wait").unwrap_or(true);
            let timeout = crate::tools::int_arg(args, "timeoutSeconds").unwrap_or(30).clamp(1, 120) as u64;
            comfyui_execute(&state, ctx, workflow, endpoint, wait, timeout)
                .await
                .map_err(app_error_to_tool)
        }
        "media_job_status" => {
            reject(&["jobId"])?;
            let state = require_state(ctx)?;
            let job_id = crate::tools::string_arg(args, "jobId")
                .ok_or_else(|| tool_string_error("INVALID_TOOL_ARGS", "缺少 jobId"))?;
            let row = sqlx::query("SELECT * FROM media_jobs WHERE id = ?")
                .bind(job_id)
                .fetch_optional(&state.inner.pool)
                .await
                .map_err(db_err)?
                .ok_or_else(|| tool_string_error("MEDIA_JOB_NOT_FOUND", "媒体任务不存在"))?;
            Ok(json!({
                "ok": true,
                "job": {
                    "id": row.try_get::<String, _>("id").unwrap_or_default(),
                    "status": row.try_get::<String, _>("status").unwrap_or_default(),
                    "promptId": row.try_get::<Option<String>, _>("prompt_id").ok().flatten(),
                    "result": row.try_get::<String, _>("result_json").ok().and_then(|t| serde_json::from_str::<Value>(&t).ok()),
                }
            }))
        }
        "attachment_store" => {
            reject(&["path", "name", "mime"])?;
            let raw = crate::tools::string_arg(args, "path")
                .ok_or_else(|| tool_string_error("INVALID_TOOL_ARGS", "缺少 path"))?;
            let path = resolve_ctx_read_path(ctx, raw)?;
            let bytes = tokio::fs::read(&path)
                .await
                .map_err(|e| tool_string_error("FILE_READ_FAILED", format!("读取附件失败: {e}")))?;
            let name = crate::tools::string_arg(args, "name")
                .map(str::to_string)
                .unwrap_or_else(|| path.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_else(|| "attachment.bin".into()));
            let attachment = store_attachment(
                &ctx.pool,
                &ctx.data_dir,
                &ctx.session_id,
                &name,
                crate::tools::string_arg(args, "mime"),
                &bytes,
            )
            .await
            .map_err(app_error_to_tool)?;
            Ok(json!({"ok": true, "attachment": attachment}))
        }
        "attachments_list" => {
            reject(&[])?;
            let rows = sqlx::query("SELECT * FROM attachments WHERE session_id = ? ORDER BY created_at DESC")
                .bind(&ctx.session_id)
                .fetch_all(&ctx.pool)
                .await
                .map_err(db_err)?;
            Ok(json!({"ok": true, "attachments": rows.iter().map(attachment_from_row).collect::<Vec<_>>()}))
        }
        "attachment_read" => {
            reject(&["attachmentId"])?;
            let id = crate::tools::string_arg(args, "attachmentId")
                .ok_or_else(|| tool_string_error("INVALID_TOOL_ARGS", "缺少 attachmentId"))?;
            let row = sqlx::query("SELECT * FROM attachments WHERE id = ? AND session_id = ?")
                .bind(id)
                .bind(&ctx.session_id)
                .fetch_optional(&ctx.pool)
                .await
                .map_err(db_err)?
                .ok_or_else(|| tool_string_error("ATTACHMENT_NOT_FOUND", "附件不存在"))?;
            let mut view = attachment_from_row(&row);
            let text: String = row.try_get("extracted_text").unwrap_or_default();
            if let Some(map) = view.as_object_mut() {
                map.insert("extractedText".into(), json!(text));
            }
            Ok(json!({"ok": true, "attachment": view}))
        }
        other => Err(crate::tools::tool_error(
            "TOOL_NOT_REGISTERED",
            format!("平台未注册工具 {other}"),
            false,
        )),
    }
}
