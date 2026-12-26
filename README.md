# Seren

Seren 是一个独立的 macOS Rust 库和命令行实验程序，验证 Google Antigravity CLI 在手动更换登录后，能否通过同一个 Conversation ID 继续原对话。它只使用自己创建的测试会话。没有 UI，不管理登录，不依赖 Raglo。

## 实验

需要官方 agy，开发环境为 1.6.4。请使用本人有权使用的两个 Google 账号。每个正常实验向模型发出三次短请求，消耗相应账号的用量。实验不要求耗尽额度。只在可以安全切换本机共享登录时操作，先等其他客户端的任务、审批及排队输入处理完毕。[Google 认证说明](https://antigravity.google/docs/install/?tab=cli)介绍了各端共享登录的行为。

在项目根目录运行以下命令。

```sh
export TMPDIR="$HOME/agents-tmp"
export CARGO_TARGET_DIR="$HOME/.rust_target"
rtk proxy mkdir -p "$TMPDIR"
rtk cargo run --locked -- prepare
```

1. **账号 A 建立对照。** 第一轮给出随机标记和后续回答的顺序规则。第二轮重新启动 agy，显式传入原会话 ID，提供另一个随机标记，并核验能否回忆第一轮标记的前 12 个字符。对照成功后终端输出实验 ID 和原会话 ID。
2. **本人手动换号。** 在官方客户端退出 A 并登录 B。无需把密码、邮箱、授权码或浏览器登录链接交给 Seren。切换后在同一个 macOS 用户环境下继续。
3. **账号 B 盲测。** 下方参数使用第一步输出的实验 ID。程序加载本次实验保存的原会话 ID，发送不含标记与顺序规则的固定问题。只有两轮随机标记及顺序、分隔符都匹配才通过。

```sh
rtk cargo run --locked -- resume "替换为实验ID"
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
rtk cargo fmt --check
rtk cargo clippy --locked --all-targets -- -D warnings
rtk cargo test --locked
```

测试使用替身程序，不调用真实账号。
