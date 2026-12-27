# 02 — 标准 stdio 代理与自动切号队列

创建时间（北京时间） 2026-12-27-120735 · [规格 A5–A7](../spec.md)

**What to build** 基于工单 01 实测门禁结论，定案跨账号会话接续策略（纯官方原 ID 接续 / 代理层 ID 映射 + 上下文迁移 / 最小会话共享），实现完整的 `seren acp` stdio 代理与 Rust API：全局单活全体空闲切换、N 账号优先级队列、TTL 额度缓存与低阈值预警、ACP 额度耗尽即时切号、冷却回切、手动切号、权限审批与 `session/cancel` 透明透传、保守副作用暂停上报。

**Blocked by** [01 ACP 客户端与零目录依赖门禁探测](01-acp-client-and-gate.md)

**Status** ready-for-agent

**State** claimed

- [x] 确认阶段 1 A3 门禁结论并选定跨账号接续策略（用户已拍板方案 1：代理层稳定逻辑会话 ID + 纯内存增量 `[Seren Handoff Context]` 注入，零内部目录依赖）
- [x] A5：`seren acp` 标准 stdio 代理及 Rust API 支持全局单活与并发会话排队整体切换（离线替身已验证通过，待真机 A9 复验）
- [x] A6：支持优先级队列（`A → B → C`）+ TTL 额度缓存 + 低阈值预警 + 额度耗尽即时切号 + 冷却回切 + 手动切号（离线替身已验证通过，待真机 A9 复验）
- [x] A7：透明透传权限审批与 `session/cancel`，保守副作用暂停上报且不静默重放（离线替身已验证通过，待真机 A9 复验）
