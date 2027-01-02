# 验证与数据保护

在仓库根目录按改动选择检查。先确认[数据与凭据](#数据与凭据)可用于本次验证。

| 改动 | 检查 |
| --- | --- |
| 文档、链接或章节标题 | `python3 -B scripts/check-doc-links.py` |
| 本地配置与开发环境 | `python3 -B scripts/check-personal-config.py` |
| 自有源码、测试或夹具 | 安装 `ast-grep` 后运行 `python3 -B scripts/check-source-size.py` |
| [客户端文案与译文](../../CONTRIBUTING.md#客户端翻译) | `python3 -B scripts/check-client-i18n.py`。检查翻译后能否区分资源类别，用户输入、导入内容和已有规则名保留原文 |
| 客户端显示核心状态或失败 | `python3 -B scripts/check-client-judgments.py`。拦下客户端新增的错误码解读和运行状态判断。已有的登记在 [client-judgments.json](../../scripts/client-judgments.json)，移入核心后同步改小，不增加登记。同一脚本要求 Mac 的 hover 一律用 `HoverTracking`：手写监听区在滚动时会留下 hover 状态；禁止打开 `NSTextTable.collapsesBorders`，边框归各个单元格所有 |
| 运行日志与故障发现 | [交付日志检查](#交付日志检查) · `python3 -B scripts/check-log-report.py` |
| Rust、执行流程或依赖 | [Rust 验证](#rust-验证) · [执行边界](#执行边界) · [依赖治理](#依赖治理) |
| 原生客户端 | [三端验收场景](native-clients.md) · [界面状态](#界面状态) · [图标对齐](#图标对齐) · [iPad 与 iPhone 真机](#ipad-与-iphone-真机验收) |
| 正文 Markdown | [共享语法、复制与查找](#正文-markdown) |

## 数据与凭据

合成验证使用隔离状态和虚构凭据。真实账户、支付信息、会话历史、设备和公网联调须有对应授权。只使用必要的数据与请求，证据、提交和公开报告须脱敏。历史编辑在私有副本上验证，关闭后重新打开核对。恢复原件前确认[数据归属与降级条件](../deployment/data-recovery.md)。

## 交付日志检查

每批交付前后，使用获授权实例的相同运行场景和可比较的时间窗口，运行[日志报告](../../scripts/log-report.py)。报告只读日志目录，可读取旧 JSONL 与轮转归档，不输出错误详情或会话正文。例如在工作树的临时目录保存两次报告：

```sh
python3 -B scripts/log-report.py <首次日志目录> --json > .work/log-before.json
python3 -B scripts/log-report.py <验收日志目录> --previous .work/log-before.json --json > .work/log-after.json
```

可用 `--since`、`--until` 指定带时区的 ISO 8601 时间，报告显示实际覆盖时段、磁盘字节数、损坏行/分片、各事件占比、失败分类和重复项、慢步骤、加权耗时分位数、异常退出、重试、提醒响应证据。对比按实际覆盖小时数归一化频次，耗时比较 p95 和最大值。新增或变差的项交付前先定位处理，无法随本批交付解决的登记原因、证据和后续工作。旧版本缺少事件字段或记录不足时，在结论中写清覆盖限制。

默认提醒观测窗口为十分钟，可用 `--response-minutes` 调整。期间观察到精确关联的结果可结算提醒；窗口未结束的计入待观察，出现同会话但无法关联的轮次计入待复查。进程退出、提醒没有回应或缺少日志本身都是排查线索，结合原生状态判断实际故障。诊断事件和容量约定见[运行日志容量与事件](../deployment/diagnostics.md#运行日志容量与事件)。

## 正文 Markdown

- 三端共用 [Rust 的分隔符规则](../../packages/markdown/src/lib.rs)。Comrak 确定中日韩文字旁配对的星号和删除线；纯 ASCII 原样交给客户端原有的 CommonMark 解析器。客户端仍负责本地解析其他语法、呈现和交互，不应另写分隔符判断。
- 准备结果只交给渲染解析器。解析后、渲染或提取查找文本前，移除 Rust 返回的临时标记，且只处理普通文本节点。整条复制、存储与同步始终用原文；不得删除原文自带的零宽字符，也不得替换代码和链接地址。iPad 的独立块随其列表与引用层级一起测量和布局。
- 客户端不自动请求正文 Markdown 里的图片地址，避免把代理输出中的会话信息带到外部。iPad 将替代文字显示为链接；有外层链接时用外层目标，否则才使用图片地址。真实消息附件不受这条正文规则影响。
- 在[共享样例](../../packages/test-support/fixtures/transcript-markdown.json)增加有唯一 `id` 的 `source`、期望 `text` 和实际出现的 `strong`、`emphasis`、`strike`、`code`、`links` 数组。不要填渲染器内部标记。覆盖一条应生效和一条不应生效的相邻语法；易受影响的代码字面量、链接目标与嵌套块应同时检查。
- Mac 用 `scripts/admit python3 -B scripts/check-macos-composer.py file-links --offline` 检查隔离开发包的 AppKit 输出；用 `scripts/admit python3 -B scripts/check-macos-composer.py markdown-table --offline` 把表格与分隔线、引用、列表及相邻表格的组合真实绘制到位图。iPad 用 `scripts/admit python3 -B scripts/check-ios-markdown-model.py` 检查真实 Swift 解析和模型，用 `agent-build bash scripts/check-ios-transcript-text.sh` 检查 UIKit 测量与复制。Android 用 `scripts/admit app/android/gradlew -p app/android :app:testDebugUnitTest` 检查 CommonMark JVM 输出和查找文本。iPad 模型和 Android JVM 检查用宿主 Rust 进程取准备结果，不加载面向设备编译的库。

## Rust 验证

先确认 [Cargo 会在哪台主机执行](../deployment/development.md#cargo-路由)，再为该主机[准备测试依赖](cohub-sdk.md#准备测试依赖)。工作区全量验证分两步，nextest 运行常规测试，Cargo 单独运行文档测试。

```sh
scripts/admit cargo nextest run --locked --workspace --no-fail-fast
scripts/admit cargo test --locked --workspace --doc
```

- 单独复现时把 `--workspace` 换成 `-p <包名>`，用 `-E 'test(名称)'` 过滤。只跑忽略的用例时加 `--run-ignored only`，先核对用例需要的环境与授权。超时、并发组和 CI 输出见 [nextest 配置](../../.config/nextest.toml)。
- Linux 不覆盖 macOS 专属用例。在 Mac 上用 `VELUNE_REMOTE_BUILD_HOST=local scripts/admit cargo test --locked -p <包名> <过滤词>` 补测。
- 缺少 nextest 时用 `scripts/admit cargo test --locked --workspace --no-fail-fast --lib --tests` 跑库和集成测试，再运行上面的文档测试。

### owner 读取与文件观察

运行 `cargo test -p velune-application --lib owner_stalls_eval -- --nocapture`（遵守宿主构建权限，可通过 `scripts/admit` 远端运行）。Eval 使用隔离的合成会话，注入两秒的慢历史索引读取，检查独立轻命令在 50 ms 内返回。文件事件匹配分别对一个及 32 个目标统计 owner 路径解析次数。冷历史读取连续 100 次超时检查真实 worker 尝试、共用问题记录的归约和源恢复后的读取。此处的文件事件 Eval 只约束路径解析开销，完整的 Changes 投影及交付仍须单独测量。

## 执行边界

改动发送、排队、停止、编辑、压缩、断线或重启恢复的执行语义时，交付前运行跨运行时[执行契约](../../packages/application/tests/runtime_contract.rs)。把客户端应看到的共同结果补到对应场景，原生事件的解码、落盘和重放由适配器测试覆盖。

在[断线恢复 C12](../../packages/application/tests/runtime_contract/reconnect.rs) 中分别核对轮次结算、队列暂停和连接清理。Pi 回收任务还未返回时，轮次已经可以结束且结果保持未知，队列显示等待控制，直接发送仍不可用。使用通道卡住回收任务，核对这些中间状态，再释放并观察等待控制结束，核对原会话可继续发送和已接收输出仍在。竞态测试用回执或通道控制事件顺序，不依靠延时或重复运行制造窗口。

[Pi 关闭与运行时删除测试](../../packages/application/tests/runtime_contract/reaping.rs) 要等后台元数据同步完成。退出影响中的 `stopping_work_count` 只统计需要停止的工作，Pi 启动与轮次结束后的元数据同步也会占用运行时。夹具拦住启动探测回执，验证此时删除会被拒绝；释放回执后验证关闭及历史落盘。轮次后的同步同时核对状态帧与原生回执。等待进程进入关闭时也检查命令结果，提前失败直接报告原错误。

[Pi 副本消息读取](../../packages/application/src/service/pi_edit_tests/mcp.rs) 允许启动身份确认和命名完成，在活跃投影元数据回执前检查 MCP 已返回副本保留的消息及正确截断边界。[ACP 恢复消息读取](../../packages/application/tests/runtime_contract/reconnect.rs) 让 `session/load` 只重放落盘的用户消息，核对断线前收到的输出仍可按原消息 ID 读取。

Claude 原生预交的适配器回归运行 `scripts/admit cargo test --locked -p velune-agent-runtime native_queue`，核对单槽、UUID 生命周期、同批执行交接、撤回回执、Stop 竞态、图片、确定未写出释放槽位、观察超时与真正写入不明、缺失 started 的历史补齐和 detached 回放。应用层运行 `scripts/admit cargo test --locked -p velune-application claude_native_queue`，核对运行中预交与队首配置屏障、延迟回执仍可撤回、撤回后编辑/移动/插入、过时编辑、停止竞态、未知交接、图片与宿主重启恢复、归属落盘失败回到本地派发。

扩展 Claude 原生预交到托管会话时，应验证真实模型请求前的用户轮归属，包括预交后可用成员或额度变化、本轮后续模型请求和下一轮首个请求、每日额度例外及连接释放。现有[网关路由契约](../../packages/gateway/tests/dispatch/routing.rs)要求当前轮保持原可用成员，并在下一轮使用新配置。扩展到 Velune MCP 时，应从本地 MCP 入口验证原生 queued 后仍返回 queued、started 后激活对应轮次、重放幂等键、前轮失败或停止、撤回及宿主重启后轮次归属；现有[本地 MCP 契约](../../packages/application/src/service/execution_tests/collaboration/local.rs)覆盖本地排队、幂等重放、撤回及独立轮次跟踪，[账本回归](../../packages/application/src/local/collaboration/ledger/tests.rs)覆盖重开时的回执与不明状态。

执行 `scripts/admit cargo test --locked -p velune-application --test runtime_contract`。只复现[追加输入](../../packages/application/tests/runtime_contract/input.rs)时在命令末尾加 `c08_`。接入其他代理时，先用它的原生事件走通支持的场景，再核对[分叉和交接](rust-interfaces.md#执行归属和分叉)。

Claude 后台任务回归运行 `scripts/admit cargo test --locked -p velune-agent-runtime -p velune-application --lib background_tasks` 和 `python3 -B scripts/check-claude-history.py`。实时库存与 JSONL 按 Claude 原生任务 ID 合并；控制仍核对实时运行身份。Monitor 在实时库存里是 `local_bash`，从 `Monitor` 工具回执区分；MCP 的 `mcp_task` 可能靠关联的工具回执与 `<task-notification>` 恢复，不能把普通 MCP 调用当后台任务。停止通知可能缺席：用同一 `TaskStop` 调用指向同一 Shell 的成功回执结算，失败回执不结算。检查重复通知、长历史分批续读（保留旧运行中的任务，修好坏行后清除提示）、进程消失后状态未知，以及输出取末尾完整行且路径不能指向其他会话或越过链接。验收时打开同一会话的后台任务面板和代理面板，核对列表没有重复的任务或子代理。

原生唤醒另运行 `scripts/admit cargo test --locked -p velune-agent-runtime --lib wakeups`、`python3 -B packages/agent-runtime/tests/test_remote_bootstrap.py` 及 `node --test services/cloudflare-sandbox/container/claude-wakeups.test.mjs`。覆盖后台任务不同结束状态、无任务库存的主动新轮次、空闲回收、外部续写、用户环境覆盖、通知未答退出和已登记定时任务。[应用层唤醒契约](../../packages/application/tests/runtime_contract/claude_wakeups.rs) 使用按测试资源目录注入的短空闲期限，核对真实连接复用、到期退出、原会话恢复、取消和失败释放，以及有工作或待答通知与定时提醒时不回收。共享策略位于 `packages/agent-runtime/resources/remote_bootstrap/claude_wakeup_policy.json`；Cloudflare 启动帧携带这份策略，客机 supervisor 内嵌同一文件。

| 操作 | 核对结果 |
| --- | --- |
| 连发两条相同的指令 A、B，先只返回接纳回执 | 两个输入的身份不能因同文而混淆。收到回执时仍在运行，不能提前显示成功。 |
| 分别让 A、B 一起得到回答，或让 A 答完后 B 才开始并失败 | 前者只有 B 承接结果。后者 A 的回答和成功状态保留，B 独立失败。比较执行中、结算后和重开后的状态。 |
| 在工具调用后追加，在重试等待期间追加或取消 | 对照下一次模型请求。核对重试前的失败尝试、撤回的输入和控制记录是否误入上下文。 |
| 从 A 所在轮次分叉，在副本里发送 C。修改原会话里较早的文字或图片，用旧视图重试分叉 | 先核对副本收到的第一条请求和原文件字节，再确认过期的复制请求被拒绝。 |
| 让两个来源提出同文问题，撤回其中一个或逆序答复 | 检查实际收到答复的请求 ID、来源和剩余待答项。模型结束时仍有效的问题应能继续回答。 |

### Pi 回环测试

[PR 检查](../../.github/workflows/pr-checks.yml)使用隔离安装的 Pi SDK、合成会话和本机回环模型。用其他受支持版本复核时，把 `pi` 设为对应 CLI 的绝对路径。以下命令在仓库根目录运行。

```sh
pi="$(command -v pi)"
node scripts/check-pi-executions.mjs "$pi"
node scripts/check-pi-projection-snapshot.mjs "$pi"
node scripts/check-pi-dialogs.mjs "$pi"
python3 -B scripts/check-pi-child-history.py --pi "$pi"
```

触发 Rust 验证的 PR 还会运行 `real_pi_sdk_` 用例，覆盖图文分叉、重开、删除和二次交接。这些用例需要本机的 Pi 和 Node，常规 Rust 测试会跳过。在本机单独运行时使用同一份 SDK。

```sh
VELUNE_REMOTE_BUILD_HOST=local VELUNE_TEST_PI_BINARY="$pi" VELUNE_TEST_NODE_BINARY="$(command -v node)" \
  scripts/admit cargo nextest run --locked -p velune-agent-runtime -p velune-application \
  --run-ignored only --test-threads 2 real_pi_sdk_
```

核对会话资源隔离时，运行 `node packages/agent-runtime/tests/scripts/pi_session_resources.mjs "$pi"`。脚本使用临时目录和本地模型，验证两个并发会话中只有指定会话会加载指令、技能和 MCP。

## Codex 启动参数契约

Codex 遇到不认识的 `-c` 配置项会直接拒绝启动，升级后删掉一个字段就足以让整项功能失效。Velune 只覆盖功能必需的字段，不照抄 Codex 内置提供商的完整定义。

更新 Codex，或修改切换代理时的压缩启动参数后，用实际安装的 Codex 验证。测试使用临时 `CODEX_HOME`，不读取账户和会话，也不请求模型：

```sh
VELUNE_TEST_CODEX=/Applications/ChatGPT.app/Contents/Resources/codex-cli/CodexCLI.app/Contents/MacOS/codex \
  cargo nextest run -p velune-agent-runtime --run-ignored only compaction_overrides_start_the_installed_codex
```

## 远控应用协议契约

`cargo xtask wire-contract` 从 [远控应用请求和回复](../../packages/remote/src/protocol.rs) 及中继请求出发，递归读取 Rust 类型声明、实际 serde 属性和命令宏中的枚举定义，与 [已记录的应用协议契约](../../packages/remote/application-wire.json) 对比。PR Rust 检查和 xtask 测试都会执行。它覆盖会话历史（包括轮次、segments、增量结构）等静态类型；通用 JSON 值、第三方类型及手工序列化实现内部的格式需要按各自协议核对。

契约比较发出的 JSON。只生成 JSON Schema 的条件属性和单独的 `serde(alias)` 不改变发送格式，不计入协议版本。额外输入拼写的兼容性由对应入口的反序列化测试覆盖。条件字段、混合属性、字段改名和省略规则仍纳入比较。

修改可见字段或枚举后，提高 `packages/remote/src/protocol.rs` 中的 `APPLICATION_WIRE_VERSION`，再执行 `cargo xtask wire-contract --update`，将版本与生成的契约一起提交。命令会拒绝同版修改契约。只改函数实现、未被协议引用的类型或注释不需要升级。

## 依赖治理

安装与 [PR 检查](../../.github/workflows/pr-checks.yml)匹配的 Ruff、cargo-deny 和 cargo-nextest。`python3 -B scripts/check-dev-tooling.py` 运行下面各项，也可在命令末尾只指定其中一项。

- `ruff` 检查 `scripts/`。规则和按文件保留的例外见 [ruff.toml](../../ruff.toml)。
- `personal-config` 检查个人路径、主机和内网地址。
- `deny` 检查 Rust 依赖的许可证、来源、重复版本和安全公告。升级消除已知问题后，删除 [deny.toml](../../deny.toml) 中相应的豁免。

## 界面状态

界面验收沿用当前外观。涉及自绘、主题资源、固定色或已知明暗缺陷时再核对相关外观。离屏结果只能说明当次渲染，控件调用不能证明键盘、指针或系统焦点行为。

按[单一事实来源](../../DESIGN.md#界面状态的单一事实来源)核对写入路径。找出原生控件的决定、应用保存的意图，以及两者会暂时不同的时刻。若自定义处理与原生行为重叠，先去掉它做对照，保留能说明具体产品需求的差异。

Mac 在[隔离开发包](../deployment/development.md#apple-开发构建)上用 `scripts/admit python3 -B scripts/check-macos-composer.py <检查名> --offline` 运行对应场景。[退出确认检查](native-clients.md#检查-mac-退出确认)中的 `quit-refusal` 自行隔离退出助手，省略 `--offline`。检查用户最终看到的内容和操作对象。

改动公用控件、共享夹具或核心投影后，合入前运行全部 Mac 检查，不要只跑本次场景。设备页的错位和几项过时断言曾因不在常跑列表而长期没有被发现。检查失败时，先分清是界面缺陷、夹具缺少前提，还是断言没有跟上产品规则，再决定改哪一处。偶发失败要让断言写出多余或缺少的对象，不能只靠重跑。

| 要复现的故障 | 检查名 | 关键操作和结果 |
| --- | --- | --- |
| 文字裁切或阅读位置跳变 | `transcript`、`shell-motion` | 移除再挂载、等高更新、缩小再放大。在同一坐标系比较正文和视口 |
| 自动已读因目录滞后或切页停滞 | `mark-read-common` | 在真实前台窗口打开两个独立会话，后台标未读再反复切页。核对未变化的正文、目录追赶期间的显示回执以及后来回复的未读状态 |
| 面板挡住输入或焦点错位 | `palette-ime`、`list-reveal`、`workspace` | 在最小窗口下打开再撤去面板，交替用键盘和鼠标，核对实际编辑器和两侧草稿 |
| Esc、补全或发送作用于错误窗口 | `composer-controls`、`composer-group-presentation`、`composer-slash` | 切换共享输入区，核对正文、附件、执行目标和[斜杠补全](../prd/composing.md#斜杠补全)的替换范围 |
| 工具栏和布局不一致 | `appkit-bootstrap`、`sidebar-toolbar`、`shell-motion` | 移动工具、切换编辑区，核对菜单、视图和保存的布局 |
| 旧扫描覆盖新设备的选择 | `cohub-ui`、`wave4-settings` | [切换设备、重扫、重试失败项](../../app/mac/Checks/HarnessImportChecks.swift)，检查最终选中的代理 |
| 切换会话后沿用旧模型或用量 | `execution-pickers`、`usage-info` | 按 ID 区分同名模型，用独立剪贴板核对目录、Token 数和原生路径 |
| 定时任务丢失部分结果 | `wave3a-tools` | 同时在两个目录执行，让一处失败。收起记录后仍能区分结果和失败原因 |
| 保存失败却显示已生效 | `requests`、`runtime-editor` | 在合成目录中对写入目标注入故障，核对已提交选择、远端待生效状态和重试结果 |

### Mac 设置与资源库

用 `wave4-settings` 核对以下操作。

- [关联路由](../../app/mac/Checks/RelatedRouteChecks.swift)和[关联规则](../../app/mac/Checks/RelatedRuleChecks.swift)删除前增加一条引用。重读配置及代理原生文件，核对实际删除范围。
- 在两个节点上创建同名、同 ID 的代理。[更换环境目录](../../app/mac/Checks/NetworkEnvironmentChecks.swift)后重读完整路径。[跨设备启用资源](../../app/mac/Checks/NetworkResourceChecks.swift)前后核对两边文件。取消条件编辑或收到外部更新时，检查长文草稿、选区和滚动位置。
- [逐来源资源库](../../app/mac/Checks/NetworkResourceChecks.swift)注入一个已有内容的代理读取失败、另一个代理新增内容、首次失败和明确不支持，检查旧项可选、错误原因与重试、部分刷新反馈，再恢复成功空。Android 的对应[模型回归](../../app/android/app/src/test/kotlin/app/velune/android/LibraryModelTest.kt)另覆盖逐项候选详情失败后继续读取。
- [Git 来源](../../app/mac/Checks/GitLibraryChecks.swift)用两次本地提交验收。打开最近仓库，切换技能文件，再插入一项并刷新。检查正文实际可见区域、资源和文件选择、已收录与可更新操作，以及最窄详情栏切换文件后的草稿。
- [订阅目录](../../app/mac/Checks/SubscriptionModelChecks.swift)重试登录后跨搜索追加模型。[选择路由模型](../../app/mac/Checks/RouteModelSelectionChecks.swift)时按列表逆序勾选同 ID 的提供商，收起分组并搜索，核对计数和保存顺序。
- [编辑路由](../../app/mac/Checks/RouteEditorChecks.swift)时直接点未选中行的权重，核对编辑位置和实时占比。[重排模型](../../app/mac/Checks/RouteReorderChecks.swift)时分别用拖动、菜单、键盘和辅助功能，核对操作对象、选中行和权重。保存后用 `model-auto-compaction` 检查压缩设置。
- 从状态栏进入会话设置，检查固定项目是否可见，折叠条件后路径是否保留。

其他检查按入口选择。

- 用 `device-settings` 对照[设备设置](../../app/mac/Checks/DeviceSettingsChecks.swift)。在 `pending-actions` 中核对同一会话的两条操作，未派发的消息可取消，结果未知的停止操作只能移除记录。配对不承载会话的设备，建立转发，在接收端关闭权限后核对两端列表。另检查内置中继可用的操作。
- 用 `file-links` 点按[转录里的文件链接](../../app/mac/Checks/MessageExperienceChecks.swift)，确认通过核心打开文件。输入 `@document`，检查含空格的文件名和失焦后的补全面板。
- 用 `wave3a-tools` 检查资源导入、子代理与 MCP 编辑。
- 用 `runtime-editor` 检查[新会话设置](../../app/mac/Checks/RuntimeEditorChecks.swift)，切换权限再恢复「沿用上次」，核对模型与强度没有随之重置。

### 原生验收失败

原生验收进程用 [NativeCheck](../../app/mac/Checks/NativeCheck.swift) 报告未满足的条件、等待超时或缺失的控件。用后台隔离副本运行 `--check-fork-tree`，在启动子进程时分别撤掉 `VELUNE_COMPOSER_CHECK_HOME` 和传入相对路径。缺少目录参数时，检查应以 1 退出，`native.log` 留下文件、行号和原因。相对路径会被[启动隔离校验](../../app/mac/Checks/CheckDirectories.swift)提前拒绝，进程以 2 退出。两种情况都应保留失败回执，且不产生崩溃报告。

遇到系统崩溃报告，先对照时间、进程、构建和异常栈，定位触发条件后再启动同一场景。保留应用断言和系统报告设置。

## 图标对齐

复用已校准的图标和控件时，沿用组件的回归检查。新图形和布局规则按[图标对齐基准](../../DESIGN.md#图标对齐)在对应组件验收，选能暴露偏差的两种状态，例如单行与换行、普通与未读粗体、悬停前后。共享图标在使用不同排版机制的端按实际尺寸核对。

1. **先找参照。** 在同一坐标系比较首行基线，或从基线向上取大写字母高度的一半，得到字身中心。[Mac 侧聊行](../../app/mac/SessionList/SessionListRowCell.swift)使用图片对齐区域排版，检查时则从[实际绘制的气泡主体](../../app/mac/SideChatIcon.swift)取中心。
2. **再看实际笔画。** 控件外框和图片尺寸都正确时，笔画仍可能偏高或变形。排除透明留白，单独看尾巴等突出部分是否完整。肉眼难辨时，量出主体相对参照物的偏差，按截图倍率换算。只调整图标时，确认文字、相邻标记和点击区域没有跟着移动。
3. **确认检查能识别旧问题。** 旧版 Mac 侧聊行在浅色外观、普通字重下，含尾巴的图标外框恰好与文字居中，气泡主体却高了 1 pt。只检查尺寸和遮挡情况会漏掉这个问题。恢复旧布局时，回归检查应能报出对齐偏差。

iPad [会话工具栏和标签栏](native-clients.md#检查-ipad-会话列表和标签栏)检查侧栏宽度变化、设备筛选和悬停边界。[消息操作](native-clients.md#检查-ipad-消息操作)用原生控件离屏检查笔画、中心距和点击结果。

Android 消息操作用[同一轮的控件树与原始截图](native-clients.md#检查-android-消息操作)检查两排图标。控件树负责定位，截图用于比较编辑、复制图形的实际大小和相邻按钮的中心距。

在有 [Mac 开发构建](../deployment/development.md#apple-开发构建)的工作树里，运行 `scripts/admit python3 -B scripts/check-macos-composer.py side-chat --offline`。按改动选择下表中的场景，优先在对应检查里补充断言。

| 场景 | 可复用的检查 |
| --- | --- |
| `side-chat` | [普通与粗体标题的首行基线、气泡主体中心](../../app/mac/Checks/SideChatPresentationChecks.swift) |
| `fork-tree` | [单行与双行的未读点、悬停按钮的笔画下沿和分支按钮位置](../../app/mac/Checks/SessionListRowChecks.swift) |
| `wave3a-tools` | [单行和换行标题旁的符号基线、窄栏状态、计数和可选图标列位](../../app/mac/Checks/Wave3AToolChecks.swift)。用资源库的原生类别列和最小栏宽，检查 1、8、11、88、123 的排版宽度、末位位置、待处理计数和长标题截断。切换外观后从整窗截图中检查来源图标和文字，防止浅色背景仍配上深色模式的前景色。 |
| `wave4-settings` | [列表右侧值](../../app/mac/Checks/SettingsRowGeometryChecks.swift)和导航箭头分别对照完整的按钮或表格单元格。在 1×、2× 下比较[单行与同名模型的上下文长度](../../app/mac/Checks/ProviderEditorChecks.swift)、[双行成员的中文状态](../../app/mac/Checks/RouteOverviewChecks.swift)和[权重占比](../../app/mac/Checks/RouteEditorChecks.swift)与箭头的可见笔画，中点差不超过 1 pt，重心差不超过 1.5 pt。仅检查箭头会漏掉值贴在标题旁的情况。 |
| `execution-pickers`、`cohub-ui`、`workspace` | 增加第二行模型 ID、安装路径或设备名后，检查[选中标记](../../app/mac/Checks/ExecutionPickerChecks.swift)、[版本号](../../app/mac/Checks/HarnessImportChecks.swift)和[操作状态](../../app/mac/Checks/WorkspaceNavigationChecks.swift)是否仍在整行中央。 |
| `wave4-settings` | [侧栏来源操作](../../app/mac/Checks/SidebarSymbolChecks.swift)在 1×、2× 下分别绘制整行，对照类别文字起点和图标列。可见笔画上下边界的中点差不超过 1 pt，按对比度加权的重心差不超过 1.5 pt。后者针对这里的单行中性图标，不能替代带尾巴、阴影等图形的主体检查。 |
| `wave4-settings` | [用同尺寸空白模板分离工具栏背景，检查地球图标是否画成正圆](../../app/mac/Checks/ProviderEditorChecks.swift) |

## iPad 与 iPhone 真机验收

在目标设备支持的方向和尺寸下验收。在「设备」中核对所连接的实例和设备 ID，再操作隔离会话。日常版没有 Debug 验收入口。缺少测试环境时，注明尚未完成的检查。

### 点按、长按与系统界面

快速查看、系统菜单和指针悬停要在设备上检查。保持亮屏、解锁且应用在前台。用 [agent-device 签名入口](../../scripts/agent-device-ios.sh) 执行 `snapshot -i`、`press`、`longpress` 和 `screenshot`。界面变化后重新获取元素引用。关闭弹层时点关闭按钮，`back` 的边缘轻扫可能移动窗口。应用内截图不包含系统弹窗或键盘。

签名入口使用设备上 Runner 对应的 `AGENT_DEVICE_IOS_TEAM_ID`、`AGENT_DEVICE_IOS_BUNDLE_ID`，用 `AGENT_DEVICE_IOS_UDID` 选择设备。守护进程在启动时读取签名，已有会话时不要重启他人的进程。完成后关闭本任务会话，保留应用运行时对本任务的守护进程执行 `daemon stop --clean --state-dir <目录>`，在设备上确认 Runner 已退出。性能比较用同一交互的设备采样，`xctrace` 选择设备 UDID，崩溃符号化使用当次构建的符号。

## 独立测试环境中的 Debug 驱动

仅在专用测试环境中用 [iOS 验收驱动](../../scripts/ios-acceptance.py) 启动带 `--acceptance` 的 Debug 构建。部署、启动和执行步骤使用相同的 `--app-id`。先用 `peer` 按 ID 前缀选定已授权的开发设备，用 `pane` 选窗格，再从 `dump` 核对 `controllers`、`model.title` 与 `model.runtime`。同名设备和分屏焦点都可能让操作落到另一会话。

### 窗口与键盘

- [应用内驱动](../../app/ios/Sources/Debug/Acceptance/AcceptanceReport.swift) 的 `dump.ui` 记录当前场景、窗格、标签、转录、侧栏和弹层。用 `{"op":"tool","name":"composer","placement":"bottom"}` 停靠输入区。切换窗格后核对 `ui.docks.sharedComposer` 的目标、正文和焦点，收起和恢复时核对 `areas`、`tools` 和 `drawer`。界面更新异步完成，必要时在取证前加 `wait`。只有本次运行记录了对应的 `dump` 回执，才能采用取回的 JSON。
- [SwiftUI Commands](../../app/ios/Sources/Workspace/Commands/WorkspaceCommands.swift) 提供主菜单和全局快捷键。[UIKit 响应链](../../app/ios/Sources/Workspace/Commands/WorkspaceMenu.swift) 处理局部按键与别名。`keycommand` 接受按键组合或命令 ID，例如 `{"op":"keycommand","input":"k","modifiers":["cmd"]}` 或 `{"op":"keycommand","name":"devices"}`。`source=responder` 表示匹配到响应链上的命令，`source=menu` 表示驱动按命令定义请聚焦窗口分派。`sent=true` 只证明已分派，还要核对结果。驱动没有读取系统菜单，需用真机 Magic Keyboard 核对菜单注册、组合键仲裁和多窗口焦点。
- 输入前先执行 `{"op":"command","name":"focusComposer"}`。`key` 出现 `reason=no focused composer` 表示未送达。Shift-Return 正常换行也会记录 `taken=false`，应核对实际正文。

### 验收驱动与性能对比

- 用 `enable` 选择启用的配对设备，`group` 切换分组。对照 `ui.sidebarSections`、`listGroups` 和逐设备的 `listActivity` 检查分组、分叉和运行中数量。
- `attach` 生成测试图片或文件，`attachments` 读取已加载消息中的附件。`find` 定位匹配项。`edit` 和 `fork` 可以直接提交修改或创建会话，只在隔离副本中执行。用 `selftest` 检查合成数据下的转录合并、草稿和布局恢复。
- 用 `reads` 对比历史页和完整会话的读取耗时，`lists` 对比索引预览和完整列表，`publishes` 统计观察对象的更新次数。比较 Markdown 渲染时，用同一 Debug 构建分别带 `--markdown-lab=swiftui` 和 `--markdown-lab=uikit` 启动，在相同窗口宽度和文字大小下比较首次滚动与后续往返。

### iPad 端到端流程

[独立 macOS CI](../../.github/workflows/e2e-ios.yml) 在目标为 main 的 PR、手动触发和 `ci/e2e-ios` 分支推送时执行。使用真实 Debug iPad App、宿主 Python 绑定和 Codex 0.166.0，本机 Responses 服务回放[独立夹具](../../tests/acceptance/fixtures/ios_flow1.json)。当前夹具的短文本待真实脱敏样本替换。`exchanges` 可保存逐次 Responses SSE 的 `events` 数组，包含多段文本和工具调用；`reply_texts` 记录期望的完整文本块，当前仅有一次模型请求。

CI 的单命令入口为 `python3 -B tests/acceptance/ios_flow1_ci.py --app <Debug 模拟器 App> --bindings <宿主 Python 绑定目录> --codex <真实 Codex 可执行文件> --scratch <私有目录> --output <公开证据目录>`。每个场景使用新模拟器和空宿主 HOME，分别验证完整回复、截断回复和拒不批准配对。公开产物仅包含经过字段筛选的状态、宿主诊断及 App 截图。原始状态、请求文件、邀请码和进程日志均留在私有临时目录。

用 `scripts/ios-acceptance.py launch/run --simulator <UDID>` 选择已经启动的模拟器；真机的 `devices/deploy/launch/run` 调用方式照旧。`send` 步骤通过当前界面的发送按钮触发，`dump.model.transcript` 来自已安装的完整消息缓存，`dump.ui.panes` 记录可见行。通过状态、截图（macOS Vision OCR 核对完整输入与回复）、宿主快照和模型请求次数共同判定。

对已部署并以 `--acceptance` 启动的专用空数据真机，可用 `tests/acceptance/ios_flow1.py --device <UDID> --app-id <独立 Bundle ID> --bind <宿主可达局域网 IP>:0`，另传同样的 `--bindings`、`--codex`、`--scratch` 与 `--output`。Linux 可用 `--binding-controller` 代替设备，验证宿主配对和真实 Codex 链路；该模式不验证 iPad 界面。`--fault partial` 和 `--fault unapproved` 分别要求流程以非零状态退出。
