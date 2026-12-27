#[derive(Clone, Copy)]
pub(crate) enum ButtonKind {
    Primary,
    Ghost,
    Danger,
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) struct SessionContextMenu {
    pub(crate) session_id: String,
    pub(crate) x: f32,
    pub(crate) y: f32,
    pub(crate) confirm_delete: bool,
}

pub(crate) const DEFAULT_FULL_WINDOW_W: f32 = 680.0;
pub(crate) const DEFAULT_FULL_WINDOW_H: f32 = 460.0;
pub(crate) const QUICK_WINDOW_W: f32 = 420.0;
pub(crate) const QUICK_WINDOW_H: f32 = 500.0;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum WindowMode {
    Full,
    Quick,
}

impl Default for WindowMode {
    fn default() -> Self {
        Self::Full
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ControlAction {
    ToggleQuick,
    ShowQuick,
    ShowFull,
    NewQuick,
    ShowSettings,
    ShowPet,
    HidePet,
    TogglePet,
    Hide,
    Quit,
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) struct ControlRequest {
    pub(crate) action: ControlAction,
    pub(crate) session_id: Option<String>,
}

#[derive(Clone, Debug, Default)]
pub(crate) struct LaunchOptions {
    pub(crate) mode: WindowMode,
    pub(crate) session_id: Option<String>,
    pub(crate) new_session: bool,
    pub(crate) show_settings: bool,
    pub(crate) resident: bool,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum HubTab {
    Bots,
    Agent,
    Models,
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
    pub(crate) fn all() -> [HubTab; 12] {
        [
            HubTab::Bots,
            HubTab::Agent,
            HubTab::Models,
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

    pub(crate) fn label(self) -> &'static str {
        match self {
            HubTab::Bots => "Bot",
            HubTab::Agent => "Agent",
            HubTab::Models => "模型",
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

    pub(crate) fn path(self) -> &'static str {
        match self {
            HubTab::Bots => "/api/bots",
            HubTab::Agent => "/api/agent-providers",
            HubTab::Models => "/api/agent-providers",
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

    pub(crate) fn list_key(self) -> &'static str {
        match self {
            HubTab::Bots => "bots",
            HubTab::Agent => "providers",
            HubTab::Models => "providers",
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

    pub(crate) fn fields(self) -> (&'static str, &'static str, &'static str, &'static str) {
        match self {
            HubTab::Bots => (
                "名称",
                "描述（可选）",
                "系统提示词（可选）",
                "模型（可选）",
            ),
            HubTab::Agent => ("", "", "", ""),
            HubTab::Models => ("", "", "", ""),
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

    pub(crate) fn placeholders(self) -> (&'static str, &'static str, &'static str, &'static str) {
        match self {
            HubTab::Bots => (
                "Bot 名称",
                "描述（可选）",
                "系统提示词（可选）",
                "",
            ),
            HubTab::Agent => ("", "", "", ""),
            HubTab::Models => ("", "", "", ""),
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
