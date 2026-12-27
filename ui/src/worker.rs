//! Single background worker that talks to platformd over loopback HTTP.
//! Serialising all API calls here means UI actions never race each other.

use crate::http;
use crate::model::*;
use crate::types::ControlRequest;
use serde_json::{json, Value};
use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender};
use std::thread;
use std::time::Duration;

pub const DEFAULT_URL: &str = "http://127.0.0.1:9300";

fn poll_delay_ms(hidden: bool, active: bool, online: bool) -> u64 {
    if hidden {
        if active { 500 } else { 3000 }
    } else if active {
        250
    } else if online {
        1500
    } else {
        900
    }
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Snapshot {
    pub online: bool,
    pub offline_reason: Option<String>,
    pub sessions: Vec<SessionSummary>,
    pub selected_id: Option<String>,
    pub detail: Option<SessionDetail>,
    pub settings: Option<SettingsPayload>,
    pub pending_approvals: Vec<ApprovalView>,
    pub vision: Option<VisionPayload>,
    pub engines: Vec<EngineCapabilityInfo>,
    pub providers: Vec<ProviderSummary>,
}

pub enum Command {
    Select(String),
    NewSession,
    NewSessionIn {
        bot_id: Option<String>,
        group_id: Option<String>,
        title: Option<String>,
    },
    Rename { id: String, title: String },
    DeleteSession { id: String },
    Send(String),
    Cancel,
    ExtendRun { run_id: String, seconds: u32 },
    SaveSettings(Value),
    SetPetEnabled(bool),
    CreateProvider {
        body: Value,
        secret_name: Option<String>,
        secret_value: Option<String>,
    },
    Retry,
    Refresh,
    RefreshSettings,
    SetWindowState {
        hidden: bool,
        active: bool,
    },
    Api {
        tag: String,
        method: String,
        path: String,
        body: Option<Value>,
    },
}

pub enum Event {
    Snapshot(Snapshot),
    SendAccepted,
    RenameDone(Result<(), String>),
    SessionDeleted(Result<String, String>),
    Saved(Result<SettingsPayload, String>),
    PetSaved(Result<(), String>),
    ActionError(String),
    Control(ControlRequest),
    ApiResult {
        tag: String,
        result: Result<Value, String>,
    },
}

struct Worker {
    base: String,
    selected: Option<String>,
    sessions: Vec<SessionSummary>,
    detail: Option<SessionDetail>,
    settings: Option<SettingsPayload>,
    pending_approvals: Vec<ApprovalView>,
    vision: Option<VisionPayload>,
    engines: Vec<EngineCapabilityInfo>,
    providers: Vec<ProviderSummary>,
    online: bool,
    offline_reason: Option<String>,
    last_snapshot: Option<Snapshot>,
    settings_refresh_ticks: u32,
    window_hidden: bool,
    window_active: bool,
}

pub fn spawn(
    base: String,
    commands: Receiver<Command>,
    events: Sender<Event>,
) -> thread::JoinHandle<()> {
    thread::Builder::new()
        .name("bot-launcher-http".into())
        .spawn(move || {
            let mut worker = Worker {
                base,
                selected: None,
                sessions: Vec::new(),
                detail: None,
                settings: None,
                pending_approvals: Vec::new(),
                vision: None,
                engines: Vec::new(),
                providers: Vec::new(),
                online: false,
                offline_reason: Some("正在连接本地守护进程".into()),
                last_snapshot: None,
                settings_refresh_ticks: 0,
                window_hidden: false,
                window_active: true,
            };
            worker.refresh(true);
            worker.publish(&events);
            loop {
                let wait = poll_delay_ms(
                    worker.window_hidden,
                    worker.active(),
                    worker.online,
                );
                match commands.recv_timeout(Duration::from_millis(wait)) {
                    Ok(cmd) => {
                        worker.handle(cmd, &events);
                        worker.publish(&events);
                    }
                    Err(RecvTimeoutError::Timeout) => {
                        worker.refresh(false);
                        worker.publish(&events);
                    }
                    Err(RecvTimeoutError::Disconnected) => break,
                }
            }
        })
        .expect("spawn launcher worker thread")
}

impl Worker {
    fn active(&self) -> bool {
        if !self.pending_approvals.is_empty() {
            return true;
        }
        let Some(detail) = self.detail.as_ref() else {
            return false;
        };
        if detail
            .latest_run
            .as_ref()
            .map(run_is_active)
            .unwrap_or(false)
        {
            return true;
        }
        if detail.tasks.iter().any(|task| {
            matches!(
                task.get("status").and_then(Value::as_str),
                Some("pending" | "running" | "dispatched")
            )
        }) {
            return true;
        }
        detail.plans.iter().any(|plan| {
            matches!(
                plan.get("status").and_then(Value::as_str),
                Some("running" | "paused")
            )
        })
    }

    fn publish(&mut self, events: &Sender<Event>) -> bool {
        let snap = Snapshot {
            online: self.online,
            offline_reason: self.offline_reason.clone(),
            sessions: self.sessions.clone(),
            selected_id: self.selected.clone(),
            detail: self.detail.clone(),
            settings: self.settings.clone(),
            pending_approvals: self.pending_approvals.clone(),
            vision: self.vision.clone(),
            engines: self.engines.clone(),
            providers: self.providers.clone(),
        };
        if self.last_snapshot.as_ref() != Some(&snap) {
            self.last_snapshot = Some(snap.clone());
            let _ = events.send(Event::Snapshot(snap));
            true
        } else {
            false
        }
    }

    fn refresh_providers(&mut self) {
        if let Ok(value) = http::request(&self.base, "GET", "/api/providers", None) {
            self.providers = parse_providers(&value);
        }
    }

    fn refresh(&mut self, force_settings: bool) {
        match http::request(&self.base, "GET", "/api/sessions", None) {
            Ok(value) => {
                self.online = true;
                self.offline_reason = None;
                self.sessions = parse_sessions(&value);
            }
            Err(err) => {
                self.online = false;
                self.offline_reason = Some(err.display());
                self.detail = None;
                return;
            }
        }
        if self.selected.is_none() {
            if let Some(first) = self.sessions.first() {
                self.selected = Some(first.id.clone());
            }
        }
        match http::request(&self.base, "GET", "/api/vision/models", None) {
            Ok(value) => self.vision = Some(parse_vision_payload(&value)),
            Err(err) if err.is_offline() => {
                self.online = false;
                self.offline_reason = Some(err.display());
                self.detail = None;
                return;
            }
            Err(_) => {}
        }
        self.settings_refresh_ticks = self.settings_refresh_ticks.saturating_add(1);
        if self.settings.is_none() || force_settings || self.settings_refresh_ticks >= 4 {
            self.settings_refresh_ticks = 0;
            match http::request(&self.base, "GET", "/api/settings", None) {
                Ok(value) => self.settings = Some(parse_settings_payload(&value)),
                Err(err) => {
                    if err.is_offline() {
                        self.online = false;
                        self.offline_reason = Some(err.display());
                        self.detail = None;
                        return;
                    }
                }
            }
            match http::request(&self.base, "GET", "/api/engines", None) {
                Ok(value) => self.engines = parse_engine_capabilities(&value),
                Err(err) if err.is_offline() => {
                    self.online = false;
                    self.offline_reason = Some(err.display());
                    self.detail = None;
                    return;
                }
                Err(_) => {}
            }
            match http::request(&self.base, "GET", "/api/providers", None) {
                Ok(value) => self.providers = parse_providers(&value),
                Err(err) if err.is_offline() => {
                    self.online = false;
                    self.offline_reason = Some(err.display());
                    self.detail = None;
                    return;
                }
                Err(_) => {}
            }
        }
        if let Some(id) = self.selected.clone() {
            let path = format!("/api/sessions/{id}");
            match http::request(&self.base, "GET", &path, None) {
                Ok(value) => self.detail = Some(parse_session_detail(&value)),
                Err(err) if err.status == 404 => {
                    self.selected = None;
                    self.detail = None;
                }
                Err(err) if err.is_offline() => {
                    self.online = false;
                    self.offline_reason = Some(err.display());
                    self.detail = None;
                }
                Err(_) => {}
            }
        } else {
            self.detail = None;
        }
        match http::request(
            &self.base,
            "GET",
            "/api/approvals?status=pending&limit=50",
            None,
        ) {
            Ok(value) => self.pending_approvals = parse_approvals(&value),
            Err(err) if err.is_offline() => {
                self.online = false;
                self.offline_reason = Some(err.display());
                self.detail = None;
                return;
            }
            Err(_) => {}
        }
    }

    fn ensure_session(&mut self) -> Result<String, String> {
        if let Some(id) = self.selected.clone() {
            return Ok(id);
        }
        let value = http::request(&self.base, "POST", "/api/sessions", Some(&json!({})))
            .map_err(|e| e.display())?;
        let id = value
            .get("session")
            .map(|s| s.get("id").and_then(Value::as_str).unwrap_or(""))
            .unwrap_or("");
        if id.is_empty() {
            return Err("守护进程未返回会话 ID".into());
        }
        self.selected = Some(id.to_string());
        Ok(id.to_string())
    }

    fn handle(&mut self, cmd: Command, events: &Sender<Event>) {
        match cmd {
            Command::Select(id) => {
                if self.selected.as_deref() != Some(id.as_str()) {
                    self.selected = Some(id);
                    self.detail = None;
                    self.refresh(false);
                }
            }
            Command::NewSession => match self.ensure_session_new() {
                Ok(_) => self.refresh(false),
                Err(e) => self.action_error(events, e),
            },
            Command::NewSessionIn {
                bot_id,
                group_id,
                title,
            } => {
                let mut body = serde_json::Map::new();
                if let Some(bot_id) = bot_id {
                    body.insert("botId".into(), Value::String(bot_id));
                }
                if let Some(group_id) = group_id {
                    body.insert("groupId".into(), Value::String(group_id));
                }
                if let Some(title) = title {
                    body.insert("title".into(), Value::String(title));
                }
                match http::request(
                    &self.base,
                    "POST",
                    "/api/sessions",
                    Some(&Value::Object(body)),
                ) {
                    Ok(value) => {
                        let id = value
                            .get("session")
                            .and_then(|s| s.get("id"))
                            .and_then(Value::as_str)
                            .unwrap_or("")
                            .to_string();
                        if !id.is_empty() {
                            self.selected = Some(id);
                        }
                        self.detail = None;
                        self.refresh(false);
                    }
                    Err(err) => self.action_error(events, err.display()),
                }
            }
            Command::Api {
                tag,
                method,
                path,
                body,
            } => {
                let result = http::request(&self.base, &method, &path, body.as_ref())
                    .map_err(|err| err.display());
                let _ = events.send(Event::ApiResult { tag, result });
            }
            Command::CreateProvider {
                body,
                secret_name,
                secret_value,
            } => {
                let result = (|| -> Result<Value, String> {
                    if let (Some(name), Some(value)) = (secret_name, secret_value) {
                        if !name.trim().is_empty() && !value.trim().is_empty() {
                            http::request(
                                &self.base,
                                "PUT",
                                &format!("/api/secrets/{name}"),
                                Some(&json!({"value": value})),
                            )
                            .map_err(|err| format!("保存 API Key 失败: {}", err.display()))?;
                        }
                    }
                    http::request(&self.base, "POST", "/api/providers", Some(&body))
                        .map_err(|err| err.display())
                })();
                let _ = events.send(Event::ApiResult {
                    tag: "provider_created".into(),
                    result,
                });
                self.refresh_providers();
            }
            Command::Refresh => {
                self.refresh_providers();
                self.refresh(false);
            }
            Command::RefreshSettings => {
                self.last_snapshot = None;
                self.refresh(true);
            }
            Command::SetWindowState { hidden, active } => {
                let changed = self.window_hidden != hidden || self.window_active != active;
                self.window_hidden = hidden;
                self.window_active = active;
                if changed && !hidden {
                    self.refresh(false);
                }
            }
            Command::Rename { id, title } => {
                let title = title.trim().to_string();
                if title.is_empty() || title.chars().count() > 120 {
                    let _ = events.send(Event::RenameDone(Err(
                        "会话标题应为 1–120 个字符".into(),
                    )));
                    return;
                }
                let path = format!("/api/sessions/{id}");
                match http::request(&self.base, "PATCH", &path, Some(&json!({ "title": title }))) {
                    Ok(_) => {
                        self.refresh(false);
                        let _ = events.send(Event::RenameDone(Ok(())));
                    }
                    Err(err) => {
                        let _ = events.send(Event::RenameDone(Err(err.display())));
                    }
                }
            }
            Command::DeleteSession { id } => {
                let path = format!("/api/sessions/{id}");
                match http::request(&self.base, "DELETE", &path, None) {
                    Ok(_) => {
                        if self.selected.as_deref() == Some(id.as_str()) {
                            self.selected = None;
                            self.detail = None;
                        }
                        self.refresh(false);
                        let _ = events.send(Event::SessionDeleted(Ok(id)));
                    }
                    Err(err) => {
                        let _ = events.send(Event::SessionDeleted(Err(err.display())));
                    }
                }
            }
            Command::Send(text) => {
                let text = text.trim().to_string();
                if text.is_empty() {
                    let _ = events.send(Event::ActionError("消息不能为空".into()));
                    return;
                }
                match self.ensure_session() {
                    Ok(id) => {
                        let path = format!("/api/sessions/{id}/messages");
                        match http::request(&self.base, "POST", &path, Some(&json!({ "text": text }))) {
                            Ok(_) => {
                                self.refresh(false);
                                let _ = events.send(Event::SendAccepted);
                            }
                            Err(err) => {
                                let _ = events.send(Event::ActionError(err.display()));
                                self.refresh(false);
                            }
                        }
                    }
                    Err(err) => self.action_error(events, err),
                }
            }
            Command::ExtendRun { run_id, seconds } => {
                let path = format!("/api/runs/{run_id}/extend");
                match http::request(
                    &self.base,
                    "POST",
                    &path,
                    Some(&json!({"seconds": seconds})),
                ) {
                    Ok(_) => self.refresh(false),
                    Err(err) => {
                        self.action_error(events, err.display());
                        self.refresh(false);
                    }
                }
            }
            Command::Cancel => {
                let Some(run) = self.detail.as_ref().and_then(|d| d.latest_run.as_ref()) else {
                    let _ = events.send(Event::ActionError("当前没有运行的请求".into()));
                    return;
                };
                if !run_is_active(run) || run.cancel_requested {
                    self.refresh(false);
                    return;
                }
                let path = format!("/api/runs/{}/cancel", run.run_id);
                match http::request(&self.base, "POST", &path, None) {
                    Ok(_) => self.refresh(false),
                    Err(err) => {
                        self.action_error(events, err.display());
                        self.refresh(false);
                    }
                }
            }
            Command::SaveSettings(value) => {
                match http::request(&self.base, "PUT", "/api/settings", Some(&value)) {
                    Ok(_) => {
                        self.refresh_providers();
                        match http::request(&self.base, "GET", "/api/settings", None) {
                        Ok(full) => {
                            let payload = parse_settings_payload(&full);
                            self.settings = Some(payload.clone());
                            self.online = true;
                            self.offline_reason = None;
                            let _ = events.send(Event::Saved(Ok(payload)));
                        }
                        Err(err) => {
                            let _ = events.send(Event::Saved(Err(
                                "已保存，但重新读取设置失败：".to_string() + &err.display(),
                            )));
                        }
                    }
                    }
                    Err(err) => {
                        let _ = events.send(Event::Saved(Err(err.display())));
                    }
                }
                self.refresh(false);
            }
            Command::SetPetEnabled(enabled) => {
                let result = (|| -> Result<SettingsPayload, String> {
                    let full = http::request(&self.base, "GET", "/api/settings", None)
                        .map_err(|err| err.display())?;
                    let mut settings = full
                        .get("settings")
                        .cloned()
                        .ok_or_else(|| "守护进程未返回设置".to_string())?;
                    let ui = settings
                        .get_mut("ui")
                        .and_then(Value::as_object_mut)
                        .ok_or_else(|| "设置缺少 ui 配置段".to_string())?;
                    ui.insert("petEnabled".into(), json!(enabled));
                    http::request(&self.base, "PUT", "/api/settings", Some(&settings))
                        .map_err(|err| err.display())?;
                    let updated = http::request(&self.base, "GET", "/api/settings", None)
                        .map_err(|err| err.display())?;
                    Ok(parse_settings_payload(&updated))
                })();
                match result {
                    Ok(payload) => {
                        self.settings = Some(payload);
                        self.online = true;
                        self.offline_reason = None;
                        let _ = events.send(Event::PetSaved(Ok(())));
                    }
                    Err(error) => {
                        let _ = events.send(Event::PetSaved(Err(error)));
                    }
                }
                self.refresh(false);
            }
            Command::Retry => {
                self.settings = None;
                self.refresh(true);
            }
        }
    }

    fn ensure_session_new(&mut self) -> Result<String, String> {
        let value = http::request(&self.base, "POST", "/api/sessions", Some(&json!({})))
            .map_err(|e| e.display())?;
        let id = value
            .get("session")
            .map(|s| s.get("id").and_then(Value::as_str).unwrap_or(""))
            .unwrap_or("");
        if id.is_empty() {
            return Err("守护进程未返回会话 ID".into());
        }
        self.selected = Some(id.to_string());
        self.detail = None;
        Ok(id.to_string())
    }

    fn action_error(&self, events: &Sender<Event>, text: String) {
        let _ = events.send(Event::ActionError(text));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn poll_delay_throttles_hidden_idle_windows() {
        assert_eq!(poll_delay_ms(false, true, true), 250);
        assert_eq!(poll_delay_ms(false, false, true), 1500);
        assert_eq!(poll_delay_ms(true, false, true), 3000);
        assert_eq!(poll_delay_ms(true, true, true), 500);
    }
}
