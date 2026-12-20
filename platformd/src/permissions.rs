//! Security presets and permission validation.
//!
//! A preset materialises the existing `allowedTools` / `autoApproveTools` /
//! `mcpPermission` fields from tool metadata, so enforcement stays in one
//! place and the effective policy is always visible in `/api/settings`.
//! Any manual per-tool edit switches the policy back to `custom`.

use crate::config::PolicySettings;
use crate::tools::{self, ToolDef};
use serde_json::{json, Value};
use std::collections::HashMap;

pub const CUSTOM: &str = "custom";
pub const READONLY: &str = "readonly";
pub const STANDARD: &str = "standard";
pub const WORKSPACE: &str = "workspace";
pub const FULL: &str = "full";

/// Tools whose local writes are auto-approved by the workspace preset.
/// Shell/script execution, browser/desktop actions, external sends, cost
/// generating tools, access grants and destructive deletes stay gated.
const WORKSPACE_AUTO: &[&str] = &[
    "write_note",
    "write_file",
    "edit_file",
    "apply_patch",
    "trash_file",
    "office_create",
    "office_edit",
    "office_convert",
    "office_template",
    "office_to_pdf",
    "attachment_store",
    "memory_add",
    "memory_update",
    "memory_link",
    "memory_merge",
    "memory_extract",
    "memory_sync_project",
    "knowledge_create",
    "knowledge_update",
    "skill_propose",
    "routine_propose",
    "personal_todo",
    "todo_update",
];

/// Normalize an incoming/loaded level. Empty legacy values become `custom`.
pub fn normalize_level(raw: &str) -> String {
    let level = raw.trim();
    if level.is_empty() {
        CUSTOM.to_string()
    } else {
        level.to_string()
    }
}

fn readonly_preset_allowed(def: &ToolDef) -> bool {
    if def.mutating {
        return false;
    }
    if def.name.starts_with("browser_")
        || def.name.starts_with("web_")
        || tools::tool_category(&def.name) == "web"
    {
        return false;
    }
    if matches!(
        def.name.as_str(),
        "memory_search" | "memory_get" | "knowledge_search" | "knowledge_read"
    ) {
        return true;
    }
    tools::tool_category(&def.name) == "read"
}

fn allowed_for(level: &str, defs: &[ToolDef]) -> Vec<String> {
    defs.iter()
        .filter(|def| match level {
            READONLY => readonly_preset_allowed(def),
            STANDARD | WORKSPACE | FULL => true,
            _ => false,
        })
        .map(|def| def.name.clone())
        .collect()
}

fn auto_for(level: &str, defs: &[ToolDef]) -> Vec<String> {
    defs.iter()
        .filter(|def| {
            if !def.mutating {
                return false;
            }
            match level {
                WORKSPACE => WORKSPACE_AUTO.contains(&def.name.as_str()),
                FULL => true,
                _ => false,
            }
        })
        .map(|def| def.name.clone())
        .collect()
}

fn mcp_for(level: &str) -> &'static str {
    match level {
        READONLY => "never",
        STANDARD | WORKSPACE => "ask",
        FULL => "always",
        _ => "never",
    }
}

/// Validate the level and materialise a preset into `policy`.
/// `custom` (and the legacy empty string) leaves the lists untouched.
pub fn apply_preset(
    policy: &mut PolicySettings,
    level: &str,
    defs: &[ToolDef],
) -> Result<(), String> {
    let level = normalize_level(level);
    match level.as_str() {
        CUSTOM => {
            policy.security_preset = CUSTOM.to_string();
            if policy.mcp_permission.trim().is_empty() {
                policy.mcp_permission = "never".to_string();
            }
            Ok(())
        }
        READONLY | STANDARD | WORKSPACE | FULL => {
            policy.allowed_tools = allowed_for(&level, defs);
            policy.auto_approve_tools = auto_for(&level, defs);
            policy.category_permissions = HashMap::new();
            policy.mcp_permission = mcp_for(&level).to_string();
            policy.security_preset = level;
            Ok(())
        }
        other => Err(format!(
            "未知安全等级: {other}（可选 custom/readonly/standard/workspace/full）"
        )),
    }
}

/// Catalog sent to the launcher for the preset cards.
pub fn preset_catalog(defs: &[ToolDef]) -> Vec<Value> {
    let rows = [
        (
            READONLY,
            "只读",
            "仅本地只读：文件/笔记/记忆/知识/待办查询；不写文件、不执行命令、不联网、不操作桌面、不调用 MCP。",
            "低",
        ),
        (
            STANDARD,
            "标准（推荐）",
            "全部能力可见，读取自动执行；写文件、命令、浏览器/桌面操作、外发、MCP 等变更每次调用都需确认。",
            "中",
        ),
        (
            WORKSPACE,
            "工作区自动",
            "标准 + 工作区内文件/文档/笔记/记忆/待办等本地变更自动批准；命令、脚本、网络、桌面、外发、MCP 仍需确认。",
            "中高",
        ),
        (
            FULL,
            "完全访问（高风险）",
            "全部能力 + 变更自动批准（含命令、桌面、外发、MCP）；危险命令与敏感配置仍强制审批，沙箱/前台确认仍生效。",
            "高",
        ),
    ];
    rows.into_iter()
        .map(|(id, label, description, risk)| {
            let allowed = allowed_for(id, defs).len();
            let auto = auto_for(id, defs).len();
            json!({
                "id": id,
                "label": label,
                "description": description,
                "risk": risk,
                "allowedCount": allowed,
                "autoCount": auto,
                "mcpPermission": mcp_for(id),
                "recommended": id == STANDARD,
            })
        })
        .collect()
}

/// Bot/group overrides are an explicit exception layer, but unknown keys or
/// non-tool/category keys must not silently pile up.
pub fn validate_overrides(value: &Value, known_tools: &[&str]) -> Result<(), String> {
    let Some(map) = value.as_object() else {
        return Err("permissionOverrides 必须是 JSON 对象".into());
    };
    for (key, mode) in map {
        let mode = mode
            .as_str()
            .ok_or_else(|| format!("permissionOverrides.{key} 必须是 always/ask/never"))?;
        if !matches!(mode, "always" | "ask" | "never") {
            return Err(format!(
                "permissionOverrides.{key} 只能是 always/ask/never"
            ));
        }
        let is_category = matches!(
            key.as_str(),
            "read" | "write" | "command" | "web" | "computer" | "connector" | "send_out"
                | "config"
        );
        let is_known = known_tools.contains(&key.as_str()) || key.starts_with("mcp__");
        if !is_category && !is_known {
            return Err(format!("permissionOverrides 包含未知工具或分类: {key}"));
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn defs() -> Vec<ToolDef> {
        tools::build_tools()
    }

    #[test]
    fn preset_lists_are_subsets_and_mutating_only_auto_in_expected_levels() {
        let defs = defs();
        let mut readonly = PolicySettings::default();
        apply_preset(&mut readonly, READONLY, &defs).unwrap();
        assert!(readonly
            .allowed_tools
            .iter()
            .all(|name| !defs.iter().find(|d| &d.name == name).unwrap().mutating));
        assert!(readonly.auto_approve_tools.is_empty());
        assert_eq!(readonly.mcp_permission, "never");
        assert!(!readonly.allowed_tools.contains(&"run_command".into()));
        assert!(!readonly.allowed_tools.contains(&"screenshot".into()));
        assert!(!readonly.allowed_tools.contains(&"browser_snapshot".into()));
        assert!(!readonly.allowed_tools.contains(&"web_search".into()));

        let mut standard = PolicySettings::default();
        apply_preset(&mut standard, STANDARD, &defs).unwrap();
        assert_eq!(standard.allowed_tools.len(), defs.len());
        assert!(standard.auto_approve_tools.is_empty());
        assert_eq!(standard.mcp_permission, "ask");

        let mut workspace = PolicySettings::default();
        apply_preset(&mut workspace, WORKSPACE, &defs).unwrap();
        assert!(workspace.auto_approve_tools.contains(&"write_file".into()));
        assert!(workspace.auto_approve_tools.contains(&"memory_add".into()));
        assert!(!workspace.auto_approve_tools.contains(&"run_command".into()));
        assert!(!workspace.auto_approve_tools.contains(&"memory_remove".into()));
        assert!(!workspace.auto_approve_tools.contains(&"browser_click".into()));
        assert!(!workspace.auto_approve_tools.contains(&"send_to_bot".into()));
        assert!(workspace
            .auto_approve_tools
            .iter()
            .all(|name| standard.allowed_tools.contains(name)));
        assert_eq!(workspace.mcp_permission, "ask");

        let mut full = PolicySettings::default();
        apply_preset(&mut full, FULL, &defs).unwrap();
        let all_mutating: Vec<String> = defs
            .iter()
            .filter(|d| d.mutating)
            .map(|d| d.name.clone())
            .collect();
        assert_eq!(full.auto_approve_tools, all_mutating);
        assert_eq!(full.mcp_permission, "always");
    }

    #[test]
    fn manual_edits_are_custom_and_validation_rejects_bad_overrides() {
        let defs = defs();
        let mut policy = PolicySettings::default();
        assert!(apply_preset(&mut policy, "standard", &defs).is_ok());
        policy.allowed_tools.retain(|name| name != "run_command");
        policy.security_preset = CUSTOM.into();
        assert!(apply_preset(&mut policy, "", &defs).is_ok());
        assert_eq!(policy.security_preset, "custom");
        assert!(!policy.allowed_tools.contains(&"run_command".into()));
        assert!(apply_preset(&mut policy, "bogus", &defs).is_err());

        let known = ["run_command"];
        assert!(validate_overrides(&json!({"run_command": "never"}), &known).is_ok());
        assert!(validate_overrides(&json!({"write": "ask"}), &known).is_ok());
        assert!(validate_overrides(&json!({"mcp__srv__tool": "always"}), &known).is_ok());
        assert!(validate_overrides(&json!({"no_such": "never"}), &known).is_err());
        assert!(validate_overrides(&json!({"run_command": "maybe"}), &known).is_err());
        assert!(validate_overrides(&json!([]), &known).is_err());
    }

    #[test]
    fn catalog_counts_match_materialized_presets() {
        let defs = defs();
        let catalog = preset_catalog(&defs);
        assert_eq!(catalog.len(), 4);
        for entry in catalog {
            let id = entry["id"].as_str().unwrap();
            let mut policy = PolicySettings::default();
            apply_preset(&mut policy, id, &defs).unwrap();
            assert_eq!(entry["allowedCount"].as_u64().unwrap() as usize, policy.allowed_tools.len());
            assert_eq!(entry["autoCount"].as_u64().unwrap() as usize, policy.auto_approve_tools.len());
        }
    }
}
