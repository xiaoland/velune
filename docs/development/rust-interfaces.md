# Rust 接口实例

从一条会话请求读下去。按问题查找实际调用点和可执行用例。

## 目录、传输与命令

| 设计问题 | 从这里读 | 回归检查 |
| --- | --- | --- |
| 打开手机会话时，标记已读能让另一端的回复晚到吗？ | [历史请求完成](../../packages/application/src/service/conversation_history/completion.rs)丢弃被写入作废的读取结果。若视图仍在观察此来源，立刻核对新窗口。只重读后台观察，真实失败仍按故障处理。 | [在首次订阅刷新期间标记已读](../../packages/application/src/service/execution_tests/window_requests/observed_read.rs) |
| 暂时无法判断会话控制权时怎样显示？ | [控制观察](../../packages/application/src/local/control.rs) 保留关闭、重连和探测未决的观察结果，只有确认外部控制才据此限制输入。不确定时编辑、发送和排队仍可提交；[所有者等待](../../packages/application/src/local/user_intents.rs) 在本地写入句柄交接完成后继续执行，原生写入获取控制权时再落实排他约束。 | [本地执行句柄回收](../../packages/application/src/local/reaping.rs)、[不确定与外部控制的输入准入](../../packages/application/src/local/submission/tests.rs) |
| 额度后台刷新完如何更新客户端？ | [RuntimeQuota](../../packages/application/src/runtime_quota.rs) 保留已有快照并在原生额度后台读取结算时发布 ProviderQuota 变化。 | [绑定的运行环境额度](../../packages/application/src/local/runtime_environment_tests/harnesses.rs) |
| 会话接续后，原来的订阅怎样跟上新分段？ | [会话地址](../../packages/application/src/local/conversation_address.rs)将逻辑 ID 和各段原生 ID 解析到同一逻辑会话及当前原生段。[变化订阅](../../packages/application/src/service/change_feed.rs)保留客户端请求标识和游标，按当前原生段接收文件通知；原生段变更或重新取得观察租约时校验保留的历史投影，并沿原有游标协议投递。 | [分段订阅及重连](../../packages/application/src/service/change_feed_tests/segments.rs) |
| 翻页需要读取多少原生历史？ | [列表读取](../../packages/application/src/local/list_refresh.rs) 先合并目录，再按[当前视图的窗口](../../packages/application/src/local/organization/window.rs)挑选缺失摘要。不分组时各运行时共享一页，置顶和各状态组分别翻页。[文件摘要索引](../../packages/application/src/local/browsing/summary_store.rs) 按宿主、执行目标、运行时、历史目录隔离。 | [跨运行时翻页、搜索和重启](../../packages/application/src/local/organization/pagination_tests/summary_pages.rs)、[缺页重试](../../packages/application/src/local/organization/pagination_tests/windows.rs) |
| 刷新目录需要重扫历史吗？ | [Codex](../../packages/agent-runtime/src/native/codex_coverage.rs) 用原生索引读取最新元数据。首次建档、索引漏项、文件替换或未收录文件变化时才走原生修复。已收录会话继续写入不阻塞索引复用。[Cohub](../../packages/agent-runtime/resources/cohub_history.mjs) 并行读取账号目录和会话页，仅从历史会话获知的 Space 保留分组，打开时再查询绑定。 | [写入中重启及索引缺项](../../packages/agent-runtime/src/native/codex_active_index_tests.rs)、[历史分组与运行环境](../../packages/agent-runtime/tests/scripts/cohub-directory.test.mjs) |
| 客户端方法在哪一层选执行端？ | [绑定入口](../../packages/bindings/src/lib.rs) 按业务列出模块。[轮次](../../packages/bindings/src/turns.rs) 组装命令，[分发](../../packages/bindings/src/dispatch.rs) 选择后端，[输入区](../../packages/bindings/src/composer.rs) 处理独立的草稿存储和附件转交。 | [视图隔离](../../packages/bindings/src/client_view_tests.rs) |
| 失败会把哪些信息带给客户端？ | [Failure](../../packages/application-api/src/failure.rs) 持有一份错误详情，应用和远端可以直接返回它。[进程内诊断](../../packages/application-api/src/failure/diagnostics.rs) 不进入远端消息。[绑定层](../../packages/bindings/src/diagnostics.rs) 关联操作编号和可恢复的用户提示。 | [远端字段和分类](../../packages/application-api/src/failure.rs)、[客户端提示和敏感信息](../../packages/bindings/src/diagnostics/tests.rs) |
| 新命令的字段、路由和执行分别在哪定义？ | [Command](../../packages/application-api/src/command.rs) 按职责声明字段，顺序决定 UniFFI 编号。[路由策略](../../packages/application-api/src/command/traits/policy.rs) 借用参数，[轮次分发](../../packages/application/src/commands/dispatch/turns.rs) 消费参数。两处都要穷举所属组的命令。 | [请求样例](../../packages/application-api/src/command/delivery.jsonl)、[投递、版本与历史失效](../../packages/application-api/src/command/traits_tests.rs) |
| 登录期间还可以执行哪些命令？ | [命令分发](../../packages/application/src/commands/dispatch.rs) 把命令映射到操作与回执。[应用入口](../../packages/application/src/commands.rs) 对不切换会话的命令默认使用 `standard`，允许在登录时执行的命令显式选择 `allowed_during_login`。操作当前会话时，`with_live_conversation` 先聚焦，再校验运行时地址。 | [登录期间读配置、取消登录和关闭应用](../../packages/application/src/local/shutdown_tests.rs)、[恢复发送队列](../../packages/application/src/service/execution_tests/codex_queue.rs) |
| 两个命令共用名称时，执行路径也一样吗？ | [CommandKind](../../packages/application-api/src/command/kind.rs) 列出共用诊断名的命令。[LiveStart](../../packages/application-api/src/command/traits.rs) 说明发送前是否先读历史、是否取代重启续跑。[服务分发](../../packages/application/src/service/command_dispatch.rs) 执行这份计划。 | [手动发送取代续跑，附件被拒时继续恢复](../../packages/application/src/local/restart_resume/tests.rs) |

## 授权、提交与历史编辑

| 设计问题 | 从这里读 | 回归检查 |
| --- | --- | --- |
| 连续原地重发后，实时与冷读的消息身份怎样保持一致？ | [封存段投影](../../packages/application/src/local/continuation/projection.rs) 根据原生截止位置、交接记录和段编号生成前缀，[编辑重建](../../packages/application/src/local/editing/in_place.rs) 与冷读使用同一实现。封存首段保留原会话已有标题，包括首条消息标题。历史段读取不完整时，[编辑资格](../../packages/application/src/local/editing.rs) 返回无法确认的原因。 | [Codex 三次重发与冷读](../../packages/application/src/local/editing/tests/codex/resend.rs)、[Claude](../../packages/application/src/local/editing/tests/claude/resend.rs)、[Pi](../../packages/application/src/local/editing/tests/pi_resend.rs) |
| 会话是否在运行、要不要处理、能否停止或继续？ | [会话活动](../../packages/application/src/local/session/activity.rs) 为每个会话生成唯一的 [ConversationActivityFact](../../packages/application-api/src/records/activity.rs)，子任务的活动向所有上级合并。列表分组、停止和继续都读它，客户端不再组合 `runState` 与待答问题。 | [合并顺序与多级子任务](../../packages/application/src/local/live/activity_merge_tests.rs)、[提问、授权与停止中](../../packages/application/src/local/organization/pagination_tests/activity_facts.rs) |
| 视图隔离和提交取消分别由谁决定？ | [ClientView](../../packages/application-api/src/command/records.rs) 区分主视图和独立视图。[分发](../../packages/bindings/src/dispatch.rs) 将视图与本次提交的可选取消信号交给 [ApplicationService::submit](../../packages/application/src/service.rs)。等待变更和首轮发送都保留原视图。 | [视图偏好隔离与单次取消](../../packages/application/src/service/usage_tests.rs)、[窗口关闭和共享后端](../../packages/bindings/src/client_view_tests.rs) |
| 附件就绪后，异步读取历史时如何保留原请求？ | [附件准备](../../packages/application/src/service/file_staging.rs) 把命令、视图、取消信号、回复通道和附件放进 [StagedLiveCommand](../../packages/application/src/service/execution.rs)。[编辑准备](../../packages/application/src/service/conversation_history.rs) 检查视图仍然有效后交回同一条命令。 | [编辑取消和延迟确认](../../packages/application/src/service/pi_edit_tests.rs)、[视图重新打开](../../packages/application/src/service/observation_tests.rs) |
| 附件字符串代表什么？ | [TurnAttachment](../../packages/application-api/src/records/turn.rs) 区分草稿附件 ID、上传引用和本地路径。上传引用保留完整键。[应用](../../packages/application/src/commands/attachment_delivery.rs) 核对上传视图并拒绝远端传入的本地路径。 | 两个文件末尾的解析和跨视图用例 |
| MCP 客户端看到的能力与入口一致吗？ | 各入口用同一个 [rmcp ToolRouter](../../packages/mcp/src/server.rs) 提供列表、单项查找、调用和[连接报告](../../packages/mcp/src/server/connection.rs)。本机助手使用握手和工具发现的结果生成同一份报告。目录只表达入口能力，授权仍在请求时判断。 | [工具与资源回执](../../packages/mcp/tests/contract.rs)、[助手握手](../../packages/mcp/tests/stdio.rs)、[网关目录](../../app/remote-relay/src/mcp/client_tests/tools.rs) |
| 参数能通过工具声明，为什么执行却报错？ | 在[注册工具](../../packages/mcp/src/server.rs)时由请求类型生成声明。互斥或有条件必填的字段按[整份请求](../../packages/mcp/src/server/local.rs)分支。Serde 负责解码，schemars 输出声明，长度、范围等注解不会替执行路径校验。以[同一组正反例](../../packages/mcp/tests/recording.rs)同时检查两边。 | [声明与实际调用](mcp.md#工具声明与实际调用) |
| 配置导入会不会悄悄少一个参数？ | [编辑器](../../packages/application-api/src/resource_library/mcp_json.rs)和[原生收录](../../packages/agent-runtime/src/management/canonical/parse.rs)共享 [MCP 声明解析](../../packages/conversation/src/resources/mcp.rs)。已知字段用类型解码，未知项提示字段名。原生时间单位留给对应适配器。内部类型之间用[完整匹配](../../packages/application/src/local/resource_library.rs)转换，避免字段随 JSON 名称变化而静默丢失。 | [原生导入与子代理](../../packages/agent-runtime/src/management/command_tests.rs)、[编辑器导入](../../packages/application-api/src/resource_library/mcp_json.rs) |
| 连接地址在哪里校验？ | 用协议库解析主机、端口等结构，在配置边界另行判断允许的协议和库会自动修复的非法写法。[Cohub](../../packages/agent-runtime/src/cohub/config.rs) 的启动配置和会话链接共用同一个解析入口。 | [端口、凭据和 IPv6](../../packages/agent-runtime/src/cohub/config.rs) |
| MCP 怎样解释没有命中的资源？ | [工具入参](../../packages/mcp/src/library.rs) 从资源库类型生成声明。[规则求值](../../packages/application-api/src/resource_library/assembly.rs) 与[逐项解释](../../packages/application/src/local/collaboration/operations/library.rs) 共用条件检查，胜出规则取自实际预览结果。已保存的绑定和本次装配决定分别查询。 | [空结果、规则冲突、手动覆盖与来源可见性](../../packages/application/src/service/execution_tests/resources_mcp.rs) |
| 授权按请求还是按会话判断？ | [协议库](../../packages/mcp/src/access.rs) 让 Request 声明访问类别，Scope 在解析会话后按动作检查。远端的[授权选择](../../packages/remote/src/session_share/mcp_access.rs) 和应用的[执行检查](../../packages/application/src/local/collaboration/operations.rs) 使用同一组类型。 | [权限矩阵](../../packages/mcp/tests/contract.rs)、[撤销旧网关](../../packages/remote/src/mcp_gateway.rs) |
| 同一条命令能触发多次审批吗？ | [Codex 请求](../../packages/agent-runtime/src/native/codex/interactions.rs) 按 RPC 分开处理，给出源线程、操作和申请范围。会话目录授权不能通过只允许单次授权的入口接受。 | [同一工具的不同网络目标与目录授权](../../packages/agent-runtime/src/native/codex/commands/tests/collaboration.rs) |
| 远端发送用指定目标还是输入区当前选择？ | [SendTarget](../../packages/remote/src/session_share.rs) 在接收请求时解释旧协议字段。[设备控制](../../packages/bindings/src/remote/session_share/control.rs) 分开处理目标预览、发送缺省值和编辑时保留附件。 | [共享会话](../../packages/bindings/src/remote/session_share_tests.rs)、[中继回执](../../app/remote-relay/tests/session_share.rs) |
| 预览和发送如何选择下一轮设置？ | [NextTurnInput](../../packages/application-api/src/next_turn.rs) 按目标运行时合并明确选择、当前轮次和新会话默认值。历史模型必须由原生提供商身份或实际网关绑定识别；已确认原生记录使用 Velune 网关而缺少绑定键时，只允许按提供商模型 ID 唯一匹配托管模型；已有会话不继承其他会话的上次模型、强度和权限。目录未读或身份不完整时沿用会话；预览可显示已知身份，发送缺省模型代表沿用，由宿主解析。仅明确切换代理或模型才允许进入[上下文交接](../../packages/application/src/local/conversations/sending.rs)。 | [历史模型身份](../../packages/application-api/src/next_turn/tests/history_identity.rs)、[远控目录未读](../../packages/application-api/src/composer/tests.rs)、[远控发送意图](../../packages/bindings/src/remote/session_share/control.rs) |
| 排队消息的每个操作在哪里决定可否执行？ | [队列操作审查](../../packages/application/src/local/follow_up/actions.rs) 让快照和真实提交共用同一准入函数，随快照给出启用状态、原因、版本、操作标识和移动目标；客户端只消费这份结果，点击时转发菜单捕获的 review，由核心复核并返回拒绝原因。 | [快照审查与提交矩阵](../../packages/application/src/local/follow_up/preparation_tests/actions.rs)、[Cohub 原生队列](../../packages/application/src/service/cohub_tests/server_turns.rs) |
| Codex 同账号的模型切换如何保持原会话？ | [同账号解析](../../packages/application/src/local/model_selection/same_account.rs) 比较 Codex 登录与直接订阅提供商的稳定账号范围，缺少身份或凭据代次不匹配时保留不同提供商的判断。Codex 0.180 恢复线程拒绝更改 provider ID，因此同账号跨原生／网关明确选择映射到原提供商的物理模型，反向要求原网关提供商唯一匹配。原会话续发保留原路径的请求配置，选择器关联由核心的[账号后台观察](../../packages/application/src/provider_account/same_account.rs)提供，首读等待期间无标记。原生登录文件、订阅凭据及其代次变化使结论失效，远端在已有模型目录与账号／额度观察时重新核对；三端现有模型数据通知刷新输入目标，排队状态预览亦使用后台观察结果。[TurnOptions](../../packages/application/src/local/model_selection/turn_options.rs) 统一解析续发、排队、编辑重发和原生分叉的明确模型选择，实际发送重新核对账号身份。不同账号遇到加密历史时，失败注明目标模型与「沿用当前」操作。 | [双向同账号续发及加密历史](../../packages/application/src/local/model_selection/same_account_tests.rs) |
| 为编辑而停下当前轮次，回执交给谁？ | [LiveOperation](../../packages/application/src/local/execution_workers/operation.rs) 指明哪些操作共用命令票据。[执行器](../../packages/application/src/local/execution_workers/owner.rs) 先结算取消和资源清理，再按完成结果继续编辑或交接。 | [票据归属与工作线程回收](../../packages/application/src/local/execution_workers/tests.rs) |
| 跨运行时接续时，哪些历史会交给模型？ | [HandoffPlan](../../packages/application/src/local/continuation/delivery.rs) 区分引用和导入，两条路径先封存同一段历史。[OwnedImport](../../packages/agent-runtime/src/import/ownership.rs) 保留新会话、消息来源和清理凭据。 | [历史变动和引用显示](../../packages/application/src/local/conversations/trajectory_tests.rs)、[导入副本归属](../../packages/agent-runtime/tests/native_import_ownership.rs) |
| 截断历史和只删几条消息有什么区别？ | [ContextExport](../../packages/agent-runtime/src/history/context.rs) 只在截断处为未完成的工具调用补取消结果。[Codex 历史](../../packages/agent-runtime/src/native/codex_history/context.rs) 按原生消息 ID 确定同一轮中重复输入的位置。 | [历史删除和压缩边界](../../packages/agent-runtime/tests/native_context_deletion.rs) |

## 代理输入与恢复

| 设计问题 | 从这里读 | 回归检查 |
| --- | --- | --- |
| Claude 的前台和后台会话如何启动和收取事件？ | [SessionLaunch](../../packages/agent-runtime/src/native/process_lifecycle.rs) 提供启动参数。[Claude 会话](../../packages/agent-runtime/src/native/claude.rs) 将原生事件分给前台、侧聊和后台处理。 | [发送回执](../../packages/agent-runtime/src/native/background_tests.rs)、[后台工作](../../packages/agent-runtime/src/native/background_tests/background.rs) |
| Claude 收到追加指令就代表这轮用到了它吗？ | [输入归属](../../packages/agent-runtime/src/native/claude/membership.rs) 区分写出、投递确认、开始和结果。原生回复能指认多条输入，后台通知不能单独启动等候中的输入。[历史读取](../../packages/agent-runtime/resources/claude_context.py) 按来源和投递记录恢复实际使用的追加指令。 | [同轮合并、晚启动、失败与迟到的回执](../../packages/agent-runtime/src/native/background_tests/recovery.rs) |
| 同轮有多条指令，能从哪条分叉？ | 同轮最后一条被采用的指令承接结果。能否复制还取决于[执行归属和分叉](#执行归属和分叉)所需的原生证据。 | [跨代理同文追加](../../packages/application/tests/runtime_contract/input.rs)、[压缩前分叉与来源改变](../../packages/application/src/local/editing/tests/claude.rs)、[断线后重放](../../packages/agent-runtime/src/native/claude_detached.rs) |
| 交接时哪些内容算用户指令？ | [ContextMessage](../../packages/agent-runtime/src/import/context.rs) 分开表示模型角色与输入用途。只有真实输入可携带来源标识。删除一轮的首条输入后，导出时把保留的第一条追加指令作为该轮起点。运行事件和维护摘要保留为上下文。 | [交接与重读](../../packages/agent-runtime/tests/claude_handoff_context.rs)、[删除和同文输入](../../packages/agent-runtime/tests/native_context_deletion.rs)、[历史边界](../../scripts/check-claude-history.py) |
| 子代理的请求由谁处理？ | [实时关系](../../packages/conversation/src/sub_agent_live.rs) 区分直接父级和持有连接的会话。[Claude 请求](../../packages/agent-runtime/src/native/claude/interactions.rs) 按来源、请求标识、问题和选项核对应答。[ApprovalMode](../../packages/conversation/src/interaction.rs) 区分普通、需明确选择和只能在原端授权的请求。 | [重名问题与专用审批](../../packages/agent-runtime/src/native/claude/question_reconciliation_tests.rs)、[子流、嵌套和跨次进度](../../packages/agent-runtime/src/native/background_tests/background.rs) |
| Pi 在工具调用后收到追加，还是在答完后收到下一条？ | [实时事件](../../packages/agent-runtime/src/projection/events.rs) 按实际输入和工具调用分组。一个 `agent_start` 到 `agent_settled` 之间可以完成多轮。[活动分支](../../packages/agent-runtime/resources/pi_transcript.mjs) 在应用编辑前确定归属，给[分叉和交接](../../packages/agent-runtime/resources/pi_sessions.mjs) 同一原生终点。[RPC 桥](../../packages/agent-runtime/resources/pi_rpc.mjs)把重试和隐藏的终态写成非消息条目，保留归属且不进入模型请求。 | [追加、失败和恢复](../../packages/agent-runtime/src/projection/execution_tests.rs)、[重读和交接](../../scripts/check-pi-projection-snapshot.mjs)、[分叉后首个模型请求](../../scripts/check-pi-executions.mjs)、[图文分叉](../../packages/application/src/local/editing/tests/pi_sdk.rs) |
| Pi 扩展的问题何时失效？ | [RPC 桥](../../packages/agent-runtime/resources/pi_rpc.mjs) 为带 AbortSignal 的问题转发撤回通知。[问题表](../../packages/agent-runtime/src/pi_dialogs.rs) 按原生请求 ID 回复，模型结算不清空独立问题。 | [同名问题撤回、超时和断线](../../packages/agent-runtime/src/pi_dialogs.rs)、[真实 SDK 撤回和逆序应答](../../scripts/check-pi-dialogs.mjs) |
| Pi 编辑何时能发出替换输入？ | [编辑流程](../../packages/application/src/local/editing/pi_async.rs) 将删除和替换分开。[替换](../../packages/application/src/local/editing/pi_async/replacement.rs) 核对回退后的历史前缀并等待模型确认。[原生回执](../../packages/agent-runtime/src/pi_session/confirmation.rs) 核对发送票据和请求 ID。 | [原生代际与输入确认](../../packages/agent-runtime/src/pi_session/edit_tests.rs)、[编辑队列和失败恢复](../../packages/application/src/service/pi_edit_tests.rs) |
| 如何区分新发、恢复和等待原生确认？ | [PromptStart 和 PromptDelivery](../../packages/application/src/local/conversations/sending/prompt.rs) 分开表达发起方式和回执状态。[TurnStart](../../packages/agent-runtime/src/native/turns.rs) 携带对应的启动条件。重启后恢复 Codex 需要历史摘要和截止时间。[Executions](../../packages/conversation/src/execution.rs) 记录消息属于哪次执行。 | [发送确认](../../packages/application/src/service/execution_tests/codex_acknowledgements.rs)、[队列回执](../../packages/application/src/service/execution_tests/receipts.rs) |
| Codex 续跑后怎样保留完整答案？ | [历史投影](../../packages/agent-runtime/src/native/codex_history/projection.rs) 把原生轮次和各自的结果按顺序记入执行记录。[分叉截点](../../packages/agent-runtime/src/native/codex_fork.rs) 在首条输入前回退，在末条输入的工作结束后复制。同轮补充输入之间不能分叉。裁掉成员的轮次不能再作为回退截点。即使运行编号相同，也要核对输入内容和归属。 | [续跑、补充输入、原生截点与独立任务](../../packages/application/src/local/editing/tests/codex.rs) |
| 分叉后重开，怎样找回原始输入和模型？ | [历史读取器](../../packages/agent-runtime/src/native/codex_history/rollout.rs) 通过 App Server 定位分页副本引用的父会话，按 `history_base` 核对身份、字节数和末条序号。父记录不可用时，保留原生轮次，不用无标签的回答覆盖上次中断。 | [多层分叉、失效截点和缺失记录](../../packages/agent-runtime/src/native/codex_history/tests/lineage.rs) |
| 给另一个 Agent 发消息会获得停止权限吗？ | [协作调用](../../packages/conversation/src/message.rs) 保留发送方和逐个接收方的结果。[活动跟踪](../../packages/agent-runtime/src/native/codex_activity.rs) 依据原生父子关系或创建回执认定归属。[代理列表](../../packages/application-api/src/agent_rows.rs) 结合当前等待和最近一次工作的结果显示状态。 | [父子关系和无关线程](../../packages/agent-runtime/src/native/codex/commands/tests/collaboration.rs)、[代理状态](../../packages/application-api/src/agent_rows/tests.rs) |

## 环境、模型与进程

| 设计问题 | 从这里读 | 回归检查 |
| --- | --- | --- |
| 新建、恢复和旁观会话分别需要什么？ | [CohubOpen](../../packages/agent-runtime/src/cohub/session/open.rs) 限定启动参数。用 [LiveConversation 和 BackgroundWork](../../packages/agent-runtime/src/live.rs) 区分交互会话与后台任务，用 [PreviousSelection](../../packages/agent-runtime/src/send_plan.rs) 区分尚未读到模型和已知使用默认模型。 | [恢复与旁观](../../packages/agent-runtime/src/cohub/tests.rs)、[后台工作](../../packages/agent-runtime/src/native/background_tests/background.rs) |
| 断线后谁负责代理的临时 HOME？ | [会话资源选择](../../packages/application/src/local/resource_library/overlay.rs)生成[可复用的启动输入](../../packages/agent-runtime/src/management/session_home.rs)。[执行端](../../packages/agent-runtime/src/management/session_home.py)在启动时创建视图，进程退出时回收。进程桥只传输，接回时不重做装配。 | [断线后继续读取并退出](../../packages/agent-runtime/src/execution/bootstrap_tests.rs)、[并发、崩溃和注销](../../packages/agent-runtime/tests/test_execution_home.py)、[历史与凭据刷新](../../packages/agent-runtime/src/management/session_home/tests.rs) |
| 远端启动检查何时重新探测 Node？ | [RemoteExecutableProbe](../../packages/agent-runtime/src/execution/executable_preparation.rs) 用 `NodeVersionCheck` 区分跳过、首次确认和基于上次结果确认。[调用方](../../packages/application/src/local/executable_health/location.rs) 提供先前观察到的文件。 | [原地替换后的版本确认](../../packages/agent-runtime/tests/test_remote_bootstrap.py)、[远端实际收到的参数、环境与输入](../../packages/agent-runtime/src/execution/bootstrap_tests.rs) |
| 同一个 CLI 作为代理和订阅提供商，谁控制工具？ | [Devin 代理](../../packages/agent-runtime/src/acp_adapter.rs)控制工作区会话和权限。[ACP](../../packages/ai-provider/src/acp_cli/mod.rs) 和 [Claude Code](../../packages/ai-provider/src/claude_code/mod.rs) 订阅适配器在协议转换前应用[工具规则](../../packages/ai-provider/src/cli_tools/incoming.rs)。[网关](../../packages/gateway/src/runtime/attempts.rs)按结果调度，保留原请求供下一成员使用。参见 [Devin 订阅直连调研](devin-inference.md)。 | [同协议的适配器差异](../../packages/ai-provider/tests/request_preparation.rs)、[跨成员保留工具](../../packages/gateway/tests/dispatch/codex_subscription.rs)、[回传工具结果](../../packages/gateway/tests/antigravity.rs)、[代理插话](../../packages/application/tests/runtime_contract/devin.rs) |
| 首个请求会用到哪些网关服务？ | [应用装配](../../packages/application/src/local/execution.rs) 捕获本次会话的身份和后端。[RunnerLaunch](../../packages/gateway/src/runtime/mod.rs) 在启动监听前安装调度、配额与追踪上下文。 | [网关路由](../../packages/gateway/tests/dispatch/routing.rs)、[配额与请求接纳](../../packages/gateway/tests/dispatch/admission.rs)、[会话归因](../../packages/application/src/local/turn_analytics.rs) |
| 新协议的输入字段和模型限制放在哪？ | [Protocol 和 NativeRequest](../../packages/ai/src/native.rs) 声明规则。[提供商](../../packages/ai-provider/src/native.rs) 校验请求，[网关](../../packages/gateway/src/analytics/prompt.rs) 按协议读取输入。 | 协议模型冲突用例和网关跨协议用例 |
| 谁负责进程和派生工作进程的退出？ | [GroupedChild](../../packages/process/src/lib.rs) 持有子进程和进程组。[Claude Code](../../packages/ai-provider/src/claude_code/process.rs) 和 [ACP 订阅](../../packages/ai-provider/src/acp_cli/process.rs) 复用同一生命周期。 | 进程库的工作进程管道关闭用例 |

## 诊断与回归

| 设计问题 | 从这里读 | 回归检查 |
| --- | --- | --- |
| Mac 上显示空闲后，为什么改名仍会报忙？ | [写入检查](../../packages/application/src/local/reaping.rs)等旧运行时完成收尾。Mac [按父进程找子进程](../../packages/process/src/platform/macos.rs)，用启动时间核对身份，不依赖外部命令返回。 | [独立会话的孙进程释放输出管道](../../packages/process/tests/macos.rs) |
| 追踪缺少上游信息时如何解释？ | [TraceParent](../../packages/telemetry/src/operation.rs) 区分本地根操作和丢失上游的远端请求。[远端入口](../../packages/remote/src/service.rs) 指明来源。 | [跨请求追踪](../../packages/telemetry/src/wire_tests.rs) |
| 日志磁盘暂不可用时，谁决定如何恢复？ | [LocalJournal](../../packages/telemetry/src/local_log.rs) 声明启动要求和写入回执，[LogFiles](../../packages/telemetry/src/local_log/files.rs) 负责重开、轮转和保留。 | [恢复和持久化回执](../../packages/telemetry/src/local_log/journal_tests.rs) |
| 如何复现执行时序？ | [测试场景](../../packages/application/src/service/execution_tests.rs) 通过 [TempRoot](../../packages/test-support/src/temp_root.rs) 创建隔离目录和程序。可单独阅读[对端脚本](../../packages/application/src/service/execution_tests/fixtures/codex_control.py)。 | [运行中取消与拒绝](../../packages/application/src/service/execution_tests/codex_control.rs) |

移动 Rust 模块可能改变 UniFFI 校验值，即使客户端函数签名保持不变。验证客户端时用同一次原生构建生成的库和绑定。[构建脚本](../../scripts/build-support.py) 会校验输入和配套产物。

## 执行归属和分叉

一次发送有三个不同的问题。回执说明代理接纳了哪条输入。[执行记录](../../packages/conversation/src/execution.rs)说明哪些输入共同得到一个结果。分叉还要确认从原生历史复制到哪里。接入新代理时可以沿用[同文追加、失败和分叉的对照用例](validation.md#执行边界)。

- 每条输入都能在会话中单独定位。同一轮可以有多条输入，也可以因续跑有多次原生运行。`runs` 只保留有原生编号的运行，没有编号时也能以原生事件确定成员。
- `Inferred` 表示推断。`Partial` 表示已知归属但只保留部分成员，仍可把它们放在一起阅读。只有 `Native` 且成员齐全的记录才进入[原生执行遍历](../../packages/conversation/src/snapshot.rs)，缺口不能跳过。独立任务和手动压缩不延长上一轮。
- Cohub 按原生输入编号接纳和排队。只有 `merged` 和 `summary.mergedIntoTurnId` 一起出现，才能把输入归入[目标执行](../../packages/agent-runtime/resources/cohub_executions.mjs)。目标执行决定结果，最后一条输入提供分叉位置。中断后另开的执行保留自己的结果。跨页时读齐双方，缺失目标、成环或中间夹有其他工作时保留输入并关闭分叉。用[事件乱序与重连](../../packages/agent-runtime/tests/scripts/cohub-executions.test.mjs)和[跨页分叉](../../packages/application/tests/runtime_contract/cohub.rs)核对。
- 从结果分叉时，Codex 按[最后一次已结束的原生运行](../../packages/agent-runtime/src/native/codex_fork.rs)复制。Pi 需要日志截点 `replay_through`，它可以指向没有可见消息的条目。Claude Code 缺少可用的原生截点时可以从[已核实的上下文](../../packages/application/src/local/editing/translation.rs)重建。提交前[复核](../../packages/application/src/local/editing.rs)同轮每条输入的身份、图文顺序和截点，只比对末条指令会漏掉较早的修改。

## 开始新轮次的执行选择

[TurnOptions](../../packages/application/src/local/model_selection/turn_options.rs) 由宿主解析模块构造。普通发送、回答提问、续跑、侧聊和定时任务使用同一模型、权限和推理强度校验。已有会话未明确切换模型时，普通发送和编辑消息均沿用历史模型身份、提供商和强度；无可确认的值交给原生代理。编辑在截断或复制历史前解析一次，之后的原地重发与分叉发送复用同一结果。重启续跑使用关机时保存的中断轮配置。Codex 区分观测到的配置默认值、显式选择和原生恢复的历史身份，恢复历史会话时只有显式选择才覆盖原生提供商与模型；明确保存的选择由共享会话远控在宿主读取，目标失效直接返回原始诊断。目录未观察、刷新中或刷新失败时，已有列表仍可供界面显示，但不据此拒绝选择。排队的等待原因和发送使用同一投递计划解析函数。

## 会话目录和摘要的边界

原生目录决定会话是否存在。全局排序、归档、筛选和分组计数需要完整的目录元数据。Codex、ACP 和 Cohub 通过原生分页接口读取元数据。Claude Code、Pi 和 DeepSeek 从文件目录取得定位信息和版本，再按当前窗口读取摘要。展开分组和加载下一页沿用这份目录。搜索范围可以跨过当前窗口，缺失摘要仍分批读取。

搜索续接会话时，只把目录中仍可读取的缺失摘要交给后台补读。首段或末段的来源已停用、被删除、被其他类型复用，或读完目录仍找不到该段时，保留已确认的命中并返回部分覆盖和具体原因。此时即使没有命中也不能断言不存在。共享目录离线时，同一环境只报告一次。回归见[续接会话搜索](../../packages/application/src/local/organization/pagination_tests/search_links.rs)和[共享目录恢复](../../packages/application/src/local/runtime_environment_tests/cage_activity.rs)。

宿主的 `summary-index-v1` 只保存可重建的摘要、文件版本和续读位置。标题可能取自首条消息。文件版本必须与当前目录一致才能直接命中，打开正文仍向原生运行时读取。Claude Code 的[追加读取](../../packages/agent-runtime/resources/claude_summary.py)会核对文件身份、已读前缀的头尾采样和分支连接。截断、压缩、分支切换或采样不匹配会触发单文件重读。采样只适用于按末尾追加的日志，无法证明文件中段未经改写。

一次刷新中的单来源窗口和合并窗口共用本轮的失败记录。某页读取失败时，保留已校验的缓存命中和先前已读的页，只给未取到的会话附上诊断。本轮不再请求同一阶段的失败项，下次刷新再试。回归见[摘要部分失败与恢复](../../packages/application/src/local/organization/pagination_tests/summary_pages.rs)。

文件通知只刷新命中的运行时。每个订阅列表的视图都按自身的归档状态、分组和翻页位置选择窗口。可复用的目录读取和摘要请求由宿主合并。Cage 的活动探测与目录读取共享连接恢复信号。来宾停机或探测失败后，第一次成功读取活动时，即使运行中的会话仍为空，也会为有临时读取故障的来源补取目录。后续成功探测不重复补取。回归见[空闲来宾恢复后通知列表订阅者](../../packages/application/src/local/runtime_environment_tests/cage_activity.rs)。

## 执行期资源隔离

按[代理、会话和执行的归属](../prd/working-with-agents.md#代理身份会话和执行)，仅在启动时生成配置视图，由执行端在结束时释放。远端进程桥转交启动输入、管理进程和重连，不保存配置副本或管理资源租约。执行端崩溃后，同一代理下次装配文件资源时回收无主视图。

优先使用启动参数、Pi 加载器和 ACP 协议。需要临时文件时，执行环境须提供 Python 3。Linux 和 WSL 在权限允许且目标已存在时，将变动的文件或目录私有挂载到原路径，其他进程仍看到原内容。macOS 和不满足挂载条件的环境使用私有目录和符号链接。两种方式都整包替换同名技能，不拼接旧脚本。

Codex 使用私有挂载时，`CODEX_HOME` 的值不变。使用私有目录时，`CODEX_HOME` 指向临时视图，SQLite、历史、记忆和写锁仍在原目录。SQLite 记录历史文件的绝对路径，因此要[保留续接历史的链接](../manual/resource-library.md#断线退出和重新启动)。

Unix 私有目录只合并 Codex `auth.json` 和 Claude Code `.credentials.json` 中能识别的现有令牌刷新。若代理原子替换了链接，执行结束时核对原文件和可用的账号标识。原文件已更新或已删除时，保留原生状态。钥匙串、首次登录和其他配置文件不参与合并。
