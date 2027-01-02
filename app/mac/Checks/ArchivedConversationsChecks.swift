#if VELUNE_DEV_CHECKS
import AppKit
import Combine
import Foundation
import VeluneBindings

@MainActor private final class ArchivedCheckWindow: NSWindow {
    override var canBecomeKey: Bool { false }
    override var canBecomeMain: Bool { false }
    private func refuse() -> Never { fatalError("Archive content check must not present a window") }
    override func makeKey() { refuse() }
    override func makeMain() { refuse() }
    override func orderFront(_ sender: Any?) { refuse() }
    override func orderBack(_ sender: Any?) { refuse() }
    override func makeKeyAndOrderFront(_ sender: Any?) { refuse() }
    override func orderFrontRegardless() { refuse() }
    override func order(_ place: NSWindow.OrderingMode, relativeTo otherWin: Int) {
        if place != .out { refuse() }
        super.order(place, relativeTo: otherWin)
    }
}

@MainActor func archivedConversationsChecks() -> Never {
    NSApplication.shared.setActivationPolicy(.prohibited)
    guard let path = ProcessInfo.processInfo.environment["VELUNE_COMPOSER_CHECK_HOME"], path.hasPrefix("/tmp/"),
          let outputPath = ProcessInfo.processInfo.environment["VELUNE_CHECK_OUTPUT"], outputPath.hasPrefix("/tmp/") else {
        fatalError("归档检查需要私有合成目录")
    }
    let home = URL(fileURLWithPath: path, isDirectory: true)
    let output = URL(fileURLWithPath: outputPath, isDirectory: true)
    var activation: Notification.Name?
    let observers = [NSApplication.didBecomeActiveNotification, NSWindow.didBecomeKeyNotification, NSWindow.didBecomeMainNotification].map { event in
        NotificationCenter.default.addObserver(forName: event, object: nil, queue: .main) { note in
            if activation == nil { activation = note.name }
        }
    }
    defer { for observer in observers { NotificationCenter.default.removeObserver(observer) } }
    func safe() {
        precondition(activation == nil, "Archive content check must stay in the background")
        precondition(NSApp.activationPolicy() == .prohibited && !NSApp.isActive && !NSRunningApplication.current.isActive)
        precondition(NSWorkspace.shared.frontmostApplication?.processIdentifier != ProcessInfo.processInfo.processIdentifier)
        precondition(NSApp.windows.allSatisfy { !$0.isVisible && !$0.isKeyWindow && !$0.isMainWindow })
    }
    safe()
    func wait(_ label: String, _ condition: () -> Bool) {
        let deadline = Date().addingTimeInterval(30)
        while !condition(), Date() < deadline { RunLoop.main.run(until: Date().addingTimeInterval(0.01)); safe() }
        precondition(condition(), "归档检查超时：\(label)")
    }
    func executable(_ name: String) -> String {
        for folder in (ProcessInfo.processInfo.environment["PATH"] ?? "").split(separator: ":") {
            let candidate = URL(fileURLWithPath: String(folder)).appendingPathComponent(name).path
            if FileManager.default.isExecutableFile(atPath: candidate) { return candidate }
        }
        fatalError("归档检查需要已安装的 \(name)")
    }
    let pi = executable("pi"), node = executable("node")
    let agent = home.appendingPathComponent("agent", isDirectory: true)
    try! FileManager.default.createDirectory(at: agent, withIntermediateDirectories: true)
    let main = home.appendingPathComponent("check-repo", isDirectory: true)
    let linked = home.appendingPathComponent("check-linked", isDirectory: true)
    try! FileManager.default.createDirectory(at: main, withIntermediateDirectories: true)
    func git(_ args: [String]) {
        let process = Process()
        process.executableURL = URL(fileURLWithPath: "/usr/bin/git")
        process.currentDirectoryURL = main
        process.arguments = args
        try! process.run()
        process.waitUntilExit()
        precondition(process.terminationStatus == 0)
    }
    git(["init"])
    git(["-c", "user.name=Fixture", "-c", "user.email=fixture@example.test",
         "commit", "--allow-empty", "-m", "fixture"])
    git(["worktree", "add", "-b", "archive-topic", linked.path])
    let runtimeID = "synthetic-archives"
    var files: [String: URL] = [:]
    for index in 0..<9 {
        let folder = agent.appendingPathComponent("sessions/project-\(index % 2)", isDirectory: true)
        try! FileManager.default.createDirectory(at: home.appendingPathComponent("project-\(index % 2)"), withIntermediateDirectories: true)
        try! FileManager.default.createDirectory(at: folder, withIntermediateDirectories: true)
        let id = String(format: "10000000-0000-4000-8000-%012d", index)
        let title = index == 8 ? "ArchiveNeedle 未加载页的合成归档会话" : "合成归档 \(index)：" + String(repeating: "长标题用于检查窄窗截断与布局 ", count: 12)
        let records: [[String: Any]] = [
            ["type": "session", "version": 3, "id": id, "cwd": index == 8 ? linked.path : home.appendingPathComponent("project-\(index % 2)").path, "timestamp": "2026-01-01T00:00:00Z"],
            ["type": "message", "id": "user-\(index)", "parentId": NSNull(), "timestamp": "2026-01-01T00:00:00Z",
             "message": ["role": "user", "content": [["type": "text", "text": title]], "timestamp": 1767225600000]],
            ["type": "session_info", "id": "name-\(index)", "parentId": "user-\(index)", "timestamp": "2026-01-01T00:00:00Z", "name": title]
        ]
        var bytes = Data()
        for record in records { bytes.append(try! JSONSerialization.data(withJSONObject: record)); bytes.append(10) }
        let file = folder.appendingPathComponent(id + ".jsonl")
        try! bytes.write(to: file)
        files["\(runtimeID):pi-session:\(id)"] = file
    }
    // Projects belong to the user's project library; the core adopts explicit legacy projects at startup.
    let organization: [String: Any] = ["schemaVersion": 4, "organization": [
        "readBaselineUnixMs": 0, "conversations": [String](),
        "projects": (0..<2).map { ["primaryFolder": home.appendingPathComponent("project-\($0)").path, "name": "project-\($0)"] },
        "legacyProjectScope": ["folders": (0..<2).map { home.appendingPathComponent("project-\($0)").path }, "conversations": [String]()],
    ] as [String: Any]]
    try! JSONSerialization.data(withJSONObject: organization)
        .write(to: home.appendingPathComponent("conversation-organization.json"))
    let transport = Transport(stateDirectory: home, resourcesDirectory: Bundle.main.resourceURL!)
    let bootstrap = try! transport.list()
    let projectOne = bootstrap.conversationProjects.first { $0.name == "project-1" }!.path
    for var runtime in bootstrap.runtimeInstances where runtime.enabled {
        runtime.enabled = false; _ = try! transport.upsertRuntime(runtime)
    }
    _ = try! transport.upsertRuntime(RuntimeInstance(enabled: true, id: runtimeID, name: "合成 Pi", typeId: .pi,
        gatewayId: bootstrap.gateways.first?.id ?? "default",
        settings: ["binary": pi, "nodeBinary": node, "agentDir": agent.path]),
        execution: RuntimeExecution(transport: .local, home: .existing(path: home.path), remoteResourcesDirectory: nil))
    var preferences = bootstrap.conversationBrowserPreferences
    preferences.initiator = .all
    _ = try! transport.setConversationBrowserPreferences(preferences)
    let all = try! transport.list().conversations.map(BindingMapping.listed).filter { $0.runtimeID == runtimeID }
    precondition(Set(all.map(\.id)) == Set(files.keys), "必须按 SDK ID 发现九个合成原生会话")
    _ = try! transport.organizeConversations(all.map { ConversationReference(runtimeId: $0.runtimeID, conversationId: $0.id, nativeReadState: $0.nativeReadState) }, .archive)
    _ = try! transport.setConversationBrowserLimits(ConversationBrowserLimits(page: 2, total: 2))
    let device = DeviceStore(transport: transport)
    device.applyList(try! transport.list())
    let originalPreferences = device.directory.preferences
    precondition(device.conversations.isEmpty && !device.directory.showsArchived)
    let model = ArchivedConversationsModel(source: device)
    var completed: [Set<String>] = []
    let watch = model.completed.sink { completed.append($0) }
    do {
        let deviceQueueBlocked = DispatchSemaphore(value: 0)
        let releaseDeviceQueue = DispatchSemaphore(value: 0)
        defer { releaseDeviceQueue.signal() }
        device.performOnQueue {
            deviceQueueBlocked.signal()
            releaseDeviceQueue.wait()
        }
        precondition(deviceQueueBlocked.wait(timeout: .now() + 3) == .success)
        model.start()
        model.refreshOnActivation()
        wait("设备队列繁忙时仍可打开归档", { model.ready && !model.isLoading })
    }
    precondition(model.conversations.count == 2 && model.conversations.allSatisfy(\.archived))
    let previewed = model.conversations.first!.id
    do {
        let browser = ArchivedConversationsWindowController(model: model)
        let host = AuxiliaryWindowController(kind: .archivedConversations, content: browser, onClose: {})
        browser.view.layoutSubtreeIfNeeded()
        let id = model.conversations.first!.id
        let index = browser.table.rows.firstIndex { $0.id == id }!
        browser.table.selectRowIndexes(IndexSet(integer: index), byExtendingSelection: false)
        browser.table.keyDown(with: listCheckKey(host.window!, code: 49, text: " "))
        precondition(host.previewModelForCheck?.sheetTab?.store.selectedConversationID == id,
                     "Space must preview the archived result by its original device and ID")
        host.previewModelForCheck?.closeSheet()
        host.window?.close()
    }
    let firstPage = Set(model.conversations.map(\.id))
    let cold = all.first { !firstPage.contains($0.id) }!
    let coldTitle = cold.title
    model.searchText = coldTitle
    model.search(); wait("跨页标题搜索", { !model.isLoading })
    precondition(model.conversations.contains { $0.id == cold.id }, "标题搜索必须找到尚未加载的归档")
    model.searchText = ""; model.search(); wait("清空搜索", { !model.isLoading })
    let filterEntered = DispatchSemaphore(value: 0), filterRelease = DispatchSemaphore(value: 0)
    device.performOnQueue { filterEntered.signal(); _ = filterRelease.wait(timeout: .now() + 15) }
    precondition(filterEntered.wait(timeout: .now() + 3) == .success)
    model.browser.project = .path(projectOne); model.setPreferences()
    model.search(); filterRelease.signal()
    wait("筛选与搜索串行回执", { !model.isLoading })
    precondition(model.browser.project == .path(projectOne), "迟到搜索不能回滚筛选偏好")
    precondition(!model.conversations.isEmpty && model.conversations.allSatisfy { $0.project == projectOne })
    model.browser.project = .all; model.setPreferences(); wait("清除筛选", { !model.isLoading })
    let group = model.groups.first { $0.loaded < $0.total }!
    model.loadMore(group.key); wait("分页", { !model.isLoading })
    precondition(model.conversations.count > 2 && firstPage.isSubset(of: Set(model.conversations.map(\.id))))
    // The core always sends the conversation open in a window; the shared list projection hides it while it is archived.
    precondition(device.conversations.allSatisfy { $0.archived && $0.id == previewed } && device.directory.groups.allSatisfy { $0.total == 0 }
                 && !device.directory.showsArchived && device.directory.preferences == originalPreferences,
                 "独立归档的模式、筛选、搜索和分页不能污染主列表：会话 \(device.conversations.map { ($0.id, $0.title, $0.archived) })，预览过 \(previewed)，搜索过 \(cold.id)，归档模式 \(device.directory.showsArchived)，筛选 \(String(describing: device.directory.preferences))，原筛选 \(String(describing: originalPreferences))")

    let cancelled = model.conversations[0]
    let blocked = DispatchSemaphore(value: 0), release = DispatchSemaphore(value: 0)
    device.performOnQueue { blocked.signal(); _ = release.wait(timeout: .now() + 15) }
    precondition(blocked.wait(timeout: .now() + 3) == .success)
    model.unarchive([cancelled])
    let request = device.directory.management.last!
    precondition(!request.running && device.cancelConversationManagement(request.id))
    release.signal()
    model.refresh(); wait("取消后重读", { !model.isLoading })
    precondition(model.conversations.contains { $0.id == cancelled.id } && completed.isEmpty,
                 "取消排队操作应保留归档与选中完成事件")

    let unarchived = model.conversations.first { $0.worktreeBranch != "archive-topic" }!
    model.unarchive([unarchived])
    wait("取消归档与主列表刷新", { device.directory.management.isEmpty && !model.isLoading && device.conversations.contains { $0.id == unarchived.id } })
    precondition(completed.last == [unarchived.id] && !model.conversations.contains { $0.id == unarchived.id })
    let deleted = model.conversations.first { $0.worktreeBranch != "archive-topic" }!
    precondition(model.canDelete(deleted), "原生合成会话应可删除")
    model.delete([deleted])
    wait("原生删除", { device.directory.management.isEmpty && !model.isLoading && !model.conversations.contains { $0.id == deleted.id } })
    precondition(completed.last == [deleted.id] && device.directory.deletedIDs.contains(deleted.id))
    let deletedFile = files[deleted.id]!
    precondition(!FileManager.default.fileExists(atPath: deletedFile.path))
    let failureTarget = model.conversations[0]
    var unavailable = failureTarget; unavailable.runtimeID = "synthetic-runtime-removed"
    let completedBeforeFailure = completed
    model.delete([unavailable])
    precondition(device.directory.management.isEmpty && !model.isLoading
                 && model.operationError == L10n.text("请选择仍在归档中的会话。"),
                 "会话来源变化时应提示重新选择，且不得派发删除")
    precondition(model.conversations.contains { $0.id == failureTarget.id } && completed == completedBeforeFailure,
                 "失败应保留归档，且不能清除失败项的选择")

    let dark = CommandLine.arguments.contains("--archived-check-dark")
    NSApp.appearance = NSAppearance(named: dark ? .darkAqua : .aqua)
    var states: [String] = []
    func render(_ name: String, model renderedModel: ArchivedConversationsModel, width: CGFloat,
                groupedSnapshot: ConfigurationSnapshot? = nil) {
        let controller = ArchivedConversationsWindowController(model: renderedModel)
        let host = controller.view
        host.frame = NSRect(x: 0, y: 0, width: width, height: 520)
        let window = ArchivedCheckWindow(contentRect: host.frame, styleMask: [.borderless], backing: .buffered, defer: true)
        window.isReleasedWhenClosed = false; window.isRestorable = false
        let canvas = EnvironmentSurface(frame: host.frame)
        window.contentView = canvas
        canvas.fill(with: host)
        host.layoutSubtreeIfNeeded(); RunLoop.main.run(until: Date().addingTimeInterval(0.15)); host.layoutSubtreeIfNeeded(); safe()
        let bitmap = canvas.bitmapImageRepForCachingDisplay(in: canvas.bounds)!
        canvas.cacheDisplay(in: canvas.bounds, to: bitmap)
        try! bitmap.representation(using: .png, properties: [:])!.write(to: output.appendingPathComponent("archived-\(name)-\(dark ? "dark" : "light").png"))
        func visibleButton(_ title: String) -> NSButton? {
            nativeCheckViews(host).compactMap { $0 as? NSButton }.first { $0.title == title && !$0.isHiddenOrHasHiddenAncestor }
        }
        if name == "content-narrow" {
            let table = controller.table
            let scroll = table.enclosingScrollView!
            let bounds = scroll.convert(scroll.bounds, to: host)
            let indices = table.rows.indices.filter { i in renderedModel.conversations.contains { $0.id == table.rows[i].id } }
            precondition(indices.count >= 2 && visibleButton(L10n.text("取消归档")) == nil, "未选择时不应显示批量操作")
            for count in [1, 2, 0] {
                table.selectRowIndexes(IndexSet(indices.prefix(count)), byExtendingSelection: false)
                host.layoutSubtreeIfNeeded()
                precondition((visibleButton(L10n.text("打开会话")) != nil) == (count == 1), "只在单选时提供打开会话")
                precondition((visibleButton(L10n.text("取消归档")) != nil) == (count > 0), "选择后应能取消归档")
                precondition(scroll.convert(scroll.bounds, to: host) == bounds, "切换选择不能挤动归档列表")
                if count > 0 { SettingsRedesignCheck.capture(window, to: output, as: "archived-selected-\(count)") }
            }
        }
        if name == "no-matches" {
            guard let clear = visibleButton(L10n.text("清除搜索")) else { preconditionFailure("没有匹配时应能直接清除搜索") }
            clear.performClick(nil)
            precondition(renderedModel.searchText.isEmpty, "清除后不应沿用隐藏的查询")
        }
        if var groupedSnapshot {
            guard let disclosure = nativeCheckViews(host).compactMap({ $0 as? DisclosureRow }).first else {
                preconditionFailure("按项目列出归档会话时应显示分组折叠行")
            }
            SettingsRedesignCheck.capture(window, to: output, as: "archived-disclosure-expanded")
            disclosure.setHoveredForCheck(true)
            SettingsRedesignCheck.capture(window, to: output, as: "archived-disclosure-hover")
            disclosure.setHoveredForCheck(false)
            precondition(window.makeFirstResponder(disclosure) && window.firstResponder === disclosure)
            SettingsRedesignCheck.capture(window, to: output, as: "archived-disclosure-focus")
            disclosure.performClick(nil)
            groupedSnapshot.conversationBrowserPreferences = renderedModel.browser.preferences
            renderedModel.apply(groupedSnapshot)
            SettingsRedesignCheck.capture(window, to: output, as: "archived-disclosure-collapsed")
            precondition(controller.table.rows.contains { $0.disclosed == false }, "归档分组标题应可收起会话")
        }
        states.append(name); window.contentView = nil; window.close()
        renderedModel.stop(); RunLoop.main.run(until: Date().addingTimeInterval(0.05)); safe()
    }
    let preview = DeviceStore.preview()
    let projected = ArchivedConversationsModel(source: preview)
    let visualTransport = transport.clientView("archive-visual-snapshot")
    let archiveSnapshot = try! visualTransport.showArchivedConversations(true)
    preview.applyList(archiveSnapshot)
    projected.apply(archiveSnapshot)
    render("content-wide", model: projected, width: 900)
    render("content-narrow", model: projected, width: 600)
    var groupedPreferences = archiveSnapshot.conversationBrowserPreferences
    groupedPreferences.grouping = .project
    let groupedSnapshot = try! visualTransport.setConversationBrowserPreferences(groupedPreferences)
    precondition(groupedSnapshot.conversations.contains { $0.project != nil && $0.group == .project(path: $0.project) })
    projected.browser.restore(groupedSnapshot.conversationBrowserPreferences)
    projected.apply(groupedSnapshot)
    render("content-by-project", model: projected, width: 600, groupedSnapshot: groupedSnapshot)
    try! visualTransport.close()
    let empty = ArchivedConversationsModel(source: preview)
    render("empty", model: empty, width: 600)
    empty.searchText = "无匹配的合成标题"
    render("no-matches", model: empty, width: 600)
    render("operation-error", model: model, width: 760)
    model.start(); wait("重开独立归档", { model.ready && !model.isLoading })
    let closingTarget = model.conversations.first { $0.worktreeBranch != "archive-topic" }!
    let closingEntered = DispatchSemaphore(value: 0), closingRelease = DispatchSemaphore(value: 0)
    device.performOnQueue { closingEntered.signal(); _ = closingRelease.wait(timeout: .now() + 15) }
    precondition(closingEntered.wait(timeout: .now() + 3) == .success)
    model.unarchive([closingTarget]); model.stop(); closingRelease.signal()
    wait("关窗后排队管理完成", { device.directory.management.isEmpty && device.conversations.contains { $0.id == closingTarget.id } })
    precondition(completed.last == [closingTarget.id], "关窗不应丢弃设备管理完成回执")
    var mainAfterClose: ConfigurationSnapshot?
    device.performOnQueue {
        let value = try! transport.list()
        DispatchQueue.main.async { mainAfterClose = value }
    }
    wait("关闭独立视图后主核心读取", { mainAfterClose != nil })
    precondition(mainAfterClose!.conversations.contains { $0.conversation.id == unarchived.id })
    precondition(!model.ready, "关窗后的迟到管理回执不能重新打开归档视图")
    model.start(); wait("打开归档工作树检查", { model.ready && !model.isLoading })
    do {
        model.searchText = "ArchiveNeedle"
        model.search()
        wait("归档工作树元数据", {
            !model.isLoading && model.conversations.contains { $0.worktreeBranch == "archive-topic" }
        })
        let item = model.conversations.first { $0.worktreeBranch == "archive-topic" }!
        let controller = ArchivedConversationsWindowController(model: model)
        _ = controller.view
        let row = controller.table.rows.first { $0.id == item.id }!
        let annotations = [row.detail, row.footnote, row.trailing, row.help].compactMap { $0 }.joined()
        precondition(annotations.contains("check-linked") && annotations.contains("archive-topic"),
                     "归档行必须标注工作树名称与分支")
        let menu = controller.table.contextMenu?(item.id)
        let root = menu?.items.filter { !$0.isSeparatorItem } ?? []
        precondition(root.count <= 8 && root.first?.title == L10n.text("取消归档") && root.last?.title == L10n.text("删除…"),
                     "归档菜单应将恢复作为主动作，删除放在末尾")
        precondition(!root.contains { $0.title == L10n.text("添加到我的项目") || $0.title == L10n.text("从我的项目移除") },
                     "项目由用户资料库拥有，归档行不再有纳入或移除项目的菜单项")
        model.stop()
    }
    safe(); withExtendedLifetime(watch) {}
    let receipt: [String: Any] = ["states": states, "dark": dark, "realModelCalls": 0, "piBinary": pi, "nodeBinary": node,
        "crossPageTitleSearch": true, "mainBrowserIsolation": true, "queuedCancellationRetainsArchive": true,
        "unarchiveRefreshesMain": true, "nativeDeleteRemovesJSONL": true, "failurePreservesRowAndCompletion": true,
        "pendingManagementSurvivesClose": true, "derivedClosePreservesMainCore": true, "foregroundUnchanged": true, "systemChromeVerified": false]
    try! JSONSerialization.data(withJSONObject: receipt, options: [.prettyPrinted, .sortedKeys]).write(to: output.appendingPathComponent("archived-check.json"))
    print("PASS archived conversations: real native fixture, cross-page title search, isolated browsing, queued cancel, unarchive, native delete, failure, derived close, \(states.count) offscreen states")
    exit(0)
}
#endif
