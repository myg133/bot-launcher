//! Daemon persistence bootstrap and run recovery: DB schema/columns, initial
//! settings, sidecar spawning/supervision, interruption/workflow recovery,
//! lease expiry handling, startup reconciliation, and shutdown signals.

use super::*;
use crate::database::ensure_column;

pub(super) async fn init_db(pool: &SqlitePool) -> Result<(), sqlx::Error> {
    let statements = [
        "CREATE TABLE IF NOT EXISTS settings(key TEXT PRIMARY KEY, value TEXT NOT NULL, updated_at TEXT NOT NULL)",
        "CREATE TABLE IF NOT EXISTS sessions(id TEXT PRIMARY KEY, title TEXT NOT NULL, created_at TEXT NOT NULL, updated_at TEXT NOT NULL)",
        "CREATE TABLE IF NOT EXISTS runs(run_id TEXT PRIMARY KEY, attempt_id TEXT NOT NULL, session_id TEXT NOT NULL, trace_id TEXT, status TEXT NOT NULL, instruction TEXT NOT NULL, step_json TEXT NOT NULL, provisional_text TEXT NOT NULL DEFAULT '', thinking_text TEXT NOT NULL DEFAULT '', output_json TEXT, error_json TEXT, usage_json TEXT, agent_session_id TEXT, lease_until TEXT, cancel_requested INTEGER NOT NULL DEFAULT 0, created_at TEXT NOT NULL, updated_at TEXT NOT NULL)",
        "CREATE INDEX IF NOT EXISTS idx_runs_session ON runs(session_id, created_at)",
        "CREATE INDEX IF NOT EXISTS idx_runs_status ON runs(status)",
        "CREATE UNIQUE INDEX IF NOT EXISTS idx_runs_active_session ON runs(session_id) WHERE status IN ('dispatching','running')",
        "CREATE TABLE IF NOT EXISTS messages(id TEXT PRIMARY KEY, session_id TEXT NOT NULL, run_id TEXT, role TEXT NOT NULL, text TEXT NOT NULL, created_at TEXT NOT NULL, UNIQUE(run_id, role))",
        "CREATE INDEX IF NOT EXISTS idx_messages_session ON messages(session_id, created_at)",
        "CREATE TABLE IF NOT EXISTS callbacks(callback_id TEXT PRIMARY KEY, kind TEXT NOT NULL, body TEXT NOT NULL, response TEXT NOT NULL, created_at TEXT NOT NULL)",
        "CREATE TABLE IF NOT EXISTS run_events(id INTEGER PRIMARY KEY AUTOINCREMENT, session_id TEXT NOT NULL, run_id TEXT NOT NULL, dedupe_key TEXT UNIQUE, kind TEXT NOT NULL, status TEXT NOT NULL, tool_name TEXT, text TEXT, args_json TEXT, result_json TEXT, error_json TEXT, created_at TEXT NOT NULL)",
        "CREATE INDEX IF NOT EXISTS idx_run_events_run ON run_events(run_id, id)",
        "CREATE INDEX IF NOT EXISTS idx_run_events_session ON run_events(session_id, id)",
        "CREATE TRIGGER IF NOT EXISTS trg_runs_terminal_events AFTER UPDATE OF status ON runs \
         WHEN NEW.status IN ('completed','failed','cancelled') BEGIN \
         UPDATE run_events SET status = NEW.status WHERE run_id = NEW.run_id \
         AND kind IN ('status','thinking') AND status IN ('queued','running','suspended'); END",
        "UPDATE run_events SET status = (SELECT runs.status FROM runs WHERE runs.run_id = run_events.run_id) \
         WHERE kind IN ('status','thinking') AND status IN ('queued','running','suspended') \
         AND EXISTS(SELECT 1 FROM runs WHERE runs.run_id = run_events.run_id \
         AND runs.status IN ('completed','failed','cancelled'))",
    ];
    for statement in statements {
        sqlx::query(statement).execute(pool).await?;
    }
    ensure_column(pool, "sessions", "workflow_json", "TEXT").await?;
    ensure_column(pool, "sessions", "task_policy_json", "TEXT").await?;
    ensure_column(pool, "runs", "workflow_json", "TEXT").await?;
    ensure_column(pool, "runs", "step_index", "INTEGER NOT NULL DEFAULT 0").await?;
    ensure_column(pool, "runs", "step_attempt", "INTEGER NOT NULL DEFAULT 0").await?;
    ensure_column(pool, "runs", "step_outputs_json", "TEXT NOT NULL DEFAULT '[]'").await?;
    ensure_column(pool, "runs", "resume_count", "INTEGER NOT NULL DEFAULT 0").await?;
    ensure_column(pool, "runs", "task_deadline_at", "TEXT").await?;
    ensure_column(pool, "runs", "step_executions", "INTEGER NOT NULL DEFAULT 0").await?;
    ensure_column(pool, "runs", "pending_step_json", "TEXT").await?;
    ensure_column(pool, "runs", "provisional_text", "TEXT NOT NULL DEFAULT ''").await?;
    ensure_column(pool, "runs", "thinking_text", "TEXT NOT NULL DEFAULT ''").await?;
    ensure_column(pool, "runs", "routine_id", "TEXT").await?;
    ensure_column(pool, "runs", "budget_seconds", "INTEGER NOT NULL DEFAULT 0").await?;
    ensure_column(pool, "runs", "budget_active_ms", "INTEGER NOT NULL DEFAULT 0").await?;
    ensure_column(pool, "runs", "budget_started_at", "TEXT").await?;
    ensure_column(pool, "runs", "idle_timeout_seconds", "INTEGER NOT NULL DEFAULT 0").await?;
    ensure_column(pool, "runs", "phase", "TEXT NOT NULL DEFAULT ''").await?;
    ensure_column(pool, "runs", "last_activity_at", "TEXT").await?;
    ensure_column(pool, "runs", "last_activity_kind", "TEXT").await?;
    ensure_column(pool, "runs", "active_tool_count", "INTEGER NOT NULL DEFAULT 0").await?;
    ensure_column(pool, "runs", "active_model_count", "INTEGER NOT NULL DEFAULT 0").await?;
    ensure_column(pool, "runs", "budget_warned", "INTEGER NOT NULL DEFAULT 0").await?;
    ensure_column(pool, "runs", "cancel_reason", "TEXT").await?;
    Ok(())
}

pub(super) async fn load_initial_settings(
    pool: &SqlitePool,
    defaults: &MutableSettings,
) -> Result<MutableSettings, String> {
    let defs = tools::build_tools();
    let known: Vec<&str> = defs.iter().map(|d| d.name.as_str()).collect();
    let stored: Option<String> =
        sqlx::query_scalar("SELECT value FROM settings WHERE key = 'settings'")
            .fetch_optional(pool)
            .await
            .map_err(|e| format!("读取本地设置失败: {e}"))?;
    if let Some(text) = stored {
        match serde_json::from_str::<serde_json::Value>(&text) {
            Ok(raw) => {
                let has_vision = raw.get("vision").is_some();
                match serde_json::from_value::<MutableSettings>(raw) {
                    Ok(mut settings) => {
                        if !has_vision {
                            settings.vision = defaults.vision.clone();
                        }
                        let level = permissions::normalize_level(&settings.policy.security_preset);
                        match permissions::apply_preset(&mut settings.policy, &level, &defs) {
                            Ok(()) => match settings
                                .validate(&known)
                                .and_then(|()| vision_models::validate_models(&settings.vision.models))
                            {
                                Ok(()) => return Ok(settings),
                                Err(reason) => {
                                    eprintln!("已保存的设置无效（{reason}），回退到配置默认值")
                                }
                            },
                            Err(reason) => eprintln!("已保存的设置无效（{reason}），回退到配置默认值"),
                        }
                    }
                    Err(error) => eprintln!("已保存的设置无法解析（{error}），回退到配置默认值"),
                }
            }
            Err(error) => eprintln!("已保存的设置无法解析（{error}），回退到配置默认值"),
        }
    }
    let mut fallback = defaults.clone();
    let level = permissions::normalize_level(&fallback.policy.security_preset);
    permissions::apply_preset(&mut fallback.policy, &level, &defs)?;
    fallback
        .validate(&known)
        .and_then(|()| vision_models::validate_models(&fallback.vision.models))?;
    Ok(fallback)
}

pub(super) async fn start_sidecar_if_configured(
    cfg: &ConfigFile,
    http: &reqwest::Client,
) -> Result<Option<tokio::process::Child>, String> {
    if !cfg.sidecar.spawn {
        return Ok(None);
    }
    let configured_binary = cfg
        .sidecar
        .binary
        .as_ref()
        .ok_or_else(|| "sidecar.spawn=true 但未配置 sidecar.binary".to_string())?;
    let binary = if configured_binary.exists() {
        configured_binary.clone()
    } else {
        platform::find_executable(&configured_binary.to_string_lossy())
            .unwrap_or_else(|| configured_binary.clone())
    };
    let sidecar_config = cfg
        .sidecar
        .config_path
        .as_ref()
        .ok_or_else(|| "sidecar.spawn=true 但未配置 sidecar.configPath".to_string())?;
    let log_path = cfg.data_dir.join("sidecar.log");
    if let Some(parent) = log_path.parent() {
        tokio::fs::create_dir_all(parent)
            .await
            .map_err(|e| format!("无法创建 sidecar 日志目录: {e}"))?;
    }
    let log = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(&log_path)
        .map_err(|e| format!("无法打开 sidecar 日志 {}: {e}", log_path.display()))?;
    let log_err = log
        .try_clone()
        .map_err(|e| format!("无法复制 sidecar 日志句柄: {e}"))?;
    let mut cmd = tokio::process::Command::new(&binary);
    cmd.arg("--config").arg(sidecar_config);
    if let Some(host_port) = cfg
        .sidecar
        .url
        .strip_prefix("http://")
        .and_then(|rest| rest.split('/').next())
    {
        if let Some((host, port)) = host_port.rsplit_once(':') {
            if !host.is_empty() && port.parse::<u16>().is_ok() {
                cmd.arg("--host").arg(host).arg("--port").arg(port);
            }
        }
    }
    if let Some(work_root) = &cfg.sidecar.work_root {
        cmd.arg("--work-root").arg(work_root);
    }
    cmd.stdin(Stdio::null())
        .stdout(Stdio::from(log))
        .stderr(Stdio::from(log_err))
        .kill_on_drop(true);
    #[cfg(windows)]
    {
        cmd.creation_flags(0x0800_0000);
    }
    let child = cmd
        .spawn()
        .map_err(|e| format!("启动 sidecar {} 失败: {e}", binary.display()))?;
    let health_url = format!("{}/healthz", cfg.sidecar.url.trim_end_matches('/'));
    for _ in 0..50 {
        if let Ok(resp) = http.get(&health_url).timeout(Duration::from_millis(500)).send().await {
            if resp.status().is_success() {
                return Ok(Some(child));
            }
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    Err(format!(
        "sidecar 未在 5 秒内就绪（{health_url}），请查看 {}",
        log_path.display()
    ))
}

pub(super) async fn build_recovery_run_request(
    state: &AppState,
    run_id: &str,
    session_id: &str,
    trace_id: Option<String>,
    attempt_id: String,
    step: StepSpec,
) -> Result<RunRequest, String> {
    let session = fetch_session(&state.inner.pool, session_id)
        .await
        .map_err(|e| format!("读取会话失败: {}", e.message))?
        .ok_or_else(|| "会话不存在".to_string())?;
    let prompt_session = capabilities::PromptSession {
        id: session.id.clone(),
        title: session.title.clone(),
        bot_id: session.bot_id.clone(),
        group_id: session.group_id.clone(),
        kind: session.kind.clone(),
        workdir: session.workdir.clone(),
    };
    let prompt = capabilities::build_prompt(
        &state.inner.pool,
        &prompt_session,
        "",
        &state.inner.cfg.data_dir,
    )
    .await
    .map_err(|e| format!("组装恢复运行提示失败: {e}"))?;
    let settings = state.inner.settings.read().await.clone();
    let task_policy = fetch_task_policy(&state.inner.pool, session_id)
        .await
        .map_err(|error| error.message)?;
    let task_cost_limit = task_policy
        .as_ref()
        .and_then(|policy| policy.max_cost_micros);
    let task_deadline_row = sqlx::query(
        "SELECT task_deadline_at FROM runs WHERE run_id = ?",
    )
    .bind(run_id)
    .fetch_optional(&state.inner.pool)
    .await
    .map_err(|e| format!("读取任务截止时间失败: {e}"))?;
    let task_deadline_at: Option<String> = task_deadline_row
        .as_ref()
        .and_then(|row| row.try_get("task_deadline_at").ok().flatten());
    let resolved = advanced::resolve_runtime(
        &state.inner.pool,
        &settings,
        prompt.engine.clone(),
        prompt.model_id.clone(),
    )
    .await;
    let previous_agent_session: Option<String> = sqlx::query_scalar(
        "SELECT agent_session_id FROM runs WHERE session_id = ? \
         AND agent_session_id IS NOT NULL ORDER BY created_at DESC, rowid DESC LIMIT 1",
    )
    .bind(session_id)
    .fetch_optional(&state.inner.pool)
    .await
    .map_err(|e| format!("读取 agent 会话失败: {e}"))?;
    let now = Utc::now();
    if let Some(deadline) = task_deadline_at.as_deref().and_then(parse_iso_time) {
        if now >= deadline {
            return Err("任务预算已耗尽".to_string());
        }
    }
    let hard_deadline = now + ChronoDuration::seconds(HARD_SIDE_CAP_SECONDS as i64);
    let model_access = crate::model_proxy::issue_model_access(
        state,
        run_id,
        &attempt_id,
        session_id,
        hard_deadline,
        resolved.base_url.as_deref(),
        resolved.model_token_env.as_deref(),
        resolved.model_id.as_deref(),
    )
    .map_err(|error| format!("签发模型访问令牌失败: {error}"))?;
    let runtime_max_cost_micros = match (
        settings.runtime.max_cost_micros.map(|value| value as i64),
        task_cost_limit,
    ) {
        (Some(settings_limit), Some(task_limit)) => Some(settings_limit.min(task_limit)),
        (Some(settings_limit), None) => Some(settings_limit),
        (None, Some(task_limit)) => Some(task_limit),
        (None, None) => None,
    };
    let runtime = Runtime {
        engine: resolved.engine,
        engine_version: None,
        model_id: model_access.model_id.or(resolved.model_id),
        base_url: model_access.base_url,
        model_token: model_access.token,
        budget_seconds: Some(HARD_SIDE_CAP_SECONDS),
        deadline_at: Some(iso_seconds(hard_deadline)),
        heartbeat_interval_seconds: Some(settings.runtime.heartbeat_interval_seconds),
        max_tokens: None,
        max_cost: runtime_max_cost_micros.map(|v| v as f64 / 1_000_000.0),
        agent_session_id: previous_agent_session,
    };
    Ok(RunRequest {
        protocol_version: PROTOCOL_VERSION,
        run_id: run_id.to_string(),
        attempt_id,
        session_id: session_id.to_string(),
        trace_id,
        runtime,
        agent: None,
        step,
    })
}

async fn resume_interrupted_workflow_run(
    state: &AppState,
    row: &sqlx::sqlite::SqliteRow,
) -> Result<bool, String> {
    let run_id: String = row.try_get("run_id").map_err(|e| e.to_string())?;
    let session_id: String = row.try_get("session_id").map_err(|e| e.to_string())?;
    let trace_id: Option<String> = row.try_get("trace_id").ok().flatten();
    let step_json_raw: String = row.try_get("step_json").map_err(|e| e.to_string())?;
    let workflow_json: Option<String> = row.try_get("workflow_json").ok().flatten();
    let step_index: i64 = row.try_get("step_index").unwrap_or(0);
    let resume_count: i64 = row.try_get("resume_count").unwrap_or(0);
    let cancel_requested: i64 = row.try_get("cancel_requested").unwrap_or(0);
    let output_json: Option<String> = row.try_get("output_json").ok().flatten();
    let effective_budget_seconds: u32 = row.try_get("budget_seconds").unwrap_or(0);
    let idle_timeout_seconds: u32 = row.try_get("idle_timeout_seconds").unwrap_or(0);
    let workflow = parse_workflow_json(workflow_json.as_deref());
    if workflow.is_empty()
        || cancel_requested != 0
        || resume_count >= MAX_AUTO_RECOVERIES
        || output_json.is_some()
    {
        return Ok(false);
    }
    let mut step: StepSpec = serde_json::from_str(&step_json_raw)
        .map_err(|e| format!("解析中断步骤失败: {e}"))?;
    let attempt_id = new_id("att");
    step.step_run_id = new_id("step");
    let step_json = serde_json::to_string(&step).map_err(|e| e.to_string())?;
    let request = build_recovery_run_request(
        state,
        &run_id,
        &session_id,
        trace_id,
        attempt_id.clone(),
        step.clone(),
    )
    .await?;
    let now = iso_now();
    let updated = sqlx::query(
        "UPDATE runs SET attempt_id = ?, step_json = ?, status = 'dispatching', \
         provisional_text = '', error_json = NULL, lease_until = NULL, cancel_requested = 0, \
         phase = 'dispatching', last_activity_at = ?, last_activity_kind = 'recovered', \
         budget_started_at = ?, active_tool_count = 0, active_model_count = 0, \
         budget_seconds = ?, idle_timeout_seconds = ?, resume_count = resume_count + 1, \
         updated_at = ? WHERE run_id = ? AND status IN ('dispatching','running')",
    )
    .bind(&attempt_id)
    .bind(&step_json)
    .bind(&now)
    .bind(&now)
    .bind(effective_budget_seconds)
    .bind(idle_timeout_seconds)
    .bind(&now)
    .bind(&run_id)
    .execute(&state.inner.pool)
    .await
    .map_err(|e| format!("更新恢复运行失败: {e}"))?;
    if updated.rows_affected() == 0 {
        return Ok(false);
    }
    let _ = approvals::expire_for_run(&state.inner.pool, &run_id, "run_resumed").await;
    let _ = approvals::record_audit(
        &state.inner.pool,
        "run",
        "resumed",
        "platform",
        None,
        Some(&run_id),
        None,
        None,
        json!({
            "stepId": step.step_id,
            "stepIndex": step_index,
            "attemptId": attempt_id,
            "resumeCount": resume_count + 1,
            "workflowSteps": workflow.len(),
        }),
    )
    .await;
    let state_for_dispatch = state.clone();
    let run_id_for_dispatch = run_id;
    tokio::spawn(async move {
        dispatch_to_sidecar(state_for_dispatch, run_id_for_dispatch, request).await;
    });
    Ok(true)
}

async fn recover_lease_expired_run(
    state: &AppState,
    row: &sqlx::sqlite::SqliteRow,
) -> Result<bool, String> {
    let run_id: String = row.try_get("run_id").map_err(|e| e.to_string())?;
    let old_attempt_id: String = row.try_get("attempt_id").map_err(|e| e.to_string())?;
    let session_id: String = row.try_get("session_id").map_err(|e| e.to_string())?;
    let trace_id: Option<String> = row.try_get("trace_id").ok().flatten();
    let step_json_raw: String = row.try_get("step_json").map_err(|e| e.to_string())?;
    let workflow_json: Option<String> = row.try_get("workflow_json").ok().flatten();
    let step_index: i64 = row.try_get("step_index").unwrap_or(0);
    let resume_count: i64 = row.try_get("resume_count").unwrap_or(0);
    let cancel_requested: i64 = row.try_get("cancel_requested").unwrap_or(0);
    let output_json: Option<String> = row.try_get("output_json").ok().flatten();
    let effective_budget_seconds: u32 = row.try_get("budget_seconds").unwrap_or(0);
    let idle_timeout_seconds: u32 = row.try_get("idle_timeout_seconds").unwrap_or(0);
    if cancel_requested != 0
        || resume_count >= MAX_AUTO_RECOVERIES
        || output_json.is_some()
    {
        return Ok(false);
    }
    let mut step: StepSpec = serde_json::from_str(&step_json_raw)
        .map_err(|e| format!("解析租约过期步骤失败: {e}"))?;
    let attempt_id = new_id("att");
    step.step_run_id = new_id("step");
    let step_json = serde_json::to_string(&step).map_err(|e| e.to_string())?;
    let request = build_recovery_run_request(
        state,
        &run_id,
        &session_id,
        trace_id,
        attempt_id.clone(),
        step.clone(),
    )
    .await?;
    let now = iso_now();
    let updated = sqlx::query(
        "UPDATE runs SET attempt_id = ?, step_json = ?, status = 'dispatching', \
         provisional_text = '', error_json = NULL, lease_until = NULL, \
         phase = 'dispatching', last_activity_at = ?, last_activity_kind = 'recovered', \
         budget_started_at = ?, active_tool_count = 0, active_model_count = 0, \
         budget_seconds = ?, idle_timeout_seconds = ?, resume_count = resume_count + 1, \
         updated_at = ? WHERE run_id = ? AND attempt_id = ? AND status IN ('dispatching','running') \
         AND cancel_requested = 0 AND output_json IS NULL",
    )
    .bind(&attempt_id)
    .bind(&step_json)
    .bind(&now)
    .bind(&now)
    .bind(effective_budget_seconds)
    .bind(idle_timeout_seconds)
    .bind(&now)
    .bind(&run_id)
    .bind(&old_attempt_id)
    .execute(&state.inner.pool)
    .await
    .map_err(|e| format!("更新租约重试运行失败: {e}"))?;
    if updated.rows_affected() == 0 {
        return Ok(false);
    }
    let _ = approvals::expire_for_run(&state.inner.pool, &run_id, "lease_retry").await;
    let _ = approvals::record_audit(
        &state.inner.pool,
        "run",
        "recovered",
        "platform",
        None,
        Some(&run_id),
        None,
        None,
        json!({
            "reason": "lease_expired",
            "stepId": step.step_id,
            "stepIndex": step_index,
            "attemptId": attempt_id,
            "resumeCount": resume_count + 1,
            "workflowSteps": parse_workflow_json(workflow_json.as_deref()).len(),
        }),
    )
    .await;
    let state_for_dispatch = state.clone();
    let run_id_for_dispatch = run_id;
    tokio::spawn(async move {
        dispatch_to_sidecar(state_for_dispatch, run_id_for_dispatch, request).await;
    });
    Ok(true)
}

pub(super) async fn reconcile_active_runs(state: &AppState) {
    let rows = match sqlx::query(
        "SELECT * FROM runs WHERE status IN ('dispatching','running')",
    )
    .fetch_all(&state.inner.pool)
    .await
    {
        Ok(rows) => rows,
        Err(error) => {
            eprintln!("启动对账查询活动 run 失败: {error}");
            return;
        }
    };
    for row in rows {
        let run_id: String = match row.try_get("run_id") {
            Ok(value) => value,
            Err(_) => continue,
        };
        match resume_interrupted_workflow_run(state, &row).await {
            Ok(true) => continue,
            Ok(false) => {}
            Err(error) => eprintln!("自动恢复 workflow run {run_id} 失败: {error}"),
        }
        let error = Error {
            code: "RUN_INTERRUPTED".into(),
            message: "platformd 重启，运行已中断".into(),
            details: None,
            retryable: Some(false),
        };
        let error_json = serde_json::to_string(&error).ok();
        let now = iso_now();
        let updated = sqlx::query(
            "UPDATE runs SET status = 'failed', error_json = ?, lease_until = NULL, updated_at = ? \
             WHERE run_id = ? AND status IN ('dispatching','running')",
        )
        .bind(&error_json)
        .bind(&now)
        .bind(&run_id)
        .execute(&state.inner.pool)
        .await;
        match updated {
            Ok(done) if done.rows_affected() > 0 => {
                let _ = approvals::expire_for_run(&state.inner.pool, &run_id, "run_interrupted").await;
                let _ = approvals::record_audit(
                    &state.inner.pool,
                    "run",
                    "interrupted",
                    "platform",
                    None,
                    Some(&run_id),
                    None,
                    None,
                    json!({"code": "RUN_INTERRUPTED"}),
                )
                .await;
                if let Ok(Some(run)) = fetch_run(&state.inner.pool, &run_id).await {
                    let text = format!("⚠️ 运行失败（{}）：{}", error.code, error.message);
                    let _ = upsert_assistant_message(state, &run, &text).await;
                }
                let state_for_cancel = state.clone();
                let run_for_cancel = run_id.clone();
                tokio::spawn(async move {
                    let _ = notify_sidecar_cancel(&state_for_cancel, &run_for_cancel).await;
                });
            }
            Ok(_) => {}
            Err(error) => eprintln!("启动对账更新 run {run_id} 失败: {error}"),
        }
    }
    let _ = approvals::expire_stale(&state.inner.pool).await;
}

pub(super) async fn reap_stale_runs(state: AppState) {
    loop {
        tokio::time::sleep(Duration::from_secs(2)).await;
        if state.inner.shutdown.load(Ordering::Relaxed) {
            return;
        }
        let (lease_seconds, heartbeat_seconds) = {
            let settings = state.inner.settings.read().await;
            (
                settings.runtime.lease_seconds,
                settings.runtime.heartbeat_interval_seconds,
            )
        };
        let grace = ChronoDuration::seconds((lease_seconds + heartbeat_seconds + 10) as i64);
        let rows = match sqlx::query(
            "SELECT * FROM runs WHERE status IN ('dispatching','running')",
        )
        .fetch_all(&state.inner.pool)
        .await
        {
            Ok(rows) => rows,
            Err(error) => {
                eprintln!("租约回收查询失败: {error}");
                continue;
            }
        };
        let now = Utc::now();
        for row in rows {
            let run_id: String = match row.try_get("run_id") {
                Ok(value) => value,
                Err(_) => continue,
            };
            let lease_until: Option<String> = row.try_get("lease_until").ok().flatten();
            let cancel_requested: i64 = row.try_get("cancel_requested").unwrap_or(0);
            let created_at: Option<String> = row.try_get("created_at").ok().flatten();
            let updated_at: Option<String> = row.try_get("updated_at").ok().flatten();
            let expired = match lease_until.as_deref().and_then(parse_iso_time) {
                Some(deadline) => now > deadline,
                None => updated_at
                    .as_deref()
                    .and_then(parse_iso_time)
                    .or_else(|| created_at.as_deref().and_then(parse_iso_time))
                    .map(|ts| now.signed_duration_since(ts) > grace)
                    .unwrap_or(false),
            };
            if !expired {
                continue;
            }
            if cancel_requested == 0 {
                match recover_lease_expired_run(&state, &row).await {
                    Ok(true) => continue,
                    Ok(false) => {}
                    Err(error) => eprintln!("租约过期自动重试 run {run_id} 失败: {error}"),
                }
            }
            let now_iso = iso_now();
            let (final_status, final_error, assistant_text) = if cancel_requested != 0 {
                ("cancelled", None, "（已取消）".to_string())
            } else {
                let error = Error {
                    code: "LEASE_EXPIRED".into(),
                    message: "运行租约已过期（sidecar 可能已退出或失去响应）".into(),
                    details: None,
                    retryable: Some(false),
                };
                let text = format!("⚠️ 运行失败（{}）：{}", error.code, error.message);
                ("failed", Some(error), text)
            };
            let error_json = final_error
                .as_ref()
                .and_then(|error| serde_json::to_string(error).ok());
            let updated = sqlx::query(
                "UPDATE runs SET status = ?, error_json = ?, lease_until = NULL, updated_at = ? \
                 WHERE run_id = ? AND status IN ('dispatching','running')",
            )
            .bind(final_status)
            .bind(&error_json)
            .bind(&now_iso)
            .bind(&run_id)
            .execute(&state.inner.pool)
            .await;
            match updated {
                Ok(done) if done.rows_affected() > 0 => {
                    let _ = approvals::expire_for_run(&state.inner.pool, &run_id, "lease_expired").await;
                    let _ = approvals::record_audit(
                        &state.inner.pool,
                        "run",
                        if final_status == "cancelled" { "cancelled" } else { "lease_expired" },
                        "platform",
                        None,
                        Some(&run_id),
                        None,
                        None,
                        json!({}),
                    )
                    .await;
                    if let Ok(Some(run)) = fetch_run(&state.inner.pool, &run_id).await {
                        let _ = upsert_assistant_message(&state, &run, &assistant_text).await;
                    }
                    let state_for_cancel = state.clone();
                    let run_for_cancel = run_id.clone();
                    tokio::spawn(async move {
                        let _ = notify_sidecar_cancel(&state_for_cancel, &run_for_cancel).await;
                    });
                }
                Ok(_) => {}
                Err(error) => eprintln!("回收过期 run {run_id} 失败: {error}"),
            }
        }
    }
}

pub(super) fn spawn_sidecar_supervisor(state: AppState) {
    if !state.inner.cfg.sidecar.spawn {
        return;
    }
    tokio::spawn(async move {
        loop {
            tokio::time::sleep(Duration::from_secs(2)).await;
            if state.inner.shutdown.load(Ordering::Relaxed) {
                return;
            }
            let needs_restart = {
                let mut guard = state.inner.sidecar_child.lock().await;
                match guard.as_mut() {
                    Some(child) => match child.try_wait() {
                        Ok(Some(status)) => {
                            eprintln!("sidecar 已退出（{status}），准备重启");
                            *guard = None;
                            true
                        }
                        Ok(None) => false,
                        Err(error) => {
                            eprintln!("检查 sidecar 状态失败: {error}");
                            false
                        }
                    },
                    None => true,
                }
            };
            if !needs_restart || state.inner.shutdown.load(Ordering::Relaxed) {
                continue;
            }
            match start_sidecar_if_configured(&state.inner.cfg, &state.inner.http).await {
                Ok(Some(child)) => {
                    if state.inner.shutdown.load(Ordering::Relaxed) {
                        let mut child = child;
                        let _ = child.kill().await;
                        return;
                    }
                    *state.inner.sidecar_child.lock().await = Some(child);
                    crate::engines::sync_sidecar_timeout_limit(&state, 86_400).await;
                    eprintln!("sidecar 已重启");
                }
                Ok(None) => return,
                Err(error) => eprintln!("重启 sidecar 失败: {error}"),
            }
        }
    });
}

pub(super) async fn wait_for_shutdown_signal() {
    #[cfg(unix)]
    {
        let sigterm = async {
            match tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate()) {
                Ok(mut signal) => {
                    signal.recv().await;
                }
                Err(_) => {
                    std::future::pending::<()>().await;
                }
            }
        };
        tokio::select! {
            _ = tokio::signal::ctrl_c() => {}
            _ = sigterm => {}
        }
    }
    #[cfg(not(unix))]
    {
        let _ = tokio::signal::ctrl_c().await;
    }
}
