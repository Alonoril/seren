# 02 — 模型列表解析与增强用量快照

创建时间（北京时间） 2026-12-27-115415 · [规格 M4–M5](../spec.md)

**What to build** 封装官方 `agy models` 按账号解析可用模型列表（保留原始字段并尽力拆分 `family`/`effort`），并向后兼容地保留 `agy usage --json` 的组与窗口原生说明字段。

**Blocked by** 01 N 账号注册表、别名脱敏与安全删除

**Status** ready-for-agent

**State** resolved

- [x] 在目标账号隔离 `HOME`/`XDG_*` 环境下运行 `agy models`，忽略 `Fetching available models...` 等提示行，按 `<id>\t<display_name>` 解析
- [x] 保留原始 `id` 与 `display_name`，尾部匹配 `(None|Low|Medium|High|XHigh|Max)` 时拆出 `family` 和 `effort`，`Orchestrator (Neon)` 等无法拆档位项原样保留不报错
- [x] `agy models` 命令失败或无有效条目时报错；查询前后核验目标账号身份与注册表指纹一致
- [x] `agy usage --json` 向后兼容保留可选 `Snapshot.description`、`QuotaGroup.description`、`Window.name`、`Window.description`，维持原有严格数值和 `5h`/`weekly` 窗口校验
- [x] 离线替身测试覆盖正常模型表、无档位模型、提示行、空输出、身份漂移及增强 usage 字段解析
