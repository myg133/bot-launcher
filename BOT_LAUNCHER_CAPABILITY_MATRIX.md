# BotLauncher 能力对齐矩阵

对照对象：早期参考实现（AppImage 0.3.0；剥离 app.asar 后检查 `out/main`、`out/renderer`、`out/builtin`）。
目标：UI 呈现可不同，底层能力全部覆盖。状态标记：`[x]` 本仓库已实现并验证；`[~]` 进行中/基础版；`[ ]` 待实现。

> 2026-12-20 收口：在保持“单机、仅回环、`agent_sidecar` 只读”边界下，除 CUA（电脑操控）行仍标注的部分高级子项外，其余能力行已实现；CUA 已补齐应用列表、窗口/区域截图与截图新鲜度、拖拽/组合键、应用规则、运行级停止/暂停/继续/急停全部、前台确认、单前台锁、用户活动/锁屏自动等待、Linux AT-SPI 无障碍元素树与元素级动作、`ask_user` 提问/人工接管、步骤证据与 UI 控制条/确认卡/问题卡/步骤列表，仍未覆盖项见第 3 节 CUA 行。Phase 10 多系统适配已完成 Linux/macOS/Windows 平台抽象、跨系统沙箱/PTY、桌面适配器协议与 launcher/脚本适配（真实 macOS/Windows 主机原生验证待进行，跨平台与远程类能力由纯函数/本地适配器/桩测试覆盖，见 `ROADMAP.md`、`e2e/test_platformd.py`）。

## 1. Bot / 角色 / 群组

| 能力 | 参考实现证据 | 本仓库状态 |
|---|---|---|
| 多个 Bot（名字、简介、头像、类别 text/image、系统提示词、模型、思考档位、快捷键提示） | `BotsRepo` / `TeamService` / `team.json` | `[x]` bots 表 + CRUD API + UI 创建/删除/对话入口；名称/描述/类别/系统提示词/模型/引擎/思考档位/头像色/快捷提示/权限/技能；支持编辑与角色模板 |
| 内置角色库与角色模板 | `out/builtin/roles/*`（17 个角色） | `[x]` `/api/bot-roles` 内置 17 个角色模板，`/api/bots/from-role` 一键创建 Bot |
| 群聊/团队（成员、统筹者、群公告、独立技能与权限） | `GroupsRepo` / `GroupService` / `out/builtin/groups` | `[x]` groups 表 + CRUD API + UI + 成员/统筹者/群公告/技能/权限覆盖 + 群提示词注入 + 群会话创建 |
| 群协作计划/任务分派/成员并行 | `GroupExecutionService` / `GroupPlan*` / `GroupWorkflow*` | `[x]` `group_plans`/`group_tasks` + 依赖、并行派发、暂停/恢复、状态监控 + `group_plan` / `group_plan_status` / `group_pause` 工具与 API |
| Bot 间联系（`ask_bot`/`send_to_bot`/`read_bot_chats`，首次授权） | `BotContactsRepo` / `BotDelegations` | `[x]` `bot_contacts` 首次授权（request/approve/reject）+ `bot_messages` + `ask_bot` / `send_to_bot` / `read_bot_chats` |
| 子任务/后台任务（`task_spawn/status/message/cancel`、`assign_task`、`todo_*`） | `TaskService` / `TaskRepo` | `[x]` `tasks` + `task_spawn`/`task_status`/`task_message`/`task_cancel`/`assign_task` + 后台命令任务 + todos |

## 2. 模型 / 凭据 / 预算

| 能力 | 参考实现证据 | 本仓库状态 |
|---|---|---|
| 多 provider / 模型目录 / 默认模型 / 按 Bot 模型 | `ModelSettings` / `ProviderStore` / `Catalog` | `[x]` providers CRUD、`/api/models` 模型目录、`runtime.providerId`/默认模型、Bot `modelId`/`engine` 覆盖；dispatch 时解析 baseUrl/价格并通过本地代理令牌下发；功能中心 Agent 标签提供 Provider 预设添加/设为默认/启停/删除/更新 API Key 与总览 `/api/agent-providers` |
| API Key 系统密钥环、不回显 | `@napi-rs/keyring` / `SecretStore` | `[x]` AES-256-GCM 本地加密密钥库（`dataDir/secrets.vault` + 0600 `secrets.key`，环境变量 `BOT_LAUNCHER_VAULT_KEY` 可覆盖）+ 环境变量解析 + `/api/secrets` 掩码/更新 API + provider `tokenEnv`；真实 Key 不下发 sidecar，每轮签发随机代理令牌/随机模型别名，运行结束/取消或新 attempt 轮换作废 |
| 图片模型/视频模型/ComfyUI 工作流 | `Image*` / `VideoService` / `image_generation` | `[x]` `image_generation` / `video_generation` + ComfyUI `comfyui_workflow`（提交 `/prompt`、轮询 `/history`、下载 `/view` 保存工作区）+ `media_jobs` 异步任务 + `media_job_status`/API |
| 用量/费用/预算 | `BudgetService` / `Usage` / `RequestAccounting` | `[x]` `usage_records` 记账、provider/运行时价格、`/api/usage` + `usage_query`、`runtime.maxCostMicros` 会话预算拦截、UI usage 展示 |

## 3. 工具与执行（参考实现内核工具表）

| 能力 | 参考实现工具名 | 本仓库状态 |
|---|---|---|
| 文件读写与编辑 | `read_file` `write_file` `edit_file` `apply_patch` `trash_file` `list_dir` `find_files` `search_text` | `[x]` 全部工具 + 工作区/额外工作位置路径限制 + 写锁检查 |
| 命令执行/后台作业/交互输入 | `run_command` `background_command` `write_stdin` `background_*` | `[x]` `run_command`（PTY）+ 后台 `background_command`/`write_stdin`/`background_status`/`background_list`/`background_kill` + bwrap 沙箱 + `background_recover` + `background.recoverOnStart` 启动自动恢复 |
| 代码导航/符号/索引 | `code_map` `code_navigate` `code_outline` `code_symbols` | `[x]` 工作区源码扫描与符号索引、定义/引用导航 |
| 网页搜索与抓取 | `web_search` `web_fetch` `browser_request` | `[x]` `web_search`/`web_fetch`/`browser_request` + 域名白名单 + 私网/策略审批 |
| 浏览器自动化（Bot 浏览器/用户浏览器扩展/登录态/截图/上传） | `browser_*`（30+ 工具） | `[x]` 无头 Chromium CDP：open/navigate/back/snapshot/click/type/screenshot/tabs/wait/close + upload/download/cookies/new_tab/switch_tab + 持久化 profile/登录态 + `BOT_LAUNCHER_BROWSER_EXTENSION` 本地扩展加载 |
| 电脑操控（截图、鼠标键盘、应用、UI 树、授权） | `screenshot` `keys` `pointer` `ui_tree` `ui_action` `open_app` `open_file` `list_apps` `ask_user` + CUA 控制面 | `[~]` 已实现 Linux X11/AT-SPI/适配器/桩：`list_apps`、窗口/app/区域截图 + `screenshotId`/`origin`/新鲜度、拖拽/双击/右键/组合键、`ui_tree` 窗口元数据 + AT-SPI 元素树（role/name/value/secure/actions/bounds/depth/parent，`window_id/title/app/filter/max_nodes/depth`）、`ui_action` 窗口动作与元素动作（press/setValue/focus/select/scrollTo/showMenu/menu/batch 失败即停）、`keys` element_id 聚焦与密码框拒绝、`open_file` 拒绝程序/脚本/目录；运行级 control/pause（阻塞后续 CUA 工具等待 continue）/resume/stop/foreground preauth、前台确认 allow/allow_run/allow_app（run 内按 appId 免确认）/skip、隐藏/最小化/其他工作区窗口失败自动 handoff（`WINDOW_TARGET_HIDDEN`，continue 重试/skip 返回 `COMPUTER_HANDOFF_SKIPPED`/stop 取消）、单前台锁跨 run 串行、X11 XScreenSaver 用户活动/锁屏自动等待（`activityState`）、`emergency-stop` 急停全部；`ask_user` 阻塞式提问与人工接管（选项/文本/continue/skip，`userQuestion`/resolve API/UI 卡片）；应用 blocked/allowed 规则与脱敏 `computer_steps`。UI 控制条（等待前台确认、问题/人工接管卡、暂停/继续、停止、急停全部）与步骤列表。仍未对齐参考实现的 CUA：模型工具结果无法直接返回图像（sidecar MCP 桥工具结果为纯文本；已提供 `screen_detect` 本地适配器，已接入并实测 YOLOv8n/YOLO11n COCO、RF-DETR nano int8、OmniParser icon_detect、PP-OCRv4 mobile 检测+识别（含 YOLO+OCR 合并），支持 `once`/持久 `worker` 模式与模型元数据；设置开关/安装 API/UI 支持 <500MiB 模型下载安装并自动配置 detector，icon_caption（1.03GiB+）与 grounding VLM 超过 500MiB 阈值跳过；输入图片可经会话附件 + `StepSpec.attachments`/`attachment_args` 传给视觉引擎）、部分元素动作未逐一 E2E、真实 macOS/Windows 无障碍需适配器；应用规则管理 UI 与截图自动清理已补齐 |
| Office 文档（docx/xlsx/pptx/pdf 读写/编辑/转换/渲染/模板/校验） | `office_*`（12 工具） | `[x]` DOCX/XLSX/PPTX 读取/创建/编辑/校验/转换 + PDF 读取（poppler）+ `office_template` 模板替换 + `office_render_check` + `office_to_pdf` 内置 PDF 生成 |
| 技能与记忆/知识 | `skill_*` `memory_*` `knowledge_*` | `[x]` skills/memory/knowledge 完整 API/工具/UI + 语义检索/关系图/冲突/合并/项目同步 |
| 待办与例行任务 | `personal_todo` `todo_list` `todo_update` `todo_pause` `routine_propose` `routine_query` | `[x]` todos + routines（含时区、预授权、通知、运行记录）+ 自动检查 |
| 日历/通讯录/应用连接器 | `calendar_*` `contacts_*` `connector_*` `plugin_*` | `[x]` 日历/通讯录 CRUD API+工具、通用 HTTP connector CRUD+`connector_call`、插件包安装/启停/卸载 |
| 多 Bot 协作 | `ask_bot` `group_plan` `group_pause` `assign_task` | `[x]` ask_bot/send_to_bot、group_plan/pause/status、task_spawn/assign_task、群任务并行 |

## 4. 记忆 / 知识 / 技能

| 能力 | 参考实现证据 | 本仓库状态 |
|---|---|---|
| 长期记忆分类（about_you/work/how_to）、群/项目/全局作用域、增删改查搜索 | `memory_add/update/remove/search/get` / `MemoryService` | `[x]` 记忆表、CRUD API、工具、提示注入、UI；project scope 同步 `AGENTS.md` 并支持反向同步 |
| 自动记忆提取/整理/冲突处理/语义搜索/本地 embedding | `MemoryWorker` / `MemoryDream` | `[x]` 规则/命令适配器提炼（`BOT_LAUNCHER_MEMORY_EXTRACT_COMMAND`）、本地 64 维 embedding 语义搜索、冲突检测与合并、关系图 `memory_relations`、`memory_link`/`memory_merge`/`memory_extract` |
| 知识库（搜索/读取/创建） | `knowledge_*` / `KnowledgeService` | `[x]` 知识表、CRUD API、搜索工具、UI |
| 技能（SKILL.md + 附带文件/脚本、导入/更新/启停/按 Bot 分配、技能试跑、安装运行环境） | `SkillService` / `SkillsRepo` / `out/builtin/**/SKILL.md` | `[x]` `skill_files` 文件包、`/api/skills/import-package`、files API、`entrypoint` 沙箱 `skill_run`、按 Bot 分配（`assign`） |
| 技能提案（Bot 主动把做法存成技能，需用户确认） | `skill_propose` / `SkillProposalsRepo` | `[x]` `skill_propose` 待确认表 + UI 确认/忽略 |

## 5. 例行任务 / 调度

| 能力 | 参考实现证据 | 本仓库状态 |
|---|---|---|
| Cron/定时例行任务、时区、暂停/恢复、立即运行 | `RoutineService` / `RoutineScheduler` / `CronInputError` | `[x]` 5 字段 cron + local/UTC/Asia/Shanghai 时区、CRUD/运行历史 API、暂停/恢复/立即运行、UI |
| 例行任务预授权、审批/拒绝、失败通知、按群/Bot 归属 | `RoutinePreauthRepo` / `RoutineRunsRepo` / `RoutineWebhookServer` | `[x]` `preauthTools` 预授权工具、工具审批/拒绝门控、`notifyUrl` 回环完成/失败通知、Bot/群归属、`routine_runs` 状态更新 |
| 主动助理/工作位置/定时检查 | `AutoCheckService` / `BotAutoCheckRepo` | `[x]` `auto_checks` CRUD/手动运行/定时调度器 + `auto_check_list` 工具 + 周期执行记录 |

## 6. 工作区 / 文件 / 权限 / 审批 / 沙箱

| 能力 | 参考实现证据 | 本仓库状态 |
|---|---|---|
| 话题工作文件夹、多工作位置、工作区文件共享与写锁 | `WorkplaceService` / `WorkLocations` / `FolderWriteLocks` | `[x]` session.workdir + `work_locations` 多工作位置 + `folder_locks` 写锁 + 路径解析/写入锁检查 + API/工具 + UI 头部显示 |
| 工具权限矩阵（read/write/command/web/computer/connector/send_out；always/ask/never；按 Bot/群覆盖） | `PermissionsRepo` / `PolicyService` / `permissionOverrides` | `[x]` 全局 allowed/autoApprove + `categoryPermissions` + Bot/群 `permissionOverrides`（工具或类别 always/ask/never）+ 待审批队列/授权/审计 + UI 审批卡与记录标签 |
| 审批卡、记住选择、拒绝/重试、危险命令/私网/上传/发送审批 | `ApprovalsService` / `ApprovalCards` / `CommandConsents` | `[x]` `APPROVAL_REQUIRED` 队列、once/session/bot/global/拒绝、拒绝后 `TOOL_DENIED`、取消过期、授权撤销、审计与审批后自动续跑；危险命令强制审批、域名白名单、私网/上传/发送受工具审批门控 |
| 沙箱执行（Linux bwrap/沙箱、Windows 沙箱、Python/JS 运行环境） | `sandbox-host` / `@anthropic-ai/sandbox-runtime` / `Sandbox*` | `[x]` `sandbox.mode=off/auto/bwrap/seatbelt/adapter`；Linux bubblewrap（只读根 + 可写 workdir + 独立 `/tmp`/PID + `network` 开关 + `allowedDomains` HTTP 白名单 + `BOT_LAUNCHER_BWRAP_CMD`）；macOS seatbelt profile / 适配器优先；Windows cmd/PowerShell/适配器；通用 `BOT_LAUNCHER_SANDBOX_ADAPTER_CMD` JSON 协议与 `SANDBOX_ADAPTER_FAILED`；`python_run`/`js_run` 与跨平台运行时探测；适配器 PTY（`BOT_LAUNCHER_PTY_WRAPPER`）与 `sandbox_adapters` 当前平台/原生能力摘要 |
| 文件附件与提取（PDF/Office/图片/文本） | `AttachmentService` / `AttachmentsRepo` | `[x]` `attachments` 表 + base64 上传/列表/读取/删除 API + 文本/图片尺寸/PDF/Office 文本提取 + `attachment_store`/`attachments_list`/`attachment_read` 工具 |

## 7. 连接 / 插件 / MCP / 渠道

| 能力 | 参考实现证据 | 本仓库状态 |
|---|---|---|
| 插件包（.claude-plugin/plugin.json + .mcp.json + skills）、安装/启用/卸载/更新 | `PluginRegistry` / `PluginRuntime` / `plugin_*` | `[x]` 本地插件目录/内联包解析 `.claude-plugin/plugin.json` + `.mcp.json` + `skills/*`，安装/更新/启停/卸载并联动 MCP server 与 skill 资源 |
| MCP stdio/remote 工具发现与调用、沙箱开关 | `mcp_stdio` / `mcp_remote` / `Mcp*` | `[x]` stdio + remote HTTP JSON-RPC 客户端、`mcp_servers` CRUD（transport/url/sandbox）、`tools/list`/`tools/call`、`mcp__*` 注入、sidecar `tool_bridge=mcp`、SSE 交付 |
| 内置连接器（日历/通讯录/抖音/生图灵感等） | `ConnectorService` / `plugin-*-server.js` | `[x]` 日历/通讯录 CRUD + 通用 HTTP 连接器注册/校验/调用（`connector_call`），第三方连接器通过本地 HTTP 适配器/桩验证 |
| 渠道接入（飞书/企微/Slack/微信等账号与回复路由） | `ChannelsService` / `ChannelAdapterRegistry` / `Channel*` | `[x]` webhook + feishu/wecom/slack/wechat 原生入站挑战/消息解析/出站 payload 适配（本地 HTTP 桩测试）、Bearer 密钥仅存 SHA-256、`replyUrl` 路由、UI 管理 |

## 8. 远程 / 多端 / 外部 Agent / 可视化

| 能力 | 参考实现证据 | 本仓库状态 |
|---|---|---|
| 手机配对、电脑远程控制、离线手机使用模型 | `RemoteService` / `PairingManager` / `PhoneControlService` | `[x]` 本地回环配对码/一次性 token、会话/运行/取消远程命令 API、`remote_status` 工具与模拟手机客户端测试；保持单机仅回环，不暴露公网 |
| ACP 客户端/服务端、外部 Agent（Claude Code/Codex 等）接入与切换 | `AcpConnection` / `ExternalAgentsService` / `out/main/acp-entry*` | `[x]` ACP 客户端（stdio JSON-RPC 行协议 + 权限请求桥接 + 本地 mock agent 测试）与 ACP 服务端 `/api/acp`（initialize/session/new/session/prompt）+ `external_agents`/`acp_sessions` + `acp_status`；功能中心 Agent 标签展示外部 Agent 列表、10 个预设命令检测与一键添加/自定义添加/删除 |
| 聊天搜索、历史/导入导出、脱敏日志导出 | `ChatSearchIndex` / `Import*` / `export-logs` | `[x]` `/api/chat/search`、会话 JSON 导出/导入、`/api/export/logs?redact=true` 递归脱敏、`chat_search` 工具 |
| 桌面灵动岛/托盘/浮层/主题/多语言（UI 呈现） | `live-island` / renderer i18n | `[x]` Launcher 浮窗已实现；设置面板支持 sandbox mode/network 读取更新并保留高级字段；功能中心十一标签与审批卡 |

## 覆盖原则

1. 同一份数据模型与工具名尽量对齐参考实现（`memory_add`、`read_file`、`run_command`、`routine_query` 等），方便 prompt、技能和未来导入。
2. 平台侧能力（DB/API/工具/调度）先于 UI 呈现；UI 通过功能中心暴露管理入口。
3. 任何外部网络/命令/写操作都经过统一权限判断（allowed/autoApprove/权限覆盖/类别策略/审批），并与现有回调协议兼容。
4. 跨平台与远程能力严格保持单机回环边界，通过本地适配器或桩测试验证。
