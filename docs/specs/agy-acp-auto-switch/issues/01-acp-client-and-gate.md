# 01 — ACP 客户端与零目录依赖门禁探测

创建时间（北京时间） 2026-12-27-120735 · [规格 A1–A4](../spec.md)

**What to build** 在 Seren 中新增独立的 `acp` 模块与 `seren acp probe` 命令，不改现有 `dual`/`accounts` 逻辑、零触碰 `agy` 内部目录结构，完成阶段 1 四项门禁验证（离线替身 + `agy 1.6.4` 真机）。

**Blocked by** 无

**Status** ready-for-agent

**State** resolved

- [x] A1：独立启动 `agy acp --stdio` 解析 `initialize` 能力与账户级额度 RPC 声明，执行零风险 `--gemini-dir` 认证耦合探测，校验身份稳定并在存在未恢复 `.seren-recovery.json` 或活跃 `.seren-visit.json` 时拒绝启动
- [x] A2：在 `A` 的 ACP 会话活跃轮次期间并发通过 `agy usage --json` 独立查询 `B` 额度，记录真实时间窗口重叠与身份稳定性（真机 `overlapped: true`，重叠约 7.22s，返回 2 个模型组）
- [x] A3：零触碰 `daemon`/`conversations/*.db`/`presence/*.lock`，实测 3 条并发 ACP 会话 `A → B → A` 跨账号按原 ID 接续与盲测上下文（真机已交付精确负面事实：3/3 `session/load` `-32002 Session not found`、3/3 `session/resume` `-32603 Failed to read session`，未回退软链 `.db`）
- [x] A4：验证 `session/cancel` 中断与 `session/request_permission`（离线替身覆盖拒绝路径）及保守副作用判定（真机 `agy acp 1.6.4` 已确认 `cancel` 23ms 生效、`unknown_updates: 0`、`tool_call` 触发 `safe_to_auto_retry = false`；另如实记录默认策略下工作目录内写临时文件 `permission_requests: 0`、`deny_enforced: false`）
- [x] 离线替身测试、`cargo fmt --check`、`cargo check`、`cargo clippy -D warnings`、`cargo test` 全通过
- [x] 真机门禁报告与实测事实已回写 `VERIFICATION.md` 与实现提示词
