$mattpocock-skills:implement

创建时间（北京时间） 2026-12-27-140253

基线 `1b6a478`（保留工作区已有未提交改动与阶段 1 `src/acp/*` 成果）。依据用户定案的 **方案 1（零内部目录依赖）**，完成[规格 A5–A9](../docs/specs/agy-acp-auto-switch/spec.md)、[工单 02](../docs/specs/agy-acp-auto-switch/issues/02-acp-proxy-and-auto-switch.md) 和[工单 03](../docs/specs/agy-acp-auto-switch/issues/03-acp-recovery-and-live-acceptance.md)。

## 实现范围

1. 在 `src/acp/` 下新增：`scheduler.rs`、`recovery.rs`、`session_store.rs`、`transport.rs`、`engine.rs`、`stdio_server.rs`、`verify.rs`。
2. 仅更新 `src/acp.rs`、`src/lib.rs`、`src/acp_cli.rs` 完成公开 API 导出与 `seren acp` / `status` / `recover` / `verify-roundtrip` CLI 接线，不动 `src/dual*`、`src/accounts*`、`src/agy.rs`。
3. 零新增 Cargo 依赖，零触碰 `daemon` 软链、`conversations/*.db`、`presence/*.lock`；`.seren-acp-state.json` 权限 `0600` 且绝不落盘邮箱、凭据、提示词或模型原始输出。
4. 扩展 `tests/mock-acp.sh` 并新增 `tests/acp_proxy.rs` 覆盖 A5–A9。

## 验证要求

1. 通过 `agent-cargo run antigravity` 运行 `cargo fmt --check`、`cargo check --offline --locked --all-targets`、`cargo clippy --offline --locked --all-targets -- -D warnings`、`cargo test --offline --locked`。
2. 真机 `Distinct` 状态下运行 `seren acp verify-roundtrip A B --sessions 3` 及 `seren acp` 标准 stdio 代理冒烟（含底层 `agy acp` 被杀后自愈拉起）。
3. 核实 `.seren-acp-state.json` 权限与无敏感内容，复核 `seren dual status`、`agy server status` 未受影响。

## 验收结果

### 2026-12-27-141500 · 阶段 2 离线验收全通过（真机 A9 等待恢复 Distinct）

- **交付模块**（零新增 Cargo 依赖，未改 `src/dual*`、`src/accounts*`、`src/agy.rs`、`src/quota.rs`，全部 `src/acp*.rs` 文件均 ≤ 456 行）：
  - 新增 `src/acp/`：`scheduler.rs`、`recovery.rs`、`session_store.rs`、`transport_router.rs`、`transport.rs`、`engine_types.rs`、`engine_spawn.rs`、`engine_turn.rs`、`engine.rs`、`stdio_server.rs`、`verify.rs`
  - 更新 `src/acp.rs`、`src/lib.rs`、`src/acp_cli.rs`（接入 `seren acp`、`status`、`recover`、`verify-roundtrip`）
  - 扩展 `tests/mock-acp.sh`，新增 `tests/acp_proxy.rs`（408 行，无 `unsafe`）
- **关键修复**：`switch_to` 条件变量两段等待避免死锁；`attached_on_pid` 跳过同进程重复 `session/load`；`scheduler` 移除对 `Snapshot: Deserialize` 的依赖；`engine_turn.rs` 中将重复在途轮次与底层进程崩溃区分开（避免误触发重启）。
- **离线验证**（经 `agent-cargo run antigravity`）：
  - `cargo fmt --check`：通过
  - `cargo check --offline --locked --all-targets`：通过
  - `cargo clippy --offline --locked --all-targets -- -D warnings`：0 issues
  - `cargo test --offline --locked`：**10 suites，70 passed，0 failed**（`lib` 19、`main` 0、`accounts_query` 7、`accounts_switch` 2、`acp_gate` 5、`acp_proxy` 5、`cli` 4、`dual` 8、`switch` 20、`doc-tests` 0）
- **真机前置核查与阻塞**：
  - `~/Library/Application Support/Seren` 无 `.seren-recovery.json` / `.seren-visit.json`
  - `seren dual status` 返回 `"SameAccount"`；`seren account list` 显示 `A` 为 `identity_drifted`、`B` 为 `ready`，两者脱敏邮箱一致（同号）
  - `agy server status`：`PID 57260`，`Auth: unauthenticated`，`Active turns: 0`
  - 按门禁规则已暂停真机 `seren acp verify-roundtrip A B --sessions 3` 及 `seren acp` stdio 冒烟，未自行登录/登出。
