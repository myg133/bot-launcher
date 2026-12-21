//! Settings tool handlers.

use super::*;

pub(super) async fn execute(
    name: &str,
    obj: &serde_json::Map<String, Value>,
    args: &Value,
    _notes_dir: &Path,
    ctx: &ToolContext,
) -> Result<Value, Error> {
    match name {
        "settings_get" => {
            reject_unknown_args(obj, &[])?;
            let state = require_app_state(ctx)?;
            let settings = state.inner.settings.read().await.clone();
            Ok(json!({
                "ok": true,
                "settings": settings,
                "sensitiveFields": [
                    "policy",
                    "sandbox",
                    "runtime.engine",
                    "runtime.modelId",
                    "runtime.baseUrl",
                    "runtime.modelTokenEnv",
                    "runtime.providerId",
                    "runtime.maxCostMicros",
                    "runtime.inputPriceMicrosPer1k",
                    "runtime.outputPriceMicrosPer1k"
                ],
                "readOnly": [
                    "ui.hotkey 仅用于 i3 配置参考，不能通过该工具修改",
                    "config.json 中的 listen/dataDir/sidecar/api/callback 密钥不会暴露或修改"
                ],
                "notes": "敏感字段每次修改都需要用户单独批准；普通字段遵循工具审批策略。"
            }))
        }
        "settings_update" => {
            reject_unknown_args(obj, &["reason", "patch"])?;
            let reason = string_arg(args, "reason")
                .map(str::trim)
                .filter(|value| !value.is_empty())
                .ok_or_else(|| {
                    tool_error("INVALID_TOOL_ARGS", "reason 不能为空", true)
                })?;
            if reason.chars().count() > 200 {
                return Err(tool_error(
                    "INVALID_TOOL_ARGS",
                    "reason 不能超过 200 个字符",
                    true,
                ));
            }
            let patch_value = obj.get("patch").ok_or_else(|| {
                tool_error("INVALID_TOOL_ARGS", "缺少配置补丁 patch", true)
            })?;
            if !patch_value.is_object() {
                return Err(tool_error(
                    "INVALID_TOOL_ARGS",
                    "patch 必须是 JSON 对象",
                    true,
                ));
            }
            let patch: crate::config::SettingsPatch =
                serde_json::from_value(patch_value.clone()).map_err(|error| {
                    tool_error(
                        "INVALID_TOOL_ARGS",
                        format!("配置补丁格式错误: {error}"),
                        true,
                    )
                })?;
            if patch.is_empty() {
                return Err(tool_error(
                    "INVALID_TOOL_ARGS",
                    "配置补丁不能为空",
                    true,
                ));
            }
            let state = require_app_state(ctx)?;
            match crate::apply_settings_patch(
                &state,
                &patch,
                reason,
                "agent",
                Some(ctx.session_id.as_str()),
                Some(ctx.run_id.as_str()),
            )
            .await
            {
                Ok((settings, changed)) => {
                    let mut response = json!({
                        "ok": true,
                        "changed": changed,
                        "noChange": changed.is_empty(),
                        "settings": settings,
                    });
                    if changed.is_empty() {
                        response["note"] = json!("配置未发生变化");
                    }
                    Ok(response)
                }
                Err(error) => Err(tool_error(
                    error.code.as_str(),
                    error.message,
                    false,
                )),
            }
        }
        _ => Err(tool_error(
            "INTERNAL_ERROR",
            format!("工具未分配到设置模块: {name}"),
            false,
        )),
    }
}
