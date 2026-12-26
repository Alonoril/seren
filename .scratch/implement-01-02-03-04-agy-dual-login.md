$mattpocock-skills:implement

创建时间（北京时间） 2026-12-26-231747

基线 1271f1b。在 Seren 按[规格](../docs/specs/agy-dual-login/spec.md)完成以下已确认工单，保留[原型验收](implement-2026-12-26-agy-dual-login.md)。

- [01 双登录与独立额度](../docs/specs/agy-dual-login/issues/01-quota.md)，直接前置为无。
- [02 全体空闲切换与失败恢复](../docs/specs/agy-dual-login/issues/02-switch.md)，直接前置为无。
- [03 带回 B 新会话](../docs/specs/agy-dual-login/issues/03-return.md)，直接前置为02 全体空闲切换与失败恢复。
- [04 三终端集成验收](../docs/specs/agy-dual-login/issues/04-live.md)，直接前置为01 双登录与独立额度、03 带回 B 新会话。

Rust 接口和 CLI 复用官方 agy，避免接触凭据。覆盖全体空闲、双向失败恢复、B 新建会话与已关闭会话、旧历史隔离和路径冲突。运行 fmt、check、Clippy、全套测试及链接检查。按本轮授权串行使用现有共享目标目录。用三个真实交互终端验证进程、会话 ID、盲测和额度，并用一条新建后关闭的会话验证带回。登记未通过与未验证项。

## 验收结果

### 2026-12-26-232853 · 本轮验收（北京时间）

| 工单 | 结果与证据 |
|---|---|
| 01 | 通过。既有授权在 `dual status` 下为 Distinct。公开 quota 接口在没有可用服务时也能查询；实机在 A 有三个活跃轮次时发起 B 查询，成功返回且服务 PID 未变。额度快照见[实机复验](../VERIFICATION.md#seren-集成复验)。 |
| 02 | 通过。替身测试拒绝未确认、忙碌及会话证据无效的切换。模拟 A、B 启动失败，验证自动恢复；重连后丢失终端也回滚。模拟恢复失败、外部服务抢占及新任务，返回失败且不强停。未在用户真实服务上注入故障。 |
| 03 | 通过。替身覆盖已关闭、无终端、仍在使用、旧私有会话、同名冲突、切回失败后重试和再次往返。实机第四条会话关闭后按原 ID 在 A 答对标记，原件留在 B。 |
| 04 | 通过。三个前台 PID、终端设备和会话摘要全程稳定。A → B → A 返回重连数各为 3，两个方向各 3/3 正确。23:28:27 再确认 A 空闲、三条连接均在、原目录已恢复、B 无临时链接、访问期清单已撤销。 |

根据用户授权临时串行使用共享目标目录，设置 TMPDIR 为 ~/agents-tmp。首次离线缺少 rustix 1.1.7，通过锁定依赖的在线测试补齐缓存，未改锁文件。最终 `rtk cargo fmt --check`、`rtk cargo check --locked --offline --all-targets`、`rtk cargo clippy --locked --offline --all-targets -- -D warnings`、`rtk cargo test --locked --offline` 均通过，共 22 项测试。初始没有 CodeGraph 索引，结合源码、命令行 CodeGraph review、stable rust-analyzer 符号和编译验证。代码提交 87f0c47、994cfbc。

#### Standards

首版代码审查发现两项约定问题和一项维护问题。现已在恢复前核实目标服务 PID，拒绝把 B 访问期误报为 A 任务，并共用服务状态解析器。

#### Spec

审查发现三项风险。已处理目标服务被抢占、撤销临时链接失败时仍须尝试恢复来源服务、目标重连不完整及出现活跃任务的测试缺口。恢复失败时会报告未确认，未承诺自动处理掉电、强杀或外部并发改写。

### 2026-12-26-232922 · 文档核对

README、验证记录、架构决策、规格、索引、工单和实现提示词共 40 个相对链接及其锚点均可解析。历史讨论中的原始绝对路径按记录规则保留。
