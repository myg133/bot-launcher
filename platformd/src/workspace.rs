//! Workspace plan/state files for long-running workflow tasks.
//!
//! Files live under `<workdir>/.pibot/`:
//! - `plan.json`: step list and status previews
//! - `state.json`: current run progress + compressed completed-step summaries
//! - `PLAN.md`: human-readable plan rendered from the two JSON files

use chrono::{SecondsFormat, Utc};
use serde_json::{json, Value};
use std::path::{Path, PathBuf};

const CONTEXT_BUDGET_CHARS: usize = 3000;
const SUMMARY_LIMIT_CHARS: usize = 500;
const PREVIEW_LIMIT_CHARS: usize = 1200;

fn now_iso() -> String {
    Utc::now().to_rfc3339_opts(SecondsFormat::Millis, true)
}

fn pibot_dir(workdir: &Path) -> PathBuf {
    workdir.join(".pibot")
}

fn truncate_chars(text: &str, max_chars: usize) -> String {
    if text.chars().count() <= max_chars {
        text.to_string()
    } else {
        let mut out: String = text.chars().take(max_chars).collect();
        out.push('…');
        out
    }
}

fn workflow_step_id(def: &Value, index: usize) -> String {
    def.get("stepId")
        .or_else(|| def.get("step_id"))
        .and_then(Value::as_str)
        .filter(|value| !value.trim().is_empty())
        .map(str::to_string)
        .unwrap_or_else(|| format!("step{}", index + 1))
}

fn workflow_stage_id(def: &Value, index: usize) -> String {
    def.get("stageId")
        .or_else(|| def.get("stage_id"))
        .and_then(Value::as_str)
        .filter(|value| !value.trim().is_empty())
        .map(str::to_string)
        .unwrap_or_else(|| format!("stage{}", index + 1))
}

fn workflow_instruction_preview(def: &Value) -> String {
    let raw = def
        .get("instruction")
        .and_then(Value::as_str)
        .unwrap_or("")
        .trim();
    truncate_chars(raw, 200)
}

fn output_summary(output: &Value) -> String {
    let text = output
        .get("summary")
        .and_then(Value::as_str)
        .filter(|value| !value.trim().is_empty())
        .map(str::to_string)
        .unwrap_or_else(|| crate::output_to_text(output));
    text.trim().to_string()
}

fn plan_steps_from_workflow(workflow: &[Value]) -> Vec<Value> {
    workflow
        .iter()
        .enumerate()
        .map(|(index, def)| {
            json!({
                "index": index,
                "stepId": workflow_step_id(def, index),
                "stageId": workflow_stage_id(def, index),
                "status": if index == 0 { "current" } else { "pending" },
                "instructionPreview": workflow_instruction_preview(def),
            })
        })
        .collect()
}

fn requested_step_status(state_status: &str) -> &'static str {
    match state_status {
        "waiting_approval" | "suspended" => "waiting_approval",
        "failed" => "failed",
        "cancelled" => "cancelled",
        "completed" => "completed",
        _ => "current",
    }
}

fn refresh_plan_statuses(plan: &mut Value, state: &Value) {
    let state_status = state
        .get("status")
        .and_then(Value::as_str)
        .unwrap_or("running");
    let current_index = state
        .get("currentStepIndex")
        .and_then(Value::as_u64)
        .unwrap_or(0) as usize;
    let run_completed = state_status == "completed";
    if let Some(steps) = plan.get_mut("steps").and_then(Value::as_array_mut) {
        for (index, step) in steps.iter_mut().enumerate() {
            let status = if run_completed {
                "completed"
            } else if index < current_index {
                "completed"
            } else if index == current_index {
                requested_step_status(state_status)
            } else {
                "pending"
            };
            if let Some(obj) = step.as_object_mut() {
                obj.insert("status".into(), json!(status));
            }
        }
    }
}

fn render_plan_markdown(plan: &Value, state: &Value) -> String {
    let mut out = String::new();
    out.push_str("# 工作区计划\n\n");
    out.push_str(&format!(
        "- Session: {}\n- Run: {}\n- 状态: {}\n\n",
        state.get("sessionId").and_then(Value::as_str).unwrap_or(""),
        state.get("runId").and_then(Value::as_str).unwrap_or(""),
        state.get("status").and_then(Value::as_str).unwrap_or(""),
    ));
    out.push_str("## 步骤\n\n");
    if let Some(steps) = plan.get("steps").and_then(Value::as_array) {
        for step in steps {
            let index = step.get("index").and_then(Value::as_u64).unwrap_or(0) + 1;
            let status = step.get("status").and_then(Value::as_str).unwrap_or("pending");
            let step_id = step.get("stepId").and_then(Value::as_str).unwrap_or("");
            let stage_id = step.get("stageId").and_then(Value::as_str).unwrap_or("");
            let preview = step
                .get("instructionPreview")
                .and_then(Value::as_str)
                .unwrap_or("");
            out.push_str(&format!(
                "- [{status}] {index}. {step_id}（{stage_id}）{}{}\n",
                if preview.is_empty() { "" } else { " — " },
                preview
            ));
        }
    }
    out.push_str("\n## 已完成步骤摘要\n\n");
    if let Some(completed) = state.get("completedSteps").and_then(Value::as_array) {
        if completed.is_empty() {
            out.push_str("- （暂无）\n");
        } else {
            for step in completed {
                out.push_str(&format!(
                    "- {}: {}\n",
                    step.get("stepId").and_then(Value::as_str).unwrap_or(""),
                    step.get("summary").and_then(Value::as_str).unwrap_or("")
                ));
            }
        }
    }
    out
}

async fn write_json(path: &Path, value: &Value) -> Result<(), String> {
    let text = serde_json::to_string_pretty(value)
        .map_err(|error| format!("序列化 {} 失败: {error}", path.display()))?;
    tokio::fs::write(path, text)
        .await
        .map_err(|error| format!("写入 {} 失败: {error}", path.display()))
}

async fn write_plan_bundle(workdir: &Path, plan: &Value, state: &Value) -> Result<(), String> {
    let dir = pibot_dir(workdir);
    tokio::fs::create_dir_all(&dir)
        .await
        .map_err(|error| format!("创建 {} 失败: {error}", dir.display()))?;
    write_json(&dir.join("plan.json"), plan).await?;
    write_json(&dir.join("state.json"), state).await?;
    let markdown = render_plan_markdown(plan, state);
    tokio::fs::write(dir.join("PLAN.md"), markdown)
        .await
        .map_err(|error| format!("写入 PLAN.md 失败: {error}"))
}

async fn read_json_file(path: &Path) -> Option<Value> {
    let text = tokio::fs::read_to_string(path).await.ok()?;
    serde_json::from_str(&text).ok()
}

pub async fn init_workflow_plan(
    workdir: &Path,
    session_id: &str,
    run_id: &str,
    workflow: &[Value],
) -> Result<(), String> {
    if workflow.is_empty() {
        return Ok(());
    }
    let now = now_iso();
    let steps = plan_steps_from_workflow(workflow);
    let first_step_id = steps
        .first()
        .and_then(|step| step.get("stepId"))
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string();
    let plan = json!({
        "version": 1,
        "sessionId": session_id,
        "runId": run_id,
        "updatedAt": now,
        "steps": steps,
    });
    let state = json!({
        "version": 1,
        "sessionId": session_id,
        "runId": run_id,
        "status": "running",
        "currentStepIndex": 0,
        "currentStepId": first_step_id,
        "completedSteps": [],
        "updatedAt": now,
    });
    write_plan_bundle(workdir, &plan, &state).await
}

pub async fn record_step_completed(
    workdir: &Path,
    session_id: &str,
    run_id: &str,
    workflow: &[Value],
    step_id: &str,
    stage_id: &str,
    step_run_id: &str,
    output: &Value,
    next_index: Option<usize>,
) -> Result<(), String> {
    let dir = pibot_dir(workdir);
    let now = now_iso();
    let mut plan = match read_json_file(&dir.join("plan.json")).await {
        Some(plan) if plan.get("runId").and_then(Value::as_str) == Some(run_id) => plan,
        _ if !workflow.is_empty() => json!({
            "version": 1,
            "sessionId": session_id,
            "runId": run_id,
            "updatedAt": now,
            "steps": plan_steps_from_workflow(workflow),
        }),
        _ => return Ok(()),
    };
    let mut state = match read_json_file(&dir.join("state.json")).await {
        Some(state) if state.get("runId").and_then(Value::as_str) == Some(run_id) => state,
        _ => json!({
            "version": 1,
            "sessionId": session_id,
            "runId": run_id,
            "status": "running",
            "currentStepIndex": 0,
            "currentStepId": step_id,
            "completedSteps": [],
            "updatedAt": now,
        }),
    };
    let summary_text = output_summary(output);
    let summary = truncate_chars(&summary_text, SUMMARY_LIMIT_CHARS);
    let preview = truncate_chars(&summary_text, PREVIEW_LIMIT_CHARS);
    if let Some(completed) = state
        .get_mut("completedSteps")
        .and_then(Value::as_array_mut)
    {
        completed.push(json!({
            "stepId": step_id,
            "stageId": stage_id,
            "stepRunId": step_run_id,
            "summary": summary,
            "outputPreview": preview,
            "completedAt": now,
        }));
        if completed.len() > 100 {
            let drop = completed.len() - 100;
            completed.drain(..drop);
        }
    }
    let total_steps = plan
        .get("steps")
        .and_then(Value::as_array)
        .map(Vec::len)
        .unwrap_or(0);
    let final_status = if next_index.is_some() {
        "running"
    } else {
        "completed"
    };
    let current_index = next_index.unwrap_or_else(|| total_steps.saturating_sub(1));
    let current_step_id = plan
        .get("steps")
        .and_then(Value::as_array)
        .and_then(|steps| steps.get(current_index))
        .and_then(|step| step.get("stepId"))
        .and_then(Value::as_str)
        .unwrap_or(step_id)
        .to_string();
    if let Some(obj) = state.as_object_mut() {
        obj.insert("status".into(), json!(final_status));
        obj.insert("currentStepIndex".into(), json!(current_index));
        obj.insert("currentStepId".into(), json!(current_step_id));
        obj.insert("updatedAt".into(), json!(now));
    }
    refresh_plan_statuses(&mut plan, &state);
    if let Some(obj) = plan.as_object_mut() {
        obj.insert("updatedAt".into(), json!(now));
    }
    write_plan_bundle(workdir, &plan, &state).await
}

pub async fn set_step_progress(
    workdir: &Path,
    run_id: &str,
    step_index: usize,
    status: &str,
) -> Result<(), String> {
    let dir = pibot_dir(workdir);
    let Some(mut plan) = read_json_file(&dir.join("plan.json")).await else {
        return Ok(());
    };
    let Some(mut state) = read_json_file(&dir.join("state.json")).await else {
        return Ok(());
    };
    if state.get("runId").and_then(Value::as_str) != Some(run_id) {
        return Ok(());
    }
    let step_id = plan
        .get("steps")
        .and_then(Value::as_array)
        .and_then(|steps| steps.get(step_index))
        .and_then(|step| step.get("stepId"))
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string();
    let now = now_iso();
    if let Some(obj) = state.as_object_mut() {
        obj.insert("status".into(), json!(status));
        obj.insert("currentStepIndex".into(), json!(step_index));
        obj.insert("currentStepId".into(), json!(step_id));
        obj.insert("updatedAt".into(), json!(now));
    }
    refresh_plan_statuses(&mut plan, &state);
    if let Some(obj) = plan.as_object_mut() {
        obj.insert("updatedAt".into(), json!(now));
    }
    write_plan_bundle(workdir, &plan, &state).await
}

pub async fn set_run_status(workdir: &Path, run_id: &str, status: &str) -> Result<(), String> {
    let dir = pibot_dir(workdir);
    let Some(mut plan) = read_json_file(&dir.join("plan.json")).await else {
        return Ok(());
    };
    let Some(mut state) = read_json_file(&dir.join("state.json")).await else {
        return Ok(());
    };
    if state.get("runId").and_then(Value::as_str) != Some(run_id) {
        return Ok(());
    }
    let now = now_iso();
    if let Some(obj) = state.as_object_mut() {
        obj.insert("status".into(), json!(status));
        obj.insert("updatedAt".into(), json!(now));
    }
    refresh_plan_statuses(&mut plan, &state);
    if let Some(obj) = plan.as_object_mut() {
        obj.insert("updatedAt".into(), json!(now));
    }
    write_plan_bundle(workdir, &plan, &state).await
}

pub async fn stage_context_for_step(
    workdir: &Path,
    run_id: &str,
    step_index: usize,
) -> String {
    let dir = pibot_dir(workdir);
    let Some(plan) = read_json_file(&dir.join("plan.json")).await else {
        return String::new();
    };
    let Some(state) = read_json_file(&dir.join("state.json")).await else {
        return String::new();
    };
    if state.get("runId").and_then(Value::as_str) != Some(run_id) {
        return String::new();
    }
    let steps = plan.get("steps").and_then(Value::as_array);
    let total = steps.map(Vec::len).unwrap_or(0);
    let current_step_id = steps
        .and_then(|items| items.get(step_index))
        .and_then(|step| step.get("stepId"))
        .and_then(Value::as_str)
        .unwrap_or_else(|| {
            state
                .get("currentStepId")
                .and_then(Value::as_str)
                .unwrap_or("")
        });
    let mut context = format!(
        "## 工作区计划与上下文（压缩）\n\
         - 计划文件: .pibot/plan.json / .pibot/state.json / .pibot/PLAN.md\n\
         - 当前步骤: [{}/{}] {}\n\
         - 已完成步骤摘要（压缩上下文，预算 {} 字）:",
        step_index + 1,
        total.max(step_index + 1),
        current_step_id,
        CONTEXT_BUDGET_CHARS
    );
    let mut lines: Vec<String> = Vec::new();
    let mut remaining = CONTEXT_BUDGET_CHARS;
    if let Some(completed) = state.get("completedSteps").and_then(Value::as_array) {
        for step in completed.iter().rev() {
            if remaining == 0 {
                break;
            }
            let step_id = step.get("stepId").and_then(Value::as_str).unwrap_or("");
            let summary = step.get("summary").and_then(Value::as_str).unwrap_or("");
            let available = remaining.saturating_sub(4).max(1);
            let rendered = truncate_chars(summary, available.min(SUMMARY_LIMIT_CHARS));
            let line = format!("- {step_id}: {rendered}");
            let chars = line.chars().count();
            if chars > remaining {
                if remaining > 20 {
                    lines.push(truncate_chars(&line, remaining.saturating_sub(1)));
                }
                break;
            }
            remaining -= chars;
            lines.push(line);
        }
    }
    lines.reverse();
    if lines.is_empty() {
        context.push_str("\n- （暂无）");
    } else {
        for line in lines {
            context.push('\n');
            context.push_str(&line);
        }
    }
    context
}
