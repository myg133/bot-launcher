//! Computer-use control plane: run stop gate, app block/allow rules, step log,
//! and HTTP APIs (mirrors PiBot CUA safety/evidence surfaces).

#![allow(unused_imports)]

mod common;
mod control;
mod http;
mod rules;
mod screenshots;
mod steps;

pub use common::{is_cua_tool, migrate, AppRule};
pub use control::{
    acquire_foreground_lease, control_state, emergency_stop_all, get_confirmation,
    handle_visibility_handoff, note_automation_activity, pause_run, pre_execute,
    requires_foreground_tool, resolve_confirmation, resume_run, set_foreground_mode,
    wait_for_control, wait_for_user_idle, ControlState,
};
pub use http::routes;
pub use rules::{
    check_app_rules, delete_rule, effective_rules, env_allowed_apps, env_blocked_apps, list_rules,
    set_rule,
};
pub use screenshots::{
    cleanup_screenshots, screenshot_cleanup_loop, screenshot_retention_secs,
};
pub use steps::{list_steps, record_step, session_steps};
