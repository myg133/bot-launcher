//! HTTP route registration for advanced capabilities.

use super::*;

pub fn routes() -> Router<AppState> {
    Router::new()
        .route("/api/agent-providers", get(agent_providers_overview_handler))
        .route("/api/providers", get(list_providers_handler).post(create_provider_handler))
        .route(
            "/api/providers/{id}",
            get(get_provider_handler)
                .patch(update_provider_handler)
                .delete(delete_provider_handler),
        )
        .route("/api/models", get(list_models_handler))
        .route("/api/secrets", get(list_secrets_handler))
        .route(
            "/api/secrets/{name}",
            put(put_secret_handler).delete(delete_secret_handler),
        )
        .route("/api/usage", get(list_usage_handler))
        .route(
            "/api/sessions/{id}/attachments",
            get(list_attachments_handler).post(upload_attachment_handler),
        )
        .route(
            "/api/attachments/{id}",
            get(get_attachment_handler).delete(delete_attachment_handler),
        )
        .route("/api/memories/search", get(search_memories_handler))
        .route("/api/knowledge/search", get(knowledge_search_handler))
        .route("/api/memory-graph", get(memory_graph_handler))
        .route(
            "/api/memories/{id}/links",
            get(list_memory_links_handler).post(link_memory_handler),
        )
        .route("/api/memories/{id}/merge", post(merge_memory_handler))
        .route("/api/memory-extract", post(extract_memory_handler))
        .route("/api/project-memory/sync", post(sync_project_memory_handler))
        .route("/api/skills/import-package", post(import_skill_package_handler))
        .route(
            "/api/skills/{id}/files",
            get(list_skill_files_handler).put(put_skill_files_handler),
        )
        .route("/api/skills/{id}/run", post(run_skill_handler))
        .route("/api/skills/{id}/assign", post(assign_skill_handler))
        .route("/api/bot-roles", get(list_bot_roles_handler))
        .route("/api/bots/from-role", post(create_bot_from_role_handler))
        .route(
            "/api/bot-contacts",
            get(list_bot_contacts_handler).post(request_bot_contact_handler),
        )
        .route("/api/bot-contacts/request", post(request_bot_contact_handler))
        .route("/api/bot-contacts/{id}/{action}", post(decide_bot_contact_handler))
        .route("/api/bot-messages", get(list_bot_messages_handler))
        .route("/api/groups/{id}/plans", post(create_group_plan_handler))
        .route("/api/group-plans", get(list_group_plans_handler))
        .route("/api/collaboration/overview", get(collaboration_overview_handler))
        .route("/api/group-plans/{id}", get(get_group_plan_handler))
        .route("/api/group-plans/{id}/run", post(run_group_plan_handler))
        .route("/api/group-plans/{id}/pause", post(pause_group_plan_handler))
        .route("/api/group-plans/{id}/resume", post(resume_group_plan_handler))
        .route("/api/group-plans/{id}/cancel", post(cancel_group_plan_handler))
        .route("/api/group-plans/{id}/retry", post(retry_group_plan_handler))
        .route("/api/tasks", get(list_tasks_handler).post(create_task_handler))
        .route(
            "/api/tasks/{id}",
            get(get_task_handler).delete(cancel_task_handler),
        )
        .route("/api/tasks/{id}/message", post(task_message_handler))
        .route("/api/tasks/{id}/cancel", post(cancel_task_handler))
        .route(
            "/api/sessions/{id}/work-locations",
            get(list_work_locations_handler).post(add_work_location_handler),
        )
        .route(
            "/api/work-locations/{id}",
            axum::routing::delete(remove_work_location_handler),
        )
        .route("/api/folder-locks", get(folder_lock_status_handler))
        .route("/api/folder-locks/acquire", post(acquire_folder_lock_handler))
        .route("/api/folder-locks/release", post(release_folder_lock_handler))
        .route(
            "/api/auto-checks",
            get(list_auto_checks_handler).post(create_auto_check_handler),
        )
        .route(
            "/api/auto-checks/{id}",
            axum::routing::patch(update_auto_check_handler)
                .delete(delete_auto_check_handler),
        )
        .route("/api/auto-checks/{id}/run", post(run_auto_check_handler))
        .route("/api/media-jobs/{id}", get(media_job_status_handler))
        .route("/api/plugins", get(list_plugins_handler))
        .route("/api/plugins/install", post(install_plugin_handler))
        .route(
            "/api/plugins/{id}",
            axum::routing::delete(delete_plugin_handler),
        )
        .route("/api/plugins/{id}/update", post(update_plugin_handler))
        .route("/api/plugins/{id}/enable", post(enable_plugin_handler))
        .route("/api/plugins/{id}/disable", post(disable_plugin_handler))
        .route(
            "/api/connectors",
            get(list_connectors_handler).post(create_connector_handler),
        )
        .route(
            "/api/connectors/{id}",
            axum::routing::delete(delete_connector_handler),
        )
        .route("/api/connectors/{id}/call", post(call_connector_handler))
        .route("/api/calendar", get(list_calendar_handler).post(create_calendar_handler))
        .route(
            "/api/calendar/{id}",
            axum::routing::delete(delete_calendar_handler),
        )
        .route(
            "/api/contacts",
            get(list_contacts_handler).post(create_contact_handler),
        )
        .route(
            "/api/contacts/{id}",
            axum::routing::delete(delete_contact_handler),
        )
        .route(
            "/api/channels/{id}/native/{adapter}",
            post(channel_native_inbound_handler),
        )
        .route("/api/channels/{id}/send", post(channel_send_handler))
        .route("/api/chat/search", get(chat_search_handler))
        .route("/api/sessions/{id}/export", get(export_session_handler))
        .route("/api/sessions/import", post(import_session_handler))
        .route("/api/export/logs", get(export_logs_handler))
        .route("/api/remote/pair/request", post(remote_pair_request_handler))
        .route("/api/remote/pair/approve", post(remote_pair_approve_handler))
        .route("/api/remote/commands", post(remote_commands_handler))
        .route("/api/remote/status", get(remote_status_handler))
        .route(
            "/api/external-agents",
            get(list_external_agents_handler).post(create_external_agent_handler),
        )
        .route(
            "/api/external-agents/{id}",
            axum::routing::delete(delete_external_agent_handler),
        )
        .route(
            "/api/external-agents/{id}/prompt",
            post(acp_external_prompt_handler),
        )
        .route("/api/acp", post(acp_server_handler))
}
