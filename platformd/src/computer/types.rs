use serde_json::{json, Value};
use std::path::Path;

#[derive(Clone, Debug)]
pub struct WindowInfo {
    pub id: String,
    pub name: String,
    pub wm_class: String,
    pub wm_instance: String,
    pub app_id: String,
    pub pid: Option<i64>,
    pub active: bool,
    pub minimized: bool,
    pub x: i64,
    pub y: i64,
    pub width: i64,
    pub height: i64,
}

impl WindowInfo {
    pub fn geometry(&self) -> Value {
        json!({"x": self.x, "y": self.y, "width": self.width, "height": self.height})
    }

    pub fn to_json(&self) -> Value {
        json!({
            "id": self.id,
            "name": self.name,
            "class": self.wm_class,
            "appId": self.app_id,
            "pid": self.pid,
            "active": self.active,
            "minimized": self.minimized,
            "geometry": self.geometry(),
        })
    }

    /// Identifiers accepted for app rules and app targeting (all lowercase).
    pub fn target_keys(&self) -> Vec<String> {
        let mut keys = Vec::new();
        for value in [
            &self.app_id,
            &self.wm_class,
            &self.wm_instance,
            &self.name,
            &self.id,
        ] {
            let normalized = value.trim().to_ascii_lowercase();
            if !normalized.is_empty() && !keys.contains(&normalized) {
                keys.push(normalized);
            }
        }
        keys
    }
}

#[derive(Clone, Copy)]
pub struct WindowTarget<'a> {
    pub window_id: Option<&'a str>,
    pub title: Option<&'a str>,
    pub app: Option<&'a str>,
}

impl<'a> WindowTarget<'a> {
    pub fn is_empty(&self) -> bool {
        self.window_id
            .map(str::trim)
            .filter(|value| !value.is_empty())
            .is_none()
            && self
                .title
                .map(str::trim)
                .filter(|value| !value.is_empty())
                .is_none()
            && self
                .app
                .map(str::trim)
                .filter(|value| !value.is_empty())
                .is_none()
    }
}

pub struct UiTreeQuery<'a> {
    pub filter: Option<&'a str>,
    pub max_nodes: Option<usize>,
    pub app: Option<&'a str>,
    pub window_id: Option<&'a str>,
    pub title: Option<&'a str>,
    pub depth: Option<usize>,
}

pub struct ScreenshotRequest<'a> {
    pub path: &'a Path,
    pub window_id: Option<&'a str>,
    pub title: Option<&'a str>,
    pub app: Option<&'a str>,
    pub region: Option<(i64, i64, u32, u32)>,
    pub run_id: Option<&'a str>,
}

#[derive(Clone, Debug)]
pub struct ResolvedPointer {
    pub x: i64,
    pub y: i64,
    pub to: Option<(i64, i64)>,
    pub screenshot_id: Option<String>,
    pub origin: Option<(i64, i64)>,
    pub width: Option<u32>,
    pub height: Option<u32>,
}

pub struct UserActivity {
    pub idle_ms: u64,
    pub locked: bool,
}

/// Query X11 user idle time and whether the screen saver / lock is active.
pub fn query_user_activity() -> Option<UserActivity> {
    #[cfg(target_os = "linux")]
    {
        if std::env::var("DISPLAY")
            .map(|value| value.trim().is_empty())
            .unwrap_or(true)
        {
            return None;
        }
        if std::env::var("WAYLAND_DISPLAY")
            .map(|value| !value.trim().is_empty())
            .unwrap_or(false)
            && std::env::var("DISPLAY")
                .map(|value| value.trim().is_empty())
                .unwrap_or(true)
        {
            return None;
        }
        use x11rb::connection::Connection as _;
        let (connection, screen_num) = x11rb::connect(None).ok()?;
        let root = connection.setup().roots.get(screen_num)?.root;
        let reply = x11rb::protocol::screensaver::query_info(&connection, root)
            .ok()?
            .reply()
            .ok()?;
        let locked = matches!(reply.state, 1 | 2);
        Some(UserActivity {
            idle_ms: reply.ms_since_user_input as u64,
            locked,
        })
    }
    #[cfg(not(target_os = "linux"))]
    {
        None
    }
}
