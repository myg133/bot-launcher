use super::*;

pub(crate) const PLAN_GRAPH_MAX_NODE_W: f32 = 164.0;
pub(crate) const PLAN_GRAPH_MIN_NODE_W: f32 = 108.0;
pub(crate) const PLAN_GRAPH_NODE_H: f32 = 50.0;
pub(crate) const PLAN_GRAPH_COL_GAP: f32 = 36.0;
pub(crate) const PLAN_GRAPH_ROW_GAP: f32 = 12.0;
pub(crate) const PLAN_GRAPH_PAD: f32 = 8.0;
pub(crate) const PLAN_GRAPH_FIT_WIDTH: f32 = 430.0;
pub(crate) const PLAN_GRAPH_EDGE_DIM: u32 = 0x4a576a;

#[derive(Clone)]
pub(crate) struct PlanGraphNodeLayout {
    pub(crate) id: String,
    pub(crate) title: String,
    pub(crate) status: String,
    pub(crate) assignee: Option<String>,
    pub(crate) in_cycle: bool,
    pub(crate) has_missing: bool,
    pub(crate) approval_required: bool,
    pub(crate) x: f32,
    pub(crate) y: f32,
}

#[derive(Clone, Copy)]
pub(crate) struct PlanGraphEdgePaint {
    pub(crate) x1: f32,
    pub(crate) y1: f32,
    pub(crate) x2: f32,
    pub(crate) y2: f32,
    pub(crate) color: u32,
}

pub(crate) struct PlanGraphLayout {
    pub(crate) nodes: Vec<PlanGraphNodeLayout>,
    pub(crate) edges: Vec<PlanGraphEdgePaint>,
    pub(crate) width: f32,
    pub(crate) height: f32,
    pub(crate) node_w: f32,
    pub(crate) node_h: f32,
    pub(crate) has_cycle: bool,
    pub(crate) has_missing: bool,
}

pub(crate) fn plan_graph_node_color(status: &str) -> u32 {
    match status {
        "completed" => SUCCESS,
        "failed" => DANGER,
        "cancelled" | "suspended" => MUTED,
        "running" | "dispatched" | "dispatching" | "waking" | "waiting_approval" => ACCENT,
        _ => 0x5c6b82,
    }
}

pub(crate) fn plan_graph_status_label(status: &str) -> &'static str {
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

pub(crate) fn layout_dependency_graph(graph: &Value) -> Option<PlanGraphLayout> {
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

pub(crate) fn paint_plan_graph_edges(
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

pub(crate) fn render_dependency_graph_widget(graph: &Value, key: &str) -> Option<Div> {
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
