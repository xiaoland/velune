#if VELUNE_DEV_CHECKS
import AppKit
import VeluneWorkspaceModel
import VeluneBindings

@MainActor func conversationForkTreeChecks() -> Never {
    NSApplication.shared.setActivationPolicy(.prohibited)
    NativeCheck.require(NSApp.activationPolicy() == .prohibited, "分支树检查须禁止应用激活")
    MacNativePersistenceGate.close()
    let environment = ProcessInfo.processInfo.environment
    func temporaryDirectory(_ key: String) -> URL {
        guard let path = environment[key] else { NativeCheck.fail("分支树检查需要 \(key)") }
        let resolved = URL(fileURLWithPath: path, isDirectory: true).standardizedFileURL.resolvingSymlinksInPath()
        let temporary = URL(fileURLWithPath: "/tmp", isDirectory: true).resolvingSymlinksInPath()
        NativeCheck.require(path.hasPrefix("/") && resolved.path.hasPrefix(temporary.path + "/"),
                            "\(key) 必须指向 /tmp 下的隔离目录")
        return resolved
    }
    let home = temporaryDirectory("VELUNE_COMPOSER_CHECK_HOME")
        .appendingPathComponent("fork-tree-\(UUID())", isDirectory: true)
    let output = temporaryDirectory("VELUNE_CHECK_OUTPUT")
    try! FileManager.default.createDirectory(at: home, withIntermediateDirectories: true)
    try! FileManager.default.createDirectory(at: output, withIntermediateDirectories: true)

    pureForkTreeChecks()
    sessionRowChecks(output: output)
    let device = forkCheckDevice()
    forkPersistenceChecks(device: device, home: home)
    let window = ConversationWindowModel(application: device, kind: .workspace)
    window.aggregated.setForkCollapsed("local‖collapsed", true)
    window.aggregated.setForkCollapsed("local‖active", true)
    mountedForkTreeChecks(window: window)
    renderForkTreeChecks(window: window, output: output)
    window.noteWindowClosed()
    slowConversationClickChecks(home: home, output: output)
    NativeCheck.require(!NSApp.isActive && NSApp.windows.allSatisfy { !$0.isVisible && !$0.isKeyWindow && !$0.isMainWindow })
    FileHandle.standardError.write(Data("PASS fork tree: ordering, cycles, collapse and urgency, schema 1, and native row clicks; PNGs at \(output.path)\n".utf8))
    exit(0)
}

private func pureForkTreeChecks() {
    let legacy = Data(#"{"id":"old","title":"已保存的会话","runtimeId":"synthetic","canRename":true,"canDelete":false}"#.utf8)
    NativeCheck.require(try! JSONDecoder().decode(Conversation.self, from: legacy).forkParentID == nil)
    func row(_ id: String, _ parent: String? = nil, unread: Bool = false) -> Conversation {
        Conversation(id: id, title: id, runtimeID: "synthetic", forkParentID: parent, unread: unread)
    }
    let input = [row("flat"), row("child", "root"), row("grandchild", "child"), row("root"),
                 row("sibling", "root"), row("deep", "grandchild"), row("deepest", "deep"), row("last")]
    let ordered = ["flat", "root", "child", "grandchild", "deep", "deepest", "sibling", "last"]
    func tree(_ rows: [Conversation] = input, collapsed: Set<String> = [], searching: Bool = false,
              activity: (String) -> ConversationListActivity = { _ in .init() }) -> ConversationForkTree {
        ConversationForkTree(conversations: rows, deviceID: "local", collapsed: collapsed,
                             searchActive: searching, activity: activity)
    }
    let expanded = tree()
    NativeCheck.require(expanded.nodes.map(\.id) == ordered && expanded.hasTreeStructure)
    NativeCheck.require(expanded.nodes.map(\.depth) == [0, 0, 1, 2, 3, 3, 1, 0])
    NativeCheck.require(expanded.nodes[3].ancestorContinuations == [true] && !expanded.nodes[2].isLastSibling
                 && expanded.nodes[6].isLastSibling)
    let capped = tree(input + [row("deep-sibling", "grandchild")])
    let deepest = capped.nodes.first { $0.id == "deepest" }
    NativeCheck.require(deepest?.isLastSibling == true && deepest?.continuesBelow == true)
    for parent in ["archived", "moved", "outside-page", "different-device"] {
        let orphan = tree([row("orphan", parent)])
        NativeCheck.require(orphan.nodes.first?.depth == 0 && !orphan.hasTreeStructure)
    }
    let cycles = tree([row("a", "b"), row("b", "a"), row("self", "self"), row("c", "b"),
                       row("x", "z"), row("y", "x"), row("z", "y")])
    NativeCheck.require(cycles.nodes.map(\.id) == ["a", "b", "c", "self", "x", "y", "z"])
    NativeCheck.require(cycles.nodes.map(\.depth) == [0, 1, 2, 0, 0, 1, 2])

    let saved: Set<String> = ["local‖root", "local‖child"]
    func withSide(_ unread: Bool, collapsed: Set<String>) -> [ConversationForkTree.Node] {
        let side = SideChatActivity(parentConversationId: "child", sideChatId: "side", choice: .init(),
                                    runtimeId: "synthetic", unread: unread, firstQuestion: "为什么？")
        return ConversationForkTree(conversations: input, deviceID: "local", collapsed: collapsed,
                                    searchActive: false, sideChats: ["child": side]) { _ in .init() }.nodes
    }
    let withUnread = withSide(true, collapsed: saved)
    NativeCheck.require(withUnread.map(\.id) == ["flat", "root", "child", "side", "grandchild", "deep", "deepest", "sibling", "last"])
    NativeCheck.require(withUnread[1].isAutoExpanded && withUnread[2].isAutoExpanded)
    NativeCheck.require(withUnread[3].continuesBelow && withUnread[3].depth == withUnread[4].depth)
    NativeCheck.require(withSide(false, collapsed: saved)[1].hiddenDescendantCount == 6)
    NativeCheck.require(withSide(false, collapsed: ["local‖child"])[2].hiddenDescendantCount == 4)
    let folded = tree(collapsed: saved)
    NativeCheck.require(folded.nodes.map(\.id) == ["flat", "root", "last"] && !folded.hasTreeStructure)
    NativeCheck.require(folded.nodes[1].hiddenDescendantCount == 5 && folded.nodes[1].allowsCollapse)
    let searched = tree(collapsed: saved, searching: true)
    NativeCheck.require(searched.nodes.map(\.id) == ordered && searched.nodes[1].isAutoExpanded
                 && !searched.nodes[1].allowsCollapse && searched.nodes[1].hiddenDescendantCount == 0)
    for signal in [ConversationListActivity(waiting: true, indicator: .waiting), .init(running: true, indicator: .running), .init(running: true, indicator: .subagents)] {
        let active = tree(collapsed: saved) { $0 == "deepest" ? signal : .init() }
        NativeCheck.require(active.nodes.map(\.id) == ordered && active.nodes[1].isAutoExpanded
                     && active.nodes[2].isAutoExpanded && !active.nodes[1].allowsCollapse)
    }
    let unread = tree(input.map { $0.id == "deepest" ? row($0.id, $0.forkParentID, unread: true) : $0 },
                      collapsed: saved)
    NativeCheck.require(unread.nodes.map(\.id) == ordered && unread.nodes[1].isAutoExpanded
                 && tree(collapsed: saved).nodes[1].hiddenDescendantCount == 5)
}

@MainActor private func waitForForkCheck(_ message: String, _ condition: () -> Bool) {
    let deadline = Date().addingTimeInterval(3)
    while !condition() && Date() < deadline { RunLoop.main.run(until: Date().addingTimeInterval(0.01)) }
    NativeCheck.require(condition(), message)
}

@MainActor private func forkPersistenceChecks(device: DeviceStore, home: URL) {
    let file = home.appendingPathComponent("mac-aggregated-list.json")
    let groups = ["local‖project:/synthetic/archive"]
    try! JSONSerialization.data(withJSONObject: [
        "schema": 1, "filter": "local", "collapsed": groups, "groupOrder": groups,
    ]).write(to: file)
    func read() -> AggregatedListPersistence {
        AggregatedListPersistence(home: home) { NativeCheck.fail($0.localizedDescription) }
    }
    let legacy = read()
    NativeCheck.require((legacy.intent.collapsedForks ?? []).isEmpty && legacy.intent.statusIdleExpanded != true)
    let list = AggregatedListModel(local: device, hub: nil, persistence: legacy)
    list.setForkCollapsed("local‖collapsed", true)
    waitForForkCheck("设置须保存折叠的分支") { read().intent.collapsedForks == ["local‖collapsed"] }
    let saved = read().intent
    NativeCheck.require(saved.statusIdleExpanded != true && saved.filter == "local"
                 && saved.groupOrder == groups && saved.collapsed == groups)
    let json = try! JSONSerialization.jsonObject(with: Data(contentsOf: file)) as! [String: Any]
    NativeCheck.require(json["schema"] as? Int == 1 && json["collapsedForks"] as? [String] == ["local‖collapsed"])
    list.setForkCollapsed("local‖collapsed", false)
    waitForForkCheck("展开后须移除保存的折叠偏好") { (read().intent.collapsedForks ?? []).isEmpty }
}

@MainActor private func forkCheckDevice() -> DeviceStore {
    let device = DeviceStore.preview()
    let runtime = "sample-instance"
    let treePath = "/synthetic/项目迭代"
    let flatPath = "/synthetic/日常归档"
    func row(_ id: String, _ title: String, parent: String? = nil, unread: Bool = false, flat: Bool = false) -> ListedConversation {
        let path = flat ? flatPath : treePath
        return .init(conversation: .init(id: id, title: .native(title), updatedAtUnixMs: nil, createdAtUnixMs: nil,
                         runtimeId: runtime, cwd: path, canRename: true, canDelete: true, parentConversationId: nil,
                         nativeReadState: nil, forkParentId: parent, initiator: .human),
                     nativeId: id, agentsUri: nil, pinned: false, unread: unread, archived: false,
                     project: path, status: unread ? .unread : .read, moved: false, failed: false, group: .project(path: path))
    }
    let rows = [
        row("root", "整理会话列表", unread: true), row("child", "调整列表排序", parent: "root", unread: true),
        row("grandchild", "对照分页行为", parent: "child"), row("sibling", "核对视图切换", parent: "root", unread: true),
        row("collapsed", "检查同步流程"), row("hidden", "查看同步日志", parent: "collapsed"),
        row("hidden-2", "检查重试", parent: "hidden"),
        row("active", "复查迁移步骤"), row("waiting", "确认迁移范围", parent: "active", unread: true),
        row("flat", "汇总验收记录", unread: true, flat: true), row("orphan", "整理交接事项", parent: "root", flat: true),
    ]
    let groups = [treePath, flatPath].map { path in
        let key = ConversationGroupKey.project(path: path)
        let count = UInt32(rows.filter { $0.group == key }.count)
        return ConversationGroup(key: key, name: nil, total: count, loaded: count, latestActivityUnixMs: nil, collapsed: false)
    }
    var browser = ConversationBrowser()
    browser.grouping = .project
    device.applyList(ConfigurationSnapshot(conversations: rows, conversationGroups: groups, conversationProjects: [],
        workingDirectoryProjects: [:], showsArchived: false, historyFailures: [], gateways: [],
        runtimeInstances: device.runtimeInstances, runtimeTypes: device.runtimeTypes, modelTemplates: [],
        conversationBrowserLimits: .init(page: 20, total: 200), outlinePresentation: .popover,
        linkedConversationOpening: .currentTab, usageDisplay: .used, contextUsageDisplay: .used,
        conversationBrowserPreferences: browser.preferences, statusLine: [], providerImportTypes: [], protocols: [],
        selectedRuntimeInstanceId: nil, runtimeAvailability: defaultRuntimeAvailability(device.runtimeInstances)))
    device.applyConversationActivity(.init(sessions: [
        ConversationActivityFact(contextRuntimeId: runtime, conversationId: "waiting", runState: .running,
            parentConversationId: nil, needsAttention: true, attentionCount: 1, nativeOnlyAttentionCount: 0,
            running: true, ownRunning: true, backgroundRunning: false, blocksIdleSubmission: false,
            stopTarget: nil, canStopBackground: false, resumable: false),
    ], finished: [], cursor: 0))
    guard let preview = device.previewSnapshots["sample-0"] else { NativeCheck.fail("缺少会话检查的合成快照") }
    for conversation in device.conversations {
        var snapshot = preview
        snapshot.conversation = conversation
        device.keepPreviewSnapshot(snapshot)
    }
    return device
}

@MainActor private final class ForkCheckWindow: NSWindow {
    weak var clickTable: NSTableView?

    func clickTitle(row: Int, modifiers: NSEvent.ModifierFlags = [], count: Int = 1) {
        guard let clickTable else { NativeCheck.fail("缺少合成会话列表") }
        let rect = clickTable.rect(ofRow: row)
        let location = clickTable.convert(NSPoint(x: rect.minX + 90, y: rect.midY), to: nil)
        let now = ProcessInfo.processInfo.systemUptime
        func event(_ type: NSEvent.EventType) -> NSEvent {
            NSEvent.mouseEvent(with: type, location: location, modifierFlags: modifiers, timestamp: now,
                               windowNumber: windowNumber, context: nil, eventNumber: 0,
                               clickCount: count, pressure: type == .leftMouseDown ? 1 : 0)!
        }
        NSApp.postEvent(event(.leftMouseUp), atStart: true)
        NSApp.postEvent(event(.leftMouseDown), atStart: true)
        guard let press = NSApp.nextEvent(matching: .leftMouseDown, until: Date().addingTimeInterval(1),
                                          inMode: .default, dequeue: true), press.window === self else {
            NativeCheck.fail("检查未收到发往隔离列表的鼠标按下")
        }
        NSApp.sendEvent(press)
        while let release = NSApp.nextEvent(matching: .leftMouseUp, until: .distantPast,
                                            inMode: .default, dequeue: true) {
            NativeCheck.require(release.window === self)
            NSApp.sendEvent(release)
        }
    }

    override func sendEvent(_ event: NSEvent) {
        if event.type == .leftMouseDown, let clickTable { clickTable.mouseDown(with: event) }
        else { super.sendEvent(event) }
    }

    override var canBecomeKey: Bool { false }
    override var canBecomeMain: Bool { false }
    private func refusePresentation() -> Never { NativeCheck.fail("分支树检查窗口不得显示或获取焦点") }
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

@MainActor private func mountedForkTreeChecks(window: ConversationWindowModel) {
    let rect = NSRect(x: 0, y: 0, width: 240, height: 480)
    let controller = SessionListViewController(window: window)
    let host = controller.view
    host.frame = rect
    let container = ForkCheckWindow(contentRect: rect, styleMask: [.borderless], backing: .buffered, defer: false)
    container.isRestorable = false
    container.isReleasedWhenClosed = false
    container.contentViewController = controller
    let sheets = WorkspaceSheetCoordinator(window: container, model: window)
    defer { container.contentView = nil; container.close() }

    func table(in view: NSView) -> NSTableView? {
        if let table = view as? NSTableView { return table }
        return view.subviews.lazy.compactMap { table(in: $0) }.first
    }
    let sections = window.aggregated.sections
    var expectedRows = 0
    var rowByID: [String: Int] = [:]
    for section in sections {
        if window.aggregated.showsHeader(section) { expectedRows += 1 }
        for node in window.aggregated.forkTree(for: section).nodes {
            rowByID[node.id] = expectedRows
            expectedRows += 1
        }
    }
    NativeCheck.require(Set(rowByID.keys) == ["root", "child", "grandchild", "sibling", "collapsed", "active", "waiting", "flat", "orphan"], "got \(rowByID.keys.sorted()) sections \(sections.map(\.key))")
    let expectedSelectable = rowByID.values.sorted()
    func selectableRows(_ table: NSTableView) -> [Int] {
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
    waitForForkCheck("每个可见会话都须挂载为原生可选行") {
        host.layoutSubtreeIfNeeded()
        guard let table = table(in: host) else { return false }
        return table.numberOfRows == expectedRows && selectableRows(table) == expectedSelectable
    }
    let nativeTable = table(in: host)!
    container.clickTable = nativeTable
    let branchRow = rowByID["child"]!
    container.clickTitle(row: branchRow)
    waitForForkCheck("点击带折叠按钮的分支标题须打开对应会话") { window.focused.store.loadedConversationID == "child" }
    NativeCheck.require(nativeTable.selectedRowIndexes == IndexSet(integer: branchRow))
    container.clickTitle(row: branchRow, count: 2)
    waitForForkCheck("第二击进入原生重命名动作") { window.renameTarget?.conversation.id == "child" }
    waitForForkCheck("双击进入窗口重命名 Sheet 请求") { sheets.activeKind == .rename("child") }
    window.renameTarget = nil
    func key(_ code: UInt16, text: String, flags: NSEvent.ModifierFlags = []) -> NSEvent {
        NSEvent.keyEvent(with: .keyDown, location: .zero, modifierFlags: flags,
                         timestamp: ProcessInfo.processInfo.systemUptime, windowNumber: container.windowNumber,
                         context: nil, characters: text, charactersIgnoringModifiers: text, isARepeat: false, keyCode: code)!
    }
    nativeTable.keyDown(with: key(36, text: "\r"))
    waitForForkCheck("Return 进入窗口重命名 Sheet 请求") { sheets.activeKind == .rename("child") }
    window.renameTarget = nil
    nativeTable.keyDown(with: key(51, text: "\u{7f}", flags: .command))
    waitForForkCheck("⌘⌫ 进入窗口删除确认") { sheets.activeKind == .delete }
    window.deleteTargets = []
    let writer = controller.tableView(controller.tableView, pasteboardWriterForRow: branchRow) as! NSPasteboardItem
    NativeCheck.require(writer.types == [SessionListViewController.conversationType])
    let data = writer.data(forType: SessionListViewController.conversationType)!
    NativeCheck.require(URL(dataRepresentation: data, relativeTo: nil).flatMap(ConversationLink.conversation(in:))?.conversationID == "child")

    let tabs = window.tabCount
    container.clickTitle(row: rowByID["root"]!, modifiers: .option)
    waitForForkCheck("Option 单击带折叠按钮的标题须在新标签打开") {
        window.tabCount == tabs + 1 && window.focused.store.loadedConversationID == "root"
    }

    let rootRow = rowByID["root"]!
    container.clickTitle(row: branchRow, modifiers: .command)
    waitForForkCheck("⌘ 点按须增加选择且保留已打开会话") {
        nativeTable.selectedRowIndexes == IndexSet([rootRow, branchRow]) && window.focused.store.loadedConversationID == "root"
    }
    container.clickTitle(row: rootRow)
    let grandchildRow = rowByID["grandchild"]!
    container.clickTitle(row: grandchildRow, modifiers: .shift)
    waitForForkCheck("⇧ 点按须选择范围且保留已打开会话") {
        nativeTable.selectedRowIndexes == IndexSet(integersIn: rootRow...grandchildRow)
            && window.focused.store.loadedConversationID == "root"
    }

}

@MainActor private func slowConversationClickChecks(home: URL, output: URL) {
    let agent = home.appendingPathComponent("agent/projects/fixture")
    try! FileManager.default.createDirectory(at: agent, withIntermediateDirectories: true)
    let titles = (0..<4).map { "Synthetic history \($0)" }
    for (index, title) in titles.enumerated() {
        let id = String(format: "00000000-0000-4000-8000-%012d", index)
        let record: [String: Any] = ["type": "user", "uuid": "user-\(index)", "parentUuid": NSNull(),
            "sessionId": id, "cwd": "/synthetic/fixture", "timestamp": "2026-01-01T00:00:00Z",
            "message": ["role": "user", "content": title]]
        var bytes = try! JSONSerialization.data(withJSONObject: record)
        bytes.append(10)
        try! bytes.write(to: agent.appendingPathComponent(id + ".jsonl"))
    }
    // The history reader is Python; the stand-in answers the version probe like a supported Node.
    let nodeStand = home.appendingPathComponent("node-standin")
    try! "#!/bin/sh\n[ \"$1\" = --version ] && { echo v24.0.0; exit 0; }\nexec /usr/bin/python3 \"$@\"\n".write(to: nodeStand, atomically: true, encoding: .utf8)
    try! FileManager.default.setAttributes([.posixPermissions: 0o755], ofItemAtPath: nodeStand.path)
    let agentStand = home.appendingPathComponent("agent-standin")
    try! "#!/bin/sh\necho '2.1.286 (Claude Code)'\n".write(to: agentStand, atomically: true, encoding: .utf8)
    try! FileManager.default.setAttributes([.posixPermissions: 0o755], ofItemAtPath: agentStand.path)
    let transport = Transport(stateDirectory: home, resourcesDirectory: Bundle.main.resourceURL!)
    try! transport.showAllOriginsForCheck()
    let bootstrap = try! transport.list()
    for var runtime in bootstrap.runtimeInstances where runtime.enabled {
        runtime.enabled = false
        _ = try! transport.upsertRuntime(runtime)
    }
    _ = try! transport.upsertRuntime(RuntimeInstance(enabled: true, id: "slow-sidebar", name: "离屏会话源",
        typeId: .claudeCode, gatewayId: bootstrap.gateways.first?.id ?? "default",
        settings: ["binary": agentStand.path, "nodeBinary": nodeStand.path,
                   "agentDir": home.appendingPathComponent("agent").path]),
        execution: RuntimeExecution(transport: .local, home: .existing(path: home.path), remoteResourcesDirectory: nil))
    transport.beforeConversationReadForCheck = { id in
        guard !id.hasSuffix("000000000000") else { return }
        Thread.sleep(forTimeInterval: 1.5)
    }
    let device = DeviceStore(transport: transport)
    device.applyList(try! transport.list())
    let window = ConversationWindowModel(application: device, kind: .workspace)
    window.listBrowser.grouping = .runtime
    // The scoped list is read off the main thread; wait for the first projection.
    let listDeadline = Date().addingTimeInterval(30)
    while !window.aggregated.sections.contains(where: { !window.aggregated.rows(in: $0).isEmpty }), Date() < listDeadline {
        RunLoop.main.run(until: Date().addingTimeInterval(0.02))
    }
    let rows = window.aggregated.sections.flatMap { section -> [Conversation?] in
        let conversations = window.aggregated.rows(in: section).map { Optional($0.conversation) }
        return window.aggregated.showsHeader(section) ? [nil] + conversations : conversations
    }
    func target(_ index: Int) -> (Int, Conversation) {
        guard let row = rows.firstIndex(where: { $0?.title == titles[index] }) else {
            NativeCheck.fail("missing \(titles[index]) among \(rows.map { $0?.title ?? "-" })")
        }
        return (row, rows[row]!)
    }
    let firstID = target(0).1.id
    let restoredText = "Synthetic legacy draft"
    var saved = window.savedLayout
    saved.conversations[window.focused.id] = firstID
    saved.composerWorkspace = nil
    saved.composer = .init(text: restoredText, attachments: [])
    window.start(.open(WindowSeed()), scene: saved)
    waitForForkCheck("加载初始合成会话及其旧格式草稿") {
        window.focused.store.loadedConversationID == firstID && window.composer(for: window.focused).submission == restoredText
    }
    let rect = NSRect(x: 0, y: 0, width: 1200, height: 640)
    let container = ForkCheckWindow(contentRect: rect, styleMask: [.borderless], backing: .buffered, defer: false)
    container.isRestorable = false
    container.isReleasedWhenClosed = false
    let root = NSView(frame: rect)
    root.wantsLayer = true
    root.layer?.backgroundColor = NSColor.windowBackgroundColor.cgColor
    let listController = SessionListViewController(window: window)
    let list = listController.view
    list.frame = NSRect(x: 0, y: 0, width: 280, height: rect.height)
    let grid = PaneGridView(window: window, previewEmpty: false)
    grid.frame = NSRect(x: 280, y: 0, width: rect.width - 280, height: rect.height)
    root.addSubview(list)
    root.addSubview(grid)
    container.contentView = root
    grid.apply(window.layout, groups: Set(window.panes.keys))
    defer { container.contentView = nil; container.close(); window.noteWindowClosed() }

    func descendants(_ view: NSView) -> [NSView] { [view] + view.subviews.flatMap(descendants) }
    waitForForkCheck("合成会话列表及编辑区挂载") {
        root.layoutSubtreeIfNeeded()
        container.clickTable = descendants(list).compactMap { $0 as? NSTableView }.first
        let reading = window.focused.reading.table.scrollForCheck
        let input = window.composer(for: window.focused).textView
        return container.clickTable?.numberOfRows == rows.count && descendants(grid).contains { $0 is TabItemView }
            && reading?.window === container && reading?.contentView.bounds.isEmpty == false
            && input?.window === container && input?.enclosingScrollView?.bounds.isEmpty == false
    }
    RunLoop.main.run(until: Date().addingTimeInterval(0.01))
    @discardableResult
    func measure(_ name: String, index: Int, option: Bool = false, addsTab: Bool = false) -> TimeInterval {
        let (row, conversation) = target(index)
        let oldTab = window.focused
        let oldTranscript = oldTab.reading.table.view()
        let oldCount = window.tabCount
        let started = ProcessInfo.processInfo.systemUptime
        container.clickTitle(row: row, modifiers: option ? .option : [])
        let tracking = ProcessInfo.processInfo.systemUptime - started
        let deadline = started + 0.15
        var model: TimeInterval?
        var tab: TimeInterval?
        var editor: TimeInterval?
        repeat {
            if window.focused.store.selectedConversationID == conversation.id {
                if model == nil { model = ProcessInfo.processInfo.systemUptime - started }
                root.layoutSubtreeIfNeeded()
                let views = descendants(grid)
                if tab == nil, views.compactMap({ $0 as? TabItemView }).contains(where: {
                    $0.selected && $0.tab === window.focused && $0.alphaValue > 0 && !$0.visibleRect.isEmpty
                        && $0.accessibilityLabel() == conversation.title
                }) {
                    tab = ProcessInfo.processInfo.systemUptime - started
                }
                if editor == nil, !oldTranscript.isDescendant(of: grid),
                   views.contains(where: { $0.identifier?.rawValue == "conversation-history-loading" && !$0.isHiddenOrHasHiddenAncestor && !$0.visibleRect.isEmpty }) {
                    editor = ProcessInfo.processInfo.systemUptime - started
                }
            }
            if tab != nil, editor != nil { break }
            RunLoop.main.run(until: Date().addingTimeInterval(0.001))
        } while ProcessInfo.processInfo.systemUptime < deadline
        FileHandle.standardError.write(Data(String(format: "MEASURE %@ tracking %.1f ms, model %.1f ms, tab %.1f ms, editor %.1f ms (system double-click %.1f ms)\n",
            name, tracking * 1000, (model ?? -1) * 1000, (tab ?? -1) * 1000, (editor ?? -1) * 1000, NSEvent.doubleClickInterval * 1000).utf8))
        NativeCheck.require(window.tabCount == oldCount + (addsTab ? 1 : 0))
        NativeCheck.require(max(tab ?? .infinity, editor ?? .infinity) < 0.15, "标签标题及编辑区加载状态须在 150ms 内可见：\(name)")
        NativeCheck.require(window.focused.store.pendingConversationID == conversation.id
                     && window.focused.store.loadedConversationID != conversation.id, "呈现目标时其历史仍在读取")
        if option {
            RunLoop.main.run(until: Date().addingTimeInterval(0.04))
            if let bitmap = root.bitmapImageRepForCachingDisplay(in: root.bounds) {
                root.cacheDisplay(in: root.bounds, to: bitmap)
                try! bitmap.representation(using: .png, properties: [:])!.write(to: output.appendingPathComponent("sidebar-click-\(name).png"))
            }
        }
        return started
    }
    func waitForHistory(_ index: Int, tab: ConversationTab, clickedAt: TimeInterval) {
        let id = target(index).1.id
        waitForForkCheck("历史读取完成") { tab.store.loadedConversationID == id }
        let elapsed = ProcessInfo.processInfo.systemUptime - clickedAt
        NativeCheck.require(elapsed >= 1.5, "须实际经过合成历史延迟")
        FileHandle.standardError.write(Data(String(format: "MEASURE history %d %.1f ms\n", index, elapsed * 1000).utf8))
    }
    measure("normal", index: 1)
    let related = measure("while-reading", index: 2)
    let original = window.focused
    let option = measure("option", index: 3, option: true, addsTab: true)
    let added = window.focused
    let count = window.tabCount
    container.clickTitle(row: target(2).0)
    waitForForkCheck("切回仍在读取的已有标签") { window.focused === original }
    NativeCheck.require(original.store.pendingConversationID == target(2).1.id && window.tabCount == count)
    waitForHistory(3, tab: added, clickedAt: option)
    container.clickTitle(row: target(3).0, modifiers: .option)
    waitForForkCheck("Option 切回已有标签") { window.focused === added }
    NativeCheck.require(window.tabCount == count)
    waitForHistory(2, tab: original, clickedAt: related)
}

@MainActor private func renderForkTreeChecks(window: ConversationWindowModel, output: URL) {
    for dark in [false, true] {
        let appearance = NSAppearance(named: dark ? .darkAqua : .aqua)!
        let controller = SessionListViewController(window: window)
        let host = controller.view
        host.appearance = appearance
        let canvas = SidebarCheckCanvas()
        canvas.appearance = appearance
        canvas.addSubview(host)
        for width: CGFloat in [240, 190, 420, 323] {
            canvas.frame = NSRect(x: 0, y: 0, width: width, height: width == 323 ? 323 : 370)
            host.frame = canvas.bounds
            canvas.layoutSubtreeIfNeeded()
            RunLoop.main.run(until: Date().addingTimeInterval(0.05))
            canvas.layoutSubtreeIfNeeded()
            let table = controller.tableView
            let viewport = controller.scrollView.contentView
            let header = table.view(atColumn: 0, row: 0, makeIfNecessary: true)!
            let root = table.view(atColumn: 0, row: 1, makeIfNecessary: true)!
            for cell in [header, root] {
                let frame = cell.convert(cell.bounds, to: viewport)
                NativeCheck.require(frame.minX == 10 && viewport.bounds.width - frame.maxX == 10,
                             "列表只应保留一层和搜索栏相同的边距，滚动条不计入内容宽度")
            }
            let bitmap = canvas.bitmapImageRepForCachingDisplay(in: canvas.bounds)!
            appearance.performAsCurrentDrawingAppearance { canvas.cacheDisplay(in: canvas.bounds, to: bitmap) }
            let suffix = width == 240 ? "" : "-\(Int(width))"
            let name = "fork-tree-" + (dark ? "dark" : "light") + suffix + ".png"
            try! bitmap.representation(using: .png, properties: [:])!.write(to: output.appendingPathComponent(name))
        }
    }
}
#endif
