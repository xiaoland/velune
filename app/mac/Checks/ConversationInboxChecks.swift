#if VELUNE_DEV_CHECKS
import AppKit
import Foundation
import VeluneBindings

@MainActor func conversationInboxChecks() -> Never {
    NSApplication.shared.setActivationPolicy(.prohibited)
    MacNativePersistenceGate.close()
    guard let path = ProcessInfo.processInfo.environment["VELUNE_COMPOSER_CHECK_HOME"] else {
        fatalError("收件箱检查需要 VELUNE_COMPOSER_CHECK_HOME 合成检查目录")
    }
    let root = URL(fileURLWithPath: path, isDirectory: true).standardizedFileURL.resolvingSymlinksInPath()
    let temporary = URL(fileURLWithPath: "/tmp", isDirectory: true).resolvingSymlinksInPath()
    precondition(path.hasPrefix("/") && root.path.hasPrefix(temporary.path + "/"))
    let home = root.appendingPathComponent("session-inbox-\(UUID())", isDirectory: true)
    try! FileManager.default.createDirectory(at: home, withIntermediateDirectories: true)
    let output = ProcessInfo.processInfo.environment["VELUNE_CHECK_OUTPUT"].map { URL(fileURLWithPath: $0, isDirectory: true) } ?? home
    try! FileManager.default.createDirectory(at: output, withIntermediateDirectories: true)

    let local = DeviceStore.preview()
    let peer = DeviceStore.preview(peerID: "synthetic-peer")
    let devices: [AggregatedListModel.Device] = [
        .init(peerID: nil, store: local, name: "Mac"),
        .init(peerID: peer.peerID, store: peer, name: "工作电脑"),
    ]
    let model = AggregatedListModel(local: local, hub: nil)
    model.updateDevices(devices)
    let project = "/synthetic/Velune"
    let projectKey = ConversationGroupKey.project(path: project)
    func row(_ id: String, _ title: String, _ time: Int64, unread: Bool = false, failed: Bool = false,
             pinned: Bool = false, initiator: ConversationInitiator? = .human) -> ListedConversation {
        .init(conversation: .init(id: id, title: .native(title), updatedAtUnixMs: time, createdAtUnixMs: time,
                                  runtimeId: "sample-instance", cwd: project, canRename: true, canDelete: true,
                                  parentConversationId: nil, nativeReadState: nil, initiator: initiator),
              nativeId: id, agentsUri: nil, pinned: pinned, unread: unread, archived: false, project: project,
              status: unread ? .unread : .read, moved: false, failed: failed, group: pinned ? .pinned : projectKey)
    }
    let localRows = [
        row("pinned", "发布工作", 30, pinned: true),
        row("prompt", "确认下一步操作", 30),
        row("failed", "重新检查同步任务", 80, unread: true, failed: true),
        row("review", "CI 检查已完成的改动", 60, unread: true),
        row("background", "核对后台检查结果", 25),
        row("read", "CI 已读的会话", 100),
        row("agent", "Agent 审查改动", 70, unread: true, initiator: .agent),
        row("automation", "定时生成检查报告", 65, unread: true, failed: true, initiator: .automation),
    ]
    let peerRows = [
        row("remote-running", "运行设备同步检查", 45),
        row("question", "选择同步目标", 35),
        row("review", "验收工作区改动", 55, unread: true),
    ]
    func snapshot(_ store: DeviceStore, _ allRows: [ListedConversation]) -> ConfigurationSnapshot {
        // The core projects the initiator scope; the preview store has no core, so the fixture applies it.
        let scope = store.directory.preferences?.initiator ?? .human
        let rows = allRows.filter { row in
            switch scope {
            case .all: true
            case .human: row.conversation.initiator == .human
            case .agent: row.conversation.initiator == .agent
            case .automation: row.conversation.initiator == .automation
            }
        }
        let groups: [ConversationGroup] = [.pinned, projectKey].map { key in
            let count = UInt32(rows.filter { $0.group == key }.count)
            return .init(key: key, name: nil, total: count, loaded: count, latestActivityUnixMs: nil, collapsed: false)
        }
        var preferences = store.directory.preferences ?? ConversationBrowser().preferences
        if store.directory.preferences == nil {
            preferences.grouping = .project
            preferences.groupSort = .manual
            preferences.groupOrder = [.status(status: .idle), .status(status: .review)]
        }
        return ConfigurationSnapshot(conversations: rows, conversationGroups: groups,
            conversationProjects: [ConversationProject(path: project, primaryFolder: project, nativeRuntimeId: nil, name: "Velune",
                                                       folders: [], worktrees: [], latestActivityUnixMs: nil)],
            workingDirectoryProjects: [:], showsArchived: false, historyFailures: [], gateways: [], runtimeInstances: store.runtimeInstances, runtimeTypes: store.runtimeTypes,
            modelTemplates: [], conversationBrowserLimits: .init(page: 20, total: 200), outlinePresentation: .popover,
            linkedConversationOpening: .currentTab, usageDisplay: .used, contextUsageDisplay: .used,
            conversationBrowserPreferences: preferences, statusLine: [], providerImportTypes: [], protocols: [],
            selectedRuntimeInstanceId: nil, runtimeAvailability: defaultRuntimeAvailability(store.runtimeInstances))
    }
    func active(_ id: String, _ state: RunState, waiting: Bool = false, parent: String? = nil) -> ConversationActivityFact {
        let running = state != .idle
        return .init(contextRuntimeId: "sample-instance", conversationId: id, runState: state, parentConversationId: parent,
            needsAttention: waiting, attentionCount: waiting ? 1 : 0, nativeOnlyAttentionCount: 0,
            running: running, ownRunning: running, backgroundRunning: false, blocksIdleSubmission: false,
            stopTarget: nil, canStopBackground: false, resumable: false)
    }
    func setActivity(_ store: DeviceStore, _ active: [ConversationActivityFact]) {
        store.applyConversationActivity(.init(sessions: active, finished: [], cursor: 0))
    }

    let refreshTransport = Transport(stateDirectory: home.appendingPathComponent("activity-refresh", isDirectory: true),
                                     resourcesDirectory: Bundle.main.resourceURL!)
    let refreshDevice = DeviceStore(transport: refreshTransport)
    var listRefreshes = 0
    let activityProbe = DeviceConversationActivity(device: refreshDevice, startNotifier: {}, refreshList: {
        listRefreshes += 1
    }, forwardActivity: { _ in })
    activityProbe.applyConversationActivity(.init(sessions: [
        active("unlisted-child", .running, parent: "unlisted-parent"),
    ], finished: [], cursor: 1))
    precondition(listRefreshes == 0, "子会话自身未列入目录时不应触发整份列表刷新")
    activityProbe.applyConversationActivity(.init(sessions: [
        active("unlisted-child-2", .running, parent: "unlisted-parent"),
    ], finished: [], cursor: 2))
    precondition(listRefreshes == 0, "每个新子会话都不应触发整份列表刷新")
    activityProbe.applyConversationActivity(.init(sessions: [
        active("unlisted-child-2", .running, parent: "unlisted-parent"),
        active("unlisted-parent", .running),
    ], finished: [], cursor: 3))
    precondition(listRefreshes == 1, "未列入目录的顶层运行会话仍应触发一次列表刷新")
    print("PASS 活动未列出刷新：排除子会话，顶层 elsewhere 仍刷新")
    func wait(_ message: String, until condition: () -> Bool) {
        let deadline = Date().addingTimeInterval(3)
        while !condition() && Date() < deadline { RunLoop.main.run(until: Date().addingTimeInterval(0.01)) }
        precondition(condition(), message)
    }
    func section(_ status: ConversationStatusGroup) -> AggregatedListModel.Section? {
        model.sections.first { $0.key == .status(status: status) }
    }
    func ids(_ status: ConversationStatusGroup) -> [String] { section(status)?.conversations.map(\.id) ?? [] }
    func shown(_ id: String) -> Bool { model.sections.flatMap(\.conversations).contains { $0.id == id } }

    local.applyList(snapshot(local, localRows))
    peer.applyList(snapshot(peer, peerRows))
    wait("项目列表默认只显示用户发起的会话 store=\(local.conversations.map(\.id)) rev=\(local.listRevision) saving=\(local.directory.isLoading) \(model.sections.map { ($0.key, $0.conversations.map(\.id)) })") { shown("read") && !shown("agent") && !shown("automation") }

    inboxSelectionChecks(local: local, devices: devices)

    var preferences = local.directory.preferences!
    preferences.grouping = .status
    local.setConversationBrowserPreferences(preferences)
    let localActivity = [active("prompt", .running, waiting: true), active("child", .running, parent: "background"), active("background", .running)]
    let peerActivity = [active("remote-running", .elsewhere), active("question", .running, waiting: true)]
    setActivity(local, localActivity)
    setActivity(peer, peerActivity)
    wait("状态组按固定顺序合并") {
        model.sections.map(\.key) == [.pinned, .status(status: .attention), .status(status: .running),
                                      .status(status: .review), .status(status: .idle)]
    }
    precondition(ids(.attention) == ["failed", "question", "prompt"], "需处理组跨设备只按创建时间排序，等待处理不插队")
    precondition(ids(.running) == ["remote-running", "question", "prompt", "background"], "等待回答的运行中会话同时留在进行中")
    precondition(ids(.review) == ["failed", "review", "review"], "未读的失败会话同时留在待验收")
    precondition(section(.review)?.statusRows?.map(\.device.id) == ["local", "local", "peer:synthetic-peer"])
    precondition(section(.attention)?.statusRows?.first { $0.conversation.id == "prompt" }?.subtitle == "Velune — Mac")
    precondition(!shown("agent") && !shown("automation"))
    precondition(Set(model.sections.flatMap { $0.contentRows ?? [] }.filter { $0.conversation.id == "prompt" }.map(\.id)).count == 2,
                 "同一会话在两个组里须是两个独立的行")
    var backgroundOnly = active("background", .idle)
    backgroundOnly.running = true
    backgroundOnly.backgroundRunning = true
    backgroundOnly.subagentsRunning = true
    var backgroundRows = localRows
    backgroundRows[4].unread = true
    backgroundRows[4].status = .unread
    local.applyList(snapshot(local, backgroundRows))
    setActivity(local, [localActivity[0], localActivity[1], backgroundOnly])
    wait("仅后台且未读的会话同时位于进行中和待验收") {
        ids(.running).contains("background") && ids(.review).contains("background")
    }
    local.applyList(snapshot(local, localRows))
    setActivity(local, [active("prompt", .running), active("child", .running, parent: "background")])
    wait("等待结束后离开需处理，仍在进行中") { !ids(.attention).contains("prompt") && ids(.running).contains("prompt") }
    precondition(model.rowID(device: devices[0], conversationID: "prompt").flatMap(model.target)?.conversation.id == "prompt",
                 "离开需处理后，剩下的行仍指向同一会话")
    setActivity(local, localActivity)
    wait("阻塞活动再次进入需处理") { ids(.attention).contains("prompt") }

    for (filter, agent, automation) in [(ConversationInitiatorFilter.all, true, true), (.agent, true, false), (.automation, false, true)] {
        preferences.initiator = filter
        local.setConversationBrowserPreferences(preferences)
        local.applyList(snapshot(local, localRows))
        wait("发起者筛选应应用于合并状态组") { shown("agent") == agent && shown("automation") == automation }
    }
    let filtersWindow = ConversationWindowModel(application: local, kind: .workspace)
    filtersWindow.listBrowser.restore(preferences)
    filtersWindow.listBrowser.runtimeID = "another-runtime"
    filtersWindow.listBrowser.project = .unspecified
    filtersWindow.clearListFilters()
    precondition(!filtersWindow.listBrowser.hasFilters && filtersWindow.listBrowser.initiator == .human)
    local.setConversationBrowserPreferences(filtersWindow.listBrowser.preferences)
    local.applyList(snapshot(local, localRows))
    filtersWindow.noteWindowClosed()
    wait("清除筛选应恢复只看用户发起的会话") { shown("read") && !shown("agent") && !shown("automation") }

    let file = home.appendingPathComponent("mac-aggregated-list.json")
    let oldOrder = ["local‖project:" + project]
    let oldForks = ["local‖fork-source"]
    try! JSONSerialization.data(withJSONObject: [
        "schema": 1, "filter": "local", "groupOrder": oldOrder, "collapsed": oldOrder,
        "collapsedForks": oldForks, "viewMode": "inbox", "hiddenInboxBuckets": ["review"],
    ]).write(to: file)
    func readPreferences() -> AggregatedListPersistence {
        AggregatedListPersistence(home: home) { fatalError($0.localizedDescription) }
    }
    let legacy = readPreferences()
    precondition(legacy.intent.filter == "local" && legacy.intent.groupOrder == oldOrder && legacy.intent.collapsed == oldOrder
                 && legacy.intent.collapsedForks == oldForks && legacy.intent.statusIdleExpanded != true)
    let saved = AggregatedListModel(local: local, hub: nil, persistence: legacy)
    let idle = saved.sections.first { $0.key == .status(status: .idle) }!
    precondition(saved.isCollapsed(idle) && idle.group.total == 1)
    saved.setSearchText("已读的会话")
    precondition(saved.isExpanded(idle) && saved.sections.flatMap(\.conversations).map(\.id) == ["read"])
    saved.setSearchText("")
    precondition(saved.isCollapsed(idle))
    saved.setCollapsed(idle, false)
    wait("显式展开应写入 schema 1 设置") { readPreferences().intent.statusIdleExpanded == true }
    let reopened = readPreferences().intent
    precondition(reopened.groupOrder == oldOrder && reopened.collapsed == oldOrder && reopened.collapsedForks == oldForks)
    precondition((try! JSONSerialization.jsonObject(with: Data(contentsOf: file)) as! [String: Any])["schema"] as? Int == 1)

    setActivity(local, [active("review", .running)])
    wait("待验收会话重新发送时立即进入进行中") { ids(.running).contains("review") }
    var readRows = localRows
    readRows[3].unread = false
    setActivity(local, [])
    var settled = snapshot(local, readRows)
    settled.conversationBrowserPreferences = local.directory.preferences!
    local.applyList(settled)
    wait("已读且已结束的会话进入已读组") { ids(.idle).contains("review") }
    settled.conversations = localRows
    local.applyList(settled)
    setActivity(local, localActivity)
    wait("截图夹具应有待验收会话") { ids(.review).count == 3 }

    let left = ConversationWindowModel(application: local, kind: .workspace)
    left.aggregated.updateDevices(devices)
    let comparison = DeviceStore.preview()
    var allRows = snapshot(comparison, localRows)
    var all = local.directory.preferences!
    all.initiator = .all
    allRows.conversationBrowserPreferences = all
    allRows.conversations = localRows
    comparison.applyList(allRows)
    setActivity(comparison, localActivity)
    let right = ConversationWindowModel(application: comparison, kind: .workspace)
    right.listBrowser.restore(all)
    right.aggregated.updateDevices([.init(peerID: nil, store: comparison, name: "Mac"), devices[1]])
    right.aggregated.setCollapsed(right.aggregated.sections.first { $0.key == .status(status: .idle) }!, false)
    renderStatusChecks(left: left, right: right, output: output)
    left.noteWindowClosed()
    right.noteWindowClosed()
    FileHandle.standardError.write(Data("PASS conversation status grouping: initiator filters, live activity, selection, cross-window routing, and schema 1 preferences. PNGs at \(output.path)\n".utf8))
    exit(0)
}

@MainActor private final class InboxCheckWindow: NSWindow {
    override var canBecomeKey: Bool { false }
    override var canBecomeMain: Bool { false }
    private func refusePresentation() -> Never { fatalError("收件箱检查窗口不得显示或获取焦点") }
    override func makeKey() { refusePresentation() }
    override func makeMain() { refusePresentation() }
    override func makeKeyAndOrderFront(_ sender: Any?) { refusePresentation() }
    override func orderFront(_ sender: Any?) { refusePresentation() }
    override func orderBack(_ sender: Any?) { refusePresentation() }
    override func orderFrontRegardless() { refusePresentation() }
    override func order(_ place: NSWindow.OrderingMode, relativeTo otherWin: Int) {
        if place != .out { refusePresentation() }
        super.order(place, relativeTo: otherWin)
    }
}

@MainActor private func inboxSelectionChecks(local: DeviceStore, devices: [AggregatedListModel.Device]) {
    func descendants(_ root: NSView) -> [NSView] { [root] + root.subviews.flatMap(descendants) }
    func pump(_ condition: () -> Bool) {
        let deadline = Date().addingTimeInterval(3)
        while !condition() && Date() < deadline { RunLoop.main.run(until: Date().addingTimeInterval(0.01)) }
    }
    func registerPreviewSnapshot(_ id: String) {
        guard var base = local.previewSnapshots["sample-0"],
              let conversation = local.conversations.first(where: { $0.id == id }) else { return }
        base.conversation = conversation
        local.keepPreviewSnapshot(base)
    }
    registerPreviewSnapshot("read")
    registerPreviewSnapshot("failed")
    registerPreviewSnapshot("review")

    let window = ConversationWindowModel(application: local, kind: .workspace)
    window.aggregated.updateDevices(devices)
    window.focused.store.selectConversation(id: "read")
    precondition(window.focused.store.selectedConversationID == "read", "初始测试会话应已打开 read")

    let other = ConversationWindowModel(application: local, kind: .workspace)
    other.focused.store.selectConversation(id: "review")
    precondition(other.focused.store.selectedConversationID == "review", "另一窗口测试会话应已打开 review")
    var broughtOtherToFront = 0
    other.onBringWindowToFront = { broughtOtherToFront += 1 }

    let rect = NSRect(x: 0, y: 0, width: 280, height: 640)
    let controller = SessionListViewController(window: window)
    let host = controller.view
    host.frame = rect
    let container = InboxCheckWindow(contentRect: rect, styleMask: [.borderless], backing: .buffered, defer: true)
    container.isRestorable = false
    container.isReleasedWhenClosed = false
    container.contentView = host
    defer {
        container.contentView = nil
        container.close()
        other.noteWindowClosed()
        window.noteWindowClosed()
    }

    func tableView() -> NSTableView? {
        host.layoutSubtreeIfNeeded()
        return descendants(host).compactMap { $0 as? NSTableView }.first
    }
    pump { tableView().map { $0.numberOfRows > 0 } ?? false }
    guard let table = tableView() else { fatalError("未能找到会话列表 NSTableView") }

    window.listBrowser.grouping = .status
    pump { window.aggregated.groupsByStatus && window.aggregated.sections.contains { $0.key == .status(status: .idle) } }
    let sections = window.aggregated.sections
    let idle = sections.first { $0.key == .status(status: .idle) }!
    precondition(window.aggregated.isCollapsed(idle) && idle.group.total > 0)
    let orderedItems = sections.filter(window.aggregated.isExpanded).flatMap { $0.statusRows ?? [] }
    let expectedSelectable = orderedItems.count
    let expectedTotal = expectedSelectable + sections.count + window.aggregated.pendingDevices().count
    func selectableRows(in table: NSTableView) -> [Int] {
        (0..<table.numberOfRows).filter { index in
            if let outline = table as? NSOutlineView, let item = outline.item(atRow: index),
               let allowed = outline.delegate?.outlineView?(outline, shouldSelectItem: item) {
                return allowed
            }
            if let proposed = table.delegate?.tableView?(table, selectionIndexesForProposedSelection: IndexSet(integer: index)) {
                return proposed == IndexSet(integer: index)
            }
            return table.delegate?.tableView?(table, shouldSelectRow: index) ?? true
        }
    }
    pump {
        host.layoutSubtreeIfNeeded()
        return table.numberOfRows == expectedTotal && selectableRows(in: table).count == expectedSelectable
    }
    let selectable = selectableRows(in: table)
    precondition(table.numberOfRows == expectedTotal, "收件箱列表行数不符：实际 \(table.numberOfRows)，期望 \(expectedTotal)")
    precondition(selectable.count == expectedSelectable,
                 "收件箱可点击行数不符：实际 \(selectable.count)，期望 \(expectedSelectable)")

    guard let failedOffset = orderedItems.firstIndex(where: { $0.device.id == "local" && $0.conversation.id == "failed" }),
          let reviewOffset = orderedItems.firstIndex(where: { $0.device.id == "local" && $0.conversation.id == "review" }) else {
        fatalError("收件箱测试夹具缺少 failed 或 review 项")
    }
    let failedRow = selectable[failedOffset]
    table.selectRowIndexes(IndexSet(integer: failedRow), byExtendingSelection: false)
    precondition(window.focused.store.selectedConversationID == "read", "移动列表选择时不应抢走正在阅读的会话")
    controller.activate(row: failedRow, flags: [], count: 1)
    pump { window.focused.store.selectedConversationID == "failed" }
    precondition(table.selectedRowIndexes == IndexSet(integer: failedRow), "选中收件箱行后 NSTableView 选择状态丢失")
    precondition(window.focused.store.selectedConversationID == "failed",
                 "点击收件箱行未打开会话：实际 \(window.focused.store.selectedConversationID ?? "nil")")

    let reviewRow = selectable[reviewOffset]
    table.selectRowIndexes(IndexSet(integer: reviewRow), byExtendingSelection: false)
    controller.activate(row: reviewRow, flags: [], count: 1)
    pump { broughtOtherToFront == 1 }
    precondition(broughtOtherToFront == 1, "收件箱中点击已在其他窗口打开的会话未切到目标窗口")
    precondition(window.focused.store.selectedConversationID == "failed", "跨窗口跳转后不应在当前窗口重复打开会话")
}

@MainActor private func renderStatusChecks(left: ConversationWindowModel, right: ConversationWindowModel, output: URL) {
    for dark in [false, true] {
        let appearance = NSAppearance(named: dark ? .darkAqua : .aqua)!
        let size = NSSize(width: 481, height: 525)
        let host = SidebarCheckCanvas(frame: NSRect(origin: .zero, size: size))
        host.appearance = appearance
        let controllers = [left, right].map { SessionListViewController(window: $0) }
        for (index, controller) in controllers.enumerated() {
            let view = controller.view
            view.frame = NSRect(x: CGFloat(index) * 241, y: 0, width: 240, height: size.height)
            host.addSubview(view)
        }
        host.layoutSubtreeIfNeeded()
        let bitmap = host.bitmapImageRepForCachingDisplay(in: host.bounds)!
        appearance.performAsCurrentDrawingAppearance { host.cacheDisplay(in: host.bounds, to: bitmap) }
        let name = dark ? "status-grouping-dark.png" : "status-grouping-light.png"
        try! bitmap.representation(using: .png, properties: [:])!.write(to: output.appendingPathComponent(name))
    }
}
#endif
