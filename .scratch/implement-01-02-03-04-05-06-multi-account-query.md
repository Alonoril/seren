$mattpocock-skills:implement

创建时间（北京时间） 2026-12-27-120133

从当前 Seren 仓库实现[规格 M1–M9](../docs/specs/multi-account-query/spec.md)与全部工单：

- [01 N 账号注册表、别名脱敏与安全删除](../docs/specs/multi-account-query/issues/01-account-registry.md)
- [02 模型列表解析与增强用量快照](../docs/specs/multi-account-query/issues/02-models-and-quota.md)
- [03 并发总览查询与脱敏 CLI](../docs/specs/multi-account-query/issues/03-concurrent-overview.md)
- [04 N 账号任意直切与会话枢纽](../docs/specs/multi-account-query/issues/04-multi-switch.md)
- [05 N 账号切换中断回滚与日志 v3](../docs/specs/multi-account-query/issues/05-multi-recovery.md)
- [06 A/B 实机复验与边界记录](../docs/specs/multi-account-query/issues/06-live-verification.md)

## 实现范围与约束

- 保留既有 `DualProbe` / `Probe` API、`seren dual ...` / `seren prepare` / `seren resume` CLI 与 `profiles/B` 平滑兼容。
- 不新增外部依赖，使用 Rust 2024 stdlib 共享/排他文件锁与 `std::thread::scope`，保持 `Cargo.lock` 不变，使用 `agent-cargo` 执行 `--locked --offline` 检查。
- 严格遵循 `unsafe_code = "forbid"`、`clippy::too_many_lines = "deny"`（<= 120 行）和手写 `.rs` <= 500 行、Tab 缩进。
- 磁盘文件、错误消息、常规日志、验收记录严禁写入用户真实明文邮箱、凭据或原始对话内容。

## 验证要求

1. 通过 `agent-cargo` 执行 `cargo fmt --check`、`cargo clippy --locked --offline --all-targets -- -D warnings`、`cargo test --locked --offline`，覆盖全部既有测试与新增多账号离线/并发/崩溃注入测试。
2. 执行 Standards + Spec 双轴代码审查并修复发现的问题。
3. 使用本机现有真实账号 A/B 与官方 `agy 1.6.4` 执行实机复验（第 3 真实账号与真实 `B → C` 直切明确标注为离线替身覆盖、实机待补）。
4. 将验收结果按时间追加到本文件末尾「验收结果」，同步更新 `VERIFICATION.md`、`CONTEXT.md`、`README.md`、`docs/adr/0001-shared-conversations.md` 与各工单勾选项。

## 验收结果

### 2026-12-27-121656 · 工单 01–06 验收回写

[实机非破坏性复验记录](../VERIFICATION.md#多账号模型与用量查询及兼容性复验)。工单 `01`–`05` 已全部通过离线替身、并发锁、CLI 与崩溃注入验证并置为 `resolved`；工单 `06` 因当前本机 `A`/`B` 同号且原共享服务未认证，保留 `claimed` 并如实标注剩余实机项。

| 规格 | 状态 | 证据 |
|---|---|---|
| M1 注册表与旧双账号兼容 | 通过 | `accounts.json`（`0600` 原子写，仅含加盐摘要）；无 `accounts.json` 时平滑识别既有 `profiles/B` 与 `.seren-pair.json`（离线 + 实机均验证）。 |
| M2 登记、重登、隔离与删除保护 | 通过 | `accounts_query.rs` 覆盖 `HostWork::Idle` 拦截、重复账号拦截、单账号漂移隔离、符号链接引用保护、汇总全部阻塞原因与不吞 `cli.service` 错误。 |
| M3 脱敏契约与 `--show-email` | 通过 | `AccountIdentity::Debug` 掩蔽邮箱；默认仅输出脱敏邮箱，显式 `--show-email` 才在内存返回原始邮箱（离线 + 实机均验证）；磁盘扫描 `.seren-pair.json` 无明文邮箱。 |
| M4 `agy models` 解析 | 通过 | 保留原始 `id`/`display_name` 并尽力拆分 `family`/`effort`，无档位（如 `Orchestrator (Neon)`）原样保留，前置提示行跳过，异常/空输出与查询中漂移均报错。实机 `A` 与隔离 `B` 均退出 `0` 返回 `23` 条模型。 |
| M5 增强用量快照 | 通过 | 向后兼容保留 `Snapshot.description`、`QuotaGroup.description`、`Window.name`、`Window.description`，维持 `5h`/`weekly` 与比例严格校验。 |
| M6 并发总览与读写锁分离 | 通过 | 非阻塞共享锁支持并行查询；排他锁持锁期间查询立即返回忙碌错误；`models`/`quota` 与各账号独立隔离失败；`current_account` 拒绝将未认证服务报为当前账号（离线 + 实机均验证）。 |
| M7 N 账号任意直切与会话枢纽 | 通过 | `accounts_switch.rs` 覆盖 `A → B → C → A`、已关闭新会话带回、原件单跳无环、同 ID 冲突拦截与故障账号 `D` 不阻断 `B → C`。 |
| M8 Journal v3 恢复与 v1/v2 兼容 | 通过 | `accounts::switch::crash_tests` 覆盖 `B → C` 各步骤中断回滚并保留原访问期、逆向回滚二次中断接管、启动回执缺失/目标忙碌/日志损坏保留现场、以及旧版 v2 恢复日志兼容接管。 |
| M9 离线与实机边界 | 部分完成 | 全部离线范围已通过；实机已完成 `profiles/B` 兼容、脱敏/`--show-email`、磁盘隐私、未认证服务拦截与同号漂移保护。`A` 忙碌时查 `B` 及 `A → B → A` 回归因本机现场限制未执行；第 3 真实账号与真实 `B → C` 实机待补。 |

#### 验证命令与结果

- `TMPDIR="$HOME/agents-tmp" rtk proxy agent-cargo run antigravity sh -c 'cd /Users/egal/projects/ai-md-term/seren && rtk cargo fmt --check && rtk cargo clippy --locked --offline --all-targets -- -D warnings && rtk cargo test --locked --offline --lib && rtk cargo test --locked --offline --test accounts_query --test accounts_switch --test cli --test dual --test switch && rtk cargo build --locked --offline'`
  - `cargo fmt --check` 通过。
  - `cargo clippy --locked --offline --all-targets -- -D warnings` 零警告通过。
  - `--lib`：18 项通过（含 `dual::switch::crash_tests` 与 `accounts::switch::crash_tests`）。
  - `--test accounts_query`：7 项通过（含审查回归测试）。
  - `--test accounts_switch`：2 项通过。
  - `--test cli`：4 项通过。
  - 首次连跑 `--test dual` 时 `either_profile_can_query_without_an_idle_or_running_server` 偶现一次 `lock acquisition failed`（未改动 `dual.rs` 锁语义），复跑 `--test dual --test switch` 为 28 项全部通过（2 suites, 6.12s）。
  - 说明：同工作树存在并行任务 `agy-acp-auto-switch` 的未提交文件（`src/acp*`、`tests/acp_gate.rs`），其独立测试 `acp_gate` 失败与本次改动无关，未触碰其文件。
- 实机复验：`seren dual status` 返回 `"SameAccount"`、`seren account list` 无写入识别 `A`/`B` 并标 `identity_drifted`、`seren account inspect` 返回 `current_account: null` / `"共享服务未通过认证"`、`--show-email` 仅在内存中返回原始邮箱。

#### Standards

- 审查结论：无硬性规范违规（`unsafe_code = "forbid"`、`too_many_lines <= 120`、全部手写 `.rs` <= 490 行、Tab 缩进、无明文邮箱落盘、生产代码无 `unwrap`/`expect`/`panic!`）。
- 已采纳并修复：`recover(&self, journal_bytes: &[u8], ...)` 改借用去除 clone；`check_duplicates` 直接借用 `&BTreeMap<AccountId, Option<String>>`；`relogin`/`set_alias` 在保存后借用 `&loaded.accounts[pos]`；`cli.rs` 抽取 `parse_recovery_timeout`。
- 未在本轮展开的重构（留作后续）：`MultiPlan::capture` 与 `dual/route.rs` 部分文件原语的进一步去重、`Identity` newtype 封装。

#### Spec

- 已采纳并修复：
  1. `find_current_service` 在 `live.ready()` 失败后不再把未认证服务报为 `current_account`，仅检查 `is_authenticated()`。
  2. `apply_legacy_pair_check`、`verify_entry_email` 与 `verify_pair_ready` 移除 `a != b` 跳过条件，且 `load_registry` 在 `A`/`B` 仍缺少单账号指纹时继续加载 `profiles/B/.seren-pair.json`，防止迁移写 `accounts.json` 后丢失旧绑定校验。
  3. `models()`、`quota()` 与 `inspect_account()` 统一复用 `observe_all_emails` 重复账号判定顺序，单账号查询遇到 `DuplicateAccount` 同样拒绝。
  4. `remove_account` 改为汇总全部阻塞原因，并显式报告 `cli.service` 查询错误。
  5. `parse_models` 允许模型正文前以 `"Fetching "` 开头且无制表符的提示行。
- 锁序说明：`AccountPool` 已按固定锁序（先 `.seren-pool.lock`，再 `profiles/B/.seren-probe.lock`）在 `lock_shared`/`lock_exclusive` 中与 `DualProbe` 互斥；不在 `DualProbe::lock` 反向加 `.seren-pool.lock` 是为了避免锁序反转死锁。

#### 剩余缺口

- 待用户恢复本机 `A`/`B` 两个独立 Google 账号登录并重新认证共享服务后，补跑 `A` 忙碌时并发查 `B` 与 `A → B → A` 切换实机回归（工单 `06`）。
- 第 3 个真实账号登录、三账号并发实测与真实 `B → C` 直切当前仅由离线替身与崩溃注入覆盖，实机待第 3 账号补充。

### 2026-12-27-123303 · 工单 06 实机复验追加（全部两账号实机项通过）

[实机观察记录](../VERIFICATION.md#追加--2026-12-27-123303--双账号恢复独立登录后的完整实机复验)。用户恢复 `A`（`eg***@gmail.com`）与 `B`（`mi***@gmail.com`）独立登录后，重启主号共享服务（`PID 54418`，`Auth: ok`），完成全部双账号实机回归，工单 `06` 置为 `resolved`。

- `seren dual status` 返回 `"Distinct"`；`seren account list` 正确返回脱敏邮箱与 `ready` 状态。
- `seren account inspect` 返回 `current_account: "A"`，A/B 各 23 条模型（21 条含 `family`/`effort`，2 条 `Orchestrator` 原样保留）与含原生 `description`/`name` 的双窗口用量。
- A 执行无工具 `agy --no-server` 任务期间（`14.86s`，退出 `0`），在 `2.51s → 11.40s` 并发执行 `seren account models B`、`seren account quota B` 与 `seren account inspect`，全部退出 `0`，共享服务 `PID 54418` 未变。
- `seren account switch B --idle-checked`（`server_pid: 55980`、`reconnected: 3`、`brought_back: 0`、`current_account: "B"`）→ `seren account switch A --idle-checked`（`server_pid: 57260`、`reconnected: 3`、`brought_back: 0`、`current_account: "A"`）均一次通过；3 个原测试终端 PID/TTY/启动时间不变、3 把原会话锁完整、B 临时路径清理完毕。
- 磁盘隐私：`accounts.json`（`0o600`）与 `.seren-pair.json`（`0o600`）均不含明文邮箱；`seren account recover` 返回 `{"recovered": null}`。
- 仍保留的边界：第 3 个真实账号、真实三账号并发与真实 `B → C` 直切由离线替身与故障注入全覆盖，实机待第 3 账号补充。
