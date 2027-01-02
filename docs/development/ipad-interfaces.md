# iPad 接口实例

从 [VeluneApp](../../app/ios/Sources/App/VeluneApp.swift) 看场景入口，从 [WorkspaceController](../../app/ios/Sources/Workspace/WorkspaceController.swift) 看用户操作。每个窗口有自己的 [WindowStore](../../app/ios/Sources/Workspace/WindowStore.swift)，多个窗口共用 [DeviceDirectory](../../app/ios/Sources/Devices/DeviceDirectory.swift)。

读接口时可以先问三个问题。操作会落到哪个对象？异步结果回来时，哪些状态可能已经改变？如果失败，用户还能找回什么？

| 设计问题 | 参考接口 | 回归场景 |
| --- | --- | --- |
| 为什么侧栏变宽后按钮间隔也变大？ | [ToolHeaderView](../../app/ios/Sources/Workspace/Docks/ToolHeaderView.swift) 的多余宽度先给会话名，没有会话名时给标题。图标按钮的[指针高亮](../../app/ios/Sources/Controls/WorkspaceIconHover.swift)和触控范围分别确定。 | [窄栏、宽栏和无法读取设备偏好时的菜单](../../app/ios/Sources/Debug/Checks/DockHeaderChecks.swift) |
| 同一菜单中图标怎样对齐？ | [ConversationMenus](../../app/ios/Sources/Sidebar/ConversationMenus.swift) 和 [SidebarFilters](../../app/ios/Sources/Sidebar/SidebarFilters.swift) 按系统菜单分组统一图标，纯选择组用系统 state。 | [菜单分组](../../app/ios/Sources/Debug/Checks/DockHeaderChecks.swift) |
| 输入区详情随内容变化时怎样调整高度？ | [ComposerDetails](../../app/ios/Sources/Conversation/Composer/ComposerDetails.swift) 根据 [WorkspacePanelList](../../app/ios/Sources/Workspace/Docks/WorkspacePanelList.swift) 的布局内容高度、导航栏和安全区域更新首选尺寸，在可用高度内滚动。会话保留按额度目标匹配的上次读数。 | 横向打开状态、额度和草稿，观察加载、展开、收起及超限滚动；关闭再打开额度面板。 |
| 草稿什么时候有可读的历史？ | [ConversationTarget.address](../../app/ios/Sources/Conversation/ConversationTarget.swift) 在草稿阶段为空。拿到原生地址后，[openTranscript](../../app/ios/Sources/Conversation/Transcript/TranscriptReads.swift) 按工作区或快捷操作选择读取方式。只有缺页才回退到完整读取。 | [拒绝错会话的响应，保留分页位置](../../app/ios/Sources/Debug/Checks/TranscriptChecks.swift) |
| 移动标签时，历史里的输入归谁？ | [WindowInputs.recordForMove](../../app/ios/Sources/Workspace/WindowInputs.swift) 区分当前会话、独占历史和共享历史。[TabHandoff](../../app/ios/Sources/Workspace/WindowRestoration.swift) 先保存目标窗口，再从来源窗口移除标签。 | [共享历史只带走阅读位置，原窗口仍有可编辑的正文](../../app/ios/Sources/Debug/Checks/WindowChecks.swift) |
| 发送后又输入相同文字，旧回执能清空它吗？ | [SubmittedInput](../../app/ios/Sources/Conversation/Composer/TurnSubmission.swift) 同时记录输入身份、编辑代次和内容。[ComposerInputSync](../../app/ios/Sources/Conversation/Composer/ComposerInputSync.swift) 分开处理内容修订和绑定修订。 | [发送中重新输入、恢复旧绑定、移除附件后的迟到回调](../../app/ios/Sources/Debug/Checks/ComposerChecks.swift) |
| 切换代理后，如何回到自动选择？ | [ComposerExecution](../../app/ios/Sources/Conversation/Composer/ComposerExecution.swift) 按运行时保存选择。界面读派生值，通过明确的选择和重置操作写入。 | [重置后没有手动选择标记，切换项目不沿用另一台主机的目录](../../app/ios/Sources/Debug/Checks/ComposerChecks.swift) |
| 为什么单独看额度行正常，放进列表却会崩溃？ | 旧版水平堆栈按首行基线对齐多行标题和读数，可能把 UIKit 请求的最大高度原样返回。[工作区列表](../../app/ios/Sources/Workspace/Docks/WorkspacePanelList.swift)现在用原生托管配置计算额度行高度，宽屏按组对齐周期、轨道与读数，窄栏把轨道移到下一行，辅助功能字号下读数独占一行。 | [额度预览](../../app/ios/Sources/Debug/ComposerQuotaPreview.swift)在加载列表前先测量有无模型说明、不同百分比和宽度的样本。确认测量通过后，再检查整页的列对齐和换行。 |
| 侧聊可以跟普通会话一样拖走吗？ | [SidebarSnapshot](../../app/ios/Sources/Sidebar/SidebarSnapshot.swift) 为侧聊生成可见行，只把普通会话放进批量选择和拖拽使用的行表。打开侧聊时再次核对父子关系。 | [侧聊不冒充父会话，重复发布无需重绘，重叠写入按会话结束](../../app/ios/Sources/Debug/Checks/SidebarChecks.swift) |
| 菜单打开后焦点变了，快捷键还会操作原窗口吗？ | [命令定义](../../app/ios/Sources/Workspace/Commands/KeyboardCommands.swift) 汇集菜单、标题、别名和快捷键。[action(for:)](../../app/ios/Sources/Workspace/Commands/CommandActions.swift) 把条件和动作写在同一分支，执行时按当前状态重新解析。输入区的 [ComposerBarView](../../app/ios/Sources/Conversation/Composer/ComposerBarView.swift) 在排队与插入均可用时提供发送按钮的系统长按菜单。 | [发送与插入的组合键、前进后退、窗口关闭能力变化](../../app/ios/Sources/Debug/Checks/CommandChecks.swift) |
| 工作过程和正式回答如何避免重复？ | [transcriptBlocks](../../app/ios/Sources/Conversation/Transcript/TranscriptBlocks.swift) 为 [渲染](../../app/ios/Sources/Conversation/Transcript/TranscriptRow.swift) 和 [搜索](../../app/ios/Sources/Conversation/Transcript/TranscriptFind.swift) 按核心提供的分段及正文范围显示同一条消息。 | [两段重组还原原文，延迟载荷不能覆盖更新](../../app/ios/Sources/Debug/Checks/TranscriptChecks.swift) |

## 放置和验证

- 在 [Sources](../../app/ios/Sources) 下按业务新增 Swift 文件，Xcode 同步目录会自动收录。仅用于调试的文件放在 [Debug](../../app/ios/Sources/Debug)，并用 `#if DEBUG` 包住。目录名本身不会排除编译。
- 横向用 `--preview-side-chat` 打开 UIKit 工作区。单独的 `--preview` 打开旧版 SwiftUI 工作区。见[额度与单栏导航](native-clients.md#检查-ipad-额度与-iphone-单栏导航)和[会话列表与标签栏](native-clients.md#检查-ipad-会话列表和标签栏)。
- [验收步骤](../../app/ios/Sources/Debug/Acceptance/Acceptance.swift) 集中声明设备范围，再分派到不同操作。涉及远程设备、系统菜单和实体键盘时，按[真机验收](validation.md#ipad-与-iphone-真机验收)核对实际结果。

## 问题记录的生命周期

[ProblemStore](../../app/ios/Sources/Settings/ProblemStore.swift) 是进程内共享的界面投影。所有窗口与旧版 SwiftUI 设置共用 iPad scope，从 [Rust 问题入口](rust-interfaces.md#问题记录的生命周期) 读取记录 ID、发生次数、首末时间、结束状态与恢复选项。后台串行 worker 获取尝试、提交事件并读取快照；主线程按已提交 revision 安装，记录相同时保持原有界面状态。关闭使用选择时所见记录 ID 与尝试水位。

问题事件使用两条提交路径。

- 异步请求、后台任务、可能跨越其他操作的工作在真正开始前通过 `await ProblemStore.begin()` 取得 `ProblemWork`。失败回执和重放携带原尝试，已知成功提交相同活动的恢复。
- 主线程上不挂起的短同步操作（窗口恢复解码、窗口状态编码和 UserDefaults 保存）结束后立即调用 `finishSynchronous`。调用直接向串行日志队列提交一个分配水位及应用事件的工作项，主线程继续执行，入队顺序就是同步操作结算顺序。稳定活动键的成功由核心归约为恢复；没有未结活动时快照 revision 不变、无问题事件写入及界面刷新。核心预留水位号段的持久化仍由后台负责。跨 await 或后台调度的操作使用开始前取号路径。

会话操作的异步意图传递同一尝试，内部已处理的失败不再向外层重复报告。活动身份使用设备、会话、草稿、提交编号等业务键。整理、重命名和删除的回执按操作与会话或分段身份传递结构化失败及已确认的成功事实。真实完整列表读取调用 `reconcileConfigurationProblems`，分页、缓存及写操作附带的投影只用于显示。宿主会话状态通过 `Observed` 传递宿主游标以及读取水位。当场可修改的校验失败仍在原操作界面提示。

问题页由 [DeviceProblemsViewController](../../app/ios/Sources/Settings/DeviceProblemsViewController.swift) 与 [Problems](../../app/ios/Sources/Settings/Problems.swift) 消费同一个共享投影。Journal 写入失败在问题页呈现，避免递归上报。[ProblemJournalChecks](../../app/ios/Sources/Debug/Checks/ProblemJournalChecks.swift) 使用隔离目录核对重复回放、两次失败、成功恢复、陈旧关闭、关闭重放、两窗口一致、启动迟到结果、重新打开日志，以及同步结算顺序与健康成功的 revision 不变。
