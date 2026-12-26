$mattpocock-skills:implement

创建时间（北京时间） 2026-12-27-011344

在 Seren 8b2f172 基础上完成[工单 05](../docs/specs/agy-dual-login/issues/05-auto-recovery.md)和[规格 S7、S8](../docs/specs/agy-dual-login/spec.md)。沿用公开 Rust 接口和 CLI 测试边界。只在来源服务确实未启动时重试，保持互斥和访问期，核实身份、终端及原会话，避免重放任何任务。补充回归，运行 fmt、check、Clippy 和全套测试。用原三个终端双向实测，记录故障注入范围、恢复方式和证据缺口。

## 验收结果

### 2026-12-27-012352 · 自动恢复验收

- S7 通过。公开 CLI 替身验证双向只重试来源、延迟启动不重复拉起、等待期间互斥、限制重试、外部恢复、身份漂移、文件被替换等。切换失败始终保留原错误。未限制时只在能确认来源未运行且现场安全时持续重试，调用结束不再后台执行。
- S8 通过。[三个真实终端的两轮时间线](../VERIFICATION.md#三终端自动等待恢复实测)显示两个方向都经历目标启动失败和五次来源启动失败，随后由 Seren 自动启动原服务。每次均核实 3 个原终端、3 个原 ID，盲测合计 6/6。未主动重发请求。长断连后，恢复连接与原生会话锁重新出现之间需要一次正常输入。没有在 30 秒观察期内收到所有锁时，保留连接并明确报告未核实。未验证强杀和掉电。
- 环境与命令。先设 TMPDIR 为 ~/agents-tmp，Cargo 及测试宿主均经 `rtk proxy agent-cargo run codex` 执行。首次新增双向回归在旧版上失败，初次启动前身份漂移的回归在修正前复现误启动。最终 `rtk cargo fmt --check`、`rtk cargo check --locked --offline --all-targets`、`rtk cargo clippy --locked --offline --all-targets -- -D warnings`、`rtk cargo test --locked --offline` 全部通过，28 项测试。Seren 无 CodeGraph 索引，依靠源码、编译、独立审查和集成测试核对。代码提交 5171cfe、a7718e5。

#### Standards

两项约定问题均已修复。首次恢复启动前也验证账号，路径撤销失败时停止操作。另将终端 PID 作为结构化键保存，避免重新解析格式化行。

#### Spec

三项发现均已处理。补上首次启动前身份检查和 ServiceReady 事件。命令行与说明明确可选超时约束来源服务的启动重试，重连与会话核实分别观察约 25、30 秒，子进程本身耗时不计入强制截止。
