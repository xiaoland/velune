# 在外部会话中使用 Velune MCP

Velune 启动的会话会自动连接。要从终端、编辑器或其他客户端使用 Velune，先[给代理启用 Velune MCP](#给代理启用) 或[手动接入](#手动接入其他客户端)。

连接后可在[授权范围](../prd/remote-control.md#本机-mcp)内[派工和跟进](#派工和跟进)、[查找已有会话](#查找已有会话)、[续发和停止](#续发调整和停止)，也能查看或修改设备配置。退出客户端不会停止已派出的任务。

## 给代理启用

1. 在 Mac 的「设置 → 代理」直接选择代理。列表包含已连接节点上的代理，可以搜索名称、环境或节点，也可以按运行环境筛选。同名时核对名称下方的接入路径。
2. 在「资源」打开 **Velune MCP**。也可以在「资源库 → MCP 服务器」选择内置的 **Velune MCP**，勾选目标代理。遇到同名配置时可先核对差异。其他资源的项目和模型条件见[启用范围](resource-library.md#给一台代理设置启用范围)。
3. 显示「已同步」后，保持管理该代理的 Velune 运行，在相应环境中新开会话。外部客户端要读取同一份原生配置。例如，独立 Codex 目录对应启动时的 `CODEX_HOME`。

开关管理原生配置中的 `velune_local`。共用这份配置的客户端都能读到它。关闭并确认移除后，新开的外部会话不再通过该项连接。Velune 启动的会话不受影响。

## 外部客户端如何连接

- **直接运行**　外部客户端通过 stdio 启动设备上的 `velune mcp`，连接同一系统用户的 Velune。开发实例使用自己的助手和套接字。
- **Cage 自动连接**　Velune 通过所选设备上的 Cage 取得连接配置，自动建立 SSH 连接。无需填写回环地址或端口。已有 SSH 目标时，也可选「指定 SSH 目标」。
- **隔离环境**　只要代理支持写入 MCP 配置，且运行环境能回连执行设备，Velune 就能在该环境的回环地址提供 HTTP 入口。Cage、SSH 等环境复用现有通路，无需复制宿主的助手或套接字。若明确关闭了回连，可在环境的高级选项中重新打开。
- **重连**　移除绑定、停用代理或退出宿主会让原票据失效。重启宿主后，资源库会在代理空闲时更新地址和票据。环境单独重启时可以重新同步。如果原生配置被改动或删除，在资源库确认如何处理差异。

### 检查本机入口

执行 `velune mcp --check` 检查本机宿主能否完成握手和工具发现。成功时会打印 JSON，列出入口 `entry`、服务端版本 `server_version`、协商的 `protocol_version`、工具 `tools` 和各工具声明的 `actions`。Mac 重装脚本启动应用后会自动执行检查。检查不验证上游登录、提供商额度或远程连接器。

在已连接的客户端里用 `velune_read({"ref":"velune://me/connection"})` 查看当前入口。外部助手是 `stdio`，会话入口是 `session`，远程网关是 `gateway`。如果服务端列出了某个工具或操作，客户端却找不到，先刷新工具列表或重新连接。若服务端也没列出，核对入口和版本。工具目录表示该入口提供的能力，每次执行仍需通过授权。Git 仓库只从本机入口收录。网关可以管理目标设备的原生资源。

要用 MCP 调整限额或余额保护，见[模型路由](model-routing.md)。可以先预演，查看哪些路由会受影响。

## 手动接入其他客户端

未在 Velune 中管理的 Codex 可在终端运行以下命令，然后新开会话。若安装位置不同，请改成实际路径。

```sh
codex mcp add velune_local -- /Applications/Velune.app/Contents/Helpers/velune mcp
```

也可以在外部 Codex 使用的配置中手动添加等效设置。

```toml
[mcp_servers.velune_local]
command = "/Applications/Velune.app/Contents/Helpers/velune"
args = ["mcp"]
```

支持 `mcpServers` 的客户端可将这项合并到现有配置。

```json
{
  "mcpServers": {
    "velune_local": {
      "command": "/Applications/Velune.app/Contents/Helpers/velune",
      "args": ["mcp"]
    }
  }
}
```

保留 `velune` 这个名字给 Velune 的会话注入。Velune 启动 Codex 时，在注入会话入口的同时会对本次会话停用内置的外部入口。如果其他客户端同时显示两个入口，Velune 内的会话优先用 `velune`，外部会话用 `velune_local`。同一任务的派工、查询回执、答复问题请使用同一入口。外部调用返回 `delivery: "pull"`，由客户端主动跟进。

### 宿主重启或升级

首次运行 `velune mcp` 或 `velune mcp --check` 时，如果本机套接字还没出现或暂时拒绝连接，助手会等待宿主就绪，最多 35 秒。连接成功后，宿主退出不会结束客户端的 stdio 连接。宿主在原套接字重新上线后，下一次调用会自动重连。切换到支持重连的助手时，已经断开的旧客户端需要重新连接一次。

- 收到「本次请求未发送」时，先确认宿主已运行再重试。使用开发版时请[核对实例和套接字](../deployment/diagnostics.md#mcp-连接与反馈)。
- 收到「操作结果未知」时，宿主可能已经完成了操作。助手不会自动重放。先查询回执或核对资源状态，重试同一次派工时沿用原来的 `idempotency_key`。
- 如果新宿主不再支持原协议版本，或客户端仍显示升级前的工具定义，请在客户端重新连接 Velune MCP。

## 派工和跟进

### 选择代理并提交

用 `velune_find({"kind":"runtimes"})` 选择 `enabled` 为真的目标，复制它的 `ref`。多台设备上有同名代理时，先[按环境定位](#按环境派工)。

调用 `velune_submit`，把目标引用填入 `target.runtime_ref`，将实际工作目录的绝对路径填入 `target.cwd`。本机派工时，如果没有指定目录和项目，且双方使用相同的访问路径，Velune 会尝试沿用发起会话的工作目录。

在独立克隆或工作树中执行任务时，记得把 `target.cwd` 指向它。只在任务正文里指定另一个目录不会改变启动目录。Devin 的 `bypass` 可以放行工具调用，临时加入其他文件夹仍可能要求确认加入和信任。

每次新提交都生成一个独立的 `idempotency_key`，例如 UUID。示例省略了[模型、强度和权限](#指定模型强度和权限)。

```json
{
  "target": {"runtime_ref": "运行时引用", "cwd": "/path/to/project"},
  "input": {"text": "检查测试失败的原因，先给出复现步骤。"},
  "idempotency_key": "c070482a-0c32-465b-bb71-810fe47cddbb"
}
```

### 读取回执与结果

1. 保存回执里的 `conversation_ref` 和 `turn_ref`。用 `velune_track({"turn_refs":["轮次引用"],"max_wait_secs":30})` 等待变化，核对 `ready` 里的引用和 `turns` 中的状态。
2. 若轮次有 `interactions`，仅对 `recipient` 为 `initiator` 的业务问题使用 `velune_answer`。按原问题字段和选项回答，例如 `{"interaction_ref":"交互引用","answers":{"color":["Blue"]}}`。审批、登录和秘密输入交给用户。答复后继续跟进同一轮。
3. 完成后可从 `latest_assistant_message` 看该轮最新回复摘要，`turn_settings` 只展示该轮消息中有记录的设置。若会话已卸载或需要更多内容，用 `message_refs` 读取单条消息，或用 `velune_read({"ref":"会话引用","view":"messages"})` 分页读历史。

活跃会话恢复连接或新建分叉时，消息读取包括此前已确认的历史，即使原生运行时仍在同步实时投影。若已知会话的正文快照尚未准备完成，读取返回 `unavailable`。

`velune_track` 一次可等 1 至 32 个不同轮次。任一轮结束、有待答交互、排队暂停或投递结果未知时返回。默认等 30 秒，最长 600 秒，传 0 立即查询。客户端可能更早超时。取消等待或收到 `timed_out: true` 后，可以继续查询。

### 断线或提交失败

- 收到回执前断线，用 `velune_track({"idempotency_key":"原键","max_wait_secs":0})` 找回轮次。远端任务另传 `device`。幂等键和轮次引用二选一。
- 返回 `outcome_unknown` 时先核对历史和原回执。重试同一次提交要原样复用键和参数，换键可能重复派工。
- 环境准备或模型探测失败时，检查 `execution_error` 和 `model_catalog_error`。执行错误通过 `error.details.cause` 保留原始错误信息和分类。轮次失败后可查 `error` 和 `diagnostics`。自动续跑被跳过时，`auto_resume.error` 给出原因。`completed` 表示代理结束了本轮，实际工作结果仍需检查回复和工具返回。

### 指定模型、强度和权限

用 `velune_read({"ref":"运行时引用","view":"effective"})` 查看目标支持的选项。新会话或草稿省略选项时采用[新会话设置](conversations.md#设置新会话默认值)。续发时省略模型会沿用该会话的选择。

| 提交字段 | 从哪里取值 |
| --- | --- |
| `options.model` | 直接使用 `models[].model`。路由使用稳定的 ASCII 记录 ID。`name` 是显示名称 |
| `options.effort` | `effort` 列出已知强度。部分代理切换模型后才校验指定的强度 |
| `options.permission_mode` | `permission_modes` 列出可选模式。`default_permission_mode` 无法预先确认时为 `null`。`permission_mode_source` 表示固定设置、沿用上次或代理默认 |
| `options.ignore_daily_limit` | 仅托管模型和路由可用。设为 `true` 时仅本轮跳过[每日上限](model-routing.md#设置用量限制)，用量照计，周期上限、均匀使用和余额保护仍然生效。下次提交默认恢复 |

路由名称只含英文字母、数字、下划线、点或连字符时可作简写，例如 `"options": {"model": "worker", "effort": "high"}`。重名会返回 `ambiguous`，从 `error.details.candidates` 选取 ID。轮次中的 `turn_settings.model` 与目录使用同一标识，`model_name` 单独显示名称。

## 查找已有会话

用 `velune_find({"kind":"conversations","filters":{"cwd":"工作目录"}})` 查找已有会话。若部分代理的历史暂时无法读取，仍返回可用结果，并标记 `partial: true`。此时空列表不能说明会话不存在，可检查 `history_gaps.failures` 和 `history_gaps.pending` 后重试。

## 续发、调整和停止

| 目标 | 工具和参数 |
| --- | --- |
| 找回已派出的任务 | `velune_find({"kind":"turns"})` 按派工时间从新到旧列出当前发起方未结束的轮次，传 `"filters":{"history":true}` 包含已结束的轮次。将 `next_cursor` 作为下次的 `cursor` 翻页，用 `turn_ref` 跟进 |
| 查找和恢复历史会话 | `velune_find({"kind":"conversations"})` 查找会话，`velune_read({"ref":"会话引用"})` 查看当前状态和可用的 `turn_ref` |
| 空闲时续发 | `velune_submit({"target":{"conversation_ref":"会话引用"},"input":{"text":"继续检查"},"idempotency_key":"新键"})` |
| 调整正在执行的一轮 | `velune_submit({"target":{"turn_ref":"当前轮次引用","policy":"steer"},"input":{"text":"也检查并发场景"},"idempotency_key":"新键"})`。需要运行时支持，受理后仍跟进原轮次 |
| 在当前轮次后排队 | `velune_submit({"target":{"turn_ref":"当前轮次引用","policy":"queued"},"input":{"text":"再运行回归测试"},"idempotency_key":"新键"})`。按回执中的新 `turn_ref` 跟进，`position` 从 1 开始。若 `queue_paused` 有值，在 Velune 中处理暂停 |
| 停止执行或撤回排队消息 | `velune_stop({"ref":"要停止的轮次引用"})`。仅作用于该轮，停止请求发出后可继续查询终态 |
| 补读通知 | `velune_read({"ref":"velune://me/inbox"})`，用 `next_cursor` 继续。用 `velune_watch` 管理订阅 |

排队回执表示消息已进入 Velune 的发送队列。目前 Claude Code 的 MCP 跟进由 Velune 等待前一轮结束后派发，排队回执确认的是 Velune 接纳，原生接纳在后续派发时确认。用户移除、改写或将排队消息插入当前轮时，原排队轮次标为取消。宿主重启后不会自动重发这些 MCP 排队消息。补充消息始终校验原轮次，遇到已结束的轮次请重新读取状态。

## 按环境派工

1. 在本机 MCP 或 Velune 启动的会话中调用 `velune_find({"kind":"environments"})`。每个 `items[]` 都有 `environment_id` 和 `paths[]`。每条路径带有节点 `device_id`、节点内的连接 `connection_id` 和该路径下的代理 `runtimes[]`。查询可用 `device` 限定节点。未能识别的连接列在 `unidentified`，未应答的节点列在 `unavailable`。
2. 选定路径，复制 `runtimes[].ref` 作为 `runtime_ref`。如果只知道节点，可以用 `velune_find({"kind":"devices"})` 取得 `device_id`，再调用 `velune_find({"kind":"runtimes","device":"目标设备 ID"})`。 `same_access_path` 表示可以复用发起方的文件访问路径。即使两条路径通向同一环境，该值也可能为假。
3. 用该引用发起任务，工作目录填目标代理能访问的路径。后续读取、跟进、答复和停止都使用返回的完整引用。引用已包含设备，即使本机有同名代理也不会误投。
4. 通过 `velune_read({"ref":"velune://me/inbox","device":"目标设备 ID"})` 补读该设备的通知。每台设备分别保存 `next_cursor`，省略设备时读取接入设备的收件箱。
5. 用 `velune_find({"kind":"turns","device":"目标设备 ID","filters":{"history":true}})` 查派工历史。若只保留了提交时的幂等键，用 `velune_track({"device":"目标设备 ID","idempotency_key":"原键"})` 找回轮次。

设备之间沿用 Velune 的直接连接或网络中转，不需要额外配置 MCP 网关。目标设备执行请求并保存轮次，模型、权限和续跑计划均由目标端处理。入口设备和目标设备都需要运行支持此功能的版本。

## 把 Devin 作为目标代理

要让其他代理使用 Devin 账户里的模型，先[添加 Devin 订阅](devin-provider.md)。

要由 Devin 接收任务，在「设置 → 代理」点「导入…」，选择运行环境并勾选 **Devin**。也可以手动指定 CLI 可执行文件。Velune 自动以 `devin acp` 启动它。以前手动添加的「ACP v1」仍走通用协议，Velune 不会根据程序名或握手名称改动已有代理。

- **从外部派给 Devin**　用 `velune_find` 选中这个代理，再[提交任务](#派工和跟进)。目标代理本身无需勾选 Velune MCP。模型 ID 和思考强度是两个独立选项。按目录原样填写 `options.model`，用 `options.effort` 指定 Thinking。即使 ID 里有 `medium`，要调高强度也不要把它改写成 `high`。未指定时沿用目标代理的设置。续聊沿用加载的会话。切换模型时，Devin 必须在新模型的选项中确认所选推理档，确认失败不会发出正文。
- **从外部的 Devin 派工**　在这个代理的资源库里启用内置 Velune MCP。用户配置一般位于 `~/.config/devin/mcp_config.json`。若使用了 `XDG_CONFIG_HOME` 或独立 HOME，外部 CLI 要读取对应目录。
- **执行中补充要求**　Devin 声明支持运行中提示时可以插话。原轮的输出不代表插话已送达。原轮先结束、插话结果未知时，先核对会话内容，Velune 不会把这条消息自动重发成下一轮。
- **额度用尽**　已确认的限额错误会保留原始提示。查询轮次时，若能从本轮消息确认恢复时间，会返回 `rate_limit_reset_unix_ms`。如果在首条输出之前就被拒绝，恢复时间会随提交错误的 `details` 返回。

直连 Devin 时，可用 `"options": {"permission_mode": "ask"}` 要求逐次询问。没有指定权限时，先取新会话设置，再使用 CLI 的默认值。通过其他代理使用 Devin 订阅时，工作区权限取决于调用方代理。

### 限额后继续

经 Velune MCP 派给 Devin 的任务遇到限额时，先用 `velune_find({"kind":"turns"})`、`velune_read` 或 `velune_track` 查原轮。即使原轮显示 `failed`，也请检查 `auto_resume`，避免手动重复派工。

- `status=scheduled` 表示已安排续跑，`at_unix_ms` 是计划时间。若不希望继续产生用量，用原轮的 `turn_ref` 调用 `velune_stop` 取消计划。手动续发也会取代原计划。
- 续跑开始后，用 `auto_resume.turn_ref` 跟进追加了 `continue` 的新轮次。
- 若显示 `skipped`，查看 `auto_resume.error` 并核对[续跑条件](../prd/remote-control.md#devin-限额后续跑)。

## 选择工具

用 `velune_find` 查已配置的对象，拿到 `ref` 后用 `velune_read` 读详情。新会话把运行时的 `ref` 填入 `target.runtime_ref`。等待派工用 `velune_track`，只在需要通知时用 `velune_watch` 订阅，补读事件用 `velune://me/inbox`。

安装代理或预览可导入的提供商和定时任务用 `velune_discover`，修改设备配置用 `velune_configure`。管理资源及其启用条件用 `velune_library`。资源库里的 `runtime_id` 取自运行时结果的同名字段，`agent_kind` 取自 `type`。

## 从 MCP 收录资源

通过 `velune_library` 管理[资源库](resource-library.md)。用 `device` 选择执行操作的节点。`catalog` 返回与界面一致的模板摘要、运行时、未托管项、同步状态和规则。下面各项都是同一个工具的 `action`。

| 要做的事 | 调用方式 |
| --- | --- |
| 浏览 Git 仓库 | `list_git` 传仓库根目录的绝对路径 `directory`。省略时使用最近收录的仓库。只读本地 HEAD，不会拉取远端或读取工作区草稿。 |
| 加入一个条目 | `import_git` 传上一步返回的 `directory`、`kind`、`name`，把完整的 `commit` 作为 `if_commit`。 |
| 检查与更新 | `current` 已收录，`conflict` 表示来自其他来源或本地有修改。对于 `update`，核对 Git 变更后再传入该项的 `if_version`。更新会影响已启用的代理。 |
| 从代理收录副本 | 用 `velune_find` 查运行时，给 `list_native` 传 `runtime_id`。给 `import_native` 传相同的 `runtime_id` 和所选项的 `kind`、`path`。原生文件和管理权保持原样。 |

用 `{"action":"list_templates","details":true}` 一次查看模板的 `id`、来源 `source`、已保存的代理绑定 `bindings` 和关联的 `rules`。它不返回正文，也不检查每个代理的文件。Git 来源包含上次收录的提交和模板此后是否修改过。只收录副本、没有上游关联的资源显示为 `standalone`。无权查看本机来源时，来源可能为 `unknown`。

### 接管原生配置和同步

资源库还没有模板时，先用 `inspect_native` 检查候选正文和转换提示。它与 `import_native`、`adopt_native` 使用同一组参数。只有 `adopt_native` 会同时创建模板并接管原生配置。原生正文和差异可能含凭据。

已有模板时，用 `apply_template` 启用或重试同步。内置 Velune MCP 也走这条路径。检查每个目标的 `outcome.kind` 和 `binding.kind`，同一次请求可能只有部分成功。默认保留冲突文件。确认要替换后，才在相应目标中添加 `"overwrite":true`。

```json
{"action":"apply_template","template_id":"template-1","targets":[{"runtime_id":"agent-1"},{"runtime_id":"agent-2"}]}
```

用 `sync_status` 检查实际文件，可按 `runtime_id` 和 `template_id` 筛选。已绑定的配置有差异时，带上这两个标识，用 `read_drift` 比较文件，用 `read_native` 预览采用原生内容的效果。`resolve_binding` 的 `resolution` 可选 `overwrite` 用模板覆盖、`takeNative` 采用原生内容并同步到其他绑定、`unmanage` 解绑保留文件或 `remove` 解绑并移除未漂移的受管内容。

```json
{"action":"resolve_binding","runtime_id":"agent-1","template_id":"template-1","resolution":"unmanage"}
```

跨设备时，先在源节点用 `read_template` 读取原始模板，再在目标节点用 `distribute_template` 传入 `source_device_id` 和完整的 `template`。首次分发指定原生 `targets`，或只传 `initial_rule` 按条件启用。规则须指向目标运行时并使用源模板 ID。更新副本须传目标摘要的 `version` 作为 `if_version`。内置 Velune MCP 直接在目标节点启用。

### 按项目启用并解释结果

用 `create_template` 新建时可省略模板的 `id`。收录或新建后用 `summary.id`，从列表选择则用条目的 `id`。更新时先用 `read_template` 读取，保留模板原有标识。以下请求中的标识和完整工作目录要换成实际值。相同规则标识会覆盖原规则。

```json
{"action":"save_rule","rule":{"id":"project-review","name":"项目审查","condition":{"runtime_id":"agent-1","project":"/work/project"},"effect":"enable","template_ids":["template-1"]}}
```

```json
{"action":"preview","context":{"runtime_id":"agent-1","project":"/work/other"},"explain":true}
```

默认预览只返回有装配决定的资源。加上 `explain` 后，先看模板数 `template_count` 和装配决定数 `decision_count`，再看 `items` 中的逐项解释。`enabled: null` 表示没有规则涉及该资源（`no_rule`）或条件未命中（`no_matching_rule`），`false` 表示明确停用。检查每条规则的 `status` 和 `mismatches`。例如上例会列出项目路径的期望值和实际值，缺少的事实显示为 `null`。

手动覆盖 `overrides` 优先，其次选条件更具体的规则，一样具体时停用优先。预览只解释给定上下文下的条件装配，不会启动会话，也不能据此判断代理是否实际加载。

针对已打开的会话，用 `loaded_resources` 和 `conversation_ref` 对照装配结果和实际加载情况。用 `set_override` 指定同一引用、`template_id` 和 `mode`，可选 `enable`、`disable` 或 `inherit` 恢复规则。覆盖在下次启动时生效。

新请求使用 `template_ids`、`runtime_id`、`agent_kind` 和 `overrides[].template_id`。原有返回结构保持兼容，旧的 `templateIds`、`runtimeId`、`agentKind` 和 `templateId` 仍可传回对应的位置。

## 报告调用问题

协作工具可用 `intent` 简述本次目的，省略时仍可调用。遇到能力缺失、报错不清或调用受阻时，用 `velune_send_feedback` 向接收请求的宿主或网关反馈。无需指定设备，目标离线也可提交。请勿在目的或反馈中填写凭据或私密内容。

返回 `recorded: true` 表示反馈已保存。若返回 `outcome_unknown`，先[核查记录](../deployment/diagnostics.md#mcp-连接与反馈)，避免重复提交。

## 支持扩展的客户端

普通工具和收件箱始终可用。要为客户端接入后台跟踪、问题表单或事件轮询，见 [MCP 扩展](../development/mcp.md)。
