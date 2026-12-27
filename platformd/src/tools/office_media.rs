//! Office and media generation tool handlers.

use super::*;

pub(super) async fn execute(
    name: &str,
    obj: &serde_json::Map<String, Value>,
    args: &Value,
    _notes_dir: &Path,
    ctx: &ToolContext,
) -> Result<Value, Error> {
    match name {
        "office_capabilities" => {
            reject_unknown_args(obj, &["format"])?;
            office::capabilities(string_arg(args, "format"))
                .map_err(|err| tool_error(err.code, err.message, err.retryable))
        }
        "office_inspect" => {
            reject_unknown_args(obj, &["path", "expectedRevision"])?;
            let raw = string_arg(args, "path")
                .filter(|value| !value.trim().is_empty())
                .ok_or_else(|| tool_error("INVALID_TOOL_ARGS", "缺少 path", true))?;
            let path = resolve_work_read_path(ctx, Some(raw))?;
            office::inspect(&path, string_arg(args, "expectedRevision"))
                .await
                .map_err(|err| tool_error(err.code, err.message, err.retryable))
        }
        "office_read" => {
            reject_unknown_args(
                obj,
                &["path", "expectedRevision", "section", "sheet", "limit"],
            )?;
            let raw = string_arg(args, "path")
                .filter(|value| !value.trim().is_empty())
                .ok_or_else(|| tool_error("INVALID_TOOL_ARGS", "缺少 path", true))?;
            let path = resolve_work_read_path(ctx, Some(raw))?;
            let sheet = int_arg(args, "sheet").map(|value| value.max(0) as usize);
            let limit = int_arg(args, "limit").map(|value| value as usize);
            office::read(
                &path,
                string_arg(args, "expectedRevision"),
                string_arg(args, "section"),
                sheet,
                limit,
            )
            .await
            .map_err(|err| tool_error(err.code, err.message, err.retryable))
        }
        "office_preview" => {
            reject_unknown_args(obj, &["path", "limit"])?;
            let raw = string_arg(args, "path")
                .filter(|value| !value.trim().is_empty())
                .ok_or_else(|| tool_error("INVALID_TOOL_ARGS", "缺少 path", true))?;
            let path = resolve_work_read_path(ctx, Some(raw))?;
            let limit = int_arg(args, "limit").map(|value| value as usize);
            office::preview(&path, limit)
                .await
                .map_err(|err| tool_error(err.code, err.message, err.retryable))
        }
        "office_validate" => {
            reject_unknown_args(obj, &["path", "expectedRevision"])?;
            let raw = string_arg(args, "path")
                .filter(|value| !value.trim().is_empty())
                .ok_or_else(|| tool_error("INVALID_TOOL_ARGS", "缺少 path", true))?;
            let path = resolve_work_read_path(ctx, Some(raw))?;
            office::validate(&path, string_arg(args, "expectedRevision"))
                .await
                .map_err(|err| tool_error(err.code, err.message, err.retryable))
        }
        "office_create" => {
            reject_unknown_args(obj, &["path", "content", "acceptValidationErrors"])?;
            let raw = string_arg(args, "path")
                .filter(|value| !value.trim().is_empty())
                .ok_or_else(|| tool_error("INVALID_TOOL_ARGS", "缺少 path", true))?;
            let content = args
                .get("content")
                .ok_or_else(|| tool_error("INVALID_TOOL_ARGS", "缺少 content", true))?;
            let path = resolve_work_write_path(ctx, Some(raw))?;
            office::create(&path, content)
                .await
                .map_err(|err| tool_error(err.code, err.message, err.retryable))
        }
        "office_edit" => {
            reject_unknown_args(
                obj,
                &[
                    "path",
                    "expectedRevision",
                    "outputPath",
                    "operations",
                    "acceptValidationErrors",
                ],
            )?;
            let raw = string_arg(args, "path")
                .filter(|value| !value.trim().is_empty())
                .ok_or_else(|| tool_error("INVALID_TOOL_ARGS", "缺少 path", true))?;
            let operations = args
                .get("operations")
                .ok_or_else(|| tool_error("INVALID_TOOL_ARGS", "缺少 operations", true))?;
            let explicit_output = string_arg(args, "outputPath").filter(|v| !v.trim().is_empty());
            let path = if explicit_output.is_some() {
                resolve_work_read_path(ctx, Some(raw))?
            } else {
                resolve_work_write_path(ctx, Some(raw))?
            };
            let output_path = match explicit_output {
                Some(output) => Some(resolve_work_write_path(ctx, Some(output))?),
                None => None,
            };
            office::edit(
                &path,
                output_path.as_deref(),
                string_arg(args, "expectedRevision"),
                operations,
            )
            .await
            .map_err(|err| tool_error(err.code, err.message, err.retryable))
        }
        "office_convert" => {
            reject_unknown_args(obj, &["path", "to", "outputPath", "expectedRevision"])?;
            let raw = string_arg(args, "path")
                .filter(|value| !value.trim().is_empty())
                .ok_or_else(|| tool_error("INVALID_TOOL_ARGS", "缺少 path", true))?;
            let to = string_arg(args, "to")
                .filter(|value| !value.trim().is_empty())
                .ok_or_else(|| tool_error("INVALID_TOOL_ARGS", "缺少 to", true))?;
            let path = resolve_work_read_path(ctx, Some(raw))?;
            let output_path = match string_arg(args, "outputPath").filter(|v| !v.trim().is_empty()) {
                Some(output) => Some(resolve_work_write_path(ctx, Some(output))?),
                None => {
                    let to_normalized = to.trim().to_ascii_lowercase();
                    let extension = match to_normalized.as_str() {
                        "md" | "markdown" => Some("md"),
                        "txt" | "text" => Some("txt"),
                        "csv" => Some("csv"),
                        "docx" => Some("docx"),
                        "xlsx" => Some("xlsx"),
                        "pptx" => Some("pptx"),
                        "pdf" => Some("pdf"),
                        _ => None,
                    };
                    match extension {
                        Some(extension) => {
                            let default_output = path.with_extension(extension);
                            Some(resolve_work_write_path(
                                ctx,
                                Some(&default_output.to_string_lossy()),
                            )?)
                        }
                        None => None,
                    }
                }
            };
            office::convert(
                &path,
                to,
                output_path.as_deref(),
                string_arg(args, "expectedRevision"),
            )
            .await
            .map_err(|err| tool_error(err.code, err.message, err.retryable))
        }
        "image_generation" => {
            reject_unknown_args(obj, &["prompt", "size", "path"])?;
            let prompt = string_arg(args, "prompt")
                .map(str::trim)
                .filter(|value| !value.is_empty())
                .ok_or_else(|| tool_error("INVALID_TOOL_ARGS", "缺少 prompt", true))?;
            if prompt.chars().count() > 4000 {
                return Err(tool_error("INVALID_TOOL_ARGS", "prompt 不能超过 4000 字符", true));
            }
            let endpoint = std::env::var("BOT_LAUNCHER_IMAGE_ENDPOINT")
                .ok()
                .filter(|value| !value.trim().is_empty())
                .ok_or_else(|| {
                    tool_error(
                        "MEDIA_NOT_CONFIGURED",
                        "未配置图片生成端点（设置环境变量 BOT_LAUNCHER_IMAGE_ENDPOINT 后重启 platformd）",
                        false,
                    )
                })?;
            let model = std::env::var("BOT_LAUNCHER_IMAGE_MODEL")
                .ok()
                .filter(|value| !value.trim().is_empty())
                .unwrap_or_else(|| "gpt-image-1".into());
            let token = media_token("BOT_LAUNCHER_IMAGE_TOKEN_ENV", "BOT_LAUNCHER_IMAGE_TOKEN")
                .or_else(|| std::env::var("OPENAI_API_KEY").ok().filter(|v| !v.is_empty()));
            let mut payload = json!({"model": model, "prompt": prompt, "n": 1});
            if let Some(size) = string_arg(args, "size").filter(|value| !value.trim().is_empty()) {
                payload["size"] = json!(size);
            }
            let bytes = media_request(
                &ctx.http,
                &endpoint,
                token.as_deref(),
                &payload,
                "IMAGE_GENERATION_FAILED",
            )
            .await?;
            let default_name = format!(
                "images/generated-{}.png",
                Utc::now().timestamp_millis()
            );
            let raw = string_arg(args, "path").unwrap_or(&default_name);
            let path = resolve_work_write_path(ctx, Some(raw))?;
            if let Some(parent) = path.parent() {
                tokio::fs::create_dir_all(parent).await.map_err(|error| {
                    tool_error("FILE_WRITE_FAILED", format!("创建目录失败: {error}"), false)
                })?;
            }
            tokio::fs::write(&path, &bytes)
                .await
                .map_err(|error| tool_error("FILE_WRITE_FAILED", format!("保存图片失败: {error}"), false))?;
            Ok(json!({
                "ok": true,
                "path": raw,
                "bytes": bytes.len(),
                "model": model
            }))
        }
        "video_generation" => {
            reject_unknown_args(obj, &["prompt", "seconds", "path"])?;
            let prompt = string_arg(args, "prompt")
                .map(str::trim)
                .filter(|value| !value.is_empty())
                .ok_or_else(|| tool_error("INVALID_TOOL_ARGS", "缺少 prompt", true))?;
            if prompt.chars().count() > 4000 {
                return Err(tool_error("INVALID_TOOL_ARGS", "prompt 不能超过 4000 字符", true));
            }
            let endpoint = std::env::var("BOT_LAUNCHER_VIDEO_ENDPOINT")
                .ok()
                .filter(|value| !value.trim().is_empty())
                .ok_or_else(|| {
                    tool_error(
                        "MEDIA_NOT_CONFIGURED",
                        "未配置视频生成端点（设置环境变量 BOT_LAUNCHER_VIDEO_ENDPOINT 后重启 platformd）",
                        false,
                    )
                })?;
            let model = std::env::var("BOT_LAUNCHER_VIDEO_MODEL")
                .ok()
                .filter(|value| !value.trim().is_empty())
                .unwrap_or_else(|| "video-model".into());
            let token = media_token("BOT_LAUNCHER_VIDEO_TOKEN_ENV", "BOT_LAUNCHER_VIDEO_TOKEN");
            let seconds = int_arg(args, "seconds").map(|value| value.clamp(1, 60));
            let mut payload = json!({"model": model, "prompt": prompt});
            if let Some(seconds) = seconds {
                payload["seconds"] = json!(seconds);
            }
            let bytes = media_request(
                &ctx.http,
                &endpoint,
                token.as_deref(),
                &payload,
                "VIDEO_GENERATION_FAILED",
            )
            .await?;
            let default_name = format!(
                "videos/generated-{}.mp4",
                Utc::now().timestamp_millis()
            );
            let raw = string_arg(args, "path").unwrap_or(&default_name);
            let path = resolve_work_write_path(ctx, Some(raw))?;
            if let Some(parent) = path.parent() {
                tokio::fs::create_dir_all(parent).await.map_err(|error| {
                    tool_error("FILE_WRITE_FAILED", format!("创建目录失败: {error}"), false)
                })?;
            }
            tokio::fs::write(&path, &bytes)
                .await
                .map_err(|error| tool_error("FILE_WRITE_FAILED", format!("保存视频失败: {error}"), false))?;
            Ok(json!({
                "ok": true,
                "path": raw,
                "bytes": bytes.len(),
                "model": model,
                "seconds": seconds
            }))
        }
        _ => Err(tool_error(
            "INTERNAL_ERROR",
            format!("工具未分配到 Office/媒体模块: {name}"),
            false,
        )),
    }
}
