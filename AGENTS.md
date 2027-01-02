用中文沟通。并行改动从本地 develop 建独立工作树，验收后串行集成。

遵守主检出 AGENTS.local.md 的授权范围。保护真实数据、凭据、日常应用和现有会话。除下述移动端真机外，只操作本任务的隔离实例。Mac 验收保留桌面焦点，只按所属窗口编号截图，日常重装由用户在应用外执行。

用户的 iPad 和手机始终[原位重装日常版](docs/deployment/development.md#移动端日常版重装)，保留数据和配对。用移动端「设备」里的开关选择开发版或日常版 Mac。不要另装预览包、用 Debug 包覆盖日常版或为了腾签名名额卸载其他应用。iPad 验收全程横向。

Mac 开发构建使用 dev1、dev2、dev3 固定签名槽位和 Apple Development 身份。槽位满时回收最久未使用的空闲槽位，被回收的工作树重建后可再次启动。数据与配对继续按工作树隔离。见 [Mac 实例与签名](docs/deployment/development.md#mac-实例与签名)。

[Mac](docs/development/mac-interfaces.md)、[iPad](docs/development/ipad-interfaces.md)、[Android](docs/development/android-interfaces.md) 和 [Rust](docs/development/rust-interfaces.md) 的接口实例按设计问题列出参考代码和回归检查。

优化界面可参考[界面评审方法](docs/design/interface-review.md)和[设置与详情](DESIGN.md#mac-设置与详情)。引入手势或收起按钮时，检查[不用鼠标怎样发现并完成同一操作](docs/design/interface-review.md#不用鼠标也能调整顺序)。

用 Artideck 对照方案时，分开页面、方案选择和外观参数，使用画板自带的控件。原型内只放产品本身的操作，交付前从画板入口验证能否选择和试用。

业务判断只写在 Rust 核心：分类、排序、合并、资格、失败原因、去重和跨端同步都由核心给出结论。客户端只负责显示、系统能力和转发操作。两个客户端需要同一条判断，或客户端开始解读错误码和回执时，把规则移进核心并删掉旧实现。改动客户端后运行 `python3 -B scripts/check-client-judgments.py`。

调整布局、焦点或事件分发时，按[单一事实来源](DESIGN.md#界面状态的单一事实来源)区分平台已经决定的状态与应用要保留的意图，在两者容易错开的操作顺序下做[界面状态验收](docs/development/validation.md#界面状态)。

回归测试要能指出它拦下的具体故障。删除只约束私有实现的检查。可参考[续跑中拒收附件](packages/application/src/local/restart_resume/tests.rs)和[排队回执](app/android/app/src/test/kotlin/app/velune/android/QueueActionsTest.kt)。

自有源码按职责拆分，单文件最多 800 行，Rust 函数从签名到结束最多 300 行。测试和夹具同样适用。安装 `ast-grep` 后运行 `python3 -B scripts/check-source-size.py`。

图标优先复用[平台控件和项目组件](DESIGN.md#图标对齐)，让图标定义主体范围，控件负责排版。引入新图形、改动对齐或尺寸规则时，在源头做[图标验收](docs/development/validation.md#图标对齐)。

直接运行 `cargo fmt`、`rustfmt`、`swiftc -frontend -parse` 和客户端文案检查。Cargo 的 `test`、`check`、`clippy` 用裸 Cargo 或 `scripts/admit cargo`。Cargo 验证和 Android 构建按工作树的 `VELUNE_REMOTE_BUILD_HOST` 有序列表选用空闲的远端主机。远端忙时排队，全部不可达时停止并等恢复。Agent 不得为免排队设 `VELUNE_REMOTE_BUILD_HOST=local`，只有必须在 macOS 上运行的测试可以这样补测。[禁止 agent 在本机构建](docs/deployment/development.md#禁止-agent-在本机构建)期间命令以 75 退出，不要绕过，把需要 Mac 的验证列为待验。[远端构建与缓存回收](docs/deployment/development.md#linux-远端构建)。

只给直接启动的本机重型构建加 `agent-build`。项目的 `svc run` 构建入口按主机资源自行准入，外层不要重复申请资源。共享构建锁仅用于与旧入口互操作。见[构建产物与缓存](docs/deployment/development.md#构建产物与缓存)。

`--user-priority` 只供用户手动发起日常版重装。Agent 不得使用该选项或借用带该选项的重装任务。

构建、测试和验收的临时数据放 WorkSSD：构建闸门已把 TMPDIR 指向 `/Volumes/WorkSSD/tmp/velune/<工作树>`，闸门外自建临时目录也放那里，只有 GUI helper 留在内置盘。
