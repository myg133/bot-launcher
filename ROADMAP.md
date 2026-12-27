# Bot Launcher 全量能力实现路线图

目标：完整覆盖 `BOT_LAUNCHER_CAPABILITY_MATRIX.md` 中所有能力以及 `README.md` / `STATUS.md` / `SIDECAR_ADJUSTMENTS.md` 识别的平台缺口；保留单机、仅回环与 `agent_sidecar` 只读边界；跨平台/远程能力通过本地适配器或桩测试验证。

验收命令：
- `cargo check --offline`
- `cargo build --release --offline`
- `cargo check --manifest-path ui/Cargo.toml --offline`
- `python3 e2e/test_platformd.py`
- 相关 `./e2e/run-e2e.sh <scenario> <port>` 真实 sidecar E2E 场景
- `BOT_LAUNCHER_CAPABILITY_MATRIX.md` 所有能力行状态为 `[x]`

## Phase 0：路线图与基线

- [x] 建立完整分阶段任务清单 `ROADMAP.md`
- [x] 记录当前基线：23 项 stub sidecar 测试、真实 sidecar 场景、能力矩阵缺口

## Phase 1：平台核心、协议与安全

- [x] 强制仅回环监听（`listen` 仅允许 `127.0.0.1` / `::1` / `localhost`），增加可选管理 API 鉴权 token 并保持本机默认可用
- [x] 配置启动体验：启动时校验并明确错误提示，扩展 `/api/settings` 与 UI 设置面板覆盖 sidecar/sandbox 等关键配置读取/更新
- [x] 平台侧多步 step 编排：支持 `next` / `retry` 回执，维护 step 状态并可继续向 sidecar 派发下一步
- [x] 权限矩阵扩展：工具分类（read/write/command/web/computer/connector/send_out）与 Bot/群类别级 `always/ask/never` 覆盖
- [x] 命令级安全审批：危险命令规则、私网 URL 审批策略、上传/发送确认、审批记录复用与审计
- [x] 例行任务预授权/拒绝：例行 run 使用预授权策略，记录拒绝与失败通知（`preauthTools` / `notifyUrl` 回环通知）
- [x] 沙箱增强：网络域名白名单（平台 HTTP 工具 + 沙箱策略）、Python/JS 运行环境适配器、Windows/macOS 沙箱适配器与本地桩测试
- [x] 后台作业恢复：重启后按配置恢复/重启可恢复任务，保存恢复链与状态（`background_recover` + `background.recoverOnStart`）
- [x] 文件附件系统：附件上传/存储/读取/提取（文本、图片元数据、PDF/Office）API、工具与 UI 入口
- [x] 安全加固测试：回环强制、鉴权、危险命令/私网审批、沙箱白名单、附件边界

## Phase 2：文件、代码、网页、浏览器、桌面、Office 工具

- [x] 文件工具补齐：`apply_patch`（受约束补丁应用）并回归 `trash_file` 等全部文件工具
- [x] 代码导航：`code_map` / `code_navigate` / `code_outline` / `code_symbols` 工作区索引与查询
- [x] 网页工具补齐：`browser_request`（HTTP 请求工具）与私网/域名策略
- [x] 浏览器增强：用户数据目录/登录态、上传、下载、Cookie 读取、多标签新建/切换、本地扩展加载
- [x] 桌面操控增强：跨平台适配器接口（X11 实现，Wayland/macOS/Windows 本地桩验证）与操作授权门控
- [x] Office 增强：模板占位替换、结构/渲染检查、PDF 生成（内置实现）

## Phase 3：记忆、知识、技能

- [x] 记忆增强：分类/作用域完善、本地 embedding 语义搜索、关系图存储与查询、冲突检测与合并建议
- [x] 项目记忆双向同步：`AGENTS.md` 区块反向入库与冲突处理
- [x] 知识库语义搜索（共享本地 embedding 检索引擎与 `/api/knowledge/search`）
- [x] 技能完整包：SKILL.md 附带文件/脚本存储、导入/更新、按 Bot 分配、技能试跑与沙箱运行环境

## Phase 4：Bot、群组、协作与任务

- [x] Bot 角色完善：角色编辑/模板、内置 17 角色库、头像/类别字段 API 覆盖
- [x] 群协作：群计划、任务分派、成员并行执行、暂停/恢复
- [x] Bot 间联系：`ask_bot` / `send_to_bot` / `read_bot_chats` 与首次授权
- [x] 子任务系统：`task_spawn` / `task_status` / `task_message` / `task_cancel` / `assign_task`，与后台任务/审批打通

## Phase 5：模型、凭据、预算、媒体、例行、工作区

- [x] Provider/模型目录：多 provider 存储、模型目录、默认模型与按 Bot 模型选择 API/设置
- [x] SecretStore：内存/环境变量/密钥适配器抽象（不落盘、不回显）与本地桩测试
- [x] 用量/费用/预算：usage 记账、价格配置、费用统计查询、预算校验与 UI/API 展示
- [x] 媒体生成增强：ComfyUI 工作流配置与提交/轮询、异步任务、视频后处理（结果文件落盘与状态查询）
- [x] 主动助理：自动检查（AutoCheck）表/API/调度器与结果通知
- [x] 工作区增强：多工作位置、工作区文件共享与写锁

## Phase 6：插件、连接器、MCP、渠道

- [x] 插件包：`.claude-plugin/plugin.json` + `.mcp.json` + skills 的安装/启用/卸载/更新
- [x] MCP 增强：remote MCP HTTP 客户端与 stdio MCP 沙箱开关，本地桩测试
- [x] 内置连接器：日历/通讯录 CRUD 工具与 API，通用连接器注册/调用适配器
- [x] 渠道原生适配器：飞书/企微/Slack/微信入站校验、消息解析与出站发送（本地 HTTP 桩测试）

## Phase 7：远程、ACP、聊天历史与 UI 收口

- [x] 远程配对/手机控制：配对码/令牌、会话同步与命令转发本地适配器/桩测试（保持单机仅回环）
- [x] ACP 客户端/服务端与外部 Agent：JSON-RPC 会话、提示、权限桥接，本地 mock agent 测试
- [x] 聊天搜索与导入导出：搜索 API、会话 JSON 导入导出、脱敏日志导出
- [x] UI 收口：设置面板新增 sandbox 模式/网络并保留高级配置字段，其他新能力通过 API/工具与功能中心 UI 覆盖

## Phase 8：全量验证与文档

- [x] 为每个新增能力补充确定性 `e2e/test_platformd.py` 测试并全部通过（32/32）
- [x] 扩展/运行真实 sidecar E2E（现有 9 个场景全部 PASS）
- [x] `cargo check --offline`、`cargo build --release --offline`、`cargo check --manifest-path ui/Cargo.toml --offline` 无错误
- [x] 更新 `BOT_LAUNCHER_CAPABILITY_MATRIX.md` 所有能力行为 `[x]`，更新 `README.md` / `STATUS.md` / `SIDECAR_ADJUSTMENTS.md` / 示例配置
- [x] 最终检查无未完成 TODO/占位/无意义 mock fallback（测试桩除外）

## Phase 9：长程任务与多 Bot 协同可靠性（已完成）

目标：把现有“有界 workflow / 群计划 / 子任务”升级为可重启恢复、失败可收敛、依赖产出可传递、结果可回传、UI 可观测的可靠长程编排。sidecar 保持无状态执行边界，主要改 `platformd` + `ui`。

### 9.1 持久化调度与群计划闭环（已完成）

- [x] group plan / task monitor 去重注册与 `platformd` 启动恢复
- [x] 群计划失败依赖级联、缺失/环依赖收敛、上游产物注入、群任务共享计划会话工作区
- [x] `group_plan` 工具自动启动；保留 API `draft`/`run` 语义
- [x] e2e：上游失败级联、依赖产出注入、重启后 group plan / task monitor 恢复
- [x] release 构建、UI 无回归、文档同步

### 9.2 断点续跑与重试

- [x] workflow 中断后从已完成步骤续跑（同 run 新 attempt/stepRunId，复用 `agentSessionId` 与 `step_outputs_json`，最多自动恢复 3 次）
- [x] 租约超时、sidecar 失败自动重试与幂等派发/取消收敛：dispatch 对不可达/5xx/429 有界 4 次重试并复用同一 `attemptId`+请求体（200/500/1000ms 退避，429 尊重 Retry-After）；成功/失败/取消更新均按 `attemptId` 条件收敛；派发期间取消在受理后补发 cancel 并本地取消；租约过期未取消且未超恢复上限时保留 run、换新 `attemptId`/`stepRunId` 重派，共享 `resume_count` 上限
- [x] 会话历史缺失（`SESSION_HISTORY_UNAVAILABLE`）降级/重建策略：清除该会话所有旧 `agent_session_id` 绑定，以新 attempt/stepRunId、无 `agentSessionId` 的全新上下文重派；恢复上限耗尽时保留错误终态但旧绑定仍被清除

### 9.3 上下文与长程状态

- [x] 工作区 plan/state 文件（`.bot-launcher/plan.json`、`.bot-launcher/state.json`、`.bot-launcher/PLAN.md`）、步骤摘要与上下文压缩（单步摘要 500 字、注入总预算 3000 字、输出预览 1200 字），按阶段注入到首步与后续 workflow step
- [x] 任务级预算/费用/循环上限与人工审批节点：会话创建支持 `taskPolicy`（`maxSteps`/`maxBudgetSeconds`/`maxCostMicros`/`requireApprovalSteps`/`approvalPrompt`），deadline/预算/成本上限随 run 持久化并在恢复/租约重试中保留；`maxSteps` 超限返回 `TASK_MAX_STEPS_EXCEEDED`；审批节点支持首步暂停（不派发）或后续步骤 `step_action=suspend`，批准后新 attempt 恢复、拒绝返回 `STEP_APPROVAL_DENIED`
- [x] 长任务审计与恢复记录：`run/resumed`、`run/recovered`（lease_expired / step_approval_granted / SESSION_HISTORY_UNAVAILABLE）、`step_approval/requested`、`task/limit_exceeded`、`group_plan/cancelled|retried` 与工作区状态文件

### 9.4 多 Bot 协作闭环与 UI

- [x] `ask_bot` 目标 Bot 终态结果回填为 `bot_messages` 回复（`read_bot_chats` 可读）
- [x] 父 Bot 通知/唤醒与群任务结果回传：`ask_bot` 回复、子任务终态与群计划终态均通知父/计划会话；父会话有活动 run 时追加通知消息，空闲时自动发起携带结果的唤醒 run（失败回退为可见通知）；群计划汇总各项任务结果回传共享会话
- [x] 群计划 cancel/retry、`maxConcurrent` 并发上限与暂停/恢复语义：`GET /api/group-plans`、`POST /api/group-plans/{id}/cancel|retry`、`GET /api/collaboration/overview`；取消会取消活动 run 并将未完成任务置 cancelled，重试重置失败/取消任务并重建 monitor
- [x] 群计划显式 timeout 终止策略：创建 API/`group_plan` 工具支持 `timeoutSeconds`（1–86400，省略或 0 表示不限）；run 计算 `deadlineAt`、resume 保留、retry 重置；`running`/`paused` 到期后标记 plan `failed` + `error=PLAN_TIMEOUT...`，取消活动任务 run、将 pending/dispatched/running 任务置 `failed` + `PLAN_TIMEOUT`，写 `group_plan/timeout` 审计并通知/唤醒计划会话；协作 UI 展示超时、截止时间与错误
- [x] launcher UI：新增“协作”标签，展示群计划（任务状态摘要、超时/截止/错误、分层依赖图节点/箭头/状态颜色/循环与缺失依赖告警，以及运行/继续/取消/重试操作）、子任务（取消）、Bot 联系人授权（允许/拒绝）与通讯录；聊天视图为 workflow 会话展示工作流依赖图（步骤链节点/箭头、运行/完成/失败/取消/待审批状态与“需审批”标记）；保留 `/api/approvals` 审批卡（含工作流审批节点）与桌宠状态
- [x] e2e/UI 测试与文档：44 项 e2e（含 P2/P3/P4、显式超时、群计划依赖图与 workflow 进度依赖图场景）、UI 14/14 单测（launcher 8 + pet 6）、真实 i3 群计划与 workflow 依赖图截图核对

## Phase 10：多系统适配（Linux / macOS / Windows，已完成主体）

- [x] 平台抽象：`platform.rs` 提供 Linux/macOS/Windows/Wayland 识别、`PATH`+`PATHEXT` 可执行解析、默认 shell（`sh`/`zsh`/`cmd.exe`/`BOT_LAUNCHER_WINDOWS_SHELL`）、PTY 包装（`script`/`winpty`/`BOT_LAUNCHER_PTY_WRAPPER`）与带引号命令行拆分；`/healthz` 增加 `platform` 字段
- [x] 沙箱跨系统：`off/auto/bwrap/seatbelt/adapter` 模式；Linux 保留 `bwrap`（支持 `BOT_LAUNCHER_BWRAP_CMD`）；macOS `sandbox-exec` seatbelt profile；Windows `cmd`/PowerShell 沙箱适配器；通用 `BOT_LAUNCHER_SANDBOX_ADAPTER_CMD` 与平台变量、stdin/stdout JSON 协议与 `SANDBOX_ADAPTER_FAILED` 诊断；`sandbox_adapters` 返回当前平台、原生能力与运行时
- [x] 桌面与外部工具：`BOT_LAUNCHER_COMPUTER_ADAPTER_CMD` 协议（`screenshot/keys/pointer/ui_tree/ui_action/open_app/open_file`）；Wayland `grim` 截图回退；macOS/Windows 原生基础截图/按键/打开文件/应用；`open_file` 跨平台（`xdg-open`/`open`/`start`）；浏览器候选、Python/JS 运行时、MCP/技能/记忆/外部 Agent 与 sidecar 启动路径跨系统解析
- [x] launcher 与脚本：`ui/Cargo.toml` 按 target 选择 GPUI 后端；`hide_window` 仅在 Linux 尝试 i3；路径展开支持 `~` 与 Windows 绝对路径；设置面板沙箱模式包含 `seatbelt`/`adapter`；`scripts/bot-launcher-toggle.sh` 增加 macOS 回退与 Linux X11 `XMODIFIERS`/`XIM_SERVERS` 自动补全，新增 `scripts/bot-launcher-daemon.ps1`/`scripts/bot-launcher-toggle.ps1`；`i3/bot-launcher.conf` 保持不变
- [x] 验证与文档：Rust 单测 10/10、UI 单测 14/14、`e2e/test_platformd.py` 45/45（含跨 OS 沙箱/PTY/桌面适配器协议场景）；`cargo build --release --offline` 与 UI release 构建通过；README/STATUS 同步
- [ ] 在真实 macOS 与 Windows 主机执行原生编译、桌面会话与安装脚本验证（当前环境仅 Linux x86_64，已完成纯函数、脚本生成与适配器协议/桩验证）

## Phase 10.1：会话管理与执行过程体验（已完成）

- [x] 会话管理：新增 `DELETE /api/sessions/{id}`（活动 run 返回 409 `SESSION_BUSY`，事务清理 messages/runs/run_events/approvals/usage/attachments/work_locations/后台任务/群计划/子任务与工作区目录）；聊天头部新增带二次确认的删除操作
- [x] 执行过程可视化：新增 `run_events` 表与会话详情 `latestRun.events`；记录排队、思考/生成中、工具调用（名称/参数/结果/错误/审批状态），回调与 SSE 工具调用统一走带幂等去重的 trace 包装
- [x] 任务与 chat 逻辑分离：对话区只渲染用户/助手消息、可折叠思考过程块、独立工具调用块和流式回答（chat 逻辑）；侧栏会话列表上方新增独立「任务」视图入口，任务归属当前选中会话并动态展示会话真实任务：子任务（`tasks.parent_session_id = 会话`，标题/状态/执行 Bot/指令/结果/错误，取消/查看子会话）、群计划（`group_plans.session_id = 会话`，步骤/依赖图及运行/暂停/继续/取消/重试）、工作流计划、完整审批卡与本轮附加信息；无计划/子任务时给出空态提示；侧栏入口显示进行中子任务/计划数量
- [x] 思考内容进入 chat 消息：`scripts/pi-mcp-bridge-filter.sh` tee 原始 pi JSONL 到 `.sidecar-work/runs/<runId>/engine-raw/`（不改 `agent_sidecar`）；platformd `thinking_tailer` 解析 `thinking_delta`/`message_end` thinking 块写入 `runs.thinking_text`，会话详情提供 `latestRun.thinkingText` 与历史消息 `thinkingText`；launcher 在助手消息内以可折叠“思考过程”块显示（运行中默认展开流式追加、完成后默认折叠，点击切换并记忆）；任务终态后清理临时 raw 文件
- [x] 对话状态去重：活动 run 不再在消息区显示“运行状态”卡片，终态结构化/错误/用量移入任务视图；失败警告气泡不再重复状态/错误文案
- [x] 设置与功能控件：移除接近单选框的 `○` 标记（未选芯片仅显示文字，选中显示 `✓`），展开/收起工具列表改为普通按钮
- [x] 工具策略三态：每个工具显示互斥的 `拒绝` / `允许` / `自动批准`；拒绝同时从允许与自动批准移除，修复只有允许/自动两态的问题
- [x] 验证：Rust 单测 10/10、UI 单测 16/16、e2e 46/46；设置页/功能区/会话删除确认截图核对

## Phase 11：工程基线与运行时优化（待办）

### 11.1 工程与发布基线

- [ ] 初始化 Git 仓库并建立可回滚基线；把 `cargo test`/release build、UI 单测/构建、`e2e/test_platformd.py`、真实 sidecar 9 场景、`shellcheck`/PowerShell 静态检查接入 CI
- [ ] 增加 macOS / Windows 原生 CI runner，执行真实 `cargo check/test` 与桌面适配器冒烟，闭环 Phase 10 未验证项
- [ ] 规范发布/重启流程：记录构建版本、启动环境（含 `XMODIFIERS`）、日志与回滚步骤
- [ ] 清理测试与缓存：e2e 启动/退出清理过期 `.cache/e2e-*`；定期归档 `.cache` 截图；日志轮转

### 11.2 Launcher / 桌宠性能

- [ ] UI 事件循环去固定 45ms 轮询，改为事件驱动或按可见/聚焦状态降频；隐藏到 scratchpad 时暂停非必要 tick
- [ ] Worker 轮询优化：复用 HTTP/1.1 keep-alive 或 SSE/长轮询；仅在需要时刷新 settings/approvals/detail；用 revision/dirty flag 替代 `Snapshot` 深拷贝与全量比较
- [ ] 会话与消息分页接口（`limit`/游标），UI 只拉最近一页并增量追加，避免每次轮询返回完整历史
- [ ] 桌宠降低待机功耗：待机低帧率、不可见/无活动任务时暂停动画；合并 80ms 动画与 100ms UI 定时器；评估把桌宠并入 launcher 或轻量渲染以降低双 GPUI 进程重复占用（当前实测 launcher ≈164 MB/2% CPU，pet ≈108 MB/6% CPU）
- [ ] 用 `/proc/<pid>/smaps` 或 profiler 定位 GPUI 字体图集/渲染缓存与业务数据占比，再决定缓存上限或进程合并方案

### 11.3 数据、安全与可维护性

- [ ] 数据保留与清理：`callbacks`/`audit_log`/旧 runs/messages/后台任务日志/临时 workspaces/attachments/媒体文件按可配置策略裁剪；补充 SQLite checkpoint/日志轮转
- [ ] 数据库迁移版本化：引入 `schema_migrations` 与顺序迁移，增加旧库升级测试，替换分散的 `PRAGMA table_info`/`ALTER TABLE` 就地迁移
- [ ] UI 支持 `apiToken`：从环境变量/启动配置读取 token 并发送 `Authorization: Bearer`，增加鉴权 E2E；之后可默认开启本地 API 鉴权
- [ ] 拆分大文件：`platformd/src/advanced.rs`（≈8.9k 行）、`platformd/src/main.rs`（≈7.3k 行）、`ui/src/main.rs`（≈7k 行）按 API/持久化/编排/渲染拆分
- [ ] 引入 clippy/rustfmt 门槛与定期依赖审计
- [ ] 跨平台健壮性：launcher 直接启动时也能检测/提示 XIM 环境；补 Wayland IME、macOS/Windows IME 实测清单
- [ ] UI 自动化冒烟与压力测试：Xvfb+i3 下覆盖启动、热键显隐、输入法切换/中文提交、发送/取消、设置保存；增加长会话/多会话/24h soak 检查 RSS/句柄/CPU 不持续增长
