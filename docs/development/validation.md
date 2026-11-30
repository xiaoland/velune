# 验证方式与实现约束

[返回开发导航](../development.md)

类型和静态检查最先拦住错误，自动化测试保护类型证明不了的行为契约，可重放的验收套件在真实装配上复现用户路径。三者都提交到仓库，并随源码一起维护；任务包只记录这次运行了什么、结果如何，不承载验证手段本身。本方针取代 alpha 0.1 前“不建立成套测试、端到端脚本随任务丢弃”的约定（[S97](../sources/development.md#s97)）。

## 类型优先

内部不变量优先由类型表达：解析后的对象携带所需关联，枚举区分有效状态，穷尽匹配让新增变体触发编译错误。已在配置入口验证的不可变数据不在每次派发时全量重验。lint 用于有明确代码模式和实际维护收益的规则，不以扫描字符串或禁止所有条件分支代替类型设计。文件内容、用户配置、HTTP 与子进程响应仍在接入边界解析；运行时版本、目标存在性和实际执行失败不能预先由编译器证明，这些由测试和验收覆盖。

首个 beta 发布前，破坏性的 API、FFI 与数据变更优先于兼容；没有平台调用的导出删除，不为尚未接入的能力保留契约。持久化结构的切换遵守[数据迁移约定](migrations.md)。

## 测试分层

| 层 | 范围 | 依赖 | 默认运行 |
| --- | --- | --- | --- |
| 单元 | 一个模块的纯逻辑：解析、投影、状态机、规则表 | 无 I/O 或只用临时目录 | 是 |
| 组件 | 一个 crate 的公开入口，经命令／事件驱动 owner，覆盖提交点、失败恢复、迟到结果与重开 | 临时 HOME、合成配置、假 Harness 进程、本机回环上游 | 是 |
| 契约 | 跨 unit 的承诺：命令特性表、持久化格式与迁移、FFI 记录、网关配置快照 | 已提交的 fixture 与期望表 | 是 |
| 真实运行时 | 与已安装 Claude Code／Codex／Pi 等实际 CLI 或 SDK 的协议对齐 | 本机 CLI、SDK 或授权的真实数据 | 否，显式启用 |

默认层必须确定、离线，不读取真实 HOME、凭据或已安装的 Harness，在 Linux CI 与开发机上结果一致。依赖外部程序的测试归真实运行时层，用 `#[ignore = "<原因与启用条件>"]` 标出，由验收入口或开发者显式运行；它们不能是某个行为唯一的保护。

缺少真实运行时条件不能直接从默认测试返回并记作通过。默认合成用例与显式运行的 CLI 用例分别报告；显式启用后仍缺少必需条件时应失败并说明条件，不能再次静默跳过。

测试守护的是 owner 边界上的契约，而不是复刻一次缺陷的调用路径。修复缺陷时，先判断它违反了哪条契约：契约由类型能表达就改类型；不能表达的，在该 owner 的组件测试中补上能捕获这一类违反的用例。不为单个现象新增专用入口、深度计数或只服务本次修复的检查，也不用局部测试代替结构收敛（[S81](../sources/development.md#s81)）。

### 布局与共享基建

- 单元测试放在被测模块旁的 `<module>/tests.rs` 或 `<module>_tests.rs`，由 `#[cfg(test)] mod tests;` 引入。仅有几行的检查可以内联，生产文件中不保留大段测试代码。
- 组件与跨 unit 契约测试放在 crate 的 `tests/`，经公开入口驱动。模块内部算法与状态机的不变式可在模块内验证；不为测试私有状态新增生产导出。产品消费者需要的投影由 owner 提供，测试不能用内部状态代替调用者实际收到的结果。
- 临时目录、合成运行时实例、假 Harness 进程、事件序列等夹具归共享的测试支持 crate，作为 dev-dependency 引入；不在每个测试文件中重新编写，也不内联假进程脚本。
- 期望值较多的规则用已提交的表或快照表达，例如命令特性的 TSV 表与网关配置快照；变更期望时在同一提交中更新表并说明原因。

### 测试价值与回归证明

新增、重写或删除测试时，沿实际调用者确认它保护的行为、内部不变式或独立契约，以及会使其失败的可信回归。每个契约指定主要测试归属；另一层只有承担不同的协议、生成语言、持久化或生命周期风险时才另设覆盖。删除前读完整用例及参数表，指出剩余保护或已不存在的契约，不按测试数量、运行时长、静态检查或负向断言的标签决定去留。

期望值应来自独立样例或规范，不能由被测决策生成。负向用例以有效输入为对照，单独触发目标检查，并核对错误类型、阶段或关键诊断。恢复承诺须经过真实写入、关闭、重开和结果消费；同一内存对象或预置文件不能证明这条路径。外部 I/O 可以替换为合成上游，但请求组装、响应处理和提交决定必须经过生产 owner，不能另写一套测试实现。

缺陷回归尽量用同一用例取得修复前因目标缺陷失败、修复后通过的证据。无法运行旧版时记录原因和未证明部分；编译环境失败不能充当目标回归。保留确定性时钟、假进程、故障注入等有独立作用的接缝。验证先跑受影响 owner 与相邻契约，只有新输入、失败或具体缺口才扩大范围。

## 验收套件

验收套件在实际装配上复现用户路径：构建动态库，按 [bindings unit](../../packages/bindings/README.md#生成绑定) 生成匹配的 Python 绑定，在临时 `VELUNE_HOME` 与临时 Harness HOME 中以合成凭据和本机回环上游驱动实际 application。用例、夹具和入口提交到仓库，可以重复运行；默认使用合成数据，需要实际 Harness 时显式传入已安装 CLI 的绝对路径。真实场景数据的使用遵守[隔离验证与敏感数据](../development.md#隔离验证与敏感数据)。

每次运行把结果清单写在被忽略的 `target/verification/` 下，记录源码身份、启用的用例、所用外部程序版本和逐项结果。任务包引用这份清单与结论，不复制日志，也不在任务目录另写一次性脚本。新增用户路径或修复跨 unit 的行为时，扩充已有用例或新增用例，使下一次变化可以直接复用。

### 相邻发行版本远控

已发布版本与候选版本都提供 macOS 构建时，可通过[双版本验收](../../tests/acceptance/release_pair.py)加载各自实际的动态库。两端先用旧版在私有状态中配对，再分别只升级执行端和只升级控制端，核对设备身份、业务读取和执行端恰好一次资源创建。默认验证本机回环直连。

```sh
agent-build python3 -B tests/acceptance/release_pair.py \
  --older /path/to/older/Velune.app \
  --newer /path/to/newer/Velune.app \
  --output target/verification/remote-release-pair.json
```

输入也可用发行 macOS ZIP，并通过对应的 `--older-sha256` 或 `--newer-sha256` 提供发布清单中的摘要。两个构建须匹配本机架构及当前检出的 UniFFI 生成器版本。已有匹配的 `velune-bindgen` 时可用 `--generator` 复用。报告保留包身份和直连两种升级方向的观察，退出时回收本轮合成状态和子进程。

加 `--routed` 可同时验证真实设备中转路径。入口用三个合成设备，让首尾两个子进程确认系统沙箱阻断它们的直达 UDP，然后仅配对相邻设备。报告核对唯一实际中转设备，并检查它的资源计数仍为零。切换执行端后如遇 `server_restarted`，入口保留每次错误的时刻，在最多十五秒内重试只读的连接和读取，写入只提交一次。已知旧版本只支持业务 wire v3 时，可加 `--v3-write-refusal`，核对新版控制端能够本地保存的 Gemini 配置在旧执行端给出升级提示且产生零次配置写入。

### 难以定位的缺陷

1. 沿用户操作查到产生症状的代码，核对版本、运行时、操作顺序和触发条件。查看同一次操作的错误码、失败阶段和可关联的日志或 trace，区分记录缺失与操作成功。 [诊断查询](telemetry.md#诊断查询)
2. 代码和现有诊断不足以解释现象时，在私有 Velune 状态目录和 Harness HOME 中复现。优先扩展现有用例，用合成历史和本机回环服务控制时序。只在需要核对原生行为时使用匹配版本的实际 Harness。涉及真实历史时使用经授权的私有副本，只记录脱敏结果。 [隔离验证与敏感数据](../development.md#隔离验证与敏感数据)
3. 固定可区分原因的对照条件，记录原版何时失败，修正版何时通过，以及真正的冲突是否仍被拦住。把能拦住同类缺陷的检查放在负责该契约的层，复用原有验收入口。

## 结构变化的验收

状态归属、持久化或跨端业务规则发生变化时，验收同时回答行为和维护成本两个问题。先沿一个真实调用说明权威写入者、提交点、失败恢复和消费者，再用一个近期可能发生的变化检查哪些地方需要共同修改。例如 composer 导航规则变化应落在关联规则，增加一个客户端应消费既有核心准入投影。

迁入新责任的同时列出并删除失去用途的旧状态、写入通道和调用者协调。确有仍在使用的消费者时，明确过渡入口及退出条件。只有新机制上线、旧机制继续独立写入，不能据功能回归通过认定收敛完成。

结构调整前，先确认被移动的边界有组件或契约测试覆盖；缺少时先补测试，再改结构，用同一组测试证明行为未变。跨 unit 的新承诺回填对应技术契约，单端内部规则回填该端 README，当前遗留及验证边界留在任务包。

## 静态检查与 CI

首次检出后，可从仓库根目录运行与改动相关的合成检查。修改构建回执时，先运行 `python3 -B scripts/check-build-support.py`，它用临时目录和合成输入验证回执。其余合成检查按下方 PR 工作流中的清单选跑。

Rust 工作区的静态检查与默认测试：

```sh
cargo fmt --all --check
cargo check --locked --workspace --all-targets --all-features
cargo clippy --locked --workspace --all-targets --all-features -- -D warnings
cargo clippy --locked -p velune-bindings --no-default-features --all-targets -- -D warnings
cargo clippy --locked -p velune-bindings --no-default-features --features remote --all-targets -- -D warnings
python3 -B scripts/build-support.py check-remote-bindings
cargo test --locked --workspace
```

改动 Rust 构建或测试输入的 PR 由 [`PR checks`](../../.github/workflows/pr-checks.yml) 在 Linux 上执行上述格式、Clippy 与依赖树检查，并运行默认层测试及生成 Python 绑定上的合成验收；`cargo check` 由 Clippy 覆盖。输入路由由 [`ci-inputs.py`](../../scripts/ci-inputs.py) 维护，包含 crate 内嵌 helper、fixture、规则表、绑定配置与验收代码，不仅是 `.rs`。真实运行时层不进入 CI，验收清单中的 CLI 用例缺条件时明确标记为跳过。

`scripts/check-*` 中只用合成数据、不需要外部 CLI 的检查覆盖迁移脚本、构建支持、开发实例和 Pi bridge 等随仓库发布的工具，每个 PR 都在同一 workflow 中运行，清单以 workflow 为准。需要已安装 Codex 或 Pi CLI 的检查属于真实运行时层，清单与用法见[运行时升级](runtime-upgrades.md#2-用真实运行时复验)，升级运行时或改动对应 helper 时手动运行。新增的端到端检查写成[验收用例](../../tests/acceptance/README.md)，不再新增独立的端到端脚本。

`velune-bindings --no-default-features --features remote` 是纯控制端，依赖树不含 application、agent-runtime、gateway 或 ai-provider；完全禁用 feature 时没有本地或远程构造入口。application 自身禁用 `local-runtime` 仅裁掉 Harness，配置校验仍链接 gateway，不是纯远端客户端的装配路径。

根目录 [`clippy.toml`](../../clippy.toml) 禁止直接调用 `Command::new`。子进程经 `velune_agent_runtime::process::command` 创建（ai-provider 不依赖 agent-runtime，使用自己的 `hidden_command`），长期运行的进程树经 agent-runtime 的 `process_tree` 创建：Unix 使用独立进程组，Windows 使用 kill-on-close 的 Job Object 并加 `CREATE_NO_WINDOW`，避免 GUI 宿主为每个子进程弹出控制台。

## 平台与界面

平台代码的第一道检查是各平台构建本身（Swift、Kotlin、C# 均把警告视为错误）。`bash scripts/check-token-units.sh` 用同一组样例检查 Mac 与 Windows 的 token 数量格式化与解析。Mac 的额度展示、来源和时区在开发包的 `controls` 入口检查。

[PR 原生消费者检查](../../.github/workflows/pr-native-consumers.yml)比较 PR 合并候选与目标提交。调度依据是构建回执的源码输入和各端验收入口的输入。单独修改 Mac 原生验收脚本会触发 Mac 验收，构建回执仍只记录产物输入。选中的平台从本次候选重新生成 Swift、Kotlin 或 C# 绑定，再编译实际应用。iOS 与 Android 使用纯控制端绑定，桌面本地运行时 crate 的内部变更只编译 Mac 与 Windows。共享 Cargo 清单、绑定配置、许可证模板和远控代码变更覆盖四端。Linux 门禁用实际目标及 feature 验证这条依赖边界，包含 Android 诊断配置与宿主绑定生成器。纯文档变更运行路径判断与结果汇总。汇总检查名为 `native consumers`，发布包签名和运行时、界面验收仍走各自入口。

Mac 的程序化检查只编入定义 `VELUNE_DEV_CHECKS` 的开发构建，由 `app/mac/Checks/` 中的分派表按生命周期阶段启动，日常构建不含这些入口。界面证据分为四种覆盖范围，记录时写明属于哪一种：离屏渲染只证明布局与绘制；本地控件调用证明模型与控件连接，不经过事件分发；系统键盘输入经过真实的事件与焦点链；AX 查询证明辅助功能树的结构与顺序。前一种不能代替后一种的结论。Apple 原生控件的系统明暗适配不另设完整验收矩阵，自绘 logo、固定色位图、阴影与边框则按所在背景核对可见性。

资源同步验证使用隔离 HOME 和实际安装的 Harness，确认 Claude Code、Codex、Pi 能识别写入的内容，不调用模型或读取真实配置。定时任务接管使用合成任务，不启用或运行真实任务；真实联调另按数据授权边界执行。界面检查使用隔离的应用实例或 [Mac 预览模式](platforms.md#mac-构建)；Mac 自动化的进程、焦点和前台操作约束见[平台 Agent 指引](../../app/mac/AGENTS.md)。

### Mac 读取恢复复验

用开发包运行仓库内的检查脚本，`--help` 列出入口，`--app` 可指定优化开发包。`background --dark` 检查后台任务的深色状态，`aggregated-list`、`pagination`、`archived` 分别核对搜索、分页和归档。冷打开用 `navigation`，跨进程窗口恢复用 `experience`，侧栏及工具栏布局用 `sidebar-toolbar`，提供商用量呈现用 `provider-analytics`。脚本用隔离副本与合成数据复验，结果可通过 `--output` 留存。视觉检查根据生成的截图判断。 [检查脚本](../../scripts/check-macos-composer.py) [Mac 进程与焦点约束](../../app/mac/AGENTS.md)
