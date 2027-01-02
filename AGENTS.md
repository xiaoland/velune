并行改动从本地 develop 建独立工作树，验收后串行集成。

只将适用于其他贡献者和电脑的项目规则提交到仓库。个人设备、主机、路径、工作习惯及授权保存在被忽略的 `AGENTS.local.md` 和 `.svc.env.local`。

遵守本地授权范围。保护真实数据、凭据、日常应用及现有会话。开发与验收使用获授权的隔离实例。

Mac 开发构建使用 dev1、dev2、dev3 固定签名槽位和 Apple Development 身份。槽位满时回收最久未使用的空闲槽位，被回收的工作树重建后可再次启动。数据与配对继续按工作树隔离。见 [Mac 实例与签名](docs/deployment/development.md#mac-实例与签名)。

[Mac](docs/development/mac-interfaces.md)、[iPad](docs/development/ipad-interfaces.md)、[Android](docs/development/android-interfaces.md) 和 [Rust](docs/development/rust-interfaces.md) 的接口实例按设计问题列出参考代码和回归检查。

优化界面可参考[界面评审方法](docs/design/interface-review.md)和[设置与详情](DESIGN.md#mac-设置与详情)。引入手势或收起按钮时，检查[不用鼠标怎样发现并完成同一操作](docs/design/interface-review.md#不用鼠标也能调整顺序)。

业务判断只写在 Rust 核心：分类、排序、合并、资格、失败原因、去重和跨端同步都由核心给出结论。客户端只负责显示、系统能力和转发操作。两个客户端需要同一条判断，或客户端开始解读错误码和回执时，把规则移进核心并删掉旧实现。改动客户端后运行 `python3 -B scripts/check-client-judgments.py`。

调整布局、焦点或事件分发时，按[单一事实来源](DESIGN.md#界面状态的单一事实来源)区分平台已经决定的状态与应用要保留的意图，在两者容易错开的操作顺序下做[界面状态验收](docs/development/validation.md#界面状态)。

回归测试要能指出它拦下的具体故障。删除只约束私有实现的检查。可参考[续跑中拒收附件](packages/application/src/local/restart_resume/tests.rs)和[排队回执](app/android/app/src/test/kotlin/app/velune/android/QueueActionsTest.kt)。

自有源码按职责拆分，单文件最多 800 行，Rust 函数从签名到结束最多 300 行。测试和夹具同样适用。安装 `ast-grep` 后运行 `python3 -B scripts/check-source-size.py`。

图标优先复用[平台控件和项目组件](DESIGN.md#图标对齐)，让图标定义主体范围，控件负责排版。引入新图形、改动对齐或尺寸规则时，在源头做[图标验收](docs/development/validation.md#图标对齐)。

直接运行 `cargo fmt`、`rustfmt`、客户端文案检查等轻量检查。Cargo 验证和 Android 构建支持按 [远端构建配置](docs/deployment/development.md#linux-远端构建) 调度。遵守当前主机的本地构建权限。

只给直接启动的本机重型构建加 `agent-build`。项目的 `svc run` 构建入口按主机资源自行准入，外层不要重复申请资源。共享构建锁仅用于与旧入口互操作。见[构建产物与缓存](docs/deployment/development.md#构建产物与缓存)。