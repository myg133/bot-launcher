# Bot Launcher（agent-launcher）

面向 i3wm / XFCE / X11 的低内存本地 AI launcher：按一个快捷键唤出轻量浮窗，直接对话并把任务交给本机 agent 执行。界面和后台均使用编译型语言 Rust，不使用 Python 写产品 UI。`agent_sidecar` 源码保持不动，只把它的契约当作唯一真值。

## 1. 目标与边界

- 常驻后台尽量省内存；UI 由热键按需显示/隐藏。
- 支持会话列表、新建、重命名、删除（带二次确认）、发送消息、多行输入、流式聊天回答、可折叠思考过程、工具调用独立块、结构化输出/错误/用量展示、取消运行；对话区按 chat 逻辑显示（用户/助手消息内依次展示可折叠思考过程、工具调用块和回答）；独立「任务」视图入口位于左侧会话列表上方，任务归属当前选中会话并动态展示该会话派发的子任务（`tasks.parent_session_id`）、群计划（`group_plans.session_id`）、工作流计划、审批卡与本轮附加信息。
- 支持配置面板：模型/引擎、Provider 选择、运行预算、心跳/租约、工具白名单与自动批准、类别权限、沙箱模式/网络、UI 热键与尺寸。
- 支持快捷对话气泡与可选桌宠交互：`bot-launcher-ui` 单进程复用 worker/会话状态，通过本地 Unix 控制 socket 在完整窗口（默认 680×460）与快捷气泡（宽度固定 420、高度由 `ui.quickHeight` 调节，默认 500，无侧栏/无会话标题）间切换；桌宠由 `ui.petEnabled` 控制（默认开启，可随时关闭/重新打开）；单击桌宠或按热键呼出快捷气泡，双击桌宠或点「展开」进入完整窗口；气泡仅展示最近一轮消息/流式回答/错误与紧凑审批、提问/电脑控制卡，`Enter` 发送、`Shift+Enter` 换行，`Esc`/失焦收起并保留草稿，活动 run 可取消；右键桌宠菜单提供新对话/完整窗口/设置/关闭桌宠。
- 支持功能中心：Bot/Agent/群聊/技能/记忆/知识库/例行任务/MCP/渠道的查看、创建、删除、启停、运行与技能提案确认；Agent 标签管理本地引擎能力（当前默认/设为默认/刷新）、模型 Provider、本地加密 API 密钥（支持更新）与外部 ACP Agent Provider 预设；Bot 创建可选择引擎（默认跟随平台引擎）；记录/授权/审计/记忆提案管理。
- 支持多步工作流编排：会话可携带 `workflow` 步骤定义，平台在 `step_completed` 返回 `next`/`retry` 并维护 `stepRunId`、重试次数与步骤产出；`platformd` 重启时对未取消且未超恢复上限的活动 workflow run 自动以新 `attemptId`/`stepRunId` 从当前步骤续跑（保留已完成 `step_outputs_json`，最多 3 次）；工作流在会话 `workdir/.bot-launcher/` 维护 `plan.json`/`state.json`/`PLAN.md`，步骤完成后写入压缩摘要（单步 500 字、预览 1200 字、注入总预算 3000 字）并在后续步骤按阶段注入；会话详情返回 `workflowGraph`（步骤链节点/边/层与 pending/running/completed/failed/cancelled/waiting_approval 状态、approvalRequired）并在 launcher 聊天区展示工作流依赖图；无 workflow 时保持默认单步 chat。
- 支持任务级策略与人工审批节点：创建会话可传 `taskPolicy`（`maxSteps`/`maxBudgetSeconds`/`maxCostMicros`/`requireApprovalSteps`/`approvalPrompt`），deadline、预算与费用上限在恢复/租约重试间保留，`maxSteps` 超限返回 `TASK_MAX_STEPS_EXCEEDED`；`requireApprovalSteps` 可让首步在派发前暂停或后续步骤返回 `step_action=suspend`，批准后以新 attempt 恢复并写审计，拒绝返回 `STEP_APPROVAL_DENIED`。
- 支持幂等派发与自动恢复：`dispatch /v1/runs` 对不可达/5xx/429 有界重试 4 次并复用同一 `attemptId`+请求体（200/500/1000ms 退避，429 尊重 Retry-After），状态更新按 `attemptId` 条件收敛；派发期间取消在 sidecar 受理后补发取消并本地收敛；租约过期且未取消、未超共享 `resume_count` 上限时自动换新 `attemptId`/`stepRunId` 重派；`SESSION_HISTORY_UNAVAILABLE` 会清除该会话旧 `agent_session_id` 绑定并以全新上下文重试。
- 支持权限矩阵与安全：全局 allowed/autoApprove + `categoryPermissions`（read/write/command/web/computer/connector/send_out）+ Bot/群 `permissionOverrides`（工具或类别 `always/ask/never`）；危险命令强制审批、域名白名单、审批/授权/审计/自动续跑；电脑操作支持 Linux AT-SPI 无障碍元素树与元素级动作（press/setValue/focus/select/scrollTo/showMenu/menu/batch）、前台操作非阻塞审批（`foreground:<tool>`，工具审批卡支持 `允许一次/本会话允许/拒绝`，批准后自动续跑重试原工具；`/api/runs/{id}/computer/foreground` 仍支持本运行 `allow_run`，旧 `/api/computer/confirmations` 保留兼容）、目标窗口被最小化/隐藏/在其他工作区时自动弹出人工接管卡（`WINDOW_TARGET_HIDDEN`，恢复窗口后 continue 自动重试，跳过返回 `COMPUTER_HANDOFF_SKIPPED`，stop 取消 pending handoff）、单前台锁串行化、用户活动/锁屏自动等待（X11 XScreenSaver 空闲时间 + 锁屏状态，`activityState=activity|locked`）、暂停/继续（`paused` 阻塞后续电脑工具直到继续）、按运行停止（`COMPUTER_STOPPED`）、急停全部、应用阻止/允许名单（`COMPUTER_APP_BLOCKED`）、截图窗口/区域圈定与 `screenshotId` 新鲜度/坐标校验、电脑步骤证据日志（密钥输入/元素 value 脱敏）；工具 `ask_user` 支持阻塞式用户提问与人工接管（handoff：登录/验证码/扫码，用户继续/跳过/文本回答）。
- 支持多 Bot 协作：内置 17 角色模板（功能区 Bot 标签可直接点选模板、预览并一键创建 Bot）、群协作计划（`group_plan` 工具自动启动，依赖并行/失败级联/产物注入/共享会话工作区，暂停/恢复、`maxConcurrent` 并发上限、显式 `timeoutSeconds`/`deadlineAt`（到期标记 `PLAN_TIMEOUT`、取消活动任务并通知计划会话，重试重置截止时间）、取消/重试与重启恢复 monitor；终态汇总结果回传计划会话；计划视图与协作总览返回 `dependencyGraph`（nodes/edges/layers/hasCycle/hasMissingDependencies，支持前向依赖解析与循环/缺失检测））、Bot 联系人首次授权与 `ask_bot`/`send_to_bot`/`read_bot_chats`（`ask_bot` 目标 Bot 终态会将结果回填为 bot_messages 回复供 `read_bot_chats` 读取，并通知/唤醒父会话；空闲父会话自动携带结果发起新 run，活动父会话追加可见通知）、子任务 `task_*`/`assign_task`（重启恢复 monitor，终态结果回传父会话）；功能中心新增“协作”标签展示群计划、子任务、Bot 联系人授权（允许/拒绝）与通讯录，并提供运行/继续/取消/重试操作。
- 支持模型与凭据：providers/模型目录、本地加密密钥库（`dataDir/secrets.vault` + 0600 `secrets.key`，不落明文、不回显、不写日志）+ 环境变量解析、usage/费用记账、`maxCostMicros` 预算拦截、ComfyUI 工作流与异步媒体任务；模型调用经 platformd `/model-proxy` 转发，sidecar 只拿随机代理令牌、代理地址与随机模型别名，真实 Key/上游 Base URL/真实模型 ID 只在 platformd 内部使用；每轮 run 签发新令牌，运行终端/取消/新 attempt 作废，任务存活期间不失效；功能中心 Agent 标签展示 sidecar 本地引擎（可用性/版本/source/parser/modelSource/能力、当前默认、设为默认、刷新引擎），并支持模型 Provider 预设添加/设默认/启停/删除、API Key 创建/更新/清除、外部 ACP Agent 预设检测/添加/删除。
- 支持 sidecar 引擎能力与 profile 发现：`GET /api/engines` 代理 sidecar `/v1/capabilities`（含 `engines[].available/version/unavailableReason/parser/modelSource/source/executable/supportsAttachments/supportsMcp`、`protocolVersions`、`limits` 含附件上限、`deliveryModes`、`authRequired`），`POST /api/engines/refresh` 代理 `/v1/admin/engines/refresh` 重新探测并刷新已配置/自动发现引擎（`discover_engines` profile：pi/omp/mcode 等）；sidecar bearer token 自动透传，不可达/错误映射为 502；设置页动态渲染可用引擎、支持 source/能力元数据展示并可点击「刷新引擎」。
- 支持完整工具面：文件/`apply_patch`、代码导航、命令/后台任务/PTY/沙箱/作业恢复、网页/浏览器增强、Linux X11 原生与 Wayland/macOS/Windows 桌面适配器、Office 模板/渲染检查/PDF 生成、附件提取、记忆语义检索/关系/合并、技能包、日历/通讯录/连接器、插件包、MCP stdio/remote、渠道原生适配、本地回环远程配对与 ACP 客户端/服务端、聊天搜索/导入导出/脱敏日志。
- 支持项目记忆与记忆提议：`scope=project` 与工作目录 `AGENTS.md` 双向同步并注入提示词；用户消息中的明确偏好/做法自动生成待确认记忆提案。
- 单机、仅回环监听（配置加载强制校验），管理 API 可选 `apiToken`；真实模型 API Key 加密保存在 `dataDir/secrets.vault`（主密钥 `secrets.key` 权限 0600），只在 platformd 内部解密使用，不写日志；跨进程仅下发短期随机模型代理令牌（sidecar 与 launcher 不同机时也只拿到代理地址与令牌）。
- `~/Projects/agent_sidecar` 只读参考：不改源码，不手抄契约类型，platformd 直接依赖其 `crates/contracts`（路径依赖）。

## 2. 架构

```mermaid
flowchart LR
    i3[i3 热键 / 脚本] --> UI[bot-launcher-ui<br/>GPUI 0.3.0 · X11]
    UI -->|loopback HTTP/1.1 :9300| D[bot-launcherd<br/>axum + sqlx/SQLite]
    D -->|sidecar HTTP API :9100| S[agent-sidecar]
    S -->|callbacks /internal/callbacks| D
    S --> E[引擎 CLI<br/>fake / pi / ...]
```

### 2.1 bot-launcherd（后台守护进程）

- 栈：Rust 2021、axum 0.8、tokio、sqlx（SQLite WAL）、reqwest、chrono、uuid、atspi/zbus（Linux AT-SPI 无障碍）、x11rb（XScreenSaver 空闲/锁屏查询）、`agent-sidecar-contracts`。
- 数据：`dataDir/platform.sqlite` 保存 `sessions`/`messages`/`runs`/`callbacks`/`settings`，以及 `bots`/`groups`/`skills`/`skill_files`/`skill_proposals`/`memories`/`memory_relations`/`memory_proposals`/`knowledge`/`routines`/`routine_runs`/`todos`/`auto_checks`/`mcp_servers`/`channels`/`approvals`/`tool_grants`/`audit_log`/`background_tasks`/`providers`/`usage_records`/`attachments`/`bot_contacts`/`bot_messages`/`tasks`/`group_plans`/`group_tasks`/`work_locations`/`folder_locks`/`media_jobs`/`plugins`/`connectors`/`calendar_events`/`contacts`/`remote_pairs`/`remote_commands`/`external_agents`/`acp_sessions`；`dataDir/notes/`、`dataDir/attachments/`、`dataDir/workspaces/<sessionId>/`、`dataDir/browser/`、`dataDir/background/`、`dataDir/skill-runs/` 分别保存笔记、附件、工作区、浏览器 profile、后台日志与技能运行目录。
- 监听：默认 `127.0.0.1:9300`，配置加载强制校验回环地址（`127.0.0.1`/`localhost`/`::1`）；配置字段 `listen` / `dataDir` / `callbackUrl` / `callbackToken` / `apiToken` / `sidecar` / `sandbox` / `background` / `defaults`。
- API：
  - `GET /healthz`、`GET /api/health`
  - `GET/PUT /api/settings`
  - `GET/POST /api/sessions`、`GET/PATCH/DELETE /api/sessions/{id}`、`POST /api/sessions/{id}/messages`（可选 `attachmentIds` 引用本会话已上传附件，≤16 个，platformd 以 `StepSpec.attachments` 传给 sidecar 并物化给引擎）；删除会话在有活动 run 时返回 409 `SESSION_BUSY`，成功后清理关联 messages/runs/run_events/approvals/usage/attachments/work_locations/后台任务/群计划/子任务并提供工作区删除；会话详情 `latestRun.events` 返回最近一次运行的执行过程事件、`latestRun.thinkingText` 返回当前思考过程、`tasks` 返回当前会话派发的子任务（`parent_session_id = 会话`，最近 50 条）、`plans` 返回该会话的群计划及步骤（`group_plans.session_id = 会话`，含依赖图）、助手消息 `messages[].thinkingText` 携带对应 run 的思考内容、`messages[].events` 携带该 run 的工具调用事件。
  - `GET /api/runs/{id}`、`POST /api/runs/{id}/cancel`
  - `GET /api/tools`
  - `GET/POST /api/bots`、`GET/PATCH/DELETE /api/bots/{id}`
  - `GET/POST /api/groups`、`GET/PATCH/DELETE /api/groups/{id}`
  - `GET/POST /api/skills`、`POST /api/skills/import`、`GET/PATCH/DELETE /api/skills/{id}`、`GET /api/skill-proposals`、`POST /api/skill-proposals/{id}/approve|reject`
  - `GET/POST /api/memories`、`PATCH/DELETE /api/memories/{id}`；`GET/POST /api/knowledge`、`GET/PATCH/DELETE /api/knowledge/{id}`
  - `GET/POST /api/routines`、`GET/PATCH/DELETE /api/routines/{id}`、`POST /api/routines/{id}/enable|disable|run`、`GET /api/routines/{id}/runs`
  - `GET/POST /api/todos`、`PATCH /api/todos/{id}`
  - `GET/POST /api/mcp-servers`、`GET/PATCH/DELETE /api/mcp-servers/{id}`、`GET /api/mcp-servers/{id}/tools`
  - `GET/POST /api/channels`、`GET/PATCH/DELETE /api/channels/{id}`、`POST /api/channels/{id}/inbound`
  - `GET /api/approvals`、`GET /api/approvals/{id}`、`POST /api/approvals/{id}/decide`（`decision=approve|deny`，`scope=once|session|bot|global`）
  - `GET /api/grants`、`DELETE /api/grants/{id}`；`GET /api/audit`
  - `GET /api/memory-proposals`、`POST /api/memory-proposals/{id}/approve|reject`
  - `GET /api/background-tasks`、`GET /api/background-tasks/{id}`
  - 扩展 API：`/api/agent-providers`（模型 Provider + 本地加密密钥掩码 + 外部 Agent + 预设检测总览）、`/api/providers`、`/api/models`、`/api/secrets`（掩码/更新）、`/api/usage`；`/api/sessions/{id}/attachments`、`/api/attachments/{id}`；`/api/memories/search`、`/api/memory-graph`、`/api/memories/{id}/links|merge`、`/api/memory-extract`、`/api/project-memory/sync`；`/api/skills/import-package`、`/api/skills/{id}/files|run|assign`；`/api/bot-roles`、`/api/bots/from-role`、`/api/bot-contacts`、`/api/bot-messages`；`/api/groups/{id}/plans`、`/api/group-plans`（列表）、`/api/group-plans/{id}`（run/pause/resume/cancel/retry）、`/api/collaboration/overview`、`/api/tasks`（message/cancel）；`/api/sessions/{id}/work-locations`、`/api/folder-locks`；`/api/auto-checks`、`/api/media-jobs/{id}`；`/api/plugins`（install/update/enable/disable）、`/api/connectors`（call）、`/api/calendar`、`/api/contacts`；`/api/channels/{id}/native/{adapter}`、`/api/channels/{id}/send`；`/api/chat/search`、`/api/sessions/{id}/export`、`/api/sessions/import`、`/api/export/logs`；`/api/remote/pair/request|approve`、`/api/remote/commands`、`/api/remote/status`；`/api/external-agents`、`/api/external-agents/{id}/prompt`、`/api/acp`；CUA 控制面：`/api/computer/status`、`/api/computer/steps`、`/api/computer/app-rules`、`/api/computer/app-rules/{app_id}`（PUT mode=blocked|allowed / DELETE）、`/api/runs/{id}/computer/control`、`/api/runs/{id}/computer/pause`、`/api/runs/{id}/computer/resume`、`/api/runs/{id}/computer/foreground`、`/api/runs/{id}/computer/stop`、`/api/runs/{id}/computer-steps`、`/api/computer/confirmations/{id}/resolve`、`/api/computer/emergency-stop`；用户提问/接管：`/api/runs/{id}/user-question`、`/api/user-questions/{id}/resolve`
  - `POST /internal/callbacks`（sidecar 回调入口，可选 Bearer token 校验）
- Agent 配置工具：
  - `settings_get`（只读，类别 `read`）返回当前 `MutableSettings`（`runtime/policy/ui/sandbox`），不返回 `config.json` 内容、sidecar 路径、token 值或密钥；返回敏感字段清单与只读说明。
  - `settings_update`（mutating、`destructive_hint=true`、类别 `config`）接受 `{reason, patch}` 局部补丁，合并到当前配置后校验并持久化，返回 `changed` 路径与更新后的脱敏配置；空 patch、未知字段、`ui.hotkey`、越界值均拒绝；`ui.hotkey` 与 `config.json` 静态配置（`listen`/`dataDir`/`sidecar`/`apiToken`/`callbackToken`）不可通过工具修改。
  - 两个工具**默认不加入 `allowedTools`**，需在设置页“显示全部工具”中显式允许后模型才能看到。普通字段（`runtime.budgetSeconds/heartbeat/lease`、`ui.width/height/quickHeight/scale`）遵循常规 mutating 工具审批/自动批准；敏感字段（`policy.*`、`sandbox.*`、`runtime.engine/modelId/baseUrl/modelTokenEnv/providerId/maxCostMicros` 与价格字段）每次修改都需要**当前 patch 的一次性审批**：忽略 `autoApproveTools` 与持久 grants，审批接口只接受 `scope=once`（否则 400 `FRESH_APPROVAL_REQUIRED`），UI 审批卡只显示“允许一次/拒绝”；修改写入 `settings/updated` 审计（`reason`、`changed`、`before/after`，无密钥），并对后续工具调用和下一次 run 生效。
- 契约实现要点：
  - 回调回执 `stepAction`：`finish | next | retry | fail | suspend`；`next/retry` 使用新 `stepRunId`。会话可携带 `workflow` 数组（`stepId`/`instruction`/`outputSchema`/`tools`/`retry`）；`submitted` 校验通过且存在下一步时返回 `next` 与下一步定义（可注入 `{{previousOutput}}`），`missing_output` 或 schema 失败且当前步骤有 `retry.maxAttempts` 时返回 `retry`，否则保持默认 `finish`/`fail` 语义。步骤历史保存在 `runs.step_outputs_json`；工作流续步会同步 `.bot-launcher/plan.json`/`state.json`/`PLAN.md` 并注入压缩上下文，命中 `taskPolicy.requireApprovalSteps` 时返回 `suspend`（`waitId=approvalId`），`POST /api/approvals/{id}/decide` 批准后恢复。若最终答复没有 `text` 字段，`output_to_text` 会回退到 `summary` 或结构化 JSON 字符串。
  - `OUTPUT_SCHEMA_MISMATCH`、`OUTPUT_MISSING`、`MISSING_OUTPUT` 等平台裁决错误会落库并在终态保留，不会被 sidecar 的通用 `STEP_FAILED` 覆盖。
  - 心跳回执 `command`：`continue | stop`，可选 UTC RFC3339 秒精度 `leaseUntil`。
  - `attemptId` / `callbackId` 幂等：重放同体返回原回执，异体冲突 409；终态 run 再收到 settled 只回 ack，不覆盖终态。
  - 运行状态：`dispatching | running` 为活动态；终态 `completed | failed | cancelled | suspended`。`completed` 但无 `output_json` 视为 `failed`（`MISSING_OUTPUT`）。
  - 租约回收：后台任务每 2 秒检查活动 run；租约过期且未请求取消、未超 `resume_count` 上限（3）时自动以新 `attemptId`/`stepRunId` 重派并写 `run/recovered` 审计，否则按取消/`LEASE_EXPIRED` 收尾；daemon 启动时对账遗留活动 run：workflow run 自动从当前步骤续跑，普通 run 标记 `RUN_INTERRUPTED` 并通知 sidecar 取消；`SESSION_HISTORY_UNAVAILABLE` 清除旧绑定后重派全新上下文。
  - sidecar 拉起与监督：`sidecar.spawn` 为 true 时启动 sidecar，每 2 秒检查子进程，异常退出时自动重启；SIGINT/SIGTERM 优雅退出并回收 sidecar。
  - 同会话并发控制：全局 `post_lock` + 部分唯一索引 `idx_runs_active_session`，并发发消息只会有一个活动 run，其余返回 409 `SESSION_BUSY`。
  - 模型请求经本地 `/model-proxy` 代理：`runtime.baseUrl` 指向代理、`runtime.modelToken` 为每轮随机令牌、`runtime.modelId` 为随机别名；platformd 校验令牌有效且 run 仍活动后，从加密密钥库读取真实 Key、还原真实模型 ID 并转发到上游。令牌在 run 结束/取消/新 attempt 时作废，有效期覆盖 run deadline + `modelProxy.tokenGraceSeconds`（默认 300s）并由心跳续期；更新 API Key 后当前运行的下一次模型请求立即使用新 Key。
- 能力与权限：
  - 会话可绑定 `botId` / `groupId` 与 `workdir`；派发前按群聊/ Bot 合并系统提示词、群成员与公告、已启用技能、长期记忆与知识库条目注入指令。
  - 工具权限全局由 `securityPreset` + `allowedTools` / `autoApproveTools` / `categoryPermissions` / `mcpPermission` 控制。安全等级预置：`readonly`（仅本地只读，MCP 禁用）、`standard`（全部能力可见，读取自动、变更/MCP 变更逐次确认，推荐）、`workspace`（工作区文件/文档/记忆/知识/待办写入自动，命令/脚本/浏览器/桌面/外发/MCP 仍需确认）、`full`（全部自动，危险命令/敏感配置/沙箱/前台确认仍强制拦截）；一次点击由后端从工具元数据生成全部 130+ 项权限并清空旧类别覆盖，逐项修改工具后切回 `custom`。`mcpPermission` 默认 `never`（MCP 工具不再绕过 allowedTools 白名单）：`never` 不暴露且拒绝、`ask` 只读自动/变更审批、`always` 全自动；Bot/群 `permission_overrides` 校验后作为显式覆盖层（只接受已知工具/分类及 `always/ask/never`）。写记忆/待办/提案、browser_close、browser_download、memory_extract 均修正为 mutating（需审批或自动批准），不再伪装只读绕过审批。`listen` 强制回环；配置 `apiToken` 非空时所有 `/api/*` 需要 `Authorization: Bearer`（`/healthz` 与回调除外）。
  - 审批门控：需要审批的 `tool_call` 创建 `approvals` 记录并返回 `APPROVAL_REQUIRED`（含 `approvalId`、`details`）；危险命令（`rm -rf`/`sudo`/`mkfs`/`shutdown`/`curl|sh` 等）即使自动批准也强制进入审批；`web_fetch`/`browser_*` URL 受 `sandbox.allowedDomains` 白名单约束；用户批准（`once/session/bot/global`）后引擎以新 `callbackId` 重试同一调用，平台消费一次性审批或命中持久授权；若模型未在原 run 内重试（或原 run 已结束），平台等待会话空闲后自动发起续跑 run（`followupRunId`）；拒绝后同 run/工具/参数返回 `TOOL_DENIED`；run 取消时待审批过期，正常完成/失败时待审批保留供用户决定；所有审批、授权与工具结果写入 `audit_log`。
  - 交付模式：`sidecar.delivery: "callback"` 使用 `/internal/callbacks`；`"sse"` 时 dispatch 后启动事件轮询线程（`GET /v1/runs/{id}/events?after=&wait=`），按 `seq` 处理 `turn/heartbeat/tool_call/step_completed/settled`，`tool_call` 在独立任务中执行并异步 POST `/tool-result`（不阻塞心跳续租，支持超过 10 秒的长命令）、`step_completed` 回执 POST `/step-action`；取消使用 `/cancel`，心跳 stop 使用 `POST /heartbeat {"command":"stop"}`；事件流连续失败/404 会 fail run。生产示例配置（`config.example.json`/`sidecar.example.json`）采用 `sse`；`callback` 仍兼容并用于回调/stub 测试，但 sidecar 回调客户端 10 秒超时会中断更长的同步工具调用。`sidecar.delivery` 必须与 sidecar 配置的 `platform.delivery` 一致。
  - 后台命令与沙箱：在 Linux 上 `run_command` / `background_command` 默认经 `bwrap`（bubblewrap）沙箱运行：只读绑定根文件系统、仅会话 `workdir` 可写、独立 `/tmp` 与 PID 命名空间、`sandbox.network=false` 时加 `--unshare-net`；`sandbox.mode` 支持 `off / auto / bwrap / seatbelt / adapter`（Linux 原生 `bwrap`；macOS `auto` 优先外部适配器否则 `sandbox-exec` seatbelt 配置，缺失时回退直跑；Windows 使用 `cmd` 或 `BOT_LAUNCHER_WINDOWS_SHELL` 沙箱适配器，缺少适配器时 `auto` 回退直跑；`adapter` 模式需要 `BOT_LAUNCHER_SANDBOX_ADAPTER_CMD` 或平台专用变量，缺少时返回 `SANDBOX_FAILED`）。`sandbox.allowedDomains` 约束平台 HTTP 工具；`python_run`/`js_run` 在沙箱中运行代码片段并跨平台探测 Python/JS 运行时；`sandbox_adapters` 返回当前平台沙箱/适配器状态、原生能力与 Python/JS 运行时（支持 `BOT_LAUNCHER_SANDBOX_ADAPTER_CMD`、`BOT_LAUNCHER_WINDOWS_SANDBOX_CMD`、`BOT_LAUNCHER_MACOS_SANDBOX_CMD`，适配器协议 `{command, mode, network, timeoutSeconds}` -> `SANDBOX_ADAPTER_FAILED`，本地桩测试覆盖）。`pty=true` 在 Linux/macOS 使用 `script`，在 Windows 使用 `winpty` 或 `BOT_LAUNCHER_PTY_WRAPPER`（支持交互式程序与 `write_stdin`）。`background_command` 日志写入 `dataDir/background/<id>.log`；`write_stdin` 可写入 stdin/关闭，`background_status` 返回状态、退出码与日志尾部（最多 8000 字符），`background_kill` 终止进程；任务记录 `workdir`/`pty`，`background_recover` 可重启 lost/failed 任务，`background.recoverOnStart=true` 时 daemon 启动自动恢复 lost 任务；普通重启遗留 running 任务标记为 `lost`。
  - 项目记忆与提炼：`scope=project` 记忆以 `ownerId=工作目录` 存储并双向维护工作目录 `AGENTS.md` 中 `bot-launcher:memory:start/end` 区块（保留用户原有内容）；提示词优先读取 `AGENTS.md` 区块，否则读取数据库 project 记忆；编辑区块后 `POST /api/project-memory/sync` 或会话启动时反向同步入库并归档移除项。`memory_extract` 支持规则与 `BOT_LAUNCHER_MEMORY_EXTRACT_COMMAND` 本地命令适配器；`/api/memories/search?mode=semantic` 使用本地 64 维 embedding 余弦相似度；`memory_relations`/`memory_link`/`/api/memory-graph` 提供关系图，`memory_merge` 合并冲突并归档旧项；run 完成时仍生成待确认 `memory_proposals`。
  - 例行与自动检查：例行任务调度器每 2 秒检查到期任务，按 5 字段 cron 与时区（`local`/`UTC`/`Asia/Shanghai`）创建/复用会话并触发 run，记录 `routine_runs` 与 `lastStatus` / `nextRunAt`；`preauthTools` 为例行会话提供预授权（跳过审批），`notifyUrl` 仅允许回环地址并在 run 终态接收 `{kind,routineId,runId,status,output,error}` 通知；`auto_checks` 提供主动检查 CRUD、手动运行与 2 秒调度器。
  - MCP：stdio 与 remote HTTP（`transport: "http"|"remote"|"sse"` + `url`）客户端支持 server CRUD、`tools/list` 与 `tools/call`；`sandbox=true` 时 stdio MCP 进程经当前平台沙箱启动（Linux `bwrap` 等）；工具以 `mcp__<serverId>__<toolName>` 注入步骤工具列表。MCP 权限由 `policy.mcpPermission`（默认 `never`）统一控制：`never` 不注入且运行时拒绝、`ask` 只读 MCP 自动且变更类需审批（server `autoApprove` 可覆盖变更审批）、`always` 自动；显式 Bot/群工具或 `connector` 类别覆盖仍可精细覆盖。所有 MCP 执行先检查当前策略，不再因不在 `allowedTools` 中而自动放行。
  - 渠道：通用 webhook 渠道创建时生成一次性 `chn_...` 密钥（仅返回一次，DB 只存 SHA-256）；`POST /api/channels/{id}/inbound` 使用 `Authorization: Bearer <secret>` 触发绑定会话的 run；`replyUrl` 在 run 终态后收到 JSON 结果投递。`kind` 支持 `webhook/feishu/wecom/slack/wechat`，原生入站入口 `/api/channels/{id}/native/{kind}` 支持 Feishu/Slack challenge、WeCom 文本、WeChat XML Content 解析；`/api/channels/{id}/send` 与 `channel_send` 按平台格式向 `replyUrl` 发送回复（本地 HTTP 桩测试）。
  - 媒体：`image_generation` / `video_generation` 通过环境变量配置的 HTTP 端点调用：`BOT_LAUNCHER_IMAGE_ENDPOINT` / `BOT_LAUNCHER_IMAGE_MODEL` / `BOT_LAUNCHER_IMAGE_TOKEN_ENV`（或 `BOT_LAUNCHER_IMAGE_TOKEN`、`OPENAI_API_KEY`）与 `BOT_LAUNCHER_VIDEO_ENDPOINT` / `BOT_LAUNCHER_VIDEO_MODEL` / `BOT_LAUNCHER_VIDEO_TOKEN_ENV`（或 `BOT_LAUNCHER_VIDEO_TOKEN`）；支持响应 `data[0].b64_json` 或 `url` 下载，结果保存到会话工作目录。`comfyui_workflow` 支持配置/传入 workflow 提交 `/prompt`、轮询 `/history/{id}`、下载 `/view` 保存工作区，可同步等待或异步返回 `jobId` 并通过 `media_job_status` / `/api/media-jobs/{id}` 查询；未配置时返回 `MEDIA_NOT_CONFIGURED`。
  - 其他扩展：`providers` + `/api/models` 与 `runtime.providerId` 解析 baseUrl/默认模型/tokenEnv/价格；本地加密密钥库（`/api/secrets` 掩码/更新、不回显）+ 环境变量 + `/model-proxy` 短期令牌代理；`usage_records` 记账与 `maxCostMicros` 预算拦截；`attachments` 上传/提取（文本/图片尺寸/PDF/Office）；`bot_roles`/`bot_contacts`/`tasks`/`group_plans`/`bot_messages`；`work_locations` + `folder_locks` 多工作位置/写锁；`plugins` 本地插件包；`calendar_events`/`contacts`/`connectors`；`remote_pairs`/`remote_commands` 回环配对与命令；`external_agents`/`acp_sessions` 与 `/api/acp` 服务端；`/api/chat/search`、会话导入导出、脱敏日志导出。
- 工具：`get_time`、`list_notes`、`write_note`、文件工具（`read_file` / `write_file` / `edit_file` / `apply_patch` / `trash_file` / `list_dir` / `find_files` / `search_text`）、代码导航（`code_map` / `code_symbols` / `code_outline` / `code_navigate`）、`run_command`（`pty?`、`timeout_seconds?`）、`background_command`（`pty?`）/ `write_stdin` / `background_status` / `background_list` / `background_kill` / `background_recover`、`python_run` / `js_run`、`web_search` / `web_fetch` / `browser_request`、浏览器自动化（`browser_open/navigate/back/snapshot/click/type/screenshot/tabs/wait/close/upload/download/cookies/new_tab/switch_tab`，可用 `BOT_LAUNCHER_BROWSER`、`BOT_LAUNCHER_BROWSER_PROFILE`/`BOT_LAUNCHER_BROWSER_PERSIST`、`BOT_LAUNCHER_BROWSER_EXTENSION`）、电脑操作（`screenshot` / `screen_detect` / `keys` / `pointer` / `ui_tree` / `ui_action` / `open_app` / `open_file` / `list_apps` + `computer_status`；支持窗口/app/区域截图并返回 `screenshotId`/`origin`、pointer 截图内坐标翻译与 300s 新鲜度/越界校验、拖拽/双击/右键/组合键；`ui_tree` 返回窗口列表并通过 Linux AT-SPI 读取目标窗口元素树（role/name/value/secure/actions/bounds/depth/parent，密码框不回显 value，支持 window_id/title/app/filter/max_nodes/depth），元素 id 在下次 `ui_tree` 或 `screenshot` 后失效；`ui_action` 支持窗口动作与元素级 press/setValue/focus/select/scrollTo/showMenu、menu 路径、batch 批量（失败即停并返回 completed）；`keys` 支持 element_id 聚焦并拒绝密码框输入；`open_file` 拒绝程序/脚本/目录；适配器协议兼容既有 action 并扩展 `list_apps`/`pointer_drag` 与目标字段）、Office/PDF（`office_*` + `office_template` / `office_render_check` / `office_to_pdf`）、媒体（`image_generation` / `video_generation` / `comfyui_workflow` / `media_job_status`）、记忆/知识/技能增强（`memory_link` / `memory_relations` / `memory_merge` / `memory_extract` / `memory_sync_project` / `skill_run`）、协作（`ask_bot` / `send_to_bot` / `read_bot_chats` / `group_plan` / `group_plan_status` / `group_pause` / `task_spawn` / `task_status` / `task_message` / `task_cancel` / `assign_task`）、基础设施（`provider_list` / `usage_query` / `auto_check_list` / `attachment_store` / `attachments_list` / `attachment_read` / `work_location_*` / `folder_lock_*` / `sandbox_adapters`）、连接器（`calendar_*` / `contacts_*` / `connector_call` / `plugin_list` / `channel_send`）、远程与 ACP（`remote_status` / `acp_status`）、聊天（`chat_search`）。入参严格拒绝未声明字段，路径限定工作目录/授权工作位置，回调工具调用禁止携带执行标识或回调地址。
  - 桌面视觉检测（可选本地模型，不改 sidecar）：`screen_detect` 截取桌面/窗口/区域后调用 `BOT_LAUNCHER_VISION_DETECTOR_CMD`（`BOT_LAUNCHER_VISION_TIMEOUT_SECS` 默认 20s），把检测结果以纯文本 JSON 返回给模型，弥补 sidecar MCP 桥只能传文本的限制。适配器协议：stdin `{"protocolVersion":1,"imagePath","width","height","minConfidence","maxItems"}` → stdout `{"detections":[{"box":{"x","y","width","height"} 或 {"x1","y1","x2","y2"} 或 [x,y,w,h],"label","confidence","text"?,"role"?,"clickable"?}],"model"?,"imageWidth"?,"imageHeight"?,"normalized"?,"ocrText"?}`；支持 YOLO（xywh）或 RF-DETR（xyxy）包装脚本。platformd 负责过滤置信度、裁剪越界框、限制 `max_items`、生成 `det_1...`/`box`/`center`/`normalized`/`screenshotId`；模型用 `pointer(screenshot_id + center.x/y)` 点击，走现有截图新鲜度/坐标翻译/权限审批/暂停停止/应用规则/截图保留清理。未配置返回 `VISION_NOT_CONFIGURED`，不内置假检测；`BOT_LAUNCHER_VISION_DETECTOR_MODE` 默认 `once`（每次请求启动子进程），设为 `worker` 时使用持久 stdio JSONL 进程（每行一个请求/响应，首次调用启动、串行复用、通信失败自动重启一次、空闲 `BOT_LAUNCHER_VISION_WORKER_IDLE_SECS` 默认 60s 或 daemon 退出时关闭）；响应可选 `version/modelVersion`、`modelHash/weightsHash/sha256`、`backend/runtime`、`device` 元数据会随结果返回并记入 `lastDetector`，`computer_status` 与 `/api/computer/status` 的 `visionDetection` 报告 `configured/mode/workerRunning/workerPid/idleTimeoutSeconds/lastDetector`。另提供独立 Rust ONNX worker `visiond/`（无 Python 依赖，二进制 `bot-launcher-visiond`）：用 ONNX Runtime 1.31 CPU 推理 YOLOv8/YOLO11 检测头（输入 `[1,3,S,S]`，输出 `[1,4+C,N]` 或 `[1,N,4+C]`，自动识别 0–1 归一化框或像素框，类内 NMS）；参数 `--model --labels --input-size 640 --confidence 0.25 --iou 0.45 --threads 2 --model-name --model-version`，同名 stdin JSONL 协议可直接用于 `once`/`worker`；支持 `--aux-model` 辅助 YOLO 检测器（用于 YOLO/RF-DETR 主检测器之外的 OmniParser icon_detect 并行输出）；响应含 `model/version/modelHash(sha256:...)/backend=onnxruntime/device=cpu`。演示模型由 `./scripts/download-vision-model.sh` 下载到 `.cache/vision-models`（模型/样例不入库）。
  - 本地视觉模型接入现状（`visiond/`，全部 Rust/ONNX Runtime，无 Python 运行时）：已下载并实测 **YOLOv8n COCO**（12.9MiB，sha256 `dd48a7...59bd2`，模型卡 `creativeml-openrail-m`）、**YOLO11n COCO**（10.2MiB，sha256 `5ad2aa...fc9b8`）、**RF-DETR nano int8**（27.5MiB，`--backend rfdetr --config config.json`，384px，`pred_boxes`/`logits` 300 query×91 类，Apache-2.0，sha256 `b7ac65...fa7e1`）、**PP-OCRv4 mobile det+rec**（4.5MiB+10.3MiB，Apache-2.0，6623 行中英文字典，`--ocr-det --ocr-rec --ocr-dict`，DBNet 概率图→连通域/行合并→48×320 识别→CTC，输出 `ocrText` 与 `label=text` 检测项；与 YOLO 同开时把 OCR 文本并入命中的检测框）、**OmniParser v2 icon_detect**（76.6MiB，AGPL-3.0，sha256 `c0d3d2...36fe`，YOLO 单类 `icon`，640px，实测合成 UI 控件图检出 4 个 icon）。YOLO/RF-DETR 均自动处理归一化/像素框。
  - 模型安装管理（配置开关/UI 点击安装）：`settings.vision = {enabled, autoInstall, models}`（默认 `enabled=false, autoInstall=true, models=["yolo11n","ppocrv4"]`，也可写入 `config.json` 的 `defaults.vision`）；`GET /api/vision/models` 返回目录（单项上限 `maxWeightBytes=500MiB`、安装状态/进度/worker 可用性/active 状态）；`POST /api/vision/models/{id}/install` 触发单项下载安装。安装到 `dataDir/vision-models/<id>/`，每文件校验 SHA-256 并写 `.installed.json`；优先复用本地 `.cache/vision-models`（或 `BOT_LAUNCHER_VISION_MODEL_CACHE`），缺失时 HTTP 下载（测试可用 `BOT_LAUNCHER_VISION_HF_MIRROR` 指向回环镜像）。默认开关保持关闭；daemon 启动/重启、保存其他设置、或开关已开启时勾选新模型都不会自动下载；只有主开关从关闭切到打开（`autoInstall=true`，安装当时已选模型）或点击单项安装按钮/调用 install API 时才下载。主检测器优先级 RF-DETR nano int8 > YOLO11n > YOLOv8n（仅选 OmniParser 时用其作主检测器）；选中 OmniParser 且主检测器为其它模型时会作为 `--aux-model` 辅助检测器与主检测器并行运行（active models/model 名包含 `omniparser-icon-detect`），选中 PP-OCRv4 再自动附加 OCR；`BOT_LAUNCHER_VISION_DETECTOR_CMD` 环境变量仍优先覆盖。UI 设置页新增「本地视觉模型」分区（总开关、自动安装开关、每个模型的勾选/标题/大小/许可证/状态/安装按钮）。
  - 暂不接入（权重超过 500MiB，按约定跳过）：**OmniParser v2 icon_caption**（Florence-2，safetensors 1.03GiB；ONNX encoder/decoder/vision_encoder 分片各 165–370MiB，总计 >1.5GiB）；grounding VLM / UGround 等同样 >1GiB，当前不下载不内置；RF-DETR 使用 int8（27.5MiB，替代 fp32 103MiB/fp16 52MiB）；OCR 使用 mobile det+rec（约 15MiB，替代 server 86–108MiB）。演示检测模型多为 COCO 通用类别，生产 UI 控件识别仍需替换为自有授权、UI 微调的 ONNX 模型。

### 2.2 bot-launcher-ui（UI）

- 栈：GPUI 0.3.0（`gpui = "=0.3.0"`、`gpui_platform = { version = "=0.3.0", features = ["x11"] }`），独立 Cargo 工作区，单个 Rust 二进制 `bot-launcher-ui` 同时承载主界面、快捷气泡与桌宠多窗口。
- 无 `reqwest` 依赖：用 `std::net::TcpStream` 实现回环 HTTP/1.1 客户端（900/4500/1500 ms 超时），保持体积和内存小。
- `worker` 单后台线程串行所有 API 调用，避免 UI 动作并发竞态；快照仅在内容变化时发布；活动 run 250ms 轮询，空闲 1.5s 轮询。
- 中文输入：自绘输入框，支持 IME preedit、选区、剪贴板、水平滚动；聊天输入框为多行（4 行可视，Enter 换行、Ctrl+Enter 发送、上下键移动）；设置/重命名字段为单行。
- 思考内容：pi 引擎经 `scripts/pi-mcp-bridge-filter.sh` 时将原始 JSONL tee 到 `.sidecar-work/runs/<runId>/engine-raw/`（不改 `agent_sidecar` 源码），platformd 的 `thinking_tailer` 解析 `message_update.assistantMessageEvent` 的 `thinking_start`/`thinking_delta`（并回退解析 `message_end` 的 thinking 块）写入 `runs.thinking_text`；会话详情对当前 run 返回 `thinkingText`，历史助手消息通过 JOIN `runs` 返回对应 `thinkingText`；launcher 在助手消息内先显示可折叠“思考过程”块（点击标题切换展开/折叠；流式时默认展开并带 `▍`，完成后默认折叠，用户手动展开状态按 run 保留），再显示工具调用独立块与最终回答；非 pi 引擎当前不产出 thinking 字段。
- 工具调用块：完整窗口的助手消息内每个工具调用以独立 block 展示（工具名、状态、命令/参数预览、结果/错误摘要），快捷气泡使用单行紧凑工具行（命令预览优先，错误优先并截断）；双击任意工具调用行可在原位展开/收起完整详情（执行命令、完整参数 JSON、stdout/stderr/exitCode 等完整结果与错误），不限于快捷或完整窗口。历史消息由 `messages[].events` 提供，运行中由 `latestRun.events` 提供；任务视图不再冒充工具执行日志。
- 界面：
  - 单进程多窗口（主窗 `WM_CLASS = bot-launcher-ui`，桌宠窗口 `WM_CLASS = bot-launcher-pet`）：完整窗口（680×460，可四边/四角手动调整大小，尺寸由设置 `ui.width`/`ui.height` 决定）与快捷对话气泡（宽度固定 420、高度由 `ui.quickHeight` 决定，默认 500，无侧栏/会话标题，可拖动上下边缘调整高度）；命令行 `--resident` 以隐藏主窗常驻并按 `ui.petEnabled` 创建/隐藏桌宠（监督器使用），`--quick`/`--full`/`--settings`/`--new-session`/`--session <id>` 选择初始状态；运行中通过本地控制 socket（默认 `$HOME/.cache/bot-launcher.sock`，可由 `BOT_LAUNCHER_SOCKET` 覆盖，0600 权限；与 `XDG_RUNTIME_DIR` 无关，避免桌宠/热键进程环境差异）接收 `--ctl toggle-quick|show-quick|show-full|new-quick|show-settings|show-pet|hide-pet|toggle-pet|hide [--session <id>]`，复用同一 worker/会话与输入草稿；隐藏使用 i3 scratchpad（无 i3 时最小化），i3 旧 `move scratchpad` 规则启动后自动 reveal；完整窗口切回时恢复之前位置并按设置尺寸重建，快捷气泡按鼠标所在桌宠或最右默认桌宠上方锚定并自动夹紧到屏幕（桌宠关闭时固定锚定右下角默认桌宠位置，不跟随中心光标乱飘）；快捷窗激活 320ms 后才布置失焦收起，失焦后再延迟 220ms 并按激活 epoch 取消，避免热键触发瞬时失焦与 toggle 控制竞态，同时点击其他窗口仍自动收起。
  - 快捷对话气泡模式：顶栏仅显示状态点 + 动态状态标签（「快捷对话 · 生成中 / 执行工具名 / 待审批 / 待回答 / 电脑已暂停 / 取消中」，不显示会话名）+「新对话 / 展开 / 退出 / ×」，顶栏可拖动；消息区只渲染最近一轮（从最后一条 user 消息开始，含流式 provisional/思考/紧凑工具行/限长错误气泡），不是完整历史/会话管理；顶部依次复用审批卡（完整范围操作：`允许一次` / `本会话` / `本Bot` / `始终允许` / `拒绝`，敏感配置变更仅 `允许一次` / `拒绝`；多审批显示总数并在处理后自动显示下一项，不再需要「展开处理」）、`ask_user` 提问卡和电脑操作控制条，统一放在快捷滚动区；存在审批/提问/电脑确认时快捷区保持顶部，不随流式消息自动滚出视口；底部多行输入（3 行）`Enter` 发送、`Shift+Enter` 换行、`Ctrl+Enter` 也发送，活动 run 时发送按钮替换为「取消」；隐藏/Esc/切完整窗口/切快捷窗口不丢输入草稿，新会话/当前会话共用 worker。
  - 左侧侧栏（会话列表上方为独立「任务」视图入口，显示当前选中会话标题与待审批数/子任务/计划进行中数量；下方为会话列表：新建、选择、活动指示；会话行右键菜单提供重命名（侧栏行内编辑，保存/取消）与删除（菜单内二次确认），聊天区不再显示会话标题/工作区头部，消息区整栏显示；中间聊天区按 chat 逻辑显示用户/助手消息气泡；每条助手消息在正文上方依次显示可折叠「思考过程」块和独立工具调用 blocks（折叠状态默认运行中展开、完成后折叠，点击切换）；流式回答从 `provisionalText` 解析结构化 JSON 增量并实时显示，`text`/`summary` 作为正常回答展示；聊天区不插入执行过程、运行状态卡片或原始 JSON 块；待审批时在顶部直接显示当前待审批卡（多审批显示总数与「任务」入口，处理后自动显示下一项）；底部多行输入与发送/取消；点击侧栏「任务」进入任务视图（再次点击或选择会话返回 chat），按当前选中会话动态展示真实任务数据：子任务（`tasks.parent_session_id`，标题/状态/执行 Bot/指令/结果/错误，支持取消和查看子会话）、群计划（`group_plans.session_id`，标题/状态/步骤/依赖图，支持运行/暂停/继续/取消/重试）、工作流计划、完整审批卡与本轮附加信息（结构化结果/错误详情/用量）；没有计划或子任务时提示发送消息后在此查看计划、子任务与用量。
  - 设置面板：引擎选择按 sidecar capabilities 动态渲染（已配置 + 自动发现 profile 引擎；显示 version/不可用原因/source/parser/modelSource/attachments/mcp，不可用引擎不可选，并支持「刷新引擎」）、单次运行超时（预设与范围校验）、沙箱模式（`auto`/`bwrap`/`seatbelt`/`adapter`/`off` 预设与网络防呆开关）、安全等级（只读 / 标准(推荐) / 工作区自动 / 完全访问(高风险) 四张卡片展示允许数/自动批准数/风险/MCP 策略，点击一键配置全部 130+ 能力；自定义时显示标记）、工具权限提供 MCP 权限三态（禁用/只读自动+变更审批/全部自动）与可折叠的 8 类权限覆盖（默认/自动/询问/拒绝），逐项工具覆盖默认折叠在「展开逐项工具权限（N 项）」按钮后（展开后每个工具提供互斥三态：`拒绝`/`允许`/`自动批准`，逐项编辑会切换为 `custom`；不再默认铺开 100+ 行）、界面（桌宠开关 `ui.petEnabled`（显示桌宠 / 关闭桌宠，默认开启）、0.9x/1.0x/1.15x/1.3x 缩放、主窗口尺寸预设与宽高 360–2400 / 240–1600 校验、临时窗口高度预设 360/500/680 与 240–1600 校验 `ui.quickHeight`）；模型覆盖、心跳/租约、热键与服务连接信息折叠在「高级设置」中，保存与重新读取并展示平台 400 错误（如 `INVALID_SETTINGS`）；任务视图「电脑操作应用规则」支持查看环境变量规则、禁止/仅允许指定应用与删除持久化规则；保存缩放/尺寸后立即调整窗口；保存时保留未在面板中展示的高级字段（providerId、categoryPermissions、sandbox.allowedDomains 等）。agent 通过 `settings_get/settings_update` 修改配置后，worker 定期刷新并在打开设置页时立即重新拉取，聊天视图自动应用新值；若设置页正在编辑则提示“重新读取”。
  - 聊天区：移除顶部会话标题/工作区头部，消息列表整栏显示；有等待审批时在聊天顶部直接显示当前待审批卡（多审批显示总数与「任务」入口，处理后自动显示下一项），并保留待回答/人工接管卡片、电脑操作控制条与底部输入区；待回答/人工接管时显示 ask_user 卡片（问题/选项按钮/自由文本输入/已完成并继续/跳过，单条可阻塞等待；窗口隐藏类失败会自动生成 handoff 卡片）；前台操作需要确认时显示统一审批卡“待审批 · 前台确认 · 工具”，参数含目标应用与原始参数，仅提供「允许一次 / 本会话允许 / 拒绝」并提示目标窗口前台操作；控制条在运行中显示暂停/停止/急停按钮：运行时显示「暂停 / 停止电脑操作 / 急停全部」，暂停后显示「继续电脑操作」状态；停止/急停后显示“已停止本任务的电脑操作（后续电脑工具调用将被拒绝）”。快捷键 `Ctrl+Alt+Shift+Esc`（窗口内）触发急停全部；`scripts/bot-launcher-emergency-stop.sh` 与 `i3/bot-launcher.conf` 的 `$mod+Control+Escape` 提供全局急停入口；侧栏「任务」视图显示“电脑操作步骤”证据列表（工具/动作、应用/窗口、状态、耗时、错误码与截图路径，最近 20 条）；workflow 会话的“工作流依赖图 · N 步”面板（横向步骤节点与箭头，按状态着色，显示运行中/待审批/完成/失败/取消及“需审批”标记）与完整审批卡（工具名、参数预览、会话；`允许一次/本会话/本Bot/始终允许/拒绝`）在侧栏「任务」视图展示；敏感配置变更（`settings_update` 涉及 policy/sandbox/模型或 Provider）只显示“允许一次/拒绝”并提示不会记住授权。
  - 功能中心（标题栏 `功能`）：Bot、Agent、群聊、协作、技能、记忆、知识库、例行、MCP、渠道、记录十一个标签；`Agent` 标签顶部展示 sidecar 本地引擎（当前默认、可用性/版本/source/parser/modelSource/attachments/mcp、设为默认、刷新引擎），并管理模型 Provider（列表/新增预设/设为默认/启停/删除/更新 API Key）、本地加密密钥掩码列表与外部 ACP Agent（预设检测/添加/自定义/删除）；`协作` 标签展示群计划（任务状态摘要、并发上限/超时/截止/错误、按层布局的依赖图节点与带箭头依赖边/状态颜色/循环与缺失依赖告警，以及运行/继续/取消/重试操作）、子任务（取消）、Bot 联系人授权（允许/拒绝）与通讯录；`记录` 标签集中展示待审批、已记住授权（可撤销）与审计日志；`记忆` 标签展示待确认记忆提议；表单与列表共用 `hub-scroll` 滚动区，切换标签或操作成功后重置选择状态并更新字段提示；卡片列表按标签提供 `对话/群聊`、`启用/停用`、`运行`、`删除`；配置表单采用友好选择而非手填内部值：
    - Bot：新增表单顶部展示 17 个内置角色模板芯片（从 `/api/bot-roles` 加载，带角色颜色圆点；保留“自定义手填”）；选中模板后显示分类/思考级别/颜色/描述/系统提示词/快捷语预览，名称默认填入模板名并可修改，点击“按模板创建 Bot”调用 `/api/bots/from-role` 一键创建；自定义手填模式仍支持名称/描述/系统提示词；两种模式都可选引擎（“跟随平台默认”或 `/api/engines` 返回的可用引擎，创建时写入 Bot `engine`，列表展示所用引擎）与模型（从 `/api/models` 的 Provider 模型目录单选，含“跟随平台默认”，无 Provider 时提示将使用平台/引擎默认模型）。
    - Agent：`新增` 展开表单并可在「模型 Provider」与「外部 Agent（ACP）」间切换；模型 Provider 表单提供供应商预设芯片、名称/类型/Base URL/模型列表/默认模型/Token 环境变量名/价格（微单位/1K tokens）与可选 API Key（写入本地加密密钥库），创建走 `POST /api/providers`（填 API Key 时先 `PUT /api/secrets/{tokenEnv}`）；已配置 Provider/密钥行提供「更新 API Key」；外部 Agent 表单用每行一个参数与 `KEY=VALUE;...` 环境变量格式，创建走 `POST /api/external-agents`；「设为默认」会更新设置 `runtime.providerId` 并清空模型覆盖让 Provider 默认值生效；删除当前默认 Provider 时自动清空 `runtime.providerId`。
    - 群聊：统筹 Bot 单选（可取消）、成员 Bot 多选，均从现有未归档 Bot 中选择；选择统筹自动加入成员，无需手填 Bot ID；列表展示 Bot 名称。
    - 技能：顶部操作为“导入”，表单支持本地技能路径（`.md` 文件或目录，自动读取目录内 `SKILL.md`，支持 `~/`）或粘贴 `SKILL.md` 内容（二选一），调用 `/api/skills/import` 解析 front matter 的 `name`/`description`，重名拒绝；不再手动填写名称/描述/来源，列表来源显示“导入”。
    - 记忆/知识库/例行/渠道：记忆类别（关于你/工作/方法·习惯）与范围（当前 Bot/全局）、知识范围、时区（本地/UTC/北京时间）、渠道类型（Webhook/飞书/企业微信/Slack/微信）均改为芯片选择；例行提供“每天 09:00/每小时/每 30 分钟/每周一 09:00”快捷 Cron 预设并可微调；渠道可选“自动创建新会话”或现有会话（显示标题而非会话 ID）。
    - MCP：参数按「每行一个参数」输入、环境变量按「`KEY=VALUE`，多项用 `;` 分隔」输入（兼容旧 JSON 粘贴并给出格式校验错误），不再要求手写 JSON；列表参数以空格分隔展示。
    - 创建渠道后横幅一次性显示 `chn_...` 密钥；操作成功/错误以横幅提示。
  - 离线横幅与重试；消息区自动滚动到底部。
  - 桌宠（内置于 `bot-launcher-ui` 同一 GPUI 进程，可选，默认由 `ui.petEnabled=true` 开启）：轮询 `GET /api/pet/state`；`ui.petEnabled=true` 时显示内置默认 Bot 的透明桌宠窗口（右下角、sticky/floating、不抢焦点），关闭后不创建桌宠窗口但快捷气泡与完整窗口继续可用（快捷气泡固定锚定右下角默认桌宠位置），造型为山海经青鸟卡通吉祥物（蓝身、红冠赤首、黑目、橙喙橙脚、右后下方小尾扇，140×112 逻辑像素窗口；身体/冠羽/翅膀采用线性渐变、高光与柔影做立体化处理，尾羽由 Canvas 贝塞尔曲线绘制，几何比例与蓝→浅蓝→强调色轴向渐变按对比图 A/B/C/D 参考实现（高光、投影，分层羽型保留收尖羽端，A 绒簇尾为三瓣融合无内部描边），双翼位置同步对齐参考图以露出右后小尾扇；默认 Bot 固定为红冠蓝身、无配饰、A 型绒簇小尾，被默认 Bot 唤醒的自定义 Bot 使用相同青鸟轮廓，但按 `avatar_color` 决定身体色（支持 hex 及 blue/indigo/green/emerald/lime/teal/sky/cyan/orange/amber/yellow/brown/red/pink/purple/violet/gray/slate 命名色），并以 `botId` 稳定哈希分配 4 种冠羽造型（Flame/Twin/Swept/Crown）、5 种配饰（围巾/领结/护目镜/挎包/花饰）、8 色强调色（自动避开与身体色过近的色值）以及按「形状×数量(1,2)」稳定随机的 4 种尾型（绒簇单羽/绒簇双羽/分层单羽/分层双羽，同 Bot 跨重启不变；分层羽型保留收尖羽片尾端），气泡强调、尾羽点缀与配饰同步配色；窗口顶部仅在非空闲/离线状态显示随状态变化的动作提示气泡（如“正在思考…”“等待批准：…”“完成啦 ✓”），空闲/离线时不显示气泡，并按状态播放程序化动画（待机呼吸/眨眼/偶尔抖翅/尾羽慢摆、运行振翅/交替脚步/环绕光点、审批举翅+脉冲环、完成弹跳、错误抖动+×眼、取消/离线垂翅闭眼等）；被默认 Bot 通过 `ask_bot` / `task_spawn` / `assign_task` / `group_plan` 唤醒的自定义 Bot 动态出现新桌宠（同 Bot 多任务聚合，高优先级 `waiting_approval > error > running > waking > done`），按 Bot 名称/颜色展示并与默认桌宠左侧堆叠；直接与自定义 Bot 对话或 `send_to_bot` 不生成运行态桌宠。桌宠可拖动（4px 阈值内不动才视为点击）；左键点击按 `MouseDownEvent.click_count` 区分：单击调用 `bot-launcher-toggle.sh show-quick [--session <id>]` 打开快捷气泡（自定义桌宠传递自身 `session_id`，默认桌宠跟随当前会话），双击（`click_count>=2`）调用 `show-full` 打开完整窗口；右键在 140×112 桌宠窗口内弹出上下文菜单（新对话 / 完整窗口 / 设置 / 关闭桌宠），点击菜单项、指针离开桌宠窗口或 4 秒超时后关闭；自定义桌宠错误态点击打开快捷气泡后仍发送 `Dismiss` 关闭该错误桌宠；完成状态停留 4 秒、取消停留 2 秒后关闭；单进程共享资源（实测 6 个自定义 Bot + 默认 Bot 共 7 窗口 RSS 约 172 MB）。

注：桌宠现已并入 `bot-launcher-ui` 同一进程；单击/双击/右键菜单不再启动 `bot-launcher-toggle.sh` 或 `bot-launcher-ui` 子进程，而是通过进程内事件通道直接向同一 launcher 发送上述控制动作。

### 2.3 本地配置

`config.example.json` 为起点，复制为 `config.json` 后按需修改：

```json
{
  "listen": "127.0.0.1:9300",
  "dataDir": ".platform-data",
  "callbackUrl": "http://127.0.0.1:9300/internal/callbacks",
  "apiToken": null,
  "sidecar": { "url": "http://127.0.0.1:9100", "delivery": "sse", "spawn": false },
  "sandbox": { "mode": "auto", "network": false, "allowedDomains": [] },
  "background": { "recoverOnStart": false, "maxRecover": 10 },
  "retention": { "cleanupIntervalSeconds": 21600, "callbacksDays": 7,
                 "auditDays": 90, "runEventsDays": 30,
                 "backgroundTasksDays": 30 },
  "defaults": {
    "runtime": { "engine": "pi", "budgetSeconds": 1800,
                 "heartbeatIntervalSeconds": 5, "leaseSeconds": 30,
                 "providerId": null, "maxCostMicros": null,
                 "inputPriceMicrosPer1k": 0, "outputPriceMicrosPer1k": 0 },
    "policy": { "allowedTools": ["get_time", "list_notes"], "autoApproveTools": [],
                "categoryPermissions": {} },
    "ui": { "hotkey": "$mod+Shift+p", "width": 680, "height": 460, "quickHeight": 500, "scale": 1.0, "petEnabled": true },
    "sandbox": { "mode": "auto", "network": false, "allowedDomains": [] }
  }
}
```

- `dataDir`、`sidecar.binary`、`sidecar.configPath`、`sidecar.workRoot` 的相对路径相对于配置文件所在目录解析。
- `retention` 控制数据保留策略（默认：每 6 小时检查一次，`callbacks` 保留 7 天、`audit_log` 保留 90 天、终态 run 的 `run_events` 保留 30 天、终态 `background_tasks` 与任务日志保留 30 天）；启动时执行一次并后台周期执行，过期 `folder_locks` 同步清理，结束后执行 SQLite WAL checkpoint。任一 `*Days` 设为 `0` 可关闭对应类别；`POST /api/maintenance/cleanup` 可手动触发并返回清理统计。
- 让 platformd 自动拉起 sidecar 的示例：

```json
"sidecar": {
  "url": "http://127.0.0.1:9100",
  "spawn": true,
  "binary": "/home/myg133/Projects/agent_sidecar/target/release/agent-sidecar",
  "configPath": "./sidecar.json",
  "workRoot": ".sidecar-work"
}
```

- `sidecar.example.json` 仅提供 pi 引擎模板并启用 `discover_engines: true`（sidecar 启动与 refresh 时按内置/自定义 profile 自动发现本机 omp/mcode 等 CLI；已配置同名引擎优先；`version_args` 控制版本探测：pi 默认 `["--version"]` 并经包装脚本直通真实 pi）；`pi` 模板的真实兼容配置使用 `scripts/pi-mcp-bridge-filter.sh`（开发配置绝对路径，便携包生成相对路径）包装 `pi`：`pi` 模板配置 `attachment_args: ["@{{attachmentPath}}"]`，把 `StepSpec.attachments` 物化后的图片/文件作为 `@路径` 传给 pi 视觉模型；该包装脚本设置 `MCP_DIRECT_TOOLS=platform` 与 `PI_MCP_CONFIG_MODE=exclusive`，为每次运行创建一次性 `--agent-dir`（只符号链接 auth.json/models.json、写入不含 packages/extensions 的最小 settings.json），只通过 `-e <pi-mcp-adapter>/index.ts` 显式加载适配器并强制 `--no-builtin-tools --no-extensions --no-skills --no-prompt-templates --no-context-files --no-approve`，剥离 `--approve`/其他 `-e`/项目 MCP；sanitized `mcp.json` 仅保留 platform 桥并强设 `disableProxyTool=true`，从而隔离用户扩展（本机已有 pi-subagents/rpiv-* 等）、项目扩展与全局其它 MCP；同时过滤 pi JSONL `message_end` 中重复的 `toolCall` 块，并把 sidecar 追加的 `--session-id <id>` 重写为 `--session <session-dir 内会话文件>`（agent-sidecar 每次 attempt 使用新的 `runs/<runId>/code` cwd，而 pi 的 `--session-id` 只查找当前目录，否则会新建同 ID 会话丢失历史）；保留 `--no-builtin-tools --mcp-config {{mcpConfig}} --session-dir {{sessionDir}}` + `resume_args: ["--session-id", "{{agentSessionId}}"]`、`tool_bridge: "mcp"`、`parser: "pi"`，支持真实 pi 会话 id 持久化与多轮恢复；`model_source: "platform"` + `model_env: {"model": "BOT_LAUNCHER_MODEL_ID", "base_url": "BOT_LAUNCHER_BASE_URL", "token": "BOT_LAUNCHER_MODEL_TOKEN"}`：模型 ID 作为 `--model`，若同时配置 Base URL 与 Token，则包装脚本在每次运行隔离目录生成临时 `models.json` Provider（仅写 `apiKey: "$BOT_LAUNCHER_MODEL_TOKEN"`，不落密钥明文）并传 `--provider bot-launcher-upstream --model <id>`；未配置上游时按 `--model <provider/model>` 使用 pi 自身 Provider。launcher「功能中心 → Agent → 模型 Provider」可配置任意多个上游与模型，聊天顶部及快捷窗口提供一键切换；Provider API Key 可填写到仅内存密钥库或通过同名环境变量提供。包装脚本发现 pi 最终 `stopReason=error` 时会把 `errorMessage` 写到 stderr 并以非零码退出，使平台显示真实错误而不是 `MISSING_OUTPUT`；失败助手消息下方提供「重试」按钮，可一键重发对应输入。真实 pi 冒烟结果见 `STATUS.md`（模型由当时的本机 pi 配置提供，单轮 `get_time` + `complete_step`、同会话多轮验证码 `7341` 恢复、`write_note` 审批与自动 followup 续跑、运行中取消收敛 `cancelled` 均通过；sidecar 的 `mcp_bridge` `complete_step` 仍不上报 usage，但 platformd 会从 wrapper tee 的 engine-raw JSONL `message_end.message.usage` 聚合 pi 的 input/output/cache/cost 并补写 runs.usage_json 与 usage_records，真实 pi 用量/费用已可查询）。sidecar 可选 `platform.stream_coalesce_ms` / `stream_coalesce_max_bytes` 合并 turn 增量（默认关闭）；也可配置 `platform.delivery: "sse"` 无回调交付（当前 platformd 使用默认 `callback` 模式）。
- `PUT /api/settings` 要求完整提交 `runtime`、`policy`、`ui` 三段（`sandbox` 可选，缺省为 `auto/network=false`）；`ui.scale` 范围 0.75–1.5、窗口宽高范围 360–2400 / 240–1600；校验失败返回 400 `INVALID_SETTINGS`。会话标题 trim 后 1–120 字符，否则 400 `INVALID_TITLE`。`apiToken` 非空时 `/api/*` 要求 `Authorization: Bearer <apiToken>`，launcher 从环境变量 `BOT_LAUNCHER_API_TOKEN` 读取并自动附加该请求头；`listen` 非回环地址会让 daemon 启动失败。

## 3. 构建与运行

要求 Rust **1.100.1**（GPUI 0.3.0 使用该版本稳定的 `std::mem::DropGuard`；较早的 Rust 1.98 无法编译）。本机已通过 rustup 更新 stable 到 1.100.1。

```bash
# 后台守护进程
cargo build --release --offline

# UI（GPUI 0.3.0；Linux target 启用 X11 后端，macOS/Windows 使用对应原生后端）
cargo build --manifest-path ui/Cargo.toml --release --offline

# 首次离线缓存缺失时，可先联网拉取依赖：
# CARGO_NET_OFFLINE=false cargo fetch --manifest-path ui/Cargo.toml

# 运行
cp config.example.json config.json
./scripts/bot-launcher-daemon.sh          # 启动 platformd（读取 config.json）
./ui/target/release/bot-launcher-ui # 启动 UI（通常由 scripts/bot-launcher-toggle.sh 拉起）

# 可选：本地 Rust ONNX 视觉 worker（独立 crate，不依赖 Python）
CARGO_NET_OFFLINE=false cargo build --release --manifest-path visiond/Cargo.toml
./scripts/download-vision-model.sh   # 下载演示 YOLOv8n COCO ONNX/标签/样例到 .cache/vision-models
source scripts/vision-worker.env.example  # 导出 BOT_LAUNCHER_VISION_* 后再启动/重启 platformd
```

构建配置：
- 根 `.cargo/config.toml` 与 `ui/.cargo/config.toml` 默认 `offline = true`，使用本机 rsproxy 缓存；依赖齐全后构建不访问网络。`visiond/` 是独立 crate：首次构建需 `CARGO_NET_OFFLINE=false` 下载 `ort`/`image` 等 crates 和 ONNX Runtime 1.31 预编译库，缓存后 `--offline` 构建可用（不要显式设置 `CARGO_NET_OFFLINE=true` 环境变量给 `ort-sys`，会跳过已缓存库链接）。
- 主工作区 release 启用 `opt-level = "s"`、`lto = "thin"`、`codegen-units = 1`、`strip = true`。

### 3.1 统一入口与便携单包

`bot-launcher` 是跨平台入口/监督器，职责包括单实例锁、启动 `bot-launcherd`（由其拉起 `agent-sidecar`）与常驻 `bot-launcher-ui --resident`（同一进程承载隐藏主窗、快捷/完整窗及可选桌宠窗口，桌宠受 `ui.petEnabled` 控制）、按需控制该 UI、健康检查、日志写入 `logs/`、优雅停止以及登录自启动。Windows 下额外提供系统托盘、全局热键（`defaults.ui.hotkey`）和 `HKCU\...\Run` 自启动项。Linux/macOS 的快捷热键仍由桌面环境绑定到 `bot-launcher toggle-quick`。

```bash
# 构建全部二进制（workspace + UI 独立 workspace）
cargo build --release --offline
cargo build --manifest-path ui/Cargo.toml --release --offline

# 组装便携包（Linux 示例；Windows 在 Windows 主机执行）
target/release/bot-launcher-pack \
  --platform linux --arch x64 --version 0.1.0 \
  --sidecar-bin ../agent_sidecar/target/release/agent-sidecar \
  --out dist
# Windows 示例：
# target\release\bot-launcher-pack.exe --platform windows --arch x64 --version 0.1.0 ^
#   --sidecar-bin ..\agent_sidecar\target\release\agent-sidecar.exe --out dist
# 可选：--visiond-bin visiond/target/release/bot-launcher-visiond
#       --models-dir .platform-data/vision-models
```

产物为 `dist/BotLauncher-<version>-<platform>-<arch>/` 和单个 `BotLauncher-<version>-<platform>-<arch>.zip`（Windows 使用 `.exe` 文件名与同名 `bot-launcher.exe` 入口）。包内结构：

```text
BotLauncher-<version>-<platform>-<arch>/
├─ bot-launcher(.exe)
├─ bin/{bot-launcherd,bot-launcher-ui,agent-sidecar[,bot-launcher-visiond]}(.exe)
├─ config/{config.json,sidecar.json}
├─ data/ logs/ models/
├─ licenses/{AGPLNC-1.0-LICENSE,sidecar-MITNC-1.0.txt}
├─ scripts/pi-mcp-bridge-filter.sh   # 非 Windows
├─ scripts/verify-package.sh         # 非 Windows 包验证脚本
├─ scripts/{bot-launcher-daemon,bot-launcher-toggle,verify-package,verify-windows}.ps1  # Windows
├─ BUILD-INFO.txt  README.txt  VERSION  SHA256SUMS
```

`config/config.json` 使用 `dataDir: "../data"`、`sidecar.binary: "../bin/agent-sidecar"`、`configPath: "sidecar.json"`、`workRoot: "../data/sidecar-work"`，全部相对包根解析；`sidecar.json` 在非 Windows 下使用相对 `scripts/pi-mcp-bridge-filter.sh`，Windows 下启用 `discover_engines: true` 自动发现外部 CLI。核心包不包含外部引擎（`pi`/`omp`/`mcode`）、模型权重和 `visiond`；`--sidecar-bin` 为必需项（没有时用 `--allow-missing-sidecar` 仅做结构验证），`--visiond-bin`/`--models-dir` 为可选。外部引擎需单独安装并位于 `PATH`；`agent-sidecar` 使用独立 `MITNC-1.0` 许可证，随包附带 `licenses/`。

运行入口：

```bash
./bot-launcher                 # 启动并常驻监督器（Linux/macOS），或启动托盘监督器（Windows bot-launcher.exe）
./bot-launcher launch          # 启动监督器并打开完整窗口；已运行时直接激活窗口
./bot-launcher status          # 查看 platformd / supervisor / ui（launcher+pet）状态
./bot-launcher doctor          # 检查配置、二进制、目录、进程、日志与保留策略；--json 可机读
./bot-launcher toggle-quick    # 快捷气泡（桌面热键/桌宠单击也走这里）
./bot-launcher show-pet | hide-pet | toggle-pet  # 打开/关闭/切换桌宠（持久化 ui.petEnabled）
./bot-launcher show-full       # 完整窗口
./bot-launcher stop | quit | exit  # 完全退出：停止 UI（launcher+pet）、supervisor、platformd 与 sidecar
./bot-launcher install         # 安装应用菜单启动器与登录自启动（Linux：XDG；Windows：HKCU Run）
./bot-launcher uninstall
```

Linux 上 `bot-launcher install` 会写入 `~/.local/share/applications/bot-launcher.desktop` 与 `bot-launcher.svg` 图标，应用菜单中搜索 **Bot Launcher** 即可启动（已包含「快捷对话」「设置」「完全退出」右键动作）；`bot-launcher uninstall` 会一并移除该启动器和图标。

整个目录可整体复制迁移；`data/` 保存 SQLite、工作区、附件、笔记和设置，`config/` 不写本机绝对路径。升级时替换 `bot-launcher`、`bin/`、`config/` 模板和脚本即可保留 `data/`；`SHA256SUMS` 可在解压后执行 `sha256sum -c SHA256SUMS`（或在 Windows PowerShell 中校验）。包内自带验证脚本：Linux 使用 `./scripts/verify-package.sh --root .`，Windows 使用 `powershell -ExecutionPolicy Bypass -File scripts\verify-package.ps1`（先在 Windows 主机生成含 `agent-sidecar.exe` 的正式包）；`scripts\verify-windows.ps1 -Exercise` 可启动/健康检查/切换/停止便携包，并输出托盘、快捷键、输入法、透明桌宠的人工核对清单。运行日志写入 `logs/`，默认单文件 5 MiB、保留 3 个轮转备份（`BOT_LAUNCHER_LOG_MAX_BYTES` 可覆盖）。

Windows 构建需在 Windows 主机上安装 Rust MSVC 工具链与 Visual Studio C++ Build Tools，并单独构建 `agent-sidecar.exe`（当前 sidecar 工程未内置到主仓库）；跨平台 CI 会对 Linux/Windows 运行单元测试、`bot-launcher-pack` 打包并通过对应平台的 `verify-package` 校验包结构、SHA-256 与 `bot-launcher --version`。Windows 真实桌面上的托盘、全局热键、输入法、桌宠透明合成与窗口定位仍需在 Windows 会话中运行 `scripts\verify-windows.ps1 -Exercise` 并人工核对；本机（Linux x86_64）已完成 Linux release 打包与解压烟测。

XFCE 集成：`bot-launcher` 在 XFCE 会话启动/安装时自动把 `defaults.ui.hotkey`（默认 `$mod+Shift+p`）写入 `xfce4-keyboard-shortcuts` 自定义快捷键（命令指向当前 `bot-launcher` 可执行文件与配置文件；`uninstall` 仅移除匹配项），并在 `xfwm4 /general/use_compositing` 关闭时启用合成器以消除桌宠黑底；`bot-launcher-ui` 启动桌宠窗口时也执行合成器检查，并在 XFCE 的 `placement_mode=center` 下用 `xdotool` 将 `bot-launcher-pet` 窗口移至默认右下角/自定义位置并设置 `ABOVE`、`STICKY`、`SKIP_TASKBAR`、`SKIP_PAGER`。Linux 下需要 `xdotool` 与 `xfconf-query`（XFCE 自带）。

## 4. UI 交互

- `Enter`：完整窗口聊天输入框内换行（`Ctrl+Enter` 发送）；快捷气泡内 `Enter` 发送、`Shift+Enter` 换行（`Ctrl+Enter` 也发送）；`Shift+Enter` 在完整窗口作为普通输入处理。
- `Ctrl/Cmd+A/C/V/X`：全选/复制/粘贴/剪切（同时绑定 Linux 的 `ctrl-*`）。
- 桌宠与热键：单击桌宠或按 `$mod+Shift+p`（默认 `scripts/bot-launcher-toggle.sh toggle-quick`）呼出/收起快捷气泡；双击桌宠打开完整窗口；右键桌宠菜单选择「新对话 / 完整窗口 / 设置 / 关闭桌宠」（关闭后可从完整窗口顶栏「显示桌宠」、设置页「界面 → 显示桌宠」或 `bot-launcher show-pet` 重新开启）；快捷气泡顶栏可拖动并提供「新对话 / 展开 / 退出 / ×」；完整窗口顶栏提供「隐藏」与红色「退出」。点击「退出」、`bot-launcher stop`、`bot-launcher quit`、`bot-launcher exit` 或 Windows 托盘「退出 Bot Launcher」都会完全退出 UI、supervisor、platformd 和 sidecar；失焦、`Esc` 或隐藏后保留未发送草稿。
- 会话栏：`+ 新建` 创建会话；点击会话切换并聚焦输入框；右键会话行打开上下文菜单：`重命名` 在侧栏行内编辑（`保存` / `取消`，`Enter` 保存），`删除` 进入菜单内二次确认（`确认删除` / `取消`），活动 run 期间禁止删除；点击菜单外区域自动收起菜单。
- 运行中：聊天底部 `取消` 或任务视图 `取消任务`，调用 `POST /api/runs/{id}/cancel`；完成态聊天显示助手答复，结构化输出/错误详情/用量在「任务」视图查看。
- `Escape` 或标题栏 `隐藏`/快捷气泡 `×`：隐藏当前窗口（i3 scratchpad / 其他 X11 最小化）；快捷气泡失焦也自动收起；热键/单击桌宠再次唤起并聚焦输入。
- 设置：标题栏 `设置`/`对话` 切换；修改后 `保存设置`，错误显示在设置页顶部；`重新读取` 清空本地表单并重新拉取。
- 功能中心：标题栏 `功能`/`对话` 切换；标签切换自动加载列表，`刷新` 重新读取；`新增` 展开创建表单，创建成功后自动收起并刷新；`Agent` 标签展示本地引擎并可设为默认/刷新，同时管理模型 Provider 与外部 ACP Agent；Bot 创建可选引擎；Bot/群聊卡片的 `对话`/`群聊` 直接创建绑定会话并返回聊天界面；渠道标签创建后横幅显示一次性密钥，入站请求使用该密钥。
- 审批与记录：快捷气泡与完整窗口聊天顶部都直接显示当前待审批卡，完整待审批列表在「任务」与 `记录` 标签处理，侧栏「任务」入口同步显示待审批数；批准后引擎重试原工具调用即可继续执行，`本会话/本Bot/始终允许` 生成持久授权并可在 `记录` 标签撤销；`记录` 标签同时显示最近审计日志。
- 对话栏：不显示会话标题/工作区头部，消息区整栏显示；会话重命名与删除统一在左侧会话右键菜单中操作。

## 5. i3 / systemd 集成

`i3/bot-launcher.conf` 提供配置片段：

```i3config
exec --no-startup-id /home/myg133/Projects/agent-launcher/target/release/bot-launcher --config /home/myg133/Projects/agent-launcher/config.json
for_window [class="bot-launcher-ui"] floating enable, border pixel 1
for_window [class="bot-launcher-pet"] floating enable, border none, sticky enable
no_focus [class="bot-launcher-pet"]
bindsym $mod+Shift+p exec --no-startup-id /home/myg133/Projects/agent-launcher/scripts/bot-launcher-toggle.sh
```

注意：
- 默认 i3 配置通常已把 `$mod+Shift+space` 绑定到 `floating toggle`；`i3/bot-launcher.conf` 使用 `$mod+Shift+p` 避开冲突。若改用其他按键，请同步设置面板的 `ui.hotkey`（`config.json` 的 `defaults.ui.hotkey`）。
- `scripts/bot-launcher-toggle.sh`：默认动作 `toggle-quick`；也接受 `show-quick|show-full|new-quick|show-settings|show-pet|hide-pet|toggle-pet|hide [--session <id>]`。先通过 `bot-launcher-ui --ctl` 连接运行中实例的 launcher 控制 Unix socket（默认 `$HOME/.cache/bot-launcher.sock`，可设 `BOT_LAUNCHER_SOCKET` 覆盖）切换快捷气泡/完整窗口/设置/新会话；未运行则按目标模式拉起 `--quick`/`--full`/`--settings`/`--new-session`。Linux X11 下若启动环境缺少 `XMODIFIERS`，`bot-launcher-ui` 会在初始化 GPUI 前自行读取根窗口 `XIM_SERVERS` 补全（例如 `@im=fcitx`），直接启动与 supervisor 启动都能连接 fcitx5；`scripts/bot-launcher-toggle.sh` 与子进程启动路径保留同样补全。桌宠作为 `bot-launcher-ui` 的 `bot-launcher-pet` 窗口存在（受 `ui.petEnabled` 控制，可由右键菜单/设置页/完整窗口顶栏/`bot-launcher` 命令关闭或重新打开），不再有独立的 `bot-launcher-pet` 进程或启动脚本；`for_window`/`no_focus` 规则仍按 `WM_CLASS=bot-launcher-pet` 生效。
- 已在真实 i3 4.25.1 会话与隔离 Xvfb+i3 验证 UI 启动、在线连接、手动四边/四角缩放、`bot-launcher-toggle.sh` 显示/隐藏循环；`for_window` 浮动/scratchpad 规则（旧配置含 `move scratchpad` 时 launcher 启动线程自动 `scratchpad show` 并 `xdotool windowactivate`；新配置去掉初始 move scratchpad，隐藏时才显式移动）；嵌套 `Xephyr` 真实 i3 验证了 680×460 窗口（96 DPI 下）；真实 i3 高 DPI 面板（约 166 DPI）下 GPUI 自动按约 1.75 缩放，逻辑 680×460 对应物理约 1190×805。真实 i3 下验证了桌宠窗口 `_NET_WM_STATE_STICKY`/floating/不抢焦点、透明合成、单击快捷气泡、双击完整窗口、右键菜单（设置/隐藏/完整窗口）、拖动移动位置、默认 Bot 与动态自定义 Bot 双窗口及取消后自动关闭；隔离 i3 下验证快捷气泡定位在桌宠上方不遮挡、`show-quick`/`show-full` 切换、`Esc`/失焦收起、完整窗口恢复原位置和热键启动。
- 当前本机 `~/.config/i3/config` 已加入 `include /home/myg133/Projects/agent-launcher/i3/bot-launcher.conf`，保留原 `$mod+Shift+space floating toggle` 绑定；修改前备份在 `~/.config/i3/config.bak.bot-launcher-20261219`，桌宠规则更新前另备份 `~/.config/i3/config.bak.bot-launcher-pet-20261220`。`config.json` 已配置 `sidecar.spawn=true`、`defaults.runtime.engine=pi` 与 `ui.hotkey=$mod+Shift+p`，`sidecar.json` 由 `sidecar.example.json` 生成；已在真实 i3 下验证热键弹出/隐藏与 platformd 自动拉起 sidecar（本次启动的 launcher 隐藏于 scratchpad）。

systemd user 服务示例见 `scripts/bot-launcherd.service`：

```bash
mkdir -p ~/.config/systemd/user
cp scripts/bot-launcherd.service ~/.config/systemd/user/
# 按实际路径修改单元文件后：
systemctl --user daemon-reload
systemctl --user enable --now bot-launcherd.service
```

## 6. 测试与验证

```bash
# platformd 集成测试（stub sidecar，不启动真实 sidecar，不修改 sidecar）
python3 e2e/test_platformd.py

# 真实 sidecar + fake_agent 端到端冒烟
./e2e/run-e2e.sh normal 9330
./e2e/run-e2e.sh settings 9330
./e2e/run-e2e.sh tool 9330
./e2e/run-e2e.sh missing 9330
./e2e/run-e2e.sh schema 9330
./e2e/run-e2e.sh mcp 9330
./e2e/run-e2e.sh sse 9330
./e2e/run-e2e.sh sse_cancel 9330
./e2e/run-e2e.sh sse_long 9330
./e2e/run-e2e.sh cancel 9330
```

`e2e/run-e2e.sh` 通过 `AGENT_SIDECAR_DIR`（默认 `/home/myg133/Projects/agent_sidecar`）定位 sidecar 与 `fake_agent.py`，不再硬编码每个脚本路径。

`e2e/test_platformd.py` 覆盖：
- 会话/消息校验、创建/重命名/删除清理、活动 run 删除保护、派发请求 shape、modelToken 注入与 API 不回显；执行过程 `run_events`（排队、思考/生成、工具调用参数/结果/错误）；`runs.thinkingText` 流式同步（raw `thinking_delta`/`message_end` 回退）与助手消息 `thinkingText`/工具 `events` 关联、会话 `tasks` 子任务列表与删除清理；
- settings 更新与 `INVALID_SETTINGS` 校验；
- 回调鉴权 401、版本 422、幂等重放、异体 409、stale attempt 409；
- `step_completed` 正常/无输出/schema 失败/missing_output 回执与错误码保留；
- 工具权限（`TOOL_NOT_DECLARED`/`TOOL_NOT_ALLOWED`/`APPROVAL_REQUIRED`/`TOOL_ARGS_FORBIDDEN`/`INVALID_TOOL_ARGS`）、`get_time` 时区、notes 写入与列出；
- 工作区文件/命令/网页工具与路径限制；Bot/群/技能/记忆/知识库/待办/例行任务与 MCP stdio 工具发现、调用、权限覆盖；
- 无头 Chromium 浏览器导航/快照/输入/点击/截图/后退；X11 桌面截图、鼠标键盘、窗口树/操作与应用启动（Xvfb）；Office DOCX/XLSX/PPTX 创建/读取/编辑/校验/转换与 PDF 读取；媒体生成端点（base64 与 URL 下载）；Webhook 渠道鉴权、入站触发、密钥一次性返回与 `replyUrl` 投递；
- 审批门控（一次/会话授权、拒绝、过期、授权撤销、审计日志、审批后自动续跑与不重复续跑）；后台命令 stdin/状态/日志/终止与跨会话隔离；命令沙箱（工作目录外只读、网络隔离）与 PTY 运行/后台交互；项目记忆 `AGENTS.md` 同步、提示词注入与记忆提议确认/忽略；
- 真实 sidecar `mcp` 场景：`tool_bridge: "mcp"` 经 MCP 工具桥调用平台 `get_time` 并 `complete_step` 交付结构化输出；`sse` / `sse_cancel` 场景：`sidecar.delivery=sse` + sidecar `platform.delivery=sse` 走事件流、`tool-result` / `step-action` 回执与取消收敛；`sse_long` 场景：SSE 模式下执行 `sleep 12` 的 `run_command`（超过回调客户端 10 秒超时且超过租约）异步回执并保持心跳续租，最终完成并返回 `long-tool-done`；`attachments` 场景：上传图片后在消息中引用 `attachmentIds`，`StepSpec.attachments` 经 sidecar 物化到 `runs/<runId>/attachments/`，引擎以 `attachment_args`（`@路径`）收到附件、`AGENT_SIDECAR_ATTACHMENTS` 指纹校验通过；
- 心跳续租、取消 stop、租约过期回收、终态幂等；
- 同会话并发发消息竞态、sidecar 不可达；
- SIGTERM 优雅退出、启动对账 `RUN_INTERRUPTED` 与会话恢复可用；
- 多步工作流 `next`/`retry` 编排、步骤产出历史与重试上限；类别权限矩阵、危险命令强制审批、域名白名单、例行预授权与回环通知；
- providers/模型目录、内存 SecretStore 不回显、usage 费用记账与预算拦截；sidecar v2.1 引擎能力代理（`/api/engines`、`/api/engines/refresh`、token 透传、source/executable/supportsAttachments/supportsMcp、deliveryModes/authRequired、附件 limits）与 `step_completed`/`settled` `agentSessionId` 绑定持久化；真实 sidecar `normal`/`sse`/`mcp`/`attachments` 冒烟 PASS；
- 附件上传/提取（文本/DOCX Office）、消息 `attachmentIds` 到 `StepSpec.attachments` 转发、Office 模板替换/渲染检查/PDF 生成、记忆语义搜索/关系图/合并/冲突提炼/项目 AGENTS.md 反向同步、技能文件包与沙箱运行/按 Bot 分配；
- 内置 17 角色模板（功能区 Bot 标签可点选模板、预览并一键创建）、Bot 联系人首次授权与 `ask_bot`/`send_to_bot`/`read_bot_chats`、子任务全生命周期与 monitor 重启恢复、群协作计划自动启动/依赖失败级联/上游产物注入/共享工作区/并行暂停恢复/并发上限/显式超时/取消重试/依赖图分层可视化/monitor 重启恢复、workflow 会话工作流依赖图（进度/审批标记）；
- `apply_patch`、代码符号索引/导航、浏览器 `browser_request`/下载/Cookie/上传/新标签/切换标签、`python_run`/`js_run`、`sandbox_adapters`、后台任务恢复；
- 插件包安装/启停/卸载、连接器调用、日历/通讯录、Feishu/WeCom/Slack/WeChat 原生渠道入站与出站、ComfyUI 同步/异步任务、自动检查手动运行与调度触发；
- 本地回环远程配对/命令、ACP 服务端与外部 mock agent、聊天搜索/导出/导入/脱敏日志、远程 MCP 与沙箱 stdio MCP；
- 回环强制校验、`apiToken` 管理鉴权、计算机本地 stub 适配器（`BOT_LAUNCHER_COMPUTER_BACKEND`）、`background.recoverOnStart` 启动自动恢复、多系统沙箱/PTY/桌面适配器协议（`BOT_LAUNCHER_SANDBOX_ADAPTER_CMD`、`BOT_LAUNCHER_COMPUTER_ADAPTER_CMD`、seatbelt/cmd/PowerShell、Wayland `grim`）。

当前测试数：`test_platformd.py` **62/62 OK**（新增会话工作区 `workdir`/`workLocations` 权限与保留策略清理验证；覆盖 sidecar v2.1 引擎能力代理/刷新与 profile 能力字段、`agentSessionId` 绑定、token 透传、视觉检测器管线、持久 worker 复用/崩溃恢复/空闲退出、真实 Rust ONNX `bot-launcher-visiond`+YOLOv8n 桌面检测（Xvfb 显示 `bus.jpg`，断言检出 `bus`/`person`、worker 复用、pointer 点击与元数据）、YOLO11n/RF-DETR nano int8/OmniParser icon_detect/PP-OCRv4/组合 worker 实测、OmniParser 作为 aux 与 YOLO+OCR 合并输出、模型目录/安装/开关自动下载（勾选新模型不自动下载）与自动 detector 配置，截图过期保留清理与 engine-raw pi usage 回填；`cargo test` 后端 17 项、supervisor 3 项、`visiond` 2 项、UI 23+8 项）（含跨 OS 沙箱/PTY/桌面适配器协议场景、会话删除/执行过程/思考流场景，以及 X11 CUA 窗口/区域截图与新鲜度、拖拽/组合键、list_apps、应用规则、步骤脱敏、运行停止、AT-SPI 元素树/setValue/batch/密码框拒绝、前台审批 `foreground:<tool>` 非阻塞回调/once/session 作用域/拒绝/自动续跑与 allow_run、暂停阻塞与继续、暂停中停止、急停全部、用户活动等待与单前台锁、ask_user 选项/自由文本/人工接管 continue/skip、隐藏窗口自动 handoff continue 重试/skip/stop 取消场景；Xvfb 缺失时 X11 项自动跳过；沙箱断言在 bwrap 可用时启用；浏览器项需要 Chromium；Office PDF 项需要 poppler；JS 运行时项需要 node/bun/deno）；`cargo test --offline --workspace` **22 项通过**（contracts 2 + supervisor 3 + platformd 17）；UI 单测 **29 项 OK**（launcher 与内置桌宠合并为单个 `bot-launcher-ui` 测试目标）。

`cargo check --offline`、`cargo build --release --offline`、`cargo check --manifest-path ui/Cargo.toml --offline` 均通过；`visiond` 已用真实模型验证：YOLOv8n（`bus`+`person`、Xvfb 桌面 1024×768 检出 `bus`/`person` 并走 platformd pointer）、YOLO11n（`bus` 0.939 + `person`×3）、RF-DETR nano int8（`bus` 0.944 + `person`×4）、OmniParser icon_detect（合成 UI 图检出 4 个 `icon`）、PP-OCRv4（英文合成界面 `SaveFileEdit`/`Open Settings Cancel` 与中文合成图 `保存取消设置`）、YOLO11n+OCR 合并模式；模型管理 API 已验证本地 HTTP 下载/SHA-256 校验/安装、开关开启自动安装 ppocrv4、自动生成 `yolo11n+ppocrv4` worker 命令并完成真实 `screen_detect`、关闭开关回收 worker；真实 sidecar E2E 场景 `normal`/`settings`/`tool`/`missing`/`schema`/`cancel`/`mcp`/`sse`/`sse_cancel`/`attachments` 全部 PASS。OmniParser icon_caption（1.03GiB+）及 grounding VLM 超过 500MiB 阈值暂未接入（见 2.1 模型说明）。

UI 已实测（release 构建，X11/XFCE 会话）：窗口创建与 680×460 布局、中文粘贴/渲染、多行换行与 Ctrl+Enter 发送、聊天区纯消息显示与助手消息内可折叠“思考过程”块（真实 pi 请求流式同步后默认折叠、点击展开）及独立工具调用 block、流式 provisional/自动滚动、侧栏会话列表上方任务视图入口与真实子任务/群计划动态展示、取消、重命名、会话删除二次确认（取消后保留原会话）、设置保存与重新读取、设置尺寸调整窗口、错误详情卡片、Escape/隐藏、标题栏拖动；设置页工具策略三态（拒绝/允许/自动批准）与无单选圈芯片、功能区按钮样式、workflow 依赖图；本地视觉模型分区（总开关/自动安装开关/模型勾选/大小许可证/安装状态与安装按钮，实机截图 `.cache/manual/settings_vision_models.png` 经 OCR 确认）；功能中心各标签渲染与数据加载（含十标签、`协作` 标签群计划依赖图与 `记录`/`记忆` 提案）、Bot 创建与 `对话` 建会话、MCP 启停、技能提案 `确认`、渠道创建与密钥横幅、待审批卡显示与审批、记忆提议 `确认`、授权撤销、审计记录展示、工作区路径展示。

## 7. 目录结构

```
.
├── ROADMAP.md / README.md / STATUS.md / BOT_LAUNCHER_CAPABILITY_MATRIX.md / SIDECAR_ADJUSTMENTS.md
├── config.example.json / sidecar.example.json
├── Cargo.toml / Cargo.lock            # platformd 工作区
├── platformd/
│   ├── Cargo.toml
│   └── src/
│       ├── {main.rs,app.rs,state.rs,errors.rs,helpers.rs,models.rs,auth.rs,constants.rs,crypto.rs,database.rs,engines.rs,net.rs,text.rs,recovery.rs,sessions_api.rs,capabilities_api.rs,routines_api.rs,channels_api.rs,approvals_api.rs,run_start.rs,run_dispatch.rs,config.rs,tool_calls.rs,callback.rs,run_events.rs,step_lifecycle.rs,settings_api.rs,vision.rs,vision_models.rs,a11y.rs,cron.rs,handoff.rs,mcp.rs,approvals.rs,background.rs,memory_ext.rs,browser.rs,pet.rs,platform.rs,sandbox.rs,workspace.rs}
│       ├── tools.rs + tools/{definitions,schema,media,fs_web,computer,office_media,tasks,capabilities_tools,settings}.rs
│       ├── office.rs + office/{shared,archive,docx,xlsx,pptx,pdf}.rs
│       ├── capabilities.rs + capabilities/{common,migrations,bots,skills,memories,routines,mcp,channels,prompts}.rs
│       ├── computer.rs + computer/{types,backend,screenshot,input,window,apps}.rs
│       ├── cua.rs + cua/{common,rules,control,screenshots,steps,http}.rs
│       └── advanced.rs + advanced/{acp,attachments,auto_checks,calendar,channels,collaboration,connectors,contacts,embedding,group_plans,media,memory,monitors,plugins,providers,remote,routes,schema,secrets,skills,startup,tasks,tool_defs,tool_exec,transfer,work_locations}.rs (+ group_plans/*.rs, tool_exec/*.rs)
├── visiond/                           # 独立 Rust ONNX worker crate
│   └── src/{main.rs,ocr.rs,rfdetr.rs}
├── ui/                                # 独立 GPUI 0.3.0 工作区
│   ├── Cargo.toml / Cargo.lock
│   ├── .cargo/config.toml
│   └── src/
│       ├── {main.rs,app.rs,actions.rs,chat.rs,color.rs,components.rs,graph.rs,helpers.rs,hub.rs,hub_actions.rs,hub_audit.rs,hub_forms.rs,http.rs,input.rs,messages.rs,model.rs,run_helpers.rs,settings.rs,theme.rs,types.rs,views.rs,window_helpers.rs,worker.rs}
│       ├── chat/{shell,tasks,plans,bars,approvals,composer}.rs
│       ├── hub/{shell,agent,handlers,proposals}.rs
│       ├── settings/{shell,rules,security,runtime,vision,sandbox,policy,ui,advanced}.rs
│       └── pet/{mod,state,motion,paint,view,window,tests}.rs
├── e2e/
│   ├── run-e2e.sh                     # 真实 sidecar 冒烟
│   ├── test_platformd.py              # stub sidecar 集成测试（62 项）
│   ├── mcp_test_server.py             # MCP stdio 测试服务器
│   ├── mcp_bridge_probe.py            # sidecar MCP 工具桥 E2E 探针
│   ├── acp_mock_agent.py              # 本地 ACP mock agent
│   ├── platform-normal.json
│   └── sidecar-normal.json
├── scripts/
│   ├── bot-launcher-daemon.sh
│   ├── bot-launcher-toggle.sh
│   ├── bot-launcher-emergency-stop.sh        # 急停全部电脑操作（API/脚本/i3 热键）
│   ├── bot-launcher-toggle.ps1              # Windows 启动/切换脚本
│   ├── bot-launcher-daemon.ps1              # Windows 守护进程启动脚本
│   ├── pi-mcp-bridge-filter.sh
│   └── bot-launcherd.service
└── i3/bot-launcher.conf
```

## 8. 安全与已知边界

- 配置加载强制 `listen` 为回环地址（`127.0.0.1`/`localhost`/`::1`）；管理 API 可选 `apiToken`（未配置时依赖回环信任）；`callbackToken` 与 `sidecar.token` 可选，单机场景下依赖回环信任。
- 会话工作区 UI：完整窗口输入区底部「工作区」按钮或左侧会话右键「工作目录与工作位置…」打开工作区编辑页：设置/恢复会话主工作目录（留空恢复默认），添加/移除附加工作位置并设置只读；后端 `GET /api/sessions/{id}` 返回 `workLocations`，保存后文件工具立即按新边界生效。运行中会话修改工作目录不终止已有 run，下一次工具调用按新路径边界解析。
- 数据与日志保留：`retention` 定期清理过期 callbacks/audit_log/终态 run_events/终态后台任务及日志/过期 folder_lock 并做 WAL checkpoint；监督器对 `logs/` 下单文件日志按容量轮转（默认 5 MiB × 3 份备份）。`bot-launcher doctor [--json]` 输出配置、二进制、目录可写性、sidecar 路径、健康状态、进程、日志与保留策略的脱敏诊断。
- 真实模型 API Key 使用 AES-256-GCM 加密保存到 `dataDir/secrets.vault`（主密钥 `dataDir/secrets.key` 或环境变量 `BOT_LAUNCHER_VAULT_KEY`，文件权限 0600）；不写日志、不回显，真实 Key/上游 Base URL/真实模型 ID 不下发给 sidecar。每轮 run 的随机代理令牌与随机模型别名通过 `/model-proxy` 兑换，run 结束/取消/新 attempt 作废；`modelProxy.advertiseUrl` 可配置 sidecar 可达的代理入口（默认派生自回环 `listen`）。外部 `agent-sidecar`/引擎自身日志与行为不在本项目控制内。
- 平台支持 `workflow` 多步编排（`next`/`retry`），无 workflow 时保持单步 chat；`stepAction` 契约与回调幂等/终态保护保持兼容。
- 浏览器、桌面、Office 写操作、媒体生成、后台命令、记忆/待办/提案写入等变更类工具需进入 `allowedTools` 且位于 `autoApproveTools`（或由安全等级自动生成 / 显式 Bot·群类别或工具 `permissionOverrides` 覆盖 / 审批卡批准后重试）；危险命令即使自动批准也强制审批；`settings_update` 敏感字段每次需要 fresh once 审批；公开/私网 URL 受 `sandbox.allowedDomains` 白名单和工具审批约束；无头 Chromium 可访问本机/内网 HTTP URL，仅建议在受控环境启用。pi 包装脚本隔离用户扩展/项目扩展/其他 MCP/上下文文件后，平台是 pi 唯一工具来源；未隔离时 `--no-builtin-tools` 仍会保留 extension/custom tools，这是旧配置权限看似未生效的根因。
- 审批授权（`session/bot/global`）持久化在 `tool_grants`，可在功能中心 `记录` 标签撤销；一次性审批绑定 run+工具+参数哈希并在下次逻辑调用消费；`audit_log` 记录审批、授权撤销、工具执行和 run 终态（参数/结果仅保存截断预览）；日志导出支持 `?redact=true` 递归脱敏。
- 后台命令/命令执行默认按平台选择沙箱（`sandbox.mode=auto`：Linux 有 bwrap 时启用 `workdir` 可写、其余根文件系统只读、独立 `/tmp` 与 PID 命名空间、`network=false` 时禁用网络；macOS 优先外部适配器否则 `sandbox-exec` seatbelt profile；Windows 使用 `cmd`/PowerShell 或外部适配器；缺少原生沙箱时 `auto` 回退直跑、显式 `bwrap/seatbelt/adapter` 模式返回 `SANDBOX_FAILED`）。PTY 模式在 Linux/macOS 依赖 `script`、Windows 依赖 `winpty`/`BOT_LAUNCHER_PTY_WRAPPER`；`open_app`/`open_file`/桌面工具不经过命令沙箱。域名白名单作用于平台 HTTP 工具；本机仅验证 Linux 原生运行，macOS/Windows 的沙箱与适配器通过纯函数/协议桩测试验证，未在真实 macOS/Windows 主机执行隔离；daemon 退出会终止存活后台任务，异常重启后遗留任务标记为 `lost`（`background.recoverOnStart` 可自动恢复）；日志保存在 `dataDir/background/`。
- 文件工具路径边界：所有接收路径的文件、Office、媒体、浏览器上传/下载、截图、补丁与删除工具都先规范化真实路径，再校验位于当前会话 `workdir` 或本会话 `work_locations` 内；包含 `..` 的穿越、外部绝对路径和指向外部的符号链接返回 `PATH_OUTSIDE_ROOT`，失效/不可解析的符号链接返回 `PATH_RESOLUTION_FAILED`。`work_locations.readOnly=true` 的目录允许读取、列目录、搜索和打开，但对其中目标执行 `write_file` / `edit_file` / `trash_file` / `apply_patch` / `office_create`、原地 `office_edit`/`office_convert`/`office_template`/`office_to_pdf`、`image_generation` / `video_generation`、`browser_download`、`browser_screenshot`、`screenshot` 等写入返回 `PATH_READ_ONLY`；显式写出到可写工作目录仍允许。会话 `workdir` 始终可写；目录扫描（`find_files`/`search_text`/`code_map`/`code_navigate`）跳过符号链接；`run_command` 继续由平台沙箱限制（Linux bwrap 根只读、工作目录可写）。
- Linux X11 工具通过 `DISPLAY` 操作当前桌面（自动测试使用独立 Xvfb）；Wayland/macOS/Windows 可配置 `BOT_LAUNCHER_COMPUTER_ADAPTER_CMD`（`BOT_LAUNCHER_COMPUTER_BACKEND=adapter`）接管 `screenshot/keys/pointer/ui_tree/ui_action/open_app/open_file/list_apps`（截图可带窗口/区域字段，`pointer_drag` 为拖拽动作），macOS/Windows 无适配器时原生支持基础截图/按键/打开文件/应用，窗口树与指针/窗口操作需适配器；`computer_status.adapters.features` 标明 `visionImages=false`（受只读 `agent-sidecar` MCP 纯文本工具结果桥限制，截图返回路径与元数据而非模型图像块）。Office PDF 读取依赖系统 `pdftotext`/`pdfinfo`，Office PDF 生成使用内置生成器；媒体生成依赖外部 HTTP/ComfyUI 端点配置；`BOT_LAUNCHER_*_TOKEN` 与 SecretStore 密钥仅从内存/环境读取。
- 渠道密钥只在创建响应返回一次，DB 仅保存 SHA-256；飞书/企微/Slack/微信原生入站/出站适配通过本地 HTTP 桩测试，仍只绑定本机回环 API；远程配对与 ACP 外部 Agent 通过本地回环适配器/mock agent 验证，不暴露公网、不提供真实公网中继。
- `agent-sidecar` 契约已固定 vendored 到 `vendor/agent-sidecar-contracts/`（来源 `agent_sidecar` 提交 `722f59b`，保留其 `MITNC-1.0` `LICENSE`），`platformd` 不再依赖本机绝对路径；`agent_sidecar` 源码未改动。测试/运行时仍可使用本机构建的 sidecar 二进制，便携包通过 `--sidecar-bin` 指定并随附独立许可证。

## 9. 多系统适配（Linux / macOS / Windows）

- 平台抽象：`platformd/src/platform.rs` 提供当前 OS/Wayland 识别、`PATH`+`PATHEXT` 可执行解析、默认 shell（Linux `sh -lc`、macOS `zsh -lc`、Windows `cmd.exe /C` 或 `BOT_LAUNCHER_WINDOWS_SHELL`）、PTY 包装选择与带引号命令行拆分；`/healthz` 返回 `platform` 字段，`sandbox_adapters` 返回当前平台沙箱/适配器与运行时状态。
- 沙箱：Linux 保留 `bwrap` 隔离（`BOT_LAUNCHER_BWRAP_CMD` 可覆盖多词命令）；macOS 生成 `sandbox-exec` seatbelt profile（允许系统读/执行并仅允许会话 `workdir` 写入）；Windows 通过 `cmd`/PowerShell 或配置适配器执行；通用外部适配器 `BOT_LAUNCHER_SANDBOX_ADAPTER_CMD`（以及 `BOT_LAUNCHER_WINDOWS_SANDBOX_CMD`/`BOT_LAUNCHER_MACOS_SANDBOX_CMD`）接收 stdin JSON `{command, mode, network, timeoutSeconds}` 并返回 stdout JSON，失败/非零退出带 `SANDBOX_ADAPTER_FAILED` 诊断。
- 桌面适配器：`BOT_LAUNCHER_COMPUTER_ADAPTER_CMD` 或 `BOT_LAUNCHER_COMPUTER_BACKEND=adapter` 配置外部桌面适配器，请求/响应为 JSON；Linux X11 原生 xdotool/import/xprop 保持，Wayland 截图回退到 `grim`；macOS/Windows 原生提供基础截图、按键、打开文件与应用，窗口树/指针/窗口操作通过适配器。CUA 截图按 `BOT_LAUNCHER_SCREENSHOT_RETENTION_SECS`（默认 86400s）自动清理；可选 `BOT_LAUNCHER_VISION_DETECTOR_CMD` 接入本地 YOLO/RF-DETR/OCR 检测器，输出经 `screen_detect` 文本化给模型；输入图片可经平台附件 + `StepSpec.attachments`/`attachment_args` 传给视觉模型，但 MCP 工具结果仍只传文本图像信息（`visionImages=false`）。当前已覆盖 Linux AT-SPI 无障碍元素树与元素动作（press/setValue/focus/select/scrollTo/showMenu/menu/batch）、前台确认（允许本次/本次运行允许/本应用免确认/跳过）、隐藏窗口失败自动 handoff + 恢复后重试、单前台锁、用户活动/锁屏自动等待、暂停/继续、按运行停止与急停全部（UI/API/快捷键/脚本）、通过 `ask_user` 的人工接管（continue/skip/文本回答）；相对 BotLauncher CUA 仍未覆盖：模型直接视觉图像结果（sidecar MCP 桥纯文本限制，已由 `screen_detect` 本地检测器文本化缓解）、`focus/select/scrollTo/showMenu/menu` 的逐一 E2E 证实、真实 macOS/Windows 无障碍实现（需适配器）；这些能力不改变当前单机回环与 `agent_sidecar` 只读边界。
- Linux 无障碍：`platformd` 通过 `atspi`/`zbus` 连接当前会话 D-Bus 的 `org.a11y.Bus`（自动将 `org.a11y.Status.IsEnabled` 设为 true），遍历 `org.a11y.atspi.Registry` 下目标应用的窗口元素树；无会话总线/AT-SPI bus 时 `ui_tree.treeSource` 保持 `windows` 并在 `a11yError` 说明原因，窗口列表能力不受影响。
- 外部命令与路径：MCP stdio、技能脚本、记忆提炼、外部 Agent、浏览器候选（Chrome/Chromium/Edge 在 Linux/macOS/Windows 的常见路径）、Python/JS 运行时探测、sidecar 二进制解析（含 `.exe`）均走平台抽象；`open_file` 使用 `xdg-open`/`open`/`start`；会话工作路径限制保持一致。
- UI/脚本与跨平台控制：`ui/Cargo.toml` 仅在 Linux target 启用 X11 后端，macOS/Windows 使用对应 target 的 GPUI 原生后端；`hide_window` 在 Linux 下尝试 i3 scratchpad，其他平台使用 GPUI 最小化/激活恢复。launcher 控制通道在 Unix 使用用户私有 Unix socket（`$HOME/.cache/bot-launcher.sock` / `BOT_LAUNCHER_SOCKET`，0600），Windows 使用每会话 named pipe（`BOT_LAUNCHER_SOCKET` 可覆盖管道名）；`bot-launcher-ui --toggle` 自行负责发送控制或按目标模式启动，宠物直接调用同目录 launcher，不再依赖 shell/PS1 脚本。Linux 开发脚本保留 `scripts/bot-launcher-daemon.sh`、`scripts/bot-launcher-toggle.sh` 与 `i3/bot-launcher.conf`；Windows 开发脚本 `scripts/bot-launcher-daemon.ps1`/`bot-launcher-toggle.ps1` 已委托 `bot-launcher`，正式入口为包内 `bot-launcher.exe`（托盘、全局热键、Run 自启动）。
- XFCE：`bot-launcher` 检测到 XFCE 会话时自动写入 `xfce4-keyboard-shortcuts /commands/custom/<Super><Shift>p`（从 `ui.hotkey` 解析，命令绑定当前 `bot-launcher` 与 `--config` 路径；`bot-launcher uninstall` 仅删除匹配本程序的项），并在 `xfwm4 /general/use_compositing=false` 时切换为 `true`；桌宠自身启动也检查并启用合成器。XFCE 默认 `placement_mode=center` 会忽略应用初始坐标，桌宠窗口在映射后用 `xdotool` 设置 `ABOVE/STICKY/SKIP_TASKBAR/SKIP_PAGER` 并移动到默认/自定义位置；UI 无边框透明窗口现在在 XFCE 无黑底。
- 限制：Linux x86_64 已完成原生 release 构建、完整单测、便携包 ZIP/SHA-256 校验及隔离 Xvfb 下解压烟测（监督器、platformd、sidecar、pet、快捷气泡/完整窗口/隐藏/退出、autostart、引擎探测）。Rust 纯函数/协议层已通过 `x86_64-pc-windows-gnu` `cargo check` 覆盖（platformd、supervisor、packager、launcher/pet；GPUI 资源步骤使用编译桩绕过缺失的 windres），但 Windows 原生 MSVC 链接、真实桌面托盘/全局热键、输入法、透明合成、窗口定位与 sidecar Windows 构建尚未在本机执行，需在 Windows 主机运行 `scripts\verify-windows.ps1 -Exercise` 并人工验证；CI 配置了 `ubuntu-latest` 与 `windows-latest` 的测试/构建/打包/包校验检查。

## 10. 许可证

本项目采用 **AGPLNC-1.0（Affero Copyleft + NO CLAUDE License，AGPL + No Claude）**，完整条款见 [`LICENSE`](LICENSE)。

- 对非 Excluded Party 提供 AGPL-3.0 风格的网络 copyleft 与 Corresponding Source 义务。
- 明确排除 Anthropic、PBC 及其关联方、人员、Claude 系列产品/模型和爬虫/训练/评估管线，并保留文本与数据挖掘权利。
- SPDX 自定义标识：`LicenseRef-AGPLNC-1.0`。
- 上游许可证文本：<https://github.com/l1n80x/agplnc-license>。

该协议针对特定主体附加限制，属于 source-available 网络 copyleft 许可证，不是 OSI 定义的开源许可证；第三方依赖继续适用各自许可证。
