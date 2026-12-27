$mattpocock-skills:implement

创建时间（北京时间） 2026-12-27-120735

基线 `1b6a478`（保留工作区已有未提交的 `multi-account-query` 改动不变）。完成[规格 A1–A4](../docs/specs/agy-acp-auto-switch/spec.md) 和[工单 01](../docs/specs/agy-acp-auto-switch/issues/01-acp-client-and-gate.md)。

## 实现范围

1. 新增 `src/acp/`（`tracker.rs`、`protocol.rs`、`gate.rs`）、`src/acp.rs`、`src/acp_cli.rs`。
2. 仅在 `src/lib.rs` 导出 `acp` 模块、在 `src/main.rs` 新增 `acp` 子命令分发，不动 `src/dual*`、`src/accounts*`、`src/agy.rs`。
3. 严禁触碰 `daemon` 软链、`conversations/*.db`、`presence/*.lock`；严禁新增 Cargo 依赖；严禁在日志/报告中落盘明文邮箱、凭据、提示词或模型原始输出。
4. 新增 `tests/mock-acp.sh` 与 `tests/acp_gate.rs` 覆盖 A1–A4。

## 验证要求

1. 通过 `agent-cargo` 执行 `cargo fmt --check`、`cargo check --offline --locked --all-targets`、`cargo clippy --offline --locked --all-targets -- -D warnings`、`cargo test --offline --locked`。
2. 在确认本机 `A`、`B` 已登录且身份不同、无活跃共享服务、无未恢复 `.seren-recovery.json` / `.seren-visit.json` 后，运行 `seren acp probe all A B --sessions 3`。
3. 阶段 1 门禁完成后停下来汇报事实，待用户确认阶段 2 接续方案后再实施工单 02/03。

## 验收结果

### 2026-12-27-121708 · 阶段 1 离线全通过 + 真机 A1/A4 实测（A2/A3 受同号阻塞）

- **离线检查**（经 `agent-cargo run antigravity`，零新增依赖，所有新 `.rs` 文件 ≤ 456 行）：
  - `cargo fmt --check`：通过
  - `cargo check --offline --locked --all-targets`：通过
  - `cargo clippy --offline --locked --all-targets -- -D warnings`：0 issues
  - `cargo test --offline --locked`：9 suites，64 passed，0 failed（含 `tests/acp_gate.rs` 5/5、`lib::acp` 3/3）
- **真机 A1（`seren acp probe capabilities A/B --check-gemini-dir-auth`）**：通过。详见 [VERIFICATION.md](../VERIFICATION.md#acp-阶段-1-零内部目录依赖门禁实测)。确认 `agy acp 1.6.4` 未声明账户级额度 RPC（仅 `turnUsage`）；空临时 `--gemini-dir` 下 `A` 仍已认证（`list_succeeded: true`），`B` 返回 `-32000 Authentication required`。
- **真机 A4（`seren acp probe control A`）**：
  - `session/cancel` 通过（`first_update_seen: true`、`cancel_sent: true`、`stop_reason: "cancelled"`、`elapsed_ms: 23`）。
  - 保守副作用追踪通过（`observed_update_kinds` 全部识别、`unknown_updates: 0`、`tool_updates: 4`、`side_effect_observed: true`、`safe_to_auto_retry_on_quota: false`）。
  - **差异记录**：本机默认策略下工作目录内新建临时文件未触发 `session/request_permission`（`permission_requests: 0`、`deny_enforced: false`）；离线替身已覆盖审批回调与拒绝路径。
- **未测项**：A2（`overlap`）、A3（`cross-account`）因本机前置核查 `seren dual status` 返回 `"SameAccount"`、`seren account list` 显示 A/B 均为 `identity_drifted` 且同号而暂停，未自行登录/登出，未进入阶段 2。
- **文档核对**：已修正 `docs/specs/agy-acp-auto-switch/spec.md` 第 5 行讨论原文相对链接。

### 2026-12-27-134739 · 阶段 1 真机门禁补测完成（A1 复核 / A2 通过 / A3 负面定案）

前置核查 `seren dual status` 为 `"Distinct"`、`seren account list` 中 `A`/`B` 均为 `ready` 且不同、`agy server status` 为 `PID 57260` / `Auth: ok` / `Active turns: 0`，无 `.seren-recovery.json` / `.seren-visit.json`。详见 [VERIFICATION.md](../VERIFICATION.md#2026-12-27-134739--distinct-状态下补跑-a1-复核a2-与-a3阶段-1-门禁收束)。

- **A1 复核（`capabilities A/B --check-gemini-dir-auth`）**：通过。`Distinct` 状态下仍复现空 `--gemini-dir` 认证耦合差异：`A` `list_succeeded: true / auth_required: false`，`B` `list_succeeded: false / auth_required: true (-32000)`；`declares_account_quota_rpc: false`。
- **A2（`overlap A B`）**：通过。`overlapped: true`（重叠约 7.22s，A ACP 轮次 `1798350421033–1798350428304`，B `agy usage --json` `1798350421081–1798350429981`），返回 2 个模型组及 5h/weekly 窗口，双方身份稳定且不同。
- **A3（`cross-account A B --sessions 3`）**：**已取得决定性负面事实**（未触碰内部目录，`touched_internal_dirs: false`）。3 条会话在 A 创建成功（`source_side_effect: false`），切至 B 后 3/3 `session/load` 返回 `-32002 Session not found`、3/3 `session/resume` 返回 `-32603 Failed to read session ...; retry, or load it with session/load`；`cross_account_load_supported: false`、`cross_account_resume_supported: false`、`roundtrip_verified: false`。
- **探测后复核**：`seren dual status` 仍为 `"Distinct"`，`A`/`B` 均为 `ready`，`agy server status` 仍为 `PID 57260` / `Auth: ok` / `Active turns: 0`，无残留事务文件。
- **门禁收束**：工单 01 标记为 `resolved`，未擅自启动阶段 2（工单 02/03）；待用户确认跨账号会话接续策略。
