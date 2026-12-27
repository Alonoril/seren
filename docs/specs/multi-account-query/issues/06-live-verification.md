# 06 — A/B 实机复验与边界记录

创建时间（北京时间） 2026-12-27-115415 · [规格 M9](../spec.md)

**What to build** 在本机现有真实账号 `A`/`B` 和官方 `agy 1.6.4` 上复验多账号并发模型与用量查询、邮箱脱敏/`--show-email`、既有 `profiles/B` 兼容及 `A ↔ B` 切换回归，并将验证结果与第 3 账号未验证边界写入 `VERIFICATION.md`。

**Blocked by** 03 并发总览查询与脱敏 CLI、05 N 账号切换中断回滚与日志 v3

**Status** ready-for-agent

**State** resolved

- [x] 实机运行多账号并发 `models` + `quota` 查询，覆盖 `A` 忙碌时查询 `B`，核对返回模型条目、双窗口用量与原生说明字段
- [x] 实机核对 CLI 默认输出脱敏邮箱、`--show-email` 输出内存中原始邮箱，以及 `accounts.json` / 访问期清单 / 恢复日志无明文邮箱
- [x] 实机核对现有 `profiles/B` 平滑兼容与 `A → B → A` 切换回归（原终端保留会话与进程，结束时回到空闲的 `A`）
- [x] 在 `VERIFICATION.md` 记录脱敏实测证据，并明确标注第 3 个真实账号及真实 `B → C` 直切为「离线替身已覆盖，实机待第 3 账号补充」
