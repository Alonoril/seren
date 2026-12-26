# 03 — 带回 B 新会话

创建时间（北京时间） 2026-12-26-231747 · [规格 S6](../spec.md)

**What to build** 切回 A 后可以继续本轮 B 新建的所有会话。

**Blocked by** 02 全体空闲切换与失败恢复

**Status** ready-for-agent

**State** resolved

- [x] 包含已关闭会话，旧私有历史不共享，原件留在 B
- [x] 多轮切换不产生链接环，冲突保持 B，回滚保留访问期基线
