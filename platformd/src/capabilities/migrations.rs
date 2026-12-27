use crate::database::ensure_column;
use crate::helpers::iso_now;
use sqlx::sqlite::SqlitePool;

pub async fn migrate(pool: &SqlitePool) -> Result<(), sqlx::Error> {
    let statements = [
        "CREATE TABLE IF NOT EXISTS bots(\
            id TEXT PRIMARY KEY, name TEXT NOT NULL, description TEXT NOT NULL DEFAULT '',\
            category TEXT NOT NULL DEFAULT 'chat', system_prompt TEXT NOT NULL DEFAULT '',\
            model_id TEXT, engine TEXT, thinking_level TEXT NOT NULL DEFAULT 'medium',\
            avatar_color TEXT NOT NULL DEFAULT 'blue', permission_overrides TEXT NOT NULL DEFAULT '{}',\
            skills TEXT NOT NULL DEFAULT '[]', quick_prompts TEXT NOT NULL DEFAULT '[]',\
            builtin INTEGER NOT NULL DEFAULT 0, archived INTEGER NOT NULL DEFAULT 0,\
            created_at TEXT NOT NULL, updated_at TEXT NOT NULL)",
        "CREATE TABLE IF NOT EXISTS groups(\
            id TEXT PRIMARY KEY, name TEXT NOT NULL, coordinator_bot_id TEXT,\
            member_ids TEXT NOT NULL DEFAULT '[]', announcement TEXT NOT NULL DEFAULT '',\
            permission_overrides TEXT NOT NULL DEFAULT '{}', skills TEXT NOT NULL DEFAULT '[]',\
            created_at TEXT NOT NULL, updated_at TEXT NOT NULL)",
        "CREATE TABLE IF NOT EXISTS skills(\
            id TEXT PRIMARY KEY, name TEXT NOT NULL UNIQUE, description TEXT NOT NULL DEFAULT '',\
            content TEXT NOT NULL DEFAULT '', source TEXT, enabled INTEGER NOT NULL DEFAULT 1,\
            builtin INTEGER NOT NULL DEFAULT 0, created_at TEXT NOT NULL, updated_at TEXT NOT NULL)",
        "CREATE TABLE IF NOT EXISTS skill_proposals(\
            id TEXT PRIMARY KEY, bot_id TEXT, name TEXT NOT NULL, description TEXT NOT NULL DEFAULT '',\
            content TEXT NOT NULL DEFAULT '', status TEXT NOT NULL DEFAULT 'pending',\
            created_at TEXT NOT NULL, updated_at TEXT NOT NULL)",
        "CREATE TABLE IF NOT EXISTS memories(\
            id TEXT PRIMARY KEY, scope TEXT NOT NULL DEFAULT 'bot', owner_id TEXT,\
            category TEXT NOT NULL DEFAULT 'work', text TEXT NOT NULL, why TEXT NOT NULL DEFAULT '',\
            how TEXT NOT NULL DEFAULT '', source TEXT, archived INTEGER NOT NULL DEFAULT 0,\
            created_at TEXT NOT NULL, updated_at TEXT NOT NULL)",
        "CREATE INDEX IF NOT EXISTS idx_memories_scope ON memories(scope, owner_id, archived)",
        "CREATE TABLE IF NOT EXISTS knowledge(\
            id TEXT PRIMARY KEY, scope TEXT NOT NULL DEFAULT 'bot', owner_id TEXT,\
            title TEXT NOT NULL, content TEXT NOT NULL, tags TEXT NOT NULL DEFAULT '',\
            created_at TEXT NOT NULL, updated_at TEXT NOT NULL)",
        "CREATE INDEX IF NOT EXISTS idx_knowledge_scope ON knowledge(scope, owner_id)",
        "CREATE TABLE IF NOT EXISTS routines(\
            id TEXT PRIMARY KEY, bot_id TEXT, group_id TEXT, session_id TEXT,\
            title TEXT NOT NULL, prompt TEXT NOT NULL, schedule TEXT NOT NULL,\
            timezone TEXT NOT NULL DEFAULT 'local', enabled INTEGER NOT NULL DEFAULT 1,\
            next_run_at TEXT, last_run_at TEXT, last_status TEXT, last_error TEXT,\
            created_at TEXT NOT NULL, updated_at TEXT NOT NULL)",
        "CREATE TABLE IF NOT EXISTS routine_runs(\
            id TEXT PRIMARY KEY, routine_id TEXT NOT NULL, session_id TEXT, run_id TEXT,\
            status TEXT NOT NULL, started_at TEXT NOT NULL, finished_at TEXT, error TEXT)",
        "CREATE INDEX IF NOT EXISTS idx_routine_runs ON routine_runs(routine_id, started_at)",
        "CREATE TABLE IF NOT EXISTS todos(\
            id TEXT PRIMARY KEY, session_id TEXT, bot_id TEXT, title TEXT NOT NULL,\
            status TEXT NOT NULL DEFAULT 'open', due TEXT, notes TEXT NOT NULL DEFAULT '',\
            created_at TEXT NOT NULL, updated_at TEXT NOT NULL)",
        "CREATE TABLE IF NOT EXISTS mcp_servers(\
            id TEXT PRIMARY KEY, name TEXT NOT NULL, command TEXT NOT NULL,\
            args TEXT NOT NULL DEFAULT '[]', env TEXT NOT NULL DEFAULT '{}',\
            auto_approve INTEGER NOT NULL DEFAULT 0, enabled INTEGER NOT NULL DEFAULT 1,\
            created_at TEXT NOT NULL, updated_at TEXT NOT NULL)",
        "CREATE TABLE IF NOT EXISTS channels(\
            id TEXT PRIMARY KEY, name TEXT NOT NULL, kind TEXT NOT NULL DEFAULT 'webhook',\
            session_id TEXT, reply_url TEXT, secret_hash TEXT NOT NULL,\
            enabled INTEGER NOT NULL DEFAULT 1, created_at TEXT NOT NULL, updated_at TEXT NOT NULL)",
        "CREATE INDEX IF NOT EXISTS idx_channels_session ON channels(session_id)",
    ];
    for statement in statements {
        sqlx::query(statement).execute(pool).await?;
    }
    ensure_column(pool, "sessions", "bot_id", "TEXT").await?;
    ensure_column(pool, "sessions", "group_id", "TEXT").await?;
    ensure_column(pool, "sessions", "kind", "TEXT NOT NULL DEFAULT 'chat'").await?;
    ensure_column(pool, "sessions", "workdir", "TEXT").await?;
    let now = iso_now();
    sqlx::query(
        "INSERT OR IGNORE INTO bots(id, name, description, category, system_prompt, \
         thinking_level, avatar_color, permission_overrides, skills, quick_prompts, \
         builtin, archived, created_at, updated_at) \
         VALUES('pi', 'Bot', '你的主 Bot，通用本地助手', 'chat', \
         '你是一个严谨、务实的本地 AI 助手，帮助用户在自己的电脑上完成任务。先理解目标，再使用可用工具执行；涉及对外发送、删除、付款或无法撤销的操作时必须先确认。', \
         'medium', 'blue', '{}', '[]', '[]', 1, 0, ?, ?)",
    )
    .bind(&now)
    .bind(&now)
    .execute(pool)
    .await?;
    sqlx::query(
         "UPDATE sessions SET bot_id = 'pi' WHERE bot_id IS NULL AND group_id IS NULL",
     )
     .execute(pool)
     .await?;
    sqlx::query(
        "UPDATE bots SET name = 'Bot' WHERE id = 'pi' AND builtin = 1 AND name = 'Pi'",
    )
    .execute(pool)
    .await?;
     Ok(())
 }
