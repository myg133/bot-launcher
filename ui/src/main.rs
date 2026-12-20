mod http;
mod input;
mod model;
mod worker;

use gpui::{
    actions, canvas, div, point, prelude::*, px, rgb, relative, size, Bounds, ClickEvent, Context,
    CursorStyle, Div, ElementId, Entity, FocusHandle, KeyBinding, MouseButton, PathBuilder, Render,
    ResizeEdge, SharedString, Stateful, TitlebarOptions, Window, WindowBounds, WindowDecorations,
    WindowOptions,
};
use gpui_platform::application;
use input::TextInput;
use model::{
    Settings, SettingsPayload, ToolInfo, VisionPayload,
};
use serde_json::{json, Value};
use std::collections::{HashMap, HashSet};
use std::sync::mpsc::{self, Sender};
use std::time::Duration;
use worker::{Command, Event, Snapshot};

actions!(pibot_launcher, [HideWindow, EmergencyStopComputer]);

const BG: u32 = 0x11151c;
const PANEL: u32 = 0x171c26;
const SIDEBAR: u32 = 0x141922;
const INPUT_BG: u32 = 0x0f141c;
const CARD: u32 = 0x161d28;
const BORDER: u32 = 0x2a3242;
const TEXT: u32 = 0xe7edf5;
const MUTED: u32 = 0x8a96a8;
const ACCENT: u32 = 0xf6bd6c;
const SUCCESS: u32 = 0x6ccf8e;
const DANGER: u32 = 0xef6b6b;
const USER_BUBBLE: u32 = 0x243044;
const ASSISTANT_BUBBLE: u32 = 0x1d2430;

const PLAN_GRAPH_MAX_NODE_W: f32 = 164.0;
const PLAN_GRAPH_MIN_NODE_W: f32 = 108.0;
const PLAN_GRAPH_NODE_H: f32 = 50.0;
const PLAN_GRAPH_COL_GAP: f32 = 36.0;
const PLAN_GRAPH_ROW_GAP: f32 = 12.0;
const PLAN_GRAPH_PAD: f32 = 8.0;
const PLAN_GRAPH_FIT_WIDTH: f32 = 430.0;
const PLAN_GRAPH_EDGE_DIM: u32 = 0x4a576a;

#[derive(Clone)]
struct PlanGraphNodeLayout {
    id: String,
    title: String,
    status: String,
    assignee: Option<String>,
    in_cycle: bool,
    has_missing: bool,
    approval_required: bool,
    x: f32,
    y: f32,
}

#[derive(Clone, Copy)]
struct PlanGraphEdgePaint {
    x1: f32,
    y1: f32,
    x2: f32,
    y2: f32,
    color: u32,
}

struct PlanGraphLayout {
    nodes: Vec<PlanGraphNodeLayout>,
    edges: Vec<PlanGraphEdgePaint>,
    width: f32,
    height: f32,
    node_w: f32,
    node_h: f32,
    has_cycle: bool,
    has_missing: bool,
}

fn plan_graph_node_color(status: &str) -> u32 {
    match status {
        "completed" => SUCCESS,
        "failed" => DANGER,
        "cancelled" | "suspended" => MUTED,
        "running" | "dispatched" | "dispatching" | "waking" | "waiting_approval" => ACCENT,
        _ => 0x5c6b82,
    }
}

fn plan_graph_status_label(status: &str) -> &'static str {
    match status {
        "completed" => "完成",
        "failed" => "失败",
        "cancelled" => "取消",
        "suspended" => "暂停",
        "running" => "运行中",
        "dispatched" => "已派发",
        "dispatching" => "派发中",
        "waiting_approval" => "待审批",
        "pending" => "等待",
        _ => "未知",
    }
}

fn layout_dependency_graph(graph: &Value) -> Option<PlanGraphLayout> {
    let raw_nodes = graph.get("nodes")?.as_array()?;
    if raw_nodes.is_empty() {
        return None;
    }
    let mut info: HashMap<String, (String, String, Option<String>, bool, bool, bool)> =
        HashMap::new();
    let mut raw_order: Vec<String> = Vec::new();
    for node in raw_nodes {
        let id = node
            .get("id")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();
        if id.is_empty() {
            continue;
        }
        let title = node
            .get("title")
            .and_then(Value::as_str)
            .unwrap_or(&id)
            .to_string();
        let status = node
            .get("status")
            .and_then(Value::as_str)
            .unwrap_or("pending")
            .to_string();
        let assignee = node
            .get("assigneeBotId")
            .and_then(Value::as_str)
            .filter(|value| !value.is_empty())
            .map(str::to_string);
        let in_cycle = node
            .get("inCycle")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        let has_missing = node
            .get("missingDependencies")
            .and_then(Value::as_array)
            .map(|items| !items.is_empty())
            .unwrap_or(false);
        let approval_required = node
            .get("approvalRequired")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        info.insert(
            id.clone(),
            (title, status, assignee, in_cycle, has_missing, approval_required),
        );
        raw_order.push(id);
    }
    if info.is_empty() {
        return None;
    }
    let mut layers: Vec<Vec<String>> = graph
        .get("layers")
        .and_then(Value::as_array)
        .map(|layers| {
            layers
                .iter()
                .map(|layer| {
                    layer
                        .as_array()
                        .map(|items| {
                            items
                                .iter()
                                .filter_map(Value::as_str)
                                .map(str::to_string)
                                .collect::<Vec<_>>()
                        })
                        .unwrap_or_default()
                })
                .collect()
        })
        .unwrap_or_default();
    let mut seen: HashSet<String> = HashSet::new();
    let mut normalized_layers: Vec<Vec<String>> = Vec::new();
    for layer in layers.drain(..) {
        let retained: Vec<String> = layer
            .into_iter()
            .filter(|id| info.contains_key(id) && seen.insert(id.clone()))
            .collect();
        if !retained.is_empty() {
            normalized_layers.push(retained);
        }
    }
    let unplaced: Vec<String> = raw_order
        .iter()
        .filter(|id| !seen.contains(*id))
        .cloned()
        .collect();
    if !unplaced.is_empty() {
        normalized_layers.push(unplaced);
    }
    if normalized_layers.is_empty() {
        return None;
    }
    let layer_count = normalized_layers.len();
    let max_rows = normalized_layers
        .iter()
        .map(Vec::len)
        .max()
        .unwrap_or(1)
        .max(1);
    let node_w = ((PLAN_GRAPH_FIT_WIDTH
        - PLAN_GRAPH_PAD * 2.0
        - layer_count.saturating_sub(1) as f32 * PLAN_GRAPH_COL_GAP)
        / layer_count as f32)
        .clamp(PLAN_GRAPH_MIN_NODE_W, PLAN_GRAPH_MAX_NODE_W);
    let node_h = PLAN_GRAPH_NODE_H;
    let width = PLAN_GRAPH_PAD * 2.0
        + layer_count as f32 * node_w
        + layer_count.saturating_sub(1) as f32 * PLAN_GRAPH_COL_GAP;
    let height = PLAN_GRAPH_PAD * 2.0
        + max_rows as f32 * node_h
        + max_rows.saturating_sub(1) as f32 * PLAN_GRAPH_ROW_GAP;
    let mut positions: HashMap<String, (f32, f32)> = HashMap::new();
    let mut nodes: Vec<PlanGraphNodeLayout> = Vec::new();
    for (layer_index, layer) in normalized_layers.iter().enumerate() {
        let column_height = layer.len() as f32 * node_h
            + layer.len().saturating_sub(1) as f32 * PLAN_GRAPH_ROW_GAP;
        let y_start = PLAN_GRAPH_PAD + (height - PLAN_GRAPH_PAD * 2.0 - column_height) / 2.0;
        for (row_index, id) in layer.iter().enumerate() {
            let Some((title, status, assignee, in_cycle, has_missing, approval_required)) =
                info.get(id)
            else {
                continue;
            };
            let x = PLAN_GRAPH_PAD
                + layer_index as f32 * (node_w + PLAN_GRAPH_COL_GAP);
            let y = y_start + row_index as f32 * (node_h + PLAN_GRAPH_ROW_GAP);
            positions.insert(id.clone(), (x, y));
            nodes.push(PlanGraphNodeLayout {
                id: id.clone(),
                title: title.clone(),
                status: status.clone(),
                assignee: assignee.clone(),
                in_cycle: *in_cycle,
                has_missing: *has_missing,
                approval_required: *approval_required,
                x,
                y,
            });
        }
    }
    let mut edges: Vec<PlanGraphEdgePaint> = Vec::new();
    if let Some(raw_edges) = graph.get("edges").and_then(Value::as_array) {
        for edge in raw_edges {
            let from = edge.get("from").and_then(Value::as_str).unwrap_or("");
            let to = edge.get("to").and_then(Value::as_str).unwrap_or("");
            let (Some(&(fx, fy)), Some(&(tx, ty))) = (positions.get(from), positions.get(to))
            else {
                continue;
            };
            let from_info = info.get(from);
            let to_info = info.get(to);
            let cycle = from_info.map(|item| item.3).unwrap_or(false)
                || to_info.map(|item| item.3).unwrap_or(false);
            let source_status = from_info.map(|item| item.1.as_str()).unwrap_or("");
            let color = if cycle {
                DANGER
            } else {
                match source_status {
                    "completed" => SUCCESS,
                    "failed" => DANGER,
                    "cancelled" | "suspended" => MUTED,
                    "running" | "dispatched" | "dispatching" | "waking" => ACCENT,
                    _ => PLAN_GRAPH_EDGE_DIM,
                }
            };
            edges.push(PlanGraphEdgePaint {
                x1: fx + node_w,
                y1: fy + node_h / 2.0,
                x2: tx,
                y2: ty + node_h / 2.0,
                color,
            });
        }
    }
    let has_cycle = graph
        .get("hasCycle")
        .and_then(Value::as_bool)
        .unwrap_or_else(|| info.values().any(|item| item.3));
    let has_missing = graph
        .get("hasMissingDependencies")
        .and_then(Value::as_bool)
        .unwrap_or_else(|| info.values().any(|item| item.4));
    Some(PlanGraphLayout {
        nodes,
        edges,
        width,
        height,
        node_w,
        node_h,
        has_cycle,
        has_missing,
    })
}

fn paint_plan_graph_edges(
    window: &mut Window,
    origin: gpui::Point<gpui::Pixels>,
    edges: &[PlanGraphEdgePaint],
) {
    for edge in edges {
        let start = point(origin.x + px(edge.x1), origin.y + px(edge.y1));
        let end = point(origin.x + px(edge.x2), origin.y + px(edge.y2));
        let dx = (edge.x2 - edge.x1).abs().max(24.0) * 0.45;
        let ctrl1 = point(origin.x + px(edge.x1 + dx), origin.y + px(edge.y1));
        let ctrl2 = point(origin.x + px(edge.x2 - dx), origin.y + px(edge.y2));
        let mut stroke = PathBuilder::stroke(px(1.5));
        stroke.move_to(start);
        stroke.cubic_bezier_to(end, ctrl1, ctrl2);
        if let Ok(path) = stroke.build() {
            window.paint_path(path, rgb(edge.color).alpha(0.88));
        }
        let angle = (edge.y2 - edge.y1).atan2(edge.x2 - edge.x1);
        let back = angle + std::f32::consts::PI;
        let arrow_len = 6.5_f32;
        let arrow_width = 0.48_f32;
        let left = back + arrow_width;
        let right = back - arrow_width;
        let mut arrow = PathBuilder::fill();
        arrow.move_to(end);
        arrow.line_to(point(
            origin.x + px(edge.x2 + arrow_len * left.cos()),
            origin.y + px(edge.y2 + arrow_len * left.sin()),
        ));
        arrow.line_to(point(
            origin.x + px(edge.x2 + arrow_len * right.cos()),
            origin.y + px(edge.y2 + arrow_len * right.sin()),
        ));
        arrow.close();
        if let Ok(path) = arrow.build() {
            window.paint_path(path, rgb(edge.color));
        }
    }
}

fn render_dependency_graph_widget(graph: &Value, key: &str) -> Option<Div> {
    let layout = layout_dependency_graph(graph)?;
    let mut wrapper = div().flex().flex_col().gap(dp(2.)).w_full();
    if layout.has_cycle {
        wrapper = wrapper.child(
            div()
                .text_xs()
                .text_color(rgb(DANGER))
                .child("检测到循环依赖"),
        );
    }
    if layout.has_missing {
        wrapper = wrapper.child(
            div()
                .text_xs()
                .text_color(rgb(ACCENT))
                .child("存在缺失的上游任务"),
        );
    }
    let edges_for_canvas = layout.edges.clone();
    let graph_canvas = canvas(
        move |_, _, _| {},
        move |bounds, _, window, _| {
            paint_plan_graph_edges(window, bounds.origin, &edges_for_canvas);
        },
    );
    let mut graph_view = div()
        .relative()
        .w(px(layout.width))
        .h(px(layout.height))
        .rounded(dp(6.))
        .bg(rgb(INPUT_BG))
        .border_1()
        .border_color(rgb(BORDER))
        .child(
            div()
                .absolute()
                .left(px(0.))
                .top(px(0.))
                .w(px(layout.width))
                .h(px(layout.height))
                .child(graph_canvas.size_full()),
        );
    for node in &layout.nodes {
        let border_color = if node.in_cycle {
            DANGER
        } else {
            plan_graph_node_color(&node.status)
        };
        let mut meta = plan_graph_status_label(&node.status).to_string();
        if let Some(assignee) = node.assignee.as_deref() {
            meta.push_str(&format!(" · {}", short_text(assignee, 10)));
        }
        if node.in_cycle {
            meta.push_str(" · 循环");
        }
        if node.has_missing {
            meta.push_str(" · 缺依赖");
        }
        if node.approval_required && node.status != "waiting_approval" {
            meta.push_str(" · 需审批");
        }
        let title = short_text(&one_line(&node.title), 22);
        graph_view = graph_view.child(
            div()
                .id(format!("{key}-node-{}", node.id))
                .absolute()
                .left(px(node.x))
                .top(px(node.y))
                .w(px(layout.node_w))
                .h(px(layout.node_h))
                .px(dp(5.))
                .py(dp(3.))
                .rounded(dp(5.))
                .bg(rgb(CARD))
                .border_1()
                .border_color(rgb(border_color))
                .flex()
                .flex_col()
                .justify_center()
                .gap(dp(1.))
                .child(
                    div()
                        .truncate()
                        .text_size(dp(11.5))
                        .line_height(dp(14.))
                        .text_color(rgb(TEXT))
                        .child(title),
                )
                .child(
                    div()
                        .truncate()
                        .text_size(dp(10.5))
                        .line_height(dp(13.))
                        .text_color(rgb(border_color))
                        .child(meta),
                ),
        );
    }
    wrapper = wrapper.child(
        div()
            .id(format!("{key}-scroll"))
            .w_full()
            .overflow_x_scroll()
            .child(graph_view),
    );
    Some(wrapper)
}

const FONT_UI: &str = "WenQuanYi Zen Hei";
const FONT_MONO: &str = "WenQuanYi Zen Hei Mono";

#[derive(Clone, Copy)]
enum ButtonKind {
    Primary,
    Ghost,
    Danger,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum HubTab {
    Bots,
    Agent,
    Groups,
    Collaboration,
    Skills,
    Memory,
    Knowledge,
    Routines,
    Mcp,
    Channels,
    Audit,
}

impl HubTab {
    fn all() -> [HubTab; 11] {
        [
            HubTab::Bots,
            HubTab::Agent,
            HubTab::Groups,
            HubTab::Collaboration,
            HubTab::Skills,
            HubTab::Memory,
            HubTab::Knowledge,
            HubTab::Routines,
            HubTab::Mcp,
            HubTab::Channels,
            HubTab::Audit,
        ]
    }

    fn label(self) -> &'static str {
        match self {
            HubTab::Bots => "Bot",
            HubTab::Agent => "Agent",
            HubTab::Groups => "群聊",
            HubTab::Collaboration => "协作",
            HubTab::Skills => "技能",
            HubTab::Memory => "记忆",
            HubTab::Knowledge => "知识库",
            HubTab::Routines => "例行",
            HubTab::Mcp => "MCP",
            HubTab::Channels => "渠道",
            HubTab::Audit => "记录",
        }
    }

    fn path(self) -> &'static str {
        match self {
            HubTab::Bots => "/api/bots",
            HubTab::Agent => "/api/agent-providers",
            HubTab::Groups => "/api/groups",
            HubTab::Collaboration => "/api/collaboration/overview",
            HubTab::Skills => "/api/skills",
            HubTab::Memory => "/api/memories",
            HubTab::Knowledge => "/api/knowledge",
            HubTab::Routines => "/api/routines",
            HubTab::Mcp => "/api/mcp-servers",
            HubTab::Channels => "/api/channels",
            HubTab::Audit => "/api/audit?limit=200",
        }
    }

    fn list_key(self) -> &'static str {
        match self {
            HubTab::Bots => "bots",
            HubTab::Agent => "providers",
            HubTab::Groups => "groups",
            HubTab::Collaboration => "plans",
            HubTab::Skills => "skills",
            HubTab::Memory => "memories",
            HubTab::Knowledge => "knowledge",
            HubTab::Routines => "routines",
            HubTab::Mcp => "servers",
            HubTab::Channels => "channels",
            HubTab::Audit => "entries",
        }
    }

    fn fields(self) -> (&'static str, &'static str, &'static str, &'static str) {
        match self {
            HubTab::Bots => (
                "名称",
                "描述（可选）",
                "系统提示词（可选）",
                "模型（可选）",
            ),
            HubTab::Agent => ("", "", "", ""),
            HubTab::Groups => (
                "群名",
                "",
                "",
                "群公告（可选）",
            ),
            HubTab::Collaboration => ("", "", "", ""),
            HubTab::Skills => (
                "技能路径",
                "",
                "SKILL.md 内容",
                "",
            ),
            HubTab::Memory => (
                "记忆内容",
                "原因 why（可选）",
                "做法 how（可选）",
                "",
            ),
            HubTab::Knowledge => (
                "标题",
                "标签（逗号分隔，可选）",
                "正文",
                "",
            ),
            HubTab::Routines => (
                "标题",
                "Cron（分 时 日 月 周）",
                "任务提示词",
                "",
            ),
            HubTab::Mcp => (
                "名称",
                "命令",
                "参数（每行一个，可选）",
                "环境变量（KEY=VALUE，多项用 ; 分隔）",
            ),
            HubTab::Channels => (
                "渠道名称",
                "回复 URL（可选）",
                "",
                "",
            ),
            HubTab::Audit => ("", "", "", ""),
        }
    }

    fn placeholders(self) -> (&'static str, &'static str, &'static str, &'static str) {
        match self {
            HubTab::Bots => (
                "Bot 名称",
                "描述（可选）",
                "系统提示词（可选）",
                "",
            ),
            HubTab::Agent => ("", "", "", ""),
            HubTab::Groups => (
                "群聊名称",
                "",
                "",
                "群公告（可选）",
            ),
            HubTab::Collaboration => ("", "", "", ""),
            HubTab::Skills => (
                "本地技能路径（SKILL.md 或目录）",
                "",
                "SKILL.md 内容",
                "",
            ),
            HubTab::Memory => (
                "记忆内容",
                "原因 why（可选）",
                "做法 how（可选）",
                "",
            ),
            HubTab::Knowledge => (
                "标题",
                "标签（逗号分隔，可选）",
                "正文",
                "",
            ),
            HubTab::Routines => (
                "标题",
                "Cron（分 时 日 月 周）",
                "任务提示词",
                "",
            ),
            HubTab::Mcp => (
                "MCP 名称",
                "启动命令",
                "每行一个参数，例如 -y",
                "KEY=VALUE；多项用 ; 分隔",
            ),
            HubTab::Channels => (
                "渠道名称",
                "回复 URL（可选）",
                "",
                "",
            ),
            HubTab::Audit => ("", "", "", ""),
        }
    }
}

struct Launcher {
    cmd_tx: Sender<Command>,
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
    engine: String,
    sandbox_mode: String,
    ui_scale: f32,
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
    show_settings: bool,
    show_tasks: bool,
    renaming: bool,
    rename_id: Option<String>,
    delete_confirm_id: Option<String>,
    settings_error: Option<String>,
    settings_notice: Option<String>,
    action_error: Option<String>,
    pending_send: Option<String>,
    thinking_expanded: HashMap<String, bool>,
    messages_scroll: gpui::ScrollHandle,
    scroll_key: String,
    pending_resize: Option<(f32, f32)>,
    pending_scale: Option<f32>,
    pending_focus_input: bool,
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
    agent_form_mode: String,
    provider_default_model_input: Entity<TextInput>,
    provider_token_env_input: Entity<TextInput>,
    provider_api_key_input: Entity<TextInput>,
    provider_price_in_input: Entity<TextInput>,
    provider_price_out_input: Entity<TextInput>,
    group_coordinator: Option<String>,
    group_members: Vec<String>,
    hub_bot_model: String,
    hub_memory_category: String,
    hub_memory_scope: String,
    hub_knowledge_scope: String,
    hub_routine_timezone: String,
    hub_channel_kind: String,
    hub_channel_session: String,
    _focus_handle: FocusHandle,
}

impl Launcher {
    fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let (cmd_tx, cmd_rx) = mpsc::channel();
        let (evt_tx, evt_rx) = mpsc::channel();
        worker::spawn(worker::DEFAULT_URL.to_string(), cmd_rx, evt_tx);

        let msg_input = cx.new(|cx| {
            TextInput::new_multiline(
                "输入消息…（Ctrl+Enter 发送，Enter 换行）",
                "",
                4,
                window,
                cx,
            )
        });
        let question_input = cx.new(|cx| {
            TextInput::new("输入回答或人工接管补充说明（可选）", "", window, cx)
        });
        let rename_input = cx.new(|cx| TextInput::new("会话标题", "", window, cx));
        let model_id_input = cx.new(|cx| TextInput::new("模型 ID（可选）", "", window, cx));
        let base_url_input = cx.new(|cx| TextInput::new("Base URL（可选）", "", window, cx));
        let token_env_input = cx.new(|cx| TextInput::new("Token 环境变量名（可选）", "", window, cx));
        let budget_input = cx.new(|cx| TextInput::new("180", "", window, cx));
        let heartbeat_input = cx.new(|cx| TextInput::new("5", "", window, cx));
        let lease_input = cx.new(|cx| TextInput::new("30", "", window, cx));
        let hotkey_input = cx.new(|cx| TextInput::new("$mod+Shift+p", "", window, cx));
        let width_input = cx.new(|cx| TextInput::new("680", "", window, cx));
        let height_input = cx.new(|cx| TextInput::new("460", "", window, cx));
        let hub_title_input = cx.new(|cx| TextInput::new("Bot 名称", "", window, cx));
        let hub_desc_input = cx.new(|cx| TextInput::new("描述（可选）", "", window, cx));
        let hub_content_input =
            cx.new(|cx| TextInput::new_multiline("系统提示词（可选）", "", 4, window, cx));
        let hub_extra_input = cx.new(|cx| TextInput::new("模型 ID（可选）", "", window, cx));
        let computer_rule_app =
            cx.new(|cx| TextInput::new("应用 ID / 包名（如 firefox）", "", window, cx));
        let provider_default_model_input =
            cx.new(|cx| TextInput::new("默认模型（可选）", "", window, cx));
        let provider_token_env_input =
            cx.new(|cx| TextInput::new("Token 环境变量名（可选）", "", window, cx));
        let provider_api_key_input =
            cx.new(|cx| TextInput::new("API Key（仅内存，可选）", "", window, cx));
        let provider_price_in_input =
            cx.new(|cx| TextInput::new("输入价格（微单位/1K tokens）", "", window, cx));
        let provider_price_out_input =
            cx.new(|cx| TextInput::new("输出价格（微单位/1K tokens）", "", window, cx));
        let focus_handle = cx.focus_handle();

        let mut launcher = Self {
            cmd_tx,
            snapshot: Snapshot::default(),
            msg_input,
            question_input,
            rename_input,
            model_id_input,
            base_url_input,
            token_env_input,
            budget_input,
            heartbeat_input,
            lease_input,
            hotkey_input,
            width_input,
            height_input,
            engine: String::new(),
            sandbox_mode: "auto".into(),
            ui_scale: 1.0,
            show_advanced_settings: false,
            show_all_tools: false,
            show_category_permissions: false,
            reload_settings_on_next_snapshot: false,
            sandbox_network: false,
            settings_loaded: false,
            allowed_tools: Vec::new(),
            auto_approve_tools: Vec::new(),
            category_permissions: HashMap::new(),
            mcp_permission: "never".into(),
            security_preset: "custom".into(),
            policy_touched: HashSet::new(),
            vision_enabled: false,
            vision_auto_install: true,
            vision_models: vec!["yolo11n".into(), "ppocrv4".into()],
            vision_payload: None,
            show_settings: false,
            show_tasks: false,
            renaming: false,
            rename_id: None,
            delete_confirm_id: None,
            settings_error: None,
            settings_notice: None,
            action_error: None,
            pending_send: None,
            thinking_expanded: HashMap::new(),
            messages_scroll: gpui::ScrollHandle::new(),
            scroll_key: String::new(),
            pending_resize: None,
            pending_scale: None,
            pending_focus_input: false,
            show_hub: false,
            show_hub_form: false,
            hub_tab: HubTab::Bots,
            hub_data: None,
            hub_extra: None,
            hub_agent_scroll: gpui::ScrollHandle::new(),
            hub_bot_roles: None,
            hub_bot_role: None,
            hub_error: None,
            hub_notice: None,
            hub_title_input,
            hub_desc_input,
            hub_content_input,
            hub_extra_input,
            computer_rules: None,
            computer_rule_app,
            agent_form_mode: "provider".into(),
            provider_default_model_input,
            provider_token_env_input,
            provider_api_key_input,
            provider_price_in_input,
            provider_price_out_input,
            group_coordinator: None,
            group_members: Vec::new(),
            hub_bot_model: String::new(),
            hub_memory_category: "work".into(),
            hub_memory_scope: "bot".into(),
            hub_knowledge_scope: "bot".into(),
            hub_routine_timezone: "local".into(),
            hub_channel_kind: "webhook".into(),
            hub_channel_session: String::new(),
            _focus_handle: focus_handle,
        };
        launcher.start_event_loop(cx, evt_rx);
        launcher
    }

    fn start_event_loop(
        &mut self,
        cx: &mut Context<Self>,
        events: mpsc::Receiver<Event>,
    ) {
        cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor()
                    .timer(Duration::from_millis(45))
                    .await;
                let mut batch = Vec::new();
                while let Ok(event) = events.try_recv() {
                    batch.push(event);
                }
                if batch.is_empty() {
                    continue;
                }
                if this
                    .update(cx, |launcher, cx| launcher.on_events(batch, cx))
                    .is_err()
                {
                    break;
                }
            }
        })
        .detach();
    }

    fn on_events(&mut self, events: Vec<Event>, cx: &mut Context<Self>) {
        for event in events {
            match event {
                Event::Snapshot(snapshot) => self.apply_snapshot(snapshot, cx),
                Event::SendAccepted => {
                    self.pending_send = None;
                    self.action_error = None;
                }
                Event::RenameDone(Ok(())) => {
                    self.renaming = false;
                    self.rename_id = None;
                    self.action_error = None;
                    self.pending_focus_input = true;
                }
                Event::RenameDone(Err(error)) => {
                    self.action_error = Some(error);
                }
                Event::SessionDeleted(Ok(_)) => {
                    self.delete_confirm_id = None;
                    self.action_error = None;
                    self.pending_focus_input = true;
                }
                Event::SessionDeleted(Err(error)) => {
                    self.delete_confirm_id = None;
                    self.action_error = Some(error);
                }
                Event::Saved(Ok(payload)) => {
                    self.settings_error = None;
                    self.settings_notice = Some("设置已保存".into());
                    self.snapshot.settings = Some(payload.clone());
                    self.apply_settings_payload(&payload, cx);
                    if self.show_hub && self.hub_tab == HubTab::Agent {
                        self.hub_notice = Some("默认 Provider 已更新".into());
                        self.hub_error = None;
                        self.load_hub_tab(cx);
                    }
                }
                Event::Saved(Err(error)) => {
                    if self.show_hub && self.hub_tab == HubTab::Agent {
                        self.hub_notice = None;
                        self.hub_error = Some(error.clone());
                    }
                    self.settings_notice = None;
                    self.settings_error = Some(error);
                }
                Event::ActionError(error) => {
                    if let Some(text) = self.pending_send.take() {
                        if TextInput::value(&self.msg_input, cx).trim().is_empty() {
                            TextInput::set_value(&self.msg_input, text, cx);
                        }
                    }
                    self.action_error = Some(error);
                }
                Event::ApiResult { tag, result } => match tag.as_str() {
                    "hub" => match result {
                        Ok(value) => {
                            self.hub_data = Some(value);
                            self.hub_error = None;
                        }
                        Err(error) => {
                            self.hub_error = Some(error);
                        }
                    },
                    "hub_extra" => {
                        if let Ok(value) = result {
                            self.hub_extra = Some(value);
                        }
                    }
                    "computer_rules" => match result {
                        Ok(value) => {
                            self.computer_rules = Some(value);
                        }
                        Err(error) => {
                            self.action_error = Some(format!("读取电脑应用规则失败：{error}"));
                        }
                    },
                    "computer_rule_mutation" => match result {
                        Ok(_) => {
                            self.action_error = None;
                            TextInput::clear(&self.computer_rule_app, cx);
                            self.load_computer_rules();
                            let _ = self.cmd_tx.send(Command::Refresh);
                        }
                        Err(error) => {
                            self.action_error = Some(format!("保存电脑应用规则失败：{error}"));
                        }
                    },
                    "vision_install" => match result {
                        Ok(value) => {
                            self.settings_error = None;
                            let state = value
                                .get("state")
                                .and_then(Value::as_str)
                                .unwrap_or("downloading");
                            self.settings_notice = Some(format!("模型安装任务已启动（{state}）"));
                            let _ = self.cmd_tx.send(Command::Refresh);
                        }
                        Err(error) => {
                            self.settings_notice = None;
                            self.settings_error = Some(format!("模型安装失败：{error}"));
                        }
                    },
                    "bot_roles" => match result {
                        Ok(value) => {
                            self.hub_bot_roles = Some(parse_bot_roles(&value));
                        }
                        Err(error) => {
                            if self.hub_bot_roles.is_none() {
                                self.hub_bot_roles = Some(Vec::new());
                            }
                            self.hub_error = Some(format!("内置 Bot 模板加载失败：{error}"));
                        }
                    },
                    "hub_mutation" => match result {
                        Ok(value) => {
                            self.hub_notice = Some(
                                value
                                    .get("secret")
                                    .and_then(Value::as_str)
                                    .map(|secret| {
                                        format!(
                                            "渠道已创建 · 密钥仅显示一次: {secret}"
                                        )
                                    })
                                    .unwrap_or_else(|| "操作成功".into()),
                            );
                            self.hub_error = None;
                            self.show_hub_form = false;
                            self.reset_hub_choices();
                            TextInput::clear(&self.hub_title_input, cx);
                            TextInput::clear(&self.hub_desc_input, cx);
                            TextInput::clear(&self.hub_content_input, cx);
                            TextInput::clear(&self.hub_extra_input, cx);
                            self.clear_provider_inputs(cx);
                            let _ = self.cmd_tx.send(Command::Refresh);
                            self.load_hub_tab(cx);
                        }
                        Err(error) => {
                            self.hub_notice = None;
                            self.hub_error = Some(error);
                        }
                    },
                    "provider_created" => match result {
                        Ok(_) => {
                            self.hub_notice = Some("模型 Provider 已添加".into());
                            self.hub_error = None;
                            self.show_hub_form = false;
                            self.reset_hub_choices();
                            TextInput::clear(&self.hub_title_input, cx);
                            TextInput::clear(&self.hub_desc_input, cx);
                            TextInput::clear(&self.hub_content_input, cx);
                            TextInput::clear(&self.hub_extra_input, cx);
                            self.clear_provider_inputs(cx);
                            let _ = self.cmd_tx.send(Command::Refresh);
                            self.load_hub_tab(cx);
                        }
                        Err(error) => {
                            self.hub_notice = None;
                            self.hub_error = Some(error);
                        }
                    },
                    "approval" => match result {
                        Ok(_) => {
                            self.action_error = None;
                            let _ = self.cmd_tx.send(Command::Refresh);
                        }
                        Err(error) => {
                            self.action_error = Some(error);
                        }
                    },
                    "task_action" => match result {
                        Ok(_) => {
                            self.action_error = None;
                            let _ = self.cmd_tx.send(Command::Refresh);
                        }
                        Err(error) => {
                            self.action_error = Some(error);
                        }
                    },
                    "user_question" => match result {
                        Ok(_) => {
                            self.action_error = None;
                            TextInput::clear(&self.question_input, cx);
                            let _ = self.cmd_tx.send(Command::Refresh);
                        }
                        Err(error) => {
                            self.action_error = Some(error);
                        }
                    },
                    "computer_stop"
                    | "computer_pause"
                    | "computer_resume"
                    | "computer_foreground"
                    | "computer_confirmation"
                    | "computer_emergency_stop" => match result {
                        Ok(_) => {
                            self.action_error = None;
                            let _ = self.cmd_tx.send(Command::Refresh);
                        }
                        Err(error) => {
                            self.action_error = Some(error);
                        }
                    },
                    _ => {}
                },
            }
        }
        cx.notify();
    }

    fn apply_snapshot(&mut self, snapshot: Snapshot, cx: &mut Context<Self>) {
        let incoming_settings = snapshot
            .settings
            .as_ref()
            .map(|payload| payload.settings.clone());
        let current_settings = self
            .snapshot
            .settings
            .as_ref()
            .map(|payload| payload.settings.clone());
        let settings_changed = incoming_settings != current_settings;
        if !self.settings_loaded
            || self.reload_settings_on_next_snapshot
            || (settings_changed && !self.show_settings)
        {
            if let Some(payload) = snapshot.settings.as_ref() {
                self.apply_settings_payload(payload, cx);
                self.reload_settings_on_next_snapshot = false;
            }
        } else if settings_changed && self.show_settings {
            self.settings_notice =
                Some("检测到配置已更新，可点击「重新读取」载入最新值".into());
        }
        if self.snapshot.selected_id != snapshot.selected_id {
            self.renaming = false;
            self.rename_id = None;
            self.delete_confirm_id = None;
        }
        let scroll_key = snapshot
            .detail
            .as_ref()
            .map(|detail| {
                format!(
                    "{}:{}:{}:{}",
                    detail.id,
                    detail.messages.len(),
                    detail
                        .latest_run
                        .as_ref()
                        .map(|run| run.provisional_text.len())
                        .unwrap_or(0),
                    detail
                        .latest_run
                        .as_ref()
                        .map(|run| run.thinking_text.len())
                        .unwrap_or(0)
                )
            })
            .unwrap_or_default();
        let should_scroll = scroll_key != self.scroll_key;
        self.scroll_key = scroll_key;
        self.vision_payload = snapshot.vision.clone();
        self.snapshot = snapshot;
        if should_scroll {
            self.messages_scroll.scroll_to_bottom();
        }
    }

    fn apply_settings_payload(&mut self, payload: &SettingsPayload, cx: &mut Context<Self>) {
        let Some(settings) = model::parse_settings(&payload.settings) else {
            return;
        };
        self.engine = settings.runtime.engine;
        TextInput::set_value(
            &self.model_id_input,
            settings.runtime.model_id.unwrap_or_default(),
            cx,
        );
        TextInput::set_value(
            &self.base_url_input,
            settings.runtime.base_url.unwrap_or_default(),
            cx,
        );
        TextInput::set_value(
            &self.token_env_input,
            settings.runtime.model_token_env.unwrap_or_default(),
            cx,
        );
        TextInput::set_value(
            &self.budget_input,
            settings.runtime.budget_seconds.to_string(),
            cx,
        );
        TextInput::set_value(
            &self.heartbeat_input,
            settings.runtime.heartbeat_interval_seconds.to_string(),
            cx,
        );
        TextInput::set_value(
            &self.lease_input,
            settings.runtime.lease_seconds.to_string(),
            cx,
        );
        TextInput::set_value(&self.hotkey_input, settings.ui.hotkey, cx);
        TextInput::set_value(&self.width_input, settings.ui.width.to_string(), cx);
        TextInput::set_value(&self.height_input, settings.ui.height.to_string(), cx);
        self.sandbox_mode = settings.sandbox.mode;
        self.sandbox_network = settings.sandbox.network;
        self.ui_scale = settings.ui.scale;
        if self.ui_scale.is_finite() && (0.75..=1.5).contains(&self.ui_scale) {
            self.pending_scale = Some(self.ui_scale);
        }
        self.allowed_tools = settings.policy.allowed_tools;
        self.auto_approve_tools = settings.policy.auto_approve_tools;
        self.category_permissions = settings.policy.category_permissions;
        self.mcp_permission = if settings.policy.mcp_permission.trim().is_empty() {
            "never".into()
        } else {
            settings.policy.mcp_permission
        };
        self.security_preset = if settings.policy.security_preset.trim().is_empty() {
            "custom".into()
        } else {
            settings.policy.security_preset.clone()
        };
        self.policy_touched.clear();
        self.vision_enabled = settings.vision.enabled;
        self.vision_auto_install = settings.vision.auto_install;
        self.vision_models = settings.vision.models;
        if settings.ui.width >= 360
            && settings.ui.width <= 2400
            && settings.ui.height >= 240
            && settings.ui.height <= 1600
        {
            self.pending_resize = Some((settings.ui.width as f32, settings.ui.height as f32));
        }
        self.settings_loaded = true;
    }

    fn hide_window(&mut self, window: &mut Window, _cx: &mut Context<Self>) {
        #[cfg(target_os = "linux")]
        let moved_to_scratchpad = std::process::Command::new("i3-msg")
            .args(["-q", "[class=\"pibot-launcher\"] move scratchpad"])
            .status()
            .map(|status| status.success())
            .unwrap_or(false);
        #[cfg(not(target_os = "linux"))]
        let moved_to_scratchpad = false;
        if !moved_to_scratchpad {
            window.minimize_window();
        }
    }

    fn api_request(&self, tag: &str, method: &str, path: String, body: Option<Value>) {
        let _ = self.cmd_tx.send(Command::Api {
            tag: tag.to_string(),
            method: method.to_string(),
            path,
            body,
        });
    }

    fn reset_hub_choices(&mut self) {
        self.group_coordinator = None;
        self.group_members.clear();
        self.hub_bot_model.clear();
        self.hub_bot_role = None;
        self.hub_memory_category = "work".into();
        self.hub_memory_scope = "bot".into();
        self.hub_knowledge_scope = "bot".into();
        self.hub_routine_timezone = "local".into();
        self.hub_channel_kind = "webhook".into();
        self.hub_channel_session.clear();
    }

    fn clear_provider_inputs(&mut self, cx: &mut Context<Self>) {
        TextInput::clear(&self.provider_default_model_input, cx);
        TextInput::clear(&self.provider_token_env_input, cx);
        TextInput::clear(&self.provider_api_key_input, cx);
        TextInput::clear(&self.provider_price_in_input, cx);
        TextInput::clear(&self.provider_price_out_input, cx);
    }

    fn apply_agent_form_placeholders(&mut self, cx: &mut Context<Self>) {
        let (title, desc, content, extra) = if self.agent_form_mode == "external" {
            (
                "外部 Agent 名称",
                "启动命令（可执行文件）",
                "参数（每行一个，可选）",
                "环境变量（KEY=VALUE，多项用 ; 分隔）",
            )
        } else {
            (
                "Provider 名称",
                "类型 / 引擎（如 openai、pi、anthropic）",
                "模型列表（逗号或换行分隔，可选）",
                "Base URL（可选）",
            )
        };
        TextInput::set_placeholder(&self.hub_title_input, title, cx);
        TextInput::set_placeholder(&self.hub_desc_input, desc, cx);
        TextInput::set_placeholder(&self.hub_content_input, content, cx);
        TextInput::set_placeholder(&self.hub_extra_input, extra, cx);
    }

    fn switch_agent_form_mode(&mut self, mode: &'static str, cx: &mut Context<Self>) {
        if self.agent_form_mode != mode {
            self.agent_form_mode = mode.into();
            TextInput::clear(&self.hub_title_input, cx);
            TextInput::clear(&self.hub_desc_input, cx);
            TextInput::clear(&self.hub_content_input, cx);
            TextInput::clear(&self.hub_extra_input, cx);
            self.clear_provider_inputs(cx);
            self.apply_agent_form_placeholders(cx);
            self.hub_error = None;
            self.hub_notice = None;
            cx.notify();
        }
    }

    fn apply_provider_preset(&mut self, index: usize, cx: &mut Context<Self>) {
        let presets = provider_form_presets();
        if let Some((_, kind, base_url, token_env)) = presets.get(index).copied() {
            TextInput::set_value(&self.hub_desc_input, kind, cx);
            TextInput::set_value(&self.hub_extra_input, base_url, cx);
            TextInput::set_value(&self.provider_token_env_input, token_env, cx);
            self.hub_error = None;
            self.hub_notice = None;
            cx.notify();
        }
    }

    fn set_default_provider(&mut self, provider_id: String, cx: &mut Context<Self>) {
        let Some(base) = self.snapshot.settings.as_ref().map(|p| p.settings.clone()) else {
            self.hub_error = Some("设置尚未加载，无法切换默认 Provider".into());
            self.hub_notice = None;
            cx.notify();
            return;
        };
        let mut value = base;
        let Some(obj) = value.as_object_mut() else {
            self.hub_error = Some("设置格式异常".into());
            cx.notify();
            return;
        };
        let runtime = obj.entry("runtime").or_insert_with(|| json!({}));
        let Some(rt) = runtime.as_object_mut() else {
            self.hub_error = Some("设置格式异常".into());
            cx.notify();
            return;
        };
        rt.insert("providerId".into(), json!(provider_id));
        rt.insert("modelId".into(), Value::Null);
        rt.insert("baseUrl".into(), Value::Null);
        rt.insert("modelTokenEnv".into(), Value::Null);
        self.hub_error = None;
        self.hub_notice = Some("正在切换默认 Provider…".into());
        let _ = self.cmd_tx.send(Command::SaveSettings(value));
        cx.notify();
    }

    fn on_create_provider(
        &mut self,
        _: &ClickEvent,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let name = TextInput::value(&self.hub_title_input, cx).trim().to_string();
        if name.is_empty() {
            self.hub_error = Some("请填写 Provider 名称".into());
            self.hub_notice = None;
            cx.notify();
            return;
        }
        let kind_raw = TextInput::value(&self.hub_desc_input, cx).trim().to_string();
        let kind = if kind_raw.is_empty() {
            "openai".to_string()
        } else {
            kind_raw
        };
        let base_url = TextInput::value(&self.hub_extra_input, cx).trim().to_string();
        let models = split_model_list(&TextInput::value(&self.hub_content_input, cx));
        let default_model =
            TextInput::value(&self.provider_default_model_input, cx).trim().to_string();
        let token_env = TextInput::value(&self.provider_token_env_input, cx).trim().to_string();
        let api_key = TextInput::value(&self.provider_api_key_input, cx).trim().to_string();
        if !api_key.is_empty() && token_env.is_empty() {
            self.hub_error = Some("填写 API Key 时需同时填写 Token 环境变量名".into());
            self.hub_notice = None;
            cx.notify();
            return;
        }
        if !token_env.is_empty() && !valid_secret_name(&token_env) {
            self.hub_error =
                Some("Token 环境变量名只能包含字母、数字、_、-、.，且长度不超过 128".into());
            self.hub_notice = None;
            cx.notify();
            return;
        }
        let price_in = match parse_price(
            "输入价格",
            TextInput::value(&self.provider_price_in_input, cx).trim().to_string(),
        ) {
            Ok(value) => value,
            Err(error) => {
                self.hub_error = Some(error);
                self.hub_notice = None;
                cx.notify();
                return;
            }
        };
        let price_out = match parse_price(
            "输出价格",
            TextInput::value(&self.provider_price_out_input, cx).trim().to_string(),
        ) {
            Ok(value) => value,
            Err(error) => {
                self.hub_error = Some(error);
                self.hub_notice = None;
                cx.notify();
                return;
            }
        };
        let mut body = serde_json::Map::new();
        body.insert("name".into(), json!(name));
        body.insert("kind".into(), json!(kind));
        if !base_url.is_empty() {
            body.insert("baseUrl".into(), json!(base_url));
        }
        if !token_env.is_empty() {
            body.insert("tokenEnv".into(), json!(token_env));
        }
        body.insert("models".into(), json!(models));
        if !default_model.is_empty() {
            body.insert("defaultModel".into(), json!(default_model));
        }
        body.insert("inputPriceMicrosPer1k".into(), json!(price_in));
        body.insert("outputPriceMicrosPer1k".into(), json!(price_out));
        body.insert("enabled".into(), json!(true));
        let (secret_name, secret_value) = if api_key.is_empty() {
            (None, None)
        } else {
            (Some(token_env), Some(api_key))
        };
        self.hub_error = None;
        self.hub_notice = Some("正在保存 Provider…".into());
        let _ = self.cmd_tx.send(Command::CreateProvider {
            body: Value::Object(body),
            secret_name,
            secret_value,
        });
        cx.notify();
    }

    fn on_create_external_agent(
        &mut self,
        _: &ClickEvent,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let name = TextInput::value(&self.hub_title_input, cx).trim().to_string();
        let command = TextInput::value(&self.hub_desc_input, cx).trim().to_string();
        if name.is_empty() || command.is_empty() {
            self.hub_error = Some("请填写外部 Agent 名称和启动命令".into());
            self.hub_notice = None;
            cx.notify();
            return;
        }
        let args = match parse_mcp_args(&TextInput::value(&self.hub_content_input, cx)) {
            Ok(value) => value,
            Err(error) => {
                self.hub_error = Some(error);
                self.hub_notice = None;
                cx.notify();
                return;
            }
        };
        let env = match parse_mcp_env(&TextInput::value(&self.hub_extra_input, cx)) {
            Ok(value) => value,
            Err(error) => {
                self.hub_error = Some(error);
                self.hub_notice = None;
                cx.notify();
                return;
            }
        };
        let body = json!({
            "name": name,
            "command": command,
            "args": args,
            "env": env,
            "enabled": true,
        });
        self.hub_request(
            "POST",
            "/api/external-agents".into(),
            Some(body),
            cx,
        );
    }

    fn on_add_external_preset(&mut self, index: usize, cx: &mut Context<Self>) {
        let Some(preset) = self
            .hub_data
            .as_ref()
            .and_then(|value| value.get("agentPresets"))
            .and_then(Value::as_array)
            .and_then(|presets| presets.get(index))
            .cloned()
        else {
            self.hub_error = Some("Agent 预设不存在".into());
            cx.notify();
            return;
        };
        let name = preset
            .get("name")
            .and_then(Value::as_str)
            .unwrap_or("External Agent")
            .to_string();
        let Some(command) = preset
            .get("command")
            .and_then(Value::as_str)
            .filter(|value| !value.trim().is_empty())
            .map(str::to_string)
        else {
            self.hub_error = Some("预设缺少启动命令".into());
            cx.notify();
            return;
        };
        let body = json!({
            "name": name,
            "command": command,
            "args": preset.get("args").cloned().unwrap_or_else(|| json!([])),
            "env": preset.get("env").cloned().unwrap_or_else(|| json!({})),
            "enabled": true,
        });
        self.hub_request(
            "POST",
            "/api/external-agents".into(),
            Some(body),
            cx,
        );
    }

    fn on_set_provider_enabled(&mut self, id: String, enabled: bool, cx: &mut Context<Self>) {
        self.hub_request(
            "PATCH",
            format!("/api/providers/{id}"),
            Some(json!({"enabled": enabled})),
            cx,
        );
    }

    fn on_delete_provider(&mut self, id: String, cx: &mut Context<Self>) {
        self.hub_request("DELETE", format!("/api/providers/{id}"), None, cx);
    }

    fn on_delete_secret(&mut self, name: String, cx: &mut Context<Self>) {
        self.hub_request("DELETE", format!("/api/secrets/{name}"), None, cx);
    }

    fn on_delete_external_agent(&mut self, id: String, cx: &mut Context<Self>) {
        self.hub_request("DELETE", format!("/api/external-agents/{id}"), None, cx);
    }

    fn load_hub_tab(&mut self, cx: &mut Context<Self>) {
        self.hub_data = None;
        self.hub_extra = None;
        self.hub_error = None;
        if self.hub_tab == HubTab::Agent {
            self.hub_agent_scroll.scroll_to_item(0);
        }
        self.api_request("hub", "GET", self.hub_tab.path().to_string(), None);
        if self.hub_tab == HubTab::Bots {
            self.api_request("hub_extra", "GET", "/api/models".into(), None);
            self.api_request("bot_roles", "GET", "/api/bot-roles".into(), None);
        }
        if self.hub_tab == HubTab::Groups {
            self.api_request("hub_extra", "GET", "/api/bots".into(), None);
        }
        if self.hub_tab == HubTab::Skills {
            self.api_request("hub_extra", "GET", "/api/skill-proposals".into(), None);
        }
        if self.hub_tab == HubTab::Memory {
            self.api_request("hub_extra", "GET", "/api/memory-proposals?status=pending".into(), None);
        }
        if self.hub_tab == HubTab::Audit {
            self.api_request("hub_extra", "GET", "/api/grants".into(), None);
        }
        cx.notify();
    }

    fn reload_hub(&mut self, _: &ClickEvent, _window: &mut Window, cx: &mut Context<Self>) {
        self.hub_notice = None;
        self.load_hub_tab(cx);
    }

    fn on_toggle_tasks(
        &mut self,
        _: &ClickEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.show_tasks {
            self.show_tasks = false;
            TextInput::focus(&self.msg_input, window, cx);
        } else {
            self.show_tasks = true;
            self.show_settings = false;
            self.show_hub = false;
            self.renaming = false;
            self.rename_id = None;
            self.delete_confirm_id = None;
            window.focus(&self._focus_handle, cx);
            self.load_computer_rules();
        }
        cx.notify();
    }

    fn on_toggle_hub(
        &mut self,
        _: &ClickEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.show_hub {
            self.show_hub = false;
            self.hub_error = None;
            self.hub_notice = None;
            TextInput::focus(&self.msg_input, window, cx);
        } else {
            self.show_hub = true;
            self.show_hub_form = false;
            self.show_settings = false;
            self.show_tasks = false;
            window.focus(&self._focus_handle, cx);
            self.load_hub_tab(cx);
        }
        cx.notify();
    }

    fn on_switch_hub_tab(&mut self, tab: HubTab, cx: &mut Context<Self>) {
        if self.hub_tab != tab {
            self.hub_tab = tab;
            self.show_hub_form = false;
            self.hub_notice = None;
            self.hub_error = None;
            self.reset_hub_choices();
            TextInput::clear(&self.hub_title_input, cx);
            TextInput::clear(&self.hub_desc_input, cx);
            TextInput::clear(&self.hub_content_input, cx);
            TextInput::clear(&self.hub_extra_input, cx);
            let (title, desc, content, extra) = tab.placeholders();
            TextInput::set_placeholder(&self.hub_title_input, title, cx);
            TextInput::set_placeholder(&self.hub_desc_input, desc, cx);
            TextInput::set_placeholder(&self.hub_content_input, content, cx);
            TextInput::set_placeholder(&self.hub_extra_input, extra, cx);
            if tab == HubTab::Agent {
                self.agent_form_mode = "provider".into();
                self.clear_provider_inputs(cx);
                self.apply_agent_form_placeholders(cx);
            }
            self.load_hub_tab(cx);
        }
    }

    fn on_toggle_hub_form(
        &mut self,
        _: &ClickEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.show_hub_form = !self.show_hub_form;
        if self.show_hub_form {
            if self.hub_tab == HubTab::Agent {
                self.hub_agent_scroll.scroll_to_item(0);
            }
            TextInput::focus(&self.hub_title_input, window, cx);
        } else if self.hub_tab == HubTab::Bots {
            self.hub_bot_role = None;
        }
        cx.notify();
    }

    fn on_approval_decision(
        &mut self,
        id: String,
        decision: &'static str,
        scope: Option<&'static str>,
        cx: &mut Context<Self>,
    ) {
        let mut body = json!({"decision": decision});
        if let Some(scope) = scope {
            body["scope"] = json!(scope);
        }
        self.action_error = None;
        self.api_request(
            "approval",
            "POST",
            format!("/api/approvals/{id}/decide"),
            Some(body),
        );
        cx.notify();
    }

    fn hub_request(
        &mut self,
        method: &str,
        path: String,
        body: Option<Value>,
        cx: &mut Context<Self>,
    ) {
        self.hub_error = None;
        self.hub_notice = None;
        self.api_request("hub_mutation", method, path, body);
        cx.notify();
    }

    fn on_hub_create(
        &mut self,
        _: &ClickEvent,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let title = TextInput::value(&self.hub_title_input, cx).trim().to_string();
        let desc = TextInput::value(&self.hub_desc_input, cx).trim().to_string();
        let content = TextInput::value(&self.hub_content_input, cx).trim().to_string();
        let extra = TextInput::value(&self.hub_extra_input, cx).trim().to_string();
        let mut body = serde_json::Map::new();
        let missing = |field: &str| format!("请填写{field}");
        match self.hub_tab {
            HubTab::Bots => {
                let selected_role_id = self.hub_bot_role.clone().filter(|id| {
                    self.hub_bot_roles
                        .as_ref()
                        .map(|roles| roles.iter().any(|role| &role.id == id))
                        .unwrap_or(false)
                });
                if let Some(role_id) = selected_role_id {
                    let mut role_body = serde_json::Map::new();
                    role_body.insert("roleId".into(), json!(role_id));
                    if !title.is_empty() {
                        role_body.insert("name".into(), json!(title));
                    }
                    if !self.hub_bot_model.is_empty() {
                        role_body.insert("modelId".into(), json!(self.hub_bot_model));
                    }
                    self.hub_request(
                        "POST",
                        "/api/bots/from-role".into(),
                        Some(Value::Object(role_body)),
                        cx,
                    );
                    return;
                }
                if title.is_empty() {
                    self.hub_error = Some(missing("名称"));
                    cx.notify();
                    return;
                }
                body.insert("name".into(), json!(title));
                body.insert("description".into(), json!(desc));
                body.insert("systemPrompt".into(), json!(content));
                if !self.hub_bot_model.is_empty() {
                    body.insert("modelId".into(), json!(self.hub_bot_model));
                }
            }
            HubTab::Groups => {
                if title.is_empty() {
                    self.hub_error = Some(missing("群名"));
                    cx.notify();
                    return;
                }
                let coordinator = self.group_coordinator.clone();
                let mut members = self.group_members.clone();
                if let Some(coordinator_id) = coordinator.as_ref() {
                    if !members.contains(coordinator_id) {
                        members.push(coordinator_id.clone());
                    }
                }
                if coordinator.is_none() && members.is_empty() {
                    self.hub_error = Some("请至少选择一个成员 Bot".into());
                    cx.notify();
                    return;
                }
                body.insert("name".into(), json!(title));
                if let Some(coordinator_id) = coordinator {
                    body.insert("coordinatorBotId".into(), json!(coordinator_id));
                }
                body.insert("memberIds".into(), json!(members));
                body.insert("announcement".into(), json!(extra));
            }
            HubTab::Skills => {
                if !title.is_empty() && !content.is_empty() {
                    self.hub_error = Some(
                        "技能路径和粘贴内容请二选一，避免导入来源不明确".into(),
                    );
                    cx.notify();
                    return;
                }
                if title.is_empty() && content.is_empty() {
                    self.hub_error = Some(
                        "请填写技能目录/SKILL.md 路径，或粘贴 SKILL.md 内容".into(),
                    );
                    cx.notify();
                    return;
                }
                let payload = if !title.is_empty() {
                    json!({"path": expand_home_path(&title)})
                } else {
                    json!({"content": content})
                };
                self.hub_request(
                    "POST",
                    "/api/skills/import".into(),
                    Some(payload),
                    cx,
                );
                return;
            }
            HubTab::Memory => {
                if title.is_empty() {
                    self.hub_error = Some(missing("记忆内容"));
                    cx.notify();
                    return;
                }
                let category = self.hub_memory_category.as_str();
                if !matches!(category, "about_you" | "work" | "how_to") {
                    self.hub_error = Some("请选择有效的记忆类别".into());
                    cx.notify();
                    return;
                }
                let scope = self.hub_memory_scope.as_str();
                if !matches!(scope, "bot" | "global") {
                    self.hub_error = Some("请选择有效的记忆范围".into());
                    cx.notify();
                    return;
                }
                body.insert("text".into(), json!(title));
                body.insert("why".into(), json!(desc));
                body.insert("how".into(), json!(content));
                body.insert("category".into(), json!(category));
                body.insert("scope".into(), json!(scope));
            }
            HubTab::Knowledge => {
                if title.is_empty() {
                    self.hub_error = Some(missing("标题"));
                    cx.notify();
                    return;
                }
                let scope = self.hub_knowledge_scope.as_str();
                if !matches!(scope, "bot" | "group" | "global") {
                    self.hub_error = Some("请选择有效的知识范围".into());
                    cx.notify();
                    return;
                }
                body.insert("title".into(), json!(title));
                body.insert("tags".into(), json!(desc));
                body.insert("content".into(), json!(content));
                body.insert("scope".into(), json!(scope));
            }
            HubTab::Routines => {
                if title.is_empty() || desc.is_empty() || content.is_empty() {
                    self.hub_error = Some("请填写标题、执行计划和任务提示词".into());
                    cx.notify();
                    return;
                }
                body.insert("title".into(), json!(title));
                body.insert("schedule".into(), json!(desc));
                body.insert("prompt".into(), json!(content));
                body.insert("timezone".into(), json!(self.hub_routine_timezone));
            }
            HubTab::Mcp => {
                if title.is_empty() || desc.is_empty() {
                    self.hub_error = Some("请填写 MCP 名称和命令".into());
                    cx.notify();
                    return;
                }
                let args = match parse_mcp_args(&content) {
                    Ok(value) => value,
                    Err(error) => {
                        self.hub_error = Some(error);
                        cx.notify();
                        return;
                    }
                };
                let env = match parse_mcp_env(&extra) {
                    Ok(value) => value,
                    Err(error) => {
                        self.hub_error = Some(error);
                        cx.notify();
                        return;
                    }
                };
                body.insert("name".into(), json!(title));
                body.insert("command".into(), json!(desc));
                body.insert("args".into(), args);
                body.insert("env".into(), env);
            }
            HubTab::Channels => {
                if title.is_empty() {
                    self.hub_error = Some(missing("渠道名称"));
                    cx.notify();
                    return;
                }
                let kind = self.hub_channel_kind.as_str();
                if !matches!(kind, "webhook" | "feishu" | "wecom" | "slack" | "wechat") {
                    self.hub_error = Some("请选择有效的渠道类型".into());
                    cx.notify();
                    return;
                }
                body.insert("name".into(), json!(title));
                if !desc.is_empty() {
                    body.insert("replyUrl".into(), json!(desc));
                }
                if !self.hub_channel_session.is_empty() {
                    body.insert("sessionId".into(), json!(self.hub_channel_session));
                }
                body.insert("kind".into(), json!(kind));
            }
            HubTab::Audit => {
                self.hub_error = Some("记录标签不支持新增".into());
                cx.notify();
                return;
            }
            HubTab::Agent => {
                self.hub_error = Some("请在 Agent 表单内使用对应的添加按钮".into());
                cx.notify();
                return;
            }
            HubTab::Collaboration => {
                self.hub_error = Some("协作标签不支持新增".into());
                cx.notify();
                return;
            }
        }
        self.hub_request(
            "POST",
            self.hub_tab.path().to_string(),
            Some(Value::Object(body)),
            cx,
        );
    }

    fn on_start_bot_chat(
        &mut self,
        bot_id: Option<String>,
        group_id: Option<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let _ = self.cmd_tx.send(Command::NewSessionIn {
            bot_id,
            group_id,
            title: None,
        });
        self.show_hub = false;
        self.show_settings = false;
        self.show_tasks = false;
        self.action_error = None;
        TextInput::focus(&self.msg_input, window, cx);
        cx.notify();
    }

    fn selected_session(&self) -> Option<(String, String)> {
        self.snapshot
            .detail
            .as_ref()
            .map(|detail| (detail.id.clone(), detail.title.clone()))
            .or_else(|| {
                let id = self.snapshot.selected_id.as_ref()?;
                self.snapshot
                    .sessions
                    .iter()
                    .find(|session| &session.id == id)
                    .map(|session| (session.id.clone(), session.title.clone()))
            })
    }

    fn send_message(&mut self, cx: &mut Context<Self>) {
        if !self.snapshot.online {
            self.action_error = Some("本地守护进程未连接".into());
            cx.notify();
            return;
        }
        let active = self
            .snapshot
            .detail
            .as_ref()
            .and_then(|detail| detail.latest_run.as_ref())
            .map(model::run_is_active)
            .unwrap_or(false);
        if active {
            self.action_error = Some("当前会话仍在运行，请等待完成或先取消".into());
            cx.notify();
            return;
        }
        let text = TextInput::value(&self.msg_input, cx).trim().to_string();
        if text.is_empty() {
            self.action_error = Some("消息不能为空".into());
            cx.notify();
            return;
        }
        if text.chars().count() > 32_000 {
            self.action_error = Some("单条消息不能超过 32000 个字符".into());
            cx.notify();
            return;
        }
        self.action_error = None;
        self.pending_send = Some(text.clone());
        TextInput::clear(&self.msg_input, cx);
        let _ = self.cmd_tx.send(Command::Send(text));
    }

    fn submit_rename(&mut self, cx: &mut Context<Self>) {
        let Some(id) = self.rename_id.clone() else {
            self.renaming = false;
            return;
        };
        let title = TextInput::value(&self.rename_input, cx).trim().to_string();
        if title.is_empty() || title.chars().count() > 120 {
            self.action_error = Some("会话标题应为 1–120 个字符".into());
            cx.notify();
            return;
        }
        self.action_error = None;
        let _ = self.cmd_tx.send(Command::Rename { id, title });
        cx.notify();
    }

    fn parse_u32_in_range(
        name: &str,
        input: &Entity<TextInput>,
        min: u32,
        max: u32,
        cx: &gpui::App,
    ) -> Result<u32, String> {
        let value = TextInput::value(input, cx).trim().parse::<u32>().map_err(|_| {
            format!("{name} 必须是 {min}–{max} 之间的整数")
        })?;
        if value < min || value > max {
            return Err(format!("{name} 需在 {min}–{max} 之间"));
        }
        Ok(value)
    }

    fn build_settings(&self, cx: &gpui::App) -> Result<Settings, String> {
        let engine = self.engine.trim().to_string();
        if engine.is_empty() {
            return Err("请选择引擎".into());
        }
        let optional = |input: &Entity<TextInput>| {
            let value = TextInput::value(input, cx).trim().to_string();
            if value.is_empty() {
                None
            } else {
                Some(value)
            }
        };
        let budget_seconds =
            Self::parse_u32_in_range("单次运行超时（秒）", &self.budget_input, 5, 86_400, cx)?;
        let heartbeat_interval_seconds = Self::parse_u32_in_range(
            "心跳间隔（秒）",
            &self.heartbeat_input,
            1,
            3_600,
            cx,
        )?;
        let lease_seconds =
            Self::parse_u32_in_range("租约秒数", &self.lease_input, 2, 3_600, cx)?;
        if heartbeat_interval_seconds >= lease_seconds {
            return Err("心跳间隔必须小于租约秒数".into());
        }
        let width = Self::parse_u32_in_range("窗口宽度", &self.width_input, 360, 2_400, cx)?;
        let height = Self::parse_u32_in_range("窗口高度", &self.height_input, 240, 1_600, cx)?;
        let hotkey = TextInput::value(&self.hotkey_input, cx).trim().to_string();
        if hotkey.is_empty() {
            return Err("热键不能为空（仅在高级设置中修改，需与 i3 配置一致）".into());
        }
        let scale = self.ui_scale;
        if !scale.is_finite() || !(0.75..=1.5).contains(&scale) {
            return Err("界面缩放在 0.75–1.5 之间".into());
        }
        if !matches!(
            self.sandbox_mode.as_str(),
            "off" | "auto" | "bwrap" | "seatbelt" | "adapter"
        ) {
            return Err(
                "请选择有效的沙箱模式（auto / bwrap / seatbelt / adapter / off）".into(),
            );
        }
        let mut auto_approve_tools = self.auto_approve_tools.clone();
        auto_approve_tools.retain(|name| self.allowed_tools.contains(name));
        Ok(Settings {
            runtime: model::RuntimeSettings {
                engine,
                model_id: optional(&self.model_id_input),
                base_url: optional(&self.base_url_input),
                model_token_env: optional(&self.token_env_input),
                budget_seconds,
                heartbeat_interval_seconds,
                lease_seconds,
            },
            policy: model::PolicySettings {
                security_preset: self.security_preset.clone(),
                allowed_tools: self.allowed_tools.clone(),
                auto_approve_tools,
                category_permissions: self.category_permissions.clone(),
                mcp_permission: self.mcp_permission.clone(),
            },
            ui: model::UiSettings {
                hotkey,
                width,
                height,
                scale,
            },
            sandbox: model::SandboxSettings {
                mode: self.sandbox_mode.clone(),
                network: if self.sandbox_mode == "off" {
                    false
                } else {
                    self.sandbox_network
                },
                allowed_domains: Vec::new(),
            },
            vision: model::VisionSettings {
                enabled: self.vision_enabled,
                auto_install: self.vision_auto_install,
                models: self.vision_models.clone(),
            },
        })
    }

    fn save_settings(&mut self, cx: &mut Context<Self>) {
        match self.build_settings(cx) {
            Ok(settings) => match serde_json::to_value(settings) {
                Ok(mut value) => {
                    if let Some(base) = self
                        .snapshot
                        .settings
                        .as_ref()
                        .map(|payload| payload.settings.clone())
                    {
                        if let Some(allowed) = base.pointer("/sandbox/allowedDomains") {
                            if let Some(sandbox) = value.get_mut("sandbox").and_then(Value::as_object_mut) {
                                sandbox.insert("allowedDomains".into(), allowed.clone());
                            }
                        }
                        merge_missing_settings(&mut value, &base);
                    }
                    self.settings_error = None;
                    self.settings_notice = Some("正在保存…".into());
                    let _ = self.cmd_tx.send(Command::SaveSettings(value));
                }
                Err(error) => self.settings_error = Some(error.to_string()),
            },
            Err(error) => self.settings_error = Some(error),
        }
        cx.notify();
    }

    fn set_tool_policy(&mut self, name: String, mode: &str, cx: &mut Context<Self>) {
        if apply_tool_policy(
            &mut self.allowed_tools,
            &mut self.auto_approve_tools,
            &name,
            mode,
        ) {
            self.security_preset = "custom".into();
            self.policy_touched.insert(name);
            self.settings_notice = None;
            cx.notify();
        }
    }

    fn set_mcp_permission(&mut self, mode: &str, cx: &mut Context<Self>) {
        if apply_mcp_permission(&mut self.mcp_permission, mode) {
            self.security_preset = "custom".into();
            self.settings_notice = None;
            cx.notify();
        }
    }

    fn set_category_permission(&mut self, category: &str, mode: &str, cx: &mut Context<Self>) {
        if apply_category_permission(&mut self.category_permissions, category, mode) {
            self.security_preset = "custom".into();
            self.settings_notice = None;
            cx.notify();
        }
    }

    fn apply_security_preset(&mut self, level: String, cx: &mut Context<Self>) {
        self.security_preset = level;
        self.settings_notice = Some("正在应用安全等级…".into());
        self.save_settings(cx);
    }

    fn on_hide_action(
        &mut self,
        _: &HideWindow,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.hide_window(window, cx);
    }

    fn on_hide_click(
        &mut self,
        _: &ClickEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.hide_window(window, cx);
    }

    fn on_emergency_stop_action(
        &mut self,
        _: &EmergencyStopComputer,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.action_error = None;
        self.api_request(
            "computer_emergency_stop",
            "POST",
            "/api/computer/emergency-stop".into(),
            Some(json!({"reason": "launcher 急停快捷键"})),
        );
        cx.notify();
    }

    fn on_computer_pause(&mut self, run_id: String, cx: &mut Context<Self>) {
        self.action_error = None;
        self.api_request(
            "computer_pause",
            "POST",
            format!("/api/runs/{run_id}/computer/pause"),
            Some(json!({"reason": "用户从 launcher 暂停电脑操作"})),
        );
        cx.notify();
    }

    fn on_computer_resume(&mut self, run_id: String, cx: &mut Context<Self>) {
        self.action_error = None;
        self.api_request(
            "computer_resume",
            "POST",
            format!("/api/runs/{run_id}/computer/resume"),
            None,
        );
        cx.notify();
    }

    fn on_computer_stop(&mut self, run_id: String, cx: &mut Context<Self>) {
        self.action_error = None;
        self.api_request(
            "computer_stop",
            "POST",
            format!("/api/runs/{run_id}/computer/stop"),
            Some(json!({"reason": "用户从 launcher 停止电脑操作"})),
        );
        cx.notify();
    }

    fn on_computer_emergency_stop(&mut self, cx: &mut Context<Self>) {
        self.action_error = None;
        self.api_request(
            "computer_emergency_stop",
            "POST",
            "/api/computer/emergency-stop".into(),
            Some(json!({"reason": "用户从 launcher 急停全部电脑操作"})),
        );
        cx.notify();
    }

    fn on_computer_confirmation(
        &mut self,
        confirmation_id: String,
        decision: &'static str,
        cx: &mut Context<Self>,
    ) {
        self.action_error = None;
        self.api_request(
            "computer_confirmation",
            "POST",
            format!("/api/computer/confirmations/{confirmation_id}/resolve"),
            Some(json!({"decision": decision})),
        );
        cx.notify();
    }

    fn on_question_option(&mut self, question_id: String, option_id: String, cx: &mut Context<Self>) {
        self.action_error = None;
        let text = TextInput::value(&self.question_input, cx).trim().to_string();
        let mut body = json!({"action": "answer", "optionId": option_id});
        if !text.is_empty() {
            body["text"] = json!(text);
        }
        self.api_request(
            "user_question",
            "POST",
            format!("/api/user-questions/{question_id}/resolve"),
            Some(body),
        );
        cx.notify();
    }

    fn on_question_submit(
        &mut self,
        question_id: String,
        handoff: bool,
        cx: &mut Context<Self>,
    ) {
        let text = TextInput::value(&self.question_input, cx).trim().to_string();
        self.action_error = None;
        if !handoff && text.is_empty() {
            self.action_error = Some("请输入回答内容".into());
            cx.notify();
            return;
        }
        let mut body = json!({"action": if handoff { "continue" } else { "answer" }});
        if !text.is_empty() {
            body["text"] = json!(text);
        }
        self.api_request(
            "user_question",
            "POST",
            format!("/api/user-questions/{question_id}/resolve"),
            Some(body),
        );
        cx.notify();
    }

    fn on_question_skip(&mut self, question_id: String, cx: &mut Context<Self>) {
        self.action_error = None;
        self.api_request(
            "user_question",
            "POST",
            format!("/api/user-questions/{question_id}/resolve"),
            Some(json!({"action": "skip"})),
        );
        cx.notify();
    }

    fn on_toggle_settings(
        &mut self,
        _: &ClickEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.show_hub {
            self.show_hub = false;
            self.show_settings = true;
            self.show_tasks = false;
            window.focus(&self._focus_handle, cx);
            self.reload_settings_on_next_snapshot = true;
            let _ = self.cmd_tx.send(Command::RefreshSettings);
        } else {
            self.show_settings = !self.show_settings;
            if self.show_settings {
                self.show_tasks = false;
                window.focus(&self._focus_handle, cx);
                self.reload_settings_on_next_snapshot = true;
                let _ = self.cmd_tx.send(Command::RefreshSettings);
            } else {
                TextInput::focus(&self.msg_input, window, cx);
            }
        }
        cx.notify();
    }

    fn on_new_session(
        &mut self,
        _: &ClickEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.renaming = false;
        self.rename_id = None;
        self.delete_confirm_id = None;
        self.show_settings = false;
        self.show_hub = false;
        self.show_tasks = false;
        self.action_error = None;
        self.settings_notice = None;
        let _ = self.cmd_tx.send(Command::NewSession);
        TextInput::focus(&self.msg_input, window, cx);
        cx.notify();
    }

    fn on_select_session(
        &mut self,
        id: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.snapshot.selected_id.as_deref() == Some(id.as_str()) {
            return;
        }
        self.renaming = false;
        self.rename_id = None;
        self.delete_confirm_id = None;
        self.show_settings = false;
        self.show_hub = false;
        self.show_tasks = false;
        self.action_error = None;
        let _ = self.cmd_tx.send(Command::Select(id));
        TextInput::focus(&self.msg_input, window, cx);
        cx.notify();
    }

    fn on_send_click(
        &mut self,
        _: &ClickEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.send_message(cx);
        TextInput::focus(&self.msg_input, window, cx);
    }

    fn on_cancel_click(
        &mut self,
        _: &ClickEvent,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.action_error = None;
        let _ = self.cmd_tx.send(Command::Cancel);
        cx.notify();
    }

    fn on_rename_start(
        &mut self,
        _: &ClickEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some((id, title)) = self.selected_session() else {
            self.action_error = Some("没有可重命名的会话".into());
            cx.notify();
            return;
        };
        self.renaming = true;
        self.rename_id = Some(id);
        TextInput::set_value(&self.rename_input, one_line(&title), cx);
        TextInput::focus(&self.rename_input, window, cx);
        cx.notify();
    }

    fn on_rename_save(
        &mut self,
        _: &ClickEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.submit_rename(cx);
        if !self.renaming {
            TextInput::focus(&self.msg_input, window, cx);
        }
    }

    fn on_rename_cancel(
        &mut self,
        _: &ClickEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.renaming = false;
        self.rename_id = None;
        self.action_error = None;
        TextInput::focus(&self.msg_input, window, cx);
        cx.notify();
    }

    fn on_delete_start(
        &mut self,
        _: &ClickEvent,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some((id, _)) = self.selected_session() else {
            self.action_error = Some("没有可删除的会话".into());
            cx.notify();
            return;
        };
        if self
            .snapshot
            .detail
            .as_ref()
            .and_then(|detail| detail.latest_run.as_ref())
            .is_some_and(model::run_is_active)
        {
            self.action_error = Some("当前会话仍在运行，请先取消或等待完成".into());
            cx.notify();
            return;
        }
        self.renaming = false;
        self.rename_id = None;
        self.delete_confirm_id = Some(id);
        self.action_error = None;
        cx.notify();
    }

    fn on_delete_cancel(
        &mut self,
        _: &ClickEvent,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.delete_confirm_id = None;
        cx.notify();
    }

    fn on_delete_confirm(
        &mut self,
        _: &ClickEvent,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(id) = self.delete_confirm_id.take() else {
            return;
        };
        self.action_error = None;
        let _ = self.cmd_tx.send(Command::DeleteSession { id });
        cx.notify();
    }

    fn on_save_settings(
        &mut self,
        _: &ClickEvent,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.save_settings(cx);
    }

    fn on_toggle_vision_enabled(
        &mut self,
        _: &ClickEvent,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.vision_enabled = !self.vision_enabled;
        self.settings_notice = Some(if self.vision_enabled {
            "正在启用本地视觉模型并检查下载…".into()
        } else {
            "正在关闭本地视觉模型…".into()
        });
        self.save_settings(cx);
        cx.notify();
    }

    fn on_toggle_vision_auto_install(
        &mut self,
        _: &ClickEvent,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.vision_auto_install = !self.vision_auto_install;
        self.settings_notice = Some("正在保存视觉模型设置…".into());
        self.save_settings(cx);
        cx.notify();
    }

    fn toggle_vision_model(&mut self, id: String, cx: &mut Context<Self>) {
        if let Some(index) = self.vision_models.iter().position(|item| item == &id) {
            self.vision_models.remove(index);
        } else {
            self.vision_models.push(id);
        }
        self.settings_notice = Some("正在保存视觉模型选择…".into());
        self.save_settings(cx);
        cx.notify();
    }

    fn install_vision_model(&mut self, id: String, cx: &mut Context<Self>) {
        self.settings_notice = Some(format!("正在请求安装模型 {id}…"));
        self.settings_error = None;
        self.api_request(
            "vision_install",
            "POST",
            format!("/api/vision/models/{id}/install"),
            None,
        );
        cx.notify();
    }

    fn on_reload_settings(
        &mut self,
        _: &ClickEvent,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.settings_loaded = false;
        self.settings_error = None;
        self.settings_notice = Some("正在重新读取…".into());
        let _ = self.cmd_tx.send(Command::Retry);
        cx.notify();
    }

    fn on_submit_action(
        &mut self,
        _: &input::InputSubmit,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.show_settings || self.show_hub || self.show_tasks {
            return;
        }
        if self.renaming && TextInput::is_focused(&self.rename_input, window, cx) {
            self.submit_rename(cx);
        } else if TextInput::is_focused(&self.msg_input, window, cx) {
            self.send_message(cx);
            TextInput::focus(&self.msg_input, window, cx);
        }
    }

    fn render_title_bar(&mut self, cx: &mut Context<Self>) -> Div {
        let online = self.snapshot.online;
        let settings_label = if self.show_settings { "对话" } else { "设置" };
        let hub_label = if self.show_hub { "对话" } else { "功能" };
        div()
            .flex()
            .flex_row()
            .items_center()
            .h(dp(36.))
            .flex_none()
            .gap_2()
            .px_3()
            .bg(rgb(0x0d1117))
            .border_b_1()
            .border_color(rgb(BORDER))
            .child(
                div()
                    .id("title-drag")
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap_2()
                    .flex_1()
                    .min_w(px(0.))
                    .h_full()
                    .cursor_pointer()
                    .on_mouse_down(MouseButton::Left, |_, window, _| {
                        window.start_window_move();
                    })
                    .child(
                        div()
                            .text_sm()
                            .text_color(rgb(ACCENT))
                            .child("Pi Launcher"),
                    )
                    .child(
                        div()
                            .size(dp(8.))
                            .rounded(dp(4.))
                            .bg(rgb(if online { SUCCESS } else { DANGER })),
                    )
                    .child(
                        div()
                            .text_xs()
                            .text_color(rgb(MUTED))
                            .child(if online { "守护进程在线" } else { "守护进程离线" }),
                    ),
            )
            .child(action_button(
                "title-settings",
                settings_label,
                ButtonKind::Ghost,
                cx.listener(Self::on_toggle_settings),
            ))
            .child(action_button(
                "title-hub",
                hub_label,
                ButtonKind::Ghost,
                cx.listener(Self::on_toggle_hub),
            ))
            .child(action_button(
                "title-hide",
                "隐藏",
                ButtonKind::Ghost,
                cx.listener(Self::on_hide_click),
            ))
    }

    fn render_sidebar(&mut self, cx: &mut Context<Self>) -> Div {
        let sessions = self.snapshot.sessions.clone();
        let selected = self.snapshot.selected_id.clone();
        let online = self.snapshot.online;
        let selected_summary = sessions
            .iter()
            .find(|session| selected.as_deref() == Some(session.id.as_str()));
        let task_subtitle = selected_summary
            .map(|session| one_line(&session.title))
            .unwrap_or_else(|| "未选择会话".into());
        let active_tasks = self
            .snapshot
            .detail
            .as_ref()
            .map(|detail| {
                detail
                    .tasks
                    .iter()
                    .filter(|task| {
                        matches!(
                            task.get("status").and_then(Value::as_str),
                            Some("pending" | "running" | "dispatched")
                        )
                    })
                    .count()
            })
            .unwrap_or(0);
        let total_tasks = self
            .snapshot
            .detail
            .as_ref()
            .map(|detail| detail.tasks.len())
            .unwrap_or(0);
        let active_plans = self
            .snapshot
            .detail
            .as_ref()
            .map(|detail| {
                detail
                    .plans
                    .iter()
                    .filter(|plan| {
                        matches!(
                            plan.get("status").and_then(Value::as_str),
                            Some("running" | "paused")
                        )
                    })
                    .count()
            })
            .unwrap_or(0);
        let task_status = if active_tasks > 0 {
            format!("{active_tasks} 个进行中")
        } else if active_plans > 0 {
            format!("{active_plans} 个进行中")
        } else if total_tasks > 0 {
            format!("{total_tasks} 个任务")
        } else {
            "暂无任务".to_string()
        };
        let task_dot = if active_tasks > 0 || active_plans > 0 {
            ACCENT
        } else if self.show_tasks {
            SUCCESS
        } else {
            MUTED
        };
        let task_entry = div()
            .id("task-view-entry")
            .flex()
            .flex_row()
            .items_center()
            .gap_2()
            .w_full()
            .px_3()
            .py_2()
            .cursor_pointer()
            .bg(rgb(if self.show_tasks { 0x22304a } else { 0x111720 }))
            .border_b_1()
            .border_color(rgb(BORDER))
            .hover(|style| style.bg(rgb(0x1c2433)))
            .on_click(cx.listener(Self::on_toggle_tasks))
            .child(
                div()
                    .flex_none()
                    .size(dp(8.))
                    .rounded(dp(4.))
                    .bg(rgb(task_dot)),
            )
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(dp(1.))
                    .flex_1()
                    .min_w(px(0.))
                    .child(
                        div()
                            .text_sm()
                            .text_color(rgb(if self.show_tasks { TEXT } else { 0xc8d1de }))
                            .child("任务"),
                    )
                    .child(
                        div()
                            .w_full()
                            .truncate()
                            .text_xs()
                            .text_color(rgb(MUTED))
                            .child(format!("{task_subtitle} · {task_status}")),
                    ),
            );
        let session_rows: Vec<_> = sessions
            .into_iter()
            .map(|session| {
                let is_selected = selected.as_deref() == Some(session.id.as_str());
                let id = session.id.clone();
                let title = one_line(&session.title);
                let preview = session.preview.as_deref().map(one_line);
                let active = session.active;
                let mut row = div()
                    .id(format!("session-{}", session.id))
                    .flex()
                    .flex_col()
                    .gap(dp(2.))
                    .w_full()
                    .px_3()
                    .py_2()
                    .cursor_pointer()
                    .bg(rgb(if is_selected {
                        0x22304a
                    } else {
                        SIDEBAR
                    }))
                    .hover(|style| style.bg(rgb(0x1c2433)))
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.on_select_session(id.clone(), window, cx)
                    }))
                    .child(
                        div()
                            .flex()
                            .flex_row()
                            .items_center()
                            .gap_1()
                            .w_full()
                            .child(
                                div()
                                    .flex_1()
                                    .min_w(px(0.))
                                    .truncate()
                                    .text_sm()
                                    .text_color(rgb(if is_selected { TEXT } else { 0xc8d1de }))
                                    .child(title),
                            )
                            .when(active, |row| {
                                row.child(
                                    div()
                                        .flex_none()
                                        .text_xs()
                                        .text_color(rgb(ACCENT))
                                        .child("●"),
                                )
                            }),
                    );
                if let Some(preview) = preview {
                    row = row.child(
                        div()
                            .w_full()
                            .truncate()
                            .text_xs()
                            .text_color(rgb(MUTED))
                            .child(preview),
                    );
                }
                row
            })
            .collect();

        let mut sidebar = div()
            .flex()
            .flex_col()
            .w(dp(190.))
            .flex_none()
            .h_full()
            .bg(rgb(SIDEBAR))
            .border_r_1()
            .border_color(rgb(BORDER))
            .child(task_entry)
            .child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .justify_between()
                    .flex_none()
                    .px_3()
                    .py_2()
                    .border_b_1()
                    .border_color(rgb(BORDER))
                    .child(div().text_sm().text_color(rgb(MUTED)).child("会话"))
                    .child(action_button(
                        "new-session",
                        "+ 新建",
                        ButtonKind::Ghost,
                        cx.listener(Self::on_new_session),
                    )),
            )
            .child(
                div()
                    .id("session-list")
                    .flex()
                    .flex_col()
                    .flex_1()
                    .min_h(px(0.))
                    .overflow_y_scroll()
                    .children(session_rows),
            );
        if !online {
            sidebar = sidebar.child(
                div()
                    .flex_none()
                    .px_3()
                    .py_2()
                    .border_t_1()
                    .border_color(rgb(BORDER))
                    .text_xs()
                    .text_color(rgb(DANGER))
                    .child("守护进程未连接"),
            );
        }
        sidebar
    }

    fn render_session_header(&mut self, cx: &mut Context<Self>) -> Div {
        let selected = self.selected_session();
        let title = selected
            .as_ref()
            .map(|(_, title)| one_line(title))
            .unwrap_or_else(|| "新对话".into());
        let workdir = self
            .snapshot
            .detail
            .as_ref()
            .and_then(|detail| detail.workdir.clone());
        let mut header = div()
            .flex()
            .flex_row()
            .items_center()
            .gap_2()
            .flex_none()
            .min_h(dp(42.))
            .px_4()
            .py_2()
            .border_b_1()
            .border_color(rgb(BORDER));
        if self.renaming {
            header = header
                .child(
                    div()
                        .w(dp(220.))
                        .px_2()
                        .py(dp(4.))
                        .rounded(dp(5.))
                        .bg(rgb(INPUT_BG))
                        .border_1()
                        .border_color(rgb(BORDER))
                        .child(self.rename_input.clone()),
                )
                .child(action_button(
                    "rename-save",
                    "保存",
                    ButtonKind::Primary,
                    cx.listener(Self::on_rename_save),
                ))
                .child(action_button(
                    "rename-cancel",
                    "取消",
                    ButtonKind::Ghost,
                    cx.listener(Self::on_rename_cancel),
                ));
        } else {
            header = header.child(
                div()
                    .flex()
                    .flex_col()
                    .gap(dp(1.))
                    .flex_1()
                    .min_w(px(0.))
                    .child(
                        div()
                            .truncate()
                            .text_size(dp(15.))
                            .text_color(rgb(TEXT))
                            .child(title),
                    )
                    .when_some(workdir, |column, path| {
                        column.child(
                            div()
                                .truncate()
                                .text_size(dp(10.))
                                .text_color(rgb(MUTED))
                                .child(format!("工作区: {path}")),
                        )
                    }),
            );
            if let Some((session_id, _)) = selected.as_ref() {
                if self.delete_confirm_id.as_deref() == Some(session_id.as_str()) {
                    header = header
                        .child(
                            div()
                                .text_xs()
                                .text_color(rgb(DANGER))
                                .child("删除该会话及记录？"),
                        )
                        .child(action_button(
                            "delete-cancel",
                            "取消",
                            ButtonKind::Ghost,
                            cx.listener(Self::on_delete_cancel),
                        ))
                        .child(action_button(
                            "delete-confirm",
                            "确认删除",
                            ButtonKind::Danger,
                            cx.listener(Self::on_delete_confirm),
                        ));
                } else {
                    header = header
                        .child(action_button(
                            "rename-start",
                            "重命名",
                            ButtonKind::Ghost,
                            cx.listener(Self::on_rename_start),
                        ))
                        .child(action_button(
                            "delete-start",
                            "删除",
                            ButtonKind::Ghost,
                            cx.listener(Self::on_delete_start),
                        ));
                }
            }
        }
        header
    }

    fn render_thinking_block(
        &self,
        key: &str,
        text: &str,
        streaming: bool,
        cx: &mut Context<Self>,
    ) -> Div {
        let open = self.thinking_expanded.get(key).copied().unwrap_or(streaming);
        let toggle_key = key.to_string();
        let header = div()
            .id(format!("thinking-toggle-{key}"))
            .flex()
            .flex_row()
            .items_center()
            .gap_2()
            .w_full()
            .cursor_pointer()
            .hover(|style| style.opacity(0.86))
            .on_click(cx.listener(move |this, _, _, cx| {
                let current = this
                    .thinking_expanded
                    .get(&toggle_key)
                    .copied()
                    .unwrap_or(streaming);
                this.thinking_expanded
                    .insert(toggle_key.clone(), !current);
                cx.notify();
            }))
            .child(
                div()
                    .flex_none()
                    .text_xs()
                    .text_color(rgb(MUTED))
                    .child(if open { "▾" } else { "▸" }),
            )
            .child(
                div()
                    .flex_1()
                    .min_w(px(0.))
                    .text_xs()
                    .text_color(rgb(MUTED))
                    .child(if streaming {
                        format!("思考过程 · 生成中 · {} 字", text.chars().count())
                    } else {
                        format!("思考过程 · {} 字", text.chars().count())
                    }),
            );
        let mut block = div()
            .flex()
            .flex_col()
            .gap(dp(4.))
            .w_full()
            .px_3()
            .py_2()
            .rounded(dp(8.))
            .bg(rgb(0x111720))
            .border_1()
            .border_color(rgb(0x253041))
            .child(header);
        if open {
            let rendered = if streaming {
                format!("{}▍", text.trim_end())
            } else {
                text.to_string()
            };
            block = block.child(
                div()
                    .whitespace_normal()
                    .text_size(dp(12.))
                    .line_height(dp(18.))
                    .text_color(rgb(0x9aa7b8))
                    .child(rendered),
            );
        }
        block
    }

    fn render_messages(&mut self, cx: &mut Context<Self>) -> Stateful<Div> {
        let mut list = div()
            .flex()
            .flex_col()
            .gap_3()
            .w_full()
            .px_4()
            .py_3();

        if let Some(detail) = self.snapshot.detail.as_ref() {
            if detail.messages.is_empty() {
                list = list.child(
                    div()
                        .w_full()
                        .py_8()
                        .text_center()
                        .text_sm()
                        .text_color(rgb(MUTED))
                        .child("还没有消息。输入内容后按 Ctrl+Enter 发送。"),
                );
            }
            for message in &detail.messages {
                let hidden_raw_structured = detail.latest_run.as_ref().is_some_and(|run| {
                    message.role == "assistant"
                        && message.run_id.as_deref() == Some(run.run_id.as_str())
                        && run.output.as_ref().and_then(value_primary_text).is_none()
                        && run.output.as_ref().and_then(structured_extra).is_some()
                });
                let message_key = message
                    .run_id
                    .clone()
                    .unwrap_or_else(|| format!("msg:{}", message.id));
                let tool_events: Vec<&model::RunEventView> = message
                    .events
                    .iter()
                    .filter(|event| event.kind == "tool")
                    .collect();
                if hidden_raw_structured {
                    let mut column = div()
                        .flex()
                        .flex_col()
                        .gap_2()
                        .w_full()
                        .max_w(relative(0.9));
                    if message.role == "assistant" && !message.thinking_text.trim().is_empty() {
                        column = column.child(self.render_thinking_block(
                            &message_key,
                            &message.thinking_text,
                            false,
                            cx,
                        ));
                    }
                    for event in tool_events {
                        column = column.child(tool_call_block(event));
                    }
                    column = column.child(
                        div()
                            .px_3()
                            .py_2()
                            .rounded(dp(8.))
                            .bg(rgb(ASSISTANT_BUBBLE))
                            .border_1()
                            .border_color(rgb(BORDER))
                            .text_sm()
                            .text_color(rgb(MUTED))
                            .child("结构化结果已生成，请在「任务」中查看。"),
                    );
                    list = list
                        .child(div().flex().w_full().justify_start().child(column));
                    continue;
                }
                let is_user = message.role == "user";
                let is_warning = message.text.starts_with("⚠️");
                let is_muted = message.text == "（已取消）" || message.text == "（已完成）";
                let text_color = if is_warning {
                    DANGER
                } else if is_muted {
                    MUTED
                } else {
                    TEXT
                };
                let bubble = div()
                    .px_3()
                    .py_2()
                    .rounded(dp(8.))
                    .bg(rgb(if is_user {
                        USER_BUBBLE
                    } else {
                        ASSISTANT_BUBBLE
                    }))
                    .border_1()
                    .border_color(rgb(if is_user { 0x33415c } else { BORDER }))
                    .child(
                        div()
                            .whitespace_normal()
                            .text_size(dp(13.))
                            .line_height(dp(19.))
                            .text_color(rgb(text_color))
                            .child(message.text.clone()),
                    );
                if is_user {
                    list = list.child(
                        div()
                            .flex()
                            .w_full()
                            .justify_end()
                            .child(div().max_w(relative(0.9)).child(bubble)),
                    );
                } else {
                    let mut column = div()
                        .flex()
                        .flex_col()
                        .gap_2()
                        .w_full()
                        .max_w(relative(0.9));
                    if !message.thinking_text.trim().is_empty() {
                        column = column.child(self.render_thinking_block(
                            &message_key,
                            &message.thinking_text,
                            false,
                            cx,
                        ));
                    }
                    for event in tool_events {
                        column = column.child(tool_call_block(event));
                    }
                    column = column.child(bubble);
                    list = list
                        .child(div().flex().w_full().justify_start().child(column));
                }
            }
            if let Some(run) = detail.latest_run.as_ref() {
                let has_run_message = detail.messages.iter().any(|message| {
                    message.role == "assistant"
                        && message.run_id.as_deref() == Some(run.run_id.as_str())
                });
                if !has_run_message {
                    let active = model::run_is_active(run);
                    let thinking = run.thinking_text.trim();
                    let answer = if active {
                        streaming_text(&run.provisional_text)
                            .filter(|text| !text.trim().is_empty())
                    } else {
                        run.output
                            .as_ref()
                            .and_then(value_primary_text)
                            .filter(|text| !text.trim().is_empty())
                    };
                    let tool_events: Vec<&model::RunEventView> = run
                        .events
                        .iter()
                        .filter(|event| event.kind == "tool")
                        .collect();
                    if !thinking.is_empty() || answer.is_some() || !tool_events.is_empty() {
                        let mut column = div()
                            .flex()
                            .flex_col()
                            .gap_2()
                            .w_full()
                            .max_w(relative(0.9));
                        if !thinking.is_empty() {
                            column = column.child(self.render_thinking_block(
                                &run.run_id,
                                &run.thinking_text,
                                active,
                                cx,
                            ));
                        }
                        for event in tool_events {
                            column = column.child(tool_call_block(event));
                        }
                        if let Some(text) = answer {
                            column = column.child(answer_bubble(text, active));
                        }
                        list = list
                            .child(div().flex().w_full().justify_start().child(column));
                    }
                }
            }
        } else if self.snapshot.online {
            list = list.child(
                div()
                    .w_full()
                    .py_8()
                    .text_center()
                    .text_sm()
                    .text_color(rgb(MUTED))
                    .child("选择左侧会话，或直接输入消息开始新对话。"),
            );
        }

        div()
            .id("messages-scroll")
            .flex_1()
            .min_h(px(0.))
            .w_full()
            .overflow_y_scroll()
            .track_scroll(&self.messages_scroll)
            .child(list)
    }

    fn render_run_details(&self, run: &model::RunView) -> Option<Div> {
        let mut has_content = false;
        let mut card = div()
            .flex()
            .flex_col()
            .gap_2()
            .w_full()
            .p_3()
            .rounded(dp(8.))
            .bg(rgb(CARD))
            .border_1()
            .border_color(rgb(BORDER));
        if let Some(extra) = run.output.as_ref().and_then(structured_extra) {
            card = card.child(structured_block("结构化结果", &extra));
            has_content = true;
        }
        if let Some(details) = run
            .error
            .as_ref()
            .and_then(|error| error.get("details"))
            .filter(|details| !details.is_null())
        {
            card = card.child(json_block("错误详情", details));
            has_content = true;
        }
        if let Some(usage) = run.usage.as_ref().filter(|usage| usage_has_content(usage)) {
            card = card.child(usage_block(usage));
            has_content = true;
        }
        has_content.then_some(card)
    }

    fn load_computer_rules(&self) {
        self.api_request("computer_rules", "GET", "/api/computer/app-rules".into(), None);
    }

    fn render_computer_rules(&self, cx: &mut Context<Self>) -> Div {
        let mut panel = section("电脑操作应用规则");
        if let Some(data) = self.computer_rules.as_ref() {
            let env_blocked: Vec<String> = data
                .pointer("/env/blockedApps")
                .and_then(Value::as_array)
                .map(|items| {
                    items
                        .iter()
                        .filter_map(Value::as_str)
                        .map(str::to_string)
                        .collect()
                })
                .unwrap_or_default();
            let env_allowed: Vec<String> = data
                .pointer("/env/allowedApps")
                .and_then(Value::as_array)
                .map(|items| {
                    items
                        .iter()
                        .filter_map(Value::as_str)
                        .map(str::to_string)
                        .collect()
                })
                .unwrap_or_default();
            if !env_blocked.is_empty() || !env_allowed.is_empty() {
                panel = panel.child(
                    div()
                        .text_xs()
                        .text_color(rgb(MUTED))
                        .whitespace_normal()
                        .child(format!(
                            "环境变量（只读）：禁止 [{}] · 仅允许 [{}]",
                            env_blocked.join(", "),
                            env_allowed.join(", ")
                        )),
                );
            }
            let rules = data
                .get("rules")
                .and_then(Value::as_array)
                .cloned()
                .unwrap_or_default();
            if rules.is_empty() {
                panel = panel.child(
                    div()
                        .text_xs()
                        .text_color(rgb(MUTED))
                        .child("尚未配置持久化应用规则；默认不限制应用（仍受权限与前台确认约束）。"),
                );
            } else {
                for rule in rules {
                    let app_id = rule
                        .get("appId")
                        .and_then(Value::as_str)
                        .unwrap_or("")
                        .to_string();
                    if app_id.is_empty() {
                        continue;
                    }
                    let mode = rule
                        .get("mode")
                        .and_then(Value::as_str)
                        .unwrap_or("")
                        .to_string();
                    let (mode_label, mode_color) = if mode == "blocked" {
                        ("禁止", DANGER)
                    } else {
                        ("仅允许", SUCCESS)
                    };
                    let delete_id = app_id.clone();
                    panel = panel.child(
                        div()
                            .flex()
                            .flex_row()
                            .items_center()
                            .justify_between()
                            .gap_2()
                            .w_full()
                            .px_3()
                            .py_2()
                            .rounded(dp(6.))
                            .bg(rgb(CARD))
                            .border_1()
                            .border_color(rgb(BORDER))
                            .child(
                                div()
                                    .flex_1()
                                    .min_w(px(0.))
                                    .truncate()
                                    .text_sm()
                                    .text_color(rgb(TEXT))
                                    .child(app_id.clone()),
                            )
                            .child(
                                div()
                                    .flex_none()
                                    .text_xs()
                                    .text_color(rgb(mode_color))
                                    .child(mode_label),
                            )
                            .child(action_button(
                                format!("computer-rule-delete-{app_id}"),
                                "删除",
                                ButtonKind::Danger,
                                cx.listener(move |this, _, _, cx| {
                                    this.api_request(
                                        "computer_rule_mutation",
                                        "DELETE",
                                        format!(
                                            "/api/computer/app-rules/{}",
                                            url_encode_segment(&delete_id)
                                        ),
                                        None,
                                    );
                                    cx.notify();
                                }),
                            )),
                    );
                }
            }
        } else {
            panel = panel.child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap_2()
                    .child(
                        div()
                            .text_xs()
                            .text_color(rgb(MUTED))
                            .child("规则尚未加载或加载中…"),
                    )
                    .child(action_button(
                        "computer-rules-reload",
                        "重试",
                        ButtonKind::Ghost,
                        cx.listener(|this, _, _, cx| {
                            this.load_computer_rules();
                            cx.notify();
                        }),
                    )),
            );
        }
        panel = panel.child(
            div()
                .flex()
                .flex_row()
                .flex_wrap()
                .items_end()
                .gap_2()
                .w_full()
                .child(field(
                    "应用 ID / 包名（如 firefox）",
                    self.computer_rule_app.clone(),
                    dp(230.),
                ))
                .child(action_button(
                    "computer-rule-block",
                    "禁止该应用",
                    ButtonKind::Danger,
                    cx.listener(|this, _, _, cx| {
                        let app_id = TextInput::value(&this.computer_rule_app, cx)
                            .trim()
                            .to_string();
                        if app_id.is_empty() {
                            this.action_error = Some("请输入应用 ID 或包名".into());
                        } else {
                            this.action_error = None;
                            this.api_request(
                                "computer_rule_mutation",
                                "PUT",
                                format!(
                                    "/api/computer/app-rules/{}",
                                    url_encode_segment(&app_id)
                                ),
                                Some(json!({"mode": "blocked"})),
                            );
                        }
                        cx.notify();
                    }),
                ))
                .child(action_button(
                    "computer-rule-allow",
                    "仅允许该应用",
                    ButtonKind::Ghost,
                    cx.listener(|this, _, _, cx| {
                        let app_id = TextInput::value(&this.computer_rule_app, cx)
                            .trim()
                            .to_string();
                        if app_id.is_empty() {
                            this.action_error = Some("请输入应用 ID 或包名".into());
                        } else {
                            this.action_error = None;
                            this.api_request(
                                "computer_rule_mutation",
                                "PUT",
                                format!(
                                    "/api/computer/app-rules/{}",
                                    url_encode_segment(&app_id)
                                ),
                                Some(json!({"mode": "allowed"})),
                            );
                        }
                        cx.notify();
                    }),
                )),
        );
        panel.child(
            div()
                .text_xs()
                .text_color(rgb(MUTED))
                .whitespace_normal()
                .child("禁止规则优先于允许规则；应用规则作用于 open_app、pointer、keys、ui_action 等带目标应用的操作。"),
        )
    }

    fn render_tasks(&mut self, cx: &mut Context<Self>) -> Div {
        let mut view = div()
            .flex()
            .flex_col()
            .flex_1()
            .min_w(px(0.))
            .min_h(px(0.))
            .bg(rgb(BG));
        if let Some(error) = self.action_error.clone() {
            view = view.child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .justify_between()
                    .gap_2()
                    .flex_none()
                    .px_4()
                    .py_2()
                    .bg(rgb(0x241a1c))
                    .border_b_1()
                    .border_color(rgb(DANGER))
                    .child(
                        div()
                            .flex_1()
                            .min_w(px(0.))
                            .whitespace_normal()
                            .text_xs()
                            .text_color(rgb(DANGER))
                            .child(error),
                    )
                    .child(action_button(
                        "dismiss-error",
                        "知道了",
                        ButtonKind::Ghost,
                        cx.listener(Self::dismiss_error),
                    )),
            );
        }
        if !self.snapshot.pending_approvals.is_empty() {
            view = view.child(self.render_approvals(cx));
        }
        view = view.child(self.render_session_header(cx));
        let mut content = div()
            .id("tasks-scroll")
            .flex()
            .flex_col()
            .gap_3()
            .flex_1()
            .min_h(px(0.))
            .w_full()
            .overflow_y_scroll()
            .px_4()
            .py_4();
        if let Some(detail) = self.snapshot.detail.as_ref() {
            let mut has_any = false;
            if !detail.tasks.is_empty() {
                has_any = true;
                content = content.child(section(&format!("子任务 · {}", detail.tasks.len())));
                for task in &detail.tasks {
                    let id = task.get("id").and_then(Value::as_str).unwrap_or("").to_string();
                    let title = task
                        .get("title")
                        .and_then(Value::as_str)
                        .unwrap_or("子任务")
                        .to_string();
                    let instruction = task
                        .get("instruction")
                        .and_then(Value::as_str)
                        .unwrap_or("")
                        .to_string();
                    let status = task
                        .get("status")
                        .and_then(Value::as_str)
                        .unwrap_or("")
                        .to_string();
                    let assignee = task
                        .get("assigneeBotId")
                        .and_then(Value::as_str)
                        .unwrap_or("")
                        .to_string();
                    let task_session = task
                        .get("sessionId")
                        .and_then(Value::as_str)
                        .unwrap_or("")
                        .to_string();
                    let result = task
                        .get("result")
                        .and_then(Value::as_str)
                        .unwrap_or("")
                        .to_string();
                    let error = task
                        .get("error")
                        .and_then(Value::as_str)
                        .unwrap_or("")
                        .to_string();
                    let created = task
                        .get("createdAt")
                        .and_then(Value::as_str)
                        .unwrap_or("")
                        .to_string();
                    let color = task_status_color(&status);
                    let active = matches!(status.as_str(), "pending" | "running" | "dispatched");
                    let mut card = div()
                        .flex()
                        .flex_col()
                        .gap(dp(5.))
                        .w_full()
                        .p_3()
                        .rounded(dp(8.))
                        .bg(rgb(CARD))
                        .border_1()
                        .border_color(rgb(BORDER))
                        .child(
                            div()
                                .flex()
                                .flex_row()
                                .items_center()
                                .justify_between()
                                .gap_2()
                                .w_full()
                                .child(
                                    div()
                                        .flex()
                                        .flex_row()
                                        .items_center()
                                        .gap_2()
                                        .flex_1()
                                        .min_w(px(0.))
                                        .child(
                                            div()
                                                .flex_none()
                                                .size(dp(8.))
                                                .rounded(dp(4.))
                                                .bg(rgb(color)),
                                        )
                                        .child(
                                            div()
                                                .flex_1()
                                                .min_w(px(0.))
                                                .truncate()
                                                .text_sm()
                                                .text_color(rgb(TEXT))
                                                .child(title),
                                        ),
                                )
                                .child(
                                    div()
                                        .flex_none()
                                        .text_xs()
                                        .text_color(rgb(color))
                                        .child(task_status_label(&status)),
                                ),
                        );
                    let meta = if assignee.is_empty() {
                        format!("创建: {}", short_text(&created, 19))
                    } else {
                        format!(
                            "执行 Bot: {} · 创建: {}",
                            assignee,
                            short_text(&created, 19)
                        )
                    };
                    card = card.child(div().text_xs().text_color(rgb(MUTED)).child(meta));
                    if !instruction.trim().is_empty() {
                        card = card.child(
                            div()
                                .whitespace_normal()
                                .text_xs()
                                .text_color(rgb(MUTED))
                                .child(short_text(&instruction.trim(), 220)),
                        );
                    }
                    if !result.trim().is_empty() {
                        card = card.child(
                            div()
                                .whitespace_normal()
                                .text_xs()
                                .text_color(rgb(0xa9c9b8))
                                .child(format!("结果: {}", short_text(&result.trim(), 260))),
                        );
                    }
                    if !error.trim().is_empty() {
                        card = card.child(
                            div()
                                .whitespace_normal()
                                .text_xs()
                                .text_color(rgb(DANGER))
                                .child(format!("错误: {}", short_text(&error.trim(), 260))),
                        );
                    }
                    let mut actions = div().flex().flex_row().items_center().gap_2();
                    let mut has_actions = false;
                    if active {
                        has_actions = true;
                        let cancel_id = id.clone();
                        actions = actions.child(action_button(
                            format!("task-cancel-{id}"),
                            "取消任务",
                            ButtonKind::Danger,
                            cx.listener(move |this, _, _, cx| {
                                this.api_request(
                                    "task_action",
                                    "POST",
                                    format!("/api/tasks/{cancel_id}/cancel"),
                                    None,
                                );
                                cx.notify();
                            }),
                        ));
                    }
                    if !task_session.is_empty() {
                        has_actions = true;
                        let target = task_session.clone();
                        actions = actions.child(action_button(
                            format!("task-open-{id}"),
                            "查看对话",
                            ButtonKind::Primary,
                            cx.listener(move |this, _, window, cx| {
                                this.on_select_session(target.clone(), window, cx);
                            }),
                        ));
                    }
                    if has_actions {
                        card = card.child(actions);
                    }
                    content = content.child(card);
                }
            }
            if !detail.plans.is_empty() {
                has_any = true;
                content = content.child(section(&format!("群计划 · {}", detail.plans.len())));
                for plan in &detail.plans {
                    let id = plan.get("id").and_then(Value::as_str).unwrap_or("").to_string();
                    let title = plan
                        .get("title")
                        .and_then(Value::as_str)
                        .unwrap_or("协作计划")
                        .to_string();
                    let status = plan
                        .get("status")
                        .and_then(Value::as_str)
                        .unwrap_or("")
                        .to_string();
                    let error = plan
                        .get("error")
                        .and_then(Value::as_str)
                        .unwrap_or("")
                        .to_string();
                    let color = task_status_color(&status);
                    let mut card = div()
                        .flex()
                        .flex_col()
                        .gap(dp(5.))
                        .w_full()
                        .p_3()
                        .rounded(dp(8.))
                        .bg(rgb(CARD))
                        .border_1()
                        .border_color(rgb(BORDER))
                        .child(
                            div()
                                .flex()
                                .flex_row()
                                .items_center()
                                .justify_between()
                                .gap_2()
                                .w_full()
                                .child(
                                    div()
                                        .flex()
                                        .flex_row()
                                        .items_center()
                                        .gap_2()
                                        .flex_1()
                                        .min_w(px(0.))
                                        .child(
                                            div()
                                                .flex_none()
                                                .size(dp(8.))
                                                .rounded(dp(4.))
                                                .bg(rgb(color)),
                                        )
                                        .child(
                                            div()
                                                .flex_1()
                                                .min_w(px(0.))
                                                .truncate()
                                                .text_sm()
                                                .text_color(rgb(TEXT))
                                                .child(title),
                                        ),
                                )
                                .child(
                                    div()
                                        .flex_none()
                                        .text_xs()
                                        .text_color(rgb(color))
                                        .child(task_status_label(&status)),
                                ),
                        );
                    if !error.trim().is_empty() {
                        card = card.child(
                            div()
                                .whitespace_normal()
                                .text_xs()
                                .text_color(rgb(DANGER))
                                .child(short_text(&error.trim(), 260)),
                        );
                    }
                    let plan_tasks = plan
                        .get("tasks")
                        .and_then(Value::as_array)
                        .cloned()
                        .unwrap_or_default();
                    for step in &plan_tasks {
                        let step_title = step
                            .get("title")
                            .and_then(Value::as_str)
                            .unwrap_or("步骤");
                        let step_status = step
                            .get("status")
                            .and_then(Value::as_str)
                            .unwrap_or("");
                        let step_color = task_status_color(step_status);
                        let detail_text = step
                            .get("error")
                            .and_then(Value::as_str)
                            .or_else(|| step.get("result").and_then(Value::as_str))
                            .map(|text| short_text(&one_line(text), 160))
                            .unwrap_or_default();
                        let mut row = div()
                            .flex()
                            .flex_row()
                            .items_center()
                            .gap_2()
                            .w_full()
                            .child(
                                div()
                                    .flex_none()
                                    .size(dp(6.))
                                    .rounded_full()
                                    .bg(rgb(step_color)),
                            )
                            .child(
                                div()
                                    .flex_1()
                                    .min_w(px(0.))
                                    .truncate()
                                    .text_xs()
                                    .text_color(rgb(TEXT))
                                    .child(step_title.to_string()),
                            );
                        if !detail_text.is_empty() {
                            row = row.child(
                                div()
                                    .max_w(relative(0.35))
                                    .truncate()
                                    .text_xs()
                                    .text_color(rgb(MUTED))
                                    .child(detail_text),
                            );
                        }
                        row = row.child(
                            div()
                                .flex_none()
                                .text_xs()
                                .text_color(rgb(step_color))
                                .child(task_status_label(step_status)),
                        );
                        card = card.child(row);
                    }
                    if let Some(graph) = plan.get("dependencyGraph") {
                        let graph_key = format!("task-plan-graph-{id}");
                        if let Some(widget) = render_dependency_graph_widget(graph, &graph_key) {
                            card = card.child(widget);
                        }
                    }
                    let mut actions = div().flex().flex_row().items_center().gap_2();
                    let mut has_actions = false;
                    if status == "draft" {
                        has_actions = true;
                        let action_id = id.clone();
                        actions = actions.child(action_button(
                            format!("task-plan-run-{id}"),
                            "运行",
                            ButtonKind::Primary,
                            cx.listener(move |this, _, _, cx| {
                                this.api_request(
                                    "task_action",
                                    "POST",
                                    format!("/api/group-plans/{action_id}/run"),
                                    None,
                                );
                                cx.notify();
                            }),
                        ));
                    }
                    if status == "running" {
                        has_actions = true;
                        let action_id = id.clone();
                        actions = actions.child(action_button(
                            format!("task-plan-pause-{id}"),
                            "暂停",
                            ButtonKind::Ghost,
                            cx.listener(move |this, _, _, cx| {
                                this.api_request(
                                    "task_action",
                                    "POST",
                                    format!("/api/group-plans/{action_id}/pause"),
                                    None,
                                );
                                cx.notify();
                            }),
                        ));
                    }
                    if status == "paused" {
                        has_actions = true;
                        let action_id = id.clone();
                        actions = actions.child(action_button(
                            format!("task-plan-resume-{id}"),
                            "继续",
                            ButtonKind::Primary,
                            cx.listener(move |this, _, _, cx| {
                                this.api_request(
                                    "task_action",
                                    "POST",
                                    format!("/api/group-plans/{action_id}/resume"),
                                    None,
                                );
                                cx.notify();
                            }),
                        ));
                    }
                    if matches!(status.as_str(), "running" | "paused" | "draft") {
                        has_actions = true;
                        let action_id = id.clone();
                        actions = actions.child(action_button(
                            format!("task-plan-cancel-{id}"),
                            "取消",
                            ButtonKind::Danger,
                            cx.listener(move |this, _, _, cx| {
                                this.api_request(
                                    "task_action",
                                    "POST",
                                    format!("/api/group-plans/{action_id}/cancel"),
                                    None,
                                );
                                cx.notify();
                            }),
                        ));
                    }
                    if matches!(status.as_str(), "failed" | "cancelled") {
                        has_actions = true;
                        let action_id = id.clone();
                        actions = actions.child(action_button(
                            format!("task-plan-retry-{id}"),
                            "重试",
                            ButtonKind::Primary,
                            cx.listener(move |this, _, _, cx| {
                                this.api_request(
                                    "task_action",
                                    "POST",
                                    format!("/api/group-plans/{action_id}/retry"),
                                    None,
                                );
                                cx.notify();
                            }),
                        ));
                    }
                    if has_actions {
                        card = card.child(actions);
                    }
                    content = content.child(card);
                }
            }
            if let Some(graph) = detail.workflow_graph.as_ref() {
                let step_count = graph
                    .get("nodes")
                    .and_then(Value::as_array)
                    .map(|nodes| nodes.len())
                    .unwrap_or(0);
                if let Some(widget) = render_dependency_graph_widget(graph, "workflow-graph") {
                    has_any = true;
                    content = content.child(
                        div()
                            .flex_none()
                            .w_full()
                            .p_3()
                            .rounded(dp(8.))
                            .bg(rgb(PANEL))
                            .border_1()
                            .border_color(rgb(BORDER))
                            .child(
                                div()
                                    .pb_1()
                                    .text_xs()
                                    .text_color(rgb(MUTED))
                                    .child(format!("工作流计划 · {step_count} 步")),
                            )
                            .child(widget),
                    );
                }
            }
            if !detail.computer_steps.is_empty() {
                has_any = true;
                content = content
                    .child(section("电脑操作步骤"))
                    .child(render_computer_steps(&detail.computer_steps));
            }
            if let Some(run) = detail.latest_run.as_ref() {
                if let Some(details) = self.render_run_details(run) {
                    has_any = true;
                    content = content
                        .child(section("本轮附加信息"))
                        .child(details);
                }
            }
            if !has_any {
                content = content.child(
                    div()
                        .py_8()
                        .text_center()
                        .text_xs()
                        .text_color(rgb(MUTED))
                        .child("发送消息后，可在这里查看计划、子任务与用量。Bot 派发子任务后会动态显示。"),
                );
            }
        } else {
            content = content.child(
                div()
                    .py_8()
                    .text_center()
                    .text_sm()
                    .text_color(rgb(MUTED))
                    .child("选择左侧会话查看任务。"),
            );
        }
        content = content.child(self.render_computer_rules(cx));
        view.child(content)
    }

    fn render_chat(&mut self, cx: &mut Context<Self>) -> Div {
        let mut view = div()
            .flex()
            .flex_col()
            .flex_1()
            .min_w(px(0.))
            .min_h(px(0.))
            .bg(rgb(BG));
        if !self.snapshot.online {
            let reason = self
                .snapshot
                .offline_reason
                .clone()
                .unwrap_or_else(|| "正在连接本地守护进程".into());
            view = view.child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .justify_between()
                    .gap_2()
                    .flex_none()
                    .px_4()
                    .py_2()
                    .bg(rgb(0x241a1c))
                    .border_b_1()
                    .border_color(rgb(DANGER))
                    .child(
                        div()
                            .flex_1()
                            .min_w(px(0.))
                            .whitespace_normal()
                            .text_xs()
                            .text_color(rgb(DANGER))
                            .child(format!("本地守护进程未连接：{reason}")),
                    )
                    .child(action_button(
                        "retry-offline",
                        "重试",
                        ButtonKind::Ghost,
                        cx.listener(Self::on_reload_settings),
                    )),
            );
        }
        if let Some(error) = self.action_error.clone() {
            view = view.child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .justify_between()
                    .gap_2()
                    .flex_none()
                    .px_4()
                    .py_2()
                    .bg(rgb(0x241a1c))
                    .border_b_1()
                    .border_color(rgb(DANGER))
                    .child(
                        div()
                            .flex_1()
                            .min_w(px(0.))
                            .whitespace_normal()
                            .text_xs()
                            .text_color(rgb(DANGER))
                            .child(error),
                    )
                    .child(action_button(
                        "dismiss-error",
                        "知道了",
                        ButtonKind::Ghost,
                        cx.listener(Self::dismiss_error),
                    )),
            );
        }
        if !self.snapshot.pending_approvals.is_empty() {
            let count = self.snapshot.pending_approvals.len();
            view = view.child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .justify_between()
                    .gap_2()
                    .flex_none()
                    .px_4()
                    .py_2()
                    .bg(rgb(0x1c1b14))
                    .border_b_1()
                    .border_color(rgb(ACCENT))
                    .child(
                        div()
                            .flex_1()
                            .min_w(px(0.))
                            .text_xs()
                            .text_color(rgb(ACCENT))
                            .child(format!("有 {count} 项工具调用等待审批")),
                    )
                    .child(action_button(
                        "open-approval-tasks",
                        "查看任务",
                        ButtonKind::Primary,
                        cx.listener(Self::on_toggle_tasks),
                    )),
            );
        }
        view = view.child(self.render_session_header(cx));
        if let Some(card) = self.render_user_question_bar(cx) {
            view = view.child(card);
        }
        if let Some(bar) = self.render_computer_control_bar(cx) {
            view = view.child(bar);
        }
        view.child(self.render_messages(cx))
            .child(self.render_composer(cx))
    }

    fn render_user_question_bar(&mut self, cx: &mut Context<Self>) -> Option<Div> {
        let (question, run_active) = {
            let run = self.snapshot.detail.as_ref()?.latest_run.as_ref()?;
            (run.user_question.clone()?, model::run_is_active(run))
        };
        if !run_active {
            return None;
        }
        let qid = question
            .get("id")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();
        let prompt = question
            .get("prompt")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();
        let handoff = question
            .get("handoff")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        let recommended = question
            .get("recommendedId")
            .and_then(Value::as_str)
            .unwrap_or("");
        let options = question
            .get("options")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
        let mut card = div()
            .flex()
            .flex_col()
            .gap_2()
            .flex_none()
            .px_4()
            .py_2()
            .bg(rgb(0x1c1b14))
            .border_b_1()
            .border_color(rgb(ACCENT))
            .child(
                div()
                    .text_xs()
                    .text_color(rgb(ACCENT))
                    .child(if handoff {
                        "需要人工接管电脑 · 登录 / 验证码 / 手动步骤"
                    } else {
                        "需要你的回答"
                    }),
            )
            .child(
                div()
                    .whitespace_normal()
                    .text_sm()
                    .text_color(rgb(TEXT))
                    .child(prompt),
            );
        if !options.is_empty() {
            let mut row = div().flex().flex_row().items_center().flex_wrap().gap_1();
            for option in options {
                let option_id = option
                    .get("id")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_string();
                if option_id.is_empty() {
                    continue;
                }
                let label = option
                    .get("label")
                    .and_then(Value::as_str)
                    .unwrap_or(&option_id)
                    .to_string();
                let description = option
                    .get("description")
                    .and_then(Value::as_str)
                    .filter(|value| !value.is_empty());
                let text = match description {
                    Some(description) => format!("{label} · {description}"),
                    None => label,
                };
                let id_for_click = qid.clone();
                let option_for_click = option_id.clone();
                row = row.child(action_button(
                    format!("question-option-{qid}-{option_id}"),
                    short_text(&one_line(&text), 60),
                    if option_id == recommended {
                        ButtonKind::Primary
                    } else {
                        ButtonKind::Ghost
                    },
                    cx.listener(move |this, _, _, cx| {
                        this.on_question_option(id_for_click.clone(), option_for_click.clone(), cx)
                    }),
                ));
            }
            card = card.child(row);
        }
        let mut input_row = div()
            .flex()
            .flex_row()
            .items_center()
            .gap_2()
            .w_full()
            .child(
                div()
                    .flex_1()
                    .min_w(px(0.))
                    .px(dp(8.))
                    .py(dp(4.))
                    .rounded(dp(5.))
                    .bg(rgb(INPUT_BG))
                    .border_1()
                    .border_color(rgb(BORDER))
                    .child(self.question_input.clone()),
            );
        let submit_id = qid.clone();
        input_row = input_row.child(action_button(
            "question-submit",
            if handoff { "已完成并继续" } else { "发送回答" },
            ButtonKind::Primary,
            cx.listener(move |this, _, _, cx| {
                this.on_question_submit(submit_id.clone(), handoff, cx)
            }),
        ));
        let skip_id = qid.clone();
        input_row = input_row.child(action_button(
            "question-skip",
            "跳过",
            ButtonKind::Ghost,
            cx.listener(move |this, _, _, cx| this.on_question_skip(skip_id.clone(), cx)),
        ));
        Some(card.child(input_row))
    }

    fn render_computer_control_bar(&mut self, cx: &mut Context<Self>) -> Option<Div> {
        let (stopped, paused, activity_state, confirmation, description, run_id, has_events) = {
            let run = self.snapshot.detail.as_ref()?.latest_run.as_ref()?;
            if !model::run_is_active(run) {
                return None;
            }
            let mut last_computer_event: Option<&model::RunEventView> = None;
            for event in &run.events {
                if event
                    .tool_name
                    .as_deref()
                    .map(is_computer_tool_name)
                    .unwrap_or(false)
                {
                    last_computer_event = Some(event);
                }
            }
            let description = if let Some(last) = last_computer_event {
                let tool = last.tool_name.as_deref().unwrap_or("电脑工具");
                let action = last
                    .args
                    .as_ref()
                    .and_then(|args| args.get("action").and_then(Value::as_str))
                    .map(|value| format!(" · {value}"))
                    .unwrap_or_default();
                let status = match last.status.as_str() {
                    "completed" | "ok" => "完成",
                    "failed" | "error" => "失败",
                    "running" | "requested" => "执行中",
                    other => other,
                };
                format!("电脑操作进行中 · {tool}{action} · {status}")
            } else {
                "电脑操作控制".to_string()
            };
            (
                run.computer_stopped,
                run.computer_paused,
                run.computer_activity_state.clone(),
                run.computer_confirmation.clone(),
                description,
                run.run_id.clone(),
                last_computer_event.is_some(),
            )
        };
        if stopped {
            if !has_events && confirmation.is_none() {
                return None;
            }
            return Some(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .justify_between()
                    .gap_2()
                    .flex_none()
                    .px_4()
                    .py_2()
                    .bg(rgb(0x241a1c))
                    .border_b_1()
                    .border_color(rgb(DANGER))
                    .child(
                        div()
                            .flex_1()
                            .min_w(px(0.))
                            .truncate()
                            .text_xs()
                            .text_color(rgb(DANGER))
                            .child("已停止本任务的电脑操作（后续电脑工具调用将被拒绝）"),
                    ),
            );
        }
        let has_control_state = paused || confirmation.is_some() || activity_state.is_some();
        if !has_events && !has_control_state {
            return None;
        }
        if let Some(confirmation) = confirmation {
            let conf_id = confirmation
                .get("id")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string();
            let tool = confirmation
                .get("tool")
                .and_then(Value::as_str)
                .unwrap_or("电脑工具");
            let action = confirmation
                .get("action")
                .and_then(Value::as_str)
                .map(|value| format!(" · {value}"))
                .unwrap_or_default();
            let app_value = confirmation
                .get("app")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|value| !value.is_empty());
            let app = app_value
                .map(|value| format!(" · 应用 {value}"))
                .unwrap_or_default();
            let window = confirmation
                .get("windowTitle")
                .and_then(Value::as_str)
                .filter(|value| !value.is_empty())
                .map(|value| format!(" · 窗口 {value}"))
                .unwrap_or_default();
            let info = format!(
                "等待前台确认 · {tool}{action}{app}{window}（继续前需要将目标窗口带到前台或注入前台输入）"
            );
            let mut buttons = div().flex().flex_row().items_center().flex_wrap().gap_1();
            let mut decisions: Vec<(&str, &'static str, ButtonKind)> = vec![
                ("允许本次", "allow", ButtonKind::Primary),
                ("本次运行允许", "allow_run", ButtonKind::Ghost),
            ];
            if app_value.is_some() {
                decisions.push(("本应用免确认", "allow_app", ButtonKind::Ghost));
            }
            decisions.push(("跳过", "skip", ButtonKind::Ghost));
            for (label, decision, kind) in decisions {
                let id = conf_id.clone();
                buttons = buttons.child(action_button(
                    format!("computer-confirm-{decision}"),
                    label,
                    kind,
                    cx.listener(move |this, _, _, cx| {
                        this.on_computer_confirmation(id.clone(), decision, cx)
                    }),
                ));
            }
            let pause_run_id = run_id.clone();
            buttons = buttons.child(action_button(
                if paused {
                    "computer-resume-pending"
                } else {
                    "computer-pause-pending"
                },
                if paused { "继续" } else { "暂停" },
                ButtonKind::Ghost,
                cx.listener(move |this, _, _, cx| {
                    if paused {
                        this.on_computer_resume(pause_run_id.clone(), cx)
                    } else {
                        this.on_computer_pause(pause_run_id.clone(), cx)
                    }
                }),
            ));
            let stop_run_id = run_id.clone();
            buttons = buttons.child(action_button(
                "computer-stop-pending",
                "停止电脑操作",
                ButtonKind::Danger,
                cx.listener(move |this, _, _, cx| {
                    this.on_computer_stop(stop_run_id.clone(), cx)
                }),
            ));
            buttons = buttons.child(action_button(
                "computer-emergency-stop-pending",
                "急停全部",
                ButtonKind::Danger,
                cx.listener(|this, _, _, cx| this.on_computer_emergency_stop(cx)),
            ));
            return Some(
                div()
                    .flex()
                    .flex_col()
                    .gap_2()
                    .flex_none()
                    .px_4()
                    .py_2()
                    .bg(rgb(0x241a1c))
                    .border_b_1()
                    .border_color(rgb(DANGER))
                    .child(
                        div()
                            .w_full()
                            .whitespace_normal()
                            .text_xs()
                            .text_color(rgb(DANGER))
                            .child(info),
                    )
                    .child(buttons),
            );
        }
        if let Some(activity) = activity_state.as_deref() {
            if !paused {
                let locked = activity == "locked";
                let text = if locked {
                    "屏幕已锁定，等待解锁后继续电脑操作"
                } else {
                    "检测到用户正在操作电脑，自动等待空闲后继续"
                };
                let stop_id = run_id.clone();
                let mut buttons = div().flex().flex_row().items_center().flex_wrap().gap_1();
                buttons = buttons.child(action_button(
                    "computer-stop-activity",
                    "停止电脑操作",
                    ButtonKind::Danger,
                    cx.listener(move |this, _, _, cx| {
                        this.on_computer_stop(stop_id.clone(), cx)
                    }),
                ));
                buttons = buttons.child(action_button(
                    "computer-emergency-stop-activity",
                    "急停全部",
                    ButtonKind::Danger,
                    cx.listener(|this, _, _, cx| this.on_computer_emergency_stop(cx)),
                ));
                return Some(
                    div()
                        .flex()
                        .flex_row()
                        .items_center()
                        .justify_between()
                        .gap_2()
                        .flex_none()
                        .px_4()
                        .py_2()
                        .bg(rgb(if locked { 0x241a1c } else { 0x1c1b14 }))
                        .border_b_1()
                        .border_color(rgb(if locked { DANGER } else { ACCENT }))
                        .child(
                            div()
                                .flex_1()
                                .min_w(px(0.))
                                .truncate()
                                .text_xs()
                                .text_color(rgb(if locked { DANGER } else { ACCENT }))
                                .child(text),
                        )
                        .child(buttons),
                );
            }
        }
        let mut buttons = div().flex().flex_row().items_center().flex_wrap().gap_1();
        if paused {
            let resume_id = run_id.clone();
            buttons = buttons.child(action_button(
                "computer-resume-run",
                "继续电脑操作",
                ButtonKind::Primary,
                cx.listener(move |this, _, _, cx| {
                    this.on_computer_resume(resume_id.clone(), cx)
                }),
            ));
        } else {
            let pause_id = run_id.clone();
            buttons = buttons.child(action_button(
                "computer-pause-run",
                "暂停",
                ButtonKind::Ghost,
                cx.listener(move |this, _, _, cx| {
                    this.on_computer_pause(pause_id.clone(), cx)
                }),
            ));
        }
        let stop_id = run_id.clone();
        buttons = buttons.child(action_button(
            "computer-stop-run",
            "停止电脑操作",
            ButtonKind::Danger,
            cx.listener(move |this, _, _, cx| this.on_computer_stop(stop_id.clone(), cx)),
        ));
        buttons = buttons.child(action_button(
            "computer-emergency-stop-run",
            "急停全部",
            ButtonKind::Danger,
            cx.listener(|this, _, _, cx| this.on_computer_emergency_stop(cx)),
        ));
        let description = if paused {
            "电脑操作已暂停（后续调用等待继续）".to_string()
        } else {
            description
        };
        Some(
            div()
                .flex()
                .flex_row()
                .items_center()
                .justify_between()
                .gap_2()
                .flex_none()
                .px_4()
                .py_2()
                .bg(rgb(if paused { 0x241a1c } else { 0x1c1b14 }))
                .border_b_1()
                .border_color(rgb(if paused { DANGER } else { ACCENT }))
                .child(
                    div()
                        .flex_1()
                        .min_w(px(0.))
                        .truncate()
                        .text_xs()
                        .text_color(rgb(if paused { DANGER } else { ACCENT }))
                        .child(description),
                )
                .child(buttons),
        )
    }

    fn approval_card(&mut self, approval: &model::ApprovalView, cx: &mut Context<Self>) -> Div {
        let session_title = self
            .snapshot
            .sessions
            .iter()
            .find(|session| session.id == approval.session_id)
            .map(|session| one_line(&session.title))
            .unwrap_or_else(|| short_text(&approval.session_id, 16));
        let sensitive_config = approval.tool_name == "settings_update"
            && patch_touches_sensitive(&approval.args);
        let args_text = short_text(
            &one_line(&value_display_text(&approval.args)),
            if sensitive_config { 300 } else { 160 },
        );
        let id = approval.id.clone();
        let mut buttons = div()
            .flex()
            .flex_row()
            .items_center()
            .gap_1()
            .flex_wrap();
        if sensitive_config {
            let request_id = id.clone();
            buttons = buttons.child(action_button(
                format!("approval-{}-once", approval.id),
                "允许一次",
                ButtonKind::Primary,
                cx.listener(move |this, _, _, cx| {
                    this.on_approval_decision(request_id.clone(), "approve", Some("once"), cx)
                }),
            ));
        } else {
            for (label, scope, kind) in [
                ("允许一次", "once", ButtonKind::Primary),
                ("本会话", "session", ButtonKind::Ghost),
                ("本Bot", "bot", ButtonKind::Ghost),
                ("始终允许", "global", ButtonKind::Ghost),
            ] {
                let request_id = id.clone();
                buttons = buttons.child(action_button(
                    format!("approval-{}-{scope}", approval.id),
                    label,
                    kind,
                    cx.listener(move |this, _, _, cx| {
                        this.on_approval_decision(
                            request_id.clone(),
                            "approve",
                            Some(scope),
                            cx,
                        )
                    }),
                ));
            }
        }
        let deny_id = id.clone();
        buttons = buttons.child(action_button(
            format!("approval-deny-{}", approval.id),
            "拒绝",
            ButtonKind::Danger,
            cx.listener(move |this, _, _, cx| {
                this.on_approval_decision(deny_id.clone(), "deny", None, cx)
            }),
        ));
        let mut card = div()
            .flex()
            .flex_col()
            .gap_1()
            .w_full()
            .px_3()
            .py_2()
            .rounded(dp(6.))
            .bg(rgb(CARD))
            .border_1()
            .border_color(rgb(ACCENT));
        card = card
            .child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .justify_between()
                    .gap_2()
                    .child(
                        div()
                            .text_sm()
                            .text_color(rgb(ACCENT))
                            .child(format!("待审批 · {}", approval.tool_name)),
                    )
                    .child(
                        div()
                            .text_xs()
                            .text_color(rgb(MUTED))
                            .truncate()
                            .child(session_title),
                    ),
            )
            .child(
                div()
                    .whitespace_normal()
                    .text_xs()
                    .text_color(rgb(TEXT))
                    .child(args_text),
            )
            .child(buttons);
        if sensitive_config {
            card = card.child(
                div()
                    .text_xs()
                    .text_color(rgb(ACCENT))
                    .whitespace_normal()
                    .child("敏感配置变更（policy / sandbox / 模型或 Provider）：每次都需要单独批准，不会记住授权。"),
            );
        }
        card
    }

    fn render_approvals(&mut self, cx: &mut Context<Self>) -> Div {
        let pending = self.snapshot.pending_approvals.clone();
        let mut container = div()
            .flex()
            .flex_col()
            .gap_2()
            .flex_none()
            .px_4()
            .py_2()
            .bg(rgb(0x1c1b14))
            .border_b_1()
            .border_color(rgb(ACCENT));
        for approval in pending.iter().take(3) {
            container = container.child(self.approval_card(approval, cx));
        }
        if pending.len() > 3 {
            container = container.child(
                div()
                    .text_xs()
                    .text_color(rgb(MUTED))
                    .child(format!("另有 {} 项待审批，可在「记录」标签处理", pending.len() - 3)),
            );
        }
        container
    }

    fn dismiss_error(&mut self, _: &ClickEvent, _window: &mut Window, cx: &mut Context<Self>) {
        self.action_error = None;
        cx.notify();
    }

    fn render_composer(&mut self, cx: &mut Context<Self>) -> Div {
        let active_run = self
            .snapshot
            .detail
            .as_ref()
            .and_then(|detail| detail.latest_run.as_ref())
            .filter(|run| model::run_is_active(run) && !run.cancel_requested);
        div()
            .flex()
            .flex_col()
            .gap_2()
            .flex_none()
            .px_4()
            .py_3()
            .bg(rgb(PANEL))
            .border_t_1()
            .border_color(rgb(BORDER))
            .child(
                div()
                    .flex()
                    .flex_row()
                    .items_end()
                    .gap_2()
                    .w_full()
                    .child(
                        div()
                            .flex_1()
                            .min_w(px(0.))
                            .px_3()
                            .py(dp(6.))
                            .rounded(dp(6.))
                            .bg(rgb(INPUT_BG))
                            .border_1()
                            .border_color(rgb(BORDER))
                            .child(self.msg_input.clone()),
                    )
                    .when_some(active_run, |row, _| {
                        row.child(action_button(
                            "cancel-btn",
                            "取消",
                            ButtonKind::Danger,
                            cx.listener(Self::on_cancel_click),
                        ))
                    })
                    .when(active_run.is_none(), |row| {
                        row.child(action_button(
                            "send-btn",
                            "发送",
                            ButtonKind::Primary,
                            cx.listener(Self::on_send_click),
                        ))
                    }),
            )
            .child(
                div()
                    .text_xs()
                    .text_color(rgb(MUTED))
                    .child("Enter 换行 · Ctrl+Enter 发送 · Esc 收起窗口"),
            )
    }

    fn render_security_presets(&self, total_tools: usize, cx: &mut Context<Self>) -> Div {
        let presets = self
            .snapshot
            .settings
            .as_ref()
            .map(|payload| payload.security_presets.clone())
            .unwrap_or_default();
        let active = if self.security_preset.trim().is_empty() {
            "custom"
        } else {
            self.security_preset.trim()
        };
        let mut section_div = section("安全等级").child(
            div()
                .text_xs()
                .text_color(rgb(MUTED))
                .whitespace_normal()
                .child(
                    "一键配置全部能力权限与 MCP 策略；单独修改下方任一工具会切换为「自定义」。危险命令、敏感配置、域名白名单、沙箱与前台确认始终生效。",
                ),
        );
        if active == "custom" {
            section_div = section_div.child(
                div()
                    .px_3()
                    .py_2()
                    .rounded(dp(6.))
                    .bg(rgb(0x2b2320))
                    .border_1()
                    .border_color(rgb(ACCENT))
                    .text_xs()
                    .text_color(rgb(ACCENT))
                    .child("当前：自定义（逐项权限）"),
            );
        }
        for preset in presets {
            let preset_id = preset.id.clone();
            let is_active = active == preset.id;
            let risk_color = match preset.risk.as_str() {
                "高" => DANGER,
                "中高" => ACCENT,
                _ => MUTED,
            };
            let mcp_label = match preset.mcp_permission.as_str() {
                "never" => "MCP 禁用",
                "ask" => "MCP 变更需确认",
                "always" => "MCP 全自动",
                _ => "MCP 默认",
            };
            let title = format!(
                "{}{} · 允许 {}/{} · 自动批准 {}",
                if is_active { "✓ " } else { "" },
                preset.label,
                preset.allowed_count,
                total_tools,
                preset.auto_count
            );
            let meta = format!(
                "风险 {} · {}{}",
                preset.risk,
                mcp_label,
                if preset.recommended { " · 推荐" } else { "" }
            );
            section_div = section_div.child(
                div()
                    .id(format!("security-preset-{}", preset.id))
                    .flex()
                    .flex_col()
                    .gap_1()
                    .w_full()
                    .px_3()
                    .py_2()
                    .rounded(dp(6.))
                    .bg(rgb(if is_active { 0x232c3a } else { CARD }))
                    .border_1()
                    .border_color(rgb(if is_active { ACCENT } else { BORDER }))
                    .cursor_pointer()
                    .hover(|style| style.opacity(0.88))
                    .active(|style| style.opacity(0.72))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.apply_security_preset(preset_id.clone(), cx)
                    }))
                    .child(
                        div()
                            .flex()
                            .flex_row()
                            .items_center()
                            .justify_between()
                            .gap_2()
                            .w_full()
                            .child(
                                div()
                                    .text_sm()
                                    .text_color(rgb(if is_active { ACCENT } else { TEXT }))
                                    .child(title),
                            )
                            .child(
                                div()
                                    .flex_none()
                                    .text_xs()
                                    .text_color(rgb(risk_color))
                                    .child(meta),
                            ),
                    )
                    .child(
                        div()
                            .whitespace_normal()
                            .text_xs()
                            .text_color(rgb(MUTED))
                            .child(preset.description),
                    ),
            );
        }
        section_div
    }

    fn render_settings(&mut self, cx: &mut Context<Self>) -> Div {
        let mut body = div().flex().flex_col().gap_4().w_full().px_4().py_4();
        if !self.snapshot.online {
            body = body.child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .justify_between()
                    .gap_2()
                    .child(
                        div()
                            .flex_1()
                            .text_xs()
                            .text_color(rgb(DANGER))
                            .child("本地守护进程未连接，设置不可用。"),
                    )
                    .child(action_button(
                        "settings-retry",
                        "重试",
                        ButtonKind::Ghost,
                        cx.listener(Self::on_reload_settings),
                    )),
            );
        }
        if let Some(error) = self.settings_error.clone() {
            body = body.child(banner(error, DANGER));
        }
        if let Some(notice) = self.settings_notice.clone() {
            body = body.child(banner(notice, SUCCESS));
        }

        body = body.child(
            section("运行")
                .child(
                    div()
                        .flex()
                        .flex_row()
                        .flex_wrap()
                        .items_center()
                        .gap_2()
                        .w_full()
                        .child(
                            div()
                                .w(dp(42.))
                                .text_xs()
                                .text_color(rgb(MUTED))
                                .child("引擎"),
                        )
                        .child(toggle_chip(
                            "engine-pi",
                            "pi · 真实模型",
                            self.engine == "pi",
                            cx.listener(|this, _, _, cx| {
                                this.engine = "pi".into();
                                this.settings_notice = None;
                                cx.notify();
                            }),
                        ))
                        .child(toggle_chip(
                            "engine-fake",
                            "fake · 本地假引擎",
                            self.engine == "fake",
                            cx.listener(|this, _, _, cx| {
                                this.engine = "fake".into();
                                this.settings_notice = None;
                                cx.notify();
                            }),
                        ))
                        .when(
                            !self.engine.trim().is_empty()
                                && !matches!(self.engine.as_str(), "pi" | "fake"),
                            |row| {
                                row.child(
                                    div()
                                        .px_2()
                                        .py(dp(4.))
                                        .rounded(dp(4.))
                                        .border_1()
                                        .border_color(rgb(ACCENT))
                                        .text_xs()
                                        .text_color(rgb(ACCENT))
                                        .child(format!("当前: {}", self.engine)),
                                )
                            },
                        ),
                )
                .child(
                    div()
                        .flex()
                        .flex_row()
                        .flex_wrap()
                        .items_end()
                        .gap_2()
                        .w_full()
                        .child(field(
                            "单次运行超时（秒）",
                            self.budget_input.clone(),
                            dp(170.),
                        ))
                        .child(action_button(
                            "budget-60",
                            "60 秒",
                            ButtonKind::Ghost,
                            cx.listener(|this, _, _, cx| {
                                TextInput::set_value(&this.budget_input, "60", cx);
                                this.settings_notice = None;
                                cx.notify();
                            }),
                        ))
                        .child(action_button(
                            "budget-180",
                            "180 秒",
                            ButtonKind::Ghost,
                            cx.listener(|this, _, _, cx| {
                                TextInput::set_value(&this.budget_input, "180", cx);
                                this.settings_notice = None;
                                cx.notify();
                            }),
                        ))
                        .child(action_button(
                            "budget-300",
                            "300 秒",
                            ButtonKind::Ghost,
                            cx.listener(|this, _, _, cx| {
                                TextInput::set_value(&this.budget_input, "300", cx);
                                this.settings_notice = None;
                                cx.notify();
                            }),
                        )),
                )
                .child(
                    div()
                        .text_xs()
                        .text_color(rgb(MUTED))
                        .whitespace_normal()
                        .child(
                            "pi 使用本机 pi 配置的模型与凭据；fake 仅用于本地测试。\
                             超时范围 5–86400 秒，超时后自动终止运行。",
                        ),
                ),
        );

        let vision_payload = self.vision_payload.clone();
        let mut vision_section = section("本地视觉模型")
            .child(
                div()
                    .flex()
                    .flex_row()
                    .flex_wrap()
                    .items_center()
                    .gap_2()
                    .w_full()
                    .child(toggle_chip(
                        "vision-enabled",
                        "启用本地视觉模型",
                        self.vision_enabled,
                        cx.listener(Self::on_toggle_vision_enabled),
                    ))
                    .child(toggle_chip(
                        "vision-auto-install",
                        "打开时自动安装已选模型",
                        self.vision_auto_install,
                        cx.listener(Self::on_toggle_vision_auto_install),
                    )),
            )
            .child(
                div()
                    .text_xs()
                    .text_color(rgb(MUTED))
                    .whitespace_normal()
                    .child(
                        "打开开关后会保存设置并自动下载/安装已勾选的模型（单项权重 <500MiB）；\
                         也可以直接点击「安装」。模型由 Rust ONNX worker 在本机 CPU 运行，密钥与权重不离开本机。",
                    ),
            );
        if let Some(payload) = vision_payload {
            let worker_state = if payload.worker_available {
                "worker 可用"
            } else {
                "worker 缺失（请构建 visiond/）"
            };
            vision_section = vision_section
                .child(
                    div()
                        .text_xs()
                        .text_color(rgb(MUTED))
                        .whitespace_normal()
                        .child(format!(
                            "{} · {}",
                            worker_state, payload.worker_binary
                        )),
                );
            if let Some(error) = payload.active_error.as_ref() {
                if self.vision_enabled {
                    vision_section = vision_section.child(
                        div()
                            .text_xs()
                            .text_color(rgb(if payload.active_ready { SUCCESS } else { DANGER }))
                            .whitespace_normal()
                            .child(format!("当前检测器：{error}")),
                    );
                }
            } else if self.vision_enabled && payload.active_ready {
                vision_section = vision_section.child(
                    div()
                        .text_xs()
                        .text_color(rgb(SUCCESS))
                        .child("当前检测器已就绪（推理状态在「任务」或 /api/computer/status 查看）"),
                );
            }
            for model in payload.models {
                let selected = self.vision_models.iter().any(|id| id == &model.id);
                let status_text = match model.state.as_str() {
                    "installed" => "已安装",
                    "downloading" => "下载中…",
                    "installing" => "安装中…",
                    "failed" => "安装失败",
                    _ => "未安装",
                };
                let status_color = match model.state.as_str() {
                    "installed" => SUCCESS,
                    "failed" => DANGER,
                    _ => MUTED,
                };
                let select_id = model.id.clone();
                let install_id = model.id.clone();
                let size_mib = model.size_bytes as f64 / 1_048_576.0;
                let mut row = div()
                    .flex()
                    .flex_col()
                    .gap(dp(2.))
                    .w_full()
                    .px(dp(8.))
                    .py(dp(6.))
                    .rounded(dp(6.))
                    .border_1()
                    .border_color(rgb(BORDER))
                    .bg(rgb(CARD))
                    .child(
                        div()
                            .flex()
                            .flex_row()
                            .flex_wrap()
                            .items_center()
                            .gap_2()
                            .w_full()
                            .child(toggle_chip(
                                format!("vision-model-select-{}", model.id),
                                model.title.clone(),
                                selected,
                                cx.listener(move |this, _, _, cx| {
                                    this.toggle_vision_model(select_id.clone(), cx)
                                }),
                            ))
                            .child(
                                div()
                                    .text_xs()
                                    .text_color(rgb(MUTED))
                                    .child(format!("{size_mib:.1} MiB · {}", model.license)),
                            )
                            .child(
                                div()
                                    .text_xs()
                                    .text_color(rgb(status_color))
                                    .child(status_text),
                            )
                            .when(
                                !model.installed
                                    && !matches!(model.state.as_str(), "downloading" | "installing"),
                                |row| {
                                    row.child(action_button(
                                        format!("vision-install-{}", model.id),
                                        if model.state == "failed" { "重试安装" } else { "安装" },
                                        ButtonKind::Primary,
                                        cx.listener(move |this, _, _, cx| {
                                            this.install_vision_model(install_id.clone(), cx)
                                        }),
                                    ))
                                },
                            ),
                    )
                    .child(
                        div()
                            .text_xs()
                            .text_color(rgb(MUTED))
                            .whitespace_normal()
                            .child(model.description.clone()),
                    );
                if let Some(message) = model.message.as_ref() {
                    row = row.child(
                        div()
                            .text_xs()
                            .text_color(rgb(status_color))
                            .whitespace_normal()
                            .child(message.clone()),
                    );
                }
                vision_section = vision_section.child(row);
            }
        } else {
            vision_section = vision_section.child(
                div()
                    .text_xs()
                    .text_color(rgb(MUTED))
                    .child("正在读取本地模型目录…"),
            );
        }
        body = body.child(vision_section);

        body = body.child(
            section("命令沙箱")
                .child(
                    div()
                        .flex()
                        .flex_row()
                        .flex_wrap()
                        .items_center()
                        .gap_2()
                        .w_full()
                        .child(
                            div()
                                .w(dp(42.))
                                .text_xs()
                                .text_color(rgb(MUTED))
                                .child("模式"),
                        )
                        .child(toggle_chip(
                            "sandbox-auto",
                            "auto · 自动",
                            self.sandbox_mode == "auto",
                            cx.listener(|this, _, _, cx| {
                                this.sandbox_mode = "auto".into();
                                this.settings_notice = None;
                                cx.notify();
                            }),
                        ))
                        .child(toggle_chip(
                            "sandbox-bwrap",
                            "bwrap · 强制",
                            self.sandbox_mode == "bwrap",
                            cx.listener(|this, _, _, cx| {
                                this.sandbox_mode = "bwrap".into();
                                this.settings_notice = None;
                                cx.notify();
                            }),
                        ))
                        .child(toggle_chip(
                            "sandbox-seatbelt",
                            "seatbelt · macOS",
                            self.sandbox_mode == "seatbelt",
                            cx.listener(|this, _, _, cx| {
                                this.sandbox_mode = "seatbelt".into();
                                this.settings_notice = None;
                                cx.notify();
                            }),
                        ))
                        .child(toggle_chip(
                            "sandbox-adapter",
                            "adapter · 外部",
                            self.sandbox_mode == "adapter",
                            cx.listener(|this, _, _, cx| {
                                this.sandbox_mode = "adapter".into();
                                this.settings_notice = None;
                                cx.notify();
                            }),
                        ))
                        .child(toggle_chip(
                            "sandbox-off",
                            "off · 关闭",
                            self.sandbox_mode == "off",
                            cx.listener(|this, _, _, cx| {
                                this.sandbox_mode = "off".into();
                                this.sandbox_network = false;
                                this.settings_notice = None;
                                cx.notify();
                            }),
                        )),
                )
                .child(
                    div()
                        .flex()
                        .flex_row()
                        .items_center()
                        .flex_wrap()
                        .gap_3()
                        .w_full()
                        .when(self.sandbox_mode != "off", |row| {
                            row.child(toggle_chip(
                                "sandbox-network",
                                "允许网络（谨慎）",
                                self.sandbox_network,
                                cx.listener(|this, _, _, cx| {
                                    this.sandbox_network = !this.sandbox_network;
                                    this.settings_notice = None;
                                    cx.notify();
                                }),
                            ))
                            .child(
                                div().text_xs().text_color(rgb(MUTED)).child(
                                    if self.sandbox_network {
                                        "已允许沙箱内命令访问网络"
                                    } else {
                                        "默认禁用网络"
                                    },
                                ),
                            )
                        })
                        .when(self.sandbox_mode == "off", |row| {
                            row.child(
                                div()
                                    .text_xs()
                                    .text_color(rgb(DANGER))
                                    .child("沙箱已关闭：命令直接在主机执行，无法限制网络"),
                            )
                        }),
                )
                .child(
                    div()
                        .text_xs()
                        .text_color(rgb(MUTED))
                        .whitespace_normal()
                        .child(
                            "auto：按当前系统自动选择（Linux bwrap / macOS sandbox-exec / 适配器），无可用隔离时直接执行；\
                             bwrap：Linux 强制 bubblewrap；seatbelt：macOS 强制 sandbox-exec；\
                             adapter：使用 PIBOT_SANDBOX_ADAPTER_CMD 或平台适配器命令；off：关闭沙箱，风险最高。",
                        ),
                ),
        );

        let total_available = self
            .snapshot
            .settings
            .as_ref()
            .map(|payload| payload.tools.len())
            .unwrap_or(0);
        body = body.child(self.render_security_presets(total_available, cx));

        let tools: Vec<ToolInfo> = self
            .snapshot
            .settings
            .as_ref()
            .map(|payload| payload.tools.clone())
            .unwrap_or_default();
        let total_tools = tools.len();
        let allowed_count = self.allowed_tools.len();
        let auto_count = self.auto_approve_tools.len();
        let denied_count = tools
            .iter()
            .filter(|tool| {
                !self.allowed_tools.contains(&tool.name)
                    && !self.auto_approve_tools.contains(&tool.name)
            })
            .count();
        let mut policy = section("工具权限（逐项覆盖）").child(
            div()
                .text_xs()
                .text_color(rgb(MUTED))
                .child(format!(
                    "当前允许 {allowed_count}/{total_tools} · 自动批准 {auto_count} · 拒绝 {denied_count}；自动批准仅对变更类工具有效，开启会自动加入允许列表；拒绝会从允许和自动批准中移除。"
                )),
        );
        policy = policy.child(
            div()
                .flex()
                .flex_row()
                .flex_wrap()
                .items_center()
                .gap_2()
                .w_full()
                .child(
                    div()
                        .w(dp(72.))
                        .text_xs()
                        .text_color(rgb(MUTED))
                        .child("MCP 工具"),
                )
                .child(toggle_chip(
                    "mcp-permission-never",
                    "禁用",
                    self.mcp_permission == "never",
                    cx.listener(|this, _, _, cx| this.set_mcp_permission("never", cx)),
                ))
                .child(toggle_chip(
                    "mcp-permission-ask",
                    "只读自动 / 变更审批",
                    self.mcp_permission == "ask",
                    cx.listener(|this, _, _, cx| this.set_mcp_permission("ask", cx)),
                ))
                .child(toggle_chip(
                    "mcp-permission-always",
                    "全部自动",
                    self.mcp_permission == "always",
                    cx.listener(|this, _, _, cx| this.set_mcp_permission("always", cx)),
                ))
                .child(action_button(
                    "settings-category-toggle",
                    if self.show_category_permissions {
                        "收起类别覆盖"
                    } else {
                        "展开类别覆盖（8 类）"
                    },
                    ButtonKind::Ghost,
                    cx.listener(|this, _, _, cx| {
                        this.show_category_permissions = !this.show_category_permissions;
                        cx.notify();
                    }),
                )),
        );
        if self.show_category_permissions {
            let mut categories = div().flex().flex_col().gap_1().w_full().child(
                div().text_xs().text_color(rgb(MUTED)).whitespace_normal().child(
                    "类别覆盖优先于逐项允许/自动批准；默认表示沿用逐项策略，自动 = always，询问 = ask（每次确认），拒绝 = never。",
                ),
            );
            for (key, label) in PERMISSION_CATEGORIES {
                let current = self
                    .category_permissions
                    .get(key)
                    .map(String::as_str)
                    .unwrap_or("");
                categories = categories.child(
                    div()
                        .flex()
                        .flex_row()
                        .flex_wrap()
                        .items_center()
                        .gap_2()
                        .w_full()
                        .child(
                            div()
                                .w(dp(128.))
                                .text_xs()
                                .text_color(rgb(TEXT))
                                .child(format!("{label} · {key}")),
                        )
                        .child(toggle_chip(
                            format!("category-{key}-default"),
                            "默认",
                            current.is_empty(),
                            cx.listener(move |this, _, _, cx| {
                                this.set_category_permission(key, "inherit", cx)
                            }),
                        ))
                        .child(toggle_chip(
                            format!("category-{key}-always"),
                            "自动",
                            current == "always",
                            cx.listener(move |this, _, _, cx| {
                                this.set_category_permission(key, "always", cx)
                            }),
                        ))
                        .child(toggle_chip(
                            format!("category-{key}-ask"),
                            "询问",
                            current == "ask",
                            cx.listener(move |this, _, _, cx| {
                                this.set_category_permission(key, "ask", cx)
                            }),
                        ))
                        .child(toggle_chip(
                            format!("category-{key}-never"),
                            "拒绝",
                            current == "never",
                            cx.listener(move |this, _, _, cx| {
                                this.set_category_permission(key, "never", cx)
                            }),
                        )),
                );
            }
            policy = policy.child(categories);
        }
        if tools.is_empty() {
            policy = policy.child(
                div()
                    .text_xs()
                    .text_color(rgb(MUTED))
                    .child("暂无可配置工具（需要先连接守护进程）。"),
            );
        } else {
            policy = policy.child(
                div()
                    .flex()
                    .flex_row()
                    .flex_wrap()
                    .items_center()
                    .gap_2()
                    .w_full()
                    .child(action_button(
                        "settings-all-tools",
                        if self.show_all_tools {
                            "收起逐项工具权限".to_string()
                        } else {
                            format!("展开逐项工具权限（{total_tools} 项）")
                        },
                        ButtonKind::Ghost,
                        cx.listener(|this, _, _, cx| {
                            this.show_all_tools = !this.show_all_tools;
                            cx.notify();
                        }),
                    ))
                    .child(
                        div()
                            .flex_1()
                            .min_w(px(0.))
                            .text_xs()
                            .text_color(rgb(MUTED))
                            .whitespace_normal()
                            .child(if self.show_all_tools {
                                format!("全部 {total_tools} 个工具（逐项编辑会切换为自定义安全等级）")
                            } else {
                                format!("默认收起，避免 100+ 项刷屏；可先用上方安全等级覆盖")
                            }),
                    ),
            );
            if self.show_all_tools {
                for tool in tools {
                let name = tool.name.clone();
                let allowed = self.allowed_tools.contains(&name);
                let auto = self.auto_approve_tools.contains(&name);
                let denied = !allowed && !auto;
                let title = if tool.title.trim().is_empty() {
                    tool.name.clone()
                } else {
                    format!("{} · {}", tool.title, tool.name)
                };
                let deny_name = name.clone();
                let allow_name = name.clone();
                let auto_name = name.clone();
                policy = policy.child(
                    div()
                        .flex()
                        .flex_row()
                        .items_center()
                        .justify_between()
                        .gap_3()
                        .w_full()
                        .px_3()
                        .py_2()
                        .rounded(dp(6.))
                        .bg(rgb(CARD))
                        .border_1()
                        .border_color(rgb(BORDER))
                        .child(
                            div()
                                .flex()
                                .flex_col()
                                .gap_1()
                                .flex_1()
                                .min_w(px(0.))
                                .child(
                                    div()
                                        .flex()
                                        .flex_row()
                                        .items_center()
                                        .gap_2()
                                        .child(
                                            div()
                                                .text_sm()
                                                .text_color(rgb(TEXT))
                                                .child(title),
                                        )
                                        .when(tool.mutating, |row| {
                                            row.child(
                                                div()
                                                    .px(dp(5.))
                                                    .py(dp(1.))
                                                    .rounded(dp(3.))
                                                    .bg(rgb(0x2b2320))
                                                    .text_size(dp(10.))
                                                    .text_color(rgb(ACCENT))
                                                    .child("变更"),
                                            )
                                        }),
                                )
                                .child(
                                    div()
                                        .whitespace_normal()
                                        .text_xs()
                                        .text_color(rgb(MUTED))
                                        .child(tool.description.clone()),
                                ),
                        )
                        .child(
                            div()
                                .flex()
                                .flex_row()
                                .items_center()
                                .gap_2()
                                .flex_none()
                                .child(policy_chip(
                                    format!("deny-{}", name),
                                    "拒绝",
                                    denied,
                                    true,
                                    cx.listener(move |this, _, _, cx| {
                                        this.set_tool_policy(deny_name.clone(), "deny", cx)
                                    }),
                                ))
                                .child(policy_chip(
                                    format!("allow-{}", name),
                                    "允许",
                                    allowed && !auto,
                                    false,
                                    cx.listener(move |this, _, _, cx| {
                                        this.set_tool_policy(allow_name.clone(), "allow", cx)
                                    }),
                                ))
                                .child(policy_chip(
                                    format!("auto-{}", name),
                                    "自动批准",
                                    auto,
                                    false,
                                    cx.listener(move |this, _, _, cx| {
                                        this.set_tool_policy(auto_name.clone(), "auto", cx)
                                    }),
                                )),
                        ),
                );
                }
            }
        }
        body = body.child(policy);

        body = body.child(
            section("界面")
                .child(
                    div()
                        .flex()
                        .flex_row()
                        .flex_wrap()
                        .items_center()
                        .gap_2()
                        .w_full()
                        .child(
                            div()
                                .w(dp(42.))
                                .text_xs()
                                .text_color(rgb(MUTED))
                                .child("缩放"),
                        )
                        .child(toggle_chip(
                            "ui-scale-090",
                            "紧凑 0.9x",
                            (self.ui_scale - 0.9).abs() < 0.01,
                            cx.listener(|this, _, _, cx| {
                                this.ui_scale = 0.9;
                                this.settings_notice = None;
                                cx.notify();
                            }),
                        ))
                        .child(toggle_chip(
                            "ui-scale-100",
                            "标准 1.0x",
                            (self.ui_scale - 1.0).abs() < 0.01,
                            cx.listener(|this, _, _, cx| {
                                this.ui_scale = 1.0;
                                this.settings_notice = None;
                                cx.notify();
                            }),
                        ))
                        .child(toggle_chip(
                            "ui-scale-115",
                            "舒适 1.15x",
                            (self.ui_scale - 1.15).abs() < 0.01,
                            cx.listener(|this, _, _, cx| {
                                this.ui_scale = 1.15;
                                this.settings_notice = None;
                                cx.notify();
                            }),
                        ))
                        .child(toggle_chip(
                            "ui-scale-130",
                            "大 1.3x",
                            (self.ui_scale - 1.3).abs() < 0.01,
                            cx.listener(|this, _, _, cx| {
                                this.ui_scale = 1.3;
                                this.settings_notice = None;
                                cx.notify();
                            }),
                        )),
                )
                .child(
                    div()
                        .flex()
                        .flex_row()
                        .flex_wrap()
                        .items_end()
                        .gap_2()
                        .w_full()
                        .child(field(
                            "窗口宽度（360–2400）",
                            self.width_input.clone(),
                            dp(158.),
                        ))
                        .child(field(
                            "窗口高度（240–1600）",
                            self.height_input.clone(),
                            dp(158.),
                        ))
                        .child(action_button(
                            "size-compact",
                            "紧凑 600×420",
                            ButtonKind::Ghost,
                            cx.listener(|this, _, _, cx| {
                                TextInput::set_value(&this.width_input, "600", cx);
                                TextInput::set_value(&this.height_input, "420", cx);
                                this.settings_notice = None;
                                cx.notify();
                            }),
                        ))
                        .child(action_button(
                            "size-standard",
                            "标准 680×460",
                            ButtonKind::Ghost,
                            cx.listener(|this, _, _, cx| {
                                TextInput::set_value(&this.width_input, "680", cx);
                                TextInput::set_value(&this.height_input, "460", cx);
                                this.settings_notice = None;
                                cx.notify();
                            }),
                        ))
                        .child(action_button(
                            "size-wide",
                            "宽屏 860×560",
                            ButtonKind::Ghost,
                            cx.listener(|this, _, _, cx| {
                                TextInput::set_value(&this.width_input, "860", cx);
                                TextInput::set_value(&this.height_input, "560", cx);
                                this.settings_notice = None;
                                cx.notify();
                            }),
                        )),
                )
                .child(
                    div()
                        .text_xs()
                        .text_color(rgb(MUTED))
                        .whitespace_normal()
                        .child(
                            "缩放调整文字、控件与间距；窗口宽高保存后立即应用，也可在 i3 中手动调整尺寸。",
                        ),
                ),
        );

        let mut advanced = div()
            .flex()
            .flex_col()
            .gap_3()
            .w_full()
            .child(toggle_chip(
                "settings-advanced",
                "高级设置（模型/心跳/热键/连接）",
                self.show_advanced_settings,
                cx.listener(|this, _, _, cx| {
                    this.show_advanced_settings = !this.show_advanced_settings;
                    cx.notify();
                }),
            ));
        if self.show_advanced_settings {
            advanced = advanced
                .child(
                    section("高级运行设置").child(
                        div()
                            .flex()
                            .flex_row()
                            .flex_wrap()
                            .gap_3()
                            .w_full()
                            .child(field(
                                "模型 ID（可选）",
                                self.model_id_input.clone(),
                                dp(180.),
                            ))
                            .child(field(
                                "Base URL（可选）",
                                self.base_url_input.clone(),
                                dp(220.),
                            ))
                            .child(field(
                                "Token 环境变量名（可选）",
                                self.token_env_input.clone(),
                                dp(180.),
                            ))
                            .child(field(
                                "心跳间隔（秒）",
                                self.heartbeat_input.clone(),
                                dp(120.),
                            ))
                            .child(field(
                                "租约秒数（秒）",
                                self.lease_input.clone(),
                                dp(120.),
                            )),
                    )
                    .child(
                        div()
                            .text_xs()
                            .text_color(rgb(MUTED))
                            .whitespace_normal()
                            .child(
                                "通常留空模型字段，由本机 pi 配置提供；Token 仅从环境变量读取，不落盘、不写日志。\
                                 心跳至少 1 秒且必须小于租约，租约不超过 3600 秒。",
                            ),
                    ),
                )
                .child(
                    section("界面高级").child(
                        div()
                            .flex()
                            .flex_row()
                            .gap_3()
                            .w_full()
                            .child(field(
                                "i3 热键（仅参考，需同步 i3 配置）",
                                self.hotkey_input.clone(),
                                dp(280.),
                            )),
                    ),
                );
            if let Some(payload) = self.snapshot.settings.as_ref() {
                advanced = advanced.child(
                    section("服务信息").child(
                        div()
                            .flex()
                            .flex_col()
                            .gap(dp(2.))
                            .text_xs()
                            .text_color(rgb(MUTED))
                            .child(format!("sidecar: {}", payload.sidecar_url))
                            .child(format!("callback: {}", payload.callback_url))
                            .child(format!("dataDir: {}", payload.data_dir)),
                    ),
                );
            }
        }
        body = body.child(advanced);

        body = body.child(
            div()
                .flex()
                .flex_row()
                .items_center()
                .gap_2()
                .child(action_button(
                    "settings-save",
                    "保存设置",
                    ButtonKind::Primary,
                    cx.listener(Self::on_save_settings),
                ))
                .child(action_button(
                    "settings-reload",
                    "重新读取",
                    ButtonKind::Ghost,
                    cx.listener(Self::on_reload_settings),
                )),
        );

        div()
            .flex()
            .flex_col()
            .flex_1()
            .min_w(px(0.))
            .min_h(px(0.))
            .child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .justify_between()
                    .flex_none()
                    .px_4()
                    .py_3()
                    .border_b_1()
                    .border_color(rgb(BORDER))
                    .child(div().text_size(dp(15.)).text_color(rgb(TEXT)).child("设置")),
            )
            .child(
                div()
                    .id("settings-scroll")
                    .flex_1()
                    .min_h(px(0.))
                    .overflow_y_scroll()
                    .child(body),
            )
    }

    fn render_hub_form(&mut self, tab: HubTab, cx: &mut Context<Self>) -> Div {
        match tab {
            HubTab::Bots => self.render_bot_form(cx),
            HubTab::Groups => self.render_group_form(cx),
            HubTab::Skills => self.render_skill_import_form(cx),
            HubTab::Memory => self.render_memory_form(cx),
            HubTab::Knowledge => self.render_knowledge_form(cx),
            HubTab::Routines => self.render_routine_form(cx),
            HubTab::Channels => self.render_channel_form(cx),
            _ => {
                let (label1, label2, label3, label4) = tab.fields();
                form_panel()
                    .child(
                        div()
                            .flex()
                            .flex_row()
                            .flex_wrap()
                            .gap_2()
                            .w_full()
                            .child(field(label1, self.hub_title_input.clone(), dp(214.)))
                            .child(field(label2, self.hub_desc_input.clone(), dp(218.))),
                    )
                    .child(
                        div()
                            .flex()
                            .flex_row()
                            .flex_wrap()
                            .gap_2()
                            .w_full()
                            .child(field(label4, self.hub_extra_input.clone(), dp(214.)))
                            .child(field(label3, self.hub_content_input.clone(), dp(218.))),
                    )
                    .child(form_actions(
                        "新增",
                        "创建后可继续管理",
                        cx.listener(Self::on_hub_create),
                    ))
            }
        }
    }

    fn render_agent_form(&mut self, cx: &mut Context<Self>) -> Div {
        let provider_mode = self.agent_form_mode != "external";
        let mut panel = div()
            .flex()
            .flex_col()
            .gap_2()
            .w_full()
            .p_3()
            .rounded(dp(6.))
            .bg(rgb(CARD))
            .border_1()
            .border_color(rgb(BORDER))
            .child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .flex_wrap()
                    .gap_1()
                    .child(toggle_chip(
                        "agent-form-mode-provider",
                        "模型 Provider",
                        provider_mode,
                        cx.listener(|this, _, _, cx| {
                            this.switch_agent_form_mode("provider", cx)
                        }),
                    ))
                    .child(toggle_chip(
                        "agent-form-mode-external",
                        "外部 Agent（ACP）",
                        !provider_mode,
                        cx.listener(|this, _, _, cx| {
                            this.switch_agent_form_mode("external", cx)
                        }),
                    )),
            );
        if provider_mode {
            let mut preset_chips = choice_chips();
            for (index, (label, _, _, _)) in provider_form_presets().iter().enumerate() {
                preset_chips = preset_chips.child(toggle_chip(
                    format!("agent-provider-preset-{index}"),
                    *label,
                    false,
                    cx.listener(move |this, _, _, cx| {
                        this.apply_provider_preset(index, cx)
                    }),
                ));
            }
            panel = panel
                .child(
                    div()
                        .text_xs()
                        .text_color(rgb(MUTED))
                        .child("快速预设（填充类型 / Base URL / Token 环境变量名，可再修改）"),
                )
                .child(preset_chips)
                .child(
                    div()
                        .flex()
                        .flex_row()
                        .flex_wrap()
                        .gap_2()
                        .w_full()
                        .child(field("名称", self.hub_title_input.clone(), dp(214.)))
                        .child(field("类型 / 引擎", self.hub_desc_input.clone(), dp(214.))),
                )
                .child(
                    div()
                        .flex()
                        .flex_row()
                        .flex_wrap()
                        .gap_2()
                        .w_full()
                        .child(field("Base URL（可选）", self.hub_extra_input.clone(), dp(214.)))
                        .child(field(
                            "Token 环境变量名（可选）",
                            self.provider_token_env_input.clone(),
                            dp(214.),
                        )),
                )
                .child(
                    div()
                        .flex()
                        .flex_row()
                        .flex_wrap()
                        .gap_2()
                        .w_full()
                        .child(field(
                            "模型列表（逗号或换行分隔，可选）",
                            self.hub_content_input.clone(),
                            dp(214.),
                        ))
                        .child(field(
                            "默认模型（可选）",
                            self.provider_default_model_input.clone(),
                            dp(214.),
                        )),
                )
                .child(
                    div()
                        .flex()
                        .flex_row()
                        .flex_wrap()
                        .gap_2()
                        .w_full()
                        .child(field(
                            "输入价格（微单位/1K tokens，可选）",
                            self.provider_price_in_input.clone(),
                            dp(214.),
                        ))
                        .child(field(
                            "输出价格（微单位/1K tokens，可选）",
                            self.provider_price_out_input.clone(),
                            dp(214.),
                        )),
                )
                .child(field_stretch(
                    "API Key（可选，仅存内存，重启清空；填写时需同时填写 Token 环境变量名）",
                    self.provider_api_key_input.clone(),
                ))
                .child(
                    div()
                        .flex()
                        .flex_row()
                        .items_center()
                        .flex_wrap()
                        .gap_2()
                        .child(action_button(
                            "agent-create-provider",
                            "添加 Provider",
                            ButtonKind::Primary,
                            cx.listener(Self::on_create_provider),
                        ))
                        .child(
                            div()
                                .text_xs()
                                .text_color(rgb(MUTED))
                                .child("Provider 会出现在 Bot 模型选择和默认 Provider 列表中"),
                        ),
                );
        } else {
            panel = panel
                .child(
                    div()
                        .flex()
                        .flex_row()
                        .flex_wrap()
                        .gap_2()
                        .w_full()
                        .child(field("Agent 名称", self.hub_title_input.clone(), dp(214.)))
                        .child(field("启动命令（可执行文件）", self.hub_desc_input.clone(), dp(214.))),
                )
                .child(field_stretch(
                    "参数（每行一个，可选）",
                    self.hub_content_input.clone(),
                ))
                .child(field_stretch(
                    "环境变量（KEY=VALUE，多项用 ; 分隔，可选）",
                    self.hub_extra_input.clone(),
                ))
                .child(
                    div()
                        .flex()
                        .flex_row()
                        .items_center()
                        .flex_wrap()
                        .gap_2()
                        .child(action_button(
                            "agent-create-external",
                            "添加外部 Agent",
                            ButtonKind::Primary,
                            cx.listener(Self::on_create_external_agent),
                        ))
                        .child(
                            div()
                                .text_xs()
                                .text_color(rgb(MUTED))
                                .child("将写入外部 Agent 列表，供 /api/external-agents 与 ACP 工具调用"),
                        ),
                );
        }
        panel
    }

    fn render_hub_agent(&mut self, cx: &mut Context<Self>) -> Stateful<Div> {
        let mut list = div().flex().flex_col().gap_3().w_full().px_4().py_3();
        if self.show_hub_form {
            let form = self.render_agent_form(cx);
            list = list.child(form);
        }
        if self.hub_data.is_none() {
            list = list.child(
                div()
                    .py_4()
                    .text_sm()
                    .text_color(rgb(MUTED))
                    .child("加载 Agent Provider 数据…"),
            );
            return div()
                .id("hub-agent-scroll")
                .flex()
                .flex_col()
                .flex_1()
                .min_h(px(0.))
                .track_scroll(&self.hub_agent_scroll)
                .overflow_y_scroll()
                .child(list);
        }
        let data = self.hub_data.clone().unwrap_or_else(|| json!({}));
        let text_of = |value: &Value, key: &str| {
            value
                .get(key)
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string()
        };
        let selected_id = data
            .get("selectedProviderId")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();
        let default_model = data
            .get("defaultModel")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();

        // ── 模型 Provider ──
        let providers = data
            .get("providers")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
        let selected_name = providers
            .iter()
            .find(|provider| text_of(provider, "id") == selected_id)
            .map(|provider| text_of(provider, "name"))
            .filter(|name| !name.is_empty())
            .unwrap_or_else(|| {
                if selected_id.is_empty() {
                    "未设置".to_string()
                } else {
                    selected_id.clone()
                }
            });
        list = list.child(agent_section(
            "模型 Provider",
            &format!(
                "当前默认: {} · 默认模型: {} · 共 {} 个",
                selected_name,
                if default_model.is_empty() {
                    "跟随 Provider"
                } else {
                    default_model.as_str()
                },
                providers.len()
            ),
        ));
        if providers.is_empty() {
            list = list.child(
                div()
                    .text_xs()
                    .text_color(rgb(MUTED))
                    .whitespace_normal()
                    .child("暂无模型 Provider。点击右上角「新增」选择 OpenAI / Anthropic / DeepSeek / OpenRouter / Ollama 等预设，或填写自定义兼容服务。"),
            );
        }
        for provider in providers {
            let id = text_of(&provider, "id");
            let name = text_of(&provider, "name");
            let kind = text_of(&provider, "kind");
            let base_url = text_of(&provider, "baseUrl");
            let token_env = text_of(&provider, "tokenEnv");
            let provider_default_model = text_of(&provider, "defaultModel");
            let enabled = provider
                .get("enabled")
                .and_then(Value::as_bool)
                .unwrap_or(true);
            let price_in = provider
                .get("inputPriceMicrosPer1k")
                .and_then(Value::as_i64)
                .unwrap_or(0);
            let price_out = provider
                .get("outputPriceMicrosPer1k")
                .and_then(Value::as_i64)
                .unwrap_or(0);
            let models: Vec<String> = provider
                .get("models")
                .and_then(Value::as_array)
                .map(|values| {
                    values
                        .iter()
                        .filter_map(Value::as_str)
                        .map(str::to_string)
                        .collect()
                })
                .unwrap_or_default();
            let is_default = !selected_id.is_empty() && selected_id == id;
            let mut title_row = div()
                .flex()
                .flex_row()
                .items_center()
                .gap_2()
                .w_full()
                .child(
                    div()
                        .flex_1()
                        .min_w(px(0.))
                        .truncate()
                        .text_sm()
                        .text_color(rgb(TEXT))
                        .child(short_text(&one_line(&name), 80)),
                );
            if is_default {
                title_row = title_row.child(agent_badge("默认", ACCENT));
            }
            if !kind.is_empty() {
                title_row = title_row.child(agent_badge(kind, MUTED));
            }
            if !enabled {
                title_row = title_row.child(agent_badge("已停用", DANGER));
            }
            let mut meta_parts = Vec::new();
            if !base_url.is_empty() {
                meta_parts.push(format!("Base URL: {base_url}"));
            }
            if !token_env.is_empty() {
                meta_parts.push(format!("Token 环境变量: {token_env}"));
            }
            if !provider_default_model.is_empty() {
                meta_parts.push(format!("默认模型: {provider_default_model}"));
            }
            if price_in > 0 || price_out > 0 {
                meta_parts.push(format!("价格(微单位/1K): 入 {price_in} / 出 {price_out}"));
            }
            let mut card = div()
                .flex()
                .flex_col()
                .gap_1()
                .w_full()
                .px_3()
                .py_2()
                .rounded(dp(6.))
                .bg(rgb(CARD))
                .border_1()
                .border_color(rgb(BORDER))
                .child(title_row);
            if !meta_parts.is_empty() {
                card = card.child(
                    div()
                        .text_xs()
                        .text_color(rgb(MUTED))
                        .whitespace_normal()
                        .child(short_text(&one_line(&meta_parts.join(" · ")), 220)),
                );
            }
            if !models.is_empty() {
                card = card.child(
                    div()
                        .text_xs()
                        .text_color(rgb(MUTED))
                        .whitespace_normal()
                        .child(short_text(&format!("模型: {}", models.join(", ")), 220)),
                );
            }
            let mut actions = div()
                .flex()
                .flex_row()
                .items_center()
                .flex_wrap()
                .gap_1();
            if !is_default {
                let provider_id = id.clone();
                actions = actions.child(action_button(
                    format!("agent-provider-default-{id}"),
                    "设为默认",
                    ButtonKind::Ghost,
                    cx.listener(move |this, _, _, cx| {
                        this.set_default_provider(provider_id.clone(), cx)
                    }),
                ));
            }
            let provider_id = id.clone();
            let next_enabled = !enabled;
            actions = actions.child(action_button(
                format!("agent-provider-toggle-{id}"),
                if enabled { "停用" } else { "启用" },
                if enabled {
                    ButtonKind::Ghost
                } else {
                    ButtonKind::Primary
                },
                cx.listener(move |this, _, _, cx| {
                    this.on_set_provider_enabled(provider_id.clone(), next_enabled, cx)
                }),
            ));
            let provider_id = id.clone();
            actions = actions.child(action_button(
                format!("agent-provider-delete-{id}"),
                "删除",
                ButtonKind::Danger,
                cx.listener(move |this, _, _, cx| {
                    this.on_delete_provider(provider_id.clone(), cx)
                }),
            ));
            card = card.child(actions);
            list = list.child(card);
        }

        // ── 内存密钥 ──
        let secret_entries = data
            .pointer("/secrets/entries")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
        list = list.child(agent_section(
            "API 密钥（内存）",
            "仅存内存、重启清空；不落盘。也可直接使用同名进程环境变量。",
        ));
        if secret_entries.is_empty() {
            list = list.child(
                div()
                    .text_xs()
                    .text_color(rgb(MUTED))
                    .child("暂无内存密钥；创建 Provider 时填写 API Key 会自动写入这里。"),
            );
        }
        for secret in secret_entries {
            let name = text_of(&secret, "name");
            if name.is_empty() {
                continue;
            }
            let delete_name = name.clone();
            list = list.child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .justify_between()
                    .gap_2()
                    .w_full()
                    .px_3()
                    .py_2()
                    .rounded(dp(6.))
                    .bg(rgb(CARD))
                    .border_1()
                    .border_color(rgb(BORDER))
                    .child(
                        div()
                            .flex_1()
                            .min_w(px(0.))
                            .truncate()
                            .text_sm()
                            .text_color(rgb(TEXT))
                            .child(format!("{name} · ********")),
                    )
                    .child(action_button(
                        format!("agent-secret-delete-{name}"),
                        "删除",
                        ButtonKind::Danger,
                        cx.listener(move |this, _, _, cx| {
                            this.on_delete_secret(delete_name.clone(), cx)
                        }),
                    )),
            );
        }

        // ── 外部 Agent Provider ──
        let external_agents = data
            .get("externalAgents")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
        list = list.child(agent_section(
            "外部 Agent Provider（ACP）",
            "通过 stdio ACP 接入本机 Agent CLI；配置后可由 /api/external-agents 调用。",
        ));
        if external_agents.is_empty() {
            list = list.child(
                div()
                    .text_xs()
                    .text_color(rgb(MUTED))
                    .child("暂无已配置的外部 Agent；可从下方检测到的预设添加，或切换到外部表单手动填写。"),
            );
        }
        for agent in &external_agents {
            let id = text_of(agent, "id");
            let name = text_of(agent, "name");
            let command = text_of(agent, "command");
            let args = match agent.get("args") {
                Some(Value::Array(values)) => values
                    .iter()
                    .filter_map(Value::as_str)
                    .collect::<Vec<_>>()
                    .join(" "),
                Some(Value::String(text)) => text.clone(),
                _ => String::new(),
            };
            let enabled = agent
                .get("enabled")
                .and_then(Value::as_bool)
                .unwrap_or(true);
            let command_line = if args.is_empty() {
                command
            } else {
                format!("{command} {args}")
            };
            let mut title_row = div()
                .flex()
                .flex_row()
                .items_center()
                .gap_2()
                .w_full()
                .child(
                    div()
                        .flex_1()
                        .min_w(px(0.))
                        .truncate()
                        .text_sm()
                        .text_color(rgb(TEXT))
                        .child(short_text(&one_line(&name), 80)),
                );
            if !enabled {
                title_row = title_row.child(agent_badge("已停用", DANGER));
            }
            let delete_id = id.clone();
            list = list.child(
                div()
                    .flex()
                    .flex_col()
                    .gap_1()
                    .w_full()
                    .px_3()
                    .py_2()
                    .rounded(dp(6.))
                    .bg(rgb(CARD))
                    .border_1()
                    .border_color(rgb(BORDER))
                    .child(title_row)
                    .child(
                        div()
                            .text_xs()
                            .text_color(rgb(MUTED))
                            .whitespace_normal()
                            .child(short_text(&one_line(&command_line), 220)),
                    )
                    .child(
                        div().flex().flex_row().items_center().gap_1().child(action_button(
                            format!("agent-external-delete-{id}"),
                            "删除",
                            ButtonKind::Danger,
                            cx.listener(move |this, _, _, cx| {
                                this.on_delete_external_agent(delete_id.clone(), cx)
                            }),
                        )),
                    ),
            );
        }

        // ── 可用 Agent 预设 ──
        let presets = data
            .get("agentPresets")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
        if !presets.is_empty() {
            list = list.child(agent_section(
                "可用 Agent 预设",
                "每次刷新都会检测本机命令；未检测到也可添加，安装后生效。",
            ));
            for (index, preset) in presets.iter().enumerate() {
                let name = text_of(preset, "name");
                let vendor = text_of(preset, "vendor");
                let command = text_of(preset, "command");
                let args = match preset.get("args") {
                    Some(Value::Array(values)) => values
                        .iter()
                        .filter_map(Value::as_str)
                        .collect::<Vec<_>>()
                        .join(" "),
                    _ => String::new(),
                };
                let note = text_of(preset, "note");
                let path = text_of(preset, "path");
                let installed = preset
                    .get("installed")
                    .and_then(Value::as_bool)
                    .unwrap_or(false);
                let configured = external_agents.iter().any(|agent| {
                    text_of(agent, "name") == name && text_of(agent, "command") == command
                });
                let command_line = if args.is_empty() {
                    command.clone()
                } else {
                    format!("{command} {args}")
                };
                let mut title_row = div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap_2()
                    .w_full()
                    .child(
                        div()
                            .flex_1()
                            .min_w(px(0.))
                            .truncate()
                            .text_sm()
                            .text_color(rgb(TEXT))
                            .child(short_text(&one_line(&name), 80)),
                    );
                if !vendor.is_empty() {
                    title_row = title_row.child(agent_badge(vendor, MUTED));
                }
                title_row = title_row.child(if installed {
                    agent_badge("已检测", SUCCESS)
                } else {
                    agent_badge("未找到命令", 0x8a96a8)
                });
                if configured {
                    title_row = title_row.child(agent_badge("已配置", ACCENT));
                }
                let mut card = div()
                    .flex()
                    .flex_col()
                    .gap_1()
                    .w_full()
                    .px_3()
                    .py_2()
                    .rounded(dp(6.))
                    .bg(rgb(CARD))
                    .border_1()
                    .border_color(rgb(BORDER))
                    .child(title_row)
                    .child(
                        div()
                            .text_xs()
                            .text_color(rgb(MUTED))
                            .whitespace_normal()
                            .child(short_text(&one_line(&command_line), 180)),
                    );
                if !note.is_empty() {
                    card = card.child(
                        div()
                            .text_xs()
                            .text_color(rgb(MUTED))
                            .whitespace_normal()
                            .child(short_text(&one_line(&note), 180)),
                    );
                }
                if !path.is_empty() {
                    card = card.child(
                        div()
                            .text_xs()
                            .text_color(rgb(SUCCESS))
                            .whitespace_normal()
                            .child(short_text(&one_line(&path), 180)),
                    );
                }
                if !configured {
                    card = card.child(div().flex().flex_row().items_center().gap_1().child(
                        action_button(
                            format!("agent-preset-add-{index}"),
                            if installed { "添加" } else { "添加（未检测）" },
                            if installed {
                                ButtonKind::Primary
                            } else {
                                ButtonKind::Ghost
                            },
                            cx.listener(move |this, _, _, cx| {
                                this.on_add_external_preset(index, cx)
                            }),
                        ),
                    ));
                }
                list = list.child(card);
            }
        }

        div()
            .id("hub-agent-scroll")
            .flex()
            .flex_col()
            .flex_1()
            .min_h(px(0.))
            .track_scroll(&self.hub_agent_scroll)
            .overflow_y_scroll()
            .child(list)
    }

    fn render_bot_form(&mut self, cx: &mut Context<Self>) -> Div {
        let roles = self.hub_bot_roles.clone();
        let selected_id = self.hub_bot_role.clone();
        let selected_role = roles.as_ref().and_then(|items| {
            let id = selected_id.as_ref()?;
            items.iter().find(|role| &role.id == id).cloned()
        });

        let mut template_chips = choice_chips();
        template_chips = template_chips.child(toggle_chip(
            "hub-bot-template-custom",
            "自定义手填",
            selected_role.is_none(),
            cx.listener(|this, _, _, cx| {
                if this.hub_bot_role.take().is_some() {
                    TextInput::clear(&this.hub_title_input, cx);
                }
                this.hub_error = None;
                this.hub_notice = None;
                cx.notify();
            }),
        ));
        if let Some(items) = roles.as_ref() {
            for role in items {
                let active = selected_id.as_deref() == Some(role.id.as_str());
                let role_id = role.id.clone();
                let role_name = role.name.clone();
                let role_color_raw = role.avatar_color.clone();
                template_chips = template_chips.child(role_chip(
                    format!("hub-bot-template-{}", role.id),
                    role.name.clone(),
                    &role_color_raw,
                    active,
                    cx.listener(move |this, _, _, cx| {
                        this.hub_bot_role = Some(role_id.clone());
                        this.hub_error = None;
                        this.hub_notice = None;
                        TextInput::set_value(&this.hub_title_input, role_name.clone(), cx);
                        cx.notify();
                    }),
                ));
            }
        }
        let template_heading = match &self.hub_bot_roles {
            None => "从内置模板快速创建 · 正在加载模板…".to_string(),
            Some(items) if items.is_empty() => "从内置模板快速创建 · 未获取到模板".to_string(),
            Some(items) => format!("从内置模板快速创建 · 共 {} 个角色", items.len()),
        };
        let template_section = div()
            .flex()
            .flex_col()
            .gap(dp(4.))
            .w_full()
            .child(
                div()
                    .text_size(dp(11.))
                    .text_color(rgb(MUTED))
                    .child(template_heading),
            )
            .child(template_chips);

        let models = model_choices(self.hub_extra.as_ref());
        let mut model_chips = choice_chips();
        model_chips = model_chips.child(toggle_chip(
            "hub-bot-model-default",
            "跟随平台默认",
            self.hub_bot_model.is_empty(),
            cx.listener(|this, _, _, cx| {
                this.hub_bot_model.clear();
                this.hub_error = None;
                cx.notify();
            }),
        ));
        for (model_id, label) in models {
            let selected = self.hub_bot_model == model_id;
            let value = model_id.clone();
            model_chips = model_chips.child(toggle_chip(
                format!("hub-bot-model-{model_id}"),
                label,
                selected,
                cx.listener(move |this, _, _, cx| {
                    this.hub_bot_model = value.clone();
                    this.hub_error = None;
                    cx.notify();
                }),
            ));
        }
        let model_hint = if self.hub_bot_model.is_empty() {
            "当前跟随平台默认模型；配置 Provider 后可直接点选模型。"
        } else {
            "已选择自定义模型。"
        };

        let mut form = form_panel().child(template_section);
        if let Some(role) = selected_role {
            let quick_prompts = role.quick_prompts.join(" / ");
            let mut preview = div()
                .flex()
                .flex_col()
                .gap(dp(3.))
                .w_full()
                .px(dp(10.))
                .py(dp(8.))
                .rounded(dp(6.))
                .bg(rgb(0x0d1219))
                .border_1()
                .border_color(rgb(BORDER))
                .child(
                    div()
                        .flex()
                        .flex_row()
                        .items_center()
                        .flex_wrap()
                        .gap(dp(6.))
                        .child(
                            div()
                                .size(dp(9.))
                                .rounded_full()
                                .bg(rgb(role_color(&role.avatar_color))),
                        )
                        .child(
                            div()
                                .text_size(dp(13.))
                                .text_color(rgb(TEXT))
                                .child(role.name.clone()),
                        )
                        .child(
                            div()
                                .text_size(dp(10.))
                                .text_color(rgb(MUTED))
                                .child(format!(
                                    "分类 {} · 思考 {} · 颜色 {}",
                                    role.category, role.thinking_level, role.avatar_color
                                )),
                        ),
                )
                .child(
                    div()
                        .text_size(dp(11.))
                        .line_height(dp(16.))
                        .text_color(rgb(0xc8d1de))
                        .whitespace_normal()
                        .child(role.description.clone()),
                )
                .child(
                    div()
                        .text_size(dp(10.))
                        .line_height(dp(14.))
                        .text_color(rgb(MUTED))
                        .whitespace_normal()
                        .child(format!("系统提示词：{}", role.system_prompt)),
                );
            if !quick_prompts.is_empty() {
                preview = preview.child(
                    div()
                        .text_size(dp(10.))
                        .line_height(dp(14.))
                        .text_color(rgb(ACCENT))
                        .whitespace_normal()
                        .child(format!("快捷语：{quick_prompts}")),
                );
            }
            form = form
                .child(preview)
                .child(field(
                    "名称（默认模板名，可修改）",
                    self.hub_title_input.clone(),
                    dp(320.),
                ))
                .child(choice_group("模型（可选）", model_chips))
                .child(
                    div()
                        .text_xs()
                        .text_color(rgb(MUTED))
                        .whitespace_normal()
                        .child(model_hint),
                )
                .child(form_actions(
                    "按模板创建 Bot",
                    "一键创建独立 Bot，提示词、思考级别与 Bot 颜色自动带入",
                    cx.listener(Self::on_hub_create),
                ));
        } else {
            form = form
                .child(
                    div()
                        .flex()
                        .flex_row()
                        .flex_wrap()
                        .gap_2()
                        .w_full()
                        .child(field("名称", self.hub_title_input.clone(), dp(214.)))
                        .child(field("描述（可选）", self.hub_desc_input.clone(), dp(218.))),
                )
                .child(field_stretch(
                    "系统提示词（可选）",
                    self.hub_content_input.clone(),
                ))
                .child(choice_group("模型（可选）", model_chips))
                .child(
                    div()
                        .text_xs()
                        .text_color(rgb(MUTED))
                        .whitespace_normal()
                        .child(model_hint),
                )
                .child(form_actions(
                    "创建 Bot",
                    "创建后可点「对话」直接开始会话",
                    cx.listener(Self::on_hub_create),
                ));
        }
        form
    }

    fn render_group_form(&mut self, cx: &mut Context<Self>) -> Div {
        let bots = bot_choices(self.hub_extra.as_ref());
        let empty_text = if self.hub_extra.is_some() {
            "暂无可用 Bot，请先到「Bot」标签创建"
        } else {
            "正在加载 Bot 列表…"
        };
        let mut coordinator_chips = choice_chips();
        if bots.is_empty() {
            coordinator_chips = coordinator_chips.child(
                div()
                    .text_xs()
                    .text_color(rgb(MUTED))
                    .child(empty_text),
            );
        }
        for (bot_id, label) in &bots {
            let active = self.group_coordinator.as_deref() == Some(bot_id.as_str());
            let value = bot_id.clone();
            coordinator_chips = coordinator_chips.child(toggle_chip(
                format!("group-coord-{bot_id}"),
                label.clone(),
                active,
                cx.listener(move |this, _, _, cx| {
                    let selected =
                        this.group_coordinator.as_deref() == Some(value.as_str());
                    if selected {
                        this.group_coordinator = None;
                    } else {
                        this.group_coordinator = Some(value.clone());
                        if !this.group_members.contains(&value) {
                            this.group_members.push(value.clone());
                        }
                    }
                    this.hub_error = None;
                    cx.notify();
                }),
            ));
        }
        let mut member_chips = choice_chips();
        if bots.is_empty() {
            member_chips = member_chips.child(
                div()
                    .text_xs()
                    .text_color(rgb(MUTED))
                    .child(empty_text),
            );
        }
        for (bot_id, label) in &bots {
            let active = self.group_members.iter().any(|member| member == bot_id);
            let value = bot_id.clone();
            member_chips = member_chips.child(toggle_chip(
                format!("group-member-{bot_id}"),
                label.clone(),
                active,
                cx.listener(move |this, _, _, cx| {
                    if let Some(index) = this
                        .group_members
                        .iter()
                        .position(|member| member == &value)
                    {
                        this.group_members.remove(index);
                    } else {
                        this.group_members.push(value.clone());
                    }
                    this.hub_error = None;
                    cx.notify();
                }),
            ));
        }
        form_panel()
            .child(
                div()
                    .flex()
                    .flex_row()
                    .flex_wrap()
                    .gap_2()
                    .w_full()
                    .child(field("群名", self.hub_title_input.clone(), dp(214.)))
                    .child(field("群公告（可选）", self.hub_extra_input.clone(), dp(218.))),
            )
            .child(choice_group("统筹 Bot（单选，可选）", coordinator_chips))
            .child(choice_group("成员 Bot（多选）", member_chips))
            .child(
                div()
                    .text_xs()
                    .text_color(rgb(MUTED))
                    .whitespace_normal()
                    .child("从现有 Bot 中直接选择，无需手填 Bot ID；选择统筹会自动加入成员，再次点击可取消。"),
            )
            .child(form_actions(
                "创建群聊",
                "创建后可点「群聊」直接进入群会话",
                cx.listener(Self::on_hub_create),
            ))
    }

    fn render_skill_import_form(&mut self, cx: &mut Context<Self>) -> Div {
        form_panel()
            .child(field_stretch(
                "本地技能路径（SKILL.md 文件或目录，支持 ~/）",
                self.hub_title_input.clone(),
            ))
            .child(field_stretch(
                "或粘贴 SKILL.md 内容（含 --- front matter ---，与路径二选一）",
                self.hub_content_input.clone(),
            ))
            .child(
                div()
                    .text_xs()
                    .text_color(rgb(MUTED))
                    .whitespace_normal()
                    .child("导入会自动解析 SKILL.md front matter 中的 name / description；目录会读取其中 SKILL.md，重名会被拒绝。"),
            )
            .child(form_actions(
                "导入技能",
                "导入后可在列表中启用/停用或删除",
                cx.listener(Self::on_hub_create),
            ))
    }

    fn render_memory_form(&mut self, cx: &mut Context<Self>) -> Div {
        let mut category_chips = choice_chips();
        for (value, label) in [
            ("about_you", "关于你"),
            ("work", "工作"),
            ("how_to", "方法 / 习惯"),
        ] {
            let active = self.hub_memory_category == value;
            let value = value.to_string();
            category_chips = category_chips.child(toggle_chip(
                format!("memory-category-{value}"),
                label,
                active,
                cx.listener(move |this, _, _, cx| {
                    this.hub_memory_category = value.clone();
                    this.hub_error = None;
                    cx.notify();
                }),
            ));
        }
        let mut scope_chips = choice_chips();
        for (value, label) in [("bot", "当前 Bot"), ("global", "全局")] {
            let active = self.hub_memory_scope == value;
            let value = value.to_string();
            scope_chips = scope_chips.child(toggle_chip(
                format!("memory-scope-{value}"),
                label,
                active,
                cx.listener(move |this, _, _, cx| {
                    this.hub_memory_scope = value.clone();
                    this.hub_error = None;
                    cx.notify();
                }),
            ));
        }
        form_panel()
            .child(field_stretch("记忆内容", self.hub_title_input.clone()))
            .child(
                div()
                    .flex()
                    .flex_row()
                    .flex_wrap()
                    .gap_2()
                    .w_full()
                    .child(field("原因 why（可选）", self.hub_desc_input.clone(), dp(214.)))
                    .child(field(
                        "做法 how（可选）",
                        self.hub_content_input.clone(),
                        dp(218.),
                    )),
            )
            .child(choice_group("类别", category_chips))
            .child(choice_group("范围", scope_chips))
            .child(form_actions(
                "保存记忆",
                "记忆会在该 Bot 后续会话中生效",
                cx.listener(Self::on_hub_create),
            ))
    }

    fn render_knowledge_form(&mut self, cx: &mut Context<Self>) -> Div {
        let mut scope_chips = choice_chips();
        for (value, label) in [
            ("bot", "当前 Bot / 群"),
            ("group", "群组"),
            ("global", "全局"),
        ] {
            let active = self.hub_knowledge_scope == value;
            let value = value.to_string();
            scope_chips = scope_chips.child(toggle_chip(
                format!("knowledge-scope-{value}"),
                label,
                active,
                cx.listener(move |this, _, _, cx| {
                    this.hub_knowledge_scope = value.clone();
                    this.hub_error = None;
                    cx.notify();
                }),
            ));
        }
        form_panel()
            .child(
                div()
                    .flex()
                    .flex_row()
                    .flex_wrap()
                    .gap_2()
                    .w_full()
                    .child(field("标题", self.hub_title_input.clone(), dp(214.)))
                    .child(field(
                        "标签（逗号分隔，可选）",
                        self.hub_desc_input.clone(),
                        dp(218.),
                    )),
            )
            .child(field_stretch("正文", self.hub_content_input.clone()))
            .child(choice_group("范围", scope_chips))
            .child(form_actions(
                "保存知识条目",
                "保存后会参与相关会话的知识检索",
                cx.listener(Self::on_hub_create),
            ))
    }

    fn render_routine_form(&mut self, cx: &mut Context<Self>) -> Div {
        let mut schedule_chips = choice_chips();
        for (index, (expression, label)) in [
            ("0 9 * * *", "每天 09:00"),
            ("0 * * * *", "每小时"),
            ("*/30 * * * *", "每 30 分钟"),
            ("0 9 * * 1", "每周一 09:00"),
        ]
        .into_iter()
        .enumerate()
        {
            let expression = expression.to_string();
            schedule_chips = schedule_chips.child(action_button(
                format!("routine-preset-{index}"),
                label,
                ButtonKind::Ghost,
                cx.listener(move |this, _, _, cx| {
                    TextInput::set_value(&this.hub_desc_input, expression.clone(), cx);
                    this.hub_error = None;
                    cx.notify();
                }),
            ));
        }
        let mut timezone_chips = choice_chips();
        for (value, label) in [
            ("local", "本地时区"),
            ("UTC", "UTC"),
            ("Asia/Shanghai", "北京时间"),
        ] {
            let active = self.hub_routine_timezone == value;
            let value = value.to_string();
            timezone_chips = timezone_chips.child(toggle_chip(
                format!("routine-timezone-{value}"),
                label,
                active,
                cx.listener(move |this, _, _, cx| {
                    this.hub_routine_timezone = value.clone();
                    this.hub_error = None;
                    cx.notify();
                }),
            ));
        }
        form_panel()
            .child(field_stretch("标题", self.hub_title_input.clone()))
            .child(field_stretch(
                "任务提示词",
                self.hub_content_input.clone(),
            ))
            .child(field_stretch(
                "执行计划（Cron：分 时 日 月 周）",
                self.hub_desc_input.clone(),
            ))
            .child(choice_group("快捷计划（点击填入 Cron）", schedule_chips))
            .child(choice_group("时区", timezone_chips))
            .child(
                div()
                    .text_xs()
                    .text_color(rgb(MUTED))
                    .whitespace_normal()
                    .child("例如 0 9 * * * 表示每天 09:00；可用快捷计划填入后再微调。"),
            )
            .child(form_actions(
                "创建例行任务",
                "创建后可按需启用或立即运行",
                cx.listener(Self::on_hub_create),
            ))
    }

    fn render_channel_form(&mut self, cx: &mut Context<Self>) -> Div {
        let mut kind_chips = choice_chips();
        for (value, label) in [
            ("webhook", "Webhook"),
            ("feishu", "飞书"),
            ("wecom", "企业微信"),
            ("slack", "Slack"),
            ("wechat", "微信"),
        ] {
            let active = self.hub_channel_kind == value;
            let value = value.to_string();
            kind_chips = kind_chips.child(toggle_chip(
                format!("channel-kind-{value}"),
                label,
                active,
                cx.listener(move |this, _, _, cx| {
                    this.hub_channel_kind = value.clone();
                    this.hub_error = None;
                    cx.notify();
                }),
            ));
        }
        let sessions = self.snapshot.sessions.clone();
        let mut session_chips = choice_chips();
        session_chips = session_chips.child(toggle_chip(
            "channel-session-auto",
            "自动创建新会话",
            self.hub_channel_session.is_empty(),
            cx.listener(|this, _, _, cx| {
                this.hub_channel_session.clear();
                this.hub_error = None;
                cx.notify();
            }),
        ));
        for session in sessions.into_iter().take(12) {
            let session_id = session.id.clone();
            let active = self.hub_channel_session == session_id;
            let label = short_text(&one_line(&session.title), 18);
            let value = session_id.clone();
            session_chips = session_chips.child(toggle_chip(
                format!("channel-session-{session_id}"),
                label,
                active,
                cx.listener(move |this, _, _, cx| {
                    if this.hub_channel_session == value {
                        this.hub_channel_session.clear();
                    } else {
                        this.hub_channel_session = value.clone();
                    }
                    this.hub_error = None;
                    cx.notify();
                }),
            ));
        }
        form_panel()
            .child(
                div()
                    .flex()
                    .flex_row()
                    .flex_wrap()
                    .items_end()
                    .gap_2()
                    .w_full()
                    .child(field("渠道名称", self.hub_title_input.clone(), dp(214.)))
                    .child(field("回复 URL（可选）", self.hub_desc_input.clone(), dp(218.))),
            )
            .child(choice_group("渠道类型", kind_chips))
            .child(choice_group("绑定会话（可选）", session_chips))
            .child(
                div()
                    .text_xs()
                    .text_color(rgb(MUTED))
                    .whitespace_normal()
                    .child("未选择会话时自动创建新会话；创建后会一次性显示渠道密钥。"),
            )
            .child(form_actions(
                "创建渠道",
                "可在列表中启用/停用或删除",
                cx.listener(Self::on_hub_create),
            ))
    }

    fn render_hub_audit(&mut self, cx: &mut Context<Self>) -> Stateful<Div> {
        let mut list = div().flex().flex_col().gap_2().w_full().px_4().py_3();
        let pending = self.snapshot.pending_approvals.clone();
        list = list.child(
            div()
                .text_sm()
                .text_color(rgb(ACCENT))
                .child(format!("待审批（{}）", pending.len())),
        );
        if pending.is_empty() {
            list = list.child(
                div()
                    .text_xs()
                    .text_color(rgb(MUTED))
                    .child("暂无待审批工具调用"),
            );
        }
        for approval in pending.iter().take(20) {
            list = list.child(self.approval_card(approval, cx));
        }

        list = list.child(
            div()
                .pt_1()
                .text_sm()
                .text_color(rgb(ACCENT))
                .child("已记住的工具授权"),
        );
        let grants: Vec<Value> = self
            .hub_extra
            .as_ref()
            .and_then(|value| value.get("grants"))
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
        if self.hub_extra.is_none() {
            list = list.child(div().text_xs().text_color(rgb(MUTED)).child("加载中…"));
        } else if grants.is_empty() {
            list = list.child(div().text_xs().text_color(rgb(MUTED)).child("暂无授权"));
        } else {
            for grant in grants {
                let id = grant
                    .get("id")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_string();
                let tool_name = grant
                    .get("toolName")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_string();
                let scope = grant
                    .get("scope")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_string();
                let scope_id = grant
                    .get("scopeId")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_string();
                let created = grant
                    .get("createdAt")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_string();
                let del_id = id.clone();
                list = list.child(
                    div()
                        .flex()
                        .flex_row()
                        .items_center()
                        .justify_between()
                        .gap_2()
                        .w_full()
                        .px_3()
                        .py_2()
                        .rounded(dp(6.))
                        .bg(rgb(CARD))
                        .border_1()
                        .border_color(rgb(BORDER))
                        .child(
                            div()
                                .flex()
                                .flex_col()
                                .gap_1()
                                .flex_1()
                                .min_w(px(0.))
                                .child(
                                    div()
                                        .truncate()
                                        .text_sm()
                                        .text_color(rgb(TEXT))
                                        .child(tool_name.clone()),
                                )
                                .child(
                                    div()
                                        .text_xs()
                                        .text_color(rgb(MUTED))
                                        .child(format!(
                                            "{}: {} · {}",
                                            scope,
                                            if scope_id.is_empty() { "*" } else { &scope_id },
                                            short_text(&created, 19)
                                        )),
                                ),
                        )
                        .child(action_button(
                            format!("grant-revoke-{id}"),
                            "撤销",
                            ButtonKind::Danger,
                            cx.listener(move |this, _, _, cx| {
                                this.hub_request(
                                    "DELETE",
                                    format!("/api/grants/{del_id}"),
                                    None,
                                    cx,
                                )
                            }),
                        )),
                );
            }
        }

        list = list.child(
            div()
                .pt_1()
                .text_sm()
                .text_color(rgb(ACCENT))
                .child("审计记录"),
        );
        let entries: Vec<Value> = self
            .hub_data
            .as_ref()
            .and_then(|value| value.get("entries"))
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
        if self.hub_data.is_none() {
            list = list.child(div().text_xs().text_color(rgb(MUTED)).child("加载中…"));
        } else if entries.is_empty() {
            list = list.child(div().text_xs().text_color(rgb(MUTED)).child("暂无记录"));
        } else {
            for entry in entries {
                let created = entry
                    .get("createdAt")
                    .and_then(Value::as_str)
                    .unwrap_or("");
                let category = entry
                    .get("category")
                    .and_then(Value::as_str)
                    .unwrap_or("");
                let action = entry
                    .get("action")
                    .and_then(Value::as_str)
                    .unwrap_or("");
                let tool = entry
                    .get("toolName")
                    .and_then(Value::as_str)
                    .unwrap_or("");
                let session = entry
                    .get("sessionId")
                    .and_then(Value::as_str)
                    .unwrap_or("");
                let run = entry.get("runId").and_then(Value::as_str).unwrap_or("");
                let detail = entry
                    .get("detail")
                    .and_then(|value| {
                        if value.is_null() {
                            None
                        } else {
                            Some(value.to_string())
                        }
                    })
                    .unwrap_or_default();
                let title = format!(
                    "{} · {} / {}",
                    short_text(created, 19),
                    category,
                    action
                );
                let meta = format!(
                    "工具: {} · 会话: {} · run: {}",
                    if tool.is_empty() { "-" } else { tool },
                    if session.is_empty() { "-" } else { session },
                    if run.is_empty() { "-" } else { run }
                );
                list = list.child(
                    div()
                        .flex()
                        .flex_col()
                        .gap_1()
                        .w_full()
                        .px_3()
                        .py_2()
                        .rounded(dp(6.))
                        .bg(rgb(CARD))
                        .border_1()
                        .border_color(rgb(BORDER))
                        .child(div().text_sm().text_color(rgb(TEXT)).child(title))
                        .child(div().text_xs().text_color(rgb(MUTED)).child(meta))
                        .child(
                            div()
                                .whitespace_normal()
                                .text_xs()
                                .text_color(rgb(MUTED))
                                .child(short_text(&one_line(&detail), 180)),
                        ),
                );
            }
        }
        div()
            .id("hub-audit-scroll")
            .flex()
            .flex_col()
            .flex_1()
            .min_h(px(0.))
            .overflow_y_scroll()
            .child(list)
    }

    fn render_hub_collaboration(&mut self, cx: &mut Context<Self>) -> Stateful<Div> {
        let mut list = div().flex().flex_col().gap_2().w_full().px_4().py_3();
        if self.hub_data.is_none() {
            list = list.child(
                div()
                    .py_4()
                    .text_xs()
                    .text_color(rgb(MUTED))
                    .child("加载协作数据…"),
            );
            return div()
                .id("hub-collab-scroll")
                .flex()
                .flex_col()
                .flex_1()
                .min_h(px(0.))
                .overflow_y_scroll()
                .child(list);
        }
        let data = self.hub_data.clone().unwrap_or_else(|| json!({}));

        // Group plans with status-dependent actions.
        list = list.child(div().text_sm().text_color(rgb(ACCENT)).child("群计划"));
        let plans = data
            .get("plans")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
        if plans.is_empty() {
            list = list.child(
                div()
                    .text_xs()
                    .text_color(rgb(MUTED))
                    .child("暂无群计划"),
            );
        }
        for plan in plans {
            let id = plan
                .get("id")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string();
            let title = plan
                .get("title")
                .and_then(Value::as_str)
                .unwrap_or("协作计划")
                .to_string();
            let status = plan
                .get("status")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string();
            let max_concurrent = plan
                .get("maxConcurrent")
                .and_then(Value::as_i64)
                .unwrap_or(0);
            let timeout_seconds = plan
                .get("timeoutSeconds")
                .and_then(Value::as_i64)
                .unwrap_or(0);
            let deadline_at = plan
                .get("deadlineAt")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string();
            let plan_error = plan
                .get("error")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string();
            let tasks = plan
                .get("tasks")
                .and_then(Value::as_array)
                .cloned()
                .unwrap_or_default();
            let mut plan_meta = vec![
                if max_concurrent > 0 {
                    format!("并发上限: {max_concurrent}")
                } else {
                    "并发上限: 不限".to_string()
                },
                if timeout_seconds > 0 {
                    format!("超时: {timeout_seconds}s")
                } else {
                    "超时: 未设置".to_string()
                },
            ];
            if !deadline_at.is_empty() {
                plan_meta.push(format!("截止: {}", short_text(&deadline_at, 24)));
            }
            plan_meta.push(format!("任务数: {}", tasks.len()));
            let plan_meta = plan_meta.join(" · ");
            let task_text: String = tasks
                .iter()
                .map(|task| {
                    let task_title = task
                        .get("title")
                        .and_then(Value::as_str)
                        .unwrap_or("");
                    let task_status = task
                        .get("status")
                        .and_then(Value::as_str)
                        .unwrap_or("");
                    let detail = task
                        .get("error")
                        .and_then(Value::as_str)
                        .or_else(|| task.get("result").and_then(Value::as_str))
                        .map(|raw| short_text(&one_line(raw), 90))
                        .unwrap_or_default();
                    if detail.is_empty() {
                        format!("- {task_title} [{task_status}]")
                    } else {
                        format!("- {task_title} [{task_status}] {detail}")
                    }
                })
                .collect::<Vec<_>>()
                .join("\n");
            let mut actions = div().flex().flex_row().items_center().gap_1().flex_none();
            if status == "draft" {
                let action_id = id.clone();
                actions = actions.child(action_button(
                    format!("collab-plan-run-{id}"),
                    "运行",
                    ButtonKind::Primary,
                    cx.listener(move |this, _, _, cx| {
                        this.hub_request(
                            "POST",
                            format!("/api/group-plans/{action_id}/run"),
                            None,
                            cx,
                        )
                    }),
                ));
            }
            if status == "paused" {
                let action_id = id.clone();
                actions = actions.child(action_button(
                    format!("collab-plan-resume-{id}"),
                    "继续",
                    ButtonKind::Primary,
                    cx.listener(move |this, _, _, cx| {
                        this.hub_request(
                            "POST",
                            format!("/api/group-plans/{action_id}/resume"),
                            None,
                            cx,
                        )
                    }),
                ));
            }
            if matches!(status.as_str(), "draft" | "running" | "paused") {
                let action_id = id.clone();
                actions = actions.child(action_button(
                    format!("collab-plan-cancel-{id}"),
                    "取消",
                    ButtonKind::Danger,
                    cx.listener(move |this, _, _, cx| {
                        this.hub_request(
                            "POST",
                            format!("/api/group-plans/{action_id}/cancel"),
                            None,
                            cx,
                        )
                    }),
                ));
            }
            if matches!(status.as_str(), "failed" | "cancelled") {
                let action_id = id.clone();
                actions = actions.child(action_button(
                    format!("collab-plan-retry-{id}"),
                    "重试",
                    ButtonKind::Primary,
                    cx.listener(move |this, _, _, cx| {
                        this.hub_request(
                            "POST",
                            format!("/api/group-plans/{action_id}/retry"),
                            None,
                            cx,
                        )
                    }),
                ));
            }
            let mut card = div()
                .flex()
                .flex_col()
                .gap_1()
                .w_full()
                .px_3()
                .py_2()
                .rounded(dp(6.))
                .bg(rgb(CARD))
                .border_1()
                .border_color(rgb(BORDER))
                .child(
                    div()
                        .flex()
                        .flex_row()
                        .items_center()
                        .justify_between()
                        .gap_2()
                        .w_full()
                        .child(
                            div()
                                .flex_1()
                                .min_w(px(0.))
                                .truncate()
                                .text_sm()
                                .text_color(rgb(TEXT))
                                .child(format!("{title} · {status}")),
                        )
                        .child(actions),
                )
                .child(
                    div()
                        .text_xs()
                        .text_color(rgb(MUTED))
                        .child(plan_meta),
                );
            if !plan_error.is_empty() {
                card = card.child(
                    div()
                        .whitespace_normal()
                        .text_xs()
                        .text_color(rgb(DANGER))
                        .child(format!(
                            "错误: {}",
                            short_text(&one_line(&plan_error), 180)
                        )),
                );
            }
            if let Some(graph_value) = plan.get("dependencyGraph") {
                card = card.child(
                    div()
                        .pt_1()
                        .text_xs()
                        .text_color(rgb(MUTED))
                        .child("依赖图"),
                );
                if let Some(widget) =
                    render_dependency_graph_widget(graph_value, &format!("collab-plan-graph-{id}"))
                {
                    card = card.child(widget);
                }
            }
            if !task_text.is_empty() {
                card = card.child(
                    div()
                        .whitespace_normal()
                        .text_xs()
                        .text_color(rgb(MUTED))
                        .child(task_text),
                );
            }
            list = list.child(card);
        }

        // Subtasks.
        list = list.child(
            div()
                .pt_1()
                .text_sm()
                .text_color(rgb(ACCENT))
                .child("子任务"),
        );
        let tasks = data
            .get("tasks")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
        if tasks.is_empty() {
            list = list.child(
                div()
                    .text_xs()
                    .text_color(rgb(MUTED))
                    .child("暂无子任务"),
            );
        }
        for task in tasks.into_iter().take(30) {
            let id = task
                .get("id")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string();
            let title = task
                .get("title")
                .and_then(Value::as_str)
                .unwrap_or("子任务")
                .to_string();
            let status = task
                .get("status")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string();
            let detail = task
                .get("error")
                .and_then(Value::as_str)
                .or_else(|| task.get("result").and_then(Value::as_str))
                .map(|raw| short_text(&one_line(raw), 110))
                .unwrap_or_default();
            let mut actions = div().flex().flex_row().items_center().gap_1().flex_none();
            if !matches!(status.as_str(), "completed" | "failed" | "cancelled") {
                let action_id = id.clone();
                actions = actions.child(action_button(
                    format!("collab-task-cancel-{id}"),
                    "取消",
                    ButtonKind::Danger,
                    cx.listener(move |this, _, _, cx| {
                        this.hub_request(
                            "POST",
                            format!("/api/tasks/{action_id}/cancel"),
                            None,
                            cx,
                        )
                    }),
                ));
            }
            list = list.child(
                div()
                    .flex()
                    .flex_col()
                    .gap_1()
                    .w_full()
                    .px_3()
                    .py_2()
                    .rounded(dp(6.))
                    .bg(rgb(CARD))
                    .border_1()
                    .border_color(rgb(BORDER))
                    .child(
                        div()
                            .flex()
                            .flex_row()
                            .items_center()
                            .justify_between()
                            .gap_2()
                            .w_full()
                            .child(
                                div()
                                    .flex_1()
                                    .min_w(px(0.))
                                    .truncate()
                                    .text_sm()
                                    .text_color(rgb(TEXT))
                                    .child(format!("{title} · {status}")),
                            )
                            .child(actions),
                    )
                    .when(!detail.is_empty(), |row| {
                        row.child(
                            div()
                                .whitespace_normal()
                                .text_xs()
                                .text_color(rgb(MUTED))
                                .child(detail),
                        )
                    }),
            );
        }

        // Bot contact authorization requests.
        list = list.child(
            div()
                .pt_1()
                .text_sm()
                .text_color(rgb(ACCENT))
                .child("Bot 联系人授权"),
        );
        let bot_contacts = data
            .get("botContacts")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
        if bot_contacts.is_empty() {
            list = list.child(
                div()
                    .text_xs()
                    .text_color(rgb(MUTED))
                    .child("暂无 Bot 联系请求"),
            );
        }
        for contact in bot_contacts.into_iter().take(30) {
            let id = contact
                .get("id")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string();
            let bot_id = contact
                .get("botId")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string();
            let target_id = contact
                .get("targetBotId")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string();
            let status = contact
                .get("status")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string();
            let mut actions = div().flex().flex_row().items_center().gap_1().flex_none();
            if status == "pending" {
                let approve_id = id.clone();
                actions = actions.child(action_button(
                    format!("collab-contact-approve-{id}"),
                    "允许",
                    ButtonKind::Primary,
                    cx.listener(move |this, _, _, cx| {
                        this.hub_request(
                            "POST",
                            format!("/api/bot-contacts/{approve_id}/approve"),
                            Some(json!({})),
                            cx,
                        )
                    }),
                ));
                let reject_id = id.clone();
                actions = actions.child(action_button(
                    format!("collab-contact-reject-{id}"),
                    "拒绝",
                    ButtonKind::Danger,
                    cx.listener(move |this, _, _, cx| {
                        this.hub_request(
                            "POST",
                            format!("/api/bot-contacts/{reject_id}/reject"),
                            Some(json!({})),
                            cx,
                        )
                    }),
                ));
            }
            list = list.child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .justify_between()
                    .gap_2()
                    .w_full()
                    .px_3()
                    .py_2()
                    .rounded(dp(6.))
                    .bg(rgb(CARD))
                    .border_1()
                    .border_color(rgb(BORDER))
                    .child(
                        div()
                            .flex_1()
                            .min_w(px(0.))
                            .truncate()
                            .text_sm()
                            .text_color(rgb(TEXT))
                            .child(format!("{bot_id} → {target_id} · {status}")),
                    )
                    .child(actions),
            );
        }

        // Address book contacts (read-only).
        list = list.child(
            div()
                .pt_1()
                .text_sm()
                .text_color(rgb(ACCENT))
                .child("通讯录"),
        );
        let contacts = data
            .get("contacts")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
        if contacts.is_empty() {
            list = list.child(
                div()
                    .text_xs()
                    .text_color(rgb(MUTED))
                    .child("暂无通讯录联系人"),
            );
        }
        for contact in contacts.into_iter().take(30) {
            let name = contact
                .get("name")
                .and_then(Value::as_str)
                .unwrap_or("");
            let email = contact
                .get("email")
                .and_then(Value::as_str)
                .unwrap_or("");
            let phone = contact
                .get("phone")
                .and_then(Value::as_str)
                .unwrap_or("");
            let mut meta_parts = Vec::new();
            if !email.is_empty() {
                meta_parts.push(email.to_string());
            }
            if !phone.is_empty() {
                meta_parts.push(phone.to_string());
            }
            list = list.child(
                div()
                    .flex()
                    .flex_col()
                    .gap_1()
                    .w_full()
                    .px_3()
                    .py_2()
                    .rounded(dp(6.))
                    .bg(rgb(CARD))
                    .border_1()
                    .border_color(rgb(BORDER))
                    .child(
                        div()
                            .truncate()
                            .text_sm()
                            .text_color(rgb(TEXT))
                            .child(short_text(name, 80)),
                    )
                    .when(!meta_parts.is_empty(), |row| {
                        row.child(
                            div()
                                .text_xs()
                                .text_color(rgb(MUTED))
                                .child(meta_parts.join(" · ")),
                        )
                    }),
            );
        }

        div()
            .id("hub-collab-scroll")
            .flex()
            .flex_col()
            .flex_1()
            .min_h(px(0.))
            .overflow_y_scroll()
            .child(list)
    }

    fn render_hub(&mut self, cx: &mut Context<Self>) -> Div {
        let tab = self.hub_tab;
        let mut view = div()
            .flex()
            .flex_col()
            .flex_1()
            .min_w(px(0.))
            .min_h(px(0.))
            .bg(rgb(BG));
        view = view.child(
            div()
                .flex()
                .flex_row()
                .items_center()
                .justify_between()
                .flex_none()
                .px_4()
                .py_3()
                .border_b_1()
                .border_color(rgb(BORDER))
                .child(
                    div()
                        .text_size(dp(15.))
                        .text_color(rgb(TEXT))
                        .child(format!("功能中心 · {}", tab.label())),
                )
                .child(
                    div()
                        .flex()
                        .flex_row()
                        .items_center()
                        .gap_1()
                        .when(tab != HubTab::Audit && tab != HubTab::Collaboration, |row| {
                            let show_form = self.show_hub_form;
                            let toggle_label = if show_form {
                                "收起"
                            } else if tab == HubTab::Skills {
                                "导入"
                            } else {
                                "新增"
                            };
                            row.child(action_button(
                                "hub-toggle-form",
                                toggle_label,
                                if show_form {
                                    ButtonKind::Primary
                                } else {
                                    ButtonKind::Ghost
                                },
                                cx.listener(Self::on_toggle_hub_form),
                            ))
                        })
                        .child(action_button(
                            "hub-refresh",
                            "刷新",
                            ButtonKind::Ghost,
                            cx.listener(Self::reload_hub),
                        )),
                ),
        );
        let mut tab_row = div()
            .flex()
            .flex_row()
            .gap_1()
            .flex_wrap()
            .flex_none()
            .px_4()
            .py_2()
            .border_b_1()
            .border_color(rgb(BORDER));
        for candidate in HubTab::all() {
            let active = candidate == tab;
            tab_row = tab_row.child(action_button(
                format!("hub-tab-{}", candidate.label()),
                candidate.label(),
                if active {
                    ButtonKind::Primary
                } else {
                    ButtonKind::Ghost
                },
                cx.listener(move |this, _, _, cx| this.on_switch_hub_tab(candidate, cx)),
            ));
        }
        view = view.child(tab_row);
        if let Some(error) = self.hub_error.clone() {
            view = view.child(div().px_4().pt_2().child(banner(error, DANGER)));
        }
        if let Some(notice) = self.hub_notice.clone() {
            view = view.child(div().px_4().pt_2().child(banner(notice, SUCCESS)));
        }

        if tab == HubTab::Audit {
            return view.child(self.render_hub_audit(cx));
        }
        if tab == HubTab::Collaboration {
            return view.child(self.render_hub_collaboration(cx));
        }
        if tab == HubTab::Agent {
            return view.child(self.render_hub_agent(cx));
        }

        let form_view = if self.show_hub_form {
            Some(self.render_hub_form(tab, cx))
        } else {
            None
        };

        let mut list = div().flex().flex_col().gap_2().w_full().px_4().py_3();
        let items: Vec<Value> = self
            .hub_data
            .as_ref()
            .and_then(|value| value.get(tab.list_key()))
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
        if items.is_empty() {
            list = list.child(
                div()
                    .py_4()
                    .text_sm()
                    .text_color(rgb(MUTED))
                    .child(if self.hub_data.is_some() {
                        "暂无数据"
                    } else {
                        "加载中…"
                    }),
            );
        }
        let bot_names = if tab == HubTab::Groups {
            bot_choices(self.hub_extra.as_ref())
        } else {
            Vec::new()
        };
        let resolve_bot = |id: &str| -> String {
            bot_names
                .iter()
                .find(|(bot_id, _)| bot_id == id)
                .map(|(_, name)| name.clone())
                .unwrap_or_else(|| id.to_string())
        };
        let session_titles: Vec<(String, String)> = self
            .snapshot
            .sessions
            .iter()
            .map(|session| (session.id.clone(), one_line(&session.title)))
            .collect();
        let resolve_session = |id: &str| -> String {
            session_titles
                .iter()
                .find(|(session_id, _)| session_id == id)
                .map(|(_, title)| title.clone())
                .unwrap_or_else(|| id.to_string())
        };
        for item in items {
            let id = item
                .get("id")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string();
            let enabled = item
                .get("enabled")
                .and_then(Value::as_bool)
                .unwrap_or(true);
            let name_raw = match tab {
                HubTab::Bots | HubTab::Groups | HubTab::Skills | HubTab::Mcp | HubTab::Channels => item
                    .get("name")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_string(),
                HubTab::Memory => item
                    .get("text")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_string(),
                HubTab::Knowledge | HubTab::Routines => item
                    .get("title")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_string(),
                HubTab::Collaboration => String::new(),
                HubTab::Audit => String::new(),
                HubTab::Agent => String::new(),
            };
            let name = short_text(&one_line(&name_raw), 80);
            let text_field = |key: &str| {
                item.get(key)
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_string()
            };
            let meta = match tab {
                HubTab::Bots => {
                    let skills = item
                        .get("skills")
                        .and_then(Value::as_array)
                        .map(|values| {
                            values
                                .iter()
                                .filter_map(Value::as_str)
                                .collect::<Vec<_>>()
                                .join(", ")
                        })
                        .unwrap_or_default();
                    format!(
                        "{} · 模型: {} · 技能: {}",
                        text_field("description"),
                        if text_field("modelId").is_empty() {
                            "-".into()
                        } else {
                            text_field("modelId")
                        },
                        if skills.is_empty() { "-".into() } else { skills }
                    )
                }
                HubTab::Groups => {
                    let members = item
                        .get("memberIds")
                        .and_then(Value::as_array)
                        .map(|values| {
                            values
                                .iter()
                                .filter_map(Value::as_str)
                                .map(|member_id| resolve_bot(member_id))
                                .collect::<Vec<_>>()
                                .join("、")
                        })
                        .unwrap_or_default();
                    let coordinator = text_field("coordinatorBotId");
                    format!(
                        "统筹: {} · 成员: {} · 公告: {}",
                        if coordinator.is_empty() {
                            "未设置".into()
                        } else {
                            resolve_bot(&coordinator)
                        },
                        if members.is_empty() {
                            "未选择".into()
                        } else {
                            members
                        },
                        short_text(&one_line(&text_field("announcement")), 120)
                    )
                }
                HubTab::Skills => {
                    let source = text_field("source");
                    let source_label = match source.as_str() {
                        "" => "-",
                        "import" => "导入",
                        other => other,
                    };
                    format!(
                        "{} · 启用: {} · 来源: {}",
                        text_field("description"),
                        yes_no(enabled),
                        source_label
                    )
                }
                HubTab::Memory => {
                    let category = text_field("category");
                    let category_label = match category.as_str() {
                        "about_you" => "关于你",
                        "work" => "工作",
                        "how_to" => "方法 / 习惯",
                        other => other,
                    };
                    let scope = text_field("scope");
                    let scope_label = match scope.as_str() {
                        "bot" => "当前 Bot",
                        "group" => "群组",
                        "global" => "全局",
                        "project" => "项目",
                        other => other,
                    };
                    format!(
                        "{} · 范围: {} · why: {} · how: {}",
                        category_label,
                        scope_label,
                        short_text(&one_line(&text_field("why")), 60),
                        short_text(&one_line(&text_field("how")), 60)
                    )
                }
                HubTab::Knowledge => {
                    let scope = text_field("scope");
                    let scope_label = match scope.as_str() {
                        "bot" => "当前 Bot / 群",
                        "group" => "群组",
                        "global" => "全局",
                        other => other,
                    };
                    format!(
                        "标签: {} · 范围: {}",
                        if text_field("tags").is_empty() {
                            "-".into()
                        } else {
                            text_field("tags")
                        },
                        scope_label
                    )
                }
                HubTab::Routines => format!(
                    "cron: {} · 启用: {} · 上次: {} · 下次: {}",
                    text_field("schedule"),
                    yes_no(enabled),
                    if text_field("lastStatus").is_empty() {
                        "-".into()
                    } else {
                        text_field("lastStatus")
                    },
                    if text_field("nextRunAt").is_empty() {
                        "-".into()
                    } else {
                        text_field("nextRunAt")
                    }
                ),
                HubTab::Mcp => {
                    let args = item
                        .get("args")
                        .and_then(Value::as_array)
                        .map(|items| {
                            items
                                .iter()
                                .filter_map(Value::as_str)
                                .collect::<Vec<_>>()
                                .join(" ")
                        })
                        .unwrap_or_default();
                    format!(
                        "命令: {} {} · 启用: {} · 自动批准: {}",
                        text_field("command"),
                        args,
                        yes_no(enabled),
                        yes_no(
                            item.get("autoApprove")
                                .and_then(Value::as_bool)
                                .unwrap_or(false)
                        )
                    )
                }
                HubTab::Channels => {
                    let kind = text_field("kind");
                    let kind_label = match kind.as_str() {
                        "webhook" => "Webhook",
                        "feishu" => "飞书",
                        "wecom" => "企业微信",
                        "slack" => "Slack",
                        "wechat" => "微信",
                        other => other,
                    };
                    let session_id = text_field("sessionId");
                    format!(
                        "类型: {} · 回复 URL: {} · 会话: {} · 启用: {}",
                        kind_label,
                        if text_field("replyUrl").is_empty() {
                            "-".into()
                        } else {
                            short_text(&one_line(&text_field("replyUrl")), 70)
                        },
                        if session_id.is_empty() {
                            "自动创建".into()
                        } else {
                            short_text(&resolve_session(&session_id), 24)
                        },
                        yes_no(enabled)
                    )
                }
                HubTab::Collaboration => String::new(),
                HubTab::Audit => String::new(),
                HubTab::Agent => String::new(),
            };
            let mut actions = div().flex().flex_row().items_center().gap_1().flex_none();
            match tab {
                HubTab::Bots => {
                    let chat_id = id.clone();
                    actions = actions.child(action_button(
                        format!("hub-bot-chat-{id}"),
                        "对话",
                        ButtonKind::Primary,
                        cx.listener(move |this, _, window, cx| {
                            this.on_start_bot_chat(Some(chat_id.clone()), None, window, cx)
                        }),
                    ));
                    if !item
                        .get("builtin")
                        .and_then(Value::as_bool)
                        .unwrap_or(false)
                    {
                        let del_id = id.clone();
                        actions = actions.child(action_button(
                            format!("hub-bot-del-{id}"),
                            "删除",
                            ButtonKind::Danger,
                            cx.listener(move |this, _, _, cx| {
                                this.hub_request(
                                    "DELETE",
                                    format!("/api/bots/{del_id}"),
                                    None,
                                    cx,
                                )
                            }),
                        ));
                    }
                }
                HubTab::Groups => {
                    let chat_id = id.clone();
                    actions = actions.child(action_button(
                        format!("hub-group-chat-{id}"),
                        "群聊",
                        ButtonKind::Primary,
                        cx.listener(move |this, _, window, cx| {
                            this.on_start_bot_chat(None, Some(chat_id.clone()), window, cx)
                        }),
                    ));
                    let del_id = id.clone();
                    actions = actions.child(action_button(
                        format!("hub-group-del-{id}"),
                        "删除",
                        ButtonKind::Danger,
                        cx.listener(move |this, _, _, cx| {
                            this.hub_request(
                                "DELETE",
                                format!("/api/groups/{del_id}"),
                                None,
                                cx,
                            )
                        }),
                    ));
                }
                HubTab::Skills => {
                    let toggle_id = id.clone();
                    actions = actions.child(action_button(
                        format!("hub-skill-toggle-{id}"),
                        if enabled { "停用" } else { "启用" },
                        ButtonKind::Ghost,
                        cx.listener(move |this, _, _, cx| {
                            this.hub_request(
                                "PATCH",
                                format!("/api/skills/{toggle_id}"),
                                Some(json!({"enabled": !enabled})),
                                cx,
                            )
                        }),
                    ));
                    if !item
                        .get("builtin")
                        .and_then(Value::as_bool)
                        .unwrap_or(false)
                    {
                        let del_id = id.clone();
                        actions = actions.child(action_button(
                            format!("hub-skill-del-{id}"),
                            "删除",
                            ButtonKind::Danger,
                            cx.listener(move |this, _, _, cx| {
                                this.hub_request(
                                    "DELETE",
                                    format!("/api/skills/{del_id}"),
                                    None,
                                    cx,
                                )
                            }),
                        ));
                    }
                }
                HubTab::Memory => {
                    let del_id = id.clone();
                    actions = actions.child(action_button(
                        format!("hub-mem-del-{id}"),
                        "删除",
                        ButtonKind::Danger,
                        cx.listener(move |this, _, _, cx| {
                            this.hub_request(
                                "DELETE",
                                format!("/api/memories/{del_id}"),
                                None,
                                cx,
                            )
                        }),
                    ));
                }
                HubTab::Knowledge => {
                    let del_id = id.clone();
                    actions = actions.child(action_button(
                        format!("hub-know-del-{id}"),
                        "删除",
                        ButtonKind::Danger,
                        cx.listener(move |this, _, _, cx| {
                            this.hub_request(
                                "DELETE",
                                format!("/api/knowledge/{del_id}"),
                                None,
                                cx,
                            )
                        }),
                    ));
                }
                HubTab::Routines => {
                    let toggle_path = if enabled {
                        format!("/api/routines/{id}/disable")
                    } else {
                        format!("/api/routines/{id}/enable")
                    };
                    actions = actions.child(action_button(
                        format!("hub-routine-toggle-{id}"),
                        if enabled { "停用" } else { "启用" },
                        ButtonKind::Ghost,
                        cx.listener(move |this, _, _, cx| {
                            this.hub_request("POST", toggle_path.clone(), None, cx)
                        }),
                    ));
                    let run_id = id.clone();
                    actions = actions.child(action_button(
                        format!("hub-routine-run-{id}"),
                        "运行",
                        ButtonKind::Primary,
                        cx.listener(move |this, _, _, cx| {
                            this.hub_request(
                                "POST",
                                format!("/api/routines/{run_id}/run"),
                                None,
                                cx,
                            )
                        }),
                    ));
                    let del_id = id.clone();
                    actions = actions.child(action_button(
                        format!("hub-routine-del-{id}"),
                        "删除",
                        ButtonKind::Danger,
                        cx.listener(move |this, _, _, cx| {
                            this.hub_request(
                                "DELETE",
                                format!("/api/routines/{del_id}"),
                                None,
                                cx,
                            )
                        }),
                    ));
                }
                HubTab::Mcp => {
                    let toggle_id = id.clone();
                    actions = actions.child(action_button(
                        format!("hub-mcp-toggle-{id}"),
                        if enabled { "停用" } else { "启用" },
                        ButtonKind::Ghost,
                        cx.listener(move |this, _, _, cx| {
                            this.hub_request(
                                "PATCH",
                                format!("/api/mcp-servers/{toggle_id}"),
                                Some(json!({"enabled": !enabled})),
                                cx,
                            )
                        }),
                    ));
                    let del_id = id.clone();
                    actions = actions.child(action_button(
                        format!("hub-mcp-del-{id}"),
                        "删除",
                        ButtonKind::Danger,
                        cx.listener(move |this, _, _, cx| {
                            this.hub_request(
                                "DELETE",
                                format!("/api/mcp-servers/{del_id}"),
                                None,
                                cx,
                            )
                        }),
                    ));
                }
                HubTab::Channels => {
                    let toggle_id = id.clone();
                    actions = actions.child(action_button(
                        format!("hub-channel-toggle-{id}"),
                        if enabled { "停用" } else { "启用" },
                        ButtonKind::Ghost,
                        cx.listener(move |this, _, _, cx| {
                            this.hub_request(
                                "PATCH",
                                format!("/api/channels/{toggle_id}"),
                                Some(json!({"enabled": !enabled})),
                                cx,
                            )
                        }),
                    ));
                    let del_id = id.clone();
                    actions = actions.child(action_button(
                        format!("hub-channel-del-{id}"),
                        "删除",
                        ButtonKind::Danger,
                        cx.listener(move |this, _, _, cx| {
                            this.hub_request(
                                "DELETE",
                                format!("/api/channels/{del_id}"),
                                None,
                                cx,
                            )
                        }),
                    ));
                }
                HubTab::Audit => {}
                HubTab::Collaboration => {}
                HubTab::Agent => {}
            }
            let card = div()
                .flex()
                .flex_col()
                .gap_1()
                .w_full()
                .px_3()
                .py_2()
                .rounded(dp(6.))
                .bg(rgb(CARD))
                .border_1()
                .border_color(rgb(BORDER))
                .child(
                    div()
                        .flex()
                        .flex_row()
                        .items_center()
                        .justify_between()
                        .gap_2()
                        .w_full()
                        .child(
                            div()
                                .flex_1()
                                .min_w(px(0.))
                                .truncate()
                                .text_sm()
                                .text_color(rgb(TEXT))
                                .child(name),
                        )
                        .child(actions),
                )
                .child(
                    div()
                        .whitespace_normal()
                        .text_xs()
                        .text_color(rgb(MUTED))
                        .child(meta),
                );
            list = list.child(card);
        }

        if tab == HubTab::Memory {
            if let Some(extra) = self.hub_extra.clone() {
                let proposals: Vec<Value> = extra
                    .get("proposals")
                    .and_then(Value::as_array)
                    .cloned()
                    .unwrap_or_default();
                if !proposals.is_empty() {
                    list = list.child(
                        div()
                            .pt_2()
                            .text_sm()
                            .text_color(rgb(ACCENT))
                            .child(format!("待确认记忆提议（{}）", proposals.len())),
                    );
                    for proposal in proposals.into_iter().take(20) {
                        let id = proposal
                            .get("id")
                            .and_then(Value::as_str)
                            .unwrap_or("")
                            .to_string();
                        let text = short_text(
                            &one_line(
                                proposal
                                    .get("text")
                                    .and_then(Value::as_str)
                                    .unwrap_or(""),
                            ),
                            120,
                        );
                        let category = proposal
                            .get("category")
                            .and_then(Value::as_str)
                            .unwrap_or("work")
                            .to_string();
                        let source = short_text(
                            &one_line(
                                proposal
                                    .get("sourceText")
                                    .and_then(Value::as_str)
                                    .unwrap_or(""),
                            ),
                            90,
                        );
                        let approve_id = id.clone();
                        let reject_id = id.clone();
                        list = list.child(
                            div()
                                .flex()
                                .flex_row()
                                .items_center()
                                .justify_between()
                                .gap_2()
                                .w_full()
                                .px_3()
                                .py_2()
                                .rounded(dp(6.))
                                .bg(rgb(CARD))
                                .border_1()
                                .border_color(rgb(ACCENT))
                                .child(
                                    div()
                                        .flex()
                                        .flex_col()
                                        .gap_1()
                                        .flex_1()
                                        .min_w(px(0.))
                                        .child(
                                            div()
                                                .whitespace_normal()
                                                .text_sm()
                                                .text_color(rgb(TEXT))
                                                .child(text),
                                        )
                                        .child(
                                            div()
                                                .whitespace_normal()
                                                .text_xs()
                                                .text_color(rgb(MUTED))
                                                .child(format!(
                                                    "类别: {category} · 来源: {source}"
                                                )),
                                        ),
                                )
                                .child(
                                    div()
                                        .flex()
                                        .flex_row()
                                        .gap_1()
                                        .flex_none()
                                        .child(action_button(
                                            format!("hub-memprop-ok-{id}"),
                                            "确认",
                                            ButtonKind::Primary,
                                            cx.listener(move |this, _, _, cx| {
                                                this.hub_request(
                                                    "POST",
                                                    format!(
                                                        "/api/memory-proposals/{approve_id}/approve"
                                                    ),
                                                    None,
                                                    cx,
                                                )
                                            }),
                                        ))
                                        .child(action_button(
                                            format!("hub-memprop-no-{id}"),
                                            "忽略",
                                            ButtonKind::Ghost,
                                            cx.listener(move |this, _, _, cx| {
                                                this.hub_request(
                                                    "POST",
                                                    format!(
                                                        "/api/memory-proposals/{reject_id}/reject"
                                                    ),
                                                    None,
                                                    cx,
                                                )
                                            }),
                                        )),
                                ),
                        );
                    }
                }
            }
        }

        if tab == HubTab::Skills {
            if let Some(extra) = self.hub_extra.clone() {
                let proposals: Vec<Value> = extra
                    .get("proposals")
                    .and_then(Value::as_array)
                    .cloned()
                    .unwrap_or_default();
                let pending: Vec<Value> = proposals
                    .into_iter()
                    .filter(|proposal| {
                        proposal.get("status").and_then(Value::as_str) == Some("pending")
                    })
                    .collect();
                if !pending.is_empty() {
                    list = list.child(
                        div()
                            .pt_2()
                            .text_sm()
                            .text_color(rgb(ACCENT))
                            .child("待确认技能提议"),
                    );
                    for proposal in pending {
                        let id = proposal
                            .get("id")
                            .and_then(Value::as_str)
                            .unwrap_or("")
                            .to_string();
                        let name = short_text(
                            &one_line(
                                proposal
                                    .get("name")
                                    .and_then(Value::as_str)
                                    .unwrap_or(""),
                            ),
                            80,
                        );
                        let desc = one_line(
                            proposal
                                .get("description")
                                .and_then(Value::as_str)
                                .unwrap_or(""),
                        );
                        let approve_id = id.clone();
                        let reject_id = id.clone();
                        list = list.child(
                            div()
                                .flex()
                                .flex_row()
                                .items_center()
                                .justify_between()
                                .gap_2()
                                .w_full()
                                .px_3()
                                .py_2()
                                .rounded(dp(6.))
                                .bg(rgb(CARD))
                                .border_1()
                                .border_color(rgb(BORDER))
                                .child(
                                    div()
                                        .flex()
                                        .flex_col()
                                        .gap_1()
                                        .flex_1()
                                        .min_w(px(0.))
                                        .child(div().text_sm().text_color(rgb(TEXT)).child(name))
                                        .child(div().text_xs().text_color(rgb(MUTED)).child(desc)),
                                )
                                .child(
                                    div()
                                        .flex()
                                        .flex_row()
                                        .gap_1()
                                        .flex_none()
                                        .child(action_button(
                                            format!("hub-prop-ok-{id}"),
                                            "确认",
                                            ButtonKind::Primary,
                                            cx.listener(move |this, _, _, cx| {
                                                this.hub_request(
                                                    "POST",
                                                    format!(
                                                        "/api/skill-proposals/{approve_id}/approve"
                                                    ),
                                                    None,
                                                    cx,
                                                )
                                            }),
                                        ))
                                        .child(action_button(
                                            format!("hub-prop-no-{id}"),
                                            "忽略",
                                            ButtonKind::Ghost,
                                            cx.listener(move |this, _, _, cx| {
                                                this.hub_request(
                                                    "POST",
                                                    format!(
                                                        "/api/skill-proposals/{reject_id}/reject"
                                                    ),
                                                    None,
                                                    cx,
                                                )
                                            }),
                                        )),
                                ),
                        );
                    }
                }
            }
        }

        let mut scroll_content = div().flex().flex_col().w_full();
        if let Some(form) = form_view {
            scroll_content = scroll_content.child(form);
        }
        scroll_content = scroll_content.child(list);
        view.child(
            div()
                .id("hub-scroll")
                .flex_1()
                .min_h(px(0.))
                .w_full()
                .overflow_y_scroll()
                .child(scroll_content),
        )
    }
}

impl Render for Launcher {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if let Some(scale) = self.pending_scale.take() {
            window.set_rem_size(px(16.0 * scale));
        }
        if let Some((width, height)) = self.pending_resize.take() {
            window.resize(size(px(width), px(height)));
        }
        if self.pending_focus_input {
            self.pending_focus_input = false;
            let input = self.msg_input.clone();
            window.defer(cx, move |window, cx| {
                TextInput::focus(&input, window, cx);
            });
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
    }
}

impl gpui::Focusable for Launcher {
    fn focus_handle(&self, _: &gpui::App) -> FocusHandle {
        self._focus_handle.clone()
    }
}

fn patch_touches_sensitive(args: &Value) -> bool {
    let Some(patch) = args.get("patch").and_then(Value::as_object) else {
        return false;
    };
    let non_empty_section = |key: &str| {
        patch
            .get(key)
            .map(|value| {
                value
                    .as_object()
                    .map(|object| !object.is_empty())
                    .unwrap_or(true)
            })
            .unwrap_or(false)
    };
    if non_empty_section("policy") || non_empty_section("sandbox") {
        return true;
    }
    const SENSITIVE_RUNTIME_KEYS: [&str; 8] = [
        "engine",
        "modelId",
        "baseUrl",
        "modelTokenEnv",
        "providerId",
        "maxCostMicros",
        "inputPriceMicrosPer1k",
        "outputPriceMicrosPer1k",
    ];
    patch
        .get("runtime")
        .and_then(Value::as_object)
        .is_some_and(|runtime| {
            SENSITIVE_RUNTIME_KEYS
                .iter()
                .any(|key| runtime.contains_key(*key))
        })
}

fn parse_mcp_args(input: &str) -> Result<Value, String> {
    let trimmed = input.trim();
    if trimmed.is_empty() {
        return Ok(json!([]));
    }
    if trimmed.starts_with('[') {
        let value: Value = serde_json::from_str(trimmed)
            .map_err(|error| format!("参数 JSON 解析失败: {error}"))?;
        let items = value
            .as_array()
            .ok_or_else(|| "参数应为每行一个，或为 JSON 字符串数组".to_string())?;
        let mut args = Vec::with_capacity(items.len());
        for item in items {
            let text = item
                .as_str()
                .ok_or_else(|| "参数数组只能包含字符串".to_string())?;
            args.push(text.to_string());
        }
        return Ok(json!(args));
    }
    let args: Vec<String> = trimmed
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty())
        .map(str::to_string)
        .collect();
    Ok(json!(args))
}

fn parse_price(label: &str, raw: String) -> Result<i64, String> {
    let raw = raw.trim();
    if raw.is_empty() {
        return Ok(0);
    }
    match raw.parse::<i64>() {
        Ok(value) if value >= 0 => Ok(value),
        _ => Err(format!("{label}必须是非负整数")),
    }
}

fn split_model_list(input: &str) -> Vec<String> {
    let mut models: Vec<String> = Vec::new();
    for part in input.split(|ch| matches!(ch, ',' | ';' | '\n' | '\r')) {
        let item = part.trim();
        if !item.is_empty() && !models.iter().any(|existing| existing == item) {
            models.push(item.to_string());
        }
    }
    models
}

fn valid_secret_name(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 128
        && name
            .chars()
            .all(|ch| ch.is_ascii_alphanumeric() || matches!(ch, '_' | '-' | '.'))
}

fn provider_form_presets() -> Vec<(&'static str, &'static str, &'static str, &'static str)> {
    vec![
        (
            "OpenAI",
            "openai",
            "https://api.openai.com/v1",
            "OPENAI_API_KEY",
        ),
        (
            "Anthropic",
            "anthropic",
            "https://api.anthropic.com",
            "ANTHROPIC_API_KEY",
        ),
        (
            "DeepSeek",
            "openai",
            "https://api.deepseek.com/v1",
            "DEEPSEEK_API_KEY",
        ),
        (
            "OpenRouter",
            "openai",
            "https://openrouter.ai/api/v1",
            "OPENROUTER_API_KEY",
        ),
        (
            "Gemini",
            "openai",
            "https://generativelanguage.googleapis.com/v1beta/openai/",
            "GEMINI_API_KEY",
        ),
        (
            "Ollama (本地)",
            "openai",
            "http://127.0.0.1:11434/v1",
            "",
        ),
        ("Pi", "pi", "", ""),
    ]
}

fn parse_mcp_env(input: &str) -> Result<Value, String> {
    let trimmed = input.trim();
    if trimmed.is_empty() {
        return Ok(json!({}));
    }
    if trimmed.starts_with('{') {
        let value: Value = serde_json::from_str(trimmed)
            .map_err(|error| format!("环境变量 JSON 解析失败: {error}"))?;
        let map = value
            .as_object()
            .ok_or_else(|| "环境变量应为 KEY=VALUE，或为 JSON 对象".to_string())?;
        let mut env = serde_json::Map::new();
        for (key, item) in map {
            let text = item
                .as_str()
                .ok_or_else(|| format!("环境变量 {key} 的值必须是字符串"))?;
            env.insert(key.clone(), json!(text));
        }
        return Ok(Value::Object(env));
    }
    let mut env = serde_json::Map::new();
    for raw in trimmed.split(|ch| ch == '\n' || ch == ';') {
        let entry = raw.trim();
        if entry.is_empty() {
            continue;
        }
        let Some((key, value)) = entry.split_once('=') else {
            return Err(format!("环境变量项 `{entry}` 应为 KEY=VALUE"));
        };
        let key = key.trim();
        if key.is_empty() {
            return Err("环境变量名为空".into());
        }
        if key.chars().any(|ch| ch.is_whitespace() || ch == '=') {
            return Err(format!("环境变量名 `{key}` 不能包含空白或等号"));
        }
        if env.contains_key(key) {
            return Err(format!("环境变量重复: {key}"));
        }
        env.insert(key.to_string(), json!(value.trim()));
    }
    Ok(Value::Object(env))
}

fn one_line(text: &str) -> String {
    text.chars()
        .map(|ch| match ch {
            '\n' | '\r' => ' ',
            other => other,
        })
        .collect()
}

fn merge_missing_settings(target: &mut Value, base: &Value) {
    let (Some(target_obj), Some(base_obj)) = (target.as_object_mut(), base.as_object()) else {
        return;
    };
    for (key, value) in base_obj {
        match target_obj.get_mut(key) {
            None => {
                target_obj.insert(key.clone(), value.clone());
            }
            Some(existing) if existing.is_object() && value.is_object() => {
                merge_missing_settings(existing, value);
            }
            _ => {}
        }
    }
}

fn resize_handle(
    id: &'static str,
    edge: ResizeEdge,
    cursor: CursorStyle,
) -> Stateful<Div> {
    div()
        .id(id)
        .absolute()
        .cursor(cursor)
        .on_mouse_down(MouseButton::Left, move |_, window, _| {
            window.start_window_resize(edge);
        })
}

fn action_button(
    id: impl Into<ElementId>,
    label: impl Into<SharedString>,
    kind: ButtonKind,
    on_click: impl Fn(&ClickEvent, &mut Window, &mut gpui::App) + 'static,
) -> Stateful<Div> {
    let (bg, fg, border) = match kind {
        ButtonKind::Primary => (0x3a2f1c, ACCENT, 0x6b5228),
        ButtonKind::Ghost => (0x1a212d, 0xc8d1de, BORDER),
        ButtonKind::Danger => (0x2e1c1f, DANGER, 0x6b3038),
    };
    div()
        .id(id)
        .flex_none()
        .px(dp(10.))
        .py(dp(5.))
        .rounded(dp(5.))
        .bg(rgb(bg))
        .border_1()
        .border_color(rgb(border))
        .text_size(dp(12.))
        .line_height(dp(16.))
        .text_color(rgb(fg))
        .cursor_pointer()
        .hover(|style| style.opacity(0.86))
        .active(|style| style.opacity(0.7))
        .on_click(on_click)
        .child(label.into())
}

fn chip_label(active: bool, label: &str) -> String {
    if active {
        format!("✓ {label}")
    } else {
        label.to_string()
    }
}

const PERMISSION_CATEGORIES: [(&str, &str); 8] = [
    ("read", "读取"),
    ("write", "文件写入"),
    ("command", "命令执行"),
    ("web", "网络/浏览器"),
    ("computer", "桌面操作"),
    ("connector", "连接器"),
    ("send_out", "对外发送"),
    ("config", "配置修改"),
];

fn apply_mcp_permission(current: &mut String, mode: &str) -> bool {
    if !matches!(mode, "never" | "ask" | "always") {
        return false;
    }
    *current = mode.to_string();
    true
}

fn apply_category_permission(
    permissions: &mut HashMap<String, String>,
    category: &str,
    mode: &str,
) -> bool {
    if !PERMISSION_CATEGORIES.iter().any(|(key, _)| *key == category) {
        return false;
    }
    match mode {
        "inherit" => {
            permissions.remove(category);
            true
        }
        "always" | "ask" | "never" => {
            permissions.insert(category.to_string(), mode.to_string());
            true
        }
        _ => false,
    }
}

fn apply_tool_policy(
    allowed: &mut Vec<String>,
    auto_approve: &mut Vec<String>,
    name: &str,
    mode: &str,
) -> bool {
    match mode {
        "deny" => {
            allowed.retain(|tool| tool != name);
            auto_approve.retain(|tool| tool != name);
        }
        "allow" => {
            if !allowed.iter().any(|tool| tool == name) {
                allowed.push(name.to_string());
            }
            auto_approve.retain(|tool| tool != name);
        }
        "auto" => {
            if !allowed.iter().any(|tool| tool == name) {
                allowed.push(name.to_string());
            }
            if !auto_approve.iter().any(|tool| tool == name) {
                auto_approve.push(name.to_string());
            }
        }
        _ => return false,
    }
    true
}

fn toggle_chip(
    id: impl Into<ElementId>,
    label: impl Into<SharedString>,
    active: bool,
    on_click: impl Fn(&ClickEvent, &mut Window, &mut gpui::App) + 'static,
) -> Stateful<Div> {
    let label = label.into();
    let label_text = chip_label(active, &label);
    div()
        .id(id)
        .flex_none()
        .px(dp(8.))
        .py(dp(4.))
        .rounded(dp(4.))
        .border_1()
        .border_color(rgb(if active { ACCENT } else { BORDER }))
        .bg(rgb(if active { 0x3a2f1c } else { 0x171d27 }))
        .text_size(dp(11.))
        .line_height(dp(14.))
        .text_color(rgb(if active { ACCENT } else { MUTED }))
        .cursor_pointer()
        .hover(|style| style.opacity(0.86))
        .on_click(on_click)
        .child(label_text)
}

fn policy_chip(
    id: impl Into<ElementId>,
    label: impl Into<SharedString>,
    active: bool,
    danger: bool,
    on_click: impl Fn(&ClickEvent, &mut Window, &mut gpui::App) + 'static,
) -> Stateful<Div> {
    let label = label.into();
    let label_text = chip_label(active, &label);
    let (border, bg, fg) = if active {
        if danger {
            (0x6b3038, 0x2e1c1f, DANGER)
        } else {
            (ACCENT, 0x3a2f1c, ACCENT)
        }
    } else {
        (BORDER, 0x171d27, MUTED)
    };
    div()
        .id(id)
        .flex_none()
        .px(dp(8.))
        .py(dp(4.))
        .rounded(dp(4.))
        .border_1()
        .border_color(rgb(border))
        .bg(rgb(bg))
        .text_size(dp(11.))
        .line_height(dp(14.))
        .text_color(rgb(fg))
        .cursor_pointer()
        .hover(|style| style.opacity(0.86))
        .on_click(on_click)
        .child(label_text)
}

#[derive(Clone, Debug, PartialEq)]
struct BotRoleTemplate {
    id: String,
    name: String,
    description: String,
    category: String,
    thinking_level: String,
    avatar_color: String,
    system_prompt: String,
    quick_prompts: Vec<String>,
}

fn parse_bot_roles(value: &Value) -> Vec<BotRoleTemplate> {
    let Some(items) = value.get("roles").and_then(Value::as_array) else {
        return Vec::new();
    };
    items
        .iter()
        .filter_map(|role| {
            let id = role
                .get("id")
                .and_then(Value::as_str)
                .unwrap_or("")
                .trim()
                .to_string();
            if id.is_empty() {
                return None;
            }
            let text = |key: &str| {
                role.get(key)
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .trim()
                    .to_string()
            };
            let name = {
                let raw = text("name");
                if raw.is_empty() {
                    id.clone()
                } else {
                    raw
                }
            };
            let quick_prompts = role
                .get("quickPrompts")
                .and_then(Value::as_array)
                .map(|items| {
                    items
                        .iter()
                        .filter_map(Value::as_str)
                        .map(str::to_string)
                        .collect()
                })
                .unwrap_or_default();
            Some(BotRoleTemplate {
                id,
                name,
                description: text("description"),
                category: text("category"),
                thinking_level: text("thinkingLevel"),
                avatar_color: text("avatarColor"),
                system_prompt: text("systemPrompt"),
                quick_prompts,
            })
        })
        .collect()
}

fn role_color(raw: &str) -> u32 {
    let normalized = raw.trim().to_ascii_lowercase();
    if let Some(hex) = normalized.strip_prefix('#') {
        if hex.len() == 6 {
            if let Ok(value) = u32::from_str_radix(hex, 16) {
                return value;
            }
        }
    }
    match normalized.as_str() {
        "blue" => 0x4c8dff,
        "indigo" => 0x6366f1,
        "green" => 0x4cc38a,
        "emerald" => 0x34d399,
        "lime" => 0x84cc16,
        "teal" => 0x2dd4bf,
        "sky" => 0x7dd3fc,
        "cyan" => 0x38bdf8,
        "orange" => 0xf6a14c,
        "amber" => 0xf59e0b,
        "yellow" => 0xf6d365,
        "brown" => 0xb98762,
        "red" => 0xef6b6b,
        "pink" => 0xf472b6,
        "purple" | "violet" => 0xa78bfa,
        "gray" | "grey" | "slate" => 0x8a96a8,
        _ => 0x5b8ff9,
    }
}

fn role_chip(
    id: impl Into<ElementId>,
    label: impl Into<SharedString>,
    color: &str,
    active: bool,
    on_click: impl Fn(&ClickEvent, &mut Window, &mut gpui::App) + 'static,
) -> Stateful<Div> {
    let label = label.into();
    div()
        .id(id)
        .flex_none()
        .flex()
        .flex_row()
        .items_center()
        .gap(dp(5.))
        .px(dp(8.))
        .py(dp(4.))
        .rounded(dp(4.))
        .border_1()
        .border_color(rgb(if active { ACCENT } else { BORDER }))
        .bg(rgb(if active { 0x3a2f1c } else { 0x171d27 }))
        .cursor_pointer()
        .hover(|style| style.opacity(0.86))
        .on_click(on_click)
        .child(
            div()
                .size(dp(7.))
                .rounded_full()
                .bg(rgb(role_color(color))),
        )
        .child(
            div()
                .text_size(dp(11.))
                .line_height(dp(14.))
                .text_color(rgb(if active { ACCENT } else { MUTED }))
                .child(chip_label(active, &label)),
        )
}

fn form_panel() -> Div {
    div()
        .flex()
        .flex_col()
        .gap_2()
        .w_full()
        .px_4()
        .py_2()
        .border_b_1()
        .border_color(rgb(BORDER))
}

fn is_computer_tool_name(name: &str) -> bool {
    matches!(
        name,
        "screenshot"
            | "screen_detect"
            | "keys"
            | "pointer"
            | "ui_tree"
            | "ui_action"
            | "open_app"
            | "open_file"
            | "list_apps"
    )
}

fn render_computer_steps(steps: &[Value]) -> Div {
    let mut list = div().flex().flex_col().gap_1().w_full();
    for step in steps.iter().rev().take(20) {
        let text = |key: &str| {
            step.get(key)
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string()
        };
        let tool = text("tool");
        if tool.is_empty() {
            continue;
        }
        let action = text("action");
        let app = text("app");
        let window_title = text("windowTitle");
        let status = text("status");
        let error_code = text("errorCode");
        let screenshot_path = text("screenshotPath");
        let created_at = text("createdAt");
        let duration_ms = step
            .get("durationMs")
            .and_then(Value::as_i64)
            .unwrap_or(0);
        let (status_label, color) = match status.as_str() {
            "ok" => ("完成", SUCCESS),
            "blocked" => ("已阻止", DANGER),
            "failed" => ("失败", DANGER),
            other => (other, MUTED),
        };
        let time = created_at.chars().skip(11).take(8).collect::<String>();
        let title = if action.is_empty() {
            tool.clone()
        } else {
            format!("{tool} · {action}")
        };
        let mut meta_parts = Vec::new();
        if !app.is_empty() {
            meta_parts.push(format!("应用: {app}"));
        }
        if !window_title.is_empty() {
            meta_parts.push(format!("窗口: {window_title}"));
        }
        if duration_ms > 0 {
            meta_parts.push(format!("{duration_ms} ms"));
        }
        if !time.is_empty() {
            meta_parts.push(time);
        }
        if !error_code.is_empty() {
            meta_parts.push(format!("错误: {error_code}"));
        }
        let mut card = div()
            .flex()
            .flex_col()
            .gap(dp(2.))
            .w_full()
            .px_3()
            .py_2()
            .rounded(dp(6.))
            .bg(rgb(CARD))
            .border_1()
            .border_color(rgb(BORDER))
            .child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .justify_between()
                    .gap_2()
                    .child(
                        div()
                            .flex_1()
                            .min_w(px(0.))
                            .truncate()
                            .text_xs()
                            .text_color(rgb(TEXT))
                            .child(short_text(&one_line(&title), 160)),
                    )
                    .child(
                        div()
                            .flex_none()
                            .text_xs()
                            .text_color(rgb(color))
                            .child(status_label.to_string()),
                    ),
            );
        if !meta_parts.is_empty() {
            card = card.child(
                div()
                    .text_xs()
                    .text_color(rgb(if status == "ok" { MUTED } else { DANGER }))
                    .whitespace_normal()
                    .child(short_text(&one_line(&meta_parts.join(" · ")), 220)),
            );
        }
        if !screenshot_path.is_empty() {
            card = card.child(
                div()
                    .text_xs()
                    .text_color(rgb(MUTED))
                    .whitespace_normal()
                    .child(short_text(&format!("截图: {screenshot_path}"), 180)),
            );
        }
        list = list.child(card);
    }
    list
}

fn agent_badge(text: impl Into<SharedString>, color: u32) -> Div {
    div()
        .flex_none()
        .px(dp(6.))
        .py(dp(1.))
        .rounded(dp(4.))
        .border_1()
        .border_color(rgb(color))
        .text_size(dp(10.))
        .line_height(dp(12.))
        .text_color(rgb(color))
        .child(text.into())
}

fn agent_section(title: &str, hint: &str) -> Div {
    div()
        .flex()
        .flex_col()
        .gap(dp(2.))
        .w_full()
        .child(
            div()
                .text_sm()
                .text_color(rgb(ACCENT))
                .child(title.to_string()),
        )
        .when(!hint.is_empty(), |column| {
            column.child(
                div()
                    .text_xs()
                    .text_color(rgb(MUTED))
                    .whitespace_normal()
                    .child(hint.to_string()),
            )
        })
}

fn field_stretch(label: &str, input: Entity<TextInput>) -> Div {
    div()
        .flex()
        .flex_col()
        .gap(dp(3.))
        .w_full()
        .child(
            div()
                .text_size(dp(11.))
                .text_color(rgb(MUTED))
                .child(label.to_string()),
        )
        .child(
            div()
                .px(dp(8.))
                .py(dp(4.))
                .rounded(dp(5.))
                .bg(rgb(INPUT_BG))
                .border_1()
                .border_color(rgb(BORDER))
                .child(input),
        )
}

fn choice_chips() -> Div {
    div()
        .flex()
        .flex_row()
        .flex_wrap()
        .items_center()
        .gap_1()
        .w_full()
}

fn choice_group(label: &str, chips: Div) -> Div {
    div()
        .flex()
        .flex_col()
        .gap(dp(3.))
        .w_full()
        .child(
            div()
                .text_size(dp(11.))
                .text_color(rgb(MUTED))
                .child(label.to_string()),
        )
        .child(chips)
}

fn form_actions(
    label: &str,
    hint: &str,
    on_click: impl Fn(&ClickEvent, &mut Window, &mut gpui::App) + 'static,
) -> Div {
    div()
        .flex()
        .flex_row()
        .items_center()
        .flex_wrap()
        .gap_2()
        .child(action_button(
            "hub-create",
            label,
            ButtonKind::Primary,
            on_click,
        ))
        .child(
            div()
                .text_xs()
                .text_color(rgb(MUTED))
                .child(hint.to_string()),
        )
}

fn home_dir_string() -> Option<String> {
    if let Ok(home) = std::env::var("HOME") {
        if !home.trim().is_empty() {
            return Some(home);
        }
    }
    if let Ok(profile) = std::env::var("USERPROFILE") {
        if !profile.trim().is_empty() {
            return Some(profile);
        }
    }
    match (std::env::var("HOMEDRIVE"), std::env::var("HOMEPATH")) {
        (Ok(drive), Ok(path)) if !drive.trim().is_empty() || !path.trim().is_empty() => {
            Some(format!("{drive}{path}"))
        }
        _ => None,
    }
}

fn expand_home_path_with_home(path: &str, home: Option<&str>) -> String {
    let trimmed = path.trim();
    if trimmed == "~" {
        return home.unwrap_or("~").to_string();
    }
    if let Some(rest) = trimmed
        .strip_prefix("~/")
        .or_else(|| trimmed.strip_prefix("~\\"))
    {
        if let Some(home) = home {
            let separator = if home.contains('\\') { '\\' } else { '/' };
            return format!(
                "{}{}{}",
                home.trim_end_matches(['/', '\\']),
                separator,
                rest
            );
        }
    }
    trimmed.to_string()
}

fn expand_home_path(path: &str) -> String {
    let home = home_dir_string();
    expand_home_path_with_home(path, home.as_deref())
}

fn bot_choices(extra: Option<&Value>) -> Vec<(String, String)> {
    extra
        .and_then(|value| value.get("bots"))
        .and_then(Value::as_array)
        .map(|items| {
            items
                .iter()
                .filter_map(|bot| {
                    if bot
                        .get("archived")
                        .and_then(Value::as_bool)
                        .unwrap_or(false)
                    {
                        return None;
                    }
                    let id = bot.get("id").and_then(Value::as_str)?.to_string();
                    let name = bot
                        .get("name")
                        .and_then(Value::as_str)
                        .unwrap_or("")
                        .trim()
                        .to_string();
                    let label = if name.is_empty() {
                        id.clone()
                    } else {
                        name
                    };
                    Some((id, label))
                })
                .collect()
        })
        .unwrap_or_default()
}

fn model_choices(extra: Option<&Value>) -> Vec<(String, String)> {
    let mut choices: Vec<(String, String)> = Vec::new();
    let Some(providers) = extra
        .and_then(|value| value.get("providers"))
        .and_then(Value::as_array)
    else {
        return choices;
    };
    for provider in providers {
        if provider.get("enabled").and_then(Value::as_bool) == Some(false) {
            continue;
        }
        let provider_name = provider
            .get("providerName")
            .or_else(|| provider.get("providerId"))
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();
        let mut add_model = |model_id: &str| {
            if model_id.is_empty() || choices.iter().any(|(id, _)| id == model_id) {
                return;
            }
            let label = if provider_name.is_empty() {
                model_id.to_string()
            } else {
                format!("{provider_name} · {model_id}")
            };
            choices.push((model_id.to_string(), label));
        };
        if let Some(models) = provider.get("models").and_then(Value::as_array) {
            for model in models {
                if let Some(model_id) = model.as_str() {
                    add_model(model_id);
                }
            }
        }
        if let Some(default_model) = provider.get("defaultModel").and_then(Value::as_str) {
            add_model(default_model);
        }
    }
    choices
}

fn dp(value: f32) -> gpui::Rems {
    gpui::rems(value / 16.0)
}

fn field(label: &str, input: Entity<TextInput>, width: gpui::Rems) -> Div {
    div()
        .flex()
        .flex_col()
        .gap(dp(3.))
        .w(width)
        .child(
            div()
                .text_size(dp(11.))
                .text_color(rgb(MUTED))
                .child(label.to_string()),
        )
        .child(
            div()
                .px(dp(8.))
                .py(dp(4.))
                .rounded(dp(5.))
                .bg(rgb(INPUT_BG))
                .border_1()
                .border_color(rgb(BORDER))
                .child(input),
        )
}

fn url_encode_segment(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    for byte in raw.as_bytes() {
        let ch = *byte as char;
        if ch.is_ascii_alphanumeric() || matches!(ch, '-' | '_' | '.' | '~') {
            out.push(ch);
        } else {
            out.push_str(&format!("%{byte:02X}"));
        }
    }
    out
}

fn section(title: &str) -> Div {
    div()
        .flex()
        .flex_col()
        .gap_2()
        .w_full()
        .child(
            div()
                .text_sm()
                .text_color(rgb(ACCENT))
                .child(title.to_string()),
        )
}

fn banner(text: impl Into<SharedString>, color: u32) -> Div {
    div()
        .w_full()
        .px_3()
        .py_2()
        .rounded(dp(5.))
        .bg(rgb(0x151b24))
        .border_1()
        .border_color(rgb(color))
        .text_size(dp(12.))
        .line_height(dp(17.))
        .text_color(rgb(color))
        .whitespace_normal()
        .child(text.into())
}

fn tool_call_block(event: &model::RunEventView) -> Div {
    let color = match event.status.as_str() {
        "completed" => SUCCESS,
        "failed" | "denied" => DANGER,
        "approval_required" | "suspended" | "running" | "requested" => ACCENT,
        _ => MUTED,
    };
    let status = model::run_event_status_label(&event.status);
    let title = format!(
        "工具调用 · {}",
        event.tool_name.as_deref().unwrap_or("未知工具")
    );
    let mut block = div()
        .flex()
        .flex_col()
        .gap(dp(4.))
        .w_full()
        .px_3()
        .py_2()
        .rounded(dp(8.))
        .bg(rgb(0x121821))
        .border_1()
        .border_color(rgb(BORDER))
        .child(
            div()
                .flex()
                .flex_row()
                .items_center()
                .gap_2()
                .w_full()
                .child(div().flex_none().size(dp(7.)).rounded_full().bg(rgb(color)))
                .child(
                    div()
                        .flex_1()
                        .min_w(px(0.))
                        .truncate()
                        .text_xs()
                        .text_color(rgb(TEXT))
                        .child(title),
                )
                .child(
                    div()
                        .flex_none()
                        .text_xs()
                        .text_color(rgb(color))
                        .child(status),
                ),
        );
    if let Some(args) = event.args.as_ref() {
        block = block.child(
            div()
                .whitespace_normal()
                .text_xs()
                .text_color(rgb(0xb8c4d6))
                .child(format!("参数: {}", trace_value_preview(args))),
        );
    }
    if let Some(result) = event.result.as_ref() {
        block = block.child(
            div()
                .whitespace_normal()
                .text_xs()
                .text_color(rgb(0xa9c9b8))
                .child(format!("结果: {}", trace_value_preview(result))),
        );
    }
    if let Some(error) = event.error.as_ref() {
        block = block.child(
            div()
                .whitespace_normal()
                .text_xs()
                .text_color(rgb(DANGER))
                .child(format!(
                    "错误: {}",
                    short_text(&model::error_text(error), 220)
                )),
        );
    }
    block
}

fn task_status_label(status: &str) -> &'static str {
    match status {
        "pending" => "等待",
        "running" | "dispatched" => "运行中",
        "completed" => "已完成",
        "failed" => "失败",
        "cancelled" => "已取消",
        "paused" => "已暂停",
        "draft" => "草稿",
        _ => "处理中",
    }
}

fn task_status_color(status: &str) -> u32 {
    match status {
        "completed" => SUCCESS,
        "failed" => DANGER,
        "cancelled" => MUTED,
        "running" | "dispatched" | "pending" | "paused" => ACCENT,
        _ => MUTED,
    }
}

fn answer_bubble(text: String, streaming: bool) -> Div {
    let rendered = if streaming {
        format!("{text}▍")
    } else {
        text
    };
    div()
        .w_full()
        .px_3()
        .py_2()
        .rounded(dp(8.))
        .bg(rgb(ASSISTANT_BUBBLE))
        .border_1()
        .border_color(rgb(BORDER))
        .child(
            div()
                .whitespace_normal()
                .text_size(dp(13.))
                .line_height(dp(19.))
                .text_color(rgb(TEXT))
                .child(rendered),
        )
}

/// Primary answer text from a structured JSON output value.
fn value_primary_text(value: &Value) -> Option<String> {
    match value {
        Value::String(text) if !text.trim().is_empty() => Some(text.clone()),
        Value::Object(map) => {
            for key in ["text", "summary"] {
                if let Some(text) = map
                    .get(key)
                    .and_then(Value::as_str)
                    .filter(|text| !text.trim().is_empty())
                {
                    return Some(text.to_string());
                }
            }
            None
        }
        _ => None,
    }
}

/// Extract human-readable answer text from streamed model output. Real pi
/// streams JSON (`{"text":"..."}`) because the step has an output schema, so
/// complete or partial JSON must be decoded before it reaches the bubble.
fn streaming_text(raw: &str) -> Option<String> {
    let trimmed = raw.trim_start();
    if trimmed.is_empty() {
        return None;
    }
    if let Ok(value) = serde_json::from_str::<Value>(trimmed) {
        return value_primary_text(&value);
    }
    if trimmed.starts_with('{') {
        return ["text", "summary"]
            .iter()
            .find_map(|key| find_json_string_field(trimmed, key));
    }
    if trimmed.starts_with('[') {
        return None;
    }
    Some(trimmed.to_string())
}

fn find_json_string_field(source: &str, key: &str) -> Option<String> {
    let needle = format!("\"{key}\"");
    let mut offset = 0;
    while let Some(relative) = source[offset..].find(&needle) {
        let after_key = offset + relative + needle.len();
        let rest = source[after_key..].trim_start();
        if let Some(rest) = rest.strip_prefix(':') {
            let rest = rest.trim_start();
            if rest.starts_with('"') {
                return parse_partial_json_string(rest);
            }
        }
        offset = after_key;
    }
    None
}

fn parse_partial_json_string(source: &str) -> Option<String> {
    let mut chars = source.strip_prefix('"')?.chars();
    let mut out = String::new();
    while let Some(ch) = chars.next() {
        match ch {
            '"' => return Some(out),
            '\\' => {
                let Some(escape) = chars.next() else {
                    return Some(out);
                };
                match escape {
                    '"' => out.push('"'),
                    '\\' => out.push('\\'),
                    '/' => out.push('/'),
                    'n' => out.push('\n'),
                    'r' => out.push('\r'),
                    't' => out.push('\t'),
                    'b' => out.push('\u{0008}'),
                    'f' => out.push('\u{000c}'),
                    'u' => {
                        let mut hex = String::new();
                        for _ in 0..4 {
                            let Some(next) = chars.next() else {
                                return Some(out);
                            };
                            hex.push(next);
                        }
                        if let Ok(code) = u32::from_str_radix(&hex, 16) {
                            if let Some(decoded) = char::from_u32(code) {
                                out.push(decoded);
                            }
                        }
                    }
                    other => {
                        out.push('\\');
                        out.push(other);
                    }
                }
            }
            '\n' | '\r' => return Some(out),
            other => out.push(other),
        }
    }
    Some(out)
}

/// Extra fields beyond the normal chat answer (`text` / `summary`). These are
/// rendered as readable key/value rows instead of a raw JSON dump.
fn structured_extra(output: &Value) -> Option<Value> {
    match output {
        Value::Object(map) => {
            let rest: serde_json::Map<String, Value> = map
                .iter()
                .filter(|(key, _)| !matches!(key.as_str(), "text" | "summary"))
                .map(|(key, value)| (key.clone(), value.clone()))
                .collect();
            if rest.is_empty() {
                None
            } else {
                Some(Value::Object(rest))
            }
        }
        Value::String(_) | Value::Null => None,
        other => Some(other.clone()),
    }
}

fn structured_key_label(key: &str) -> &str {
    match key {
        "inputTokens" => "输入 tokens",
        "outputTokens" => "输出 tokens",
        "totalTokens" => "总计 tokens",
        "cachedTokens" | "cachedInputTokens" => "缓存 tokens",
        "cost" => "费用",
        "toolResult" => "工具结果",
        "details" => "详情",
        other => other,
    }
}

fn value_display_text(value: &Value) -> String {
    match value {
        Value::String(text) => text.clone(),
        Value::Null => "无".to_string(),
        Value::Bool(flag) => yes_no(*flag).to_string(),
        Value::Number(number) => number.to_string(),
        Value::Object(map) => map
            .iter()
            .map(|(key, value)| {
                format!(
                    "{}: {}",
                    structured_key_label(key),
                    value_display_text(value)
                )
            })
            .collect::<Vec<_>>()
            .join(" · "),
        Value::Array(items) => items
            .iter()
            .map(value_display_text)
            .collect::<Vec<_>>()
            .join("、"),
    }
}

fn structured_block(title: &str, value: &Value) -> Div {
    let mut body = div()
        .flex()
        .flex_col()
        .gap(dp(5.))
        .w_full()
        .px_3()
        .py_2()
        .rounded(dp(6.))
        .bg(rgb(0x0d1219))
        .border_1()
        .border_color(rgb(BORDER));
    if let Value::Object(map) = value {
        for (key, item) in map {
            body = body.child(
                div()
                    .flex()
                    .flex_col()
                    .gap(dp(1.))
                    .child(
                        div()
                            .text_size(dp(10.))
                            .text_color(rgb(MUTED))
                            .child(structured_key_label(key).to_string()),
                    )
                    .child(
                        div()
                            .whitespace_normal()
                            .text_size(dp(12.))
                            .line_height(dp(17.))
                            .text_color(rgb(0xc8d1de))
                            .child(value_display_text(item)),
                    ),
            );
        }
    } else {
        body = body.child(
            div()
                .whitespace_normal()
                .text_size(dp(12.))
                .line_height(dp(17.))
                .text_color(rgb(0xc8d1de))
                .child(value_display_text(value)),
        );
    }
    div()
        .flex()
        .flex_col()
        .gap(dp(3.))
        .w_full()
        .child(
            div()
                .text_size(dp(11.))
                .text_color(rgb(MUTED))
                .child(title.to_string()),
        )
        .child(body)
}

fn usage_has_content(usage: &Value) -> bool {
    match usage {
        Value::Null => false,
        Value::String(text) => !text.trim().is_empty(),
        Value::Object(map) => !map.is_empty(),
        Value::Array(items) => !items.is_empty(),
        _ => true,
    }
}

fn usage_block(usage: &Value) -> Div {
    structured_block("用量", usage)
}

fn json_block(title: &str, value: &Value) -> Div {
    let pretty = serde_json::to_string_pretty(value).unwrap_or_else(|_| value.to_string());
    div()
        .flex()
        .flex_col()
        .gap_1()
        .w_full()
        .child(
            div()
                .text_size(dp(11.))
                .text_color(rgb(MUTED))
                .child(title.to_string()),
        )
        .child(
            div()
                .w_full()
                .px_2()
                .py_2()
                .rounded(dp(4.))
                .bg(rgb(0x0d1219))
                .border_1()
                .border_color(rgb(BORDER))
                .child(
                    div()
                        .font_family(FONT_MONO)
                        .text_size(dp(11.))
                        .line_height(dp(16.))
                        .whitespace_normal()
                        .text_color(rgb(0xc8d1de))
                        .child(pretty),
                ),
        )
}

fn trace_value_preview(value: &Value) -> String {
    let text = if let Some(text) = value.get("text").and_then(Value::as_str) {
        text.to_string()
    } else {
        serde_json::to_string(value).unwrap_or_else(|_| value.to_string())
    };
    short_text(&text, 220)
}

fn short_text(text: &str, max_chars: usize) -> String {
    let mut result = String::new();
    for (index, ch) in text.chars().enumerate() {
        if index >= max_chars {
            result.push('…');
            break;
        }
        result.push(ch);
    }
    result
}

fn yes_no(value: bool) -> &'static str {
    if value {
        "是"
    } else {
        "否"
    }
}

fn run_example() {
    application().run(|cx: &mut gpui::App| {
        cx.bind_keys(input::bind_input_keys());
        cx.bind_keys([
            KeyBinding::new("escape", HideWindow, None),
            KeyBinding::new("ctrl-alt-shift-escape", EmergencyStopComputer, None),
        ]);

        let bounds = Bounds::centered(None, size(px(680.), px(460.)), cx);
        cx.open_window(
            WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(bounds)),
                titlebar: Some(TitlebarOptions {
                    title: Some("Pi Launcher".into()),
                    appears_transparent: true,
                    traffic_light_position: None,
                }),
                window_decorations: Some(WindowDecorations::Client),
                app_id: Some("pibot-launcher".into()),
                is_movable: true,
                is_resizable: true,
                focus: true,
                show: true,
                ..Default::default()
            },
            |window, cx| {
                let launcher = cx.new(|cx| Launcher::new(window, cx));
                let input = launcher.read(cx).msg_input.clone();
                TextInput::focus(&input, window, cx);
                launcher
            },
        )
        .detach_and_log_err(cx);
        cx.activate(true);
    });
}

fn main() {
    run_example();
}

#[cfg(test)]
mod tests {
    use super::*;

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
                {"id": "pi", "name": "Pi"},
                {"id": "old", "name": "旧 Bot", "archived": true},
                {"id": "empty-name", "name": ""}
            ]
        });
        assert_eq!(
            bot_choices(Some(&bots)),
            vec![
                ("pi".to_string(), "Pi".to_string()),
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
