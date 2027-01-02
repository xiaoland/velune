#if VELUNE_DEV_CHECKS
import AppKit
import VeluneBindings

@MainActor private final class BackgroundCheckWindow: NSWindow {
    override var canBecomeKey: Bool { false }
    override var canBecomeMain: Bool { false }
    private func refuse() -> Never { fatalError("Background content check must not show a window") }
    override func makeKey() { refuse() }
    override func makeMain() { refuse() }
    override func orderFront(_ sender: Any?) { refuse() }
    override func makeKeyAndOrderFront(_ sender: Any?) { refuse() }
    override func orderFrontRegardless() { refuse() }
    override func order(_ place: NSWindow.OrderingMode, relativeTo otherWin: Int) { if place != .out { refuse() }; super.order(place, relativeTo: otherWin) }
}

@MainActor func backgroundTaskChecks() -> Never {
    NSApplication.shared.setActivationPolicy(.prohibited)
    guard let directory = ProcessInfo.processInfo.environment["VELUNE_CHECK_OUTPUT"], directory.hasPrefix("/tmp/") else { exit(2) }
    let output = URL(fileURLWithPath: directory, isDirectory: true)
    try! FileManager.default.createDirectory(at: output, withIntermediateDirectories: true)
    let front = NSWorkspace.shared.frontmostApplication?.processIdentifier
    let dark = CommandLine.arguments.contains("--background-check-dark")
    NSApp.appearance = NSAppearance(named: dark ? .darkAqua : .aqua)
    func safe() {
        precondition(!NSApp.isActive && NSApp.activationPolicy() == .prohibited && NSWorkspace.shared.frontmostApplication?.processIdentifier == front)
        precondition(NSApp.windows.allSatisfy { !$0.isVisible && !$0.isKeyWindow && !$0.isMainWindow })
    }
    var states: [String] = []
    func render(_ name: String, _ controller: NSViewController) {
        renderNative(name, controller.view)
    }
    func renderNative(_ name: String, _ host: NSView) {
        host.frame = NSRect(x: 0, y: 0, width: 360, height: 400)
        let window = BackgroundCheckWindow(contentRect: host.frame, styleMask: [.borderless], backing: .buffered, defer: true)
        window.isReleasedWhenClosed = false; window.isRestorable = false
        let canvas = EnvironmentSurface(frame: host.frame)
        window.contentView = canvas
        canvas.fill(with: host)
        window.setContentSize(NSSize(width: 360, height: 400))
        host.layoutSubtreeIfNeeded(); RunLoop.main.run(until: Date().addingTimeInterval(0.08)); host.layoutSubtreeIfNeeded(); safe()
        let bitmap = canvas.bitmapImageRepForCachingDisplay(in: canvas.bounds)!
        canvas.cacheDisplay(in: canvas.bounds, to: bitmap)
        try! bitmap.representation(using: .png, properties: [:])!.write(to: output.appendingPathComponent("background-\(name)-\(dark ? "dark" : "light").png"))
        if name == "states" || name == "expanded" {
            guard let disclosure = nativeCheckViews(host).compactMap({ $0 as? DisclosureRow }).first(where: { !$0.isHiddenOrHasHiddenAncestor })
            else { preconditionFailure("多个已结束的任务应有折叠标题行") }
            SettingsRedesignCheck.capture(window, to: output, as: "background-disclosure-" + (name == "states" ? "collapsed" : "expanded"))
            if name == "states" {
                disclosure.setHoveredForCheck(true)
                SettingsRedesignCheck.capture(window, to: output, as: "background-disclosure-hover")
                disclosure.setHoveredForCheck(false)
                precondition(window.makeFirstResponder(disclosure) && window.firstResponder === disclosure)
                SettingsRedesignCheck.capture(window, to: output, as: "background-disclosure-focus")
            }
        }
        states.append(name); window.contentView = nil; window.close(); safe()
    }
    let store = ConversationStore(device: DeviceStore.preview())
    let reset = BackgroundTasksModel(); reset.loading = true; reset.reset(store)
    precondition(!reset.loading && reset.tasks.isEmpty && reset.live == nil && reset.issue == nil, "切换会话必须清除上一会话的观察状态")
    render("agents-empty", LinkedAgentsController(store: store, open: { _, _ in }))
    var workingReadFailed = false, diffReadFailed = false
    store.readWorkingChanges { if case .failure = $0 { workingReadFailed = true } }
    store.readFileDiff(path: "synthetic.txt") { if case .failure = $0 { diffReadFailed = true } }
    precondition(workingReadFailed && diffReadFailed, "无连接时变更读取也必须结束并返回可重试的失败")
    let changes = ChangeReviewController(store: store)
    let view = changes.view
    func descendants(_ view: NSView) -> [NSView] { [view] + view.subviews.flatMap(descendants) }
    guard let retry = descendants(view).compactMap({ $0 as? NSButton }).first(where: { $0.title == "重试" }) else {
        preconditionFailure("原生变更检查应在读取失败后提供重试")
    }
    retry.performClick(nil)
    precondition(descendants(view).compactMap { $0 as? ReadFailureView }.contains { $0.retryEnabled })
    renderNative("working-changes-unavailable", view)
    var recovery = MergedProblemsModel.RecoveryStatus()
    let lost = DetachedRecoveryProblem(recoveryId: "lost", conversationId: "test", runtimeId: "local", detail: "offline")
    recovery.finish(.success([lost]))
    recovery.refreshing = true
    recovery.finish(.failure(TransportError.unavailable))
    precondition(!recovery.refreshing && recovery.entries == [lost] && recovery.unresolvedCount == 2,
                 "刷新失败时仍可查看上次的恢复记录和本次读取错误")
    recovery.finish(.success([]))
    precondition(recovery.unresolvedCount == 0 && recovery.failure == nil)
    let catalog = ResourceCatalog(summaries: [.init(id: "a", name: "A", kind: .skills)],
                                  syncObservations: [.init(templateId: "a", runtimeId: "r", generation: 1, version: 1,
                                                           lastGood: .init(state: .missing(paths: ["skill.md"]), observedAtMs: 100), failure: nil)])
    precondition(catalog.attentionCount(.skills) == 1 && catalog.state("a", "other") == nil)
    let library = ResourceLibraryModel(transport: nil)
    library.reload(manual: true)
    precondition(library.readFailure != nil && library.failure == nil, "资源清单的读取错误必须独立于编辑错误")
    for state in ["empty", "loading", "offline", "unknown", "elsewhere"] {
        let model = BackgroundTasksModel()
        model.loading = state == "loading"
        if state == "empty" { model.apply(BackgroundTaskList(tasks: [], live: true, issue: nil)) }
        if state == "offline" {
            model.apply(BackgroundTaskList(tasks: [], live: false, issue: nil))
            precondition(model.live == false && model.issue == nil, "未连接宿主是正常状态")
        }
        if state == "unknown" {
            model.apply(BackgroundTaskList(tasks: [], live: false, issue: "运行时查询失败。"))
        }
        if state == "elsewhere" {
            model.apply(BackgroundTaskList(tasks: [], live: false, issue: nil, managedElsewhere: true))
        }
        let controller = BackgroundTaskListController(model: model, open: { _, _ in })
        render(state, controller)
        if state == "elsewhere" {
            let views = descendants(controller.view).filter { !$0.isHiddenOrHasHiddenAncestor }
            precondition(!views.contains { $0 is ReadFailureView })
            precondition(views.compactMap { $0 as? NSTextField }.contains {
                $0.stringValue == L10n.text("此会话正在其他位置运行，后台任务由那里管理。")
            })
        }
    }
    var old = ToolWindowLayout()
    old[.agents].place = .window; old[.agents].pinned = true
    old[.agents].windowFrame = ToolFrame(NSRect(x: 12, y: 24, width: 350, height: 500), attachedTo: nil)
    var restored = try! JSONDecoder().decode(ToolWindowLayout.self, from: JSONEncoder().encode(old))
    precondition(restored[.agents] == old[.agents] && restored[.backgroundTasks].place == .builtIn)
    restored.move(.backgroundTasks, to: .docked(.right))
    precondition(restored[.agents] == old[.agents] && restored.tools(in: .right) == [.backgroundTasks])
    restored.hide(.backgroundTasks)
    precondition(restored.isOpen(.agents) && !restored.isOpen(.backgroundTasks))
    precondition(!store.hasLinkedAgents && store.canShowBackgroundTasks, "后台任务入口不能依赖关联 Agent 存在")
    if let runtime = store.device.runtimeInstances.first(where: { $0.id == store.projectionRuntimeID }) {
        var terminalRuntime = runtime
        terminalRuntime.typeId = .codex166
        store.device.saveAgent(terminalRuntime)
        precondition(store.canShowBackgroundTasks, "Codex 会话须提供独立的后台任务入口")
        terminalRuntime.typeId = .acp
        store.device.saveAgent(terminalRuntime)
        precondition(!store.canShowBackgroundTasks, "通用 ACP 尚无后台任务清单")
        render("unsupported", BackgroundTaskListController(model: BackgroundTasksModel(dismissals: store.device.backgroundTaskDismissals), store: store, open: { _, _ in }))
        store.device.saveAgent(runtime)
    } else {
        preconditionFailure("检查必须绑定一个实际的预览运行时")
    }
    let statuses: [BackgroundTaskStatus] = [.running, .stopping, .completed, .failed, .cancelled, .unknown]
    let tasks = statuses.enumerated().map { index, status in
        BackgroundTaskInfo(id: "synthetic-\(index)", kind: index == 2 ? "delegate" : "shell", title: index == 2 ? "汇总构建结果并检查各平台兼容性，准备一份可供下一轮使用的报告" : "检查工作区构建与测试结果", status: status, conversationId: index == 2 ? "pi:synthetic-child" : nil, childSessionId: nil, canStop: status == .running, canReadOutput: status == .completed || status == .failed)
    }
    let listModel = BackgroundTasksModel(dismissals: store.device.backgroundTaskDismissals)
    let snapshot = BackgroundTaskList(tasks: tasks, live: true, issue: nil)
    listModel.reset(store); listModel.apply(snapshot)
    precondition(!listModel.finishedExpanded && tasks.filter { $0.status.isTerminal }.count == 3)
    render("states", BackgroundTaskListController(model: listModel, open: { _, _ in }))
    render("sidebar-states", BackgroundTaskListController(model: listModel, sidebar: true, open: { _, _ in }))
    listModel.finishedExpanded = true
    render("expanded", BackgroundTaskListController(model: listModel, open: { _, _ in }))
    listModel.clearFinished()
    listModel.apply(snapshot)
    let currentIDs = tasks.filter { !$0.status.isTerminal }.map(\.id)
    precondition(listModel.hasClearedTasks && !listModel.finishedExpanded && listModel.listedTasks.map(\.id) == currentIDs,
                 "清理只隐藏终态任务，刷新后仍保留运行中、正在停止和状态未知的任务")
    render("cleared", BackgroundTaskListController(model: listModel, open: { _, _ in }))

    let reopened = BackgroundTasksModel(dismissals: store.device.backgroundTaskDismissals)
    reopened.reset(store); reopened.apply(snapshot)
    precondition(reopened.hasClearedTasks && reopened.listedTasks.map(\.id) == currentIDs,
                 "同会话的新面板必须继承清理后的列表")
    let finished = tasks.filter { $0.status.isTerminal }
    reopened.apply(BackgroundTaskList(tasks: finished, live: true, issue: nil))
    precondition(reopened.listedTasks.isEmpty)
    render("all-cleared", BackgroundTaskListController(model: reopened, open: { _, _ in }))
    reopened.restoreFinished()
    precondition(reopened.finishedExpanded && reopened.listedTasks == finished && !listModel.hasClearedTasks,
                 "恢复显示必须同时还原该会话其他面板的显示")
    reopened.clearFinished()
    listModel.apply(BackgroundTaskList(tasks: [], live: false, issue: "连接不可用"))
    precondition(listModel.listedTasks.map(\.id) == currentIDs && listModel.listedTasks.allSatisfy { $0.status == .unknown },
                 "连接失败不可把已确认的终态重置成未知并重新显示")
    render("retry-with-tasks", BackgroundTaskListController(model: listModel, open: { _, _ in }))
    render("retry-task-status", BackgroundTaskDetailController(initial: tasks[0], model: listModel, back: {}, open: { _, _ in }))
    listModel.apply(snapshot)
    precondition(listModel.issue == nil && listModel.live == true && listModel.listedTasks == tasks.filter { !$0.status.isTerminal },
                 "恢复时应清除错误并保留用户已清理的任务选择")
    let unavailable = tasks.map { var task = $0; task.status = .unknown; return task }
    let reopenedOffline = BackgroundTasksModel(dismissals: store.device.backgroundTaskDismissals)
    reopenedOffline.reset(store)
    reopenedOffline.apply(BackgroundTaskList(tasks: unavailable, live: false, issue: "连接不可用"))
    precondition(reopenedOffline.listedTasks.map(\.id) == currentIDs && reopenedOffline.listedTasks.allSatisfy { $0.status == .unknown },
                 "宿主暂时丢失状态时重开面板，已清理的终态仍隐藏，真正未知的任务仍可见")
    var revived = tasks[2]; revived.status = .running
    reopened.apply(BackgroundTaskList(tasks: [revived], live: true, issue: nil))
    precondition(reopened.listedTasks == [revived])
    reopened.apply(snapshot)
    precondition(reopened.listedTasks.contains { $0.id == revived.id }, "同 ID 的新活动完成后应重新显示")
    precondition(reopened.listedTasks.filter { $0.status.isTerminal }.map(\.id) == [revived.id])
    var replacement = tasks[3]; replacement.title = "同 ID 下的另一项任务"
    reopened.apply(BackgroundTaskList(tasks: [replacement], live: true, issue: nil))
    precondition(reopened.listedTasks == [replacement], "同 ID 的不同任务应重新显示")
    precondition(!reopened.dismissals.contains(tasks[4], in: "另一会话"), "清理不能跨会话")

    for task in tasks {
        let model = BackgroundTasksModel(); model.tasks = [task]
        if task.canReadOutput { model.output = BackgroundTaskOutput(requestId: "synthetic", taskId: task.id, status: .ready, text: task.status == .failed ? "合成任务输出：构建失败，缺少测试依赖。" : "合成任务输出：构建完成，所有已选择的检查通过。", truncated: false, issue: nil) }
        render(task.status.label, BackgroundTaskDetailController(initial: task, model: model, back: {}, open: { _, _ in }))
    }
    for state in ["empty-output", "long-output", "output-error"] {
        let task = tasks[2], model = BackgroundTasksModel(); model.tasks = [task]
        if state == "output-error" {
            model.outputIssue = "任务输出暂时不可用。刷新后可重试，任务不会重新执行。"
            model.output = BackgroundTaskOutput(requestId: "synthetic", taskId: task.id, status: .failed, text: "", truncated: false, issue: model.outputIssue)
        }
        else { model.output = BackgroundTaskOutput(requestId: "synthetic", taskId: task.id, status: .ready, text: state == "empty-output" ? "" : String(repeating: "合成输出 0123456789\n", count: 200), truncated: state == "long-output", issue: nil) }
        render(state, BackgroundTaskDetailController(initial: task, model: model, back: {}, open: { _, _ in }))
    }
    let cachedOutput = BackgroundTasksModel(), completedTask = tasks[2]
    cachedOutput.tasks = [completedTask]
    cachedOutput.output = BackgroundTaskOutput(requestId: "cached", taskId: completedTask.id, status: .ready,
        text: "保留上一次读取的任务输出。", truncated: false, issue: nil)
    cachedOutput.outputIssue = "刚才的读取失败，请重试。"
    render("output-error-with-cache", BackgroundTaskDetailController(initial: completedTask, model: cachedOutput, back: {}, open: { _, _ in }))
    // 操作反馈：刷新按钮跟随手动读取转动并短示完成；停止中的任务就地标示。
    let feedbackModel = BackgroundTasksModel()
    feedbackModel.reset(store)
    feedbackModel.reload(manual: true)
    precondition(feedbackModel.feedback.phase == .reading, "点下刷新立即进入读取反馈")
    RunLoop.main.run(until: Date().addingTimeInterval(0.9))
    precondition(feedbackModel.feedback.phase == .idle, "读取无法进行时反馈也必须收尾，不能永远转下去")
    let wiring = BackgroundTasksModel()
    wiring.reset(store)
    wiring.apply(BackgroundTaskList(tasks: tasks, live: true, issue: nil))
    let wiringController = BackgroundTaskListController(model: wiring, open: { _, _ in })
    render("feedback-wiring", wiringController)
    wiring.feedback.begin()
    RunLoop.main.run(until: Date().addingTimeInterval(0.1))
    precondition(wiringController.refreshButton.isWorking && wiringController.refreshButton.spinner?.superview === wiringController.refreshButton,
                 "手动刷新未完成时按钮须持续转动")
    precondition(wiringController.refreshButton.imagePosition == .imageOnly, "刷新时不能露出按钮的默认标题")
    wiring.feedback.finish(succeeded: true)
    RunLoop.main.run(until: Date().addingTimeInterval(0.2))
    precondition(wiringController.refreshButton.isWorking, "读取瞬间完成时也要看得到刷新发生过")
    RunLoop.main.run(until: Date().addingTimeInterval(1))
    precondition(!wiringController.refreshButton.isWorking && wiringController.refreshButton.toolTip?.contains("已是最新") == true,
                 "列表内容不变时也要短示刷新完成")
    RunLoop.main.run(until: Date().addingTimeInterval(1.7))
    precondition(wiring.feedback.phase == .idle && wiringController.refreshButton.toolTip?.contains("已是最新") != true,
                 "完成提示须自行收起")
    wiring.stopping.insert(tasks[0].id)
    RunLoop.main.run(until: Date().addingTimeInterval(0.1))
    wiringController.view.layoutSubtreeIfNeeded()
    precondition(descendants(wiringController.view).compactMap { $0 as? NSTextField }.contains { $0.stringValue == "正在停止" },
                 "停止进行中的任务行须就地标示正在停止")
    safe()
    store.close()
    let receipt: [String: Any] = ["states": states, "dark": dark, "realModelCalls": 0, "systemChromeVerified": false, "foregroundUnchanged": true,
                                "independentLayoutRestoration": true, "loadingClearedOnConversationChange": true]
    try! JSONSerialization.data(withJSONObject: receipt, options: [.prettyPrinted, .sortedKeys]).write(to: output.appendingPathComponent("background-check.json"))
    print("PASS background task native content states: \(states.count)"); exit(0)
}
#endif
