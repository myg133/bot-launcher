use super::bots::{get_bot, get_group};
use super::common::merge_overrides;
use super::memories::{
    format_memory_line, list_knowledge, list_memories, project_memory_section_lines,
    search_memories,
};
use super::skills::get_skill;
use serde_json::{json, Value};
use sqlx::sqlite::SqlitePool;
use std::path::{Path, PathBuf};

#[derive(Clone, Debug)]
pub struct PromptSession {
    pub id: String,
    pub title: String,
    pub bot_id: Option<String>,
    pub group_id: Option<String>,
    pub kind: String,
    pub workdir: Option<String>,
}

#[derive(Clone, Debug)]
pub struct PromptBuild {
    pub instruction: String,
    pub bot_id: Option<String>,
    pub engine: Option<String>,
    pub model_id: Option<String>,
    pub permission_overrides: Value,
    pub workdir: PathBuf,
}

pub async fn build_prompt(
    pool: &SqlitePool,
    session: &PromptSession,
    user_text: &str,
    data_dir: &Path,
) -> Result<PromptBuild, sqlx::Error> {
    let workdir = match session.workdir.as_deref().filter(|s| !s.trim().is_empty()) {
        Some(path) => PathBuf::from(path),
        None => data_dir.join("workspaces").join(&session.id),
    };
    let _ = tokio::fs::create_dir_all(&workdir).await;

    let group = match session.group_id.as_deref() {
        Some(id) if !id.is_empty() => get_group(pool, id).await?,
        _ => None,
    };
    let effective_bot_id = group
        .as_ref()
        .and_then(|g| g.coordinator_bot_id.clone().or_else(|| g.member_ids.first().cloned()))
        .or_else(|| session.bot_id.clone())
        .unwrap_or_else(|| "pi".to_string());
    let bot = get_bot(pool, &effective_bot_id)
        .await?
        .or(get_bot(pool, "pi").await?);

    let mut permission_overrides = json!({});
    let mut assigned_skills: Vec<String> = Vec::new();
    if let Some(group) = &group {
        permission_overrides = merge_overrides(&permission_overrides, &group.permission_overrides);
        assigned_skills = group.skills.clone();
    }
    if let Some(bot) = &bot {
        permission_overrides = merge_overrides(&permission_overrides, &bot.permission_overrides);
        if assigned_skills.is_empty() {
            assigned_skills = bot.skills.clone();
        }
    }

    let mut sections: Vec<String> = Vec::new();
    let bot_name = bot.as_ref().map(|b| b.name.clone()).unwrap_or_else(|| "Bot".into());
    sections.push(format!("你是 Bot Launcher 的本地 Bot「{bot_name}」。"));
    if let Some(bot) = &bot {
        if !bot.system_prompt.trim().is_empty() {
            sections.push(bot.system_prompt.clone());
        }
    }
    sections.push(
        "## 执行原则\n\
         - 以用户本轮明确指定的目标、路径和范围为准；用户说明目标不在当前工作目录时，直接操作用户指定的位置，不要先探索当前项目、当前工作目录或无关目录。\n\
         - 先做最小必要的检查，再执行任务；避免无目的的全盘 find/grep、遍历无关目录或重复验证。\n\
         - 只调用完成任务所需的最少工具；命令应简洁、直接针对目标，避免冗长的探索链。\n\
         - 涉及修改、删除或长耗时操作时，按策略请求批准；长耗时任务优先说明预期耗时或使用后台命令。"
            .to_string(),
    );
    if let Some(group) = &group {
        let mut roster = Vec::new();
        for member_id in &group.member_ids {
            if let Some(member) = get_bot(pool, member_id).await? {
                roster.push(format!("- {}（{}）：{}", member.name, member.id, member.description));
            }
        }
        sections.push(format!(
            "## 群聊协作\n- 群名: {}\n- 统筹者: {}\n- 成员:\n{}\n- 群公告: {}",
            group.name,
            group.coordinator_bot_id.clone().unwrap_or_else(|| bot_name.clone()),
            if roster.is_empty() { "- （暂无成员）".to_string() } else { roster.join("\n") },
            group.announcement
        ));
    }
    sections.push(format!(
        "## 当前会话\n- 标题: {}\n- 类型: {}\n- 默认工作目录（用户明确指定其他路径时以用户指定路径为准）: {}",
        session.title,
        session.kind,
        workdir.display()
    ));

    if !assigned_skills.is_empty() {
        let mut skill_sections = Vec::new();
        for name_or_id in assigned_skills {
            if let Some(skill) = get_skill(pool, &name_or_id).await? {
                if !skill.enabled {
                    continue;
                }
                let content: String = skill.content.chars().take(6000).collect();
                skill_sections.push(format!(
                    "### {}\n{}\n{}",
                    skill.name, skill.description, content
                ));
            }
        }
        if !skill_sections.is_empty() {
            sections.push(format!(
                "## 已启用的技能（按需使用）\n{}",
                skill_sections.join("\n\n")
            ));
        }
    }

    let scope_owner = if let Some(group) = &group {
        ("group", Some(group.id.clone()))
    } else {
        ("bot", Some(effective_bot_id.clone()))
    };
    let memories = search_memories(pool, "", Some(scope_owner.0), scope_owner.1.as_deref(), 30).await?;
    if !memories.is_empty() {
        let lines: Vec<String> = memories
            .iter()
            .map(|m| {
                let mut line = format!("- [{}] {}", m.category, m.text);
                if !m.why.trim().is_empty() {
                    line.push_str(&format!("（原因：{}）", m.why));
                }
                if !m.how.trim().is_empty() {
                    line.push_str(&format!("（做法：{}）", m.how));
                }
                line
            })
            .collect();
        sections.push(format!("## 长期记忆\n{}", lines.join("\n")));
    }

    let project_lines = match project_memory_section_lines(&workdir) {
        Some(lines) => lines,
        None => {
            let project_owner = workdir.to_string_lossy().to_string();
            list_memories(pool, Some("project"), Some(&project_owner), None, false)
                .await?
                .into_iter()
                .map(|memory| format!("- {}", format_memory_line(&memory)))
                .collect()
        }
    };
    if !project_lines.is_empty() {
        sections.push(format!(
            "## 项目记忆（AGENTS.md / project scope）\n{}",
            project_lines.join("\n")
        ));
    }

    let knowledge = list_knowledge(pool, Some(scope_owner.0), scope_owner.1.as_deref(), None).await?;
    if !knowledge.is_empty() {
        let titles: Vec<String> = knowledge
            .iter()
            .take(20)
            .map(|item| format!("- {} ({})", item.title, item.id))
            .collect();
        sections.push(format!(
            "## 知识库（可用 knowledge_search / knowledge_read 查阅）\n{}",
            titles.join("\n")
        ));
    }

    sections.push(format!(
        "## 输出协议\n\
         你必须只输出一个 JSON 对象作为最终答复，且必须符合 outputSchema：\
         给用户的文字放在 text 字段中，不要用 Markdown 代码围栏。\n\n\
         用户消息：\n{user_text}"
    ));

    Ok(PromptBuild {
        instruction: sections.join("\n\n"),
        bot_id: bot.as_ref().map(|b| b.id.clone()),
        engine: bot.as_ref().and_then(|b| b.engine.clone()),
        model_id: bot.as_ref().and_then(|b| b.model_id.clone()),
        permission_overrides,
        workdir,
    })
}

pub async fn permission_overrides(
    pool: &SqlitePool,
    bot_id: Option<&str>,
    group_id: Option<&str>,
) -> Result<Value, sqlx::Error> {
    let mut merged = json!({});
    if let Some(group_id) = group_id {
        if let Some(group) = get_group(pool, group_id).await? {
            merged = merge_overrides(&merged, &group.permission_overrides);
        }
    }
    if let Some(bot_id) = bot_id {
        if let Some(bot) = get_bot(pool, bot_id).await? {
            merged = merge_overrides(&merged, &bot.permission_overrides);
        }
    }
    Ok(merged)
}
