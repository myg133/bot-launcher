//! Settings HTTP API and persistence helpers.

use super::*;
use config::MutableSettings;

pub(super) async fn get_settings(
    State(state): State<AppState>,
) -> Result<Json<Value>, AppError> {
    let settings = state.inner.settings.read().await.clone();
    let sandbox = settings.sandbox.clone();
    let defs = tools::build_tools();
    let available: Vec<Value> = defs
        .iter()
        .map(|def| {
            json!({
                "name": def.name,
                "title": def.spec.title,
                "description": def.spec.description,
                "mutating": def.mutating,
                "category": tools::tool_category(&def.name)
            })
        })
        .collect();
    let security_presets = permissions::preset_catalog(&defs);
    Ok(Json(json!({
        "settings": settings,
        "availableTools": available,
        "securityPresets": security_presets,
        "sidecarUrl": state.inner.cfg.sidecar.url,
        "callbackUrl": state.inner.cfg.callback_url,
        "dataDir": state.inner.cfg.data_dir,
        "sandbox": sandbox,
        "config": {
            "listen": state.inner.cfg.listen,
            "sidecar": {
                "url": state.inner.cfg.sidecar.url,
                "delivery": state.inner.cfg.sidecar.delivery,
                "spawn": state.inner.cfg.sidecar.spawn,
                "binary": state.inner.cfg.sidecar.binary,
                "configPath": state.inner.cfg.sidecar.config_path,
                "workRoot": state.inner.cfg.sidecar.work_root,
            },
            "background": state.inner.cfg.background,
            "callbackUrl": state.inner.cfg.callback_url,
            "dataDir": state.inner.cfg.data_dir,
            "apiAuthEnabled": state.inner.cfg.api_token.as_deref().map(|t| !t.is_empty()).unwrap_or(false),
            "callbackAuthEnabled": state.inner.cfg.callback_token.as_deref().map(|t| !t.is_empty()).unwrap_or(false),
        }
    })))
}

pub(super) async fn put_settings(
    State(state): State<AppState>,
    Json(payload): Json<Value>,
) -> Result<Json<Value>, AppError> {
    let Some(object) = payload.as_object() else {
        return Err(AppError::bad_request(
            "INVALID_SETTINGS",
            "配置必须是 JSON 对象",
        ));
    };
    for section in ["runtime", "policy", "ui"] {
        if !object.contains_key(section) {
            return Err(AppError::bad_request(
                "INVALID_SETTINGS",
                format!("缺少配置段: {section}"),
            ));
        }
    }
    let previous_vision = state.inner.settings.read().await.vision.clone();
    let existing_vision = previous_vision.clone();
    let has_vision = object.contains_key("vision");
    let mut settings: MutableSettings = serde_json::from_value(payload)
        .map_err(|e| AppError::bad_request("INVALID_SETTINGS", format!("配置格式不正确: {e}")))?;
    if !has_vision {
        settings.vision = existing_vision;
    }
    let defs = tools::build_tools();
    let level = permissions::normalize_level(&settings.policy.security_preset);
    permissions::apply_preset(&mut settings.policy, &level, &defs)
        .map_err(|m| AppError::bad_request("INVALID_SETTINGS", m))?;
    let known: Vec<&str> = defs.iter().map(|d| d.name.as_str()).collect();
    settings
        .validate(&known)
        .map_err(|m| AppError::bad_request("INVALID_SETTINGS", m))?;
    vision_models::validate_models(&settings.vision.models)
        .map_err(|m| AppError::bad_request("INVALID_SETTINGS", m))?;
    let install_missing = settings.vision.enabled
        && settings.vision.auto_install
        && !previous_vision.enabled;
    let _guard = state.inner.settings_write_lock.lock().await;
    write_settings_db_and_memory(&state, &settings).await?;
    drop(_guard);
    vision_models::apply_vision_settings(&state, install_missing).await;
    Ok(Json(json!({ "settings": settings })))
}

pub(crate) async fn write_settings_db_and_memory(
    state: &AppState,
    settings: &MutableSettings,
) -> Result<(), AppError> {
    let value = serde_json::to_string(settings).map_err(|_| AppError::internal())?;
    let now = iso_now();
    sqlx::query(
        "INSERT INTO settings(key, value, updated_at) VALUES('settings', ?, ?) \
         ON CONFLICT(key) DO UPDATE SET value = excluded.value, updated_at = excluded.updated_at",
    )
    .bind(&value)
    .bind(&now)
    .execute(&state.inner.pool)
    .await
    .map_err(|e| db_error("save settings", e))?;
    *state.inner.settings.write().await = settings.clone();
    Ok(())
}

/// Apply a partial settings patch for the agent tool. Serializes writes with
/// HTTP PUT, validates against known tools, persists to SQLite/in-memory state,
/// and records a redacted audit diff (MutableSettings contains no secrets).
pub(crate) async fn apply_settings_patch(
    state: &AppState,
    patch: &config::SettingsPatch,
    reason: &str,
    actor: &str,
    session_id: Option<&str>,
    run_id: Option<&str>,
) -> Result<(MutableSettings, Vec<String>), AppError> {
    let _guard = state.inner.settings_write_lock.lock().await;
    let current = state.inner.settings.read().await.clone();
    let previous_vision = current.vision.clone();
    let mut next = patch
        .apply(current.clone())
        .map_err(|message| AppError::bad_request("INVALID_SETTINGS", message))?;
    let defs = tools::build_tools();
    let level = permissions::normalize_level(&next.policy.security_preset);
    permissions::apply_preset(&mut next.policy, &level, &defs)
        .map_err(|message| AppError::bad_request("INVALID_SETTINGS", message))?;
    let known: Vec<&str> = defs.iter().map(|d| d.name.as_str()).collect();
    next.validate(&known)
        .map_err(|message| AppError::bad_request("INVALID_SETTINGS", message))?;
    vision_models::validate_models(&next.vision.models)
        .map_err(|message| AppError::bad_request("INVALID_SETTINGS", message))?;
    let changed = config::changed_settings_paths(&current, &next);
    if changed.is_empty() {
        return Ok((current, changed));
    }
    write_settings_db_and_memory(state, &next).await?;
    let detail = json!({
        "reason": reason,
        "changed": &changed,
        "before": &current,
        "after": &next,
    });
    let _ = approvals::record_audit(
        &state.inner.pool,
        "settings",
        "updated",
        actor,
        session_id,
        run_id,
        Some("settings_update"),
        None,
        detail,
    )
    .await;
    drop(_guard);
    let install_missing = next.vision.enabled
        && next.vision.auto_install
        && !previous_vision.enabled;
    vision_models::apply_vision_settings(state, install_missing).await;
    Ok((next, changed))
}
