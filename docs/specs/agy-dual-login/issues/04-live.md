# 04 — 三终端集成验收

创建时间（北京时间） 2026-12-26-231747 · [规格 S5、S6](../spec.md)

**What to build** 用三个真实终端验证集成后的账号、额度与会话连续性。

**Blocked by** 01 双登录与独立额度、03 带回 B 新会话

**Status** ready-for-agent

**State** resolved

- [x] 核对 A → B → A 的 PID、会话 ID、随机标记与额度对照
- [x] 在 B 创建并关闭会话，回到 A 按原 ID 恢复上下文
