# 02 — ACP 事件解析、多模态提示词与权限模式辅助

创建时间（北京时间） `2026-12-30-233800` · [规格 S3、S5](../spec.md)

**What to build** 为 `AcpTransport` 与 `AcpProxyEngine` 补充宿主 UI 所需的实时事件解析、多模态输入与权限/副作用安全映射：
1. 新增结构化 `AcpUiEvent` 解析器（或回调封装），完整捕获并传递 `available_commands_update`（含名称、描述与来源/类型元信息，区分内置 slash 命令与 skill）、`agent_message_chunk`、思考增量、`tool_call` / `tool_call_update`、`usage_update`、`session_info_update` 以及 `AccountSwitched` / `Recovery` 事件；确保 `available_commands_update` 不会被 `TurnSideEffectTracker` 误判为副作用。
2. 新增 `prompt_session_blocks`（保留原 `prompt_session` 兼容），支持传入文本与图片 content blocks，纯文本场景与原行为完全一致。
3. 新增宿主权限模式辅助策略（对应 `自动` / `询问` / `只读` 三档），结合 `agy 1.6.4` 的 `session/request_permission` payload 验证允许、透传审批与拒绝/只读行为。
4. 完善 `AcpPromptError` 在 `PausedAfterSideEffect` 场景下的结构化字段（含当前账号、可选推荐切号目标与可读原因），严格保证不静默重放。

**Blocked by** [01 宿主模型查询、跨切号模型保持与账号池摘要 API](01-acp-host-model-and-account-apis.md)

**Status** ready-for-agent

**State** open

- [ ] S3：替身测试验证 `available_commands_update` 被完整解析并透传给宿主，`TurnSideEffectTracker` 对其保持 `side_effect_observed = false`
- [ ] `prompt_session_blocks` 支持文本与图片块发送，既有 `prompt_session` 调用方与测试零回归
- [ ] S5：`自动 / 询问 / 只读` 三档权限模式映射通过单元测试与 `agy 1.6.4` payload 校验
- [ ] S5：`PausedAfterSideEffect` 返回结构化错误与候选切号目标，绝不静默重放
- [ ] 全仓 `cargo fmt --check`、`cargo clippy --locked --all-targets -- -D warnings`、`cargo test --locked` 通过
