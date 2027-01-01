# MCP 客户端扩展

支持 MCP `2026-07-28` 的客户端可以分别协商 Tasks、Elicitation 和 Events。服务端按协商结果启用能力。基础流程见[派工和跟进](../manual/local-mcp.md#派工和跟进)，端到端用例见[协议检查](../../packages/application/src/service/execution_tests/collaboration/local/protocol.rs)。

## 工具声明与实际调用

每个入口持有一份静态 [ToolRouter](../../packages/mcp/src/server.rs)。本机扩展查询、提交和跟踪，网关在附件路由中接收 ChatGPT 的文件参数。按调用者授权后再进入路由。不要把授权结果缓存在工具目录里。协商能力、会话状态和设备归属在执行时检查。

- 增加普通操作时，把请求的枚举构造器交给 `standard`，由它推导输入类型。分支间条件不同的操作见[本机请求](../../packages/mcp/src/server/local.rs)。例如跟踪轮次、找回幂等键和创建后台任务各有完整输入。顶层字段由分支生成，方便只列举 `properties` 的客户端。旧客户端附带的空值和中性默认值在入口兼容。
- `velune_watch` 和 `velune_send_feedback` 的 `outputSchema` 描述完整的 `structuredContent`，成功时有 `result`，失败时有 `error`。设备传来的订阅回执需要先解码为 `WatchResult`。跟踪可能返回问题表单或任务，不能套用普通回执。
- 修改声明时，运行 `cargo test -p velune-mcp --features stdio,observability`。[契约检查](../../packages/mcp/tests/recording.rs)从 rmcp 客户端取得实际目录，用 JSON Schema 和工具调用分别检查正反例。输出要检查真实成功、错误回执以及错误类型的反例。跨设备和多轮交互另看[协议检查](../../packages/application/src/service/execution_tests/collaboration/local/protocol.rs)。

## 资源库操作

修改[资源命令](../../packages/application/src/commands/dispatch/resources.rs)时同步核对 [velune_library](../../packages/application/src/local/collaboration/operations/library.rs)。两条入口调用同一个核心操作，沿用设备配置和会话权限。不要让调用方打开界面才能完成管理。新增操作需声明读写属性，部分写入失败也要通知订阅者刷新。

[目录和文件测试](../../packages/application/src/service/execution_tests/resources_mcp.rs)比较界面与 MCP 的结果，检查手改文件、分发版本和解绑。另用[本机套接字测试](../../packages/application/src/service/execution_tests/collaboration/local/library.rs)检查内置服务和指定会话，通过[网关目录](../../app/remote-relay/src/mcp/client_tests/tools.rs)检查可发现性。只有本机入口提供 Git 仓库操作。

## 本机宿主重启

[本机套接字](../../packages/mcp/src/local_ipc.rs)的持有者先移除套接字，再显式释放文件锁。并发启动的子进程可能暂时继承文件描述符，只关闭宿主的那一份会让新宿主误报占用。只有锁竞争对应“另一个宿主正在使用”，其他文件系统错误保留原始原因。验证时同时检查宿主仍在时拒绝抢占、退出后立即重新绑定，以及 [stdio 客户端重连](../../packages/mcp/tests/stdio.rs)。

## Tasks 后台跟踪

声明 `io.modelcontextprotocol/tasks` 后，调用 `velune_track` 时传入单个轮次引用和 `background: true`，省略等待时间。

```json
{"turn_refs":["轮次引用"],"background":true}
```

用 `tasks/get` 和返回的 `taskId` 读取进展。同一发起方可以在断线或宿主重启后重新查询，记录从创建起保留 24 小时。跟踪完成后，读取 `result.structuredContent.result.turns[0]`，其中包括轮次失败和续跑计划。

`tasks/cancel` 只取消跟踪。停止执行用 `velune_stop`。只查一次当前状态时，省略 `background` 并传 `max_wait_secs: 0`，不会创建任务或弹出表单。批量跟进和按幂等键查询也直接返回快照。

## Elicitation 问题表单

- 跟踪任务进入 `input_required` 时，按 `inputRequests` 中的字段和问题引用用 `tasks/update` 发送 `inputResponses`。
- 仅支持表单时，用原参数再次调用 `velune_track`，在请求中带回原 `requestState` 和 `inputResponses`。

答复受理后，跟踪结果会移除这道问题。拒绝或关闭表单会保留原问题。审批、秘密、登录及表单不能准确表达的问题留在 Velune 处理。

## Events 事件轮询

声明 `io.modelcontextprotocol/events` 后，通过 `events/list` 发现 `velune.turn.changed`。用 `events/poll` 传 `name` 和 `arguments.turn_ref`。首次获取 `cursor`，后续传回该游标，读取状态、待处理交互引用、队列位置或续跑计划的变化。一次轮询可能合并多次变化，补读详情用 `velune_read`。
