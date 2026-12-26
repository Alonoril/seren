$mattpocock-skills:implement

创建时间（北京时间） 2026-12-27-013306

基线 d2d2b7e。完成[规格 S9](../docs/specs/agy-dual-login/spec.md)和[工单 06](../docs/specs/agy-dual-login/issues/06-restart.md)。复用公开接口与 CLI 测试，验证冲突、重复恢复、双向实机强杀。检查 fmt、check、Clippy、全套测试和链接。

## 验收结果

### 2026-12-27-013957 · S9 验收

通过。[实机时间线](../VERIFICATION.md#重启接管恢复日志实测)。真实双向 SIGKILL 后新宿主自行接管，两轮均再次遇到一次启动故障并成功重试，六份盲测回复全对。再次启动没有重复执行。实机未强杀正在改动路径的进程，该阶段由替身验证拒绝接管。

通过 agent-cargo 串行运行 fmt --check、check --offline --locked --all-targets、clippy --offline --locked --all-targets -- -D warnings、test --offline --locked，32 项测试全部通过。首次新增回归在旧版上复现重启后仍停服。CodeGraph 无现成索引，结合源码、独立审查和实机验证。代码提交 dcafec6、8e17962。

#### Standards

修订后固定停服前账号绑定，旧的 prepare 和 resume 入口也先检查待恢复任务，避免绕过接管提交请求。

#### Spec

阶段更新、重试及清理前检查绑定和持久记录，检测替换或损坏时停止。新增测试覆盖目录文件变化、绑定替换、日志损坏、重复启动、会话冲突及 B 访问期保留。

### 2026-12-27-071836 · 目录切换中断的边界复验

[实机证据](../VERIFICATION.md#服务目录切换中途强杀)。两个方向均能识别来源和 Switching，但无法区分具体文件操作进度，按 S9 保留现场并拒绝接管。人工恢复后 6/6 盲测通过。未修改产品代码。
