mod advanced;
mod a11y;
mod app;
mod approvals;
mod approvals_api;
mod auth;
mod background;
mod browser;
mod callback;
mod capabilities;
mod capabilities_api;
mod channels_api;
mod computer;
mod config;
mod constants;
mod cron;
mod crypto;
mod cua;
mod database;
mod engines;
mod errors;
mod handoff;
mod helpers;
mod mcp;
mod memory_ext;
mod model_proxy;
mod models;
mod net;
mod office;
mod permissions;
mod pet;
mod platform;
mod recovery;
mod retention;
mod routines_api;
mod run_activity;
mod run_dispatch;
mod run_events;
mod run_watchdog;
mod run_start;
mod sandbox;
mod settings_api;
mod sessions_api;
mod state;
mod step_lifecycle;
mod text;
mod tools;
mod tool_calls;
mod vision;
mod vision_models;
mod workspace;

use agent_sidecar_contracts::{
    Attachment, CallbackReceipt, Error, HeartbeatReceipt, HeartbeatReceiptCommand, HeartbeatEvent,
    HeartbeatRequest, HeartbeatRequestCommand, RunRequest, Runtime, SchemaDocument, SettledEvent,
    StepAction, StepActionAction, StepCompletedEvent, StepCompletedEventStatus, StepSpec,
    StepSpecDisplay, StepSpecRetry, ToolCallEvent, ToolResultEvent, TurnEvent, PROTOCOL_VERSION,
};
use axum::body::Bytes;
use axum::extract::{Path, Query, State};
use axum::http::{header, HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use chrono::{Duration as ChronoDuration, Utc};
use config::{ConfigFile, MutableSettings};
use serde::Deserialize;
use serde_json::{json, Value};
use sqlx::sqlite::{
    SqliteConnectOptions, SqliteJournalMode, SqlitePool, SqlitePoolOptions,
};
use sqlx::Row;
use std::collections::HashMap;
use std::future::Future;
use std::path::PathBuf;
use std::pin::Pin;
use std::process::Stdio;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;
use callback::{callback_id_for, handle_callback, handle_turn};
use capabilities_api::{
    approve_skill_proposal_handler, create_bot_handler, create_group_handler,
    create_knowledge_handler, create_mcp_server_handler, create_memory_handler,
    create_skill_handler, delete_bot_handler, delete_group_handler,
    delete_knowledge_handler, delete_mcp_server_handler, delete_memory_handler,
    delete_skill_handler, get_bot_handler, get_group_handler,
    get_knowledge_handler, get_mcp_server_handler, get_skill_handler, import_skill_handler,
    list_bots_handler, list_groups_handler, list_knowledge_handler, list_mcp_servers_handler,
    list_mcp_tools_handler, list_memories_handler, list_skill_proposals_handler,
    list_skills_handler, reject_skill_proposal_handler, update_bot_handler,
    update_group_handler, update_knowledge_handler,
    update_mcp_server_handler, update_memory_handler, update_skill_handler,
};
use routines_api::{
    create_routine_handler, create_todo_handler, delete_routine_handler,
    disable_routine_handler, enable_routine_handler, get_routine_handler,
    list_routine_runs_handler, list_routines_handler, list_todos_handler,
    run_routine_handler, update_routine_handler, update_todo_handler,
};
use channels_api::{
    channel_inbound_handler, create_channel_handler, delete_channel_handler,
    deliver_channel_reply, get_channel_handler, list_channels_handler,
    update_channel_handler,
};
use approvals_api::{
    approve_memory_proposal_handler, decide_approval_handler, delete_grant_handler,
    get_approval_handler, get_background_task_handler, list_approvals_handler,
    list_audit_handler, list_background_tasks_handler, list_grants_handler,
    list_memory_proposals_handler, reject_memory_proposal_handler,
};
use recovery::{
    build_recovery_run_request, init_db, load_initial_settings, reap_stale_runs,
    reconcile_active_runs, spawn_sidecar_supervisor, start_sidecar_if_configured,
    wait_for_shutdown_signal,
};
use run_dispatch::{cancel_run, dispatch_to_sidecar, get_run, notify_sidecar_cancel};
use run_watchdog::extend_run_handler;
pub(crate) use run_dispatch::cancel_run_internal;
pub(crate) use run_start::{
    build_workflow_step, danger_reason_for_tool, effective_mcp_mode, parse_workflow_json,
    start_run_for_session, start_run_for_session_with_attachments,
};
use settings_api::{get_settings, put_settings};
pub(crate) use settings_api::{apply_settings_patch, write_settings_db_and_memory};
use sessions_api::{
    create_session, delete_session, ensure_scope_exists, get_session, list_sessions, post_message,
    rename_session, resolve_session_workdir,
};
pub(crate) use sessions_api::fetch_session;
use step_lifecycle::{
    handle_step_completed, record_run_usage, step_action_receipt,
};
use run_events::{
    handle_heartbeat, handle_settled, preview_json, record_run_event,
    upsert_assistant_message,
};
pub(crate) use run_events::output_to_text;
use tokio::sync::{Mutex, RwLock};
use tool_calls::handle_tool_call_traced;
use uuid::Uuid;

pub(crate) use auth::{api_auth_middleware, check_callback_auth};
pub(crate) use constants::{
    HARD_SIDE_CAP_SECONDS, KIND_HEARTBEAT, KIND_SETTLED, KIND_STEP_COMPLETED, KIND_TOOL_CALL,
    KIND_TURN, MAX_AUTO_RECOVERIES,
};
pub(crate) use errors::{db_error, AppError};
pub(crate) use helpers::{
    health, iso_now, iso_seconds, list_tools, new_id, parse_input, parse_iso_time,
    session_workdir_path, unique_error, validate_permission_overrides,
};
pub(crate) use models::{
    fetch_run, fetch_task_policy, run_from_row, run_view, ApprovalCheck, MessageView, RunRow,
    SessionSummary, SessionView, TaskPolicy,
};
pub(crate) use routines_api::routine_scheduler;
pub(crate) use state::{AppState, Inner};

#[tokio::main]
async fn main() {
    if let Err(message) = app::run().await {
        eprintln!("platformd 启动失败: {message}");
        std::process::exit(1);
    }
}

#[cfg(test)]
mod tests {
    use crate::run_dispatch::{thinking_from_engine_raw, usage_from_engine_raw};

    #[test]
    fn extracts_thinking_deltas_and_message_end_fallback() {
        let raw = concat!(
            "{\"type\":\"message_update\",\"assistantMessageEvent\":{\"type\":\"thinking_start\",\"contentIndex\":0}}\n",
            "{\"type\":\"message_update\",\"assistantMessageEvent\":{\"type\":\"thinking_delta\",\"delta\":\"先检查\"}}\n",
            "{\"type\":\"message_update\",\"assistantMessageEvent\":{\"type\":\"thinking_delta\",\"delta\":\"文件。\"}}\n",
            "{\"type\":\"not-a-json\"}\n"
        );
        assert_eq!(thinking_from_engine_raw(raw), "先检查文件。");

        let fallback = concat!(
            "{\"type\":\"message_end\",\"message\":{\"role\":\"assistant\",\"content\":[{\"type\":\"thinking\",\"thinking\":\"分块思考\"},{\"type\":\"text\",\"text\":\"answer\"}]}}\n"
        );
        assert_eq!(thinking_from_engine_raw(fallback), "分块思考");

        let usage_raw = concat!(
            "{\"type\":\"message_end\",\"message\":{\"role\":\"assistant\",\"usage\":{\"input\":100,\"output\":20,\"cacheRead\":300,\"cacheWrite\":10,\"totalTokens\":430,\"cost\":{\"total\":0.0005}}}}\n",
            "{\"type\":\"message_end\",\"message\":{\"role\":\"assistant\",\"usage\":{\"input\":200,\"output\":30,\"cacheRead\":400,\"cacheWrite\":0,\"major\":1,\"cost\":{\"total\":0.0007}}}}\n",
            "{\"type\":\"message_end\",\"message\":{\"role\":\"user\",\"usage\":{\"input\":999,\"output\":999}}}\n"
        );
        let usage = usage_from_engine_raw(usage_raw).expect("usage");
        assert_eq!(usage["inputTokens"], 1010);
        assert_eq!(usage["outputTokens"], 50);
        assert_eq!(usage["totalTokens"], 1060);
        assert_eq!(usage["cacheReadTokens"], 700);
        assert_eq!(usage["cacheWriteTokens"], 10);
        assert!((usage["cost"].as_f64().unwrap() - 0.0012).abs() < 1e-9);
        assert_eq!(usage["source"], "engine_raw");
        assert!(usage_from_engine_raw("{\"type\":\"message_end\",\"message\":{\"role\":\"assistant\"}}").is_none());
    }
}
