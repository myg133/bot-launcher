//! Additional schema migrations for advanced capabilities.

use super::*;

// ─────────────────────────── Schema ───────────────────────────

pub async fn migrate(pool: &SqlitePool) -> Result<(), sqlx::Error> {
    let statements = [
        "CREATE TABLE IF NOT EXISTS providers(\
            id TEXT PRIMARY KEY, name TEXT NOT NULL, kind TEXT NOT NULL DEFAULT 'openai',\
            base_url TEXT, token_env TEXT, models_json TEXT NOT NULL DEFAULT '[]',\
            default_model TEXT, enabled INTEGER NOT NULL DEFAULT 1,\
            input_price_micros_per_1k INTEGER NOT NULL DEFAULT 0,\
            output_price_micros_per_1k INTEGER NOT NULL DEFAULT 0,\
            created_at TEXT NOT NULL, updated_at TEXT NOT NULL)",
        "CREATE TABLE IF NOT EXISTS usage_records(\
            id TEXT PRIMARY KEY, run_id TEXT NOT NULL UNIQUE, session_id TEXT NOT NULL,\
            bot_id TEXT, engine TEXT, model_id TEXT,\
            input_tokens INTEGER NOT NULL DEFAULT 0, output_tokens INTEGER NOT NULL DEFAULT 0,\
            total_tokens INTEGER NOT NULL DEFAULT 0, cost_micros INTEGER NOT NULL DEFAULT 0,\
            created_at TEXT NOT NULL)",
        "CREATE INDEX IF NOT EXISTS idx_usage_session ON usage_records(session_id, created_at)",
        "CREATE TABLE IF NOT EXISTS attachments(\
            id TEXT PRIMARY KEY, session_id TEXT NOT NULL, name TEXT NOT NULL,\
            mime TEXT NOT NULL DEFAULT 'application/octet-stream', size INTEGER NOT NULL,\
            sha256 TEXT NOT NULL, path TEXT NOT NULL, kind TEXT NOT NULL DEFAULT 'binary',\
            extracted_text TEXT NOT NULL DEFAULT '', metadata_json TEXT NOT NULL DEFAULT '{}',\
            created_at TEXT NOT NULL)",
        "CREATE INDEX IF NOT EXISTS idx_attachments_session ON attachments(session_id, created_at)",
        "CREATE TABLE IF NOT EXISTS memory_relations(\
            id TEXT PRIMARY KEY, from_id TEXT NOT NULL, to_id TEXT NOT NULL,\
            relation TEXT NOT NULL DEFAULT 'related', created_at TEXT NOT NULL,\
            UNIQUE(from_id, to_id, relation))",
        "CREATE TABLE IF NOT EXISTS skill_files(\
            skill_id TEXT NOT NULL, path TEXT NOT NULL, content TEXT NOT NULL DEFAULT '',\
            executable INTEGER NOT NULL DEFAULT 0, PRIMARY KEY(skill_id, path))",
        "CREATE TABLE IF NOT EXISTS bot_contacts(\
            id TEXT PRIMARY KEY, bot_id TEXT NOT NULL, target_bot_id TEXT NOT NULL,\
            status TEXT NOT NULL DEFAULT 'pending', created_at TEXT NOT NULL,\
            updated_at TEXT NOT NULL, UNIQUE(bot_id, target_bot_id))",
        "CREATE TABLE IF NOT EXISTS bot_messages(\
            id TEXT PRIMARY KEY, from_bot TEXT NOT NULL, to_bot TEXT NOT NULL,\
            session_id TEXT, body TEXT NOT NULL, reply_to TEXT,\
            status TEXT NOT NULL DEFAULT 'pending', created_at TEXT NOT NULL)",
        "CREATE TABLE IF NOT EXISTS group_plans(\
            id TEXT PRIMARY KEY, group_id TEXT NOT NULL, session_id TEXT,\
            title TEXT NOT NULL, status TEXT NOT NULL DEFAULT 'draft',\
            created_at TEXT NOT NULL, updated_at TEXT NOT NULL)",
        "CREATE TABLE IF NOT EXISTS group_tasks(\
            id TEXT PRIMARY KEY, plan_id TEXT NOT NULL, group_id TEXT NOT NULL,\
            title TEXT NOT NULL, instruction TEXT NOT NULL, assignee_bot_id TEXT,\
            status TEXT NOT NULL DEFAULT 'pending', depends_on TEXT NOT NULL DEFAULT '[]',\
            session_id TEXT, run_id TEXT, result TEXT, error TEXT,\
            created_at TEXT NOT NULL, updated_at TEXT NOT NULL)",
        "CREATE INDEX IF NOT EXISTS idx_group_tasks_plan ON group_tasks(plan_id, created_at)",
        "CREATE TABLE IF NOT EXISTS tasks(\
            id TEXT PRIMARY KEY, title TEXT NOT NULL, instruction TEXT NOT NULL,\
            parent_session_id TEXT, parent_run_id TEXT, assignee_bot_id TEXT,\
            group_id TEXT, plan_id TEXT, session_id TEXT, run_id TEXT,\
            status TEXT NOT NULL DEFAULT 'pending', result TEXT, error TEXT,\
            created_at TEXT NOT NULL, updated_at TEXT NOT NULL)",
        "CREATE INDEX IF NOT EXISTS idx_tasks_parent ON tasks(parent_session_id, created_at)",
        "CREATE TABLE IF NOT EXISTS work_locations(\
            id TEXT PRIMARY KEY, session_id TEXT NOT NULL, path TEXT NOT NULL,\
            label TEXT NOT NULL DEFAULT '', read_only INTEGER NOT NULL DEFAULT 0,\
            created_at TEXT NOT NULL, UNIQUE(session_id, path))",
        "CREATE TABLE IF NOT EXISTS folder_locks(\
            path TEXT PRIMARY KEY, session_id TEXT NOT NULL,\
            acquired_at TEXT NOT NULL, expires_at TEXT)",
        "CREATE TABLE IF NOT EXISTS auto_checks(\
            id TEXT PRIMARY KEY, bot_id TEXT, group_id TEXT, session_id TEXT,\
            title TEXT NOT NULL, prompt TEXT NOT NULL, schedule TEXT NOT NULL,\
            timezone TEXT NOT NULL DEFAULT 'local', enabled INTEGER NOT NULL DEFAULT 1,\
            last_run_at TEXT, next_run_at TEXT, last_status TEXT, last_error TEXT,\
            created_at TEXT NOT NULL, updated_at TEXT NOT NULL)",
        "CREATE TABLE IF NOT EXISTS media_jobs(\
            id TEXT PRIMARY KEY, session_id TEXT NOT NULL, kind TEXT NOT NULL DEFAULT 'comfyui',\
            endpoint TEXT NOT NULL, prompt_id TEXT, status TEXT NOT NULL DEFAULT 'submitted',\
            result_json TEXT NOT NULL DEFAULT '{}', created_at TEXT NOT NULL,\
            updated_at TEXT NOT NULL)",
        "CREATE TABLE IF NOT EXISTS plugins(\
            id TEXT PRIMARY KEY, name TEXT NOT NULL UNIQUE, version TEXT NOT NULL DEFAULT '0.0.0',\
            description TEXT NOT NULL DEFAULT '', install_dir TEXT NOT NULL DEFAULT '',\
            manifest_json TEXT NOT NULL DEFAULT '{}', mcp_json TEXT NOT NULL DEFAULT '{}',\
            skills_json TEXT NOT NULL DEFAULT '[]', enabled INTEGER NOT NULL DEFAULT 1,\
            created_at TEXT NOT NULL, updated_at TEXT NOT NULL)",
        "CREATE TABLE IF NOT EXISTS connectors(\
            id TEXT PRIMARY KEY, name TEXT NOT NULL UNIQUE, kind TEXT NOT NULL DEFAULT 'http',\
            endpoint TEXT NOT NULL DEFAULT '', token_env TEXT,\
            enabled INTEGER NOT NULL DEFAULT 1, config_json TEXT NOT NULL DEFAULT '{}',\
            created_at TEXT NOT NULL, updated_at TEXT NOT NULL)",
        "CREATE TABLE IF NOT EXISTS calendar_events(\
            id TEXT PRIMARY KEY, title TEXT NOT NULL, start_at TEXT NOT NULL,\
            end_at TEXT, location TEXT NOT NULL DEFAULT '', notes TEXT NOT NULL DEFAULT '',\
            created_at TEXT NOT NULL, updated_at TEXT NOT NULL)",
        "CREATE TABLE IF NOT EXISTS contacts(\
            id TEXT PRIMARY KEY, name TEXT NOT NULL, email TEXT NOT NULL DEFAULT '',\
            phone TEXT NOT NULL DEFAULT '', notes TEXT NOT NULL DEFAULT '',\
            created_at TEXT NOT NULL, updated_at TEXT NOT NULL)",
        "CREATE TABLE IF NOT EXISTS remote_pairs(\
            id TEXT PRIMARY KEY, code_hash TEXT NOT NULL, token_hash TEXT,\
            device_name TEXT NOT NULL DEFAULT 'phone', status TEXT NOT NULL DEFAULT 'pending',\
            created_at TEXT NOT NULL, approved_at TEXT, expires_at TEXT)",
        "CREATE TABLE IF NOT EXISTS remote_commands(\
            id TEXT PRIMARY KEY, pair_id TEXT NOT NULL, kind TEXT NOT NULL,\
            payload_json TEXT NOT NULL DEFAULT '{}', status TEXT NOT NULL DEFAULT 'pending',\
            result_json TEXT NOT NULL DEFAULT '{}', created_at TEXT NOT NULL,\
            updated_at TEXT NOT NULL)",
        "CREATE TABLE IF NOT EXISTS external_agents(\
            id TEXT PRIMARY KEY, name TEXT NOT NULL, command TEXT NOT NULL,\
            args_json TEXT NOT NULL DEFAULT '[]', env_json TEXT NOT NULL DEFAULT '{}',\
            enabled INTEGER NOT NULL DEFAULT 1, created_at TEXT NOT NULL, updated_at TEXT NOT NULL)",
        "CREATE TABLE IF NOT EXISTS acp_sessions(\
            id TEXT PRIMARY KEY, agent_id TEXT, session_id TEXT, status TEXT NOT NULL DEFAULT 'open',\
            created_at TEXT NOT NULL, updated_at TEXT NOT NULL)",
    ];
    for statement in statements {
        sqlx::query(statement).execute(pool).await?;
    }
    crate::database::ensure_column(pool, "routines", "preauth_tools", "TEXT NOT NULL DEFAULT '[]'").await?;
    crate::database::ensure_column(pool, "routines", "notify_url", "TEXT").await?;
    crate::database::ensure_column(pool, "mcp_servers", "transport", "TEXT NOT NULL DEFAULT 'stdio'").await?;
    crate::database::ensure_column(pool, "mcp_servers", "url", "TEXT").await?;
    crate::database::ensure_column(pool, "mcp_servers", "sandbox", "INTEGER NOT NULL DEFAULT 0").await?;
    crate::database::ensure_column(pool, "channels", "config_json", "TEXT NOT NULL DEFAULT '{}'").await?;
    crate::database::ensure_column(pool, "background_tasks", "workdir", "TEXT").await?;
    crate::database::ensure_column(pool, "background_tasks", "pty", "INTEGER NOT NULL DEFAULT 0").await?;
    crate::database::ensure_column(pool, "background_tasks", "recovered_from", "TEXT").await?;
    crate::database::ensure_column(pool, "skills", "files_json", "TEXT NOT NULL DEFAULT '[]'").await?;
    crate::database::ensure_column(pool, "skills", "entrypoint", "TEXT").await?;
    crate::database::ensure_column(pool, "bot_messages", "parent_session_id", "TEXT").await?;
    crate::database::ensure_column(pool, "bot_messages", "parent_run_id", "TEXT").await?;
    crate::database::ensure_column(pool, "group_plans", "max_concurrent", "INTEGER NOT NULL DEFAULT 0").await?;
    crate::database::ensure_column(pool, "group_plans", "timeout_seconds", "INTEGER NOT NULL DEFAULT 0").await?;
    crate::database::ensure_column(pool, "group_plans", "deadline_at", "TEXT").await?;
    crate::database::ensure_column(pool, "group_plans", "error", "TEXT").await?;
    Ok(())
}
