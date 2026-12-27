# Seren 多账号模型与用量查询及 N 账号切换

[规格](spec.md) · [讨论原文](../../grill-me/2026-12-27-114400-multi-account-query.md) · [实现与验收](../../../.scratch/implement-01-02-03-04-05-06-multi-account-query.md) · 2026-12-27-115415

| 工单 | 直接前置 |
|---|---|
| [01 N 账号注册表、别名脱敏与安全删除](issues/01-account-registry.md) | 无 |
| [02 模型列表解析与增强用量快照](issues/02-models-and-quota.md) | 01 N 账号注册表、别名脱敏与安全删除 |
| [03 并发总览查询与脱敏 CLI](issues/03-concurrent-overview.md) | 02 模型列表解析与增强用量快照 |
| [04 N 账号任意直切与会话枢纽](issues/04-multi-switch.md) | 01 N 账号注册表、别名脱敏与安全删除、03 并发总览查询与脱敏 CLI |
| [05 N 账号切换中断回滚与日志 v3](issues/05-multi-recovery.md) | 04 N 账号任意直切与会话枢纽 |
| [06 A/B 实机复验与边界记录](issues/06-live-verification.md) | 03 并发总览查询与脱敏 CLI、05 N 账号切换中断回滚与日志 v3 |
