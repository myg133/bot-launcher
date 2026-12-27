use agent_sidecar_contracts::{Error, StepSpec};
use chrono::Utc;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sqlx::sqlite::SqlitePool;
use sqlx::Row;

use crate::errors::{db_error, AppError};

#[derive(Clone, Debug)]
pub(crate) struct RunRow {
    pub(crate) run_id: String,
    pub(crate) attempt_id: String,
    pub(crate) session_id: String,
    pub(crate) status: String,
    pub(crate) instruction: String,
    pub(crate) step_json: String,
    pub(crate) provisional_text: String,
    pub(crate) thinking_text: String,
    pub(crate) output_json: Option<String>,
    pub(crate) error_json: Option<String>,
    pub(crate) usage_json: Option<String>,
    pub(crate) agent_session_id: Option<String>,
    pub(crate) lease_until: Option<String>,
    pub(crate) cancel_requested: bool,
    pub(crate) budget_seconds: u32,
    pub(crate) budget_active_ms: i64,
    pub(crate) budget_started_at: Option<String>,
    pub(crate) idle_timeout_seconds: u32,
    pub(crate) phase: String,
    pub(crate) last_activity_at: Option<String>,
    pub(crate) last_activity_kind: Option<String>,
    pub(crate) active_tool_count: i64,
    pub(crate) active_model_count: i64,
    pub(crate) budget_warned: bool,
    pub(crate) cancel_reason: Option<String>,
    pub(crate) created_at: String,
    pub(crate) updated_at: String,
}

impl RunRow {
    pub(crate) fn step(&self) -> Result<StepSpec, AppError> {
        serde_json::from_str(&self.step_json)
            .map_err(|_| AppError::internal())
    }

    pub(crate) fn is_terminal(&self) -> bool {
        matches!(
            self.status.as_str(),
            "completed" | "failed" | "cancelled" | "suspended"
        )
    }
}

pub(crate) fn run_from_row(row: &sqlx::sqlite::SqliteRow) -> Result<RunRow, sqlx::Error> {
    let cancel_int: i64 = row.try_get("cancel_requested")?;
    Ok(RunRow {
        run_id: row.try_get("run_id")?,
        attempt_id: row.try_get("attempt_id")?,
        session_id: row.try_get("session_id")?,
        status: row.try_get("status")?,
        instruction: row.try_get("instruction")?,
        step_json: row.try_get("step_json")?,
        provisional_text: row.try_get("provisional_text")?,
        thinking_text: row.try_get("thinking_text").unwrap_or_default(),
        output_json: row.try_get("output_json")?,
        error_json: row.try_get("error_json")?,
        usage_json: row.try_get("usage_json")?,
        agent_session_id: row.try_get("agent_session_id")?,
        lease_until: row.try_get("lease_until")?,
        cancel_requested: cancel_int != 0,
        budget_seconds: row.try_get("budget_seconds").unwrap_or(0),
        budget_active_ms: row.try_get("budget_active_ms").unwrap_or(0),
        budget_started_at: row.try_get("budget_started_at").ok().flatten(),
        idle_timeout_seconds: row.try_get("idle_timeout_seconds").unwrap_or(0),
        phase: row.try_get("phase").unwrap_or_default(),
        last_activity_at: row.try_get("last_activity_at").ok().flatten(),
        last_activity_kind: row.try_get("last_activity_kind").ok().flatten(),
        active_tool_count: row.try_get("active_tool_count").unwrap_or(0),
        active_model_count: row.try_get("active_model_count").unwrap_or(0),
        budget_warned: row.try_get::<i64, _>("budget_warned").unwrap_or(0) != 0,
        cancel_reason: row.try_get("cancel_reason").ok().flatten(),
        created_at: row.try_get("created_at")?,
        updated_at: row.try_get("updated_at")?,
    })
}

pub(crate) async fn fetch_run(
    pool: &SqlitePool,
    run_id: &str,
) -> Result<Option<RunRow>, sqlx::Error> {
    let row = sqlx::query(
        "SELECT run_id, attempt_id, session_id, status, instruction, step_json, \
         provisional_text, thinking_text, output_json, error_json, usage_json, agent_session_id, \
         lease_until, cancel_requested, budget_seconds, budget_active_ms, budget_started_at, \
         idle_timeout_seconds, phase, last_activity_at, last_activity_kind, active_tool_count, \
         active_model_count, budget_warned, cancel_reason, created_at, updated_at \
         FROM runs WHERE run_id = ?",
    )
    .bind(run_id)
    .fetch_optional(pool)
    .await?;
    row.as_ref().map(run_from_row).transpose()
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct RunView {
    pub(crate) run_id: String,
    pub(crate) attempt_id: String,
    pub(crate) session_id: String,
    pub(crate) status: String,
    pub(crate) instruction: String,
    pub(crate) provisional_text: String,
    pub(crate) thinking_text: String,
    pub(crate) output: Option<Value>,
    pub(crate) error: Option<Value>,
    pub(crate) usage: Option<Value>,
    pub(crate) agent_session_id: Option<String>,
    pub(crate) lease_until: Option<String>,
    pub(crate) cancel_requested: bool,
    pub(crate) budget_seconds: u32,
    pub(crate) budget_used_ms: i64,
    pub(crate) budget_remaining_seconds: i64,
    pub(crate) idle_timeout_seconds: u32,
    pub(crate) phase: String,
    pub(crate) last_activity_at: Option<String>,
    pub(crate) last_activity_kind: Option<String>,
    pub(crate) active_tool_count: i64,
    pub(crate) active_model_count: i64,
    pub(crate) cancel_reason: Option<String>,
    pub(crate) created_at: String,
    pub(crate) updated_at: String,
}

pub(crate) fn parse_json_column(value: Option<&String>) -> Option<Value> {
    value.and_then(|text| serde_json::from_str(text).ok())
}

fn run_budget_used_ms(row: &RunRow) -> i64 {
    let mut used = row.budget_active_ms.max(0);
    if matches!(row.status.as_str(), "dispatching" | "running") {
        if let Some(started) = row
            .budget_started_at
            .as_deref()
            .and_then(crate::parse_iso_time)
        {
            let elapsed = Utc::now().signed_duration_since(started).num_milliseconds();
            if elapsed > 0 {
                used = used.saturating_add(elapsed);
            }
        }
    }
    used
}

pub(crate) fn run_view(row: &RunRow) -> RunView {
    let budget_used_ms = run_budget_used_ms(row);
    let budget_remaining_seconds = if row.budget_seconds == 0 {
        0
    } else {
        let budget_ms = (row.budget_seconds as i64).saturating_mul(1000);
        (budget_ms.saturating_sub(budget_used_ms).max(0)) / 1000
    };
    let phase = if row.phase.trim().is_empty() {
        if matches!(row.status.as_str(), "dispatching" | "running") {
            "running".to_string()
        } else {
            row.status.clone()
        }
    } else {
        row.phase.clone()
    };
    RunView {
        run_id: row.run_id.clone(),
        attempt_id: row.attempt_id.clone(),
        session_id: row.session_id.clone(),
        status: row.status.clone(),
        instruction: row.instruction.clone(),
        provisional_text: row.provisional_text.clone(),
        thinking_text: row.thinking_text.clone(),
        output: parse_json_column(row.output_json.as_ref()),
        error: parse_json_column(row.error_json.as_ref()),
        usage: parse_json_column(row.usage_json.as_ref()),
        agent_session_id: row.agent_session_id.clone(),
        lease_until: row.lease_until.clone(),
        cancel_requested: row.cancel_requested,
        budget_seconds: row.budget_seconds,
        budget_used_ms,
        budget_remaining_seconds,
        idle_timeout_seconds: row.idle_timeout_seconds,
        phase,
        last_activity_at: row.last_activity_at.clone(),
        last_activity_kind: row.last_activity_kind.clone(),
        active_tool_count: row.active_tool_count,
        active_model_count: row.active_model_count,
        cancel_reason: row.cancel_reason.clone(),
        created_at: row.created_at.clone(),
        updated_at: row.updated_at.clone(),
    }
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct MessageView {
    pub(crate) id: String,
    pub(crate) role: String,
    pub(crate) text: String,
    pub(crate) thinking_text: String,
    pub(crate) run_id: Option<String>,
    pub(crate) events: Vec<Value>,
    pub(crate) created_at: String,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct SessionView {
    pub(crate) id: String,
    pub(crate) title: String,
    pub(crate) bot_id: Option<String>,
    pub(crate) group_id: Option<String>,
    pub(crate) kind: String,
    pub(crate) workdir: Option<String>,
    pub(crate) created_at: String,
    pub(crate) updated_at: String,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct SessionSummary {
    pub(crate) id: String,
    pub(crate) title: String,
    pub(crate) preview: Option<String>,
    pub(crate) active: bool,
    pub(crate) bot_id: Option<String>,
    pub(crate) group_id: Option<String>,
    pub(crate) kind: String,
    pub(crate) created_at: String,
    pub(crate) updated_at: String,
}

#[derive(Clone, Debug, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct TaskPolicy {
    #[serde(default)]
    pub(crate) max_steps: Option<u32>,
    #[serde(default)]
    pub(crate) max_budget_seconds: Option<u32>,
    #[serde(default)]
    pub(crate) max_cost_micros: Option<i64>,
    #[serde(default)]
    pub(crate) require_approval_steps: Vec<String>,
    #[serde(default)]
    pub(crate) approval_prompt: Option<String>,
}

impl TaskPolicy {
    pub(crate) fn normalized(mut self) -> Self {
        let mut steps: Vec<String> = Vec::new();
        for step in self.require_approval_steps.drain(..) {
            let trimmed = step.trim();
            if !trimmed.is_empty() && !steps.iter().any(|existing| existing == trimmed) {
                steps.push(trimmed.to_string());
            }
        }
        self.require_approval_steps = steps;
        self.approval_prompt = self
            .approval_prompt
            .map(|value| value.trim().to_string())
            .filter(|value| !value.is_empty());
        self
    }

    pub(crate) fn validate(&self) -> Result<(), AppError> {
        if let Some(max_steps) = self.max_steps {
            if !(1..=1000).contains(&max_steps) {
                return Err(AppError::bad_request(
                    "INVALID_TASK_POLICY",
                    "taskPolicy.maxSteps 需在 1–1000 之间",
                ));
            }
        }
        if let Some(max_budget_seconds) = self.max_budget_seconds {
            if !(5..=86_400).contains(&max_budget_seconds) {
                return Err(AppError::bad_request(
                    "INVALID_TASK_POLICY",
                    "taskPolicy.maxBudgetSeconds 需在 5–86400 之间",
                ));
            }
        }
        if let Some(max_cost_micros) = self.max_cost_micros {
            if !(0..=1_000_000_000_000).contains(&max_cost_micros) {
                return Err(AppError::bad_request(
                    "INVALID_TASK_POLICY",
                    "taskPolicy.maxCostMicros 需在 0–1000000000000 之间",
                ));
            }
        }
        if self.require_approval_steps.len() > 50 {
            return Err(AppError::bad_request(
                "INVALID_TASK_POLICY",
                "taskPolicy.requireApprovalSteps 不能超过 50 项",
            ));
        }
        for step_id in &self.require_approval_steps {
            if step_id.is_empty() || step_id.chars().count() > 80 {
                return Err(AppError::bad_request(
                    "INVALID_TASK_POLICY",
                    "taskPolicy.requireApprovalSteps 每项应为 1–80 个字符",
                ));
            }
        }
        if let Some(prompt) = &self.approval_prompt {
            if prompt.chars().count() > 500 {
                return Err(AppError::bad_request(
                    "INVALID_TASK_POLICY",
                    "taskPolicy.approvalPrompt 不能超过 500 个字符",
                ));
            }
        }
        Ok(())
    }

    pub(crate) fn requires_approval(&self, step_id: &str) -> bool {
        self.require_approval_steps
            .iter()
            .any(|candidate| candidate == step_id)
    }
}

pub(crate) async fn fetch_task_policy(
    pool: &SqlitePool,
    session_id: &str,
) -> Result<Option<TaskPolicy>, AppError> {
    let raw: Option<Option<String>> =
        sqlx::query_scalar("SELECT task_policy_json FROM sessions WHERE id = ?")
            .bind(session_id)
            .fetch_optional(pool)
            .await
            .map_err(|e| db_error("load task policy", e))?;
    let Some(Some(raw)) = raw else {
        return Ok(None);
    };
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Ok(None);
    }
    let policy: TaskPolicy = serde_json::from_str(trimmed).map_err(|error| {
        eprintln!("解析会话 taskPolicy 失败: {error}");
        AppError::internal()
    })?;
    Ok(Some(policy))
}

pub(crate) enum ApprovalCheck {
    Allowed(Option<&'static str>),
    Blocked(Error),
}
