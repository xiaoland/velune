# 故障诊断与遥测

## 关联一次操作

按时间或诊断编号在实际运行实例上保留首个失败、版本与执行端，分享前[脱敏](../development/validation.md#数据与凭据)。把平台提交、宿主接纳、原生执行和结果送达分开判断。历史打开慢时分别看命令排队、占用、原生读取和排版。

进程卡住时记录 PID、启动时间和路径，先采样再重启。按架构和 UUID 匹配符号。远控还要确认实际网络路径及宿主授权。

## 解读本地与导出状态

[开发遥测](../../scripts/dev-telemetry.py)按当次实例查询。工作树和运行包可能不同。本地日志可读不代表外部导出成功，需联合核对接收端、采样范围与数据新鲜度。移动端按实际网络切换复验，只清理本次创建的转发。延迟用同一端的区间计算，界面、绑定与 RPC 分层计数。

启用 OTLP 导出后，事件和 span 按本地 JSONL 的范围筛选（`velune_*` target，INFO 及以上），并保留埋点字段。按 `velune.operation.id` 查找 `operation_failed`，其中的 `code.file.path`、`code.line.number` 指向已知出错位置，`error.chain` 和 `operation.input` 分别是有界的 JSON 错误链和操作输入摘要。

## MCP 连接与反馈

调试 Mac 开发实例时，使用[对应工作树的开发包](development.md#mac-实例与签名)，显式传入 `mcp --socket /tmp/velune-mcp-<uid>/<scope>.sock`。省略 `--socket` 会连接日常版。先核对实际连接的实例，再查日志。

本机与协作 MCP 共用宿主数据目录下的 `mcp-logs/`，网关记录在自己的状态目录下。按入口、工具名或反馈编号检索 JSONL。脱敏后的目的、调用摘要和反馈正文仅保存在这里。自由文本仅按规则尽力脱敏，提交时请勿包含凭据或私密内容，分享前仍需复核。

反馈行的 `received` 表示已接收内容，只有调用返回 `recorded: true` 才表示已确认持久化。反馈返回 `outcome_unknown` 时先核查记录，避免重复提交。

用 `python3 -B scripts/dev-telemetry.py query <manifest> logs --operation mcp.tool.call --event velune.mcp.feedback` 在 Loki 中筛选反馈事件。查询单个工具可加 `--mcp-tool velune_read`，只匹配带相应属性的信号。

## Cage 目录读取失败

若 Cage 的目录和活动探测同时超时，先核对宿主能否访问虚拟机所在的卷。Mac 上从终端能读到目录，只证明终端所处的授权环境可用。若虚拟机位于外置卷，请检查 Velune 的系统授权提示和「隐私与安全性 → 文件与文件夹」，并核对宿主进程的访问记录。

若只有下载共享断开，核对目标路径是否依赖该挂载。客机磁盘和仍挂载的项目可通过 Cage 管理的 SSH 连接访问。连接条件和版本限制见 [Cage 客机连接](../development/cage.md)。
