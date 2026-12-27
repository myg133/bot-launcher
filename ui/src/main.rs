#![cfg_attr(all(target_os = "windows", not(test)), windows_subsystem = "windows")]

mod actions;
mod app;
mod chat;
mod color;
mod components;
mod graph;
mod helpers;
mod http;
mod hub;
mod hub_actions;
mod hub_audit;
mod hub_forms;
mod input;
mod ipc;
mod messages;
mod model;
mod pet;
mod quick;
mod run_helpers;
mod selectable_text;
mod settings;
mod theme;
mod types;
mod views;
mod window_helpers;
mod worker;
mod workspace;

use gpui::{
    actions, anchored, canvas, deferred, div, point, prelude::*, px, rgb, relative, size, Bounds,
    ClickEvent, Context, CursorStyle, Div, ElementId, Entity, FocusHandle, KeyBinding,
    MouseButton, MouseDownEvent, PathBuilder, Render, ResizeEdge, ScrollEvent, SharedString,
    Stateful, TitlebarOptions, Window, WindowBounds, WindowDecorations, WindowOptions,
};
use gpui_platform::application;
use input::TextInput;
use selectable_text::selectable_text;
use model::{
    EngineCapabilityInfo, Settings, SettingsPayload, ToolInfo, VisionPayload,
};
use serde_json::{json, Value};
use std::collections::{HashMap, HashSet};
use std::sync::mpsc::{self, Sender};
use std::time::Duration;
use worker::{Command, Event, Snapshot};

pub(crate) use components::*;
pub(crate) use graph::*;
pub(crate) use helpers::*;
pub(crate) use run_helpers::*;
pub(crate) use theme::*;
pub(crate) use types::*;
pub(crate) use window_helpers::*;

actions!(bot_launcher, [HideWindow, EmergencyStopComputer, CopySelection]);

struct Launcher {
    cmd_tx: Sender<Command>,
    pet_control_tx: mpsc::Sender<pet::PetControl>,
    snapshot: Snapshot,
    msg_input: Entity<TextInput>,
    question_input: Entity<TextInput>,
    rename_input: Entity<TextInput>,
    model_id_input: Entity<TextInput>,
    base_url_input: Entity<TextInput>,
    token_env_input: Entity<TextInput>,
    budget_input: Entity<TextInput>,
    heartbeat_input: Entity<TextInput>,
    lease_input: Entity<TextInput>,
    hotkey_input: Entity<TextInput>,
    width_input: Entity<TextInput>,
    height_input: Entity<TextInput>,
    quick_height_input: Entity<TextInput>,
    engine: String,
    sandbox_mode: String,
    ui_scale: f32,
    pet_enabled: bool,
    pet_synced: bool,
    pet_user_override: Option<bool>,
    show_advanced_settings: bool,
    show_all_tools: bool,
    show_category_permissions: bool,
    reload_settings_on_next_snapshot: bool,
    sandbox_network: bool,
    settings_loaded: bool,
    allowed_tools: Vec<String>,
    auto_approve_tools: Vec<String>,
    category_permissions: HashMap<String, String>,
    mcp_permission: String,
    security_preset: String,
    policy_touched: HashSet<String>,
    vision_enabled: bool,
    vision_auto_install: bool,
    vision_models: Vec<String>,
    vision_payload: Option<VisionPayload>,
    engines: Vec<EngineCapabilityInfo>,
    quick_mode: bool,
    hidden: bool,
    full_window_size: (f32, f32),
    quick_window_height: f32,
    full_origin: Option<(i32, i32)>,
    pending_window_placement: Option<WindowMode>,
    pending_minimize: bool,
    pending_activate: bool,
    quick_scroll: gpui::ScrollHandle,
    quick_auto_scroll: bool,
    _activation_subscription: gpui::Subscription,
    show_settings: bool,
    show_tasks: bool,
    renaming: bool,
    rename_id: Option<String>,
    session_menu: Option<SessionContextMenu>,
    provider_picker_open: bool,
    workspace_editor_open: bool,
    workspace_loaded_id: Option<String>,
    workspace_dir_input: Entity<TextInput>,
    workspace_location_path_input: Entity<TextInput>,
    workspace_location_label_input: Entity<TextInput>,
    workspace_read_only: bool,
    workspace_error: Option<String>,
    workspace_notice: Option<String>,
    window_active: bool,
    worker_window_state: (bool, bool),
    settings_error: Option<String>,
    settings_notice: Option<String>,
    action_error: Option<String>,
    pending_send: Option<String>,
    thinking_expanded: HashMap<String, bool>,
    tool_expanded: HashSet<String>,
    messages_scroll: gpui::ScrollHandle,
    messages_auto_scroll: bool,
    scroll_key: String,
    pending_resize: Option<(f32, f32)>,
    pending_scale: Option<f32>,
    pending_focus_input: bool,
    quick_activation_armed: bool,
    quick_window_active: bool,
    quick_activation_epoch: u64,
    quick_attention_key: String,
    quick_shown_at: std::time::Instant,
    show_hub: bool,
    show_hub_form: bool,
    hub_tab: HubTab,
    hub_data: Option<Value>,
    hub_extra: Option<Value>,
    hub_agent_scroll: gpui::ScrollHandle,
    hub_bot_roles: Option<Vec<BotRoleTemplate>>,
    hub_bot_role: Option<String>,
    hub_error: Option<String>,
    hub_notice: Option<String>,
    hub_title_input: Entity<TextInput>,
    hub_desc_input: Entity<TextInput>,
    hub_content_input: Entity<TextInput>,
    hub_extra_input: Entity<TextInput>,
    computer_rules: Option<Value>,
    computer_rule_app: Entity<TextInput>,
    provider_default_model_input: Entity<TextInput>,
    provider_token_env_input: Entity<TextInput>,
    provider_api_key_input: Entity<TextInput>,
    provider_price_in_input: Entity<TextInput>,
    provider_price_out_input: Entity<TextInput>,
    secret_edit_name: Option<String>,
    secret_edit_input: Entity<TextInput>,
    group_coordinator: Option<String>,
    group_members: Vec<String>,
    hub_bot_model: String,
    hub_bot_engine: String,
    hub_memory_category: String,
    hub_memory_scope: String,
    hub_knowledge_scope: String,
    hub_routine_timezone: String,
    hub_channel_kind: String,
    hub_channel_session: String,
    _focus_handle: FocusHandle,
}

impl Render for Launcher {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.apply_pending_window_state(window, cx);
        if self.quick_mode
            && !self.hidden
            && window.is_window_active()
            && self.quick_shown_at.elapsed() >= Duration::from_millis(250)
        {
            self.quick_window_active = true;
            self.quick_activation_armed = true;
        }
        if self.quick_mode {
            return self.render_quick(cx).into_any_element();
        }
        div()
            .relative()
            .flex()
            .flex_col()
            .size_full()
            .bg(rgb(BG))
            .text_color(rgb(TEXT))
            .font_family(FONT_UI)
            .key_context("Launcher")
            .track_focus(&self._focus_handle)
            .on_action(cx.listener(Self::on_submit_action))
            .on_action(cx.listener(Self::on_hide_action))
            .on_action(cx.listener(Self::on_copy_selection))
            .on_action(cx.listener(Self::on_emergency_stop_action))
            .child(self.render_title_bar(cx))
            .child(
                div()
                    .flex()
                    .flex_row()
                    .flex_1()
                    .min_h(px(0.))
                    .min_w(px(0.))
                    .w_full()
                    .child(self.render_sidebar(cx))
                    .child(if self.show_hub {
                        self.render_hub(cx)
                    } else if self.show_settings {
                        self.render_settings(cx)
                    } else if self.workspace_editor_open {
                        self.render_workspace_editor(cx)
                    } else if self.show_tasks {
                        self.render_tasks(cx)
                    } else {
                        self.render_chat(cx)
                    }),
            )
            .child(
                resize_handle("resize-top", ResizeEdge::Top, CursorStyle::ResizeUpDown)
                    .top(px(0.))
                    .left(px(10.))
                    .right(px(10.))
                    .h(px(5.)),
            )
            .child(
                resize_handle(
                    "resize-bottom",
                    ResizeEdge::Bottom,
                    CursorStyle::ResizeUpDown,
                )
                .bottom(px(0.))
                .left(px(10.))
                .right(px(10.))
                .h(px(5.)),
            )
            .child(
                resize_handle("resize-left", ResizeEdge::Left, CursorStyle::ResizeLeftRight)
                    .left(px(0.))
                    .top(px(10.))
                    .bottom(px(10.))
                    .w(px(5.)),
            )
            .child(
                resize_handle(
                    "resize-right",
                    ResizeEdge::Right,
                    CursorStyle::ResizeLeftRight,
                )
                .right(px(0.))
                .top(px(10.))
                .bottom(px(10.))
                .w(px(5.)),
            )
            .child(
                resize_handle(
                    "resize-top-left",
                    ResizeEdge::TopLeft,
                    CursorStyle::ResizeUpLeftDownRight,
                )
                .top(px(0.))
                .left(px(0.))
                .size(px(12.)),
            )
            .child(
                resize_handle(
                    "resize-top-right",
                    ResizeEdge::TopRight,
                    CursorStyle::ResizeUpRightDownLeft,
                )
                .top(px(0.))
                .right(px(0.))
                .size(px(12.)),
            )
            .child(
                resize_handle(
                    "resize-bottom-left",
                    ResizeEdge::BottomLeft,
                    CursorStyle::ResizeUpRightDownLeft,
                )
                .bottom(px(0.))
                .left(px(0.))
                .size(px(12.)),
            )
            .child(
                resize_handle(
                    "resize-bottom-right",
                    ResizeEdge::BottomRight,
                    CursorStyle::ResizeUpLeftDownRight,
                )
                .bottom(px(0.))
                .right(px(0.))
                .size(px(12.))
                .flex()
                .items_end()
                .justify_end()
                .child(
                    div()
                        .pr(px(2.))
                        .pb(px(1.))
                        .text_size(px(10.))
                        .line_height(px(10.))
                        .text_color(rgb(MUTED))
                        .child("◢"),
                ),
            )
            .into_any_element()
    }
}

impl gpui::Focusable for Launcher {
    fn focus_handle(&self, _: &gpui::App) -> FocusHandle {
        self._focus_handle.clone()
    }
}

fn run_example(initial: LaunchOptions, control_listener: ipc::ControlListener) {
    let width = match initial.mode {
        WindowMode::Quick => QUICK_WINDOW_W,
        WindowMode::Full => DEFAULT_FULL_WINDOW_W,
    };
    let height = match initial.mode {
        WindowMode::Quick => QUICK_WINDOW_H,
        WindowMode::Full => DEFAULT_FULL_WINDOW_H,
    };
    let resident = initial.resident;
    pet::prepare_xfce_desktop();
    let (event_tx, event_rx) = mpsc::channel();
    let pet_event_tx = event_tx.clone();
    let (pet_control_tx, pet_control_rx) = mpsc::channel();
    application().run(move |cx: &mut gpui::App| {
        cx.bind_keys(input::bind_input_keys());
        cx.bind_keys([
            KeyBinding::new("escape", HideWindow, None),
            KeyBinding::new("ctrl-alt-shift-escape", EmergencyStopComputer, None),
            KeyBinding::new("ctrl-c", CopySelection, None),
            KeyBinding::new("cmd-c", CopySelection, None),
        ]);

        let bounds = Bounds::centered(None, size(px(width), px(height)), cx);
        cx.open_window(
            WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(bounds)),
                titlebar: Some(TitlebarOptions {
                    title: Some("Bot Launcher".into()),
                    appears_transparent: true,
                    traffic_light_position: None,
                }),
                window_decorations: Some(WindowDecorations::Client),
                app_id: Some("bot-launcher-ui".into()),
                is_movable: true,
                is_resizable: true,
                focus: !resident,
                show: true,
                ..Default::default()
            },
            move |window, cx| {
                let launcher = cx.new(|cx| {
                    Launcher::new(
                        window,
                        initial,
                        control_listener,
                        event_tx,
                        event_rx,
                        pet_control_tx.clone(),
                        cx,
                    )
                });
                if !resident && !launcher.read(cx).show_settings {
                    let input = launcher.read(cx).msg_input.clone();
                    TextInput::focus(&input, window, cx);
                }
                launcher
            },
        )
        .detach_and_log_err(cx);
        pet::spawn_in_app(cx, pet_event_tx, pet_control_rx);
        if !resident {
            ipc::ensure_launcher_visible_on_start();
            cx.activate(true);
        }
    });
}

fn launch_args_for_control(
    action: ControlAction,
    session_id: Option<&str>,
) -> Option<Vec<String>> {
    let mut args = match action {
        ControlAction::ToggleQuick | ControlAction::ShowQuick => vec!["--quick".to_string()],
        ControlAction::NewQuick => vec!["--quick".to_string(), "--new-session".to_string()],
        ControlAction::ShowFull => vec!["--full".to_string()],
        ControlAction::ShowSettings => vec!["--settings".to_string()],
        ControlAction::ShowPet | ControlAction::TogglePet => vec!["--full".to_string()],
        ControlAction::HidePet | ControlAction::Hide | ControlAction::Quit => return None,
    };
    if action != ControlAction::NewQuick {
        if let Some(session) = session_id.filter(|value| !value.trim().is_empty()) {
            args.push("--session".to_string());
            args.push(session.to_string());
        }
    }
    Some(args)
}

#[cfg(target_os = "linux")]
fn linux_xim_server() -> Option<String> {
    let output = std::process::Command::new("xprop")
        .args(["-root", "XIM_SERVERS"])
        .output()
        .ok()?;
    let text = String::from_utf8_lossy(&output.stdout);
    let start = text.find("@server=")?;
    let value = text[start + "@server=".len()..]
        .chars()
        .take_while(|ch| !matches!(ch, '"' | ',' | ' ' | '\t' | '\r' | '\n'))
        .collect::<String>();
    (!value.is_empty()).then_some(value)
}

#[cfg(target_os = "linux")]
fn ensure_linux_xim_env() {
    if std::env::var_os("XMODIFIERS")
        .map(|value| !value.is_empty())
        .unwrap_or(false)
    {
        return;
    }
    if let Some(value) = linux_xim_server() {
        std::env::set_var("XMODIFIERS", format!("@im={value}"));
    }
}

#[cfg(target_os = "linux")]
fn apply_linux_xim_env(command: &mut std::process::Command) {
    if command
        .get_envs()
        .any(|(key, value)| key == "XMODIFIERS" && value.is_some())
        || std::env::var_os("XMODIFIERS")
            .map(|value| !value.is_empty())
            .unwrap_or(false)
    {
        return;
    }
    if let Some(value) = linux_xim_server() {
        command.env("XMODIFIERS", format!("@im={value}"));
    }
}

fn run_toggle_command(args: &[String]) -> i32 {
    let action = args
        .iter()
        .position(|arg| arg == "--toggle")
        .and_then(|position| args.get(position + 1))
        .map(String::as_str)
        .filter(|value| !value.starts_with("--") && !value.trim().is_empty())
        .unwrap_or("toggle-quick");
    let session = args
        .iter()
        .position(|arg| arg == "--session")
        .and_then(|position| args.get(position + 1))
        .cloned();
    let request = match ipc::control_request(action, session) {
        Ok(request) => request,
        Err(error) => {
            eprintln!("bot-launcher-ui: {error}");
            return 1;
        }
    };
    if ipc::send_control(&request).is_ok() {
        return 0;
    }
    let Some(initial_args) = launch_args_for_control(request.action, request.session_id.as_deref())
    else {
        return 0;
    };
    let exe = match std::env::current_exe() {
        Ok(exe) => exe,
        Err(error) => {
            eprintln!("bot-launcher-ui: 无法定位自身可执行文件: {error}");
            return 1;
        }
    };
    let mut command = std::process::Command::new(exe);
    command
        .args(&initial_args)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null());
    #[cfg(target_os = "linux")]
    apply_linux_xim_env(&mut command);
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        command.creation_flags(0x0800_0000);
    }
    match command.spawn() {
        Ok(_) => 0,
        Err(error) => {
            eprintln!("bot-launcher-ui: 启动界面失败: {error}");
            1
        }
    }
}

fn parse_launch_options() -> LaunchOptions {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let mut options = LaunchOptions::default();
    let mut index = 0;
    while index < args.len() {
        match args[index].as_str() {
            "--quick" => options.mode = WindowMode::Quick,
            "--full" => options.mode = WindowMode::Full,
            "--resident" => options.resident = true,
            "--settings" => {
                options.mode = WindowMode::Full;
                options.show_settings = true;
            }
            "--new-session" => options.new_session = true,
            "--session" => {
                if let Some(session) = args.get(index + 1) {
                    options.session_id = Some(session.clone());
                    index += 1;
                }
            }
            _ => {}
        }
        index += 1;
    }
    options
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.iter().any(|arg| arg == "--toggle") {
        std::process::exit(run_toggle_command(&args));
    }
    if let Some(position) = args.iter().position(|arg| arg == "--ctl") {
        let action = args
            .get(position + 1)
            .map(String::as_str)
            .unwrap_or("toggle-quick");
        let session = args
            .iter()
            .position(|arg| arg == "--session")
            .and_then(|index| args.get(index + 1))
            .cloned();
        let status = match ipc::control_request(action, session) {
            Ok(request) => match ipc::send_control(&request) {
                Ok(()) => 0,
                Err(error) => {
                    eprintln!("bot-launcher-ui: {error}");
                    1
                }
            },
            Err(error) => {
                eprintln!("bot-launcher-ui: {error}");
                1
            }
        };
        std::process::exit(status);
    }
    #[cfg(target_os = "linux")]
    ensure_linux_xim_env();
    let options = parse_launch_options();
    match ipc::claim_control_listener() {
        Ok(Some(listener)) => run_example(options, listener),
        Ok(None) => {
            if options.resident {
                std::process::exit(0);
            }
            let action = if options.show_settings {
                "show-settings"
            } else if options.new_session {
                "new-quick"
            } else if options.mode == WindowMode::Quick {
                "show-quick"
            } else {
                "show-full"
            };
            let request = match ipc::control_request(action, options.session_id) {
                Ok(request) => request,
                Err(error) => {
                    eprintln!("bot-launcher-ui: {error}");
                    std::process::exit(1);
                }
            };
            if let Err(error) = ipc::send_control(&request) {
                eprintln!("bot-launcher-ui: {error}");
                std::process::exit(1);
            }
        }
        Err(error) => {
            eprintln!("bot-launcher-ui: {error}");
            std::process::exit(1);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn auto_scroll_follow_requires_bottom_near_edge() {
        assert!(crate::app::scroll_is_at_bottom(0.0, 0.0));
        assert!(!crate::app::scroll_is_at_bottom(-200.0, 1000.0));
        assert!(crate::app::scroll_is_at_bottom(-995.0, 1000.0));
        assert!(crate::app::scroll_is_at_bottom(-1200.0, 1000.0));
    }

    #[test]
    fn toggle_control_maps_to_initial_window_args() {
        assert_eq!(
            launch_args_for_control(ControlAction::ToggleQuick, None),
            Some(vec!["--quick".to_string()])
        );
        assert_eq!(
            launch_args_for_control(ControlAction::ShowQuick, Some("s1")),
            Some(vec!["--quick".to_string(), "--session".to_string(), "s1".to_string()])
        );
        assert_eq!(
            launch_args_for_control(ControlAction::NewQuick, Some("s1")),
            Some(vec!["--quick".to_string(), "--new-session".to_string()])
        );
        assert_eq!(
            launch_args_for_control(ControlAction::ShowFull, None),
            Some(vec!["--full".to_string()])
        );
        assert_eq!(
            launch_args_for_control(ControlAction::ShowSettings, Some("s1")),
            Some(vec![
                "--settings".to_string(),
                "--session".to_string(),
                "s1".to_string()
            ])
        );
        assert_eq!(
            launch_args_for_control(ControlAction::ShowPet, None),
            Some(vec!["--full".to_string()])
        );
        assert_eq!(
            launch_args_for_control(ControlAction::HidePet, None),
            None
        );
        assert_eq!(launch_args_for_control(ControlAction::Hide, None), None);
        assert_eq!(launch_args_for_control(ControlAction::Quit, None), None);
    }

    #[test]
    fn streaming_text_decodes_complete_and_partial_json() {
        assert_eq!(
            streaming_text(r#"{"text":"你好，世界"}"#).as_deref(),
            Some("你好，世界")
        );
        assert_eq!(streaming_text(r#"{"text":"你好"#).as_deref(), Some("你好"));
        assert_eq!(
            streaming_text(r#"{"summary":"摘要"#).as_deref(),
            Some("摘要")
        );
        assert_eq!(
            streaming_text(r#"{"text":"第一行\n第二行"#).as_deref(),
            Some("第一行\n第二行")
        );
        assert_eq!(
            streaming_text(r#"{"text":"\u4f60\u597d"#).as_deref(),
            Some("你好")
        );
        assert_eq!(streaming_text("plain text").as_deref(), Some("plain text"));
        assert_eq!(
            streaming_text(r#"{"text":"x","extra":1}"#).as_deref(),
            Some("x")
        );
        assert_eq!(streaming_text(r#"{"extra":1}"#), None);
        assert_eq!(streaming_text("   "), None);
    }

    #[test]
    fn structured_extra_only_keeps_non_answer_fields() {
        let output = json!({"text": "hello", "summary": "hi", "extra": {"a": 1}});
        assert_eq!(
            structured_extra(&output),
            Some(json!({"extra": {"a": 1}}))
        );
        assert_eq!(structured_extra(&json!({"text": "hello"})), None);
        assert_eq!(structured_extra(&json!("hello")), None);
        assert_eq!(structured_extra(&json!([1, 2])), Some(json!([1, 2])));
    }

    #[test]
    fn mcp_args_and_env_accept_simple_formats_and_validate() {
        assert_eq!(
            parse_mcp_args("-y\n@modelcontextprotocol/server").unwrap(),
            json!(["-y", "@modelcontextprotocol/server"])
        );
        assert_eq!(parse_mcp_args(" \n ").unwrap(), json!([]));
        assert_eq!(parse_mcp_args(r#"["a","b"]"#).unwrap(), json!(["a", "b"]));
        assert!(parse_mcp_args("[1]").is_err());
        assert_eq!(
            parse_mcp_env("A=1; B=two=three").unwrap(),
            json!({"A": "1", "B": "two=three"})
        );
        assert_eq!(
            parse_mcp_env("A=1\nB=2").unwrap(),
            json!({"A": "1", "B": "2"})
        );
        assert_eq!(parse_mcp_env(r#"{"A":"1"}"#).unwrap(), json!({"A": "1"}));
        assert!(parse_mcp_env("BROKEN").is_err());
        assert!(parse_mcp_env("A=1;A=2").is_err());
    }

    #[test]
    fn display_values_are_readable() {
        assert_eq!(value_display_text(&json!({"total": 0.5})), "total: 0.5");
        assert_eq!(value_display_text(&json!(["a", "b"])), "a、b");
    }

    #[test]
    fn engine_capabilities_parse_for_bot_and_agent_views() {
        let engines = model::parse_engine_capabilities(&json!({
            "engines": [
                {"name": "fake", "available": true, "version": "test"},
                {
                    "name": "pi",
                    "available": true,
                    "version": "1.10.0",
                    "parser": "pi",
                    "modelSource": "engine",
                    "source": "config",
                    "executable": "/usr/bin/pi",
                    "supportsAttachments": true,
                    "supportsMcp": true
                },
                {
                    "name": "missing-cli",
                    "available": false,
                    "unavailableReason": "未找到命令"
                }
            ]
        }));
        assert_eq!(engines.len(), 2);
        assert_eq!(engines[0].name, "pi");
        assert!(engines[0].available);
        assert_eq!(engines[0].version.as_deref(), Some("1.10.0"));
        assert_eq!(engines[0].parser.as_deref(), Some("pi"));
        assert_eq!(engines[0].model_source.as_deref(), Some("engine"));
        assert_eq!(engines[0].source.as_deref(), Some("config"));
        assert_eq!(engines[0].executable.as_deref(), Some("/usr/bin/pi"));
        assert_eq!(engines[0].supports_attachments, Some(true));
        assert_eq!(engines[0].supports_mcp, Some(true));
        assert_eq!(engines[1].name, "missing-cli");
        assert!(!engines[1].available);
        assert_eq!(
            engines[1].unavailable_reason.as_deref(),
            Some("未找到命令")
        );
    }

    #[test]
    fn parses_builtin_role_templates_for_picker() {
        let value = json!({
            "roles": [
                {
                    "id": "coder",
                    "name": "代码工程师",
                    "description": "编写、审查和调试代码",
                    "category": "coding",
                    "thinkingLevel": "high",
                    "avatarColor": "indigo",
                    "systemPrompt": "你是资深软件工程师。",
                    "quickPrompts": ["帮我审查代码", "修一个 bug"]
                },
                {"id": "", "name": "无效模板"},
                {"id": "general", "name": "", "avatarColor": "blue"}
            ]
        });
        let roles = parse_bot_roles(&value);
        assert_eq!(roles.len(), 2);
        assert_eq!(roles[0].id, "coder");
        assert_eq!(roles[0].name, "代码工程师");
        assert_eq!(roles[0].category, "coding");
        assert_eq!(roles[0].thinking_level, "high");
        assert_eq!(roles[0].avatar_color, "indigo");
        assert_eq!(roles[0].system_prompt, "你是资深软件工程师。");
        assert_eq!(
            roles[0].quick_prompts,
            vec!["帮我审查代码".to_string(), "修一个 bug".to_string()]
        );
        assert_eq!(roles[1].id, "general");
        assert_eq!(roles[1].name, "general");
        assert!(parse_bot_roles(&json!({})).is_empty());
        assert_eq!(role_color("indigo"), 0x6366f1);
        assert_eq!(role_color("#ff8800"), 0xff8800);
        assert_eq!(role_color("unknown"), 0x5b8ff9);
    }

    #[test]
    fn friendly_hub_choices_parse_models_and_bots() {
        let bots = json!({
            "bots": [
                {"id": "pi", "name": "Bot"},
                {"id": "old", "name": "旧 Bot", "archived": true},
                {"id": "empty-name", "name": ""}
            ]
        });
        assert_eq!(
            bot_choices(Some(&bots)),
            vec![
                ("pi".to_string(), "Bot".to_string()),
                ("empty-name".to_string(), "empty-name".to_string())
            ]
        );
        let models = json!({
            "providers": [
                {"providerName": "本地 Provider", "enabled": true, "models": ["m1", "m2"], "defaultModel": "m2"},
                {"providerName": "停用 Provider", "enabled": false, "models": ["m3"]},
                {"providerName": "", "enabled": true, "models": ["m4"]}
            ]
        });
        assert_eq!(
            model_choices(Some(&models)),
            vec![
                ("m1".to_string(), "本地 Provider · m1".to_string()),
                ("m2".to_string(), "本地 Provider · m2".to_string()),
                ("m4".to_string(), "m4".to_string())
            ]
        );
        assert_eq!(expand_home_path("/tmp/skill"), "/tmp/skill");
        assert_eq!(
            expand_home_path_with_home("~/skill", Some("/home/pi/")),
            "/home/pi/skill"
        );
        assert_eq!(
            expand_home_path_with_home(r"~\skill", Some(r"C:\Users\pi")),
            r"C:\Users\pi\skill"
        );
        assert_eq!(expand_home_path_with_home("~", Some("/home/pi")), "/home/pi");
        assert_eq!(expand_home_path_with_home("~", None), "~");
    }

    #[test]
    fn dependency_graph_layout_orders_layers_and_detects_cycles() {
        let plan = json!({
            "dependencyGraph": {
                "nodes": [
                    {"id":"root","title":"根任务","status":"completed","assigneeBotId":"pi","inCycle":false,"missingDependencies":[]},
                    {"id":"left","title":"左","status":"running","assigneeBotId":null,"inCycle":false,"missingDependencies":[]},
                    {"id":"right","title":"右","status":"pending","inCycle":false,"missingDependencies":[]},
                    {"id":"join","title":"汇总","status":"pending","inCycle":false,"missingDependencies":[]}
                ],
                "edges": [
                    {"from":"root","to":"left"},
                    {"from":"root","to":"right"},
                    {"from":"left","to":"join"},
                    {"from":"right","to":"join"}
                ],
                "layers": [["root"],["left","right"],["join"]],
                "hasCycle": false,
                "hasMissingDependencies": false
            }
        });
        let layout = layout_dependency_graph(plan.get("dependencyGraph").unwrap())
            .expect("dependency graph layout");
        assert_eq!(layout.nodes.len(), 4);
        assert_eq!(layout.edges.len(), 4);
        assert!(!layout.has_cycle);
        assert!(!layout.has_missing);
        let root = layout.nodes.iter().find(|node| node.id == "root").unwrap();
        let left = layout.nodes.iter().find(|node| node.id == "left").unwrap();
        let right = layout.nodes.iter().find(|node| node.id == "right").unwrap();
        let join = layout.nodes.iter().find(|node| node.id == "join").unwrap();
        assert!(left.x > root.x);
        assert!(join.x > left.x);
        assert_eq!(left.x, right.x);
        assert!(join.y > left.y);
        assert!(layout.width > layout.node_w * 2.0);
        assert!(layout.node_w <= PLAN_GRAPH_MAX_NODE_W);
        assert!(layout.node_w >= PLAN_GRAPH_MIN_NODE_W);
        assert_eq!(layout.edges[0].x1, root.x + layout.node_w);
        assert_eq!(layout.edges[0].color, SUCCESS);

        let cycle_plan = json!({
            "dependencyGraph": {
                "nodes": [
                    {"id":"a","title":"A","status":"pending","inCycle":true,"missingDependencies":["ghost"]},
                    {"id":"b","title":"B","status":"pending","inCycle":true,"missingDependencies":[]}
                ],
                "edges": [{"from":"a","to":"b"},{"from":"b","to":"a"}],
                "layers": [["a","b"]],
                "hasCycle": true,
                "hasMissingDependencies": true
            }
        });
        let cycle =
            layout_dependency_graph(cycle_plan.get("dependencyGraph").unwrap()).expect("cycle layout");
        assert!(cycle.has_cycle);
        assert!(cycle.has_missing);
        assert!(cycle.nodes.iter().all(|node| node.in_cycle));
        assert!(cycle.edges.iter().all(|edge| edge.color == DANGER));
        let workflow_graph = json!({
            "nodes": [
                {"id":"wf-step-0","title":"one","status":"waiting_approval","approvalRequired":true,"layer":0}
            ],
            "edges": [],
            "layers": [["wf-step-0"]],
            "hasCycle": false,
            "hasMissingDependencies": false
        });
        let workflow_layout = layout_dependency_graph(&workflow_graph).unwrap();
        assert_eq!(workflow_layout.nodes.len(), 1);
        assert!(workflow_layout.nodes[0].approval_required);
        assert_eq!(workflow_layout.nodes[0].status, "waiting_approval");
        assert_eq!(
            plan_graph_status_label(&workflow_layout.nodes[0].status),
            "待审批"
        );
        assert_eq!(
            plan_graph_node_color(&workflow_layout.nodes[0].status),
            ACCENT
        );
        assert!(layout_dependency_graph(&json!({"nodes": []})).is_none());
    }

    #[test]
    fn parses_run_trace_events_and_labels() {
        let detail = model::parse_session_detail(&json!({
            "session": {"id": "sess_trace", "title": "trace", "kind": "chat"},
            "messages": [
                {
                    "id": "m1",
                    "role": "assistant",
                    "text": "done",
                    "thinkingText": "先思考",
                    "runId": "run_trace",
                    "events": [
                        {
                            "kind": "tool",
                            "status": "completed",
                            "toolName": "get_time",
                            "args": {"timezone": "UTC"}
                        }
                    ]
                }
            ],
            "tasks": [
                {"id": "task_1", "title": "子任务", "status": "running", "parentSessionId": "sess_trace"}
            ],
            "plans": [
                {"id": "plan_1", "title": "协作计划", "status": "draft", "tasks": []}
            ],
            "latestRun": {
                "runId": "run_trace",
                "status": "running",
                "provisionalText": "",
                "thinkingText": "先思考",
                "events": [
                    {
                        "kind": "tool",
                        "status": "approval_required",
                        "toolName": "write_note",
                        "args": {"title": "t"},
                        "error": {"code": "APPROVAL_REQUIRED", "message": "需要批准"}
                    },
                    {
                        "kind": "thinking",
                        "status": "running",
                        "text": "模型正在思考并生成回答…"
                    }
                ]
            }
        }));
        let run = detail.latest_run.expect("latest run");
        assert_eq!(run.thinking_text, "先思考");
        assert_eq!(detail.messages[0].thinking_text, "先思考");
        assert_eq!(detail.messages[0].events.len(), 1);
        assert_eq!(detail.messages[0].events[0].tool_name.as_deref(), Some("get_time"));
        assert_eq!(detail.tasks.len(), 1);
        assert_eq!(detail.tasks[0]["status"], "running");
        assert_eq!(detail.plans.len(), 1);
        assert_eq!(detail.plans[0]["status"], "draft");
        assert_eq!(run.events.len(), 2);
        assert_eq!(run.events[0].tool_name.as_deref(), Some("write_note"));
        assert_eq!(run.events[0].status, "approval_required");
        assert_eq!(run.events[1].kind, "thinking");
        assert_eq!(model::run_event_status_label("approval_required"), "等待审批");
        assert_eq!(
            trace_value_preview(run.events[0].args.as_ref().unwrap()),
            "{\"title\":\"t\"}"
        );
    }

    #[test]
    fn parses_security_presets_and_policy_fields() {
        let payload = model::parse_settings_payload(&json!({
            "settings": {
                "runtime": {},
                "policy": {
                    "securityPreset": "standard",
                    "allowedTools": ["get_time", "write_file"],
                    "autoApproveTools": [],
                    "categoryPermissions": {"write": "never"},
                    "mcpPermission": "ask"
                },
                "ui": {}
            },
            "availableTools": [{"name": "get_time", "title": "读取时间", "description": "d", "mutating": false}],
            "securityPresets": [{
                "id": "standard",
                "label": "标准（推荐）",
                "description": "desc",
                "risk": "中",
                "allowedCount": 130,
                "autoCount": 0,
                "mcpPermission": "ask",
                "recommended": true
            }]
        }));
        assert_eq!(payload.security_presets.len(), 1);
        let preset = &payload.security_presets[0];
        assert_eq!(preset.id, "standard");
        assert_eq!(preset.allowed_count, 130);
        assert_eq!(preset.auto_count, 0);
        assert_eq!(preset.mcp_permission, "ask");
        assert!(preset.recommended);
        let settings = model::parse_settings(&payload.settings).expect("settings");
        assert_eq!(settings.policy.security_preset, "standard");
        assert_eq!(
            settings.policy.category_permissions.get("write").map(String::as_str),
            Some("never")
        );
        assert_eq!(settings.policy.mcp_permission, "ask");
        assert_eq!(
            settings.policy.allowed_tools,
            vec!["get_time".to_string(), "write_file".to_string()]
        );
    }

    #[test]
    fn url_encode_segment_escapes_reserved_characters() {
        assert_eq!(url_encode_segment("firefox"), "firefox");
        assert_eq!(url_encode_segment("org.gnome.Terminal"), "org.gnome.Terminal");
        assert_eq!(url_encode_segment("a b/c"), "a%20b%2Fc");
        assert_eq!(url_encode_segment("a?b#c"), "a%3Fb%23c");
    }

    #[test]
    fn mcp_and_category_permission_controls_validate_modes() {
        let mut mcp = "never".to_string();
        assert!(apply_mcp_permission(&mut mcp, "ask"));
        assert_eq!(mcp, "ask");
        assert!(!apply_mcp_permission(&mut mcp, "bogus"));
        assert_eq!(mcp, "ask");
        let mut categories = HashMap::new();
        assert!(apply_category_permission(&mut categories, "write", "always"));
        assert_eq!(categories.get("write").map(String::as_str), Some("always"));
        assert!(apply_category_permission(&mut categories, "write", "ask"));
        assert_eq!(categories.get("write").map(String::as_str), Some("ask"));
        assert!(apply_category_permission(&mut categories, "write", "inherit"));
        assert!(!categories.contains_key("write"));
        assert!(!apply_category_permission(&mut categories, "bogus", "never"));
        assert!(!apply_category_permission(&mut categories, "read", "maybe"));
    }

    #[test]
    fn chip_labels_and_tool_policy_are_tri_state() {
        assert_eq!(chip_label(false, "展开全部工具"), "展开全部工具");
        assert_eq!(chip_label(true, "自动批准"), "✓ 自动批准");
        assert!(!chip_label(false, "拒绝").contains('○'));

        let mut allowed = vec!["get_time".to_string()];
        let mut auto = Vec::new();
        assert!(apply_tool_policy(&mut allowed, &mut auto, "get_time", "auto"));
        assert!(allowed.contains(&"get_time".to_string()));
        assert!(auto.contains(&"get_time".to_string()));
        assert!(apply_tool_policy(&mut allowed, &mut auto, "get_time", "allow"));
        assert!(allowed.contains(&"get_time".to_string()));
        assert!(!auto.contains(&"get_time".to_string()));
        assert!(apply_tool_policy(&mut allowed, &mut auto, "get_time", "deny"));
        assert!(!allowed.contains(&"get_time".to_string()));
        assert!(!auto.contains(&"get_time".to_string()));
        assert!(!apply_tool_policy(&mut allowed, &mut auto, "get_time", "unknown"));
    }

    #[test]
    fn parses_computer_control_state_and_steps() {
        let detail = model::parse_session_detail(&json!({
            "session": {"id": "sess_cua", "title": "cua"},
            "messages": [],
            "latestRun": {
                "runId": "run_cua",
                "status": "running",
                "computerStopped": true,
                "computerPaused": true,
                "computerActivityState": "activity",
                "computerForegroundMode": "allow_run",
                "computerConfirmation": {"id": "cconf_1", "tool": "pointer", "action": "click"},
                "userQuestion": {"id": "uq_1", "prompt": "请选择环境", "options": []},
                "events": [
                    {
                        "kind": "tool",
                        "status": "completed",
                        "toolName": "screenshot",
                        "args": {"path": "shot.png"}
                    }
                ]
            },
            "computerSteps": [
                {
                    "id": "cstep_1",
                    "tool": "screenshot",
                    "action": "display",
                    "status": "ok",
                    "screenshotPath": "shot.png",
                    "durationMs": 12
                }
            ]
        }));
        assert!(detail.latest_run.as_ref().unwrap().computer_stopped);
        assert!(detail.latest_run.as_ref().unwrap().computer_paused);
        assert_eq!(
            detail.latest_run.as_ref().unwrap().computer_activity_state.as_deref(),
            Some("activity")
        );
        assert!(detail.latest_run.as_ref().unwrap().computer_confirmation.is_some());
        assert!(detail.latest_run.as_ref().unwrap().user_question.is_some());
        assert_eq!(detail.computer_steps.len(), 1);
        assert_eq!(detail.computer_steps[0]["screenshotPath"], "shot.png");
        assert!(is_computer_tool_name("pointer"));
        assert!(is_computer_tool_name("list_apps"));
        assert!(is_computer_tool_name("screen_detect"));
        assert!(!is_computer_tool_name("read_file"));
        let running = model::parse_session_detail(&json!({
            "session": {"id": "sess_run", "title": "run"},
            "messages": [],
            "latestRun": {"runId": "run_1", "status": "running"}
        }));
        assert!(!running.latest_run.as_ref().unwrap().computer_stopped);
        assert!(!running.latest_run.as_ref().unwrap().computer_paused);
        assert!(running.latest_run.as_ref().unwrap().computer_confirmation.is_none());
        assert!(running.computer_steps.is_empty());
    }

    #[test]
    fn parses_session_work_locations_and_skips_invalid_entries() {
        let detail = model::parse_session_detail(&json!({
            "session": {
                "id": "sess_ws",
                "title": "workspace",
                "workdir": "/home/user/project"
            },
            "messages": [],
            "workLocations": [
                {"id": "wloc_1", "path": "/tmp/readonly", "label": "参考", "readOnly": true},
                {"id": "wloc_2", "path": "/tmp/writable", "label": "", "readOnly": false},
                {"id": "", "path": "/tmp/ignored", "label": "bad"},
                {"id": "wloc_3", "path": "", "label": "bad"}
            ]
        }));
        assert_eq!(detail.workdir.as_deref(), Some("/home/user/project"));
        assert_eq!(detail.work_locations.len(), 2);
        assert_eq!(detail.work_locations[0].id, "wloc_1");
        assert_eq!(detail.work_locations[0].label, "参考");
        assert!(detail.work_locations[0].read_only);
        assert_eq!(detail.work_locations[1].id, "wloc_2");
        assert!(!detail.work_locations[1].read_only);
    }

    #[test]
    fn models_hub_tab_is_separate_from_agent() {
        assert_eq!(HubTab::Models.label(), "模型");
        assert_eq!(HubTab::Models.path(), "/api/agent-providers");
        assert_eq!(HubTab::Models.list_key(), "providers");
        assert!(HubTab::all().contains(&HubTab::Models));
        assert!(HubTab::all().contains(&HubTab::Agent));
    }

    #[test]
    fn provider_form_helpers_parse_models_prices_and_secret_names() {
        assert_eq!(
            split_model_list("gpt-4.1-mini, gpt-4.1\n deepseek-chat; gpt-4.1-mini "),
            vec![
                "gpt-4.1-mini".to_string(),
                "gpt-4.1".to_string(),
                "deepseek-chat".to_string()
            ]
        );
        assert_eq!(parse_price("输入价格", "".into()), Ok(0));
        assert_eq!(parse_price("输入价格", "1500".into()), Ok(1500));
        assert!(parse_price("输入价格", "-1".into()).is_err());
        assert!(parse_price("输入价格", "abc".into()).is_err());
        assert_eq!(default_provider_secret_name("TokenPlan 1"), "PROVIDER_TOKENPLAN_1");
        assert_eq!(default_provider_secret_name("  "), "PROVIDER_API_KEY");
        assert!(valid_secret_name("DEEPSEEK_API_KEY"));
        assert!(valid_secret_name("openai.key-1"));
        assert!(!valid_secret_name(""));
        assert!(!valid_secret_name("bad name"));
        assert!(!valid_secret_name("bad/name"));
        let presets = provider_form_presets();
        assert!(presets.iter().any(|(label, kind, base, token)| {
            *label == "DeepSeek"
                && *kind == "openai"
                && base.contains("api.deepseek.com")
                && *token == "DEEPSEEK_API_KEY"
        }));
        assert!(presets.iter().any(|(_, kind, _, _)| *kind == "anthropic"));
    }

    #[test]
    fn compact_quick_status_and_tool_rows() {
        let mut snapshot = Snapshot::default();
        assert_eq!(quick_status(&snapshot).0, DANGER);
        assert_eq!(quick_status(&snapshot).1, "守护进程离线");
        snapshot.online = true;
        assert_eq!(quick_status(&snapshot), (SUCCESS, "快捷对话".to_string()));
        let mut run = model::RunView {
            status: "running".into(),
            ..Default::default()
        };
        snapshot.detail = Some(model::SessionDetail {
            latest_run: Some(run.clone()),
            ..Default::default()
        });
        assert_eq!(
            quick_status(&snapshot),
            (ACCENT, "快捷对话 · 运行中".to_string())
        );
        run.provisional_text = "半段".into();
        snapshot.detail.as_mut().unwrap().latest_run = Some(run.clone());
        assert_eq!(
            quick_status(&snapshot),
            (ACCENT, "快捷对话 · 生成中".to_string())
        );
        run.events.push(model::RunEventView {
            kind: "tool".into(),
            status: "running".into(),
            tool_name: Some("run_command".into()),
            ..Default::default()
        });
        snapshot.detail.as_mut().unwrap().latest_run = Some(run.clone());
        assert_eq!(
            quick_status(&snapshot),
            (ACCENT, "快捷对话 · 执行 run_command".to_string())
        );
        run.computer_paused = true;
        snapshot.detail.as_mut().unwrap().latest_run = Some(run);
        assert_eq!(
            quick_status(&snapshot),
            (ACCENT, "快捷对话 · 电脑已暂停".to_string())
        );
        let failed = model::RunEventView {
            kind: "tool".into(),
            status: "failed".into(),
            tool_name: Some("keys".into()),
            args: Some(json!({"key": "alt+F2"})),
            result: Some(json!({"ok": false})),
            error: Some(json!({"code": "DENIED", "message": "用户拒绝"})),
            ..Default::default()
        };
        let (detail, is_error) = compact_tool_detail(&failed);
        assert!(is_error);
        assert!(detail.starts_with("错误: "));
        assert!(detail.contains("用户拒绝"));
        let completed = model::RunEventView {
            status: "completed".into(),
            tool_name: Some("get_time".into()),
            result: Some(json!({"text": "12:30"})),
            ..Default::default()
        };
        assert_eq!(
            compact_tool_detail(&completed),
            ("12:30".to_string(), false)
        );
        let command = model::RunEventView {
            status: "completed".into(),
            tool_name: Some("run_command".into()),
            args: Some(json!({"command": "ls -la /home/myg133/Applications"})),
            result: Some(json!({"stdout": "GitHalo", "exitCode": 0})),
            ..Default::default()
        };
        let (detail, is_error) = compact_tool_detail(&command);
        assert!(!is_error);
        assert!(detail.starts_with("ls -la /home/myg133/Applications"));
    }

    #[test]
    fn pet_setting_defaults_enabled_and_parses_disabled() {
        let defaults = model::parse_settings(&json!({})).expect("default settings");
        assert!(defaults.ui.pet_enabled);
        assert_eq!(defaults.ui.quick_height, 500);
        let disabled = model::parse_settings(&json!({"ui": {"petEnabled": false}}))
            .expect("disabled pet settings");
        assert!(!disabled.ui.pet_enabled);
        let custom = model::parse_settings(&json!({"ui": {"quickHeight": 680}}))
            .expect("custom quick height");
        assert_eq!(custom.ui.quick_height, 680);
    }

    #[test]
    fn sensitive_settings_patch_detection() {
        assert!(patch_touches_sensitive(&json!({
            "reason": "off",
            "patch": {"sandbox": {"network": true}}
        })));
        assert!(patch_touches_sensitive(&json!({
            "reason": "policy",
            "patch": {"policy": {"allowedTools": ["run_command"]}}
        })));
        assert!(patch_touches_sensitive(&json!({
            "reason": "model",
            "patch": {"runtime": {"baseUrl": "http://127.0.0.1:9999"}}
        })));
        assert!(!patch_touches_sensitive(&json!({
            "reason": "width",
            "patch": {"runtime": {"budgetSeconds": 300}, "ui": {"width": 800}}
        })));
        assert!(!patch_touches_sensitive(&json!({
            "reason": "empty sections",
            "patch": {"policy": {}, "sandbox": {}}
        })));
    }
}
