# Mac 接口实例

评审时先看调用点和类型声明。读者能说出操作会影响谁、何时生效、失败后还保留什么吗？下面每个例子都有一个容易写错的场景，可以从对应的检查读起。

## 控件、布局与焦点

| 设计问题 | 参考接口 | 回归场景 |
| --- | --- | --- |
| 侧栏操作如何和类别列对齐？ | [ToolSidebar.action](../../app/mac/Tools/ToolSidebar.swift) 复用整行按钮与列表符号列。标题决定首行基线，符号不改变文字缩进。 | [在浅色、深色下测量 1× 和 2× 图标与字身的实际笔画](../../app/mac/Checks/SidebarSymbolChecks.swift) |
| Markdown 表格边框归谁绘制？ | [表格渲染](../../app/mac/TranscriptRendering/MarkdownRendering.swift) 不使用 AppKit 边框合并。每个单元格只画右边和下边，首列补左边、首行补上边；分隔线、引用和列表块可以安全相邻。 | [相邻块真实绘制到位图并测量 0.5 pt 细线](../../app/mac/Checks/TranscriptMarkdownTableChecks.swift) |
| 哪些尺寸交给 AppKit？ | [消息文档](../../app/mac/Conversation/TranscriptTableController.swift)随视口自动调宽，[虚拟列表](../../app/mac/Conversation/TranscriptTableLayout.swift)按行高设置文档高度。[分屏](../../app/mac/Workspace/PaneSplitView.swift)在缩窗时保留用户比例，拖动范围包含分隔线的实际位置。 | [等高更新后切回同宽标签](../../app/mac/Checks/TranscriptTableChecks.swift)，[缩窗、重新定位分隔线、放大](../../app/mac/Checks/ShellMotionChecks.swift) |
| 编辑器如何显示提交受阻的原因？ | [ComposerEditingTarget](../../app/mac/Composer/ComposerContext.swift)保留提交判断及编辑面板已显示的提示。[排队编辑](../../app/mac/Conversation/QueuedMessageEditorController.swift)用必需约束把提示底部留白计入适配高度。 | [排队编辑提示只出现一次且距底边至少 12 点](../../app/mac/Checks/QueuedMessageEditorChecks.swift)，[普通消息的 Sheet 和浮动编辑器](../../app/mac/Checks/MessageEditorVisualChecks.swift) |
| 操作反馈如何占用按钮原有空间？ | [ActionFeedbackSlot](../../app/mac/Tools/ActionFeedbackSlot.swift)在反馈期间停止绘制文字按钮的标题，保留原生标题测量及辅助功能名称。[设置按钮](../../app/mac/Settings/Controls/SettingsTitleCells.swift)复用同一绘制逻辑。 | [进行中、完成、禁用、重建及改标题时检查标题绘制](../../app/mac/Checks/ActionFeedbackButtonChecks.swift) |
| 拖动、右键和键盘如何始终操作同一项？ | [路由列表](../../app/mac/Settings/Routes/RouteMemberTable.swift)只让手柄发起拖动。菜单、权重草稿和辅助操作都记住模型，表格负责选择和显示落点。 | [右键后改选另一行、连续移到末尾再删除](../../app/mac/Checks/RouteReorderChecks.swift)，[跨行编辑与滚动条出现后的列对齐](../../app/mac/Checks/RouteEditorChecks.swift) |
| 取消删除后，关联对象的编辑窗归谁管理？ | [删除提示](../../app/mac/Tools/RemovalReviewPanel.swift)只记录本次影响。[关联编辑窗](../../app/mac/Tools/RelatedEditorWindows.swift)按节点、对象类型和记录键复用窗口，模型路由还区分网关。各窗口独立保存。 | [编辑路由后取消移除，保存前新增引用](../../app/mac/Checks/RelatedRouteChecks.swift)，[同名规则跨节点改绑，关闭原提示后重开](../../app/mac/Checks/RelatedRuleChecks.swift) |
| 面板盖住另一个会话时，谁接收点击？ | 浮在内容上方的临时界面一律用 NSPopover 或子窗口。[ChildPanel](../../app/mac/Tools/ChildPanel.swift) 共用父窗附着、位置更新与移除，命令面板让 AppKit 决定窗口间遮挡。[工作区](../../app/mac/WorkspacePointerRouting.swift) 在父窗收到点击时关闭命令面板，并继续按命中视图选择会话或窗格。拖动目标、插入标线、焦点轮廓和常驻的小块导航或查找控件仍属于内容布局。 | [独立子窗、父窗缩放和移动、分栏宽度、面板内外点击](../../app/mac/Checks/CommandPaletteChecks.swift)，[右键和中键保持原草稿](../../app/mac/Checks/WorkspaceNavigationChecks.swift) |
| 面板出现、关闭或滚动时，谁处于悬停状态？ | [HoverTracking](../../app/mac/HoverTracking.swift) 统一管理自定义悬停监听区及滚动后的离开检查，复用前清除旧状态。临时面板的遮挡由 AppKit 窗口层级负责，HoverTracking 不负责遮挡。 | [滚动时悬停行离开原位置即清除](../../app/mac/Checks/TranscriptToolGroupChecks.swift)，客户端判断静态检查 |
| 刚刚用键盘换了位置，查找交给谁？ | [当前窗口](../../app/mac/KeyboardRouting.swift)把字段编辑器还原到正在编辑的控件。[查找](../../app/mac/Workspace.swift)沿响应者链判断列表归属。 | [停靠和独立列表、正文、搜索框之间交替导航](../../app/mac/Checks/ConversationListRevealChecks.swift) |
| 临时面板关闭后谁接收下一次按键？ | [命令面板](../../app/mac/Workspace/WorkspacePalettePresenter.swift) 打开前记录原控件，[窗口模型](../../app/mac/Workspace.swift) 保留命令目标标签页和编辑器；键盘子窗成为 key 时，[菜单路由](../../app/mac/WorkspaceWindows.swift) 仍使用其父窗。Esc、再次按快捷键、执行命令统一关闭并交还焦点，外点和失去 key 直接结束面板，让用户正在操作的控件接收焦点；移除子窗口后才执行后续操作。[消息查找栏](../../app/mac/Conversation/TranscriptFindBar.swift) 保留自身关闭后的恢复规则。 | [执行转到消息、取消二级面板、失去 key 和父窗关闭](../../app/mac/Checks/CommandPaletteChecks.swift)，[多窗与原生菜单命令目标](../../app/mac/Checks/AppKitBootstrapChecks.swift) |
| 如何避免工具移动后，菜单勾选和实际布局不同步？ | [工作区](../../app/mac/Workspace.swift)通过 `tools` 修改布局，通过 `toolLayouts` 发布同一份值。[停靠区](../../app/mac/Workspace/DockAreaViewController.swift)只订阅本区的工具及权重。[位置菜单](../../app/mac/Workspace/WorkspaceToolCommands.swift)共用选项和操作。 | [从独立窗口切回内建大纲、在编辑区模式下恢复输入区](../../app/mac/Checks/ShellMotionChecks.swift) |
| 工具栏按钮被移除或挤入溢出区时，浮层还能出现吗？ | [工具栏](../../app/mac/Workspace/WorkspaceToolbar.swift)从实际可见的按钮定位浮层，按钮不可用时可锚定到[当前窗格](../../app/mac/PaneGrid.swift)。 | [自定工具栏后检查浮层锚点](../../app/mac/Checks/AppKitBootstrapChecks.swift) |

## 会话身份与恢复

| 设计问题 | 参考接口 | 回归场景 |
| --- | --- | --- |
| 会话 ID 在哪里唯一？ | [ConversationAddress](../../app/mac/Workspace/ConversationAddress.swift) 把设备和会话一起交给导航入口。 | [两台设备有同名会话，通知只能打开目标设备的标签](../../app/mac/Checks/NotificationNavigationChecks.swift) |
| 什么情况下能恢复最近的工作区？ | [WindowLaunch](../../app/mac/Workspace/WindowLaunch.swift) 区分恢复工作区、指定目标开窗和系统重开。只有第一种能在本窗口缺少有效布局时查找最近的恢复点。 | [重开窗口不能借用其他窗口的布局](../../app/mac/Checks/WorkspaceContinuityChecks.swift)，[恢复后定位通知，归档时不保存这次聚焦动作](../../app/mac/Checks/NotificationNavigationChecks.swift) |
| 菜单显示能恢复，就一定有可开的标签吗？ | [ClosedTabs](../../app/mac/Workspace/WindowTabHistory.swift) 让菜单判断和实际重开共用同一个设备查找规则。重开时再核对一次，跳过消失的目标。 | [重开后保留标签身份、原索引和窗格位置](../../app/mac/Checks/WorkspaceNavigationChecks.swift) |
| 合并列表后向谁请求下一页？ | [Section.Contents](../../app/mac/SessionList/AggregatedSections.swift) 区分设备、项目和状态分组。状态分组保留每个来源的分页信息。 | [跨设备项目合并后每个来源组只显示一个加载更多入口](../../app/mac/Checks/AggregatedListChecks.swift) |
| 后台标签什么时候加载？ | [ConversationTab](../../app/mac/Conversation/ConversationTabModel.swift) 用同一个 [启动目标](../../app/mac/ConversationStore.swift) 登记会话身份，首次激活时再打开。 | [首列表还未返回，已知会话可定位并单独打开，空白草稿等待配置](../../app/mac/Checks/WorkspaceContinuityChecks.swift) |
| 打开子会话需要先扫列表吗？ | [openTranscript](../../app/mac/Transport/ConversationReads.swift) 按会话直达。[Rust 读取请求](../../packages/agent-runtime/src/history.rs) 区分浏览、打开转录和准备提交，打开时可以在同一进程内读完只读子会话。 | [旧格式子会话只启动一次读取进程](../../app/mac/Checks/ConversationRequestChecks.swift)，[分页格式的子会话和普通会话分别保留正确的读取方式](../../packages/agent-runtime/src/native/codex_history/tests.rs) |
| 消息大纲在哪里读取更早的用户消息？ | [OutlineController](../../app/mac/Tools/Outline/OutlineController.swift) 在停靠、工具栏和消息区浮层共用 [OutlineListView](../../app/mac/Tools/Outline/OutlineListView.swift)。列表读取 TranscriptModel.userRows，分页的单一来源是 [ConversationStore.olderHistory 和 loadOlderHistory](../../app/mac/Conversation/Store/ConversationHistory.swift)。仅可见大纲在顶部附近自动读取；更新前末项可见时跟随新末项，其余位置通过消息 ID 和像素偏移保留。弹出大纲只显示列表，单击或回车跳转；停靠大纲在历史完整时显示总数。 | [大纲空页、继续翻页、重试、过期刷新、末项跟随与保留位置](../../app/mac/Checks/OutlineNavigationChecks.swift)，[弹出大纲的回车和停靠总数](../../app/mac/Checks/Wave3AToolChecks.swift)，[正文分页锚点](../../app/mac/Checks/TranscriptTableChecks.swift) |
| 如何从消息列表底部回看上一条消息？ | [TranscriptNavigation](../../app/mac/Conversation/TranscriptNavigation.swift) 根据主会话活动、实际视口和悬停或键盘焦点确定按钮。上一条消息跳转复用正文分页及行布局，停止自动跟随。 | [按钮状态组合、跳过工具行、跨页跳转及新输出](../../app/mac/Checks/OutlineNavigationChecks.swift) |
| 正文、提纲和搜索的顺序由谁决定？ | [TranscriptSource](../../app/mac/TranscriptModel/TranscriptSource.swift) 提供同一版消息和展示身份。[TranscriptModel](../../app/mac/TranscriptModel/TranscriptModel.swift) 按用途生成条目，只有模块内部能更新[消息行](../../app/mac/TranscriptModel/TranscriptRow.swift)。 | [编辑权限改变时保留行身份，重复投递相同快照不触发布局](../../app/mac/Checks/TranscriptDisplayChecks.swift)，[原生列表遵守消息顺序](../../app/mac/Checks/TranscriptTableChecks.swift) |

## 提交、回执与历史编辑

| 设计问题 | 参考接口 | 回归场景 |
| --- | --- | --- |
| 两种 ID 都是字符串，怎么避免传反？ | [ExecutionCatalog](../../app/mac/ExecutionCatalog.swift) 用 `AgentID` 查 `EnvironmentID`，由目录解释运行位置。 | [远端设备的本地环境对这台 Mac 仍是远端](../../app/mac/Checks/ExecutionPickerChecks.swift) |
| 请求没能入队，界面还会收到结果吗？ | [DeviceStore.runRequest](../../app/mac/Device/DeviceOperations.swift) 给等待中的调用方一次 `Result`，在回调前结清本次计数。[登录面板](../../app/mac/Settings/Agents/CohubAuthController.swift) 只接收当前操作的结果。 | [预览、断连、退出和两个重叠请求](../../app/mac/Checks/DeviceStoreChecks.swift) |
| 菜单和输入框如何判断能否发送？ | [ComposerContext.submission(for:)](../../app/mac/Composer/ComposerDelivery.swift) 区分当前草稿、菜单和执行命令后保留的附件。[ComposerSubmission](../../app/mac/ComposerSubmission.swift) 按阶段决定可用操作。 | [组字、排队和空输入](../../app/mac/Checks/ComposerControlsChecks.swift)，[执行命令后附件仍在](../../app/mac/Checks/DeviceStoreChecks.swift) |
| 发送请求获准后，能清空草稿吗？ | [MessageSubmission](../../app/mac/Conversation/MessageSubmission.swift) 用 `Admission` 表示能否开始，用 `Outcome` 表示实际投递结果。 | [调用已返回，投递仍待确认](../../app/mac/Checks/ContinuationPreparationChecks.swift) |
| 旧回执能结束新发送吗？ | [PendingDelivery](../../app/mac/Conversation/Store/ConversationSubmission.swift) 把发送和取消句柄放在一起。[finishDelivery](../../app/mac/ConversationStore.swift) 按对象身份结清状态。 | [上一条排队请求结束后，停止按钮仍然取消当前发送](../../app/mac/Checks/ConversationAdmissionChecks.swift) |
| 标签关闭后，谁还要收到结果？ | [ConversationRequests](../../app/mac/Conversation/Store/ConversationRequests.swift) 的队列把已接纳请求的回执交给操作本身。应用结果和展示错误前，再确认视图仍在且会话未切换。 | [先释放标签的最后一个持有者，回执仍到达一次，旧视图不会更新](../../app/mac/Checks/ConversationStoreChecks.swift) |
| 迟到的回执还能修改哪份输入？ | [ComposerModel.CapturedDraft](../../app/mac/Composer/ComposerModel.swift) 绑定输入框、正文、附件和版本。[续聊](../../app/mac/Conversation/ContinuationPreparationSession.swift) 和 [直接发送](../../app/mac/Composer/ComposerDelivery.swift) 共用清空规则。 | [重新输入相同文字不能被清掉，主动清空后也不能被旧回执填回](../../app/mac/Checks/ConversationAdmissionChecks.swift) |
| 重试续聊会消耗当前输入框的草稿吗？ | [ContinuationPreparationSession.Input](../../app/mac/Conversation/ContinuationPreparationSession.swift) 只有新发送会捕获草稿。重试使用原队列项 ID，[Transport](../../app/mac/Transport/Handoff.swift) 根据同一份计划选择入队或重试。 | [换标签重试时复用原队列项，保留新草稿](../../app/mac/Checks/ContinuationPreparationChecks.swift) |
| 刷新请求重叠时，谁决定下一步？ | [ComposerTargetPreparation](../../app/mac/ComposerTargetPreparation.swift) 合并刷新，用请求 ID 识别过期回执。只有同一份选择需要等待失败重试。 | [上次请求的迟到回执不能结束本次请求](../../app/mac/Checks/ComposerTargetChecks.swift)，[旧注册失败后可立即改选新代理](../../app/mac/Checks/CohubUIChecks.swift) |
| 一次确认允许覆盖什么？ | [MessageEditHistory](../../app/mac/Conversation/MessageEdit.swift) 把确认绑定到历史版本和继续方式。[编辑器](../../app/mac/Conversation/MessageEditingSession.swift) 根据决定提示或提交。 | [从新建切到替换](../../app/mac/Checks/MessageEditorVisualChecks.swift)或[历史再次变化](../../app/mac/Checks/MessageEditingChecks.swift)都要重新确认 |
| 替换旧消息时，谁负责停止正在生成的轮次？ | [MessageEdit.Submission](../../app/mac/Conversation/MessageEdit.swift) 把原消息、确认过的版本、草稿和执行选择交给同一次请求。[Rust 编辑流程](../../packages/application/src/local/editing/in_place.rs) 在中断前核对历史，等轮次结束后才允许回退或重建。 | [Mac 从旧页发起带附件的替换](../../app/mac/Checks/HistoryWindowChecks.swift)，[中断已受理时仍需等待，子任务未结束时保留历史和草稿](../../packages/application/tests/runtime_contract/history.rs) |
| 编辑消息时如何退出？ | [MessageEditingSession](../../app/mac/Conversation/MessageEditingSession.swift) 比较原消息与编辑副本，[TerminationCoordinator](../../app/mac/TerminationCoordinator.swift) 复用未保存修改的退出确认。消息编辑 Sheet 关闭 `preventsApplicationTerminationWhenModal`，菜单、Dock 和外部退出请求都走同一流程，副本保留到退出完成。 | [修改和还原消息后检查退出影响](../../app/mac/Checks/AppKitBootstrapChecks.swift) |

## 设置、查询与命令

| 设计问题 | 参考接口 | 回归场景 |
| --- | --- | --- |
| 列表多一行来源后，右边的值跟谁对齐？ | [ListValueRow](../../app/mac/Tools/ToolControls.swift) 让右侧值与整列内容居中。[模型行](../../app/mac/Settings/Providers/ProviderSettingsLayout.swift) 通过 [SettingsLink](../../app/mac/Settings/Controls/SettingsRowControls.swift) 添加导航箭头。 | [检查整行以及值与箭头的实际笔画](../../app/mac/Checks/SettingsRowGeometryChecks.swift)，[窄栏长标题不能挤掉右侧状态](../../app/mac/Checks/Wave3AToolChecks.swift)。 |
| 保存时哪些数据必须来自同一版本？ | [QueuedMessageReplacement](../../app/mac/Conversation/QueuedMessageEditingSession.swift) 把队列版本和保留的附件索引一起交给保存入口。 | [另一处修改了队列项，旧编辑器保留草稿并停止提交](../../app/mac/Checks/QueuedMessageEditorChecks.swift) |
| 关联工作区时可以同时选已有目录和新建吗？ | [表单](../../app/mac/Settings/Environments/WorkspaceProjectionAttachmentController.swift) 从同一份请求推导按钮状态和提交参数。[Rust 绑定](../../packages/bindings/src/workspaces.rs) 用枚举表达互斥来源，在组装通信命令时才展开字段。 | [已有工作区、新建、审批和重新关联](../../app/mac/Checks/RuntimeWorkspaceChecks.swift) |
| 读取出错，还能看到上次的记录吗？ | [RecoveryStatus](../../app/mac/Tools/Problems/ProblemsModel.swift) 按设备保存恢复记录和本次读取的错误，成功后一起更新。 | [失败后记录仍可见，下一次成功会清掉错误](../../app/mac/Checks/BackgroundTaskChecks.swift) |
| 分析页的两个查询会互相覆盖吗？ | [LatestAnalyticsRead](../../app/mac/Analytics/AnalyticsStore.swift) 每次只接收最后发起的查询结果。[用量页](../../app/mac/Analytics/Usage/UsageViewController.swift) 独立跟踪排名和补充信息，切换筛选时让旧请求失效。 | [新查询失败后，旧查询的成功回执不能恢复旧筛选结果](../../app/mac/Checks/ProviderAnalyticsChecks.swift) |
| 目录、详情和保存回执交错时，哪个结果可以安装？ | [LatestRead](../../app/mac/LatestRead.swift) 统一撤销旧读取的安装资格。[资源库](../../app/mac/Tools/ResourceLibrary/ResourceCatalogModel.swift) 按节点和资源分别跟踪详情读取、失败及目录观察；选中项缺少草稿时，在新的目录观察后重新读取，失败后主动补读一次目录，持续失败等待新观察或显式重试。手动选中目录行撤销之前等待中的代理跳转。[代理目录](../../app/mac/DeviceStore.swift) 确认写入后撤销旧目录回执，普通刷新与环境的写后刷新共用读取入口，保存代理在同一请求内写入并读回目录，操作结束后一次安装，避免界面停在「保存中」；[项目目录](../../app/mac/Tools/ProjectEditor/ProjectLibraryController.swift) 还以核心递增的 revision 接收读取、写入和冲突恢复快照。 | [资源详情首读失败、重复打开、撤销旧读取、跨设备选中及范围表单](../../app/mac/Checks/NetworkResourceChecks.swift)，[确认代理写入后忽略旧目录](../../app/mac/Checks/NetworkEnvironmentChecks.swift)，[迟到项目快照和冲突草稿](../../app/mac/Checks/ProjectLibraryChecks.swift) |
| 新命令的菜单、默认按键和搜索词写在哪里？ | [ShortcutCommand.definition](../../app/mac/KeyboardCommands.swift) 把同一命令的描述放在一个分支里。[用户设置](../../app/mac/KeyboardShortcuts.swift) 只管理自定义绑定和冲突。 | [菜单和命令面板使用相同的绑定](../../app/mac/Checks/AppKitBootstrapChecks.swift) |

## 问题记录的生命周期

[DeviceProblemLog 与 MacProblemJournal](../../app/mac/DeviceProblemLog.swift) 通过 [Rust 问题入口](rust-interfaces.md#问题记录的生命周期) 安装已提交的 `ProblemSnapshot`。同一 state directory 的本机、远端和多个窗口共用一个 journal，设备按 `activity.peerId` 选择自己的记录。AppKit 使用核心记录 ID 选择行、复用详情窗与复制诊断。发生次数、首次和末次发生时间、结束状态，以及关闭时所见的 attempt 均来自该记录。

- 异步请求及后台工作在实际开始前通过 `ProblemWork.run`、`begin` 或挂起调用 `beginAsync` 取得 core attempt，回执携带相同值回到主线程。退出影响观察在注册等待前异步取号，等候取消后不处理陈旧回执。异步结算（例如发送回执查询）保留最初的尝试。明确的可重试读取按设备和业务目标定义活动，同一请求的多次回执不产生新的失败次数。外层请求已负责失败时，内层只交付 UI 状态。
- 主线程不挂起的短同步操作（启动初始化、偏好配置读取与保存、窗口恢复读取、粘贴图片保存、代理新会话策略读取）结束后使用 `DeviceProblemLog.recordSynchronousProblem`。该入口直接把水位分配与失败事件作为一个工作项提交给同一 scope 的串行 journal。已有一次性诊断没有确定的成功恢复身份，成功无需向 journal 提交事件；具有稳定恢复键的同步操作可以在同一个工作项结算恢复，原则见 [iPad 接口](ipad-interfaces.md#问题记录的生命周期)。异步工作仍使用开始前的水位。
- 窗口恢复文件由自身串行队列维护读写顺序，读取收集的失败在返回主线程后立即入队。此前已排队的后台保存属于异步工作，读取或显式 flush 可能等待其完成（包括其开始前的分配），这是保留读写顺序所需的依赖。该队列的直接文件操作与问题 journal 分开。
- 实际会话列表读取调用 `reconcileConfigurationProblems`，缓存、预览、分页与管理回执只应用投影。会话观察携带宿主 cursor，并使用实际读取开始时的 attempt。压缩业务工作由后续 7c 接入宿主结算；现有客户端观察暂时携带 work ID。
- 日志的读取、尝试分配及事件提交都在 worker 上进行。主线程只安装更大的 revision，相同记录不刷新视图。打开问题页时可显式读取新诊断。无法读取或提交日志时在现有问题页显示存储错误。
- [问题详情](../../app/mac/Tools/Problems/ProblemDetailController.swift) 将多行诊断作为主要可滚动内容，首次与末次时间和次数共用一行。本机设备名、类别、代码和阶段不占常驻行，完整数据仍在复制诊断中。窗口检查覆盖默认与最小尺寸的诊断空间。见 [AgentRuntimeEnvironmentChecks](../../app/mac/Checks/AgentRuntimeEnvironmentChecks.swift)。
- [关闭应用](../../app/mac/DeviceStore.swift) 时，在关闭 telemetry writer 前排空已接纳的问题日志写入。[TelemetryShutdownChecks](../../app/mac/Checks/TelemetryShutdownChecks.swift) 在原 owner 关闭后用新 owner 读取同一存储，验证恢复与清除确已落盘。
- 可当场纠正的校验使用 `presentOperationNotice`，按原调用方式显示独立详情或在问题页显示暂存提示。提示无需持久生命周期，也不增加核心未恢复问题数。

回归使用 [ProblemJournalChecks](../../app/mac/Checks/ProblemJournalChecks.swift)（`scripts/check-macos-composer.py problem-journal`），覆盖同尝试重放、同因重试、恢复、关闭后重放、两个窗口、迟到的启动读取和同步失败结算顺序。
