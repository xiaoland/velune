# 故障诊断与遥测

## 关联一次操作

按时间或诊断编号在实际运行实例上保留首个失败、版本与执行端，分享前[脱敏](../development/validation.md#数据与凭据)。把平台提交、宿主接纳、原生执行和结果送达分开判断。历史打开慢时分别看命令排队、占用、原生读取和排版。

进程卡住时记录 PID、启动时间和路径，先采样再重启。按架构和 UUID 匹配符号。远控还要确认实际网络路径及宿主授权。

## 解读本地与导出状态

[开发遥测](../../scripts/dev-telemetry.py)按当次实例查询。工作树和运行包可能不同。本地日志可读不代表外部导出成功，需联合核对接收端、采样范围与数据新鲜度。移动端按实际网络切换复验，只清理本次创建的转发。延迟用同一端的区间计算，界面、绑定与 RPC 分层计数。

启用 OTLP 导出后，事件和 span 按本地 JSONL 的范围筛选（`velune_*` target，INFO 及以上），并保留埋点字段。按 `velune.operation.id` 查找 `operation_failed`，其中的 `code.file.path`、`code.line.number` 指向已知出错位置，`error.chain` 和 `operation.input` 分别是有界的 JSON 错误链和操作输入摘要。

## 运行日志容量与事件

诊断日志保存在实例的 `logs/` 下。活动分片为 JSONL，按日期或 8 MiB 分片轮转，关闭的分片按 zlib 压缩为 `.jsonl.zlib`。总容量仍为 56 MiB，最多 128 个分片，最旧分片先过期。归档沿用原分片的逻辑编号，问题记录按原始行号关联，兼容旧的未压缩分片。正常使用的容量目标为七天，实际覆盖期以报告为准。

本地和 OTLP 的 `velune.operation.summary` 按操作名每约 60 秒汇总成功的短操作，含 `count`、`window_ms`、`p50_ms`、`p95_ms`、`max_ms` 与 `histogram`（JSON 格式的毫秒桶及次数）。普通操作达到 250 ms、等待变化达到 5 s 时逐条记录；失败、取消、未知结果、MCP 调用和执行轮次保留独立事件。分位数按 10 ms 桶上界估计，最大值精确到毫秒。主动刷新或退出时结算未满的窗口。追踪 span 和指标继续按各自规则导出。JSONL 的 `fields` 优先，`span` 仅保留事件尚未携带的关联字段。

- 操作失败和慢步骤使用 `runtime_id`、`logical_conversation_id_sha256`、`phase`、`item_count`，有批量目标时保留总量和最多八个诊断目标。旧问题记录可缺少定位字段；新增原始问题记录将来源、会话哈希和操作诊断编号保存在现有记录中。
- 原生进程通过 `process_id` 关联 `native_process_lifecycle`、`native_process_exit`、`native_retry`，含来源哈希、会话哈希、世代、阶段与原因。退出记录只保存结构化退出码或信号；未取得退出状态时为 `exit_unconfirmed`。
- `reminder_delivery` 的 `delivered` 表示取得提交接纳证据或收到 Claude 后台任务终态通知。协作通知用提醒序号及已知轮次操作号关联，Claude 用任务 run 的哈希及 `reminder_response` 关联原生结果。无法确认关联时仍保留证据供离线复查。
- 新增的定位字段使用实例标识和哈希，不写通知内容、会话正文、凭据或原生退出自由文本。既有错误链和输入摘要仍遵循原脱敏规则。

按[交付日志检查](../development/validation.md#交付日志检查)读取目录及对比报告。

## MCP 连接与反馈

调试 Mac 开发实例时，使用[对应工作树的开发包](development.md#mac-实例与签名)，显式传入 `mcp --socket /tmp/velune-mcp-<uid>/<scope>.sock`。省略 `--socket` 会连接日常版。先核对实际连接的实例，再查日志。

本机与协作 MCP 共用宿主数据目录下的 `mcp-logs/`，网关记录在自己的状态目录下。按入口、工具名或反馈编号检索 JSONL。脱敏后的目的、调用摘要和反馈正文仅保存在这里。自由文本仅按规则尽力脱敏，提交时请勿包含凭据或私密内容，分享前仍需复核。

反馈行的 `received` 表示已接收内容，只有调用返回 `recorded: true` 才表示已确认持久化。反馈返回 `outcome_unknown` 时先核查记录，避免重复提交。

用 `python3 -B scripts/dev-telemetry.py query <manifest> logs --operation mcp.tool.call --event velune.mcp.feedback` 在 Loki 中筛选反馈事件。查询单个工具可加 `--mcp-tool velune_read`，只匹配带相应属性的信号。

## Cage 目录读取失败

若 Cage 的目录和活动探测同时超时，先核对宿主能否访问虚拟机所在的卷。Mac 上从终端能读到目录，只证明终端所处的授权环境可用。若虚拟机位于外置卷，请检查 Velune 的系统授权提示和「隐私与安全性 → 文件与文件夹」，并核对宿主进程的访问记录。

若只有下载共享断开，核对目标路径是否依赖该挂载。客机磁盘和仍挂载的项目可通过 Cage 管理的 SSH 连接访问。连接条件和版本限制见 [Cage 客机连接](../development/cage.md)。
