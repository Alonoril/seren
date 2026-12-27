# Seren 多账号 ACP 自动切换

[规格](spec.md) · [讨论原文](../../grill-me/2026-12-27-114611-agy-acp-auto-switch.md) · 2026-12-27-120735

| 工单 | 直接前置 | 状态 |
|---|---|---|
| [01 ACP 客户端与零目录依赖门禁探测](issues/01-acp-client-and-gate.md) | 无 | `ready-for-agent` / `resolved` |
| [02 标准 stdio 代理与自动切号队列](issues/02-acp-proxy-and-auto-switch.md) | 01 | `ready-for-agent` / `claimed` |
| [03 故障恢复与三会话双向实测](issues/03-acp-recovery-and-live-acceptance.md) | 02 | `ready-for-agent` / `claimed` |

阶段 1 实现提示词：[implement-01-agy-acp-gate.md](../../../.scratch/implement-01-agy-acp-gate.md)

阶段 2 实现提示词：[implement-02-03-agy-acp-proxy.md](../../../.scratch/implement-02-03-agy-acp-proxy.md)
