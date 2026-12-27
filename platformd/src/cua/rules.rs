use crate::tools::ToolContext;
use crate::cua::common::{requires_rule_target, AppRule};
use serde_json::Value;
use sqlx::sqlite::SqlitePool;
use sqlx::Row;

fn parse_env_list(key: &str) -> Vec<String> {
    std::env::var(key)
        .ok()
        .map(|raw| {
            raw.split(|ch| ch == ',' || ch == ';' || ch == '\n')
                .map(|item| item.trim().to_ascii_lowercase())
                .filter(|item| !item.is_empty())
                .collect()
        })
        .unwrap_or_default()
}

pub fn env_blocked_apps() -> Vec<String> {
    parse_env_list("BOT_LAUNCHER_COMPUTER_BLOCKED_APPS")
}

pub fn env_allowed_apps() -> Vec<String> {
    parse_env_list("BOT_LAUNCHER_COMPUTER_ALLOWED_APPS")
}

pub async fn list_rules(pool: &SqlitePool) -> Result<Vec<AppRule>, sqlx::Error> {
    let rows = sqlx::query("SELECT app_id, mode, updated_at FROM computer_app_rules ORDER BY app_id ASC")
        .fetch_all(pool)
        .await?;
    Ok(rows
        .iter()
        .map(|row| AppRule {
            app_id: row.try_get("app_id").unwrap_or_default(),
            mode: row.try_get("mode").unwrap_or_default(),
            updated_at: row.try_get("updated_at").unwrap_or_default(),
        })
        .collect())
}

pub async fn effective_rules(pool: &SqlitePool) -> Result<(Vec<String>, Vec<String>), sqlx::Error> {
    let mut blocked = env_blocked_apps();
    let mut allowed = env_allowed_apps();
    for rule in list_rules(pool).await? {
        let mode = rule.mode.to_ascii_lowercase();
        let app_id = rule.app_id.to_ascii_lowercase();
        if mode == "blocked" {
            if !blocked.contains(&app_id) {
                blocked.push(app_id);
            }
        } else if mode == "allowed" && !allowed.contains(&app_id) {
            allowed.push(app_id);
        }
    }
    Ok((blocked, allowed))
}

pub async fn set_rule(pool: &SqlitePool, app_id: &str, mode: &str) -> Result<AppRule, sqlx::Error> {
    let app_id = app_id.trim().to_ascii_lowercase();
    let now = crate::iso_now();
    sqlx::query(
        "INSERT INTO computer_app_rules(app_id, mode, updated_at) VALUES(?,?,?) \
         ON CONFLICT(app_id) DO UPDATE SET mode=excluded.mode, updated_at=excluded.updated_at",
    )
    .bind(&app_id)
    .bind(mode)
    .bind(&now)
    .execute(pool)
    .await?;
    Ok(AppRule {
        app_id,
        mode: mode.to_string(),
        updated_at: now,
    })
}

pub async fn delete_rule(pool: &SqlitePool, app_id: &str) -> Result<bool, sqlx::Error> {
    let result = sqlx::query("DELETE FROM computer_app_rules WHERE app_id = ?")
        .bind(app_id.trim().to_ascii_lowercase())
        .execute(pool)
        .await?;
    Ok(result.rows_affected() > 0)
}

fn value_matches_rule(keys: &[String], app_id: &str) -> bool {
    let rule = app_id.trim().to_ascii_lowercase();
    if rule == "*" {
        return true;
    }
    keys.iter().any(|key| key == &rule)
}

/// Returns an error message when the requested target is denied by the app
/// block/allow rules. Resolution is skipped entirely when no rules exist.
pub async fn check_app_rules(
    ctx: &ToolContext,
    tool: &str,
    args: &Value,
) -> Result<Option<String>, sqlx::Error> {
    let (blocked, allowed) = effective_rules(&ctx.pool).await?;
    if blocked.is_empty() && allowed.is_empty() {
        return Ok(None);
    }
    let obj = args.as_object();
    let explicit_app = obj
        .and_then(|map| map.get("app"))
        .and_then(Value::as_str)
        .map(|value| value.trim().to_ascii_lowercase())
        .filter(|value| !value.is_empty());
    let raw_window_id = obj
        .and_then(|map| map.get("window_id"))
        .and_then(|value| {
            value
                .as_str()
                .map(str::to_string)
                .or_else(|| value.as_i64().map(|id| id.to_string()))
        });
    let title = obj
        .and_then(|map| map.get("title"))
        .and_then(Value::as_str)
        .map(str::to_string);
    let mut target_keys: Vec<String> = Vec::new();
    if let Some(app) = &explicit_app {
        target_keys.push(app.clone());
    }
    let mut element_ids: Vec<String> = Vec::new();
    if let Some(element_id) = obj
        .and_then(|map| map.get("element_id"))
        .and_then(Value::as_str)
    {
        element_ids.push(element_id.to_string());
    }
    if let Some(actions) = obj
        .and_then(|map| map.get("actions"))
        .and_then(Value::as_array)
    {
        for item in actions {
            if let Some(element_id) = item
                .get("elementId")
                .or_else(|| item.get("element_id"))
                .and_then(Value::as_str)
            {
                element_ids.push(element_id.to_string());
            }
        }
    }
    for element_id in &element_ids {
        let keys = crate::a11y::element_target_keys(element_id);
        if keys.is_empty() {
            target_keys.push(element_id.to_ascii_lowercase());
        } else {
            target_keys.extend(keys);
        }
    }
    let has_window_target = raw_window_id.is_some() || title.is_some();
    if has_window_target {
        let target = crate::computer::WindowTarget {
            window_id: raw_window_id.as_deref(),
            title: if raw_window_id.is_none() {
                title.as_deref()
            } else {
                None
            },
            app: if raw_window_id.is_none() {
                explicit_app.as_deref()
            } else {
                None
            },
        };
        match crate::computer::resolve_window_target(target).await {
            Ok(Some(info)) => {
                target_keys.extend(info.target_keys());
                if let Some(pid) = info.pid {
                    target_keys.push(pid.to_string());
                }
            }
            _ => {
                if let Some(id) = &raw_window_id {
                    target_keys.push(id.to_ascii_lowercase());
                }
                if let Some(title) = &title {
                    target_keys.push(title.trim().to_ascii_lowercase());
                }
            }
        }
    }
    if tool == "open_app" {
        if let Some(command) = obj.and_then(|map| map.get("command")).and_then(Value::as_str) {
            let normalized = command.trim().to_ascii_lowercase();
            if !normalized.is_empty() {
                target_keys.push(normalized.clone());
                if let Some(base) = std::path::Path::new(&normalized).file_name().and_then(|v| v.to_str()) {
                    target_keys.push(base.to_string());
                }
            }
        }
    }
    let needs_active_window = matches!(tool, "keys" | "pointer")
        && explicit_app.is_none()
        && !has_window_target;
    if needs_active_window && (!allowed.is_empty() || !blocked.is_empty()) {
        if let Some(info) = crate::computer::active_window_identity().await {
            target_keys.extend(info.target_keys());
            if let Some(pid) = info.pid {
                target_keys.push(pid.to_string());
            }
        }
    }
    target_keys.sort();
    target_keys.dedup();
    if blocked
        .iter()
        .any(|rule| value_matches_rule(&target_keys, rule))
    {
        let labels = if target_keys.is_empty() {
            "当前窗口/应用".to_string()
        } else {
            target_keys.join(", ")
        };
        return Ok(Some(format!(
            "COMPUTER_APP_BLOCKED: 目标应用在禁止操作名单中（{labels}），请换用其他方式或请求用户调整电脑操作规则"
        )));
    }
    if requires_rule_target(tool) && !allowed.is_empty() {
        let allowed_hit = target_keys.iter().any(|key| {
            allowed
                .iter()
                .any(|rule| value_matches_rule(std::slice::from_ref(key), rule))
        });
        if !allowed_hit {
            return Ok(Some(if target_keys.is_empty() {
                "COMPUTER_APP_BLOCKED: 已配置电脑操作允许名单，请用 app/window_id 指定允许的应用后再操作".to_string()
            } else {
                format!(
                    "COMPUTER_APP_BLOCKED: 目标不在电脑操作允许名单中（{}）",
                    target_keys.join(", ")
                )
            }));
        }
    }
    Ok(None)
}
