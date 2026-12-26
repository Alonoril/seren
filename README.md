# Seren

Seren 是一个独立的 macOS Rust 库和命令行实验程序，验证 Google Antigravity CLI 的原生会话接续和双账号隔离。没有 UI，不依赖 Raglo 或第三方账号管理器。认证只由未修改的官方 agy 处理。

## 同一个 macOS 用户下的双账号实验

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
