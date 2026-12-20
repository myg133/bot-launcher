//! Linux AT-SPI accessibility element tree and element-level actions.
//!
//! Element ids are opaque tokens valid until the next `ui_tree`/`screenshot`
//! refresh. The registry keeps only the D-Bus object reference and metadata,
//! never element values or secure input contents.

use crate::computer::{self, WindowInfo};
use atspi::proxy::accessible::{AccessibleProxy, ObjectRefExt};
use atspi::proxy::bus::{BusProxy, StatusProxy};
use atspi::proxy::proxy_ext::ProxyExt;
use atspi::{CoordType, ObjectRefOwned, ScrollType, State};
use serde_json::{json, Value};
use std::collections::{HashMap, VecDeque};
use std::sync::{LazyLock, Mutex};
use std::time::Duration;

const A11Y_TIMEOUT_SECS: u64 = 15;

#[derive(Clone, Debug)]
pub struct A11yTarget {
    pub window_id: String,
    pub title: String,
    pub app_id: String,
    pub app_name: String,
    pub pid: Option<i64>,
}

impl A11yTarget {
    pub fn from_window(window: &WindowInfo) -> Self {
        Self {
            window_id: window.id.clone(),
            title: window.name.clone(),
            app_id: if window.app_id.is_empty() {
                window.wm_class.clone()
            } else {
                window.app_id.clone()
            },
            app_name: String::new(),
            pid: window.pid,
        }
    }

    fn target_keys(&self) -> Vec<String> {
        let mut keys = Vec::new();
        for value in [
            &self.window_id,
            &self.title,
            &self.app_id,
            &self.app_name,
            &self.window_id,
        ] {
            let normalized = value.trim().to_ascii_lowercase();
            if !normalized.is_empty() && !keys.contains(&normalized) {
                keys.push(normalized);
            }
        }
        if let Some(pid) = self.pid {
            let value = pid.to_string();
            if !keys.contains(&value) {
                keys.push(value);
            }
        }
        keys
    }
}

pub struct A11yTreeRequest<'a> {
    pub target: &'a A11yTarget,
    pub filter: Option<&'a str>,
    pub max_nodes: usize,
    pub depth: usize,
}

pub struct ElementActionRequest<'a> {
    pub app: Option<&'a str>,
    pub window_id: Option<&'a str>,
    pub title: Option<&'a str>,
    pub element_id: Option<&'a str>,
    pub action: &'a str,
    pub value: Option<&'a str>,
    pub path: Option<&'a [String]>,
    pub actions: Option<&'a [Value]>,
}

#[derive(Clone, Debug)]
struct ElementRef {
    element_id: String,
    object: ObjectRefOwned,
    secure: bool,
    index_in_parent: i32,
    target_keys: Vec<String>,
}

static ELEMENTS: LazyLock<Mutex<HashMap<String, ElementRef>>> =
    LazyLock::new(|| Mutex::new(HashMap::new()));

pub fn invalidate_elements() {
    if let Ok(mut elements) = ELEMENTS.lock() {
        elements.clear();
    }
}

pub fn element_target_keys(element_id: &str) -> Vec<String> {
    ELEMENTS
        .lock()
        .ok()
        .and_then(|map| map.get(element_id.trim()).map(|node| node.target_keys.clone()))
        .unwrap_or_default()
}

fn truncate_text(text: &str, limit: usize) -> String {
    if text.chars().count() <= limit {
        return text.to_string();
    }
    let mut out: String = text.chars().take(limit).collect();
    out.push('…');
    out
}

async fn connect() -> Result<zbus::Connection, String> {
    let session = zbus::Connection::session()
        .await
        .map_err(|error| format!("A11Y_UNAVAILABLE: 无法连接会话 D-Bus: {error}"))?;
    let bus = BusProxy::new(&session)
        .await
        .map_err(|error| format!("A11Y_UNAVAILABLE: 无法连接 org.a11y.Bus: {error}"))?;
    if let Ok(status) = StatusProxy::new(&session).await {
        let _ = status.set_is_enabled(true).await;
    }
    let address = bus
        .get_address()
        .await
        .map_err(|error| format!("A11Y_UNAVAILABLE: 无辅助功能总线地址: {error}"))?;
    let connection = zbus::connection::Builder::address(address.as_str())
        .map_err(|error| format!("A11Y_UNAVAILABLE: 辅助功能总线地址无效: {error}"))?
        .build()
        .await
        .map_err(|error| format!("A11Y_UNAVAILABLE: 无法连接辅助功能总线: {error}"))?;
    Ok(connection)
}

async fn registry_root(conn: &zbus::Connection) -> Result<AccessibleProxy<'_>, String> {
    AccessibleProxy::builder(conn)
        .destination("org.a11y.atspi.Registry")
        .map_err(|error| format!("A11Y_UNAVAILABLE: {error}"))?
        .path("/org/a11y/atspi/accessible/root")
        .map_err(|error| format!("A11Y_UNAVAILABLE: {error}"))?
        .cache_properties(zbus::proxy::CacheProperties::No)
        .build()
        .await
        .map_err(|error| format!("A11Y_UNAVAILABLE: 无法访问辅助功能注册表: {error}"))
}

async fn connection_pid(conn: &zbus::Connection, object: &ObjectRefOwned) -> Option<u32> {
    let name = object.name_as_str()?;
    let bus_name = zbus::names::BusName::try_from(name.to_string()).ok()?;
    let dbus = zbus::fdo::DBusProxy::new(conn).await.ok()?;
    dbus.get_connection_unix_process_id(bus_name).await.ok()
}

async fn read_value(proxy: &AccessibleProxy<'_>, secure: bool) -> Option<String> {
    if secure {
        return None;
    }
    let proxies = proxy.proxies().await.ok()?;
    if let Ok(value) = proxies.value().await {
        if let Ok(text) = value.text().await {
            if !text.trim().is_empty() {
                return Some(truncate_text(text.trim(), 500));
            }
        }
        if let Ok(current) = value.current_value().await {
            if current.is_finite() {
                return Some(format!("{current}"));
            }
        }
    }
    if let Ok(text_iface) = proxies.text().await {
        if let Ok(text) = text_iface.get_text(0, -1).await {
            let trimmed = text.trim();
            if !trimmed.is_empty() {
                return Some(truncate_text(trimmed, 500));
            }
        }
    }
    None
}

fn is_secure_role(role: &str) -> bool {
    let lower = role.to_ascii_lowercase();
    lower.contains("password") || lower.contains("secure")
}

fn normalize_action_name(raw: &str) -> Option<&'static str> {
    let lower = raw.to_ascii_lowercase();
    if lower.contains("menu") {
        Some("showMenu")
    } else if lower.contains("select") {
        Some("select")
    } else if lower.contains("click")
        || lower.contains("press")
        || lower.contains("activate")
        || lower.contains("toggle")
        || lower.contains("check")
        || lower.contains("invoke")
        || lower.contains("open")
        || lower.contains("default")
    {
        Some("press")
    } else {
        None
    }
}

struct RawNode {
    object: ObjectRefOwned,
    role: String,
    name: String,
    description: String,
    value: Option<String>,
    secure: bool,
    enabled: bool,
    focused: bool,
    selected: bool,
    checked: bool,
    editable: bool,
    depth: usize,
    index_in_parent: i32,
    parent: Option<usize>,
    matched: bool,
}

async fn select_app_and_window(
    conn: &zbus::Connection,
    target: &A11yTarget,
) -> Result<(ObjectRefOwned, String, Option<u32>), String> {
    let root = registry_root(conn).await?;
    let apps = root
        .get_children()
        .await
        .map_err(|error| format!("A11Y_TREE_FAILED: 无法列出应用: {error}"))?;
    let target_title = target.title.trim().to_ascii_lowercase();
    let target_app = target.app_id.trim().to_ascii_lowercase();
    let target_pid = target.pid.map(|value| value as u32);
    struct Candidate {
        app_object: ObjectRefOwned,
        app_name: String,
        pid: Option<u32>,
        score: i32,
        window_object: Option<ObjectRefOwned>,
        window_title: Option<String>,
    }
    let mut best: Option<Candidate> = None;
    for app_object in apps {
        if app_object.is_null() {
            continue;
        }
        let Ok(app_proxy) = app_object.as_accessible_proxy(conn).await else {
            continue;
        };
        let app_name = app_proxy.name().await.unwrap_or_default();
        let app_name_lower = app_name.trim().to_ascii_lowercase();
        let pid = connection_pid(conn, &app_object).await;
        let mut score = 0i32;
        if let (Some(wanted), Some(actual)) = (target_pid, pid) {
            if wanted == actual {
                score += 100;
            }
        }
        if !target_app.is_empty()
            && !app_name_lower.is_empty()
            && (target_app == app_name_lower
                || target_app.contains(&app_name_lower)
                || app_name_lower.contains(&target_app))
        {
            score += 40;
        }
        let mut window_object = None;
        let mut window_title = None;
        if let Ok(children) = app_proxy.get_children().await {
            let child_total = children.len();
            for child in children {
                if child.is_null() {
                    continue;
                }
                let Ok(child_proxy) = child.as_accessible_proxy(conn).await else {
                    continue;
                };
                let role = child_proxy
                    .get_role_name()
                    .await
                    .unwrap_or_default()
                    .to_ascii_lowercase();
                let is_window = role.contains("frame")
                    || role.contains("dialog")
                    || role.contains("window")
                    || role.contains("file chooser")
                    || role.contains("alert");
                if !is_window && child_total > 1 {
                    continue;
                }
                let name = child_proxy.name().await.unwrap_or_default();
                let name_lower = name.trim().to_ascii_lowercase();
                let mut child_score = 0i32;
                if !target_title.is_empty() && !name_lower.is_empty() {
                    if target_title == name_lower {
                        child_score += 60;
                    } else if target_title.contains(&name_lower) || name_lower.contains(&target_title) {
                        child_score += 25;
                    }
                }
                if window_object.is_none() || score + child_score > best.as_ref().map(|c| c.score).unwrap_or(-1) {
                    window_object = Some(child.clone());
                    window_title = Some(name);
                }
                score += child_score;
                if child_score >= 60 {
                    break;
                }
            }
        }
        if score > best.as_ref().map(|candidate| candidate.score).unwrap_or(i32::MIN) {
            best = Some(Candidate {
                app_object,
                app_name,
                pid,
                score,
                window_object,
                window_title,
            });
        }
    }
    let Some(candidate) = best else {
        return Err("A11Y_TARGET_NOT_FOUND: 没有可用的辅助功能应用".into());
    };
    if candidate.score <= 0 {
        return Err(format!(
            "A11Y_TARGET_NOT_FOUND: 未找到匹配的辅助功能应用（app={:?} title={:?} pid={:?}）",
            target.app_id, target.title, target.pid
        ));
    }
    let object = candidate.window_object.unwrap_or(candidate.app_object);
    Ok((
        object,
        candidate.window_title.unwrap_or_else(|| candidate.app_name.clone()),
        candidate.pid,
    ))
}

async fn fetch_tree_inner(req: A11yTreeRequest<'_>) -> Result<Value, String> {
    let conn = connect().await?;
    let target = req.target;
    let (root_object, matched_title, matched_pid) = select_app_and_window(&conn, target).await?;
    let mut effective_target = target.clone();
    if effective_target.title.trim().is_empty() {
        effective_target.title = matched_title;
    }
    if effective_target.pid.is_none() {
        effective_target.pid = matched_pid.map(|value| value as i64);
    }
    let base_keys = effective_target.target_keys();
    let filter_lower = req
        .filter
        .map(|value| value.trim().to_ascii_lowercase())
        .filter(|value| !value.is_empty());
    let max_nodes = req.max_nodes.clamp(1, 2000);
    let depth_limit = req.depth.clamp(1, 64);
    let traversal_limit = if filter_lower.is_some() {
        max_nodes.saturating_mul(8).clamp(max_nodes, 2000)
    } else {
        max_nodes
    };
    let mut queue: VecDeque<(ObjectRefOwned, usize, i32, Option<usize>)> = VecDeque::new();
    queue.push_back((root_object, 0, -1, None));
    let mut raw: Vec<RawNode> = Vec::new();
    let mut truncated = false;
    while let Some((object, depth, index, parent)) = queue.pop_front() {
        if raw.len() >= traversal_limit {
            truncated = true;
            break;
        }
        if depth > depth_limit {
            truncated = true;
            continue;
        }
        let Ok(proxy) = object.as_accessible_proxy(&conn).await else {
            continue;
        };
        let role = proxy
            .get_role_name()
            .await
            .ok()
            .map(|value| value.trim().to_ascii_lowercase())
            .filter(|value| !value.is_empty())
            .unwrap_or_else(|| "unknown".into());
        if role == "invalid" || role == "defunct" {
            continue;
        }
        let name = proxy.name().await.unwrap_or_default();
        let description = proxy.description().await.unwrap_or_default();
        let secure = is_secure_role(&role);
        let states = proxy.get_state().await.ok();
        let state_has = |state: State| states.map(|set| set.contains(state)).unwrap_or(false);
        if state_has(State::Defunct) {
            continue;
        }
        let enabled = state_has(State::Enabled) || state_has(State::Sensitive);
        let focused = state_has(State::Focused);
        let selected = state_has(State::Selected);
        let checked = state_has(State::Checked);
        let editable = state_has(State::Editable);
        let value = read_value(&proxy, secure).await;
        let matched = match &filter_lower {
            None => true,
            Some(wanted) => {
                role.to_ascii_lowercase().contains(wanted)
                    || name.to_ascii_lowercase().contains(wanted)
                    || description.to_ascii_lowercase().contains(wanted)
                    || value
                        .as_deref()
                        .map(|text| text.to_ascii_lowercase().contains(wanted))
                        .unwrap_or(false)
            }
        };
        let raw_index = raw.len();
        let child_count = proxy.child_count().await.unwrap_or(0);
        raw.push(RawNode {
            object: object.clone(),
            role,
            name,
            description,
            value,
            secure,
            enabled,
            focused,
            selected,
            checked,
            editable,
            depth,
            index_in_parent: index,
            parent,
            matched,
        });
        if depth < depth_limit && child_count > 0 {
            match proxy.get_children().await {
                Ok(children) => {
                    let mut items: Vec<(usize, ObjectRefOwned)> = children
                        .into_iter()
                        .enumerate()
                        .filter(|(_, child)| !child.is_null())
                        .collect();
                    items.reverse();
                    for (child_index, child) in items {
                        queue.push_back((child, depth + 1, child_index as i32, Some(raw_index)));
                    }
                }
                Err(_) => {
                    truncated = true;
                }
            }
        }
    }
    let mut keep = vec![false; raw.len()];
    if filter_lower.is_some() {
        for index in 0..raw.len() {
            if !raw[index].matched {
                continue;
            }
            let mut cursor = Some(index);
            while let Some(current) = cursor {
                keep[current] = true;
                cursor = raw[current].parent;
            }
        }
        let mut kept = 0usize;
        for index in 0..raw.len() {
            if keep[index] {
                kept += 1;
                if kept > max_nodes {
                    keep[index] = false;
                    truncated = true;
                }
            }
        }
    } else {
        for (index, flag) in keep.iter_mut().enumerate() {
            if index < max_nodes {
                *flag = true;
            } else {
                truncated = true;
            }
        }
    }
    let mut tokens: HashMap<usize, String> = HashMap::new();
    for (index, flag) in keep.iter().enumerate() {
        if *flag {
            tokens.insert(
                index,
                format!("a11y_{}", uuid::Uuid::new_v4().simple()),
            );
        }
    }
    let mut registry_entries: HashMap<String, ElementRef> = HashMap::new();
    let mut elements: Vec<Value> = Vec::new();
    for (index, node) in raw.iter().enumerate() {
        if !keep[index] {
            continue;
        }
        let Some(token) = tokens.get(&index).cloned() else {
            continue;
        };
        let mut actions: Vec<&'static str> = Vec::new();
        let mut bounds: Option<Value> = None;
        if let Ok(proxy) = node.object.as_accessible_proxy(&conn).await {
            if let Ok(proxies) = proxy.proxies().await {
                if let Ok(action_proxy) = proxies.action().await {
                    if let Ok(list) = action_proxy.get_actions().await {
                        for action in list {
                            if let Some(normalized) = normalize_action_name(&action.name) {
                                if !actions.contains(&normalized) {
                                    actions.push(normalized);
                                }
                            }
                        }
                    }
                }
                if !node.secure && (proxies.editable_text().await.is_ok() || proxies.value().await.is_ok()) {
                    actions.push("setValue");
                }
                if proxies.component().await.is_ok() {
                    let states = proxy.get_state().await.ok();
                    if states
                        .map(|set| set.contains(State::Focusable))
                        .unwrap_or(false)
                        && !actions.contains(&"focus")
                    {
                        actions.push("focus");
                    }
                    if !actions.contains(&"scrollTo") {
                        actions.push("scrollTo");
                    }
                    if let Ok(component) = proxies.component().await {
                        if let Ok((x, y, width, height)) = component.get_extents(CoordType::Screen).await {
                            if width > 0 && height > 0 {
                                bounds = Some(json!({
                                    "x": x,
                                    "y": y,
                                    "width": width,
                                    "height": height,
                                }));
                            }
                        }
                    }
                }
                let state_selectable = proxy
                    .get_state()
                    .await
                    .ok()
                    .map(|set| set.contains(State::Selectable))
                    .unwrap_or(false);
                if (state_selectable || proxies.selection().await.is_ok()) && !actions.contains(&"select") {
                    actions.push("select");
                }
            }
        }
        let canonical_order = ["press", "setValue", "focus", "select", "scrollTo", "showMenu"];
        let actions_json: Vec<&str> = canonical_order
            .iter()
            .copied()
            .filter(|name| actions.contains(name))
            .collect();
        let parent_token = node
            .parent
            .and_then(|parent| tokens.get(&parent))
            .cloned();
        let mut element = serde_json::Map::new();
        let token_for_registry = token.clone();
        element.insert("id".into(), json!(token));
        element.insert("role".into(), json!(node.role));
        if !node.name.is_empty() {
            element.insert("name".into(), json!(truncate_text(&node.name, 500)));
        }
        if !node.description.is_empty() {
            element.insert("description".into(), json!(truncate_text(&node.description, 500)));
        }
        if let Some(value) = &node.value {
            element.insert("value".into(), json!(value));
        }
        if node.secure {
            element.insert("secure".into(), json!(true));
        }
        element.insert("enabled".into(), json!(node.enabled));
        element.insert("focused".into(), json!(node.focused));
        element.insert("selected".into(), json!(node.selected));
        if node.checked {
            element.insert("checked".into(), json!(true));
        }
        if node.editable {
            element.insert("editable".into(), json!(true));
        }
        element.insert("actions".into(), json!(actions_json));
        if let Some(bounds) = bounds {
            element.insert("bounds".into(), bounds);
        }
        element.insert("depth".into(), json!(node.depth));
        if let Some(parent) = parent_token {
            element.insert("parent".into(), json!(parent));
        }
        elements.push(Value::Object(element));
        let mut target_keys = base_keys.clone();
        let mut push_key = |value: &str| {
            let normalized = value.trim().to_ascii_lowercase();
            if !normalized.is_empty() && !target_keys.contains(&normalized) {
                target_keys.push(normalized);
            }
        };
        push_key(&node.name);
        push_key(&node.role);
        registry_entries.insert(
            token,
            ElementRef {
                element_id: token_for_registry,
                object: node.object.clone(),
                secure: node.secure,
                index_in_parent: node.index_in_parent,
                target_keys,
            },
        );
    }
    if let Ok(mut registry) = ELEMENTS.lock() {
        registry.clear();
        registry.extend(registry_entries);
    }
    Ok(json!({
        "treeSource": "atspi",
        "window": {
            "id": effective_target.window_id,
            "title": effective_target.title,
            "appId": effective_target.app_id,
            "appName": effective_target.app_name,
        },
        "elements": elements,
        "truncated": truncated,
    }))
}

pub async fn fetch_tree(req: A11yTreeRequest<'_>) -> Result<Value, String> {
    invalidate_elements();
    match tokio::time::timeout(Duration::from_secs(A11Y_TIMEOUT_SECS), fetch_tree_inner(req)).await {
        Ok(result) => result,
        Err(_) => Err("A11Y_TIMEOUT: 读取无障碍元素树超时".into()),
    }
}

fn lookup_element(element_id: &str) -> Result<ElementRef, String> {
    ELEMENTS
        .lock()
        .ok()
        .and_then(|map| map.get(element_id.trim()).cloned())
        .ok_or_else(|| "STALE_ELEMENT: 元素 id 已失效，请重新调用 ui_tree".to_string())
}

async fn action_proxy_for<'a>(
    proxy: &AccessibleProxy<'a>,
) -> Result<atspi::proxy::action::ActionProxy<'a>, String> {
    let proxies = proxy
        .proxies()
        .await
        .map_err(|error| format!("UNSUPPORTED_ACTION: 无法读取元素接口: {error}"))?;
    proxies
        .action()
        .await
        .map_err(|_| "UNSUPPORTED_ACTION: 元素不支持动作接口".to_string())
}

async fn press_element(proxy: &AccessibleProxy<'_>, preferred_menu: bool) -> Result<bool, String> {
    let action_proxy = action_proxy_for(proxy).await?;
    let actions = action_proxy
        .get_actions()
        .await
        .map_err(|error| format!("UNSUPPORTED_ACTION: 读取元素动作失败: {error}"))?;
    let mut chosen: Option<i32> = None;
    for (index, action) in actions.iter().enumerate() {
        let lower = action.name.to_ascii_lowercase();
        let matched = if preferred_menu {
            lower.contains("menu")
        } else {
            lower.contains("click")
                || lower.contains("press")
                || lower.contains("activate")
                || lower.contains("toggle")
                || lower.contains("check")
                || lower.contains("invoke")
                || lower.contains("open")
                || lower.contains("default")
        };
        if matched {
            chosen = Some(index as i32);
            break;
        }
    }
    if chosen.is_none() && !preferred_menu && !actions.is_empty() {
        chosen = Some(0);
    }
    let Some(index) = chosen else {
        return Err(if preferred_menu {
            "UNSUPPORTED_ACTION: 元素没有菜单动作".into()
        } else {
            "UNSUPPORTED_ACTION: 元素没有可执行动作".into()
        });
    };
    action_proxy
        .do_action(index)
        .await
        .map_err(|error| format!("ELEMENT_ACTION_FAILED: 执行元素动作失败: {error}"))
}

async fn invoke_element_action(element: &ElementRef, action: &str, value: Option<&str>) -> Result<Value, String> {
    let conn = connect().await?;
    let proxy = element
        .object
        .as_accessible_proxy(&conn)
        .await
        .map_err(|error| format!("STALE_ELEMENT: 元素对象不可用: {error}"))?;
    let normalized = action.trim().to_ascii_lowercase();
    let (effect, confirmed) = match normalized.as_str() {
        "press" => {
            let ok = press_element(&proxy, false).await?;
            ("confirmed", ok)
        }
        "setvalue" | "set_value" => {
            if element.secure {
                return Err("SECURE_ELEMENT_REFUSED: 不能向密码/安全输入框写入内容".into());
            }
            let Some(value) = value else {
                return Err("INVALID_TOOL_ARGS: setValue 需要 value".into());
            };
            let proxies = proxy
                .proxies()
                .await
                .map_err(|error| format!("UNSUPPORTED_ACTION: 无法读取元素接口: {error}"))?;
            if let Ok(editable) = proxies.editable_text().await {
                let ok = editable
                    .set_text_contents(value)
                    .await
                    .map_err(|error| format!("ELEMENT_ACTION_FAILED: 写入文本失败: {error}"))?;
                ("confirmed", ok)
            } else if let Ok(value_iface) = proxies.value().await {
                let numeric = value
                    .trim()
                    .parse::<f64>()
                    .map_err(|_| "INVALID_TOOL_ARGS: 该元素的 setValue 需要数值".to_string())?;
                value_iface
                    .set_current_value(numeric)
                    .await
                    .map_err(|error| format!("ELEMENT_ACTION_FAILED: 设置数值失败: {error}"))?;
                ("confirmed", true)
            } else {
                return Err("UNSUPPORTED_ACTION: 元素不支持 setValue".into());
            }
        }
        "focus" => {
            let proxies = proxy
                .proxies()
                .await
                .map_err(|error| format!("UNSUPPORTED_ACTION: 无法读取元素接口: {error}"))?;
            let component = proxies
                .component()
                .await
                .map_err(|_| "UNSUPPORTED_ACTION: 元素不支持 focus".to_string())?;
            let ok = component
                .grab_focus()
                .await
                .map_err(|error| format!("ELEMENT_ACTION_FAILED: 聚焦失败: {error}"))?;
            ("confirmed", ok)
        }
        "select" => {
            let mut selected = false;
            if let Ok(parent) = proxy.parent().await {
                if !parent.is_null() {
                    if let Ok(parent_proxy) = parent.as_accessible_proxy(&conn).await {
                        if let Ok(proxies) = parent_proxy.proxies().await {
                            if let Ok(selection) = proxies.selection().await {
                                if element.index_in_parent >= 0 {
                                    selected = selection
                                        .select_child(element.index_in_parent)
                                        .await
                                        .unwrap_or(false);
                                }
                            }
                        }
                    }
                }
            }
            if !selected {
                if let Ok(ok) = press_element(&proxy, false).await {
                    selected = ok;
                }
            }
            if !selected {
                if let Ok(proxies) = proxy.proxies().await {
                    if let Ok(component) = proxies.component().await {
                        selected = component.grab_focus().await.unwrap_or(false);
                    }
                }
            }
            ("confirmed", selected)
        }
        "scrollto" | "scroll_to" => {
            let proxies = proxy
                .proxies()
                .await
                .map_err(|error| format!("UNSUPPORTED_ACTION: 无法读取元素接口: {error}"))?;
            let component = proxies
                .component()
                .await
                .map_err(|_| "UNSUPPORTED_ACTION: 元素不支持 scrollTo".to_string())?;
            let ok = component
                .scroll_to(ScrollType::Anywhere)
                .await
                .map_err(|error| format!("ELEMENT_ACTION_FAILED: 滚动失败: {error}"))?;
            ("confirmed", ok)
        }
        "showmenu" | "show_menu" => {
            let ok = press_element(&proxy, true).await?;
            ("confirmed", ok)
        }
        other => {
            return Err(format!("UNSUPPORTED_ACTION: 不支持的元素动作 {other}"));
        }
    };
    Ok(json!({
        "ok": true,
        "effect": if confirmed { effect } else { "unverified" },
        "action": action,
        "elementId": element.element_id,
    }))
}

async fn execute_menu(req: &ElementActionRequest<'_>) -> Result<Value, String> {
    let path = req
        .path
        .filter(|path| !path.is_empty())
        .ok_or_else(|| "INVALID_TOOL_ARGS: menu 需要 path 路径".to_string())?;
    let conn = connect().await?;
    let window = if let Some(window_id) = req.window_id.filter(|v| !v.is_empty()) {
        computer::resolve_window_target(computer::WindowTarget {
            window_id: Some(window_id),
            title: req.title,
            app: req.app,
        })
        .await
        .map_err(|error| format!("WINDOW_TARGET_FAILED: {error}"))?
    } else if req.title.is_some() || req.app.is_some() {
        computer::resolve_window_target(computer::WindowTarget {
            window_id: None,
            title: req.title,
            app: req.app,
        })
        .await
        .map_err(|error| format!("WINDOW_TARGET_FAILED: {error}"))?
    } else {
        computer::active_window_identity().await
    }
    .ok_or_else(|| "WINDOW_TARGET_FAILED: menu 需要目标应用/窗口".to_string())?;
    let target = A11yTarget::from_window(&window);
    let (root_object, _, _) = select_app_and_window(&conn, &target).await?;
    let mut frontier: Vec<ObjectRefOwned> = vec![root_object];
    let mut current_match: Option<ObjectRefOwned> = None;
    for (segment_index, segment) in path.iter().enumerate() {
        let wanted = segment.trim().to_ascii_lowercase();
        let mut found: Option<ObjectRefOwned> = None;
        let mut next_frontier: Vec<ObjectRefOwned> = Vec::new();
        let mut queue: VecDeque<(ObjectRefOwned, usize)> = frontier
            .iter()
            .cloned()
            .map(|object| (object, 0usize))
            .collect();
        while let Some((object, depth)) = queue.pop_front() {
            if depth > 6 {
                continue;
            }
            let Ok(proxy) = object.as_accessible_proxy(&conn).await else {
                continue;
            };
            let role = proxy
                .get_role_name()
                .await
                .unwrap_or_default()
                .to_ascii_lowercase();
            let name = proxy.name().await.unwrap_or_default();
            let name_lower = name.trim().to_ascii_lowercase();
            let is_menu_node = role.contains("menu");
            if is_menu_node && !name_lower.is_empty() && (name_lower == wanted || name_lower.contains(&wanted)) {
                found = Some(object.clone());
                if segment_index + 1 == path.len() {
                    current_match = Some(object.clone());
                    break;
                }
                if let Ok(children) = proxy.get_children().await {
                    next_frontier.extend(children.into_iter().filter(|child| !child.is_null()));
                }
                break;
            }
            if let Ok(children) = proxy.get_children().await {
                for child in children.into_iter().filter(|child| !child.is_null()).rev() {
                    queue.push_back((child, depth + 1));
                }
            }
        }
        if segment_index + 1 == path.len() {
            if found.is_none() {
                return Err(format!("MENU_NOT_FOUND: 未找到菜单项 {}", segment));
            }
        } else {
            let found = found.ok_or_else(|| format!("MENU_NOT_FOUND: 未找到菜单 {}", segment))?;
            frontier = if next_frontier.is_empty() {
                vec![found]
            } else {
                next_frontier
            };
        }
    }
    let Some(target_menu) = current_match.or_else(|| frontier.first().cloned()) else {
        return Err("MENU_NOT_FOUND: 未找到菜单目标".into());
    };
    let proxy = target_menu
        .as_accessible_proxy(&conn)
        .await
        .map_err(|error| format!("MENU_NOT_FOUND: {error}"))?;
    let ok = press_element(&proxy, false).await?;
    Ok(json!({
        "ok": true,
        "effect": if ok { "confirmed" } else { "unverified" },
        "action": "menu",
        "path": path,
        "delivery": "background",
    }))
}

async fn element_action_native(req: &ElementActionRequest<'_>) -> Result<Value, String> {
    let action_lower = req.action.trim().to_ascii_lowercase();
    if action_lower == "batch" {
        let actions = req
            .actions
            .ok_or_else(|| "INVALID_TOOL_ARGS: batch 需要 actions".to_string())?;
        if actions.is_empty() || actions.len() > 10 {
            return Err("INVALID_TOOL_ARGS: batch actions 需要 1–10 项".into());
        }
        let mut completed = 0usize;
        for item in actions {
            let element_id = item
                .get("elementId")
                .or_else(|| item.get("element_id"))
                .and_then(Value::as_str)
                .ok_or_else(|| "INVALID_TOOL_ARGS: batch 项缺少 elementId".to_string())?;
            let action = item
                .get("action")
                .and_then(Value::as_str)
                .ok_or_else(|| "INVALID_TOOL_ARGS: batch 项缺少 action".to_string())?;
            let value = item.get("value").and_then(Value::as_str);
            let element = lookup_element(element_id)?;
            match invoke_element_action(&element, action, value).await {
                Ok(_) => completed += 1,
                Err(error) => {
                    return Err(format!(
                        "BATCH_PARTIAL: 已完成 {completed} 步后失败: {error}"
                    ));
                }
            }
        }
        return Ok(json!({
            "ok": true,
            "effect": "confirmed",
            "action": "batch",
            "completed": completed,
        }));
    }
    if action_lower == "menu" {
        return execute_menu(req).await;
    }
    let element_id = req
        .element_id
        .filter(|value| !value.trim().is_empty())
        .ok_or_else(|| "INVALID_TOOL_ARGS: 元素动作需要 element_id".to_string())?;
    let element = lookup_element(element_id)?;
    invoke_element_action(&element, req.action, req.value).await
}

pub async fn element_action(req: &ElementActionRequest<'_>) -> Result<Value, String> {
    let action_lower = req.action.trim().to_ascii_lowercase();
    if let Some(backend) = computer::stub_backend_name() {
        let completed = if action_lower == "batch" {
            req.actions.map(|items| items.len()).unwrap_or(0)
        } else {
            1
        };
        return Ok(json!({
            "ok": true,
            "backend": backend,
            "effect": "confirmed",
            "action": req.action,
            "completed": completed,
        }));
    }
    let payload = json!({
        "action": req.action,
        "elementId": req.element_id,
        "app": req.app,
        "windowId": req.window_id,
        "title": req.title,
        "value": req.value,
        "path": req.path,
        "actions": req.actions,
    });
    if let Some(result) = computer::adapter_raw_call("ui_action", payload, Duration::from_secs(15)).await? {
        return Ok(result);
    }
    tokio::time::timeout(
        Duration::from_secs(A11Y_TIMEOUT_SECS),
        element_action_native(req),
    )
    .await
    .map_err(|_| "ELEMENT_ACTION_TIMEOUT: 元素动作超时".to_string())?
}

pub async fn focus_element_for_keys(element_id: &str) -> Result<(), String> {
    let element = lookup_element(element_id)?;
    if element.secure {
        return Err("SECURE_ELEMENT_REFUSED: 不能向密码/安全输入框输入文字".into());
    }
    let conn = connect().await?;
    let proxy = element
        .object
        .as_accessible_proxy(&conn)
        .await
        .map_err(|error| format!("STALE_ELEMENT: 元素对象不可用: {error}"))?;
    let proxies = proxy
        .proxies()
        .await
        .map_err(|error| format!("UNSUPPORTED_ACTION: 无法读取元素接口: {error}"))?;
    let component = proxies
        .component()
        .await
        .map_err(|_| "UNSUPPORTED_ACTION: 元素不支持 focus".to_string())?;
    let ok = component
        .grab_focus()
        .await
        .map_err(|error| format!("ELEMENT_ACTION_FAILED: 聚焦失败: {error}"))?;
    if !ok {
        return Err("ELEMENT_ACTION_FAILED: 元素无法获得焦点".into());
    }
    Ok(())
}

pub async fn accessibility_status() -> Value {
    let conn = match tokio::time::timeout(Duration::from_secs(3), connect()).await {
        Ok(Ok(conn)) => conn,
        _ => {
            return json!({"available": false, "reason": "atspi_unavailable"});
        }
    };
    match registry_root(&conn).await {
        Ok(root) => match root.get_children().await {
            Ok(apps) => json!({"available": true, "applications": apps.len()}),
            Err(error) => json!({"available": false, "reason": error.to_string()}),
        },
        Err(error) => json!({"available": false, "reason": error}),
    }
}
