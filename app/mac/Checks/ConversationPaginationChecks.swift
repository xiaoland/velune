#if VELUNE_DEV_CHECKS
import AppKit
import Foundation
import VeluneBindings

/// Agents record the resolved directory, so the fixture must not spell it through the /tmp symlink.
private func paginationProject(_ group: Int, agent: URL) -> String {
    let home = agent.deletingLastPathComponent().path
    guard let resolved = realpath(home, nil) else { NativeCheck.fail("分页检查目录不可读") }
    defer { free(resolved) }
    return String(cString: resolved) + "/project-\(group)"
}

/// Claude names each history folder after the encoded working directory; cold rows are placed by it.
private func paginationHistoryFolder(_ group: Int, agent: URL) -> URL {
    let cwd = paginationProject(group, agent: agent)
    let name = String(cwd.map { $0.isASCII && ($0.isLetter || $0.isNumber) ? $0 : "-" })
    return agent.appendingPathComponent("projects/\(name)", isDirectory: true)
}

@MainActor func conversationPaginationChecks() -> Never {
    NSApplication.shared.setActivationPolicy(.prohibited)
    func wait(_ condition: () -> Bool) {
        let deadline = Date().addingTimeInterval(20)
        while !condition(), Date() < deadline { RunLoop.main.run(until: Date().addingTimeInterval(0.01)) }
        NativeCheck.require(condition(), "会话分页检查等待超时")
    }
    let checkingRestoredTabs = CommandLine.arguments.contains("--check-restored-tab-titles")
    let directoryKey = checkingRestoredTabs ? "VELUNE_CHECK_RESTORED_TABS_HOME" : "VELUNE_COMPOSER_CHECK_HOME"
    guard let path = ProcessInfo.processInfo.environment[directoryKey],
          checkingRestoredTabs ? path.hasPrefix("/") : path.hasPrefix("/tmp/") else {
        NativeCheck.fail("分页检查需要专用临时目录")
    }
    let home = URL(fileURLWithPath: path, isDirectory: true)
    let agent = home.appendingPathComponent("agent", isDirectory: true)
    try! FileManager.default.createDirectory(at: agent, withIntermediateDirectories: true)
    for group in 0..<6 {
        let folder = paginationHistoryFolder(group, agent: agent)
        try! FileManager.default.createDirectory(at: home.appendingPathComponent("project-\(group)"), withIntermediateDirectories: true)
        try! FileManager.default.createDirectory(at: folder, withIntermediateDirectories: true)
        for row in 0..<6 {
            let id = String(format: "00000000-0000-4000-8000-%06d%06d", group, row)
            let record: [String: Any] = ["type": "user", "uuid": "u-\(group)-\(row)", "parentUuid": NSNull(),
                "sessionId": id, "cwd": paginationProject(group, agent: agent), "entrypoint": "cli", "timestamp": "2026-01-01T00:00:00Z",
                "message": ["role": "user", "content": "Synthetic group \(group) row \(row)"]]
            var bytes = try! JSONSerialization.data(withJSONObject: record)
            bytes.append(10)
            try! bytes.write(to: folder.appendingPathComponent(id + ".jsonl"))
        }
    }
    // Projects belong to the user's project library; the core adopts explicit legacy projects at startup.
    let organization: [String: Any] = ["schemaVersion": 4, "organization": [
        "readBaselineUnixMs": 0, "conversations": [String](),
        "projects": (0..<6).map { ["primaryFolder": paginationProject($0, agent: agent), "name": "project-\($0)"] },
        "legacyProjectScope": ["folders": (0..<6).map { paginationProject($0, agent: agent) }, "conversations": [String]()],
    ] as [String: Any]]
    try! JSONSerialization.data(withJSONObject: organization)
        .write(to: home.appendingPathComponent("conversation-organization.json"))
    let transport = Transport(stateDirectory: home, resourcesDirectory: Bundle.main.resourceURL!)
    let bootstrap = try! transport.list()
    let gateway = bootstrap.gateways.first?.id ?? "default"
    for var runtime in bootstrap.runtimeInstances where runtime.enabled {
        runtime.enabled = false
        _ = try! transport.upsertRuntime(runtime)
    }
    _ = try! transport.upsertRuntime(RuntimeInstance(enabled: true, id: "synthetic-pagination", name: "分页合成源",
        typeId: .claudeCode, gatewayId: gateway,
        settings: ["binary": "/synthetic/unused-agent", "nodeBinary": "/usr/bin/python3", "agentDir": agent.path]),
        execution: RuntimeExecution(transport: .local, home: .existing(path: home.path), remoteResourcesDirectory: nil))
    let keys = (0..<6).map { index in
        ConversationGroupKey.project(path: bootstrap.conversationProjects
            .first { $0.name == "project-\(index)" }!.path)
    }
    _ = try! transport.setConversationBrowserLimits(ConversationBrowserLimits(page: 2, total: 4))
    _ = try! transport.setConversationBrowserPreferences(ConversationBrowserPreferences(grouping: .project,
        runtimeId: "synthetic-pagination", project: .all,
        collapsed: [keys[3], keys[4]], groupSort: .manual, groupOrder: keys, initiator: .all))
    let initial = try! transport.list()
    let device = DeviceStore(transport: transport)
    device.applyList(initial)
    func loaded(_ index: Int) -> UInt32 {
        guard let group = device.directory.groups.first(where: { $0.key == keys[index] }) else {
            NativeCheck.fail("缺少项目组 \(keys[index])；现有组 \(device.directory.groups.map(\.key)) 项目 \(initial.conversationProjects.map { ($0.path, $0.name ?? "") })")
        }
        return group.loaded
    }
    NativeCheck.require(loaded(0) == 2 && loaded(1) == 2 && loaded(4) == 0 && loaded(5) == 0)
    let original = Set(device.conversations.map(\.id))
    if checkingRestoredTabs {
        checkRestoredTabTitles(device: device, transport: transport, agent: agent)
        exit(0)
    }
    if CommandLine.arguments.contains("--check-palette-search") {
        let target = "synthetic-pagination:00000000-0000-4000-8000-000004000005"
        checkConversationPaletteSearch(device: device, target: target, initialIDs: original)
        exit(0)
    }
    let started = ProcessInfo.processInfo.systemUptime
    device.loadMoreConversations(in: keys[4])
    device.loadMoreConversations(in: keys[4])
    NativeCheck.require(device.directory.loading.contains(keys[4]), "点击后必须立即显示加载状态")
    wait { !device.directory.loading.contains(keys[4]) }
    NativeCheck.require(loaded(4) == 2, "快速重复点击只能受理一页，不能排队两次")
    NativeCheck.require(device.directory.preferences?.collapsed.contains(keys[4]) == false
                 && device.directory.preferences?.collapsed.contains(keys[3]) == true,
                 "只展开被点击的来源组，保留其他组的折叠偏好")
    NativeCheck.require(original.isSubset(of: Set(device.conversations.map(\.id))), "加载另一组不能丢弃已有会话")
    let elapsed = ProcessInfo.processInfo.systemUptime - started
    let unreadGroup = paginationHistoryFolder(5, agent: agent)
    let unavailableGroup = home.appendingPathComponent("unavailable-group-5", isDirectory: true)
    try! FileManager.default.moveItem(at: unreadGroup, to: unavailableGroup)
    device.loadMoreConversations(in: keys[5])
    wait { !device.directory.loading.contains(keys[5]) }
    NativeCheck.require(loaded(5) == 0 && device.directory.groupErrors[keys[5]] != nil && device.directory.groupErrors[keys[4]] == nil,
                 "冷读失败应结束加载并在对应组披露问题")
    try! FileManager.default.moveItem(at: unavailableGroup, to: unreadGroup)
    device.loadMoreConversations(in: keys[5])
    wait { !device.directory.loading.contains(keys[5]) }
    NativeCheck.require(loaded(5) > 0 && loaded(4) == 2 && device.directory.groupErrors[keys[5]] == nil
                 && original.isSubset(of: Set(device.conversations.map(\.id))), "失败后可重试并保留其他组")
    let window = ConversationWindowModel(application: device, kind: .workspace)
    let list = window.aggregated
    list.setFilter(.local)
    let underlyingChoices = device.directory.preferences!
    window.listBrowser.restore(underlyingChoices)
    let deviceKeys = Set(list.sections.map(\.key))
    NativeCheck.require(deviceKeys.contains(keys[0]), "窗口列表必须直接使用核心来源组")
    window.setListGroupsCollapsed(true)
    wait { deviceKeys.isSubset(of: Set(window.listBrowser.collapsed)) }
    NativeCheck.require(try! transport.list().conversationBrowserPreferences == underlyingChoices)
    NativeCheck.require(window.listGroupCollapseDisabledReason(true) != nil
                 && window.listGroupCollapseDisabledReason(false) == nil)
    window.setListGroupsCollapsed(false)
    wait { deviceKeys.isDisjoint(with: window.listBrowser.collapsed) }
    NativeCheck.require(try! transport.list().conversationBrowserPreferences == underlyingChoices)
    window.noteWindowClosed()
    print("PASS Mac grouping persistence: \(deviceKeys.count) source groups collapsed and expanded through the real core")

    if let output = ProcessInfo.processInfo.environment["VELUNE_CHECK_OUTPUT"] {
        let size = NSSize(width: 360, height: 248)
        for dark in [false, true] {
            let appearance = NSAppearance(named: dark ? .darkAqua : .aqua)!
            let host = NSView(frame: NSRect(origin: .zero, size: size))
            let samples: [(UInt32, UInt32, Bool, String?, String?)] = [
                (2, 6, false, nil, nil), (1, 6, false, nil, "合成设备"),
                (0, 36, true, nil, nil), (0, 36, false, "这个分组暂时无法读取。", nil),
            ]
            var requests = 0
            for (index, sample) in samples.enumerated() {
                let cell = SessionListAuxiliaryCell(frame: NSRect(x: 16, y: 174 - 48 * index, width: 328, height: 48))
                cell.page(loaded: sample.0, total: sample.1, loading: sample.2, error: sample.3,
                          source: sample.4) { requests += 1 }
                host.addSubview(cell)
                if let button = cell.subviews.flatMap({ $0.subviews }).flatMap({ $0.subviews }).compactMap({ $0 as? NSButton }).first,
                   !button.isHidden { button.performClick(nil) }
            }
            NativeCheck.require(requests == 3, "分页和重试按钮委托加载动作，加载中不重复派发")
            host.appearance = appearance
            host.frame = NSRect(origin: .zero, size: size)
            host.layoutSubtreeIfNeeded()
            let bitmap = host.bitmapImageRepForCachingDisplay(in: host.bounds)!
            appearance.performAsCurrentDrawingAppearance { host.cacheDisplay(in: host.bounds, to: bitmap) }
            try! bitmap.representation(using: .png, properties: [:])!.write(to:
                URL(fileURLWithPath: output).appendingPathComponent("pagination-\(dark ? "dark" : "light").png"))
        }
    }
    NativeCheck.require(!NSApp.isActive && NSApp.windows.isEmpty, "分页检查不能创建或激活界面")
    FileHandle.standardError.write(Data("PASS Mac pagination: source-fold preparation, immediate loading, duplicate click coalescing, existing rows retained, failure/retry; first page \(elapsed)s; no windows or model calls\n".utf8))
    exit(0)
}

@MainActor private func checkRestoredTabTitles(device: DeviceStore, transport: Transport, agent: URL) {
    let runtime = "synthetic-pagination"
    let nativeID = "00000000-0000-4000-8000-000004000005"
    let offPageID = "\(runtime):\(nativeID)"
    let nextOffPageID = runtime + ":00000000-0000-4000-8000-000005000004"
    let missingID = runtime + ":00000000-0000-4000-8000-000099000099"
    let listed = device.conversations[0]
    transport.beforeConversationReadForCheck = { id in
        NativeCheck.require(id != offPageID && id != nextOffPageID, "后台标签补标题不得读取完整历史")
    }
    defer { transport.beforeConversationReadForCheck = nil }
    NativeCheck.require(!device.conversations.contains { $0.id == offPageID || $0.id == nextOffPageID },
                 "夹具必须将目标会话排除在恢复时可见的列表首屏之外")
    let pane = UUID(), draftTab = UUID(), listedTab = UUID(), offPageTab = UUID(), nextOffPageTab = UUID(), missingTab = UUID()
    let saved = SavedWindowLayout(layout: .pane(pane),
        panes: [pane: .init(tabs: [draftTab, listedTab, offPageTab, nextOffPageTab, missingTab], selected: draftTab)],
        conversations: [listedTab: listed.id, offPageTab: offPageID, nextOffPageTab: nextOffPageID, missingTab: missingID],
        focused: pane, tools: ToolWindowLayout(), pinned: false)
    let restored = ConversationWindowModel(application: device, kind: .workspace)
    restored.start(.open(WindowSeed()), scene: saved)
    defer { restored.noteWindowClosed() }
    let listedItem = TabItemView(tab: NativeCheck.unwrap(restored.editors[listedTab], "未恢复首页标签"), bar: nil, model: restored)
    let offPage = NativeCheck.unwrap(restored.editors[offPageTab] as? ConversationTab, "未恢复首个跨页标签")
    let offPageItem = TabItemView(tab: offPage, bar: nil, model: restored)
    let nextOffPage = NativeCheck.unwrap(restored.editors[nextOffPageTab] as? ConversationTab, "未恢复第二个跨页标签")
    let nextOffPageItem = TabItemView(tab: nextOffPage, bar: nil, model: restored)
    let missingItem = TabItemView(tab: NativeCheck.unwrap(restored.editors[missingTab], "未恢复会话缺失的标签"), bar: nil, model: restored)
    listedItem.refresh()
    offPageItem.refresh()
    nextOffPageItem.refresh()
    missingItem.refresh()
    NativeCheck.require(listedItem.label.stringValue == listed.title, "首屏内的未聚焦标签须立刻显示真实标题")
    NativeCheck.require(restored.focused.title == L10n.text("新会话"), "无会话 ID 的新标签保留原来的新会话标题")
    func waitForTitle(_ item: TabItemView, _ expected: String) {
        let deadline = Date().addingTimeInterval(8)
        while item.label.stringValue != expected, Date() < deadline {
            RunLoop.main.run(until: Date().addingTimeInterval(0.02))
        }
        NativeCheck.require(item.label.stringValue == expected, "后台标签预期标题为 \(expected)，实际为 \(item.label.stringValue)")
        NativeCheck.require(restored.focused.id == draftTab && offPage.store.loadedConversationID == nil
                     && nextOffPage.store.loadedConversationID == nil,
                     "补齐标签标题不能激活后台标签或装载会话历史")
    }
    waitForTitle(offPageItem, "Synthetic group 4 row 5")
    waitForTitle(nextOffPageItem, "Synthetic group 5 row 4")
    waitForTitle(missingItem, L10n.text("会话已不可用"))
    // Simulate a change made by the source. The real directory feed must wake the tab.
    let source = paginationHistoryFolder(4, agent: agent).appendingPathComponent("\(nativeID).jsonl")
    let renamedTitle = "Renamed off-page tab"
    var updated = try! JSONSerialization.data(withJSONObject: [
        "type": "custom-title", "sessionId": nativeID, "customTitle": renamedTitle,
    ])
    updated.append(10)
    let writer = try! FileHandle(forWritingTo: source)
    _ = try! writer.seekToEnd()
    try! writer.write(contentsOf: updated)
    try! writer.close()
    waitForTitle(offPageItem, renamedTitle)

    let checkpoint = try! SavedWindowLayout.decodeSaved(JSONEncoder().encode(restored.savedLayout))
    let coldDevice = DeviceStore(transport: transport)
    let coldWindow = ConversationWindowModel(application: coldDevice, kind: .workspace)
    coldWindow.start(.open(WindowSeed()), scene: checkpoint)
    let coldTab = coldWindow.editors[offPageTab] as! ConversationTab
    NativeCheck.require(coldDevice.conversations.isEmpty && coldTab.title == renamedTitle
                 && coldTab.store.loadedConversationID == nil, "持久化的标题须在侧栏和历史就绪前显示")
    coldWindow.noteWindowClosed()

    try! FileManager.default.removeItem(at: source)
    waitForTitle(offPageItem, L10n.text("会话已不可用"))
    print("PASS restored tab titles: visible, off-page, renamed and missing conversations with background history unopened")
}
#endif
