//! Daemon bootstrapping, router assembly, listener lifecycle, and graceful shutdown.

use super::*;

#[allow(deprecated)]
pub(super) async fn run() -> Result<(), String> {
    let _ = rustls::crypto::ring::default_provider().install_default();
    let mut args = std::env::args().skip(1);
    let config_path = args
        .next()
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("config.json"));
    let cfg = ConfigFile::load(&config_path)?;
    tokio::fs::create_dir_all(&cfg.data_dir)
        .await
        .map_err(|e| format!("无法创建数据目录 {}: {e}", cfg.data_dir.display()))?;
    let db_path = cfg.data_dir.join("platform.sqlite");
    let options = SqliteConnectOptions::new()
        .filename(&db_path)
        .create_if_missing(true)
        .journal_mode(SqliteJournalMode::Wal)
        .busy_timeout(Duration::from_secs(5))
        .foreign_keys(true);
    let pool = SqlitePoolOptions::new()
        .max_connections(5)
        .connect_with(options)
        .await
        .map_err(|e| format!("打开本地数据库 {} 失败: {e}", db_path.display()))?;
    init_db(&pool)
        .await
        .map_err(|e| format!("初始化数据库失败: {e}"))?;
    capabilities::migrate(&pool)
        .await
        .map_err(|e| format!("初始化能力数据表失败: {e}"))?;
    approvals::migrate(&pool)
        .await
        .map_err(|e| format!("初始化审批/审计表失败: {e}"))?;
    background::migrate(&pool)
        .await
        .map_err(|e| format!("初始化后台任务表失败: {e}"))?;
    memory_ext::migrate(&pool)
        .await
        .map_err(|e| format!("初始化记忆提案表失败: {e}"))?;
    advanced::migrate(&pool)
        .await
        .map_err(|e| format!("初始化扩展能力数据表失败: {e}"))?;
    cua::migrate(&pool)
        .await
        .map_err(|e| format!("初始化电脑操作数据表失败: {e}"))?;
    handoff::migrate(&pool)
        .await
        .map_err(|e| format!("初始化用户提问数据表失败: {e}"))?;
    if let Ok(count) = background::mark_interrupted(&pool).await {
        if count > 0 {
            eprintln!("启动对账：{count} 个后台任务在上次退出时被中断");
        }
    }
    advanced::init_secret_vault(&cfg.data_dir)?;
    let settings = load_initial_settings(&pool, &cfg.defaults).await?;
    let defs = tools::build_tools();
    let known: Vec<&str> = defs.iter().map(|d| d.name.as_str()).collect();
    settings.validate(&known)?;
    let http = reqwest::Client::builder()
        .no_proxy()
        .connect_timeout(Duration::from_secs(2))
        .timeout(Duration::from_secs(20))
        .build()
        .map_err(|e| format!("创建 HTTP 客户端失败: {e}"))?;
    let proxy_http = reqwest::Client::builder()
        .no_proxy()
        .connect_timeout(Duration::from_secs(10))
        .build()
        .map_err(|e| format!("创建模型代理 HTTP 客户端失败: {e}"))?;
    let sidecar_child = start_sidecar_if_configured(&cfg, &http).await?;
    let listen = cfg.listen.clone();
    let callback_url = cfg.callback_url.clone();
    let browser = Arc::new(browser::BrowserManager::new(cfg.data_dir.clone()));
    let background = Arc::new(background::BackgroundManager::new());
    let vision_models = Arc::new(vision_models::VisionModelManager::new(&cfg, http.clone()));
    let state = AppState {
        inner: Arc::new(Inner {
            cfg,
            settings: RwLock::new(settings),
            pool,
            http,
            proxy_http,
            model_proxy: crate::model_proxy::ModelProxy::new(),
            callbacks_lock: Mutex::new(()),
            post_lock: Mutex::new(()),
            settings_write_lock: Mutex::new(()),
            shutdown: AtomicBool::new(false),
            shutdown_notify: tokio::sync::Notify::new(),
            sidecar_child: Arc::new(Mutex::new(sidecar_child)),
            browser,
            background,
            vision_models,
        }),
    };
    crate::engines::sync_sidecar_timeout_limit(&state, 86_400).await;
    crate::run_watchdog::ensure_active_defaults(&state).await;
    reconcile_active_runs(&state).await;
    let retention = cua::screenshot_retention_secs();
    match cua::cleanup_screenshots(&state.inner.pool, retention).await {
        Ok(cleaned) if cleaned > 0 => {
            eprintln!("启动清理过期电脑操作截图 {cleaned} 张");
        }
        Ok(_) => {}
        Err(error) => eprintln!("启动清理过期电脑操作截图失败: {error}"),
    }
    tokio::spawn(cua::screenshot_cleanup_loop(state.clone()));
    match retention::cleanup(
        &state.inner.pool,
        &state.inner.cfg.data_dir,
        &state.inner.cfg.retention,
    )
    .await
    {
        Ok(report) if report.removed() > 0 => {
            eprintln!(
                "启动数据清理: callbacks={} audit={} run_events={} tasks={} locks={}",
                report.callbacks,
                report.audit_log,
                report.run_events,
                report.background_tasks,
                report.folder_locks
            );
        }
        Ok(_) => {}
        Err(error) => eprintln!("启动数据清理失败: {error}"),
    }
    tokio::spawn(retention::cleanup_loop(state.clone()));
    tokio::spawn(reap_stale_runs(state.clone()));
    crate::run_watchdog::spawn_run_watchdog(state.clone());
    tokio::spawn(routine_scheduler(state.clone()));
    tokio::spawn(advanced::startup(state.clone()));
    spawn_sidecar_supervisor(state.clone());
    vision_models::apply_vision_settings(&state, false).await;
    let app = Router::new()
        .route("/healthz", get(health))
        .route("/internal/callbacks", post(handle_callback))
        .route(
            "/model-proxy/{*path}",
            axum::routing::any(crate::model_proxy::proxy_handler),
        )
        .route("/api/health", get(health))
        .route("/api/shutdown", post(request_shutdown))
        .route("/api/pet/state", get(pet::get_pet_state))
        .route("/api/engines", get(crate::engines::list_engines_handler))
        .route(
            "/api/engines/refresh",
            post(crate::engines::refresh_engines_handler),
        )
        .route("/api/settings", get(get_settings).put(put_settings))
        .route("/api/vision/models", get(vision_models::list_models_handler))
        .route(
            "/api/vision/models/{id}/install",
            post(vision_models::install_model_handler),
        )
        .route("/api/sessions", get(list_sessions).post(create_session))
        .route(
            "/api/sessions/{id}",
            get(get_session).patch(rename_session).delete(delete_session),
        )
        .route("/api/sessions/{id}/messages", post(post_message))
        .route("/api/runs/{id}", get(get_run))
        .route("/api/runs/{id}/cancel", post(cancel_run))
        .route("/api/runs/{id}/extend", post(extend_run_handler))
        .route("/api/tools", get(list_tools))
        .route(
            "/api/maintenance/cleanup",
            post(crate::retention::cleanup_handler),
        )
        .route("/api/bots", get(list_bots_handler).post(create_bot_handler))
        .route(
            "/api/bots/{id}",
            get(get_bot_handler)
                .patch(update_bot_handler)
                .delete(delete_bot_handler),
        )
        .route(
            "/api/groups",
            get(list_groups_handler).post(create_group_handler),
        )
        .route(
            "/api/groups/{id}",
            get(get_group_handler)
                .patch(update_group_handler)
                .delete(delete_group_handler),
        )
        .route(
            "/api/skills",
            get(list_skills_handler).post(create_skill_handler),
        )
        .route("/api/skills/import", post(import_skill_handler))
        .route(
            "/api/skills/{id}",
            get(get_skill_handler)
                .patch(update_skill_handler)
                .delete(delete_skill_handler),
        )
        .route(
            "/api/skill-proposals",
            get(list_skill_proposals_handler),
        )
        .route(
            "/api/skill-proposals/{id}/approve",
            post(approve_skill_proposal_handler),
        )
        .route(
            "/api/skill-proposals/{id}/reject",
            post(reject_skill_proposal_handler),
        )
        .route(
            "/api/memories",
            get(list_memories_handler).post(create_memory_handler),
        )
        .route(
            "/api/memories/{id}",
            axum::routing::patch(update_memory_handler).delete(delete_memory_handler),
        )
        .route(
            "/api/knowledge",
            get(list_knowledge_handler).post(create_knowledge_handler),
        )
        .route(
            "/api/knowledge/{id}",
            get(get_knowledge_handler)
                .patch(update_knowledge_handler)
                .delete(delete_knowledge_handler),
        )
        .route(
            "/api/mcp-servers",
            get(list_mcp_servers_handler).post(create_mcp_server_handler),
        )
        .route(
            "/api/mcp-servers/{id}",
            get(get_mcp_server_handler)
                .patch(update_mcp_server_handler)
                .delete(delete_mcp_server_handler),
        )
        .route("/api/mcp-servers/{id}/tools", get(list_mcp_tools_handler))
        .route(
            "/api/routines",
            get(list_routines_handler).post(create_routine_handler),
        )
        .route(
            "/api/routines/{id}",
            get(get_routine_handler)
                .patch(update_routine_handler)
                .delete(delete_routine_handler),
        )
        .route(
            "/api/routines/{id}/enable",
            post(enable_routine_handler),
        )
        .route(
            "/api/routines/{id}/disable",
            post(disable_routine_handler),
        )
        .route("/api/routines/{id}/run", post(run_routine_handler))
        .route("/api/routines/{id}/runs", get(list_routine_runs_handler))
        .route(
            "/api/todos",
            get(list_todos_handler).post(create_todo_handler),
        )
        .route("/api/todos/{id}", axum::routing::patch(update_todo_handler))
        .route(
            "/api/channels",
            get(list_channels_handler).post(create_channel_handler),
        )
        .route(
            "/api/channels/{id}",
            get(get_channel_handler)
                .patch(update_channel_handler)
                .delete(delete_channel_handler),
        )
        .route("/api/channels/{id}/inbound", post(channel_inbound_handler))
        .route("/api/approvals", get(list_approvals_handler))
        .route(
            "/api/background-tasks",
            get(list_background_tasks_handler),
        )
        .route(
            "/api/background-tasks/{id}",
            get(get_background_task_handler),
        )
        .route("/api/approvals/{id}", get(get_approval_handler))
        .route(
            "/api/approvals/{id}/decide",
            post(decide_approval_handler),
        )
        .route("/api/grants", get(list_grants_handler))
        .route("/api/grants/{id}", axum::routing::delete(delete_grant_handler))
        .route("/api/audit", get(list_audit_handler))
        .route("/api/memory-proposals", get(list_memory_proposals_handler))
        .route(
            "/api/memory-proposals/{id}/approve",
            post(approve_memory_proposal_handler),
        )
        .route(
            "/api/memory-proposals/{id}/reject",
            post(reject_memory_proposal_handler),
        )
        .merge(advanced::routes())
        .merge(cua::routes())
        .merge(handoff::routes())
        .layer(axum::middleware::from_fn_with_state(
            state.clone(),
            api_auth_middleware,
        ))
        .with_state(state.clone());
    let listener = tokio::net::TcpListener::bind(&listen)
        .await
        .map_err(|e| format!("监听 {listen} 失败: {e}"))?;
    let local = listener
        .local_addr()
        .map_err(|e| format!("获取监听地址失败: {e}"))?;
    println!("bot-launcherd listening on http://{local}");
    println!("callback url: {callback_url}");
    let shutdown_state = state.clone();
    let shutdown = async move {
        tokio::select! {
            _ = wait_for_shutdown_signal() => {}
            _ = shutdown_state.inner.shutdown_notify.notified() => {}
        }
        shutdown_state
            .inner
            .shutdown
            .store(true, Ordering::SeqCst);
        if let Some(mut child) = shutdown_state.inner.sidecar_child.lock().await.take() {
            let _ = child.kill().await;
            let _ = child.wait().await;
        }
        crate::vision::shutdown_worker().await;
        let _ = shutdown_state.inner.browser.close().await;
        shutdown_state.inner.background.stop_all().await;
    };
    axum::serve(listener, app)
        .with_graceful_shutdown(shutdown)
        .await
        .map_err(|e| format!("服务异常退出: {e}"))
}

async fn request_shutdown(State(state): State<AppState>) -> Json<Value> {
    state.inner.shutdown.store(true, Ordering::SeqCst);
    state.inner.shutdown_notify.notify_one();
    Json(json!({"ok": true}))
}
