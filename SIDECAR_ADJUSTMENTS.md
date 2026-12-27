# agent-sidecar 调整说明（建议，不影响现有功能）

本文档只针对后续可能对 `agent_sidecar` 做的调整；当前 `agent_sidecar` 源码未被本项目修改，现有 platformd 已按回调契约完成对齐并可正常配合当前 sidecar 运行。

> 2026-12-19 状态：`agent_sidecar` 最新提交 `3136d88` 已实现：
> - P1 `step_completed` fail-closed、可选 turn 文本合并（`platform.stream_coalesce_ms`）、`{{sessionDir}}` 占位符与 `pi` 多轮推荐配置（`10de60b`）；
> - 契约 `Capabilities.modelSource`（`8a593b0`）；
> - 真实引擎 MCP 工具注入 `tool_bridge: "mcp"`：临时 MCP stdio server 暴露 `step.tools` + `complete_step`，pi 使用 `--mcp-config {{mcpConfig}} --no-builtin-tools`（`0a063e7`）；
> - 无回调交付模式 `platform.delivery: "sse"`：`GET /v1/runs/{runId}/events` 长轮询、`POST /v1/runs/{runId}/tool-result`、`POST /v1/runs/{runId}/step-action`、心跳 body `{"command":"stop"}`（`3136d88`）；默认 `callback` 模式不变。
>
> 真实 `pi 1.10.0` + `pi-mcp-adapter` 冒烟发现（不改 sidecar 源码的兼容方案已落地）：
> - pi-mcp-adapter 的 `--mcp-config` 配置中直接工具需 `MCP_DIRECT_TOOLS=platform`（sidecar 生成的 `exposure: "direct"` 是 Pi 内置字段，adapter 的 `--mcp-config` 路径不识别），否则模型调用 `mcp` 代理工具会被 sidecar 当平台工具转发而报 `TOOL_NOT_DECLARED`；
> - 即使直接暴露，`parser: "pi"` 仍会把 pi JSONL `message_end` 里的工具调用再次转发（如 `platform_get_time`）。本仓库用 `scripts/pi-mcp-bridge-filter.sh` 包装 pi：设置 `MCP_DIRECT_TOOLS=platform` 并从 `message_end` 过滤 `toolCall` 块；MCP 桥本身仍负责真实 `tool_call` 与 `complete_step`，并保留 `session`/`agentSessionId`。真实端到端单轮（调用 `get_time` 并完成步骤）、多轮（同会话第 1 轮记住验证码 7341、第 2 轮恢复并回答 7341）、工具审批（`write_note` 挂起 → 批准 once → 自动 followup 续跑保存笔记）与运行中取消（`cancelled` 收敛、无残留引擎进程）请求均已验证通过。
> - pi 的 `--session-id <id>` 只查找当前目录内的会话，sidecar 每次 attempt 使用新的 `runs/<runId>/code` cwd，导致第二次运行新建同 ID 会话文件、丢失历史。wrapper 在 `--session-dir` 中按 ID 找到已有 `*_<id>.jsonl` 后把参数重写为 `--session <绝对文件路径>`，pi 在其记录的原始 cwd 中恢复会话；多轮验证中 `work/sessions/` 仅 1 个会话文件、1 条 session 头，文件保留两轮完整历史。
> - sidecar 侧后续建议（当前只读未改）：PiParser 在 `tool_bridge=mcp` 模式下忽略引擎 JSONL 中已由 MCP 桥处理的 toolCall 块；`mcp_bridge::bridge_complete_step` 在 `step_completed` 中附带累计 usage（pi `message_end` 的 `usage` 为 `{input,output,cost.total}` 形状，需映射为契约 `inputTokens/outputTokens/cost`）；多轮 run 复用稳定 cwd 或支持传入 `--session <path>` 的会话路径占位符。
>
> 本仓库 `sidecar.example.json` 的 `pi` 模板已切换为上述已验证的 wrapper 配置；`platformd` 支持 `callback`（默认）与 `sse` 两种交付模式（配置 `sidecar.delivery`，需与 sidecar `platform.delivery` 一致），并已实现审批通过后的自动续跑（`followupRunId`）。

约束：
- 保持现有回调模式为默认，不改变既有端点、事件信封、幂等规则、重试语义与 v1/v2 兼容性。
- 所有新增能力必须可选（配置开关），现有 conformance 套件和平台兼容用例必须继续全绿。
- 不改动契约生成物 `crates/contracts` 的字段语义；如确需新增可选字段，需同步 Schema 与生成脚本。

---

## P1：`step_completed` 回执缺失 / 非 2xx 时不要按 `finish` 收尾

### 现状与证据
- `crates/server/src/lib.rs:1300-1309`：`complete_step` 在 `emit` 返回 `None` 或回执中没有 `stepAction` 时，统一 `return StepOutcome::Finish`。
- `crates/core/src/platform_client.rs:120-160`：`PlatformClient::post` 对 4xx（401/403/409/422 等）直接返回 `None`；5xx/429/网络错误重试耗尽后也返回 `None`。
- 但同一套代码对 `tool_call` 的 4xx 已经按投递失败处理，并最终收敛为 `PLATFORM_UNREACHABLE`（见 `conformance/test_streaming.py:342-363`）。

### 影响
当平台返回 401（回调 token 不匹配）、409（stale attempt/冲突）、422（协议负载错误）或平台不可达时，sidecar 会把“没有拿到回执”当成完成，进入 `settled{completed}`。这会让平台看到“completed 但没有已校验输出”，在本地 launcher 中实际表现为 `MISSING_OUTPUT`，丢失真实错误原因，也违背“不得谎报完成”的原则。
本项目在早期 platformd 返回 422 校验错误时实际触发过该路径；现在 platformd 已改为返回 HTTP 200 的 `stepAction=fail` 回执，但 sidecar 侧仍建议 fail-closed。

### 建议调整
- 区分两种“没有 stepAction”的情况：
  1. `reply == None`（回调投递失败或平台返回非 2xx）：`.await` 后返回 `StepOutcome::Fail(ProtocolError::new("PLATFORM_UNREACHABLE", ...))`，不再 `Finish`。
  2. `reply == Some(2xx)` 且 JSON 合法但无 `stepAction`：保留现有 `Finish` 语义作为 v1/旧平台兼容路径（可加可选严格开关）。
- 若希望保留平台的具体 4xx 错误码用于诊断，可让 `PlatformClient::post` 在内部错误结构里保留 status/body 摘要，但不要改变重试规则与现有 conformance 行为。

### 兼容性与测试
- 现有平台桩总是返回 2xx 回执，`Finish` 路径不变；新增失败路径只在投递失败/4xx 时触发。
- 新增用例：
  - 平台对 `step_completed` 返回 4xx / 连接拒绝 → run 以 `failed`（`PLATFORM_UNREACHABLE` 或等价错误码）收尾，不得出现 `settled{completed}`；
  - 平台返回 2xx 但无 `stepAction` → 仍按现有语义 `Finish`；
  - 原有 81 项 conformance 测试保持通过。

---

## P2（可选）：为本地 Bot Launcher 模式提供无回调地址的事件流 + 回执端点

### 动机
platformd 当前为了承接回调必须实现 `/internal/callbacks`、Bearer 校验、`callbacks` 幂等表与全局回调锁。对单机 Bot Launcher（platformd 自己拉起 sidecar）而言，回调 HTTP 服务是额外暴露面与复杂度。
`events.md` 已把 `turn / step_completed / tool_call / settled` 的载体写成“回调 / SSE”，但 Rust sidecar 当前只有回调实现，没有 SSE/轮询端点（路由见 `crates/server/src/lib.rs:1817-1832`）。

### 建议设计（可选、默认关闭）
- 配置增加 `platform.delivery: "callback" | "sse"`（默认 `callback`，现有行为不变）。
- 仅当 `sse` 模式：
  - 新增 `GET /v1/runs/{runId}/events`（SSE 或带 `after=<seq>` 的长轮询），按序号推送 `turn`、`tool_call`、`step_completed`、`settled`，保留现有信封字段与 `callbackId`；支持断线续传（`Last-Event-ID` / `after`）和 settle 后有限期保留事件。
  - 由于 `tool_call` 与 `step_completed` 需要平台裁决，新增对应回执入口（命名由 sidecar 决定）：
    - `POST /v1/runs/{runId}/tool-result`（按 `callbackId` 幂等，body 为 `ToolResultEvent`）；
    - `POST /v1/runs/{runId}/step-action`（按 `callbackId` 幂等，body 为 `CallbackReceipt` 或 `StepAction`）。
  - 心跳/租约在 `sse` 模式下也需有平台→sidecar 的续租/停止通道（可复用现有 `/v1/runs/{runId}/heartbeat` 方向或新增 lease 端点；目标是平台可以下发 `stop` 并续租）。
- `callback` 模式保持现有全部回调路径、回调 token、重试和幂等逻辑不变。

### 兼容性与测试
- 默认模式不变，所有现有端点与 conformance 测试无改动。
- 新增模式用例：SSE 事件顺序与字段与回调模式一致；断线重连不丢事件/不重复产生副作用；工具回执与 step_action 幂等重放；`stop` 能取消运行并收敛 `settled{cancelled}`。

---

## P2（真实 pi 引擎必需）：把平台工具与 `complete_step` 注入真实 `pi` 引擎

### 现状与证据
- `crates/README.md:70` 明确：“MCP 工具桥/`complete_step` 注入：未内置；当前依赖引擎/外部代理产生 `tool_call` 或输出 JSON”。
- `README.md:156-157` 说明 `tool_bridge: "stdin"` 只解决平台回执如何回到引擎，前提是引擎自己先产出 `toolCall` JSONL。
- 当前 launcher 的 fake 引擎能工作；但真实 `pi` CLI 默认只带自身内建工具（read/bash/edit/write），不会自动注册 `StepSpec.tools` 中的 `get_time/list_notes/write_note`，也不会自动产出符合 `outputSchema` 的 `complete_step`。这些内建工具还会绕过 platformd 的工具白名单/自动批准策略。

### 建议调整（可选引擎能力）
- 增加可选 `tool_bridge: "mcp"`（或针对 `pi` 的扩展注入模式）：
  - run 启动时为引擎注入一个临时 MCP 服务/扩展：暴露 `step.tools` 中声明的平台工具，以及保留工具 `complete_step`（schema = `step.outputSchema`）。
  - 引擎调用平台工具时，sidecar 走现有 `tool_call` 回调契约（或 SSE 模式的 tool-result 入口）；平台执行/拒绝后结果回给引擎。
  - 引擎调用 `complete_step` 时，sidecar 产生 `step_completed{submitted, output}`，由平台校验 schema 并返回 `StepAction`。
  - 对真实 pi 建议配合 `--no-builtin-tools`（或等价参数）避免策略外工具执行；是否禁用内建工具由引擎配置决定，默认不变。
- 保留现有 `parser: pi/codex`、`tool_bridge: "stdin"` 与 fake_agent 路径完全不变；新能力仅在显式开启时生效。

### 兼容性与测试
- 新增用例：真实/模拟 pi 引擎通过 MCP 调用 `get_time`，平台策略拒绝 `write_note`（`APPROVAL_REQUIRED`）时错误返回给模型，最终 `complete_step` 输出通过 schema 校验；
- 未启用 bridge 时仍走原路径；现有 fake_agent 的 `tool_bridge: "stdin"` 测试不变。

---

## P2（真实引擎体验）：多轮会话续跑与 pi 配置建议

- 当前 platformd 每次用户消息都是一个新 run，只把当前用户消息放进 `StepSpec.instruction`/`input`；多轮上下文依赖 platformd 持久化的 `runtime.agentSessionId` 和 sidecar 的“会话历史校验 + `resume_args`”机制（sidecar 有效）。
- 但 sidecar 示例配置的 pi 命令使用 `--no-session`，真实 pi 不会续跑历史会话；每个消息会是全新上下文。
- 建议 sidecar 侧：
  - 给出/验证 `pi` 的多轮推荐配置，例如去掉 `--no-session` 并配置 `resume_args: ["--session-id", "{{agentSessionId}}"]`（具体参数以 pi CLI 行为为准），确保首次运行上报 `session.id`、后续运行能带同一 `agentSessionId` 恢复；
  - 或明确文档说明：若平台不传 `agentSessionId`，sidecar 每 run 启动新引擎上下文。
- 如果 sidecar 侧确认 pi 的 `--session-id` 不能稳定恢复，则由 platformd 在 instruction 中附带最近若干条会话历史作为降级方案（platformd 侧改动，不需要改 sidecar）。

---

## P2（性能，可选）：合并 token 级 `turn` 回调

- 现状：pi parser 是 token 级，`crates/server/src/lib.rs:1126-1140` 对每条文本增量都发一次 HTTP 回调；本地 platformd 每个回调都要加锁、写 DB 的 `provisional_text`。
- 建议：增加可选 `platform.stream_coalesce_ms`（默认 0 = 关闭）与最大合并字节数；在窗口内合并连续的 `turn` 文本增量，保持 `display`/`stopReason`/`engine`/`agentSessionId` 语义不变。契约明确客户端不得假设逐字粒度，因此兼容；默认配置下行为不变。

---

## 不需要改动/必须保持的部分

- 默认回调模式、回调地址配置、回调 token 校验、`callbackId` 幂等语义与重试策略不变。
- 事件信封字段、`StepAction` / `HeartbeatReceipt` / `ToolResultEvent` / `SettledEvent` 形状不变。
- `step_completed` 2xx 回执的 `finish/fail/retry/next/suspend` 解读、`callbackId` 重放原回执、异体 409 等现有行为保持不变。
- 当前 launcher 的 platformd 不依赖上述可选项即可工作；sidecar 侧 P1、MCP 工具桥、turn 合并、`{{sessionDir}}` 与 SSE 交付已落地；平台侧已接入 `platform.delivery=sse` 事件流/回执客户端、审批自动续跑、bubblewrap 沙箱、PTY 后台任务以及 `ROADMAP.md` 全量能力（命令级危险审批、多步编排、本地回环远程/ACP/原生渠道适配等）。剩余仅环境相关的人工联调：真实 i3 会话与真实 `pi` 模型请求（受“不改系统配置/不发起外网付费调用”边界约束，需用户另行授权）。
