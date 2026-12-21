use crate::cua::common::AppRule;
use crate::cua::control::{
    control_state, emergency_stop_all, get_confirmation, mark_run_stopped, pause_run,
    resolve_confirmation, resume_run, set_foreground_mode,
};
use crate::cua::rules::{
    delete_rule, effective_rules, env_allowed_apps, env_blocked_apps, list_rules, set_rule,
};
use crate::cua::screenshots::screenshot_retention_secs;
use crate::cua::steps::list_steps;
use crate::{db_error, AppError, AppState};
use axum::extract::{Path, Query, State};
use axum::routing::{get, post, put};
use axum::{Json, Router};
use serde::Deserialize;
use serde_json::{json, Value};

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct StepsQuery {
    run_id: Option<String>,
    session_id: Option<String>,
    limit: Option<u32>,
}

async fn list_steps_handler(
    State(state): State<AppState>,
    Query(query): Query<StepsQuery>,
) -> Result<Json<Value>, AppError> {
    let limit = query.limit.unwrap_or(50).clamp(1, 200) as usize;
    let steps = list_steps(
        &state.inner.pool,
        query.run_id.as_deref(),
        query.session_id.as_deref(),
        limit,
    )
    .await
    .map_err(|error| db_error("list computer steps", error))?;
    Ok(Json(json!({"steps": steps})))
}

async fn run_steps_handler(
    State(state): State<AppState>,
    Path(id): Path<String>,
) -> Result<Json<Value>, AppError> {
    let exists: Option<String> = sqlx::query_scalar("SELECT run_id FROM runs WHERE run_id = ?")
        .bind(&id)
        .fetch_optional(&state.inner.pool)
        .await
        .map_err(|error| db_error("load run", error))?;
    if exists.is_none() {
        return Err(AppError::not_found("RUN_NOT_FOUND", "运行不存在"));
    }
    let steps = list_steps(&state.inner.pool, Some(&id), None, 100)
        .await
        .map_err(|error| db_error("list computer steps", error))?;
    Ok(Json(json!({"runId": id, "steps": steps})))
}

#[derive(Deserialize, Default)]
struct ReasonInput {
    #[serde(default)]
    reason: Option<String>,
}

async fn ensure_run_exists(state: &AppState, id: &str) -> Result<(), AppError> {
    let exists: Option<String> = sqlx::query_scalar("SELECT run_id FROM runs WHERE run_id = ?")
        .bind(id)
        .fetch_optional(&state.inner.pool)
        .await
        .map_err(|error| db_error("load run", error))?;
    if exists.is_none() {
        return Err(AppError::not_found("RUN_NOT_FOUND", "运行不存在"));
    }
    Ok(())
}

async fn control_handler(
    State(state): State<AppState>,
    Path(id): Path<String>,
) -> Result<Json<Value>, AppError> {
    ensure_run_exists(&state, &id).await?;
    let control = control_state(&state.inner.pool, &id)
        .await
        .map_err(|error| db_error("load computer control", error))?;
    Ok(Json(json!({"runId": id, "control": control.to_json()})))
}

async fn stop_run_handler(
    State(state): State<AppState>,
    Path(id): Path<String>,
    Json(input): Json<ReasonInput>,
) -> Result<Json<Value>, AppError> {
    ensure_run_exists(&state, &id).await?;
    let reason = input
        .reason
        .as_deref()
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .unwrap_or("用户停止本次运行的电脑操作")
        .to_string();
    let stopped_at = mark_run_stopped(&state.inner.pool, &id, &reason, "user")
        .await
        .map_err(|error| db_error("stop computer run", error))?;
    let control = control_state(&state.inner.pool, &id)
        .await
        .map_err(|error| db_error("load computer control", error))?;
    Ok(Json(json!({
        "ok": true,
        "runId": id,
        "stopped": true,
        "stoppedAt": stopped_at,
        "control": control.to_json(),
    })))
}

async fn pause_run_handler(
    State(state): State<AppState>,
    Path(id): Path<String>,
    Json(input): Json<ReasonInput>,
) -> Result<Json<Value>, AppError> {
    ensure_run_exists(&state, &id).await?;
    let reason = input
        .reason
        .as_deref()
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .unwrap_or("用户暂停本次运行的电脑操作");
    let control = pause_run(&state.inner.pool, &id, reason, "user")
        .await
        .map_err(|error| db_error("pause computer run", error))?;
    Ok(Json(json!({"ok": true, "runId": id, "paused": true, "control": control.to_json()})))
}

async fn resume_run_handler(
    State(state): State<AppState>,
    Path(id): Path<String>,
) -> Result<Json<Value>, AppError> {
    ensure_run_exists(&state, &id).await?;
    let control = resume_run(&state.inner.pool, &id, "user")
        .await
        .map_err(|error| db_error("resume computer run", error))?;
    Ok(Json(json!({"ok": true, "runId": id, "paused": false, "control": control.to_json()})))
}

#[derive(Deserialize, Default)]
struct ForegroundInput {
    #[serde(default)]
    mode: Option<String>,
    #[serde(default)]
    decision: Option<String>,
}

async fn set_foreground_handler(
    State(state): State<AppState>,
    Path(id): Path<String>,
    Json(input): Json<ForegroundInput>,
) -> Result<Json<Value>, AppError> {
    ensure_run_exists(&state, &id).await?;
    let raw = input
        .mode
        .or(input.decision)
        .unwrap_or_else(|| "ask".to_string());
    let normalized = raw.trim().to_ascii_lowercase();
    let mode = match normalized.as_str() {
        "allow_run" | "allow" => Some("allow_run"),
        "ask" | "reset" | "auto" => None,
        _ => {
            return Err(AppError::bad_request(
                "INVALID_FOREGROUND_MODE",
                "mode/decision 只能是 allow_run 或 ask",
            ))
        }
    };
    let control = set_foreground_mode(&state.inner.pool, &id, mode, "user")
        .await
        .map_err(|error| db_error("set foreground mode", error))?;
    Ok(Json(json!({"ok": true, "runId": id, "control": control.to_json()})))
}

#[derive(Deserialize)]
struct ResolveConfirmationInput {
    decision: String,
}

async fn resolve_confirmation_handler(
    State(state): State<AppState>,
    Path(id): Path<String>,
    Json(input): Json<ResolveConfirmationInput>,
) -> Result<Json<Value>, AppError> {
    let existing = get_confirmation(&state.inner.pool, &id)
        .await
        .map_err(|error| db_error("load confirmation", error))?
        .ok_or_else(|| AppError::not_found("CONFIRMATION_NOT_FOUND", "前台确认不存在"))?;
    if existing.get("status").and_then(Value::as_str) != Some("pending") {
        return Err(AppError::conflict(
            "CONFIRMATION_CLOSED",
            "前台确认已处理或已过期",
        ));
    }
    let decision = input.decision.trim().to_ascii_lowercase();
    if !matches!(decision.as_str(), "allow" | "allow_run" | "allow_app" | "skip") {
        return Err(AppError::bad_request(
            "INVALID_CONFIRMATION_DECISION",
            "decision 只能是 allow、allow_run、allow_app 或 skip",
        ));
    }
    if decision == "allow_app"
        && existing
            .get("app")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|value| !value.is_empty())
            .is_none()
    {
        return Err(AppError::bad_request(
            "FOREGROUND_APP_REQUIRED",
            "allow_app 需要本次前台确认包含目标应用",
        ));
    }
    let confirmation = resolve_confirmation(&state.inner.pool, &id, &decision, "user")
        .await
        .map_err(|error| db_error("resolve confirmation", error))?
        .ok_or_else(|| AppError::not_found("CONFIRMATION_NOT_FOUND", "前台确认不存在"))?;
    let run_id = confirmation
        .get("runId")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string();
    let control = control_state(&state.inner.pool, &run_id)
        .await
        .map_err(|error| db_error("load computer control", error))?;
    Ok(Json(json!({
        "ok": true,
        "confirmation": confirmation,
        "control": control.to_json(),
    })))
}

async fn emergency_stop_handler(
    State(state): State<AppState>,
    Json(input): Json<ReasonInput>,
) -> Result<Json<Value>, AppError> {
    let reason = input
        .reason
        .as_deref()
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .unwrap_or("用户急停全部电脑操作");
    let stopped = emergency_stop_all(&state.inner.pool, reason, "user")
        .await
        .map_err(|error| db_error("emergency stop computer runs", error))?;
    Ok(Json(json!({
        "ok": true,
        "stoppedRunIds": stopped,
        "stoppedCount": stopped.len(),
    })))
}

async fn list_rules_handler(State(state): State<AppState>) -> Result<Json<Value>, AppError> {
    let rules = list_rules(&state.inner.pool)
        .await
        .map_err(|error| db_error("list computer rules", error))?;
    let rules: Vec<Value> = rules.iter().map(AppRule::to_json).collect();
    let (blocked, allowed) = effective_rules(&state.inner.pool)
        .await
        .map_err(|error| db_error("effective computer rules", error))?;
    Ok(Json(json!({
        "rules": rules,
        "blockedApps": blocked,
        "allowedApps": allowed,
        "env": {
            "blockedApps": env_blocked_apps(),
            "allowedApps": env_allowed_apps(),
        }
    })))
}

#[derive(Deserialize)]
struct RuleInput {
    mode: String,
}

async fn set_rule_handler(
    State(state): State<AppState>,
    Path(app_id): Path<String>,
    Json(input): Json<RuleInput>,
) -> Result<Json<Value>, AppError> {
    let app_id = app_id.trim().to_ascii_lowercase();
    if app_id.is_empty() || app_id.len() > 128 {
        return Err(AppError::bad_request(
            "INVALID_COMPUTER_RULE",
            "appId 长度需在 1–128 之间",
        ));
    }
    let mode = input.mode.trim().to_ascii_lowercase();
    if !matches!(mode.as_str(), "blocked" | "allowed") {
        return Err(AppError::bad_request(
            "INVALID_COMPUTER_RULE",
            "mode 只能是 blocked 或 allowed",
        ));
    }
    let rule = set_rule(&state.inner.pool, &app_id, &mode)
        .await
        .map_err(|error| db_error("save computer rule", error))?;
    Ok(Json(json!({"rule": rule.to_json()})))
}

async fn delete_rule_handler(
    State(state): State<AppState>,
    Path(app_id): Path<String>,
) -> Result<Json<Value>, AppError> {
    let deleted = delete_rule(&state.inner.pool, &app_id)
        .await
        .map_err(|error| db_error("delete computer rule", error))?;
    if !deleted {
        return Err(AppError::not_found("COMPUTER_RULE_NOT_FOUND", "应用规则不存在"));
    }
    Ok(Json(json!({"ok": true})))
}

async fn computer_status_handler(State(state): State<AppState>) -> Result<Json<Value>, AppError> {
    let (blocked, allowed) = effective_rules(&state.inner.pool)
        .await
        .map_err(|error| db_error("effective computer rules", error))?;
    let backends = crate::computer::detect_backends();
    Ok(Json(json!({
        "backends": backends,
        "blockedApps": blocked,
        "allowedApps": allowed,
        "screenshotTtlSeconds": 300,
        "screenshotRetentionSeconds": screenshot_retention_secs(),
        "visionDetection": crate::vision::status_json(),
        "controls": {
            "stopPerRun": true,
            "pauseResume": true,
            "foregroundConfirm": true,
            "emergencyStopAll": true,
            "appRules": true,
            "stepLog": true,
        }
    })))
}

pub fn routes() -> Router<AppState> {
    Router::new()
        .route("/api/computer/status", get(computer_status_handler))
        .route("/api/computer/steps", get(list_steps_handler))
        .route("/api/computer/app-rules", get(list_rules_handler))
        .route(
            "/api/computer/app-rules/{app_id}",
            put(set_rule_handler).delete(delete_rule_handler),
        )
        .route("/api/runs/{id}/computer/stop", post(stop_run_handler))
        .route("/api/runs/{id}/computer/control", get(control_handler))
        .route("/api/runs/{id}/computer/pause", post(pause_run_handler))
        .route("/api/runs/{id}/computer/resume", post(resume_run_handler))
        .route(
            "/api/runs/{id}/computer/foreground",
            post(set_foreground_handler),
        )
        .route(
            "/api/computer/confirmations/{id}/resolve",
            post(resolve_confirmation_handler),
        )
        .route(
            "/api/computer/emergency-stop",
            post(emergency_stop_handler),
        )
        .route("/api/runs/{id}/computer-steps", get(run_steps_handler))
}
