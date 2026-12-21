//! Group plan views, queries, and creation/read HTTP handlers.

use super::*;

pub(crate) async fn session_plan_values(
    pool: &SqlitePool,
    session_id: &str,
) -> Result<Vec<Value>, sqlx::Error> {
    let rows = sqlx::query(
        "SELECT id FROM group_plans WHERE session_id = ? ORDER BY updated_at DESC, rowid DESC LIMIT 20",
    )
    .bind(session_id)
    .fetch_all(pool)
    .await?;
    let mut plans = Vec::with_capacity(rows.len());
    for row in rows {
        let plan_id: String = row.try_get("id").unwrap_or_default();
        if let Some(plan) = get_group_plan_view(pool, &plan_id).await? {
            plans.push(plan);
        }
    }
    Ok(plans)
}

pub(crate) async fn get_group_plan_view(pool: &SqlitePool, plan_id: &str) -> Result<Option<Value>, sqlx::Error> {
    let Some(row) = sqlx::query("SELECT * FROM group_plans WHERE id = ?")
        .bind(plan_id)
        .fetch_optional(pool)
        .await?
    else {
        return Ok(None);
    };
    let tasks = sqlx::query("SELECT * FROM group_tasks WHERE plan_id = ? ORDER BY created_at ASC, rowid ASC")
        .bind(plan_id)
        .fetch_all(pool)
        .await?;
    let task_values: Vec<Value> = tasks.iter().map(group_task_from_row).collect();
    let graph = build_dependency_graph(&task_values);
    let mut plan = plan_from_row(&row);
    if let Some(obj) = plan.as_object_mut() {
        obj.insert("tasks".into(), json!(task_values));
        obj.insert("dependencyGraph".into(), graph);
    }
    Ok(Some(plan))
}

pub(crate) async fn recent_group_plans_with_tasks(
    pool: &SqlitePool,
    limit: i64,
) -> Result<Vec<Value>, sqlx::Error> {
    let rows = sqlx::query(
        "SELECT id FROM group_plans ORDER BY updated_at DESC, rowid DESC LIMIT ?",
    )
    .bind(limit)
    .fetch_all(pool)
    .await?;
    let mut plans = Vec::with_capacity(rows.len());
    for row in rows {
        let plan_id: String = row.try_get("id").unwrap_or_default();
        if let Some(plan) = get_group_plan_view(pool, &plan_id).await? {
            plans.push(plan);
        }
    }
    Ok(plans)
}

pub(crate) async fn list_group_plans_handler(
    State(state): State<AppState>,
) -> Result<Json<Value>, AppError> {
    let plans = recent_group_plans_with_tasks(&state.inner.pool, 100)
        .await
        .map_err(|e| db_error("list group plans", e))?;
    Ok(Json(json!({"plans": plans})))
}

pub(crate) async fn collaboration_overview_handler(
    State(state): State<AppState>,
) -> Result<Json<Value>, AppError> {
    let plans = recent_group_plans_with_tasks(&state.inner.pool, 20)
        .await
        .map_err(|e| db_error("collaboration plans", e))?;
    let task_rows = sqlx::query(
        "SELECT * FROM tasks ORDER BY updated_at DESC, rowid DESC LIMIT 50",
    )
    .fetch_all(&state.inner.pool)
    .await
    .map_err(|e| db_error("collaboration tasks", e))?;
    let tasks: Vec<Value> = task_rows.iter().map(task_from_row).collect();
    let bot_contact_rows = sqlx::query(
        "SELECT * FROM bot_contacts ORDER BY created_at DESC LIMIT 100",
    )
    .fetch_all(&state.inner.pool)
    .await
    .map_err(|e| db_error("collaboration bot contacts", e))?;
    let bot_contacts: Vec<Value> = bot_contact_rows.iter().map(contact_from_row).collect();
    let contact_rows = sqlx::query("SELECT * FROM contacts ORDER BY name ASC LIMIT 100")
        .fetch_all(&state.inner.pool)
        .await
        .map_err(|e| db_error("collaboration contacts", e))?;
    let contacts: Vec<Value> = contact_rows
        .iter()
        .map(contact_entry_from_row)
        .collect();
    Ok(Json(json!({
        "plans": plans,
        "tasks": tasks,
        "botContacts": bot_contacts,
        "contacts": contacts,
    })))
}

pub(crate) async fn create_group_plan_handler(
    State(state): State<AppState>,
    Path(group_id): Path<String>,
    Json(body): Json<Value>,
) -> Result<Response, AppError> {
    let group = crate::capabilities::get_group(&state.inner.pool, &group_id)
        .await
        .map_err(|e| db_error("get group", e))?
        .ok_or_else(|| AppError::not_found("GROUP_NOT_FOUND", "群聊不存在"))?;
    let title = body
        .get("title")
        .and_then(Value::as_str)
        .unwrap_or("协作计划");
    let steps = body
        .get("tasks")
        .and_then(Value::as_array)
        .cloned()
        .ok_or_else(|| AppError::bad_request("INVALID_GROUP_PLAN", "缺少 tasks 数组"))?;
    if steps.is_empty() {
        return Err(AppError::bad_request("INVALID_GROUP_PLAN", "tasks 不能为空"));
    }
    let plan_id = new_id("gplan");
    let now = crate::iso_now();
    let max_concurrent = match body.get("maxConcurrent") {
        None | Some(Value::Null) => 0_i64,
        Some(value) => value
            .as_i64()
            .filter(|value| (1..=50).contains(value))
            .ok_or_else(|| {
                AppError::bad_request(
                    "INVALID_GROUP_PLAN",
                    "maxConcurrent 需为 1–50 的整数（省略或 0 表示不限）",
                )
            })?,
    };
    let timeout_seconds = match body.get("timeoutSeconds") {
        None | Some(Value::Null) => 0_i64,
        Some(value) => value
            .as_i64()
            .filter(|value| (1..=86_400).contains(value))
            .ok_or_else(|| {
                AppError::bad_request(
                    "INVALID_GROUP_PLAN",
                    "timeoutSeconds 需为 1–86400 的整数（省略或 0 表示不限）",
                )
            })?,
    };
    sqlx::query(
        "INSERT INTO group_plans(id, group_id, session_id, title, status, max_concurrent, \
         timeout_seconds, created_at, updated_at) VALUES(?,?,?,?,?,?,?,?,?)",
    )
    .bind(&plan_id)
    .bind(&group.id)
    .bind(body.get("sessionId").and_then(Value::as_str))
    .bind(title)
    .bind("draft")
    .bind(max_concurrent)
    .bind(timeout_seconds)
    .bind(&now)
    .bind(&now)
    .execute(&state.inner.pool)
    .await
    .map_err(|e| db_error("create group plan", e))?;
    let mut created_ids = Vec::new();
    let mut pending_deps: Vec<(String, Vec<Value>)> = Vec::new();
    for (index, step) in steps.iter().enumerate() {
        let task_id = new_id("gtask");
        created_ids.push(task_id.clone());
        let step_title = step
            .get("title")
            .and_then(Value::as_str)
            .filter(|s| !s.trim().is_empty())
            .map(str::to_string)
            .unwrap_or_else(|| format!("任务 {}", index + 1));
        let instruction = step
            .get("instruction")
            .and_then(Value::as_str)
            .filter(|s| !s.trim().is_empty())
            .unwrap_or(title);
        let assignee = step
            .get("assigneeBotId")
            .or_else(|| step.get("botId"))
            .and_then(Value::as_str)
            .map(str::to_string)
            .or_else(|| {
                if index == 0 {
                    group.coordinator_bot_id.clone()
                } else {
                    None
                }
            });
        sqlx::query(
            "INSERT INTO group_tasks(id, plan_id, group_id, title, instruction, assignee_bot_id, \
             status, depends_on, created_at, updated_at) VALUES(?,?,?,?,?,?,'pending','[]',?,?)",
        )
        .bind(&task_id)
        .bind(&plan_id)
        .bind(&group.id)
        .bind(&step_title)
        .bind(instruction)
        .bind(&assignee)
        .bind(&now)
        .bind(&now)
        .execute(&state.inner.pool)
        .await
        .map_err(|e| db_error("create group task", e))?;
        if let Some(deps) = step.get("dependsOn").and_then(Value::as_array) {
            pending_deps.push((task_id.clone(), deps.clone()));
        }
    }
    for (task_id, deps) in pending_deps {
        let mut resolved = Vec::new();
        for dep in deps {
            if let Some(index) = dep.as_u64().and_then(|v| v.checked_sub(1)) {
                if let Some(id) = created_ids.get(index as usize) {
                    resolved.push(id.clone());
                }
            } else if let Some(dep_id) = dep.as_str() {
                resolved.push(dep_id.to_string());
            }
        }
        sqlx::query("UPDATE group_tasks SET depends_on = ? WHERE id = ?")
            .bind(serde_json::to_string(&resolved).unwrap_or_else(|_| "[]".into()))
            .bind(&task_id)
            .execute(&state.inner.pool)
            .await
            .map_err(|e| db_error("set group task deps", e))?;
    }
    let plan = get_group_plan_view(&state.inner.pool, &plan_id)
        .await
        .map_err(|e| db_error("get group plan", e))?
        .ok_or_else(|| AppError::internal())?;
    Ok((StatusCode::CREATED, Json(json!({"plan": plan}))).into_response())
}

pub(crate) async fn get_group_plan_handler(
    State(state): State<AppState>,
    Path(id): Path<String>,
) -> Result<Json<Value>, AppError> {
    let plan = get_group_plan_view(&state.inner.pool, &id)
        .await
        .map_err(|e| db_error("get group plan", e))?
        .ok_or_else(|| AppError::not_found("GROUP_PLAN_NOT_FOUND", "协作计划不存在"))?;
    Ok(Json(json!({"plan": plan})))
}
