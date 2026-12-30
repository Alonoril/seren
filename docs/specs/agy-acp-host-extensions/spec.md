# Seren · 面向宿主内嵌的 ACP 引擎扩展规格

创建时间（北京时间） `2026-12-30-233300`

[讨论原文](../../grill-me/2026-12-30-225730-agy-cli-agent-ui-seren.md) · [多账号 ACP 基础规格](../agy-acp-auto-switch/spec.md) · [Raglo 侧配套规格](../../../raglo/docs/specs/agy-cli-agent-ui/spec.md) · [领域术语](../../../CONTEXT.md)

## 新增 · 2026-12-30-233300 · 目标

为支持 Raglo 将 `seren` 作为 Rust crate 直接嵌入 `raglo-pty` 进程内调用 `AcpProxyEngine` 与 `AccountPool`，在**不破坏既有 `dual`、`accounts` 与 `seren acp` 行为**的前提下，为 `AcpProxyEngine` 补齐宿主 UI 所需的强类型 Rust API（并保持与 `seren acp` stdio 协议向后兼容）。

## 新增 · 2026-12-30-233300 · 架构与约束

- **零新增外部依赖**：保持 `seren/Cargo.toml` 现有依赖集合、`edition = "2024"`、`unsafe_code = "forbid"` 与 `too_many_lines = "deny"`，确保 `raglo` workspace 通过 path 依赖无缝引入且支持 `--offline --locked`。
- **隐私与凭据红线不变**：所有返回给宿主的账号信息默认仅暴露脱敏邮箱（`IdentityVisibility::Masked`），禁止在日志、错误文本或持久化状态中写入明文邮箱、OAuth 凭据或对话原文。
- **单账号无缝降级**：当账号池仅存在主号 `A`（未登记 `B` 等扩展账号）时，`AcpProxyEngine` 正常启动并提供模型查询、用量查询与 ACP 会话服务；自动切号队列长度为一时不触发切号，额度耗尽返回 `ExhaustedNoAlternative`。

## 新增 · 2026-12-30-233300 · 需扩展的 Rust API 与协议能力

### 1. 模型与思考强度管理（跨切号保持）

- `AcpProxyEngine::refresh_models(&self, account: &AccountId) -> Result<ModelSnapshot>`：复用 `AccountPool::models` 获取指定账号的模型列表（含 `id`、`display_name`、`family`、`effort`），支持与活跃 ACP 轮次并行查询。
- `AcpProxyEngine::set_session_model(&self, logical_id: &str, model_id: &str) -> Result<()>`：在 `SessionStore` 中记录逻辑会话的期望 `model_id`（以及思考强度对应 ID），通过 `AcpTransport` 下发给底层 `agy acp`（先核实 `agy acp 1.6.4` 的 `session/set_model` / `session/set_config_option` 实际方法名与参数；若协议仅在建会话或配置选项生效则做统一封装）。
- **跨账号切号保真**：当自动或手动切号后，目标账号首次绑定/新建该逻辑会话的 `native_session_id` 时，引擎自动重新应用该逻辑会话记录的 `model_id`，避免切号后静默回退到默认模型。

### 2. 账号池只读摘要与配额快照

- `AcpProxyEngine::account_summaries(&self) -> Result<Vec<AccountUiSummary>>`：返回账号池内全部账号的 `id`、`alias`、`masked_email`、`is_primary`、`is_active`、`health`（就绪/未登录/冷却中）及最近一次缓存的 `Snapshot`（含 `5h` 与 `weekly` 窗口剩余比例与 `reset_time`）。
- `AcpProxyEngine::refresh_all_quotas(&self) -> Vec<(AccountId, Result<Snapshot>)>`：并发或顺序刷新账号池中所有已登录账号的额度快照，单账号失败不影响其他账号返回。
- `AcpProxyEngine::update_config(&self, config: AcpAutoSwitchConfig) -> Result<()>`：支持宿主在设置页修改自动切号开关、优先级队列、低额度阈值和 `quota_ttl` 后热更新调度器，无需重启活跃 ACP 进程。

### 3. ACP 实时事件与 `available_commands_update` 透传

- 在 `AcpTransport` 与 `AcpProxyEngine` 中新增结构化事件解析辅助类型 `AcpUiEvent`（或提供原始 `Value` + 强类型解析器），覆盖：
  - `AvailableCommands(Vec<AcpCommandInfo>)`：捕获 `agy acp` 推送的 `available_commands_update`（名称、描述、来源/类别元信息），供宿主区分 `/` 内置 slash 命令与 `$` 已安装 skills。
  - `TextDelta(String)`、`ThoughtDelta(String)`、`ToolCall` / `ToolCallUpdate`、`TurnUsage`、`SessionInfo`。
  - `AccountSwitched { from, to, reason }`、`Recovery(AcpRecoveryEvent)`：供宿主 UI 实时刷新顶部账号徽标与轻量提示条。

### 4. 多模态提示词与权限模式辅助

- 扩展 `AcpProxyEngine::prompt_session_blocks`（保留原 `prompt_session` 兼容）：支持传入文本与图片附件块（ACP `prompt` content blocks），在无图片时与纯文本行为完全一致。
- 提供权限模式策略映射辅助函数（对应宿主的 `自动` / `询问` / `只读` 三档）：
  - `自动`：对 `session/request_permission` 自动匹配 `allow` 选项；
  - `询问`：透传给宿主 `on_permission` 回调由用户审批；
  - `只读`：仅放行明确只读类工具或一律返回 `reject_permission_result`（需在工单阶段结合 `agy acp 1.6.4` 实际 `permission` payload 校验）。
- 明确区分 `AcpPromptFailureKind::PausedAfterSideEffect` 与普通错误，暴露可读摘要与可切号目标，支持宿主展示「切号后手动重试」而不静默重放。

## 新增 · 2026-12-30-233300 · 验收场景

| 编号 | 可观察结果 |
|---|---|
| S1 | `raglo-pty` 引入 `seren` path 依赖后，全仓 `cargo fmt --check`、`cargo clippy --locked --all-targets -- -D warnings`、`cargo test --locked` 均通过，且 `seren/Cargo.toml` 无新增第三方依赖。 |
| S2 | 在 mock ACP 与真机 `agy 1.6.4` 中验证：`refresh_models` 返回带 `family`/`effort` 的模型快照；`set_session_model` 生效且在 `A → B` 自动/手动切号后仍保持所选模型。 |
| S3 | 验证 `available_commands_update` 被完整捕获并传递给宿主，不触发 `TurnSideEffectTracker` 误判为未知副作用。 |
| S4 | 验证 `update_config` 热更新优先级、低额度阈值和 `quota_ttl` 生效；单账号环境下自动降级不报错。 |
| S5 | 验证 `PausedAfterSideEffect` 返回结构化错误与候选账号，绝不静默重放；`自动 / 询问 / 只读` 三档权限回调映射符合预期。 |
