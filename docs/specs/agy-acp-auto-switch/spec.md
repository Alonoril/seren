# Seren · 多账号 ACP 自动切换

创建时间（北京时间） 2026-12-27-120735

[讨论原文](../../grill-me/2026-12-27-114611-agy-acp-auto-switch.md) · [领域术语](../../../CONTEXT.md) · [现有双账号规格](../agy-dual-login/spec.md)

## 新增 · 2026-12-27-120735 · 目标

在不改动 Seren 现有 `dual` / 共享服务和 `accounts` 逻辑的前提下，于 Seren 内新增独立的 **多账号 ACP 自动切换** 能力，对外同时提供：

1. 无 UI 的 Rust 模块 API（供 Raglo 等宿主集成）；
2. 标准 ACP stdio 代理子命令 `seren acp`（供 Orca、Zed 等标准 ACP 客户端直接接入）。

账号模型支持 N 个账号（`A`、`B`、`C`…），首版使用现有已授权的 `A` 和 `B` 完成双向实测。各账号凭据仍由未修改的官方 `agy` 独立管理。

## 新增 · 2026-12-27-120735 · 约束与共存规则

- **不改既有逻辑**：保持 `src/dual*`、`src/accounts*`、`src/agy.rs` 的业务行为不变；仅在 `src/lib.rs` 导出 `acp` 模块、在 `src/main.rs` 新增 `acp` 子命令分发。
- **目录与锁共存**：复用 `AccountPool::default_root`（`~/Library/Application Support/Seren`），`A` 沿用当前 `$HOME`，额外账号位于 `~/Library/Application Support/Seren/profiles/<id>`。复用账号池锁，若检测到未恢复 `.seren-recovery.json` 或活跃 `.seren-visit.json`，拒绝启动 ACP 探测或代理，防止与 `seren dual` / `seren account` 冲突。
- **零凭据与隐私红线**：不得导出、复制或修改 OAuth 凭据与钥匙串；日志、报告和文档禁止写入明文邮箱、凭据、授权链接、提示词原文或模型原始输出。
- **无新增依赖**：保持 `Cargo.toml` / `Cargo.lock` 不变，支持 `--offline --locked` 构建与测试。
- **两阶段门禁**：阶段 1 严禁触碰 `daemon` 软链、`conversations/*.db`、`presence/*.lock` 等 `agy` 内部目录结构，如实验证纯官方 ACP 跨账号接续能力。若证实纯官方无法跨账号按原 ID 加载会话，先输出精确负面事实报告，经人工确认方案后再进入阶段 2。

## 新增 · 2026-12-27-120735 · 用户故事

1. 作为用户，我希望保留现有 `seren dual` 能力的同时，在 Seren 中直接获得支持多账号的 `seren acp` 代理。
2. 作为宿主开发者，我希望先用真实 `agy 1.6.4` 核实纯官方 ACP 能否免内部目录依赖地跨账号按原 ID 接续 3 条会话，再决定阶段 2 接续实现。
3. 作为用户，我希望在 `A` 通过 ACP 执行任务时仍能通过官方 `agy usage --json` 独立刷新 `B` 的额度。
4. 作为用户，我希望按优先级队列（如 `A → B → C`）自动选号，支持轮次前低阈值预警、ACP 额度耗尽即时切号、冷却回切和手动切号。
5. 作为用户，我希望同一时刻只激活一个账号的 `agy acp`，触发切换时等待其他并发会话结束当前轮次并排队新输入，再将全部会话整体切换。
6. 作为用户，我希望权限审批和 `session/cancel` 原样透传；本轮内一旦出现任意工具调用、权限审批或未知非纯文本步骤，遇额度耗尽绝不自动切号重放，改为暂停并上报。
7. 作为用户，我希望切号失败自动回滚并退避重试原账号，底层 `agy acp` 意外退出自动拉起重连，且 `seren acp` 重启后能凭无敏感信息的极简恢复日志接管恢复，绝不自动重发未确认消息。

## 新增 · 2026-12-27-120735 · 验收场景

### 阶段 1 · 零内部目录依赖门禁（本轮范围）

| 编号 | 可观察结果 |
|---|---|
| A1 | 多账号 `agy acp --stdio` 可独立启动并完成 `initialize` 能力核验（记录是否声明账户级额度 RPC 与 `session/load` / `session/resume` / `session/list` / `auth` 能力）；探测前后校验账号身份稳定；检测到未恢复 `.seren-recovery.json` 或活跃 `.seren-visit.json` 时拒绝启动。 |
| A2 | `A` 的 ACP 会话处于活跃轮次期间，`B` 通过官方 `agy usage --json` 独立读取额度快照；记录时间窗口是否实际重叠（绝不伪造重叠），结束后核实两账号身份未漂移。 |
| A3 | 严格零触碰 `daemon`、`conversations/*.db`、`presence/*.lock` 等内部文件，在隔离工作目录测试 3 条并发 ACP 会话 `A → B → A` 免重登切换、保留原会话 ID 和盲测上下文。同时执行零风险 `--gemini-dir` 认证耦合探测（仅使用同账号 `HOME` + `$TMPDIR` 空临时目录调 `session/list`，绝不向 `B` 传 `A` 的真实 `.gemini`）。若纯官方无法按原 ID 跨账号加载，精确输出 `cross_account_load_supported = false` 与 JSON-RPC 错误码/分类，不回退软链 `.db`。 |
| A4 | 验证 `session/cancel` 能中断长文本输出并核对身份不变；验证 `session/request_permission` 与保守副作用追踪（回调一律拒绝不执行写操作）：只要本轮出现工具调用、权限审批或未知非纯文本步骤即置 `side_effect_observed = true` 且 `safe_to_auto_retry = false`；仅纯文本阶段遇额度耗尽时 `safe_to_auto_retry = true`。 |

### 阶段 2 · 完整多账号 ACP 代理与自动切换（待 A3 门禁定案后开放）

| 编号 | 可观察结果 |
|---|---|
| A5 | `seren acp` 提供标准 stdio JSON-RPC 代理及对应 Rust API；全局单活账号，触发切号时等待全部并发会话结束当前轮次（期间排队新输入）再整体切换。 |
| A6 | 支持优先级队列（`A → B → C`）+ TTL/后台 `agy usage --json` 额度缓存 + 可配低阈值预警 + ACP 额度耗尽即时切号 + 冷却/重置时间记录与回切 + 手动切号。 |
| A7 | 透明透传权限审批与 `session/cancel`；本轮出现工具调用/审批/未知步骤后遇额度耗尽暂停上报，不静默重放。 |
| A8 | 覆盖切号失败自动回滚与退避重试原账号、底层 `agy acp` 崩溃自动拉起重连、极简不含敏感信息的重启恢复日志（不重发未确认消息）。 |
| A9 | 完成 3 会话双向实测（含 `B` 新建会话带回 `A` 与故障注入恢复）。 |

## 新增 · 2026-12-27-120735 · 阶段 1 范围外

- 本轮不实现阶段 2 的 `seren acp` 完整代理转发、优先级队列调度、自动切号状态机与重启恢复日志。
- 本轮不修改 Raglo UI，不触碰 `daemon` 软链或 `.db` 共享逻辑，不自行登录/登出真实账号。

## 修改 · 2026-12-27-140253 · 阶段 2 定案（方案 1 · 零内部目录依赖）

阶段 1 A3 真机门禁证实：纯官方 `agy acp 1.6.4` 在独立 `$HOME` 且零内部目录共享下，3/3 `session/load` 返回 `-32002 Session not found`、3/3 `session/resume` 返回 `-32603 Failed to read session`。用户于 `2026-12-27-140253` 拍板 **方案 1（零内部目录依赖）**，开放工单 02 与工单 03：

- **稳定逻辑会话 ID**：`seren acp` 代理层对外固定返回稳定逻辑 `sessionId`，对内维护 `{logical_id → (account, native_session_id)}` 映射。彻底摆脱 `daemon` 软链、`conversations/*.db`、`presence/*.lock` 和 `lsof` 依赖。
- **增量上下文迁移**：对话历史仅保存在纯内存中（永不落盘）。切号本身不额外发送模型请求；某账号首次或重新接管某逻辑会话时，在下一条真实 `session/prompt` 前置紧凑的 `[Seren Handoff Context]`，补齐该账号尚未同步的历史轮次。
- **全局单活与并发排队**：同一时刻只运行一个账号的 `agy acp` 进程；切号（自动或手动）时设置 draining 排队新输入，等待全部在途轮次结束后再切换。
- **优先级队列与保守安全切**：按优先级队列（默认注册表顺序，主号 `A` 优先）选号；结合 TTL 缓存的 `agy usage --json` 做轮次前低阈值预警，支持 ACP 额度耗尽/限流报错即时切号与冷却回切。本轮一旦出现工具调用、权限审批或未知非纯文本步骤即禁止自动重放，暂停并上报。
- **极简重启恢复日志**：在 `~/Library/Application Support/Seren/.seren-acp-state.json`（权限 `0600`）仅保存版本、当前账号、阶段（`Ready` / `Switching` / `Recovering`）和无敏感逻辑会话映射（绝不含邮箱、凭据、提示词或对话内容）。覆盖切换失败回滚退避重试、底层 `agy acp` 意外崩溃自动拉起重连，以及代理进程重启后的状态接管（绝不自动重发未确认消息）。
- **标准 stdio 代理与扩展**：`seren acp` 完整支持 `initialize`、`session/new`、`session/load`、`session/resume`、`session/list`、`session/close`、`session/prompt`、`session/cancel`，以及管理扩展 `seren/status`、`seren/switch`、`seren/quota`。
