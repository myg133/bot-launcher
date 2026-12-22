#[cfg(target_os = "linux")]
mod linux;
#[cfg(target_os = "linux")]
pub use linux::*;

#[cfg(not(target_os = "linux"))]
mod stub {
    use crate::computer::{self, WindowInfo};
    use serde_json::{json, Value};
    use std::time::Duration;

    #[allow(dead_code)]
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
    }

    #[allow(dead_code)]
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

    pub fn invalidate_elements() {}

    pub fn element_target_keys(_element_id: &str) -> Vec<String> {
        Vec::new()
    }

    pub async fn fetch_tree(_req: A11yTreeRequest<'_>) -> Result<Value, String> {
        Err("A11Y_UNAVAILABLE: 当前平台未启用 AT-SPI".to_string())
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
        if let Some(result) =
            computer::adapter_raw_call("ui_action", payload, Duration::from_secs(15)).await?
        {
            return Ok(result);
        }
        Err("A11Y_UNAVAILABLE: 当前平台未启用 AT-SPI，请配置桌面适配器".to_string())
    }

    pub async fn focus_element_for_keys(_element_id: &str) -> Result<(), String> {
        Err("A11Y_UNAVAILABLE: 当前平台未启用 AT-SPI".to_string())
    }

    pub async fn accessibility_status() -> Value {
        json!({"available": false, "reason": "unsupported_platform"})
    }
}

#[cfg(not(target_os = "linux"))]
pub use stub::*;
