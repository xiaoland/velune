# Agent 运行时

本 unit 实现通用 ACP v1 接入，以及 Pi RPC／SDK、Codex app-server、Claude Code stream-json 和 DeepSeek Harness ACP 的专用适配器。它负责原生控制、会话读取与消息 projection；真实会话由各 Harness 持久化，Velune 不复制为另一套会话历史。Pi 适配器另提供显式来源的认证交互和只读提供商发现。

Claude Code 的展示历史沿 `parentUuid` 选择当前分支，并在压缩边界通过 `logicalParentUuid` 接回压缩前记录；`isCompactSummary` 只参与模型上下文，不冒充用户消息。导出上下文仍使用压缩后的原生链和保留片段，不能把完整展示历史重新塞回模型。手动压缩后上下文计数更新自原生压缩结果／持久边界，维护请求不累计到用户轮的输入输出用量。

Codex 子 Agent 的原生 `inter_agent_communication`／带来源标记的 `response_item` 并未被 app-server 展示 API 暴露为用户条目。适配器从 `thread/read` 确认的 rollout 补充输入，只接受仍存在于原生历史 API 中的轮次，不从普通助手正文猜测来源；本机和 SSH 使用相同规则。主会话不把子 Agent 回报冒充用户输入。子会话详情通过父执行实例的后台任务状态显示执行中，Claude 子会话文件也参与定向刷新。

Claude Code 执行子进程显式设置 `CLAUDE_CODE_ENTRYPOINT=velune`，保留 print / stream-json 与原生控制协议。2.1.292 已在隔离 HOME、合成凭据和回环上游下验证请求入口标签、流式输出、动态 MCP、审批拒绝、侧聊、中断后续发及跨进程 resume。入口变量属于未公开支持的 CLI 行为；该验证不证明真实订阅配额收益，也不扩大兼容版本区间。

各适配器的模型目录返回 `ModelOption`：原生模型、该 Harness 对它接受的推理强度与速度档位，取自 Harness 自身目录（Codex `model/list` 的 `supportedReasoningEfforts`、Claude Code initialize 的 `supportsEffort`／`supportedEffortLevels`、Pi `reasoning` 模型的 `PI_THINKING_LEVELS`；DSH 与通用 ACP 暂无对应目录字段，为空）。

权限模式由版本类型声明（`RuntimeVariant.permission_modes`）。`TurnInput.permission_mode` 是这一轮的模式；为空时 adapter 不发送任何权限设置。Claude Code 2.1.286 的取值是其 `--permission-mode` 接受的六种（manual、acceptEdits、plan、auto、dontAsk、bypassPermissions），作为该轮控制进程的启动参数；不传时 Claude Code 在 `--resume` 中沿用会话上次的模式，CLI 没有“回到默认”的取值。Codex 0.166 的取值对应其预设：read-only、workspace（Default）、auto-review、full-access，映射为 `turn/start` 的 `approvalPolicy`、`sandboxPolicy` 与 `approvalsReviewer`；Velune 托管路径每轮重启 app-server 后恢复线程，上一轮的覆盖不会保留。因此“沿用会话当前模式”由 application 负责，见其 README。Pi、DSH 与通用 ACP 不声明权限模式，ACP Agent 自报的模式仍是会话配置项。范围外的模式在发送前被拒绝。

用户消息的 `turn_settings` 是原生记录里这一轮的配置，读不到就留空：

- Claude Code：历史取该轮提示记录的 `permissionMode`，模型取其后第一条非 `<synthetic>` 回复的 `message.model`，推理强度取该回复记录的 `effort`。
- Codex：历史按 `thread/items/list` 每项的 `turnId`，读本机 rollout（`thread/read` 的 `path`）中的 `turn_context`。取 `model`、推理强度，并把审批策略与 sandbox 反推为上述预设，对不上时保留“策略 · sandbox”原文；SSH 远端的 rollout 不读。
- Pi：取该轮第一条回复记录的 `model`。思考级别只有会话级状态，不逐轮记录。

用户消息的 `turn_usage` 是原生记录里这一轮的 token 用量（输入含缓存读写，输出含推理；Harness 不记录的项留空），`TranscriptTurn.usage` 原样取用：

- Codex：rollout 中该 `turn_id` 最后一条 `token_usage_record` 的 `turn_token_usage`，含推理 token。实时执行时累加 `thread/tokenUsage/updated` 的 `last`；每轮重启 app-server 后 `thread/resume` 重建消息时，从本机 rollout 补回各轮配置与用量（与读历史相同）。
- Claude Code：历史按 message id 去重后累加该轮各回复的 `message.usage`；实时取 `result` 记录的 `usage`。思考 token 取 `output_tokens_details.thinking_tokens`：它原样来自上游响应，上游不报告时 Claude Code 写 0，因此 0 视为未报告、推理留空（Velune 网关的协议转换不产生该字段）。
- Pi：累加该轮各回复的 `usage`（`input` 不含缓存，另加 `cacheRead`／`cacheWrite`）；`reasoning` 只在提供商报告时出现。

同一 `turn_usage` 还记录该轮结束时会话所处的状态，供 composer 的状态栏取最近一轮的值；各项同样只取原生记录：

- 上下文 token（`context_tokens`）是该轮最后一次模型请求的输入（含缓存）加输出。Codex 取 `token_usage_record` 的单次请求 `usage`（实时为 `thread/tokenUsage/updated` 的 `last`）；Claude Code 取该轮最后一条主回复的 `message.usage`；Pi 取最后一条回复的 `usage`。
- 上下文窗口（`context_window`）：Codex 取紧随该记录的 `token_count` 事件的 `model_context_window`（实时为 `modelContextWindow`）；Claude Code 实时取 `result.modelUsage[模型].contextWindow`，会话记录里没有窗口。Pi 的回复记录也没有。窗口由 application 按 managed 模型配置补上或替换，见其 README。
- 费用估算（`session_cost_micro_usd`，百万分之一美元）是 Harness 按自身价目算出的整个会话累计：Claude Code 实时取 `result.total_cost_usd`，历史取最后一条 `cost-state` 的 `totalCostUSD`，任一模型的价格未知（`costBasis` 为 unknown、`hasUnknownModelCost`）时不记录；Pi 累加各回复的 `usage.cost.total`；Codex 不报告。为 0 时不记录。
- 账户额度（`rate_limits`）只有 Codex 报告：rollout `token_count` 的 `rate_limits` 与实时 `account/rateLimits/updated` 的 primary／secondary 窗口（已用百分比、窗口分钟数、重置时间）。

`TranscriptProjection::request` 记下 Velune 为下一轮发送的配置，绑定到之后出现的第一条新用户消息；原生身份确认时迁移，只存在于这次执行的内存中。发送失败用 `withdraw_request` 撤回。`TranscriptTurn.settings` 逐项合并两者：模型优先 Velune 的名称，其余优先原生记录。

在工作区内，它只依赖 [会话契约](../conversation/README.md)，不依赖 AI 服务、网关、application 或 UniFFI。执行配置与网关注入的临时 token 由 application 显式传入；它不选择上游模型路由、保存应用配置，也不拥有原生界面。

`authentication` 与 `provider_source` 通过本包资源中的薄 Pi helper 执行来源操作，返回非秘密的类型化状态和发现结果。application 负责将结果导入网关及原子提交；application 的提供商私有认证解析器通过固定 `pi_auth.mjs` 委托 OAuth 来源解析与刷新，不读取环境里的默认认证。

执行侧通过 `pi_rpc.mjs` 装配固定 SDK。所选 CLI 必须属于支持区间内的外部 Pi 安装，当前验收版本为 1.4.0；原运行时目录继续拥有设置、认证、扩展和会话，Velune 将本次网关模型目录作为额外 provider 配置追加到同一 `ModelRuntime`。因此原生 provider 与 Velune gateway 可以共存，Pi SDK 自己负责 provider 注册、模型选择和派发；普通来源扩展注册不会因为不是 Velune provider 而被拦截。来源读取失败保留错误类别、阶段、退出状态和原始原因；SDK 错误输出供本地诊断使用，不以固定说明替换。常规诊断不采集配置文件或会话正文。unit 只发出 tracing 事件，由消费方装配日志订阅器，RPC 读取线程显式继承其 dispatcher 与 span。`velune/auto` 与注入的 `velune-gateway` 由适配器装配；Velune hook 仅处理其 virtual model，不修改原生 provider 的请求。

Pi 来源适配器按固定 SDK 1.4.0 的协议与有效兼容要求判断可导入性。Chat Completions 的已知设置只在当前网关请求能保持其语义时放行；原提供商和 URL 推断的输出字段、推理格式等默认要求也参与判断。`max_tokens` 来源设置通过可选 Pi 投影交给 application 转换为提供商模型的类型化 wire 选项，adapter 不依赖 AI-provider。未知字段或需要未实现 wire 行为的设置逐项说明原因，不将所有非空 compat 对象一概拒绝，也不把旧 Codex 后端或 Messages API 冒充受支持的 OpenAI 协议。

`activity` 是对本机原生会话的 best-effort 观察：按 Codex rollout、Claude Code project JSONL 与 Pi 会话目录的布局定位会话文件、给出变化标记，并按各 Harness 自己的存活记录判断会话是否正在运行，不论 turn 由谁发起。Codex 0.166 在线程载入期间持有 `thread-writer-locks/<thread id>.lock`（退出后文件残留，锁随进程释放），以不加锁的 `F_GETLK` 查询（macOS 上也报告 `flock`），再由 rollout 末尾的 `task_started`／`task_complete` 等判断 turn 未结束。较新的 Codex（ChatGPT 应用内置的 0.162.0-alpha.17.2 已见）把一个线程分段写入多个 rollout，后续段命名为 `rollout-<本段开始时间>-<thread id>_<segment id>.jsonl`：线程 ID 取段 ID 之前的 UUID，定位与运行判断都用最后写入的一段；Claude Code 2.1.286 每个进程在 `sessions/<pid>.json` 登记会话 ID、状态（busy／shell／idle／waiting）与进程启动时间，busy 或 waiting 且 pid 仍是同一进程（`ps` 的 UTC 启动时间相同）即运行中，不读取同目录的其他文件；Pi 1.4.0 没有存活记录、逐条追加且不保持文件打开，按工作目录相同、在会话文件最后写入前启动的 Pi 进程（进程标题 `pi`／`pi-rpc` 或命令含包路径，排除本进程的子进程）加上末条 user／toolResult 或 `stopReason=toolUse` 判断。进程信息每次观察以 `ps`／`lsof` 读取一次。`last_turn_failed` 从会话文件末尾判断最近结束的轮次是否失败：Codex 为带 `error` 的 `task_complete`，Claude Code 为带 `isApiErrorMessage` 的助手记录，Pi 为 `stopReason: error` 的助手消息；用户停止的轮次不算失败。它不解析展示用历史；Linux 的 `F_GETLK` 不报告 `flock`，该平台的 Codex 判断未验证。

Pi 固定版本及协议边界见 [开发说明](../../docs/development.md)。SDK 与 Node 资源只随需要本地执行的 app 装配，不进入禁用 local-runtime 的绑定产物。

## 版本与原生控制

运行时类型是 versioned variant，family 仅用于展示分组，不作为派发键。四个专用 variant 为 `pi-1.0`（family `pi`）、`codex-0.166`（family `codex`）、`dsh-acp-0.2`（family `deepseek-harness`）、`claude-code-2.1`（family `claude-code`）。各自声明已验证的兼容区间（`Versions::Cli`，语义化版本比较）：≥1.0.2 <1.5.0、≥0.166.0 <0.172.0、≥0.2.0-rc.2 <0.3.0、≥2.1.286 <2.2.0。比较只看 major.minor.patch，alpha、beta 等预发布版本按其正式版计入。Pi 1.4.0 保留了本适配器消费的 SDK／RPC／会话接口，因此沿用 `pi-1.0` 实例身份，并消费 1.1 起的 `agent_settled.aborted` 取消证据。Codex 0.168.0、0.169.0、0.169.1、0.170.0、0.171.0-alpha.13 和 0.171.0 经实际 CLI 验证，沿用 `codex-0.166` 实例身份。专用适配器启动前探测配置的 CLI 版本，协议握手继续检查所需能力。后续版本先用实际 CLI 验证，兼容时提高上限，出现破坏性变化时增加独立 variant 与 adapter。多个 variant 与同 variant 的多个实例可并存。

Codex 0.166 的 `load_for_resume` 同时核对保存的 provider、请求 provider 与启动配置，`turn/start` 再检查当前 provider；旧适配器仅在请求中注入 `velune` 不再成立。新类型在子进程启动参数中注入自己的 gateway provider。原生与托管 provider 之间切换由 application 的既有逻辑会话接续处理；同 provider 恢复仍用原生 thread/resume。0.166 不改写原生 provider，不覆盖原 provider 的定义或凭据。历史、管理、控制探测与原生执行均保留具体 variant，不将 0.166 折回旧类型。

0.166 的 thread/list `readStates`、thread/read `readState` 与 `thread/readState/changed` 投影为 `NativeReadState {conversation_id, revision, unread}`；receipt 不属于通用 Thread 对象。更新用 `thread/readState/update` 的精确 expectedRevision，冲突作为 `read_state_conflict` 返回，不自动重试。旧版和原生不合格线程没有 receipt，继续使用 application 的本地列表规则。Pi 1.4 RPC 没有公开空输入继续命令；直接调用底层 Agent.continue 会绕过 AgentSession 的运行、重试和 settled 生命周期。版本以 `ResumeStrategy::Message("continue")` 声明普通消息兜底，由 application 通过正常发送入口执行；Codex／Claude Code 声明 Native，其余未支持的类型声明 Unsupported。

通用 `acp-v1`（family `acp`）声明协议主版本 `1`（`Versions::AcpProtocol`），描述为“协议 1”。它通过 `acp::Client::connect` 的 `initialize` 协商，既不执行未知程序的 `--version`，也不根据 `agentInfo` 名称或版本筛选 Harness。公开 CLI 版本探测 API 对此 family 明确返回 `unsupported`，调用方应使用协议握手。

## 控制探测预算

原生控制事实由 `control::Target` 的版本适配器解释，application 负责共享观察与准入。`observe_with_budget` 接受跨步骤共用的 `ProbeBudget`；DeepSeek 定位和后续远端锁查询共用同一截止时间与取消标记，不能每启动一个 helper 就重新计时。`ExecutionTarget::probe_output` 保留目标机器与 HOME，子进程仍由 `ProcessTree` 管理；取消或超时停止本次拥有的进程组／Job Object 并回收直接子进程。普通 helper 继续使用 15 秒预算，控制观察默认 5 秒。进程退出后的 stdout／stderr EOF 等待也检查同一预算与取消标记，不再额外取得新的观察期限。

文件打开与部分 OS 调用不能通过取消标记强制中断。调用方必须在真实返回前保留并发名额，预算到期的返回值不能作为可写证据；`tokio::timeout` 或丢弃接收端都不能替代资源回收。该预算不改变完整历史载荷的保留规则，也不是 live RPC 写入／响应的统一异步实现。

## 通用 ACP v1

Antigravity 的快速导入将官方 CLI 1.5.1 或更新版本配置为 `acp-v1`，以 `agy acp` 启动。导入只读取 CLI 版本，连接时再协商 ACP 能力。账户与会话由 Antigravity 管理，模型及推理档位以会话回报为准。 [Google ACP 指南](https://antigravity.google/docs/cli/acp/)

`acp::Config` 接受目标机器上的绝对 `binary`、完整 `args`、显式 `environment`、`ExecutionTarget` 与可选 `os_home`。用户安装的原生 ACP 程序和社区 bridge 均可直接作为启动命令；本包不安装 Agent、不维护程序名单，也不要求通用 ACP 使用 Node 或本包 helper。SSH 与 HOME 复用下文执行边界。设置 `os_home` 时禁止环境表重复设置 `HOME`，避免家目录归属不明确；环境值可能包含秘密，因此该配置不实现 Debug。

wire 类型采用官方 `agent-client-protocol-schema = 1.11.0` 的稳定 v1 模块，关闭默认与不稳定特性。握手只接受协议 1，保留 Agent 信息、认证方法描述和实际协商能力。`create`、`send`、`poll`、`cancel` 与 `reply` 提供会话、流式更新和权限控制；`list_sessions`、`load`、`resume`、`close_session`、`delete_session` 分别检查 Agent 公布的能力。注册表里的静态删除标记不能替代连接上的动态能力。连接会跨 turn 保留，未支持 load 的 Agent 仍可在当前连接持续对话。

显式 `shutdown` 对空闲且支持关闭的会话先发送 `session/close`，让 Agent 完成资源释放与自身持久化，再关闭输入并有界等待进程退出；关闭请求失败仍清理进程并向调用方返回错误。不支持 close 时只关闭连接；忙碌或已失败的连接直接终止。Drop 仅执行进程清理，不阻塞等待新的协议请求。

模型与其他会话配置统一通过 `config_options` 和 `set_config_option(config_id, value)` 暴露。`ConfigOption` 保留 id、名称、说明、可选 category、当前值及带分组的选项；`ConfigValue` 区分 Select 与 Boolean，选项值是不透明字符串，不能拆解或推测 provider。`models`／`select_model` 是首个 `category=model` 配置的便利入口，不替代完整配置 API。没有模型配置、缺少 category 或出现未知配置类型时，仍可使用 Agent 默认值运行；官方 schema 会忽略不支持的可选配置类型。配置响应与 `config_option_update` 都完整替换当前配置。Agent 明确拒绝配置请求时保留原状态；传输中断、超时或无效响应使结果未知，会终止连接并禁止继续发送，不能展示旧配置后猜测成功或自动重试。

权限请求保留 Agent 公布的 opaque option ID，只有调用方的明确选择才会回复；不会默认批准。取消先将待答权限回复为 cancelled，再发送 `session/cancel`，继续消费更新直到原 prompt 响应确认结束。输入输出目前限于文本消息、文本资源、工具与计划 projection；图片、音频和二进制资源显示明确的内容占位。客户端不公布文件系统、终端或终端认证能力，不在 SSH 场景误把目标文件操作执行到本机。`auth_methods` 仅用于描述外部认证入口，本轮没有 `authenticate` API；认证不足的原生错误保留来源码与说明，由用户在外部完成登录或配置。

会话内的标准 `elicitation/create` 表单投影为待回答交互，握手公布 `elicitation.form`。支持字符串、数值、整数、布尔及字符串枚举；回复保留原生 JSON 类型，校验必填项与数值/长度边界。原生取消、用户取消及 prompt 结束会清除交互并回复 cancel。URL、数组/嵌套表单和尚无会话界面的认证/配置 request scope 明确返回不支持，不阻塞同步握手或伪造答案。Codex MCP elicitation 复用同一表单解析与校验。

会话列表来自 `session/list`，保留原生 ID、cwd、标题与 RFC 3339 更新时间，支持分页，不伪造创建时间。`load` 消费 Agent 实际回放的历史；`resume` 只恢复原生上下文并明确提示没有回放，不能当作历史读取。原生消息 ID 可直接确认本地投影身份；没有原生 ID 时使用会话 ID 与消息位置生成确定性投影 ID，同样的回放结构可重复得到同样的身份，但它不是原生持久 UUID。live 用户消息的首个原生回声按本轮位置替换待确认消息，不按正文匹配；若 Agent 改变历史顺序或消息分段，位置身份不能保证跨版本稳定。Velune 不为这些缺口建立另一套历史存储。

通用 ACP 不假定任何 gateway 环境变量、提供商配置格式或认证来源，因而没有 Velune managed provider 注入能力；专用适配器继续负责已验证的注入路径。协议依据于 2026-10-10 复核：[官方初始化](https://agentclientprotocol.com/protocol/v1/initialization)、[会话配置](https://agentclientprotocol.com/protocol/v1/session-config-options)、[会话建立与加载](https://agentclientprotocol.com/protocol/v1/session-setup)。[acpsub](https://github.com/lexoliu/acpsub) 用于参考任意命令接入与已公布配置选项；其 daemon、自动安装、强制模型选择和自动批准策略不属于本包契约。

## 会话级协作 MCP 注入

`mcp::Server { name, endpoint, token }` 描述 application 为当前执行授权的临时 loopback HTTP 服务，Pi、`NativeConfig` 和 `acp::Config` 通过 `mcp_servers` 接收。MCP 服务与协作语义归 application，本包只把连接交给实际 Harness。application 为每个会话执行注入同一服务（名称 `velune`）与该会话独有的票据；本包不从工具参数推断调用方，也不自动批准原生权限请求。名称限定为不超过 32 字节的 ASCII 字母、数字、下划线或连字符，列表内不得重复。Debug 隐去 endpoint 和 token；Pi 配置序列化跳过全部临时 MCP 注入，token 不进入命令行。

| 适配器 | 临时注入入口 |
| --- | --- |
| Codex | `thread/start` 与 `thread/resume` 的 `config.mcp_servers`；通过子进程环境传入 bearer token，保留原生配置中的其它服务。 |
| Claude Code | 每次启动进程后读取 `mcp_status`，拒绝与已加载服务重名，再通过 `mcp_set_servers` 追加并确认连接。全程经控制 stdin，不写 `.mcp.json`。 |
| Pi | 装配 SDK 的 `createMcpExtension()`，通过 `registerMcpServer` 注册当前会话的 direct 工具；SDK 保留既有 MCP 来源与权限扩展，注册不写回配置。 |
| DSH | `session/new` 与 `session/resume` 的标准 `mcpServers`；核对 HTTP 能力，模型目录发现的临时会话不注入协作服务。 |
| 通用 ACP | `session/new/load/resume` 的标准 `mcpServers`；HTTP 仅在 Agent 公布 `mcpCapabilities.http` 时使用，否则采用标准必需的 stdio 传输。 |

SDK 或协议已有目录入口时只使用其结果处理重名；不扫描认证文件或另行解析用户持久 MCP 配置。通用 ACP 没有枚举 Agent 自有 MCP 服务的标准入口，因此 application 的随机执行名称是避免跨来源名称碰撞的共同约束。Pi 的文件配置优先于扩展注册，重名不会覆写原配置。

MCP 与模型网关复用 `LoopbackTunnel`。远端服务地址由运行时改写为经过核验的目标 loopback 端口，Guard 随运行时执行对象持有；调用方不能再为相同注入包一层转发。通用 ACP 的 stdio 回退在目标机器的私有临时目录投送内嵌 `mcp_stdio_relay.py`，需要当地可用的 Python 3，独立于 Node 与专用 helper 资源包。relay 仅传递 JSON-RPC、初始化的 MCP session/version HTTP 头和显式取消通知；不拥有任务、会话历史、重试或授权决定。每个 HTTP 请求独立等待，避免一次等待堵住其他调用；stdin EOF 与 stdout 断开会结束 relay。执行对象释放后删除临时目录并关闭转发。服务属于会话的可选能力：转发失败或 relay 不可用时省略该服务并记录警告，会话照常运行。

relay 只连接显式端口的 `http://127.0.0.1` 服务，忽略代理环境，不跟随重定向。application 的 MCP 服务必须采用 JSON 响应模式和有界等待；relay 的单请求上限为 60 秒，不支持 SSE 或服务端主动请求。正常 HTTP-capable Harness 使用自身原生 MCP 客户端。

## 专用适配器行为

Claude Code 的 `isCompactSummary` 原生记录归入对应 `compact_boundary`，不作为用户轮次；SDK 仅传 `isSynthetic` 时从该边界的只读原生历史补回摘要，不靠正文前缀识别。`refusedMessageId`／`refused_message_id` 和明确的 `stop_reason: refusal` 保留安全停止原因；最终状态以当前执行的原生 idle／result 及真正完成的安全回答为准，不以会话累计 `safety_stops` 计数判断本轮失败。

Pi 的子会话发现覆盖 `pi-subagents` 的 `<父会话文件 stem>/forks/<run>/` 存储层级，只有子文件 header 的 `parentSession` 与已发现父文件一致时才建立父子关系，普通 fork 不据此混入子 Agent。文件头关联即可用于初始列表，读取正文仍交给 Pi SDK。后台 shell 任务保持为没有会话身份的后台工作。

Pi 子会话的控制由持有它的父进程通过 `pi-subagents` 公开 EventBus RPC 执行。扩展状态隐藏逐子项的文件映射，因此只有原生 run 与唯一子会话文件能明确对应时，才向核心声明精确停止能力；多子项 run 可以浏览，但不把 run 级停止冒充单子会话停止。扩展缺失、外部进程或身份不明确时保留只读浏览。子会话不会为停止而创建另一条 Pi 执行连接。

Codex 使用 app-server 的 thread／turn 控制；轮次以 interrupted 或 failed 结束时，Codex 不为被中止的工具调用发送 `item/completed`，历史也不保留它们，因此本轮仍在进行的工具块标为失败；DSH 使用 ACP v1 的 session/new、resume、prompt、cancel、set_config_option。DSH 的 agentInfo.version 是 ACP 插件版本，不用于判断 CLI 版本。Codex 历史由 app-server 的 thread/list、thread/read、thread/items/list 与 thread/turns/list 读取，原生服务负责逻辑身份和历史继承；spawn 的子 Agent 线程带父会话，`collabAgentToolCall` 在恰有一个 receiver 时链接该线程；DSH 历史通过 huihua `0.2.0` 公开 provider API 读取显式 home／roots，未知记录不原样输出。历史浏览不启动 turn 或模型网关，不替代原生 resume；Pi 保留 SDK SessionManager 的分支与模型选择语义。

Codex 0.166 的 thread/revert 保留稳定 thread ID，同时创建新的 rollout 文件并更新当前历史；paginated 历史还可以引用旧文件的前缀。因此不能把 thread ID 当成物理文件唯一键，也不能按时间任选重复文件。列表使用原生 thread/list 的完整来源枚举与空提供商过滤；详情用 thread/read 核对身份，再按升序分页读取 thread/items/list 与 thread/turns/list。后者使用 notLoaded 的 itemsView，只补回合状态和错误。legacy 与 paginated 共用原生入口及实时消息的 item 投影，保留原生 item 时间，不自行解析 history_base 或扫描所有文件。短生命周期 app-server 与既有原生管理共用有界 RPC；原生读取失败明确诊断，不回退为文件选择。

Codex 的实时 error 通知和 turn/completed 的最终错误使用同一回合消息身份，展示 message、非空 additionalDetails 与原生 codexErrorInfo，不把重复事件变成多条通知。willRetry 为 true 时标明正在自动重试，不提前结束执行；成功或中断后结束进行中的重试标签，错误记录仍按原顺序留在工作过程。最终失败优先使用 turn.error，缺失时保留本轮最近的错误详情。历史读取和 thread/resume 都把原生回合错误投影为系统通知，放在该回合内容之后；没有 item 的失败回合也保留顺序。上游标记 failed 却没有详情时明确说明未提供原因。此展示不新增原始响应日志或 Velune 历史存储，上游未保存的错误无法在重新打开时恢复。

原生权限或回答请求映射为 conversation 的类型化交互，用户显式选择、回答或取消；adapter 不自动批准。执行模型选择区分运行时既有模型与 Velune managed 模型。`NativeConfig.gateway` 为空时保留原生 provider；`models` 返回运行时的模型身份，`select_native_model` 选择既有模型，`select_model` 只为下一轮提供网关注入。运行时配置不含 Velune 默认模型，不能凭 API model ID 猜测网关路由。Codex 从会话 cwd 的 `config/read` 捕获原有 provider，原生 resume 显式传入该 provider；DSH 原生选择必须显式包含 provider ID，严格匹配 ACP 公布的 provider/model 值，不能按同名模型猜测提供商或自行拼接未公布的 opaque option。DSH reasoningEfforts 需要实际 wire 映射，当前仅有能力等级列表，不猜测映射，保留 SDK 默认行为。

Codex 的两种异步提问使用明确的回复路径：`item/tool/requestUserInput` 即使 `isBlocking=false` 仍通过原始 RPC 回复；`request_user_input_async` 产生的 `AgentMessage.questions` 没有等待中的 RPC，显式回答作为该会话的普通输入，运行时可插入则插入，压缩期间则排队。问题不阻止其它输入，也不会因普通后续消息被猜成已回答；只有显式回答受理或忽略才由 application 保存处理标记。原生 RPC 在关闭或失效后移除，不能降级成普通发言；需实时答复的请求仍保留控制连接。阻塞审批排在可选问题之前。子线程的同步 RPC 仍由父线程控制连接答复；只读子会话内的纯输出问题可见，但不支持直接发起回答。

上述输出问题以原生 item 身份从实时流和历史共同投影；本地处理标记只影响呈现，不修改 Harness 的记录。输入已受理但刷新失败时明确报告结果，队列不重新放回已受理消息。标记落盘失败时保留内存状态并重试保存，进程在成功保存前退出仍可能再次显示旧问题。


DSH 执行 overlay 只为 llm-pi-ai 追加网关目录，保留来源已有 provider、ACP 默认选择和其它设置；不通过禁用原来源 provider 来强制执行路径。CLI 会按上游行为准备其 ACP profile。实例的 CODEX_HOME／DSH_HOME 与会话 cwd 分开；网关注入文件属于 application 的运行时投影目录。DSH 的原生历史以最后一次请求 header 记住 provider/model，ACP 的 set_config_option 只改变当前进程。因此 app 私有 overlay 保留已使用模型的无凭据 metadata，恢复旧会话后再通过显式选择进入 native 或 managed 轮次；不重写真实会话以伪造 provider 恢复。原生轮次不创建网关，native 子进程的历史 overlay 不携带 token，并把派发地址设为不可监听的 loopback 端口 0；它只提供 resume 所需的模型 metadata，必须选择既有 native 模型后才可 prompt。

DSH 的 ACP 模型目录只随会话返回，且 `session/new` 会持久化空会话。未打开会话时，模型发现使用独立进程，把会话与 projection cache 定位到 application 私有临时目录，并关闭持久查询存储；读取原生 `configOptions` 后关闭并清理。成功与失败都不向来源会话根写入空历史，SSH 下的临时目录也在目标机器创建和删除。

Pi 与 Codex 的 stdio JSON-RPC 记录按换行边界读取，不附加固定的 1 MiB 单记录或业务输出上限；历史 helper 的 stdout 也完整读取。stderr 仅保留有界诊断缓存，超出时标记截断，不把诊断量误报成业务输出失败。超时、进程退出、JSON 解析和通道关闭仍按原生错误传播。

Node 与用户配置的 Pi／Codex／DSH 安装均为外部依赖。huihua 固定依赖、完整许可证和安装入口见 [runtime-support 声明](runtime-support/THIRD_PARTY_NOTICES.md) 与 [开发说明](../../docs/development.md#原生运行时与历史读取)。只随 Mac 分发薄 adapter helpers 与 huihua parser 依赖，不分发任何 Agent runtime 或 Pi SDK。所有 Pi 操作从显式 CLI 解析对应外部安装；OAuth 来源固定安装与版本，缺失或变化不隐式回退。`pi_sdk.mjs` 从所选 CLI 的真实路径核对包名、版本、公开入口与 bin 关联，执行、历史、导入与 OAuth 使用同一安装；npm／pnpm 的字面 launcher 只解析其中的 CLI 路径，不执行 shell，无法解析的 wrapper 应改选安装包的 CLI。Pi 的 managed 模型目录以 `thinkingLevelMap` 把标准推理等级限制为模型声明的等级。

版本注册表同时声明中立 `RuntimeProtocol` 支持集合。application 将其转换成网关协议描述供界面使用，执行准备也检查同一集合；family 不参与协议资格判断。

历史与实时事件归一为同一 conversation 契约，区分正文、推理、工具和系统通知；工具调用／结果按原生关联 ID 聚合，不能在调用出现时标成已完成。来源标题与时间在适配边界保留含义，文件名不充当显示标题。Codex 注入上下文与真实用户记录通过原生来源 metadata 区分，不使用正文字符串启发式。Pi 常规轮询只消费事件，在加载、已处理扩展命令、settled、取消和压缩边界重新同步权威上下文，处理原生分支整体替换；这些行为不新增会话存储。

Codex 的自动命名由客户端承担：新建会话首条文字受理后，适配器在同一 app-server 上运行只读、禁用工具的 ephemeral 结构化命名线程，沿用这一轮的模型连接，并通过 `thread/name/set` 写回原生名称。非阻塞状态机将其与用户执行及子 Agent 分开，30 秒期限内未完成就保留原标题；手动改名取消待生成结果，写回前再读原生名称，已有名称优先。application 在元数据仍待完成时保留进程与网关连接，界面仍按真实用户轮次判断运行状态。`thread/name/updated` 更新实时名称；列表、历史与 resume 共用 name、agentNickname、preview、agentRole 的标题优先级，不用未命名列表项覆盖已有工具链接名称。

## 原生执行错误

错误载荷、原生类别和生命周期由各 adapter 解析，向外只交付既有 Notice、执行状态及控制能力。application 不根据原生错误文案、错误码或重试事件推断轮次状态。连接与读取操作失败继续通过既有操作错误返回；一次工具失败也不会直接成为整个轮次失败。

| Adapter | 执行期间与最终结果 | 原生历史与恢复 |
| --- | --- | --- |
| Codex | 合并 error 与 turn.error，保留原生类别和详情，并依据 willRetry 展示临时重试状态。 | 消费原生回合错误，保留空失败回合的位置。 |
| Claude Code | 合并助手 API 错误与 result.errors／失败的 result 文本，保留原生类别与 HTTP 状态；result 的 subtype 为 success 时仍检查 is_error。原生 aborted_streaming／aborted_tools 表示中断，等待 idle 才结束执行。 | isApiErrorMessage 记录投影为系统通知，保留正文和 error 类别；未持久化的 result 详情无法在重开时恢复。 |
| DSH | ACP prompt 错误保留 code、message 和 data；取消、输出／请求次数上限与拒绝分别展示原生结束原因。 | huihua 的 error 记录保留 message 和原生 details。 |
| 通用 ACP | 保留原生 code、message 和 data；正常结束、取消、上限与拒绝按协议区分。 | 只消费 Agent 实际回放的内容；resume 不承诺回放历史。 |
| Pi | 模型失败使用原生助手消息的 stopReason／errorMessage；extension_error 只展示诊断，不结束轮次。 | get_messages 是有效模型上下文的权威；仅保留当前投影内未持久化的扩展诊断，并将其锚定在原消息之后。 |

Pi 1.4.0 的 auto_retry_start 会省略那次失败助手消息；adapter 同步移除它并显示临时类型化重试状态，auto_retry_end 后移除该状态。重试耗尽和取消都可能带 success=false，最终状态由剩余原生助手消息及 agent_settled 判断。错误不能因历史刷新而重新出现。扩展诊断随身份确认迁移到原生消息身份；分支或压缩移除其锚点时，该诊断随原上下文消失，不移到下一轮末尾。

Pi 的无效 JSON、读取故障和 EOF 会终止控制连接，保留首个原因、可用的 stderr 与退出状态。迟到的 settled 或历史响应不能恢复该连接，也不能留下“正在自动重试”的提示。PiProjection 在 adapter 内匹配启动与结束事件；PiSession 在 prompt 被接受后调用 begin_turn，统一消费轮询及历史 RPC 期间缓冲的事件来更新 busy，并尊重 can_sync_history 与发送能力。扩展在历史查询期间自行启动也保留 steering／停止资格。连接不可用时仍能返回现有失败快照，恢复依赖新的执行连接。

版本描述声明原生会话重命名／删除能力。Pi 管理通过固定 SDK 和来源范围内的原会话文件完成；Codex 使用独立 app-server 的 thread/name/set 与 thread/delete，不准备 AI 网关。Codex 名称与消息历史都由原生 thread API 提供。Claude Code 只能重命名：在会话的项目目录以 print 模式 `--resume` 启动独立子进程，发送 SDK 的 `rename_session`（`source=host`，带会话 ID），由 Claude Code 自己写入 `custom-title`；不发送轮次、不准备网关，子 Agent 会话不可重命名，也不提供删除。DSH 当前 ACP adapter 不开放会话管理，不把归档、本地隐藏或改标题投影代替持久操作。

消息列表的可替换投影由 `transcript` 模块统一处理。它顺序消费权威消息替换、身份确认和执行状态，输出有序展示项、工作范围、大纲锚点及稳定展示身份；不保存正文副本或第二份会话日志。工作范围完整覆盖用户消息到下一用户消息前的响应，不因某条正文完成而截断；只有范围末条纯正文外露，工具、混合内容或系统通知末条也归入工作过程。运行与耗时只依据Harness生命周期。live→native 身份确认更新 canonical 引用，不改变展示身份。forward-only 允许后来的替换修订、删除和重排先前消息。本机观察到的执行起止可提供工作时长，纯历史读取不虚构结束时间。平台消费完整 typed 展示快照，只负责渲染、折叠、outline 可见性与滚动。

## 原生提供商、远端与 HOME

`ExecutionTarget` 明确区分本机和 OpenSSH 目标。运行时可执行文件、Node、会话 cwd、Harness 配置根和历史根均属于目标机器；只把 SSH 客户端路径和待安装的应用资源视为本机路径。版本探测、Pi SDK 验证、历史与执行共用目标传输，不能用本机目录是否存在来判断远端路径。远端需要 Python 3 标准库；OpenSSH 使用既有 host alias、认证与 known-host 配置，启用非交互认证及主机身份检查，不复制 SSH 私钥。

SSH 启动请求通过 stdin 长度帧传入 argv、环境与 cwd，后续 stdin 保留原生协议记录。provider token 不放入 SSH 命令行。远端 supervisor 面向 Unix 目标，为 Harness 建立独立进程组，断连后关闭输入并终止该组；先以 waitid(WNOWAIT) 观察退出、发完进程组信号后再回收 leader，避免向复用的 PID／PGID 发信号。Linux 使用 Python 的 os.waitid，macOS 通过系统 waitid 与 Darwin siginfo_t 调用同一语义。脱离该进程组自行 daemonize 的外部工具仍由工具自身负责。一次性版本和历史 helper 使用有界执行，不能将它们的正常输入 EOF 当成会话断连。应用 helper 只由 `install_resources` 从固定白名单及随应用分发的 `node_modules` 安装到显式远端资源目录，不读取 Harness HOME。

本机网关通过该运行时持有的 SSH master 创建动态远端 loopback 反向转发；启动后核对监听实际只在 loopback，释放 guard 时撤销转发。SSH 服务端若强制开放公网监听，或目标平台无法核对监听地址，则明确报错，不把受限隧道降级为开放端口。Pi 的 gateway／隧道由 application 持有，原生 `NativeSession` 持有自身一轮使用的隧道；caller 不得为同一 native injection 再包一层远端转发。

`os_home` 只控制子进程和其工具看到的 `HOME`；`agent_dir` 分别映射 `PI_CODING_AGENT_DIR`、`CODEX_HOME`、`CLAUDE_CONFIG_DIR`、`DSH_HOME`。例外：本机 Claude Code 实例的 `os_home` 为空或等于应用自身 HOME，且 `agent_dir` 就是该 HOME 的 `.claude` 时，不设并移除 `CLAUDE_CONFIG_DIR`；Claude Code 2.1.292 只要该变量存在（即使取默认值）就给 macOS Keychain 服务名加目录哈希后缀，导致找不到用户在终端完成的登录。其他目录与 managed HOME 仍显式设置，保持按目录隔离。application 决定采用现有 HOME 还是创建 Velune managed HOME，并显式提供两种路径。本包不读取默认 HOME 推断另一份真实配置，也不复制来源认证。managed HOME 本身不代表已登录。

Claude Code 以 `--print --input-format stream-json --output-format stream-json` 启动控制进程，首次使用 `--session-id`，重开使用 `--resume` 延续原生会话。主轮结束且仍有后台任务时，下一条普通消息可在相同执行配置下复用该进程。需要重新准备模型、提供商、推理强度或权限配置时，等后台工作结算后再更换进程。工具权限通过 `can_use_tool` 转为 conversation 交互，由调用方明确答复。已有 provider 由 Claude 自己解析；managed 轮次设置 `CLAUDE_CODE_PROVIDER_MANAGED_BY_HOST` 与临时 Messages 端点／token，清除该子进程的其它 provider 认证开关，避免来源 `settings.env` 覆盖本轮注入。没有修改、备份或恢复用户 provider 文件。

固定版本启用 `CLAUDE_CODE_SDK_READS_SESSION_STATE`。后台仍活跃时，原生用户 UUID 对应的 `result` 和 `command_lifecycle: completed` 可共同确认用户轮次结束。缺少该证据时沿用 `result` 加 `idle`。已验证 Claude Code 2.1.327 的后台任务终态早于自动回复，adapter 按原生任务 run ID 等待自动回复及随后 `idle`，再释放进程与网关。长期观察任务可能阻止 idle：复用 SDK 的十分钟无后续主线程活动上限，且仅在无待答交互、无 local agent/workflow 任务时关闭进程并将结束状态标为失败，不伪造成功。原生运行时退出、取消或派发失败都释放本轮进程与隧道。Claude 历史只读取显式 projects 根下的原生 JSONL，按 parent UUID 还原当前分支；不扫描认证文件，不显示 Harness 注入的 `isMeta` 用户记录。标题依次取 `custom-title`、Claude Code 生成的 `ai-title`、首条用户提示；斜杠命令记录（`<command-name>`）按输入显示为 `/名称 参数`，不当作标题，本地命令输出（`<local-command-stdout>`／`stderr`）非空时显示为系统通知。Claude Code 把会话转到后台继续时，新会话复制原有记录，原会话末尾写入 `continued-in`；该记录之后没有新的对话、且接续会话存在时，原会话不列入索引（仍可按 ID 读取），只列接续会话。会话的工作目录取 Claude Code 存放它的项目目录所对应的记录 `cwd`（Agent 进入 worktree 后会话随之存放在 worktree 下）；记录的 `cwd` 会随 Agent 进入子目录变化，不取最后一条；目录名被缩短而对不上时取第一条记录的 `cwd`。会话旁 `subagents/agent-<id>.jsonl` 以 `<session>/agent-<id>` 列为带父会话的只读子会话（标题取 meta 的 description），父会话的工具结果与 `<task-notification>` 记录（显示为“任务通知”工具块）链接该子会话；实时流同样链接，并丢弃带 `parent_tool_use_id` 的子 Agent 消息。

协议依据于 2026-10-10 复核：[Claude Code CLI](https://code.claude.com/docs/en/cli-reference)、[环境变量与 host-managed provider](https://code.claude.com/docs/en/env-vars)、[官方 SDK 控制协议](https://github.com/anthropics/claude-agent-sdk-python/blob/main/src/claude_agent_sdk/_internal/query.py)、[OpenSSH 转发与控制连接](https://man.openbsd.org/ssh.1)。composer 的来源模型选择、SSH/HOME 编辑入口属于 app，明确待实现；本 unit 只提供可消费契约。

## 提供商清单

`provider_inventory` 为提供商导入读取 Harness 自身的配置文件，不启动 Harness：`codex(codex_home)` 读取 `config.toml` 的自定义 `model_providers`（缺 `base_url`、非 `responses` 的 `wire_api` 或 `requires_openai_auth` 的条目只给出警告），模型来自所选提供商的顶层 `model` 与指向它的 profiles；`claude_code(config_dir)` 总是给出该目录的 Claude Code 登录（模型为 CLI 别名），`settings.json` 的 `env` 设有地址或密钥时另给出 Messages API。字面 key 包在不打印、不序列化的 `Secret` 中；环境变量、`apiKeyHelper` 只记录来源种类。Codex 的 `auth.json` 永不打开。指纹覆盖所读文件内容，用于预览失效。`claude_login_directory` 给出实例登录所用的配置目录（用户默认登录时为 None），`claude_user_config_directory` 是用户默认的 `~/.claude`。

## 原生资源管理

`management` 在目标机器上管理固定版本的原生来源文件，不维护第二份资源库，也不计算 Harness 的合并配置。`Config` 只接受版本、`ExecutionTarget`、显式 `agent_dir` 与可选 `cwd`；User 使用配置根，Project 使用项目根。managed HOME 中的资源仍归原生 Harness。读取不启动 Harness、不初始化 HOME；配置目录缺失与能力不支持分别表达。

`catalog` 返回 `Support` 与条目；`EntryState` 区分 Present、Missing、Invalid，`Access` 独立说明 Writable／ReadOnly。`read` 返回选中的字节、revision 和执行位，`write`／`delete` 必须提供 `ExpectedRevision::Missing` 或 `Match`。错误通过 `Error::code()` 保留 conflict、missing、invalid、unsupported、unavailable。声明语法错误可以读取修复；无法定位的共享 MCP section 只能报告源文件问题，不能当成空配置重建。

以下均为本包当前可管理的位置。`A` 是显式 `agent_dir`，`P` 是显式项目 `cwd`；指令括号内为可编辑的其它原生候选，目录顺序不表示实际加载优先级。Claude Agent 目录递归展示源文件，但本轮只验证直属声明加载，不承诺任意嵌套路径的原生发现。

| 固定版本 | User／Project 指令 | User／Project skills 根 | User／Project MCP | User／Project 原生 Agent 定义 |
| --- | --- | --- | --- | --- |
| Codex 0.166 | `A/AGENTS.md`、`P/AGENTS.md`（各自的 `AGENTS.override.md`） | `A/skills`／`P/.agents/skills` | `A/config.toml`／`P/.codex/config.toml` 的 `mcp_servers` | `A/agents`／`P/.codex/agents` 下递归 `.toml` |
| Claude Code 2.1.286 | `A/CLAUDE.md`／`P/CLAUDE.md`（项目 `.claude/CLAUDE.md`、`CLAUDE.local.md`） | `A/skills`／`P/.claude/skills` | `A/.claude.json`／`P/.mcp.json` 的 `mcpServers` | `A/agents`／`P/.claude/agents` 下 `.md` |
| Pi 1.4.0 | `A/AGENTS.md`／`P/AGENTS.md`（各自的 `AGENTS.override.md`、`AGENTS.MD`、`CLAUDE.md`、`CLAUDE.MD`） | `A/skills`／`P/.pi/skills` | `A/mcp.json`／`P/.pi/mcp.json` 的 `mcpServers` | 当前没有内置定义格式；扩展自有格式不在范围内 |
| DSH 0.2.0-rc.2 | `A/AGENTS.md`／`P/AGENTS.md`（项目 `CLAUDE.md`、`AGENTS.local.md`、`CLAUDE.local.md`） | `A/skills`／`P/.dsh/skills` | 当前管理适配未支持 Cordis patch／插件声明 | 当前管理适配未支持 Cordis persona／preset 定义 |

通用 ACP v1 未声明这些原生持久资源的管理接口，四类均明确 Unsupported。DSH 的管理限制不表示该 Harness 没有 MCP 或子 Agent 运行能力。其它祖先目录、`~/.agents/skills` 等共享来源、自定义 settings 路径、插件／安装包资源和 Codex 外部 `config_file` 不在此表范围内；同名资源不会从另一个根任意回退。原生 trust、优先级、覆盖、启用开关和重新加载仍由 Harness 决定。

Skill catalog 保留完整目录与附件，普通文件按字节读写；现有执行位默认保留，显式 `executable` 可改变执行位。`SKILL.md` 校验 UTF-8 与 YAML frontmatter 语法，普通附件不强制声明格式。DSH 的 skills 根 `.md` 文件也是声明候选；Pi 只有带有效 description 的根 Markdown 才成为技能，普通 README 仍可作为资产编辑。目录资产并不因此全部成为 Harness 可执行技能。新建 bundle 先写入口，再逐文件添加资产；既有 bundle 修改是单文件操作，不承诺多文件事务或整目录替换。删除仅支持文件与空 skill 目录。

MCP 的 key 是 opaque 服务名，其 `Document.bytes` 仅为该服务的原生 JSON 对象。写入替换该条目，保留未知兄弟服务、provider 字段与其它根配置；Codex TOML 保留非目标注释，Claude／Pi JSON 会规范化排版。两者固定版本的这些配置入口使用严格 JSON，不接受 JSONC／JSON5。调用方应以显式读取的对象编辑，不能将展示用掩码作为真实字段保存；读取可能含该服务自己的 env／header 值，Debug、catalog 和解析诊断不包含正文。管理不连接 MCP、不解析环境引用、不执行脚本，也不改变会话级 `mcp::Server` 注入契约。

资源上限为单文件 16 MiB、每次目录遍历 4096 节点、资源相对路径 64 层。symlink 与特殊节点可见但只读，不跟随读取；超过上限或访问失败有明确错误，不伪装为空目录。本机实现经 cap-std 的目录句柄操作，Unix 类平台与 Windows 共用一套流程：逐级相对已打开目录打开下一段且不跟随链接（Windows 的符号链接与 junction 同样只读可见），平台差异只在权限位、写权限核查与目录落盘。Windows 没有权限位与执行位：只读属性代替写权限位进入 revision，执行位恒为否且写入时忽略，写权限只看只读属性（ACL 拒绝在实际写入时报错），目录不单独落盘。SSH 使用目标端 Python 3 的 POSIX 文件接口。所有操作在实际目标执行。修改在同次目标操作内复核 revision，单文件替换原子发布；首次创建独占发布，已有文件更新仍是乐观并发控制，不能排除外部编辑器在复核后同时写入。revision 包含内容和权限，MCP revision 覆盖整个共享配置，因此兄弟条目变更也会要求重读。这些文件语义（只覆盖读到的 revision、首次独占创建、不经根内链接写入、读取缺失根不建目录、递归列举与逐项删除）由 `management/fs/local.rs` 的测试守护，在 Mac 与 Windows 上各自以 `cargo test -p velune-agent-runtime --lib management::fs` 运行。

`NativeConfig.session_agents` 是宿主只交给经网关轮次的子 Agent，不写入 Harness 自己的定义目录：Codex 在本执行 lane 的投影目录（执行机器上）写 role 文件，并在 thread 配置的 `agents.<名称>` 中以 `config_file` 引用；Claude Code 以 `--agents` JSON（指令为 `prompt`）启动该轮进程。两者只在有网关注入时生效，推理强度按各自接受的集合过滤。2026-10-14 用实际 CLI 验证：Codex 在 role 文件不在 agents 目录时仍按会话配置识别该 role；role 文件中的 `model_provider` 在托管轮次不生效，子 Agent 请求仍到网关。

`management::Canonical` 是 Velune 模板的 canonical resource definition：整文件指令、以 `SKILL.md` 为入口的技能文件树、与运行时无关的 MCP 传输（stdio 命令／环境，或 http 地址／请求头），以及子 Agent（描述、指令，可选的模型、工具、推理强度与技能名）。`render(variant, name, canonical)` 按固定版本产出可直接写入的 User 范围原生文件或声明对象：Claude 的 MCP 带 `type`，Codex 的 HTTP 头写作 `http_headers`，子 Agent 在 Claude 为 Markdown＋frontmatter（`model`、`tools`、`effort`、`skills` 列表）、在 Codex 为 agent role TOML（role 文件即一层 config，模型与推理强度写作 `model`、`model_reasoning_effort`；没有预载技能或工具限制的位置）；推理强度不在该 Harness 接受的集合内（Codex none 至 max，Claude Code low 至 max）时不写入；读回（`parse`）同样带入这些字段，Claude 以数值表示的 effort 列为未导入；`per_turn` 的子 Agent 不产出文件（由宿主逐轮提供）；运行时没有对应位置的提示字段不写入并在 `notes` 中说明，运行时不支持该类别时返回 `Skipped` 与原因，不伪造。名称限定为不以 `.` 开头、不超过 64 字符的字母数字及 `-_.`。`fingerprint` 对 MCP 按排序后的 JSON 值哈希，其余按字节哈希，使手工或 Harness 重排 MCP 声明不被当作内容变化。canonical 的 Debug 不输出任何内容，因为环境值与请求头值可能是秘密。

application 负责 busy 修改门控与资源库的同步；本包不做 UI 或热重载。

Codex 原生项目通过同一个有界 app-server 连接读取 `project/list` 与 `thread/list.projectId`，不扫描桌面私有配置或根据 cwd 推断成员关系。`native::codex_projects` 保留原生项目 ID、名称和有序根，接受共享目录和零根项目。编辑直接以 `project/update` 提交名称和根，保留 metadata，不附加并发修改检查。原生项目目录不用于覆盖已有线程的 `runtimeWorkspaceRoots`，恢复与继续交给 Codex 保留已存工作区。

在支持文件身份核验的 Unix 本机来源上，应用服务在启动时后台预热普通 Codex 列表。适配器在完整读取前后核对文件集合及文件版本，并将来源配置、文件集合与原生索引结果的摘要证明（`schemaVersion: 1`）持久化到应用状态目录。后续启动或刷新时，若持久化证明与当前来源和文件集合一致，预热直接跳过修复扫描、列表仅执行 `useStateDbOnly` 读取；文件改动、索引结果摘要不符或核验失败时重新执行原生修复并更新证明。未知 schema 或损坏的证明文件保留原样、不覆盖。项目列表每次都从同一 app-server 读取。

## 主动上下文压缩

Codex 使用 `thread/compact/start` 并消费独立 turn 与 `contextCompaction` item；Pi 异步发送 `compact`，由原生开始／结束事件和对应响应结束操作；Claude Code 通过内置非交互 `/compact` 命令执行，不追加普通用户消息，以 `status`／`compact_boundary` 确认实际结果。ACP 与 DSH 未声明此能力。

`ContextCompaction` 是系统状态块，独立维护始终单独呈现；用户轮次内压缩进行时独立可见，完成后归入该轮工作，不改变最终回复。历史无法确认归属时保持独立。主动压缩占用执行状态和取消通路，但不登记或完成用户轮次，不推进发送队列；自动压缩仍属于已有轮次。历史读取仅恢复原生持久记录，不新建压缩日志。

原生历史未持久化独立压缩失败／取消的专用条目时，重开只能按其原生回合错误和恢复资格呈现，无法恢复主动压缩身份。不能仅因一个用户回合包含压缩条目就将整轮当作独立维护；自动压缩后的普通回复仍保留自己的错误、用量与恢复语义。

## 跨运行时历史导入

`import` 模块接收独立于展示消息的 `Context`。`history::export_context` 由来源 adapter 还原有效分支：Pi 使用 SDK `buildSessionContext` 和 `convertToLlm`，Claude 保留 compact summary 与 retained segment，Codex 消费 rollout 的 replacement history。未知记录、无法配对的工具调用、旧引用载荷以及尚不能解析的继承／回滚历史明确失败，不静默删除上下文。目标写入器分别生成 Claude JSONL、Codex rollout、Pi v3 session；保留文本、内嵌图片、工具参数／结果，丢弃不能迁移的推理签名。Claude 的项目目录使用进程的物理 cwd。应用负责展示转录与导入上下文的边界，见 [architecture](../../docs/product-tdd/conversations.md#下一轮选择与跨-harness-接续)。实际版本与验证范围记录在对应任务包。

Claude 空上下文导入使用带会话身份和工作目录的原生 `system/turn_duration` 记录。首次发送按原身份 `--resume`，这条记录不向模型历史加入用户或助手消息。旧版只写入一条 Velune 标记的 `queue-operation/dequeue`。首次打开这种会话时，运行时先在原 JSONL 旁保存并核验 `.velune-empty-import.bak` 原字节备份，再向原文件追加可恢复记录。已有用户消息或未知记录走正常的原生恢复路径。

## 侧聊

`RuntimeVariant.side_chat` 统一声明适配策略，原生侧聊操作据此分派。application 将是否支持投影为 `RuntimeTypeDescriptor.can_side_chat`，打开及切换侧聊运行时使用同一策略校验。平台消费能力描述。启用状态和会话是否已首发分别由实例及会话准入决定。

`NativeSession::open_side` 与 `Config.side` 打开会话的侧聊（产品规则见 PRD [侧聊](../../docs/prd/conversations.md#侧聊)）：在运行时内就会话上下文另外提问，不写入任何原生记录，随会话执行结束而消失。之后的发送、取消、审批与 snapshot 与普通会话相同；snapshot 只有侧聊自己的问答。

- Claude Code 用其 stream-json 控制请求 `side_question`（`/btw` 的实现）：每次提问起一个 `--resume <会话> --no-session-persistence` 的子进程，请求带上本次侧聊之前的问答，`control_response` 的回答结束该轮。侧问不能被 `interrupt` 中断，停止与关闭都关闭子进程的输入并让它自行退出（被强制结束的进程会留下 `sessions/<pid>.json`），数秒后仍在才结束它。不接受图片与插入消息。2.1.292 已验证，最低支持的 2.1.286 未验证。
- Codex 与其 TUI 的 `/side` 相同：`thread/fork {ephemeral: true}`，`developerInstructions` 在配置的开发者说明后附加 `/side` 的说明，再以 `thread/inject_items` 注入“此前历史仅作参考”的边界；两段文字照录 Codex 0.159.3（Apache-2.0，见 `native/codex_side.rs`）。临时线程只存在于该 app-server 进程，原生句柄不能跨重启保留；application 在切换模型或运行时时用已有侧聊上下文重建临时执行，保留侧聊逻辑身份。尚未保存的线程不能 fork。
- Pi 的 `pi_rpc.mjs --side` 以 `SessionManager.inMemory` 载入会话文件的条目，不写盘；snapshot 含继承的消息，由 application 隐去。
- DSH 不提供侧聊。

## 终止结果与过载恢复

内部快照的 `Executions` 保存展示执行范围、消息成员及当前活动身份。每次明确发送／继续开启新活动，steer、原生重试和 Velune 恢复不重置活动；继续复用前一用户执行的范围。结果只由原生明确终态写入一次，`TranscriptTurn.outcome` 从所属范围投影，覆盖该执行中的全部 steer 展示段。没有证据时为空；Pi `aborted` 是取消，`agent_settled` 独自不证明成功；ACP／DSH 的限制和拒绝也不映射为正常完成。历史和执行准备携带关联，live→native 确认同步转换成员。没有第二份持久会话记录。

`MessageBlock::RuntimeFailure` 与 `RuntimeFailureKind` 保存可判定的错误种类及原始详情，`RuntimeRetry` 表示原生重试、退避计划及结束结果。Codex 的 `serverOverloaded` 在终止失败、未报告 willRetry 且不是主动压缩时，由 `native/codex_retry.rs` 以 2／4／8／16／32 秒最多继续五次。计时由运行时 poll 驱动；等待／起轮仍属于同一活动，可停止，未确认原生尝试时不接受 steer。到时用异步 `begin` 发送一次空 input 的 turn/start，后续 poll 处理应答、乱序通知和有界超时，停止待答也不阻塞轮询。模型／路由、effort 与权限固定为本次显式操作捕获的值，不引入 provider fail-over。连接、拒绝或协议失败清除进行中重试标签并结束本活动，不自动重发不确定请求；全部展示状态从恢复阶段派生。原生宣布重试的 turn 终止后不再叠加兜底循环。关闭会话或停止会取消尚未触发的计时。

频率限制（`rateLimitExceeded` 或错误中的 HTTP 429）复用上述恢复，账户配额耗尽不自动恢复。Pi 的 `auto_retry_start` 投影为保留原始错误的 `RuntimeFailure`／`RuntimeRetry::Native`，不再仅发 Notice；结束仍以原生消息结果为准。Codex 为旧客户端附加的“正在自动重试”说明在 Native 状态结束时移除，避免与终止状态矛盾；平台应以类型化恢复状态展示进度，未知的原生次数／时间不推测。

消息编辑优先使用各运行时原生分叉。application 在独立执行上进行不带新消息的会话分叉：Codex 用 `NativeSession::fork_codex_from` 直接 `thread/fork` 到所选原生轮次，不先打开源 writer；Claude Code 在新执行中用 `fork_through` 保存固定 `from/at`，由目标首次发送时创建原生文件；Pi 用 `history::fork_pi_session` 的独立 SDK SessionManager 复制已固定的 entry 前缀，再配置目标。适配器上仍有切换自身会话的 `fork_through`／`fork_at`，不能将这种可变宿主操作施加于正在工作的源。关联段仍在目标运行时实例内时也优先原生分叉；跨实例或原生不可用时，由 application 导出边界所在段的有效模型上下文，确认可定位的消息边界后截断，再通过本 unit 的 import 写成当前上下文运行时的新原生会话。Codex 已创建副本但后续打开失败以 `fork_created` 错误标记；超时和断连同样不授权再建一份副本。Claude 尚未首发的分支／新会话名称随 `PendingFork` 或 `Fresh` 启动状态及 `--name` 保留；已落盘目标若尚未绑定当前 RPC 子进程，则用目标会话的原生元数据入口重命名，不能把快照 ID 当成空宿主的真实 ID。不把旧正文塞入 developer instructions。源会话、关联图和旧原生记录保持原样，压缩或改写导致边界无法确认时明确拒绝。源后续 turn 的运行不阻塞已完成前缀分叉。Codex 使用独立配置连接的 `fork_codex_from`，直接 `thread/fork` 后只恢复目标，不能先 resume 或释放源 writer；`NativeSession` 的 idle 检查仍保护它自身的可变执行，不再作为源会话空闲门槛。

Pi 的原生分叉在活动分支上核对固定边界，复制时保留后来生效且作用于所选前缀的上下文编辑，并校验目标的模型上下文、完整显示记录和原生消息身份。普通分叉和分叉所用的上下文导出都在下一条原生用户记录前结束。用户提示被删除后，留下的独立回复和工具记录仍属于其原生轮次。编辑回退还核对用户确认时的源文件字节摘要，并在关联目标前同步目标文件和目录。

### Pi 扩展与运行状态

Pi 的工作目录来自 SessionManager／进程 cwd，不能把“无工作区”实现成继承 GUI 宿主的 `/`；application 为新会话提供执行机器的 `~/Documents/Velune`。既有原生记录仍保留它们实际记录的 cwd。

应用注入的 `velune/auto` 虚拟模型在扩展准入前就暴露所选物理模型的 contextWindow／maxTokens；不能使用 Pi 的未知默认值 0 代替已知规格。未知容量继续保持未知，由需要该能力的扩展明确拒绝，不伪造默认容量。应用模型切换重新准备对应目录及虚拟模型。Pi 扩展自行发起的 agent_start 与应用 prompt 拥有相同的运行／steering／停止生命周期。

Pi RPC 的 `extension_ui_request` 中 select、confirm、input、editor 使用共同交互卡，保留原生选项值、编辑器初值和多行输入，以同一原生 ID 单向发送 `extension_ui_response`。prompt 确认前的扩展对话也允许返回 UI 等待用户，晚到的 prompt 拒绝可恢复输入；超时、停止和结束移除过期交互。原生 setStatus 等通知仍由各自桥接消费。依据：[Pi RPC extension UI](https://github.com/earendil-works/pi/blob/main/packages/coding-agent/docs/rpc-extension-ui.md)。

DeepSeek 官方 `dsh-acp` bridge 定位于 automation-only，当前仅转发权限请求，明确不提供 elicitation/交互 UI。专用适配器不能从普通文本猜造 question；需上游公开提问协议后才能完整接入。依据：[官方 ACP README](https://github.com/deepseek-ai/deepseek-harness/blob/master/packages/acp/acp/README.md) 与[事件桥接实现](https://github.com/deepseek-ai/deepseek-harness/blob/master/packages/acp/acp/src/index.ts)。

Pi 后台任务通过可选 `pi-background-tasks` 的公开 Host EventBus API v1 接入，不从插件的 TUI 状态文字推断。Velune 自有扩展桥接结构化订阅、任务查询与精确停止；`PiSession` 将任务及观察／通知交接状态投影到通用 `LiveConversation` 工作契约。后台任务不伪造独立会话。父轮次结束不代表可关闭进程或网关；任务终态也不代表完成通知已交给 Pi，须保留接收者直到交接及其自动后续轮次结束。完成通知的投递收据从 Pi SessionManager 的完整原始条目读取，不从压缩后的模型上下文推断；接收收据前先应用同一 RPC 之前到达的运行事件，避免把已启动的后续轮次当成空闲。此能力不安装插件、不修改其配置，也不承诺支持未提供该协议的任意扩展。

Claude 只读历史 helper 将原生 end_turn／stop_sequence、API failure 和明确中断投影为 executions 的终态。工具阶段或单个文本块完成不作为用户轮次的正常完成证据。


Codex `model/list.serviceTiers` 报告的档位摊平为变体模型条目：选择 id 为 `velune:codex-speed:` 加 JSON 二元组（model、tier），名称为 `<显示名> · <档位名>`；不从模型名称猜测。选择变体后每轮携带档位：使用 `turn/start.serviceTierForTurn`；普通模型不发送。rollout `turn_context.service_tier` 组合为同一变体 id，重读历史不丢档位。Codex 0.166 的实时 `item/started.startedAtMs` 作为消息创建时间，后续完成更新保留已有创建时间。

Pi `custom` 消息在 `display != false` 时投影为 `MessageRole::Client`，与 User 的新轮／大纲语义分开，转录中独立呈现，不能吞入工作过程；跨运行时引用保留 `client_notification` 来源。

Codex166 的 `create_in_project` 使用已读取的原生项目身份，向 `thread/start` 同时提交 `projectId` 与 `runtimeWorkspaceRoots`，cwd为首根。项目归属和实际模型／沙箱可见目录是两件事；只提交projectId不会自动注入所有根。普通create继续只按cwd准备，不扩大目录。

原生子进程由`ProcessTree`独占退出观察与回收，调用方不能取得裸Child。Unix在`waitid(WNOWAIT)`观察终态后先清理进程组，再回收leader，防止PID/PGID复用；stop与Drop共用幂等所有权边界，启动前缀写失败同样清理。Windows沿用Job Object。此保证覆盖仍在拥有进程组内的后代；主动脱组以及宿主SIGKILL跳过析构不是正常清理保证，不能把关闭窗口等同于所有派生工作已终止。
