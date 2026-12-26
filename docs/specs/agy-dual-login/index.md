# Seren 双账号切换

[规格](spec.md) · [实现与验收](../../../.scratch/implement-01-02-03-04-agy-dual-login.md) · 2026-12-26-231747

| 工单 | 直接前置 |
|---|---|
| [01 双登录与独立额度](issues/01-quota.md) | 无 |
| [02 全体空闲切换与失败恢复](issues/02-switch.md) | 无 |
| [03 带回 B 新会话](issues/03-return.md) | 02 全体空闲切换与失败恢复 |
| [04 三终端集成验收](issues/04-live.md) | 01 双登录与独立额度、03 带回 B 新会话 |
| [05 双重失败后自动等待原服务](issues/05-auto-recovery.md) | 02 全体空闲切换与失败恢复、03 带回 B 新会话 |

新增 · 2026-12-27-011345 · [自动恢复实现与验收](../../../.scratch/implement-05-auto-recovery.md)

新增 · 2026-12-27-013306 · [06 重启接管](issues/06-restart.md)，直接前置 05。[验收](../../../.scratch/implement-06-restart.md)

新增 · 2026-12-27-073314 · [07 目录操作中断后自动回到原账号](issues/07-directory-recovery.md)，直接前置 06。[验收](../../../.scratch/implement-07-directory-recovery.md)
