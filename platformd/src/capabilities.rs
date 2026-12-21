//! PiBot-aligned capability storage and prompt assembly:
//! bots / groups / skills / memories / knowledge / routines / todos.

#![allow(unused_imports)]

mod bots;
mod channels;
mod common;
mod memories;
mod mcp;
mod migrations;
mod prompts;
mod routines;
mod skills;

pub use bots::{
    create_bot, create_group, delete_bot, delete_group, get_bot, get_group, list_bots, list_groups,
    update_bot, update_group, BotInput, BotRow, GroupInput, GroupRow,
};
pub use channels::{
    channels_for_session, create_channel, delete_channel, get_channel, get_channel_secret_hash,
    list_channels, set_channel_session, update_channel, ChannelInput, ChannelRow,
};
pub use memories::{
    add_memory, create_knowledge, delete_knowledge, delete_memory, get_knowledge, get_memory,
    list_knowledge, list_memories, project_memory_section_lines, search_memories,
    sync_project_memory_file, update_knowledge, update_memory, KnowledgeInput, KnowledgeRow,
    MemoryInput, MemoryRow, AGENTS_MEMORY_END, AGENTS_MEMORY_START,
};
pub use mcp::{
    create_mcp_server, delete_mcp_server, get_mcp_server, list_mcp_servers, update_mcp_server,
    McpServerInput, McpServerRow,
};
pub use migrations::migrate;
pub use prompts::{build_prompt, permission_overrides, PromptBuild, PromptSession};
pub use routines::{
    add_todo, create_routine, delete_routine, due_routines, get_routine, list_routine_runs,
    list_routines, list_todos, record_routine_run, schedule_next_routine, set_routine_enabled,
    update_routine, update_todo, RoutineInput, RoutineRow,
};
pub(crate) use routines::{next_run_for, next_run_for_timezone};
pub use skills::{
    approve_skill_proposal, create_skill, delete_skill, get_skill, list_skill_proposals,
    list_skills, parse_skill_front_matter, propose_skill, skill_import_from_content, update_skill,
    SkillInput, SkillRow,
};
