# Seren

Seren 是一个独立的 macOS Rust 库和命令行实验程序，验证 Google Antigravity CLI 的原生会话接续和双账号隔离。没有 UI，不依赖 Raglo 或第三方账号管理器。认证只由未修改的官方 agy 处理。

## macOS 双账号

[规格和工单](docs/specs/agy-dual-login/index.md) · [实机验收](VERIFICATION.md#seren-集成复验) · [目录中断恢复](VERIFICATION.md#目录切换中断后自动回滚实测)

日常账号为 A，第二账号为 B。两份授权有效时，`seren dual status` 返回 `"Distinct"`。在同一 macOS 用户下从 A 的日常环境调用 Seren。先按下表完成授权。交互终端用 `agy --server` 连接本机已认证服务，每个终端至少完成一轮对话后再切换。

```sh
seren dual status
seren dual quota A
seren dual quota B

# 先确认所有终端和后台操作空闲，暂时停止输入
seren dual switch B --idle-checked

# 用 B 工作。再次确认全部空闲后再切回
seren dual switch A --idle-checked
```

- `quota` 返回指定账号的一次新快照，可以在服务忙碌时调用。失败时宿主可保留上次成功值并标为过期。命令不会切换服务或发送模型请求。
- `--idle-checked` 是调用方对**全体终端**的确认。检查后台命令、待审批、排队输入和结果不明的写入，在服务切换期间阻止新输入，收到原终端已重连的通知后才可开放普通输入。Seren 用 agy、lsof 和 ps 核实服务认证、活跃轮次、进程和会话锁。一个客户端对应一条原生会话。无法核实的客户端、未开始会话的终端和路径冲突都会阻止切换。
- `switch` 只在需要换号时调用。目标服务启动后，Seren 用 PID、启动时间、终端设备和会话 ID 集合核对重连。结果包括 `profile`、`server_pid`、`reconnected` 和 `brought_back`。此操作短暂断开服务，不代发“继续”。工具不保证逐笔计费归属。
- A → B 时仅共享当前接入的 A 会话。B → A 时把 B 访问期内新建的所有原生数据库链接到 A，包括已关闭的会话。可通过 `agy --server --conversation <原ID>` 继续。旧的 B 私有历史不带回，若正在使用它，请先结束该终端。**新会话原件仍在 B，不能删除 B 的数据目录。** 不能同时启动两套服务写入同一数据库。
- 失败时自动尝试回到来源账号，命令仍以非零退出。看到“已恢复原账号”表示已复查原客户端和会话集合。看到“恢复未确认”时暂停输入，核查两边服务、任务和目录，保留现场，不要手动删除链接或重新提交写操作。若外部服务抢占、出现新任务或状态不明，Seren 不会强停。未覆盖进程被杀、断电或并行手改目录的自动修复。
- 宿主使用 `DualProbe::quota(Profile::B)`、`DualProbe::switch(Profile::B, HostWork::Idle)`，切回时传 `Profile::A`。两者均同步阻塞。登录、查询、切换复用 B 专用目录的进程锁。当前适配官方 agy 1.6.4 的 macOS 本地目录布局，升级前应复验。

### 原服务暂时无法启动

若切换和首次回滚启动都失败，Seren 在同一次调用内保留切换锁、原账号目录和会话文件，默认持续重试原服务。退避等待为 1、2、4、8 秒，之后每次 10 秒，另需计入身份与服务检查耗时。检测到服务已经启动时直接检查连接。遇到账号、进程、文件或目录冲突会停止操作。不要关闭原终端或另发一次切换。

CLI 在标准错误输出报告进度。可用 `seren dual switch B --idle-checked --recovery-timeout 120` 限制首次回滚启动失败后的重试等待，单位为秒。0 表示不再重试。该值不限制已发起的子进程、重连和会话核实耗时。中断调用会暂停重试，下次启动 Seren 会检查恢复日志。没有独立的常驻恢复进程。

Rust 宿主可用 `switch_with_recovery` 传入目标、空闲确认、可选重试时限和进度回调。使用后台线程调用，回调应尽快返回。使用原有 `switch` 也会自动等待，但没有进度回调。

| RecoveryEvent | 宿主行为 |
|---|---|
| Waiting | 显示下次重试间隔，保持输入暂停。 |
| ServiceReady | 认证的来源服务已可见，继续等待原终端。 |
| Reconnected | 已核对账号、原终端进程及服务路径。允许正常输入，不自动重发消息。 |
| Verified | 已复核全部原生会话 ID 的集合。 |

长断连后，agy 可能等到每个原终端收到下一条普通消息时才重新打开相应会话。服务出现后等待终端重连约 25 秒，重连后再观察会话锁约 30 秒。仍无完整证据时报告未核实，保留已恢复的连接，不会为验证主动消耗模型额度。即使原账号恢复成功，目标切换仍返回错误。

### 等待期间退出后重新启动

直接运行 `seren` 或 `seren dual recover`。没有待恢复任务时返回 `{"recovered":null}`。有任务时只恢复来源账号，核实后返回账号 A 或 B。CLI 的账号查询和切换入口也检查日志。重新执行切换命令若接管了旧任务，只报告原账号恢复，不执行新的目标切换。宿主在开放操作前调用 `DualProbe::recover_pending(None, callback)`，沿用上面的进度事件。

停服前在 B 专用目录原子写入 `.seren-recovery.json`（权限 0600）。记录来源、阶段、终端身份、会话 ID 及现场摘要，不含登录凭据、邮箱或对话内容。完成路径回滚后进入 Recovering 阶段，重启时重新核对账号绑定、原终端和数据库，已有服务时复查连接，仍未启动时继续重试。超时后记录保留，验证完成后清除。

### 目录切换期间退出后重新启动

保留原终端，启动 `seren` 即可。宿主仍调用 `DualProbe::recover_pending`。对尚未提交的新版本切换，Seren 默认回到原账号，不续做目标切换。重连后按正常方式输入即可，不需要自行指定会话 ID。

| 日志状态 | 重启时的处理 |
|---|---|
| 第 2 版 Switching / Completed | 核对具体操作及磁盘状态。若已暂存 A 的真实目录或已移除指向 B 的链接，根据来源账号恢复原路径。 |
| StoppingTarget / TargetStopped | 只允许停止能核对本次启动回执、端口、进程启动时间、摘要库及连接归属的空闲目标。已经停止则跳过。 |
| Undoing / Undone | 识别逆向操作是否完成，依次撤销本轮链接和清单变化，保留原件和切换前的 B 访问期。 |
| 第 1 版 Recovering | 目录已复原，继续原服务启动重试和终端核实。 |

目录或数据库编号不符、出现陌生链接或客户端、服务忙碌、日志损坏、原终端已经退出时，先保留现场。目标服务可能已启动但启动回执未能落盘时，Seren 不会猜测其归属。旧版只有 Switching 的日志也不能据此判断进度。此时暂停输入，核查两边服务与目录，切勿直接删除日志。Seren 不会自行启动已退出的宿主或重建已关闭的终端。

### 官方授权和诊断命令

见[实验规格](docs/specs/agy-dual-login/spec.md)。A 使用现有用户环境。B 仅在子进程中指定独立的 HOME 和 XDG 目录，位于 `~/Library/Application Support/Seren/profiles/B`。两者的系统钥匙串可能仍然共享。**独立目录并不保证独立登录，添加 B 有可能改变 A 的登录。** 实验前先确认日常任务、后台命令和审批均已处理。不要先登出 A。

在仓库根目录设置以下环境。本文的命令使用工作区的构建调度器。

```sh
export TMPDIR="$HOME/agents-tmp"
rtk proxy agent-cargo run codex rtk cargo run --locked -- dual status
```

| `dual` 子命令 | 行为及证据范围 |
|---|---|
| `status` | 交错启动四次 `agy login --status`。只输出身份关系，不输出邮箱。 |
| `login-b --idle-checked` | 先检查后台命令、审批和未确认写入。只有确认空闲才传入此标记。程序另外核实 A 存在、B 缺失、共享服务已认证且无活跃轮次，然后调用官方交互式登录。人在浏览器中选择 B。结束后复查 A 是否被覆盖。不执行登出。 |
| `overlap` | 需要 A 正在执行任务。调用 B 的 `agy usage --json`，保留模型组、双窗口、剩余量、可选重置时间和本地采集时间。前后必须是同一个服务且都有活跃轮次。结果只证明两次采样时服务处于活跃状态，必须另外对照原终端的具体会话和任务连续性。 |
| `roundtrip` | 服务空闲时按 A、B、A 顺序分别启动新的额度查询进程，核对每次登录。每次有效读数立即输出一行，只有全部成功且退出码为零才完成往返。不会将运行中的服务改绑到 B。 |
| `conversation` | 在空目录创建一次短对话，B 用原 ID 回忆 A 的标记，A 再用原 ID 回忆 B 的标记。最多三次模型请求，会消耗额度。独立进程验证与共享服务验证分别记录。 |

将命令末尾的 `status` 换成所需子命令。每一步手动触发。只有 `Distinct` 表示两次交叉观察均读到不同且稳定的身份。首次观察到这样的账号对时，在 B 目录的 `.seren-pair.json` 只保存随机盐和账号对摘要。后续身份不符时报告 `ChangedSinceEnrollment`。初次出现 `MissingB` 时可以按上表添加 B，其他异常状态先停止核查。登录观察不能证明实际计费归属。未提供客户端凭据迁移、自动换号或写操作重试。

Rust 宿主可用 `DualProbe::new(Agy::default(), home_b)`，传入已建立的 B 专用绝对目录，使用 `status`、`login_b`、`during_task`、`round_trip`、`conversation_trip`。操作同步阻塞。相同目录下的登录和实验共用进程间文件锁，仍须防范外部客户端改变登录。调用方应区分「新子进程可选身份」「同一对话能切换身份」和「原有三个终端可以共同切换」。

## 原生对话接续实验

需要官方 agy，开发环境为 1.6.4。请使用本人有权使用的两个 Google 账号。每个正常实验向模型发出三次短请求，消耗相应账号的用量。实验不要求耗尽额度。只在可以安全切换本机共享登录时操作，先等其他客户端的任务、审批及排队输入处理完毕。[Google 认证说明](https://antigravity.google/docs/install/?tab=cli)介绍了各端共享登录的行为。

在项目根目录运行以下命令。

```sh
export TMPDIR="$HOME/agents-tmp"
rtk proxy mkdir -p "$TMPDIR"
rtk proxy agent-cargo run codex rtk cargo run --locked -- prepare
```

1. **账号 A 建立对照。** 第一轮给出随机标记和后续回答的顺序规则。第二轮重新启动 agy，显式传入原会话 ID，提供另一个随机标记，并核验能否回忆第一轮标记的前 12 个字符。对照成功后终端输出实验 ID 和原会话 ID。
2. **本人手动换号。** 在官方客户端退出 A 并登录 B。无需把密码、邮箱、授权码或浏览器登录链接交给 Seren。切换后在同一个 macOS 用户环境下继续。
3. **账号 B 盲测。** 下方参数使用第一步输出的实验 ID。程序加载本次实验保存的原会话 ID，发送不含标记与顺序规则的固定问题。只有两轮随机标记及顺序、分隔符都匹配才通过。

```sh
rtk proxy agent-cargo run codex rtk cargo run --locked -- resume "替换为实验ID"
```

使用 [agy 非交互接口](https://antigravity.google/docs/cli/headless/)的 stream-json 模式，每次独立运行并指定 --no-server，避免复用旧共享服务。程序检查请求前后 agy login --status 报告的 Google OAuth 登录、进程退出状态、事件中的会话 ID 和最终结果。工具调用、子代理、未知步骤、会话 ID 变化、登录意外变化和错误结果均不能通过。未换号时不会提交 B 的请求。B 阶段登记后最多尝试一次，中断或结果不明时不会自动重发。不会退回最近会话或主动另开一个 B 会话。

## 证据和限制

- 状态保存在 ~/agents-tmp/seren/实验ID/。workspace 是专用工作目录。receipt.json 包含会话 ID、实验 ID、带实验 ID 的账号及预期回答摘要。attempt.json 防止重复投送，result.json 记录会话 ID 和结果。摘要仍属于本机实验数据，不建议对外分享。
- Seren 不存储明文邮箱、登录凭据、随机答案或原始事件。官方 CLI 本身会保留原生历史，测试提示可能在本机进程参数中短暂可见。会话级设置限制工具操作，用户已配置的全局钩子仍可能生效。
- 通过只说明样本中两轮内容和规则可恢复。登录状态来自官方 CLI 的文本输出，格式变化时停止。未独立验证服务端计费归属。未覆盖全量长上下文、工具执行现场、在途审批、额度中断、共享服务、交互终端或桌面 App。失败时需区分登录、访问权限、网络、工具调用和模型答复不合格式，不能一概推断上下文已丢失。

## 作为库集成

宿主使用 `Probe::new(root, Agy::default())`，依次调用 `prepare()`、手动切换登录、`resume(run)`。仅在返回成功且 `Evidence::context_matched` 为真时记录通过。操作同步阻塞，集成时应在后台线程执行。原型只支持 macOS 上观察到的 Google OAuth 登录输出。

## 离线检查

```sh
rtk proxy agent-cargo run codex sh -c 'rtk cargo fmt --check && rtk cargo clippy --locked --all-targets -- -D warnings && rtk cargo test --locked'
```

测试使用替身程序，不调用真实账号。

## 新增 · 2026-12-27-121656 · N 账号模型/用量查询与任意直切

[规格](docs/specs/multi-account-query/spec.md) · [工单](docs/specs/multi-account-query/index.md) · [验收记录](VERIFICATION.md#多账号模型与用量查询及兼容性复验)

在保留既有 `DualProbe` / `seren dual ...` 和 `profiles/B` 兼容的前提下，新增 `AccountPool` 与 `seren account` 子命令：

```sh
seren account list [--show-email]
seren account add <id> [--alias <name>] --idle-checked
seren account login <id> --idle-checked
seren account alias <id> <name|--clear>
seren account remove <id> [--delete-dir]
seren account models <id> [--show-email]
seren account quota <id> [--show-email]
seren account inspect [<id>...] [--show-email]
seren account switch <id> --idle-checked [--recovery-timeout <secs>]
seren account recover [--recovery-timeout <secs>]
```

- 默认仅输出 ID、别名与脱敏邮箱，显式传入 `--show-email`（或 Rust API `IdentityVisibility::Raw`）才在内存中返回原始邮箱；注册表 `accounts.json`、访问期清单与恢复日志严禁写入明文邮箱。
- 查询持非阻塞共享锁（可并行，允许服务忙碌时运行）；变更/切换/恢复持排他锁（切换中查询立即返回忙碌错误不阻塞）。
- 支持 `A ↔ X` 与 `B → C` 任意两账号直切：以主号 `A` 为唯一会话枢纽，跨账号共享链接始终单跳直指真实原件。Journal v3 逐步记录并兼容接管旧版 v1/v2 恢复日志。
