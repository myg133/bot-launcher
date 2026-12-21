//! Remote, ACP, and chat history tools.

use super::*;

pub(super) async fn execute(
    def: &ToolDef,
    args: &Value,
    ctx: &ToolContext,
    obj: &serde_json::Map<String, Value>,
) -> Result<Value, Error> {
    let reject = |allowed: &[&str]| crate::tools::reject_unknown_args(obj, allowed);
    match def.name.as_str() {
        "remote_status" => {
            reject(&[])?;
            let rows = sqlx::query("SELECT id, device_name, status, created_at, approved_at FROM remote_pairs ORDER BY created_at DESC LIMIT 100")
                .fetch_all(&ctx.pool)
                .await
                .map_err(db_err)?;
            let pairs: Vec<Value> = rows
                .iter()
                .map(|row| json!({
                    "id": row.try_get::<String, _>("id").unwrap_or_default(),
                    "deviceName": row.try_get::<String, _>("device_name").unwrap_or_default(),
                    "status": row.try_get::<String, _>("status").unwrap_or_default(),
                    "createdAt": row.try_get::<String, _>("created_at").unwrap_or_default(),
                    "approvedAt": row.try_get::<Option<String>, _>("approved_at").ok().flatten(),
                }))
                .collect();
            Ok(json!({"ok": true, "pairs": pairs, "transport": "loopback-stub"}))
        }
        "acp_status" => {
            reject(&[])?;
            let agents = sqlx::query("SELECT * FROM external_agents ORDER BY name ASC")
                .fetch_all(&ctx.pool)
                .await
                .map_err(db_err)?;
            let sessions = sqlx::query("SELECT * FROM acp_sessions ORDER BY created_at DESC LIMIT 50")
                .fetch_all(&ctx.pool)
                .await
                .map_err(db_err)?;
            Ok(json!({
                "ok": true,
                "agents": agents.iter().map(agent_from_row).collect::<Vec<_>>(),
                "sessions": sessions.iter().map(|row| json!({
                    "id": row.try_get::<String, _>("id").unwrap_or_default(),
                    "agentId": row.try_get::<Option<String>, _>("agent_id").ok().flatten(),
                    "sessionId": row.try_get::<Option<String>, _>("session_id").ok().flatten(),
                    "status": row.try_get::<String, _>("status").unwrap_or_default(),
                })).collect::<Vec<_>>()
            }))
        }
        "chat_search" => {
            reject(&["q", "sessionId", "limit"])?;
            let q = crate::tools::string_arg(args, "q").unwrap_or("");
            let session_id = crate::tools::string_arg(args, "sessionId").unwrap_or("");
            let limit = crate::tools::int_arg(args, "limit").unwrap_or(20).clamp(1, 100);
            let pattern = format!("%{q}%");
            let rows = sqlx::query(
                "SELECT m.id, m.session_id, m.role, m.text, m.created_at, s.title FROM messages m \
                 LEFT JOIN sessions s ON s.id = m.session_id \
                 WHERE (? = '' OR m.text LIKE ?) AND (? = '' OR m.session_id = ?) \
                 ORDER BY m.created_at DESC, m.rowid DESC LIMIT ?",
            )
            .bind(q)
            .bind(&pattern)
            .bind(session_id)
            .bind(session_id)
            .bind(limit)
            .fetch_all(&ctx.pool)
            .await
            .map_err(db_err)?;
            let matches: Vec<Value> = rows
                .iter()
                .map(|row| json!({
                    "messageId": row.try_get::<String, _>("id").unwrap_or_default(),
                    "sessionId": row.try_get::<String, _>("session_id").unwrap_or_default(),
                    "sessionTitle": row.try_get::<Option<String>, _>("title").ok().flatten(),
                    "role": row.try_get::<String, _>("role").unwrap_or_default(),
                    "text": row.try_get::<String, _>("text").unwrap_or_default(),
                    "createdAt": row.try_get::<String, _>("created_at").unwrap_or_default(),
                }))
                .collect();
            Ok(json!({"ok": true, "matches": matches}))
        }
        other => Err(crate::tools::tool_error(
            "TOOL_NOT_REGISTERED",
            format!("平台未注册工具 {other}"),
            false,
        )),
    }
}
