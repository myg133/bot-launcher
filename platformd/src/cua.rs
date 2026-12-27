//! Computer-use control plane: run stop gate, app block/allow rules, step log,
//! and HTTP APIs (mirrors BotLauncher CUA safety/evidence surfaces).

mod common;
mod control;
mod http;
mod rules;
mod screenshots;
mod steps;

pub use common::{is_cua_tool, migrate};
pub use control::{
    acquire_foreground_lease, control_state, handle_visibility_handoff, note_automation_activity,
    pre_execute, requires_foreground_tool, wait_for_control, wait_for_user_idle,
};
pub use http::routes;
pub use rules::effective_rules;
pub use screenshots::{
    cleanup_screenshots, screenshot_cleanup_loop, screenshot_retention_secs,
};
pub use steps::{record_step, session_steps};
