//! User questions and manual handoff for computer-use tasks.
//!
//! `ask_user` blocks the tool call until the user resolves a pending question
//! or handoff card from the launcher (or API). It grants no permissions.

use crate::tools::{tool_error, ToolContext};
use crate::{db_error, new_id, AppError, AppState};
use agent_sidecar_contracts::Error;
use axum::extract::{Path, State};
use axum::routing::{get, post};
use axum::{Json, Router};
use serde::Deserialize;
use serde_json::{json, Value};
use sqlx::sqlite::SqlitePool;
use sqlx::Row;
use std::time::{Duration, Instant};

pub async fn migrate(pool: &SqlitePool) -> Result<(), sqlx::Error> {
    let statements = [
        "CREATE TABLE IF NOT EXISTS user_questions(\
            id TEXT PRIMARY KEY, run_id TEXT NOT NULL, session_id TEXT NOT NULL,\
            prompt TEXT NOT NULL, options_json TEXT NOT NULL DEFAULT '[]',\
            recommended_id TEXT, handoff INTEGER NOT NULL DEFAULT 0,\
            status TEXT NOT NULL DEFAULT 'pending', answer_json TEXT,\
            created_at TEXT NOT NULL, resolved_at TEXT)",
        "CREATE INDEX IF NOT EXISTS idx_user_questions_run ON user_questions(run_id, status)",
    ];
    for statement in statements {
        sqlx::query(statement).execute(pool).await?;
    }
    Ok(())
}

fn question_from_row(row: &sqlx::sqlite::SqliteRow) -> Value {
    let options: Value = row
        .try_get::<String, _>("options_json")
        .ok()
        .and_then(|text| serde_json::from_str(&text).ok())
        .unwrap_or_else(|| json!([]));
    let answer: Option<Value> = row
        .try_get::<Option<String>, _>("answer_json")
        .ok()
        .flatten()
        .and_then(|text| serde_json::from_str(&text).ok());
    json!({
        "id": row.try_get::<String, _>("id").unwrap_or_default(),
        "runId": row.try_get::<String, _>("run_id").unwrap_or_default(),
        "sessionId": row.try_get::<String, _>("session_id").unwrap_or_default(),
        "prompt": row.try_get::<String, _>("prompt").unwrap_or_default(),
        "options": options,
        "recommendedId": row.try_get::<Option<String>, _>("recommended_id").unwrap_or_default(),
        "handoff": row.try_get::<i64, _>("handoff").unwrap_or(0) != 0,
        "status": row.try_get::<String, _>("status").unwrap_or_default(),
        "answer": answer,
        "createdAt": row.try_get::<String, _>("created_at").unwrap_or_default(),
        "resolvedAt": row.try_get::<Option<String>, _>("resolved_at").unwrap_or_default(),
    })
}

pub async fn pending_question(pool: &SqlitePool, run_id: &str) -> Result<Option<Value>, sqlx::Error> {
    let row = sqlx::query(
        "SELECT * FROM user_questions WHERE run_id = ? AND status = 'pending' \
         ORDER BY created_at DESC, rowid DESC LIMIT 1",
    )
    .bind(run_id)
    .fetch_optional(pool)
    .await?;
    Ok(row.as_ref().map(question_from_row))
}

pub async fn get_question(pool: &SqlitePool, id: &str) -> Result<Option<Value>, sqlx::Error> {
    let row = sqlx::query("SELECT * FROM user_questions WHERE id = ?")
        .bind(id)
        .fetch_optional(pool)
        .await?;
    Ok(row.as_ref().map(question_from_row))
}

fn validate_ask_user_args(args: &Value) -> Result<Value, Error> {
    let Some(obj) = args.as_object() else {
        return Err(tool_error(
            "INVALID_TOOL_ARGS",
            "工具参数必须是 JSON 对象",
            true,
        ));
    };
    if let Some(key) = obj.keys().find(|key| {
        !matches!(
            key.as_str(),
            "prompt" | "options" | "recommendedId" | "recommended_id" | "handoff"
        )
    }) {
        return Err(tool_error(
            "INVALID_TOOL_ARGS",
            format!("工具入参包含未声明字段: {key}"),
            true,
        ));
    }
    let prompt = obj
        .get("prompt")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .ok_or_else(|| tool_error("INVALID_TOOL_ARGS", "缺少 prompt", true))?;
    if prompt.chars().count() > 2000 {
        return Err(tool_error(
            "INVALID_TOOL_ARGS",
            "prompt 不能超过 2000 字符",
            true,
        ));
    }
    let handoff = obj
        .get("handoff")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let mut options: Vec<Value> = Vec::new();
    let mut option_ids: Vec<String> = Vec::new();
    match obj.get("options") {
        None | Some(Value::Null) => {}
        Some(Value::Array(items)) => {
            if items.is_empty() || items.len() > 4 {
                return Err(tool_error(
                    "INVALID_TOOL_ARGS",
                    "options 需要 1–4 项",
                    true,
                ));
            }
            for item in items {
                let Some(map) = item.as_object() else {
                    return Err(tool_error(
                        "INVALID_TOOL_ARGS",
                        "options 项必须是对象",
                        true,
                    ));
                };
                if let Some(key) = map
                    .keys()
                    .find(|key| !matches!(key.as_str(), "id" | "label" | "description"))
                {
                    return Err(tool_error(
                        "INVALID_TOOL_ARGS",
                        format!("options 项包含未声明字段: {key}"),
                        true,
                    ));
                }
                let id = map
                    .get("id")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|value| !value.is_empty() && value.chars().count() <= 64)
                    .ok_or_else(|| {
                        tool_error("INVALID_TOOL_ARGS", "option.id 必须是 1–64 字符", true)
                    })?;
                if option_ids.iter().any(|existing| existing == id) {
                    return Err(tool_error(
                        "INVALID_TOOL_ARGS",
                        format!("option.id 重复: {id}"),
                        true,
                    ));
                }
                let label = map
                    .get("label")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|value| !value.is_empty() && value.chars().count() <= 120)
                    .ok_or_else(|| {
                        tool_error("INVALID_TOOL_ARGS", "option.label 必须是 1–120 字符", true)
                    })?;
                let description = map
                    .get("description")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|value| !value.is_empty());
                if description
                    .map(|value| value.chars().count() > 500)
                    .unwrap_or(false)
                {
                    return Err(tool_error(
                        "INVALID_TOOL_ARGS",
                        "option.description 不能超过 500 字符",
                        true,
                    ));
                }
                option_ids.push(id.to_string());
                let mut option = serde_json::Map::new();
                option.insert("id".into(), json!(id));
                option.insert("label".into(), json!(label));
                if let Some(description) = description {
                    option.insert("description".into(), json!(description));
                }
                options.push(Value::Object(option));
            }
        }
        Some(_) => {
            return Err(tool_error(
                "INVALID_TOOL_ARGS",
                "options 必须是数组",
                true,
            ))
        }
    }
    let recommended = obj
        .get("recommendedId")
        .or_else(|| obj.get("recommended_id"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .map(str::to_string);
    if let Some(recommended) = &recommended {
        if !option_ids.iter().any(|id| id == recommended) {
            return Err(tool_error(
                "INVALID_TOOL_ARGS",
                "recommendedId 必须匹配某个 option.id",
                true,
            ));
        }
    }
    Ok(json!({
        "prompt": prompt,
        "options": options,
        "recommendedId": recommended,
        "handoff": handoff,
    }))
}

pub async fn ask_user_tool(ctx: &ToolContext, args: &Value) -> Result<Value, Error> {
    let input = validate_ask_user_args(args)?;
    let prompt = input["prompt"].as_str().unwrap_or("");
    let options = input["options"].as_array().cloned().unwrap_or_default();
    let recommended = input["recommendedId"].as_str();
    let handoff = input["handoff"].as_bool().unwrap_or(false);
    ask_user_blocking(ctx, prompt, options, recommended, handoff).await
}

pub async fn ask_user_blocking(
    ctx: &ToolContext,
    prompt: &str,
    options: Vec<Value>,
    recommended: Option<&str>,
    handoff: bool,
) -> Result<Value, Error> {
    let run_status: Option<String> = sqlx::query_scalar("SELECT status FROM runs WHERE run_id = ?")
        .bind(&ctx.run_id)
        .fetch_optional(&ctx.pool)
        .await
        .map_err(|error| {
            tool_error(
                "USER_QUESTION_UNAVAILABLE",
                format!("读取运行状态失败: {error}"),
                true,
            )
        })?;
    if !matches!(run_status.as_deref(), Some("dispatching") | Some("running")) {
        return Err(tool_error(
            "USER_QUESTION_CANCELLED",
            "运行已结束，无法请求用户回答",
            false,
        ));
    }
    let question_id = new_id("uq");
    let now = crate::iso_now();
    sqlx::query(
        "UPDATE user_questions SET status='cancelled', resolved_at=? \
         WHERE run_id=? AND status='pending'",
    )
    .bind(&now)
    .bind(&ctx.run_id)
    .execute(&ctx.pool)
    .await
    .map_err(|error| {
        tool_error(
            "USER_QUESTION_UNAVAILABLE",
            format!("清理旧问题失败: {error}"),
            true,
        )
    })?;
    sqlx::query(
        "INSERT INTO user_questions(id, run_id, session_id, prompt, options_json, \
         recommended_id, handoff, status, created_at) VALUES(?,?,?,?,?,?,?,'pending',?)",
    )
    .bind(&question_id)
    .bind(&ctx.run_id)
    .bind(&ctx.session_id)
    .bind(prompt)
    .bind(serde_json::to_string(&options).unwrap_or_else(|_| "[]".into()))
    .bind(recommended)
    .bind(if handoff { 1_i64 } else { 0 })
    .bind(&now)
    .execute(&ctx.pool)
    .await
    .map_err(|error| {
        tool_error(
            "USER_QUESTION_UNAVAILABLE",
            format!("创建用户问题失败: {error}"),
            true,
        )
    })?;
    let timeout_secs = std::env::var("BOT_LAUNCHER_USER_QUESTION_TIMEOUT_SECS")
        .ok()
        .and_then(|value| value.trim().parse::<u64>().ok())
        .unwrap_or(600)
        .clamp(1, 3600);
    let started = Instant::now();
    loop {
        let row = sqlx::query(
            "SELECT status, answer_json FROM user_questions WHERE id = ?",
        )
        .bind(&question_id)
        .fetch_optional(&ctx.pool)
        .await
        .map_err(|error| {
            tool_error(
                "USER_QUESTION_UNAVAILABLE",
                format!("读取用户回答失败: {error}"),
                true,
            )
        })?;
        let Some(row) = row else {
            return Err(tool_error(
                "USER_QUESTION_CANCELLED",
                "用户问题已不存在",
                false,
            ));
        };
        let status: String = row.try_get("status").unwrap_or_default();
        let answer_json: Option<String> = row.try_get("answer_json").ok().flatten();
        match status.as_str() {
            "answered" | "continued" | "skipped" => {
                let mut answer: Value = answer_json
                    .as_deref()
                    .and_then(|text| serde_json::from_str(text).ok())
                    .unwrap_or_else(|| json!({}));
                if let Some(map) = answer.as_object_mut() {
                    map.insert("ok".into(), json!(true));
                    map.insert("questionId".into(), json!(question_id));
                    map.insert("handoff".into(), json!(handoff));
                }
                return Ok(answer);
            }
            "cancelled" | "expired" => {
                return Err(tool_error(
                    "USER_QUESTION_CANCELLED",
                    "用户问题已取消或超时",
                    false,
                ));
            }
            "pending" => {}
            other => {
                return Err(tool_error(
                    "USER_QUESTION_CANCELLED",
                    format!("用户问题状态异常: {other}"),
                    false,
                ));
            }
        }
        let run_status: Option<String> = sqlx::query_scalar("SELECT status FROM runs WHERE run_id = ?")
            .bind(&ctx.run_id)
            .fetch_optional(&ctx.pool)
            .await
            .map_err(|error| {
                tool_error(
                    "USER_QUESTION_UNAVAILABLE",
                    format!("读取运行状态失败: {error}"),
                    true,
                )
            })?;
        if !matches!(run_status.as_deref(), Some("dispatching") | Some("running")) {
            let now = crate::iso_now();
            let _ = sqlx::query(
                "UPDATE user_questions SET status='cancelled', resolved_at=? WHERE id=? AND status='pending'",
            )
            .bind(&now)
            .bind(&question_id)
            .execute(&ctx.pool)
            .await;
            return Err(tool_error(
                "USER_QUESTION_CANCELLED",
                "运行已结束，用户问题已取消",
                false,
            ));
        }
        if started.elapsed().as_secs() >= timeout_secs {
            let now = crate::iso_now();
            let _ = sqlx::query(
                "UPDATE user_questions SET status='expired', resolved_at=? WHERE id=? AND status='pending'",
            )
            .bind(&now)
            .bind(&question_id)
            .execute(&ctx.pool)
            .await;
            return Err(tool_error(
                "USER_QUESTION_TIMEOUT",
                "等待用户回答超时，这一步未完成；请告知用户或改用其他方式",
                false,
            ));
        }
        tokio::time::sleep(Duration::from_millis(120)).await;
    }
}

async fn resolve_question(
    pool: &SqlitePool,
    id: &str,
    action: &str,
    option_id: Option<&str>,
    text: Option<&str>,
    actor: &str,
) -> Result<Option<Value>, sqlx::Error> {
    let row = sqlx::query("SELECT * FROM user_questions WHERE id = ?")
        .bind(id)
        .fetch_optional(pool)
        .await?;
    let Some(row) = row else {
        return Ok(None);
    };
    let status: String = row.try_get("status").unwrap_or_default();
    if status != "pending" {
        return Ok(Some(question_from_row(&row)));
    }
    let run_id: String = row.try_get("run_id").unwrap_or_default();
    let handoff = row.try_get::<i64, _>("handoff").unwrap_or(0) != 0;
    let answer = json!({
        "action": match action {
            "continue" => "continue",
            "skip" => "skip",
            "answer" => "answer",
            other => other,
        },
        "optionId": option_id.filter(|value| !value.is_empty()),
        "text": text.map(str::trim).filter(|value| !value.is_empty()),
    });
    let stored_status = match action {
        "continue" => "continued",
        "skip" => "skipped",
        _ => "answered",
    };
    let now = crate::iso_now();
    sqlx::query(
        "UPDATE user_questions SET status=?, answer_json=?, resolved_at=? \
         WHERE id=? AND status='pending'",
    )
    .bind(stored_status)
    .bind(serde_json::to_string(&answer).unwrap_or_else(|_| "{}".into()))
    .bind(&now)
    .bind(id)
    .execute(pool)
    .await?;
    let _ = crate::approvals::record_audit(
        pool,
        "user_question",
        "resolved",
        actor,
        None,
        Some(&run_id),
        Some(if handoff { "ask_user_handoff" } else { "ask_user" }),
        None,
        json!({
            "questionId": id,
            "action": action,
            "handoff": handoff,
            "optionId": option_id,
        }),
    )
    .await;
    get_question(pool, id).await
}

async fn pending_question_handler(
    State(state): State<AppState>,
    Path(run_id): Path<String>,
) -> Result<Json<Value>, AppError> {
    let exists: Option<String> = sqlx::query_scalar("SELECT run_id FROM runs WHERE run_id = ?")
        .bind(&run_id)
        .fetch_optional(&state.inner.pool)
        .await
        .map_err(|error| db_error("load run", error))?;
    if exists.is_none() {
        return Err(AppError::not_found("RUN_NOT_FOUND", "运行不存在"));
    }
    let question = pending_question(&state.inner.pool, &run_id)
        .await
        .map_err(|error| db_error("load user question", error))?;
    Ok(Json(json!({"runId": run_id, "question": question})))
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct ResolveQuestionInput {
    #[serde(default)]
    action: Option<String>,
    #[serde(default)]
    option_id: Option<String>,
    #[serde(default)]
    text: Option<String>,
}

async fn resolve_question_handler(
    State(state): State<AppState>,
    Path(id): Path<String>,
    Json(input): Json<ResolveQuestionInput>,
) -> Result<Json<Value>, AppError> {
    let existing = get_question(&state.inner.pool, &id)
        .await
        .map_err(|error| db_error("load user question", error))?
        .ok_or_else(|| AppError::not_found("USER_QUESTION_NOT_FOUND", "用户问题不存在"))?;
    if existing.get("status").and_then(Value::as_str) != Some("pending") {
        return Err(AppError::conflict(
            "USER_QUESTION_CLOSED",
            "该问题已回答、跳过或取消",
        ));
    }
    let handoff = existing
        .get("handoff")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let options: Vec<String> = existing
        .get("options")
        .and_then(Value::as_array)
        .map(|items| {
            items
                .iter()
                .filter_map(|item| item.get("id").and_then(Value::as_str).map(str::to_string))
                .collect()
        })
        .unwrap_or_default();
    let action = input
        .action
        .as_deref()
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .unwrap_or(if handoff { "continue" } else { "answer" })
        .to_ascii_lowercase();
    let option_id = input
        .option_id
        .as_deref()
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .map(str::to_string);
    let text = input.text.as_deref();
    match action.as_str() {
        "skip" => {}
        "continue" if handoff => {}
        "answer" if !handoff => {
            if options.is_empty() {
                if text.map(str::trim).filter(|value| !value.is_empty()).is_none() {
                    return Err(AppError::bad_request(
                        "INVALID_USER_ANSWER",
                        "该问题需要填写回答文本",
                    ));
                }
            } else if option_id
                .as_deref()
                .map(|id| !options.iter().any(|option| option == id))
                .unwrap_or(true)
                && text.map(str::trim).filter(|value| !value.is_empty()).is_none()
            {
                return Err(AppError::bad_request(
                    "INVALID_USER_ANSWER",
                    "请选择一个有效选项或填写回答文本",
                ));
            }
        }
        _ => {
            return Err(AppError::bad_request(
                "INVALID_USER_ANSWER",
                if handoff {
                    "人工接管只接受 continue 或 skip"
                } else {
                    "普通提问只接受 answer 或 skip"
                },
            ))
        }
    }
    if let Some(text) = text {
        if text.chars().count() > 4000 {
            return Err(AppError::bad_request(
                "INVALID_USER_ANSWER",
                "回答文本不能超过 4000 字符",
            ));
        }
    }
    let question = resolve_question(
        &state.inner.pool,
        &id,
        &action,
        option_id.as_deref(),
        text,
        "user",
    )
    .await
    .map_err(|error| db_error("resolve user question", error))?
    .ok_or_else(|| AppError::not_found("USER_QUESTION_NOT_FOUND", "用户问题不存在"))?;
    Ok(Json(json!({"ok": true, "question": question})))
}

pub async fn cancel_pending_for_run(
    pool: &SqlitePool,
    run_id: &str,
    reason: &str,
) -> Result<(), sqlx::Error> {
    let now = crate::iso_now();
    let rows = sqlx::query(
        "SELECT id, session_id FROM user_questions WHERE run_id = ? AND status = 'pending'",
    )
    .bind(run_id)
    .fetch_all(pool)
    .await?;
    for row in rows {
        let id: String = row.try_get("id").unwrap_or_default();
        let session_id: String = row.try_get("session_id").unwrap_or_default();
        let result = sqlx::query(
            "UPDATE user_questions SET status='cancelled', resolved_at=? \
             WHERE id=? AND status='pending'",
        )
        .bind(&now)
        .bind(&id)
        .execute(pool)
        .await?;
        if result.rows_affected() > 0 {
            let _ = crate::approvals::record_audit(
                pool,
                "user_question",
                "cancelled",
                "platform",
                Some(&session_id),
                Some(run_id),
                Some("ask_user"),
                None,
                json!({"questionId": id, "reason": reason}),
            )
            .await;
        }
    }
    Ok(())
}

pub fn routes() -> Router<AppState> {
    Router::new()
        .route(
            "/api/runs/{id}/user-question",
            get(pending_question_handler),
        )
        .route(
            "/api/user-questions/{id}/resolve",
            post(resolve_question_handler),
        )
}
