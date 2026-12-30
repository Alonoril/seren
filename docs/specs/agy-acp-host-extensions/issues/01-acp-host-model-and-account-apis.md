# 01 — 宿主模型查询、跨切号模型保持与账号池摘要 API

创建时间（北京时间） `2026-12-30-233800` · [规格 S1、S2、S4](../spec.md)

**What to build** 在不引入任何新第三方依赖且保持现有 `dual` / `accounts` / `seren acp` 行为不变的前提下，为 `AcpProxyEngine` 扩展宿主内嵌所需的模型与账号池 Rust API：
1. `refresh_models(&self, account: &AccountId) -> Result<ModelSnapshot>`：复用 `AccountPool::models` 返回带 `family` / `effort` 的模型快照，允许与活跃轮次并行调用。
2. `set_session_model(&self, logical_id: &str, model_id: &str) -> Result<()>`：在 `SessionStore` 中持久化逻辑会话期望模型，下发至当前底层 `agy acp`（先核实 `agy 1.6.4` ACP 实际协议字段），并在自动/手动切号后目标账号首次绑定该逻辑会话时自动重新应用，确保不静默回退默认模型。
3. `account_summaries(&self) -> Result<Vec<AccountUiSummary>>` 与 `refresh_all_quotas(&self)`：仅返回脱敏邮箱（`IdentityVisibility::Masked`）、别名、健康状态与缓存/刷新的 `5h`/`weekly` 配额快照；单账号失败不影响其余账号。
4. `update_config(&self, config: AcpAutoSwitchConfig) -> Result<()>`：支持热更新自动切号开关、优先级队列、低额度阈值和 `quota_ttl`，并确保仅存在主号 `A` 时无缝降级不报错。

**Blocked by** 无

**Status** ready-for-agent

**State** open

- [ ] S1：`seren/Cargo.toml` 无新增依赖，`cargo fmt --check`、`cargo clippy --locked --all-targets -- -D warnings`、`cargo test --locked` 全部通过
- [ ] S2：替身测试与真机 `agy 1.6.4` 验证 `refresh_models` 返回带 `family`/`effort` 的模型快照；`set_session_model` 生效且在 `A → B` 切号后自动重新应用所选模型
- [ ] S4：`account_summaries` 严格仅输出脱敏邮箱；`refresh_all_quotas` 容忍单账号失败；`update_config` 热更新调度策略生效；单账号池正常启动并优雅降级
- [ ] 保持 `seren/src/acp/stdio_server.rs` 向后兼容（可选补充 `seren/models` 与 `seren/accounts` RPC 转发，不破坏现有方法）
