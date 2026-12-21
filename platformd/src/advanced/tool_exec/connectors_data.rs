//! Connector, plugin, channel, calendar, contacts, checks, locations, and locks tools.

use super::*;

pub(super) async fn execute(
    def: &ToolDef,
    args: &Value,
    ctx: &ToolContext,
    obj: &serde_json::Map<String, Value>,
) -> Result<Value, Error> {
    let reject = |allowed: &[&str]| crate::tools::reject_unknown_args(obj, allowed);
    match def.name.as_str() {
        "auto_check_list" => {
            reject(&[])?;
            let rows = sqlx::query("SELECT * FROM auto_checks ORDER BY created_at DESC")
                .fetch_all(&ctx.pool)
                .await
                .map_err(db_err)?;
            Ok(json!({"ok": true, "autoChecks": rows.iter().map(auto_check_from_row).collect::<Vec<_>>()}))
        }
        "work_location_add" => {
            reject(&["path", "label", "readOnly"])?;
            let raw = crate::tools::string_arg(args, "path")
                .filter(|v| !v.trim().is_empty())
                .ok_or_else(|| tool_string_error("INVALID_TOOL_ARGS", "缺少 path"))?;
            let path = if FsPath::new(raw).is_absolute() {
                PathBuf::from(raw)
            } else {
                ctx.workdir.join(raw)
            };
            tokio::fs::create_dir_all(&path)
                .await
                .map_err(|e| tool_string_error("WORK_LOCATION_FAILED", format!("创建工作位置失败: {e}")))?;
            let canonical = std::fs::canonicalize(&path).unwrap_or(path);
            let id = new_id("wloc");
            let now = crate::iso_now();
            let read_only = crate::tools::bool_arg(args, "readOnly").unwrap_or(false);
            sqlx::query(
                "INSERT INTO work_locations(id, session_id, path, label, read_only, created_at) \
                 VALUES(?,?,?,?,?,?) ON CONFLICT(session_id, path) DO UPDATE SET label=excluded.label, read_only=excluded.read_only",
            )
            .bind(&id)
            .bind(&ctx.session_id)
            .bind(canonical.to_string_lossy().to_string())
            .bind(crate::tools::string_arg(args, "label").unwrap_or(""))
            .bind(if read_only { 1_i64 } else { 0 })
            .bind(&now)
            .execute(&ctx.pool)
            .await
            .map_err(db_err)?;
            let locations = session_work_locations(&ctx.pool, &ctx.session_id).await.map_err(app_error_to_tool)?;
            Ok(json!({"ok": true, "locations": locations}))
        }
        "work_location_list" => {
            reject(&[])?;
            let locations = session_work_locations(&ctx.pool, &ctx.session_id).await.map_err(app_error_to_tool)?;
            Ok(json!({"ok": true, "locations": locations}))
        }
        "work_location_remove" => {
            reject(&["id"])?;
            let id = crate::tools::string_arg(args, "id")
                .ok_or_else(|| tool_string_error("INVALID_TOOL_ARGS", "缺少 id"))?;
            let result = sqlx::query("DELETE FROM work_locations WHERE id = ? AND session_id = ?")
                .bind(id)
                .bind(&ctx.session_id)
                .execute(&ctx.pool)
                .await
                .map_err(db_err)?;
            Ok(json!({"ok": true, "removed": result.rows_affected() > 0}))
        }
        "folder_lock_acquire" => {
            reject(&["path", "ttlSeconds"])?;
            let raw = crate::tools::string_arg(args, "path")
                .ok_or_else(|| tool_string_error("INVALID_TOOL_ARGS", "缺少 path"))?;
            let path = canonical_lock_path(raw, &ctx.data_dir);
            let ttl = crate::tools::int_arg(args, "ttlSeconds").unwrap_or(3600).clamp(1, 86400);
            let now = crate::iso_now();
            let expires = crate::iso_seconds(chrono::Utc::now() + chrono::Duration::seconds(ttl));
            if let Some(row) = sqlx::query("SELECT * FROM folder_locks WHERE path = ?")
                .bind(&path)
                .fetch_optional(&ctx.pool)
                .await
                .map_err(db_err)?
            {
                let owner: String = row.try_get("session_id").unwrap_or_default();
                let expiry: Option<String> = row.try_get("expires_at").ok().flatten();
                let expired = expiry.as_deref().map(|e| e <= now.as_str()).unwrap_or(false);
                if owner != ctx.session_id && !expired {
                    return Err(tool_string_error(
                        "FOLDER_LOCKED",
                        format!("目录已被会话 {owner} 锁定: {path}"),
                    ));
                }
                sqlx::query("UPDATE folder_locks SET session_id=?, acquired_at=?, expires_at=? WHERE path=?")
                    .bind(&ctx.session_id)
                    .bind(&now)
                    .bind(&expires)
                    .bind(&path)
                    .execute(&ctx.pool)
                    .await
                    .map_err(db_err)?;
            } else {
                sqlx::query("INSERT INTO folder_locks(path, session_id, acquired_at, expires_at) VALUES(?,?,?,?)")
                    .bind(&path)
                    .bind(&ctx.session_id)
                    .bind(&now)
                    .bind(&expires)
                    .execute(&ctx.pool)
                    .await
                    .map_err(db_err)?;
            }
            Ok(json!({"ok": true, "path": path, "sessionId": ctx.session_id, "expiresAt": expires}))
        }
        "folder_lock_release" => {
            reject(&["path"])?;
            let raw = crate::tools::string_arg(args, "path")
                .ok_or_else(|| tool_string_error("INVALID_TOOL_ARGS", "缺少 path"))?;
            let path = canonical_lock_path(raw, &ctx.data_dir);
            let result = sqlx::query("DELETE FROM folder_locks WHERE path = ? AND session_id = ?")
                .bind(&path)
                .bind(&ctx.session_id)
                .execute(&ctx.pool)
                .await
                .map_err(db_err)?;
            Ok(json!({"ok": true, "released": result.rows_affected() > 0}))
        }
        "folder_lock_status" => {
            reject(&[])?;
            let rows = sqlx::query("SELECT * FROM folder_locks ORDER BY acquired_at DESC")
                .fetch_all(&ctx.pool)
                .await
                .map_err(db_err)?;
            let locks: Vec<Value> = rows
                .iter()
                .map(|row| {
                    json!({
                        "path": row.try_get::<String, _>("path").unwrap_or_default(),
                        "sessionId": row.try_get::<String, _>("session_id").unwrap_or_default(),
                        "expiresAt": row.try_get::<Option<String>, _>("expires_at").ok().flatten(),
                    })
                })
                .collect();
            Ok(json!({"ok": true, "locks": locks}))
        }
        "calendar_list" => {
            reject(&[])?;
            let rows = sqlx::query("SELECT * FROM calendar_events ORDER BY start_at ASC")
                .fetch_all(&ctx.pool)
                .await
                .map_err(db_err)?;
            Ok(json!({"ok": true, "events": rows.iter().map(calendar_from_row).collect::<Vec<_>>()}))
        }
        "calendar_add" => {
            reject(&["title", "startAt", "endAt", "location", "notes"])?;
            let title = crate::tools::string_arg(args, "title")
                .ok_or_else(|| tool_string_error("INVALID_TOOL_ARGS", "缺少 title"))?;
            let start_at = crate::tools::string_arg(args, "startAt")
                .ok_or_else(|| tool_string_error("INVALID_TOOL_ARGS", "缺少 startAt"))?;
            let id = new_id("evt");
            let now = crate::iso_now();
            sqlx::query(
                "INSERT INTO calendar_events(id, title, start_at, end_at, location, notes, created_at, updated_at) \
                 VALUES(?,?,?,?,?,?,?,?)",
            )
            .bind(&id)
            .bind(title)
            .bind(start_at)
            .bind(crate::tools::string_arg(args, "endAt"))
            .bind(crate::tools::string_arg(args, "location").unwrap_or(""))
            .bind(crate::tools::string_arg(args, "notes").unwrap_or(""))
            .bind(&now)
            .bind(&now)
            .execute(&ctx.pool)
            .await
            .map_err(db_err)?;
            let row = sqlx::query("SELECT * FROM calendar_events WHERE id = ?")
                .bind(&id)
                .fetch_one(&ctx.pool)
                .await
                .map_err(db_err)?;
            Ok(json!({"ok": true, "event": calendar_from_row(&row)}))
        }
        "calendar_delete" => {
            reject(&["id"])?;
            let id = crate::tools::string_arg(args, "id")
                .ok_or_else(|| tool_string_error("INVALID_TOOL_ARGS", "缺少 id"))?;
            let result = sqlx::query("DELETE FROM calendar_events WHERE id = ?")
                .bind(id)
                .execute(&ctx.pool)
                .await
                .map_err(db_err)?;
            Ok(json!({"ok": true, "removed": result.rows_affected() > 0}))
        }
        "contacts_list" | "contacts_search" => {
            reject(&["q"])?;
            let q = crate::tools::string_arg(args, "q").unwrap_or("");
            let pattern = format!("%{q}%");
            let rows = sqlx::query(
                "SELECT * FROM contacts WHERE (? = '' OR name LIKE ? OR email LIKE ? OR phone LIKE ? OR notes LIKE ?) ORDER BY name ASC",
            )
            .bind(q)
            .bind(&pattern)
            .bind(&pattern)
            .bind(&pattern)
            .bind(&pattern)
            .fetch_all(&ctx.pool)
            .await
            .map_err(db_err)?;
            Ok(json!({"ok": true, "contacts": rows.iter().map(contact_entry_from_row).collect::<Vec<_>>()}))
        }
        "contacts_add" => {
            reject(&["name", "email", "phone", "notes"])?;
            let name = crate::tools::string_arg(args, "name")
                .ok_or_else(|| tool_string_error("INVALID_TOOL_ARGS", "缺少 name"))?;
            let id = new_id("ctc");
            let now = crate::iso_now();
            sqlx::query(
                "INSERT INTO contacts(id, name, email, phone, notes, created_at, updated_at) VALUES(?,?,?,?,?,?,?)",
            )
            .bind(&id)
            .bind(name)
            .bind(crate::tools::string_arg(args, "email").unwrap_or(""))
            .bind(crate::tools::string_arg(args, "phone").unwrap_or(""))
            .bind(crate::tools::string_arg(args, "notes").unwrap_or(""))
            .bind(&now)
            .bind(&now)
            .execute(&ctx.pool)
            .await
            .map_err(db_err)?;
            let row = sqlx::query("SELECT * FROM contacts WHERE id = ?")
                .bind(&id)
                .fetch_one(&ctx.pool)
                .await
                .map_err(db_err)?;
            Ok(json!({"ok": true, "contact": contact_entry_from_row(&row)}))
        }
        "contacts_delete" => {
            reject(&["id"])?;
            let id = crate::tools::string_arg(args, "id")
                .ok_or_else(|| tool_string_error("INVALID_TOOL_ARGS", "缺少 id"))?;
            let result = sqlx::query("DELETE FROM contacts WHERE id = ?")
                .bind(id)
                .execute(&ctx.pool)
                .await
                .map_err(db_err)?;
            Ok(json!({"ok": true, "removed": result.rows_affected() > 0}))
        }
        "connector_call" => {
            reject(&["connectorId", "path", "method", "body"])?;
            let state = require_state(ctx)?;
            let connector_id = crate::tools::string_arg(args, "connectorId")
                .ok_or_else(|| tool_string_error("INVALID_TOOL_ARGS", "缺少 connectorId"))?;
            call_connector(
                &state,
                connector_id,
                crate::tools::string_arg(args, "path"),
                crate::tools::string_arg(args, "method"),
                args.get("body"),
            )
            .await
            .map_err(app_error_to_tool)
        }
        "plugin_list" => {
            reject(&[])?;
            let rows = sqlx::query("SELECT * FROM plugins ORDER BY name ASC")
                .fetch_all(&ctx.pool)
                .await
                .map_err(db_err)?;
            Ok(json!({"ok": true, "plugins": rows.iter().map(plugin_from_row).collect::<Vec<_>>()}))
        }
        "channel_send" => {
            reject(&["channelId", "text"])?;
            let state = require_state(ctx)?;
            let channel_id = crate::tools::string_arg(args, "channelId")
                .ok_or_else(|| tool_string_error("INVALID_TOOL_ARGS", "缺少 channelId"))?;
            let text = crate::tools::string_arg(args, "text")
                .ok_or_else(|| tool_string_error("INVALID_TOOL_ARGS", "缺少 text"))?;
            let row = sqlx::query("SELECT kind, reply_url FROM channels WHERE id = ?")
                .bind(channel_id)
                .fetch_optional(&state.inner.pool)
                .await
                .map_err(db_err)?
                .ok_or_else(|| tool_string_error("CHANNEL_NOT_FOUND", "渠道不存在"))?;
            let kind = channel_kind_from_row(&row);
            let payload = channel_reply_payload(&kind, text, &json!({}));
            let mut delivered = false;
            if let Some(url) = row.try_get::<Option<String>, _>("reply_url").ok().flatten() {
                delivered = state
                    .inner
                    .http
                    .post(&url)
                    .timeout(Duration::from_secs(10))
                    .json(&payload)
                    .send()
                    .await
                    .map(|r| r.status().is_success())
                    .unwrap_or(false);
            }
            Ok(json!({"ok": true, "delivered": delivered, "payload": payload}))
        }
        other => Err(crate::tools::tool_error(
            "TOOL_NOT_REGISTERED",
            format!("平台未注册工具 {other}"),
            false,
        )),
    }
}
