//! Advanced tool execution dispatcher.

use super::*;

mod code_web;
mod collab;
mod connectors_data;
mod media_office;
mod memory_skills;
mod remote_acp;
mod workspace;

pub async fn execute_tool(
    def: &ToolDef,
    args: &Value,
    ctx: &ToolContext,
) -> Result<Value, Error> {
    let Some(obj) = args.as_object() else {
        return Err(crate::tools::tool_error(
            "INVALID_TOOL_ARGS",
            "工具参数必须是 JSON 对象",
            true,
        ));
    };
    match def.name.as_str() {
        "apply_patch" | "sandbox_adapters" | "python_run" | "js_run" | "background_recover" => workspace::execute(def, args, ctx, obj).await,
        "code_map" | "code_symbols" | "code_outline" | "code_navigate" | "browser_request" | "browser_upload" | "browser_download" | "browser_cookies" | "browser_new_tab" | "browser_switch_tab" | "computer_status" => code_web::execute(def, args, ctx, obj).await,
        "memory_link" | "memory_relations" | "memory_merge" | "memory_extract" | "memory_sync_project" | "skill_run" => memory_skills::execute(def, args, ctx, obj).await,
        "ask_bot" | "send_to_bot" | "read_bot_chats" | "group_plan" | "group_plan_status" | "group_pause" | "task_spawn" | "assign_task" | "task_status" | "task_message" | "task_cancel" => collab::execute(def, args, ctx, obj).await,
        "office_template" | "office_render_check" | "office_to_pdf" | "provider_list" | "usage_query" | "comfyui_workflow" | "media_job_status" | "attachment_store" | "attachments_list" | "attachment_read" => media_office::execute(def, args, ctx, obj).await,
        "auto_check_list" | "work_location_add" | "work_location_list" | "work_location_remove" | "folder_lock_acquire" | "folder_lock_release" | "folder_lock_status" | "calendar_list" | "calendar_add" | "calendar_delete" | "contacts_list" | "contacts_search" | "contacts_add" | "contacts_delete" | "connector_call" | "plugin_list" | "channel_send" => connectors_data::execute(def, args, ctx, obj).await,
        "remote_status" | "acp_status" | "chat_search" => remote_acp::execute(def, args, ctx, obj).await,
        other => Err(crate::tools::tool_error(
            "TOOL_NOT_REGISTERED",
            format!("平台未注册工具 {other}"),
            false,
        )),
    }
}
