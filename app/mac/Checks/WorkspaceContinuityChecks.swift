#if VELUNE_DEV_CHECKS
import AppKit
import Combine
import Foundation
import VeluneBindings

@MainActor func workspaceRecoveryChecks(home: URL) {
    workspaceNavigationChecks(home: home)
    windowIntentRecoveryChecks(home: home)
    func note(_ text: String) { FileHandle.standardError.write(Data((text + "\n").utf8)) }
    try! workspaceColdOpeningChecks(home: home)
    let device = DeviceStore.preview()
    do {
        let peer = DeviceStore.preview(peerID: "synthetic-peer")
        let window = ConversationWindowModel(application: device, kind: .workspace)
        window.start(.open(WindowSeed(conversationID: "sample-1")))
        window.open(peer.address(of: "sample-1"))
        precondition(window.focused.store.device === peer && window.focused.store.loadedConversationID == "sample-1",
                     "另一台设备的同名会话编号不能复用本机标签")
        precondition(window.tab(showing: device.address(of: "sample-1")) != nil)
        let remote = window.focused
        window.openComposerSheet(peer.address(of: "sample-1"))
        window.openComposerSheetConversation()
        precondition(window.focused === remote, "快捷输入打开会话必须回到相同设备的标签页")
        window.openComposerSheet(peer.address(of: "sample-2"))
        window.openComposerSheetConversation()
        precondition(window.focused.store.loadedAddress == peer.address(of: "sample-2"),
                     "从快捷输入新建标签页时应保留远端设备")
        guard let next = remote.store.nextTurn else { fatalError("侧聊缺少执行目标") }
        let side = SideChatTarget(source: peer.address(of: "sample-1"),
                                  title: "synthetic", opening: .create(next))
        let sideStore = ConversationStore(sideChat: side)
        precondition(sideStore.device === peer && side.source != device.address(of: "sample-1"))
        sideStore.close()
        note("PASS conversation tabs, composer sheets and side chats preserve source device")
    }
    let local = ConversationWindowModel(application: device, kind: .workspace)
    let source = ConversationWindowModel(application: DeviceStore.preview(peerID: "synthetic-peer"), kind: .workspace)
    let directory = home.appendingPathComponent("workspace-device-check", isDirectory: true)
    let journal = WindowWorkspaceJournal(directory: directory) { fatalError($0) }
    let localID = UUID().uuidString, remoteID = UUID().uuidString
    let localLayout = local.savedLayout, remoteLayout = source.savedLayout
    journal.save(localLayout, id: localID)
    journal.save(remoteLayout, id: remoteID)
    journal.flush()
    let snapshots = directory.appendingPathComponent("mac-window-workspaces", isDirectory: true)
    try! FileManager.default.setAttributes([.modificationDate: Date(timeIntervalSince1970: 1)], ofItemAtPath: snapshots.appendingPathComponent(localID + ".json").path)
    try! FileManager.default.setAttributes([.modificationDate: Date(timeIntervalSince1970: 2)], ofItemAtPath: snapshots.appendingPathComponent(remoteID + ".json").path)
    precondition(journal.restore(.exactOrLatest(UUID().uuidString)) == localLayout,
                 "本机回退不能读取更新的远端窗口布局")
    precondition(journal.restore(.exact(localID)) == localLayout)
    precondition(journal.restore(.exact(remoteID)) == nil)
    precondition(journal.restore(.exact(remoteID), device: "synthetic-peer") == remoteLayout)
    precondition(journal.restore(.exactOrLatest(UUID().uuidString), device: "another-peer") == nil)
    let leftPane = UUID(), rightPane = UUID()
    let leftTab = UUID(), rightTabs = [UUID(), UUID()]
    var multiPane = localLayout
    multiPane.layout = .split(PaneSplit(axis: .horizontal, children: [.pane(leftPane), .pane(rightPane)], fractions: [0.5, 0.5]))
    multiPane.panes = [
        leftPane: .init(tabs: [leftTab], selected: leftTab),
        rightPane: .init(tabs: rightTabs, selected: rightTabs[0]),
    ]
    multiPane.conversations = [leftTab: "synthetic-left", rightTabs[0]: "synthetic-right-a", rightTabs[1]: "synthetic-right-b"]
    multiPane.focused = rightPane
    let multiPaneID = UUID().uuidString
    let multiPaneDirectory = home.appendingPathComponent("workspace-multipane-check", isDirectory: true)
    let multiPaneJournal = WindowWorkspaceJournal(directory: multiPaneDirectory) { fatalError($0) }
    multiPaneJournal.save(multiPane, id: multiPaneID)
    multiPaneJournal.flush()
    precondition(multiPaneJournal.restore(.exact(multiPaneID)) == multiPane,
                 "不同标签数的多 pane UUID 字典经真实 journal 重开后仍保持身份与顺序")
    var legacyLayout = remoteLayout
    legacyLayout.windowDevice = nil
    let legacyID = UUID().uuidString
    journal.save(legacyLayout, id: legacyID)
    journal.flush()
    try! FileManager.default.setAttributes([.modificationDate: Date(timeIntervalSince1970: 3)], ofItemAtPath: snapshots.appendingPathComponent(legacyID + ".json").path)
    precondition(journal.restore(.exactOrLatest(UUID().uuidString)) == localLayout,
                 "旧快照缺设备身份时不能猜作本机latest")
    precondition(journal.restore(.exact(legacyID), device: "synthetic-peer") == legacyLayout,
                 "旧快照保留显式scene身份恢复入口")
    let legacyFormatID = UUID().uuidString
    var legacyFormat = try! JSONSerialization.jsonObject(with: JSONEncoder().encode(localLayout)) as! [String: Any]
    legacyFormat.removeValue(forKey: "schemaVersion")
    let legacyBytes = try! JSONSerialization.data(withJSONObject: legacyFormat, options: [.sortedKeys])
    let legacyFile = snapshots.appendingPathComponent(legacyFormatID + ".json")
    try! legacyBytes.write(to: legacyFile)
    precondition(journal.restore(.exact(legacyFormatID)) == localLayout,
                 "已知未版本化恢复点仍可恢复")
    precondition(try! Data(contentsOf: snapshots.appendingPathComponent(legacyFormatID + ".json.before-beta.bak")) == legacyBytes,
                 "恢复点升级前保留逐字节副本")
    let migrated = try! JSONSerialization.jsonObject(with: Data(contentsOf: legacyFile)) as! [String: Any]
    precondition((migrated["schemaVersion"] as? Int) == 1)
    note("PASS workspace journal: exact and latest recovery stay within the execution device; unscoped legacy snapshots require a matching window UUID")

    var invalidLayout = localLayout
    invalidLayout.focused = UUID()
    let invalidBytes = try! JSONEncoder().encode(invalidLayout)
    precondition((try? SavedWindowLayout.decodeSaved(invalidBytes)) == nil,
                 "直接给出与 journal 读出的布局共用的解码入口拒绝不完整窗口")
    let invalidID = UUID().uuidString
    journal.save(invalidLayout, id: invalidID)
    journal.flush()
    try! FileManager.default.setAttributes([.modificationDate: Date(timeIntervalSince1970: 4)], ofItemAtPath: snapshots.appendingPathComponent(invalidID + ".json").path)
    let tolerantJournal = WindowWorkspaceJournal(directory: directory) { _ in }
    precondition(tolerantJournal.restore(.exactOrLatest(UUID().uuidString)) == localLayout)
    precondition(tolerantJournal.restore(.exactOrLatest(invalidID)) == localLayout)
    precondition(tolerantJournal.restore(.exact(invalidID)) == nil)
    precondition(tolerantJournal.restore(.exactOrLatest(UUID().uuidString), device: "synthetic-peer") == remoteLayout)
    let futureID = UUID().uuidString
    var future = try! JSONSerialization.jsonObject(with: JSONEncoder().encode(localLayout)) as! [String: Any]
    future["futureField"] = NSNull()
    let futureBytes = try! JSONSerialization.data(withJSONObject: future, options: [.sortedKeys])
    let futureFile = snapshots.appendingPathComponent(futureID + ".json")
    try! futureBytes.write(to: futureFile)
    precondition(tolerantJournal.restore(.exact(futureID)) == localLayout,
                 "多出一个不认识的字段不能让整个窗口恢复不出来")
    let brokenBytes = Data("{\"schemaVersion\":1".utf8)
    try! brokenBytes.write(to: futureFile)
    precondition(tolerantJournal.restore(.exact(futureID)) == nil)
    precondition((try! Data(contentsOf: futureFile.appendingPathExtension("unreadable.bak"))) == brokenBytes,
                 "读不懂的恢复点按原始字节另存")
    tolerantJournal.save(localLayout, id: futureID)
    tolerantJournal.flush()
    precondition(tolerantJournal.restore(.exact(futureID)) == localLayout,
                 "读不懂一次之后，窗口的新布局仍要继续保存")
    checkUnreadableSettingsKeepSaving(home: directory)
    note("PASS workspace journal filters incomplete layouts before exact/latest selection and keeps device isolation")

    var currentLayout = localLayout
    currentLayout.composerWorkspaceByDevice = ["synthetic-peer": localLayout.composerWorkspace!]
    let tab = currentLayout.panes[currentLayout.focused]!.selected
    let draft = Conversation(id: draftConversationId(tabIdentity: "journal-shape"), title: "Journal draft",
        updatedAtUnixMs: nil, runtimeID: "sample-instance", cwd: nil, canRename: false, canDelete: false)
    currentLayout.drafts = [tab: SavedWindowDraft(target: draft, execution: nil)]
    let currentBytes = try! JSONEncoder().encode(currentLayout)
    precondition((try! SavedWindowLayout.decodeSaved(currentBytes)) == currentLayout,
                 "同一记录中的窗口草稿 UUID 字典、本机与远端输入草稿数组均可解码")
    let currentRecord = try! JSONSerialization.jsonObject(with: currentBytes) as! [String: Any]
    let currentWorkspace = currentRecord["composerWorkspace"] as! [String: Any]
    for (peer, version) in [(nil, 2), ("synthetic-peer", 4), (nil, nil)] as [(String?, Int?)] {
        var record = currentRecord
        var workspace = currentWorkspace
        workspace["schemaVersion"] = version
        if let peer { record["composerWorkspaceByDevice"] = [peer: workspace] }
        else { record["composerWorkspace"] = workspace }
        let bytes = try! JSONSerialization.data(withJSONObject: record, options: [.sortedKeys])
        let id = UUID().uuidString
        let file = snapshots.appendingPathComponent(id + ".json")
        try! bytes.write(to: file)
        tolerantJournal.save(currentLayout, id: id)
        tolerantJournal.flush()
        let kept = file.appendingPathExtension("unreadable.bak")
        precondition((try! Data(contentsOf: kept)) == bytes,
                     "首次保存也必须保留草稿格式不受支持的原始记录")
        precondition(tolerantJournal.restore(.exact(id)) == currentLayout,
                     "原始记录另存后，当前布局正常写入")
        try! FileManager.default.removeItem(at: kept)
        try! FileManager.default.removeItem(at: file)
    }
    note("PASS workspace journal accepts current drafts and preserves snapshots with unsupported local or remote draft schemas")

    do {
        let batchHome = home.appendingPathComponent("workspace-batch-failure-check", isDirectory: true)
        let batchSnapshots = batchHome.appendingPathComponent("mac-window-workspaces", isDirectory: true)
        let firstReport = DispatchSemaphore(value: 1)
        defer { firstReport.signal() }
        let entered = DispatchSemaphore(value: 0)
        let release = DispatchSemaphore(value: 0)
        let batchFailures = DispatchSemaphore(value: 0)
        let batchJournal = WindowWorkspaceJournal(directory: batchHome) { _ in
            if firstReport.wait(timeout: .now()) == .success {
                entered.signal()
                precondition(release.wait(timeout: .now() + 10) == .success)
            } else { batchFailures.signal() }
        }
        let failingIDs = (0..<3).map { _ in UUID().uuidString }
        for id in failingIDs { batchJournal.save(localLayout, id: id) }
        batchJournal.flush()
        for id in failingIDs {
            let target = batchSnapshots.appendingPathComponent(id + ".json")
            try! FileManager.default.removeItem(at: target)
            try! FileManager.default.createDirectory(at: target, withIntermediateDirectories: false)
        }
        batchJournal.save(localLayout, id: failingIDs[0])
        precondition(entered.wait(timeout: .now() + 10) == .success)
        for id in failingIDs.dropFirst() { batchJournal.save(localLayout, id: id) }
        let healthyID = UUID().uuidString
        batchJournal.save(localLayout, id: healthyID)
        release.signal()
        batchJournal.flush()
        for _ in 0..<2 { precondition(batchFailures.wait(timeout: .now()) == .success, "同批次中每个窗口均要尝试写入") }
        precondition(batchJournal.restore(.exact(healthyID)) == localLayout)
        note("PASS workspace journal attempts every window in a batch after individual write failures")
    }

    let orderedDirectory = home.appendingPathComponent("workspace-legacy-order-check", isDirectory: true)
    let orderedJournal = WindowWorkspaceJournal(directory: orderedDirectory) { fatalError($0) }
    let orderedSnapshots = orderedDirectory.appendingPathComponent("mac-window-workspaces", isDirectory: true)
    try! FileManager.default.createDirectory(at: orderedSnapshots, withIntermediateDirectories: true)
    var olderLayout = localLayout
    olderLayout.pinned = false
    var newerLayout = localLayout
    newerLayout.pinned = true
    let olderID = UUID().uuidString, newerID = UUID().uuidString
    for (id, layout, timestamp) in [(olderID, olderLayout, 10.0), (newerID, newerLayout, 20.0)] {
        var raw = try! JSONSerialization.jsonObject(with: JSONEncoder().encode(layout)) as! [String: Any]
        raw.removeValue(forKey: "schemaVersion")
        let bytes = try! JSONSerialization.data(withJSONObject: raw, options: [.sortedKeys])
        try! bytes.write(to: orderedSnapshots.appendingPathComponent(id + ".json"))
        try! FileManager.default.setAttributes([.modificationDate: Date(timeIntervalSince1970: timestamp)],
                                               ofItemAtPath: orderedSnapshots.appendingPathComponent(id + ".json").path)
    }
    let expectedDate = Date(timeIntervalSince1970: 20.0)
    precondition(orderedJournal.restore(.exact(olderID)) == olderLayout,
                 "系统重开的窗口按自己的 UUID 恢复，而不是选更近的窗口")
    let unrelatedBackup = orderedSnapshots.appendingPathComponent(newerID + ".json.before-beta.bak")
    precondition(!FileManager.default.fileExists(atPath: unrelatedBackup.path),
                 "按 UUID 恢复不能读取或迁移其他窗口的恢复点")
    precondition(orderedJournal.restore(.exactOrLatest(UUID().uuidString)) == newerLayout,
                 "未版本化快照首次恢复按原始修改时间选最新窗口")
    precondition(orderedJournal.restore(.exactOrLatest(UUID().uuidString)) == newerLayout,
                 "迁移后的第二次恢复仍选原始最新窗口")
    let actualDate = try! orderedSnapshots.appendingPathComponent(newerID + ".json")
        .resourceValues(forKeys: [.contentModificationDateKey]).contentModificationDate
    precondition(actualDate == expectedDate, "schema 标记不改变恢复点的原始排序时间")
    note("PASS legacy snapshot migration preserves mtime and latest-window selection")

    do {
        let panel: [String: Any] = ["width": 640, "height": 120, "x": 0, "y": 0,
                                    "attachment": ["fromTrailing": false, "fromTop": false, "dx": 300, "dy": 24]]
        let free: [String: Any] = ["width": 280, "height": 500, "x": 900, "y": 100]
        func floatingTools(_ tools: ToolWindowLayout) -> [String: Any] {
            var raw = try! JSONSerialization.jsonObject(with: JSONEncoder().encode(tools)) as! [String: Any]
            var states = raw["tools"] as! [String: Any]
            states["composer"] = ["place": ["floating": [String: Any]()], "shown": true, "weight": 1, "panelFrame": panel, "pinned": false]
            states["outline"] = ["place": ["floating": [String: Any]()], "shown": true, "weight": 1, "panelFrame": free, "pinned": false]
            states["list"] = ["place": ["window": [String: Any]()], "shown": true, "weight": 1, "panelFrame": free, "windowFrame": panel, "pinned": false]
            raw["tools"] = states
            return raw
        }
        func expectMigrated(_ tools: ToolWindowLayout, _ context: String) {
            precondition(tools[.composer].place == .window && tools[.outline].place == .window && tools[.list].place == .window, "\(context)：浮动工具改为独立窗口")
            precondition(tools[.composer].windowFrame?.width == 640 && tools[.composer].windowFrame?.attachment?.dx == 300, "\(context)：保留面板尺寸与相对主窗口的位置")
            precondition(tools[.outline].windowFrame?.x == 900 && tools[.outline].windowFrame?.height == 500, "\(context)：自由面板保留原位置与尺寸")
            precondition(tools[.list].windowFrame?.width == 640, "\(context)：已是独立窗口的工具保留自己的窗口位置")
        }
        let migrationHome = home.appendingPathComponent("workspace-floating-migration", isDirectory: true)
        let migrationJournal = WindowWorkspaceJournal(directory: migrationHome) { fatalError($0) }
        let migrationSnapshots = migrationHome.appendingPathComponent("mac-window-workspaces", isDirectory: true)
        try! FileManager.default.createDirectory(at: migrationSnapshots, withIntermediateDirectories: true)
        var raw = try! JSONSerialization.jsonObject(with: JSONEncoder().encode(localLayout)) as! [String: Any]
        raw["tools"] = floatingTools(localLayout.tools)
        let original = try! JSONSerialization.data(withJSONObject: raw, options: [.sortedKeys])
        let snapshotID = UUID().uuidString
        let snapshot = migrationSnapshots.appendingPathComponent(snapshotID + ".json")
        try! original.write(to: snapshot)
        let date = Date(timeIntervalSince1970: 30)
        try! FileManager.default.setAttributes([.modificationDate: date], ofItemAtPath: snapshot.path)
        guard let restored = migrationJournal.restore(.exact(snapshotID)) else { fatalError("含浮动工具的恢复点必须可读") }
        expectMigrated(restored.tools, "恢复点")
        let backup = migrationSnapshots.appendingPathComponent(snapshotID + ".json.before-floating-tools.bak")
        precondition((try? Data(contentsOf: backup)) == original, "迁移前备份原恢复点")
        let rewritten = try! Data(contentsOf: snapshot)
        precondition(!String(decoding: rewritten, as: UTF8.self).contains("floating") && !String(decoding: rewritten, as: UTF8.self).contains("panelFrame"),
                     "恢复点改写为新格式")
        precondition((try? SavedWindowLayout.decodeSaved(rewritten)) == restored, "改写后的恢复点按新格式严格读回")
        precondition(try! snapshot.resourceValues(forKeys: [.contentModificationDateKey]).contentModificationDate == date, "迁移保留恢复点修改时间")

        let toolHome = home.appendingPathComponent("workspace-floating-tool-layout", isDirectory: true)
        try! FileManager.default.createDirectory(at: toolHome, withIntermediateDirectories: true)
        let toolFile = toolHome.appendingPathComponent("mac-tool-layout.json")
        let toolOriginal = try! JSONSerialization.data(withJSONObject: ["schema": 1, "tools": floatingTools(ToolWindowLayout())], options: [.sortedKeys])
        try! toolOriginal.write(to: toolFile)
        let remembered = RememberedToolLayout(home: toolHome) { fatalError("工具布局迁移失败：\($0)") }
        expectMigrated(remembered.layout, "工具布局")
        precondition((try? Data(contentsOf: toolFile.appendingPathExtension("before-floating-tools.bak"))) == toolOriginal, "迁移前备份工具布局")
        precondition(RememberedToolLayout(home: toolHome) { fatalError("改写后的工具布局必须可读：\($0)") }.layout == remembered.layout, "工具布局改写为新格式")
        precondition(!String(decoding: try! Data(contentsOf: toolFile), as: UTF8.self).contains("floating"), "工具布局文件不再含浮动")
        note("PASS floating tools migrate to windows of their own: panel size and place kept, originals backed up, files rewritten strictly")
    }

    let startHome = home.appendingPathComponent("workspace-start-check", isDirectory: true)
    let transport = Transport(stateDirectory: startHome, resourcesDirectory: Bundle.main.resourceURL!)
    try! transport.prepareForLaunch()
    try! transport.showAllOriginsForCheck()
    MacNativePersistenceGate.open()
    let startDevice = DeviceStore(transport: transport)
    var interrupted = localLayout
    interrupted.listIntent = WindowListIntent(filter: "all", collapsed: [], groupOrder: [], archived: true)
    interrupted.executionChoice = WindowExecutionChoice(peerID: nil, runtimeID: "synthetic:agent", choice: nil, project: nil, temporary: false)
    startDevice.windowWorkspaceJournal.save(interrupted, id: UUID().uuidString)
    startDevice.windowWorkspaceJournal.flush()
    var wrongKind = localLayout
    wrongKind.windowKind = .single
    for rejectedScene in [remoteLayout, wrongKind, invalidLayout] {
        let restored = ConversationWindowModel(application: startDevice, kind: .workspace)
        let initialList = restored.aggregated.listIntent
        restored.start(.resumeWorkspace(), scene: rejectedScene)
        precondition(restored.savedLayout.layout == localLayout.layout && restored.savedLayout.panes == localLayout.panes,
                     "无效的直接给出布局不能阻止同设备同kind有效journal回退")
        precondition(restored.aggregated.listIntent == initialList && restored.executionHistory.choice == nil,
                     "新窗口使用最近布局兜底时保留自己的列表和执行初值")
    }
    var validScene = remoteLayout
    validScene.windowDevice = .local
    let sceneWindow = ConversationWindowModel(application: startDevice, kind: .workspace)
    sceneWindow.start(.resumeWorkspace(), scene: validScene)
    precondition(sceneWindow.savedLayout.layout == validScene.layout && sceneWindow.savedLayout.panes == validScene.panes,
                 "有效本scene布局仍优先于无关latest恢复点")
    let seeded = ConversationWindowModel(application: startDevice, kind: .workspace)
    seeded.start(.open(WindowSeed(conversationID: "synthetic:explicit")), scene: remoteLayout)
    precondition(seeded.focused.store.reachingConversationID == "synthetic:explicit" && seeded.savedLayout.panes != localLayout.panes,
                 "明确seed在无有效scene时导航，不套用无关latest")
    let restoredSeed = ConversationWindowModel(application: startDevice, kind: .workspace)
    restoredSeed.start(.open(WindowSeed(conversationID: "synthetic:original")), scene: validScene)
    precondition(restoredSeed.savedLayout.panes == validScene.panes,
                 "系统重开的seeded窗口仍恢复有效scene，不退回最初导航")
    let reopened = ConversationWindowModel(application: startDevice, kind: .workspace)
    let initialPane = reopened.focusedPaneID
    reopened.start(.reopen(id: UUID().uuidString))
    precondition(reopened.focusedPaneID == initialPane && reopened.savedLayout.panes != localLayout.panes,
                 "AppKit 重开找不到本窗口的布局时，不能加载另一个工作区的恢复点")
    reopened.noteWindowClosed()
    precondition(!NSApp.isActive && NSApp.activationPolicy() == .prohibited)
    note("PASS actual window start validates scene device/kind/structure before latest fallback; valid scenes and seeded-window recovery retain precedence")
    workspaceShellChecks()
}

@MainActor private func windowIntentRecoveryChecks(home: URL) {
    let device = DeviceStore.preview()
    let left = ConversationWindowModel(application: device, kind: .workspace)
    let right = ConversationWindowModel(application: device, kind: .workspace)
    left.start(.open(WindowSeed()))
    right.start(.open(WindowSeed()))
    left.listBrowser.grouping = .project
    left.aggregated.setArchived(true)
    left.listSearch = "left query"
    right.listBrowser.grouping = .runtime
    right.listBrowser.runtimeID = "synthetic-agent"
    precondition(left.listBrowser.grouping == .project && left.aggregated.archived)
    precondition(right.listBrowser.grouping == .runtime && !right.aggregated.archived && right.listSearch.isEmpty)

    let submitted = beginComposerExecutionEvent(peerId: nil, runtimeId: "older")
    let manual = beginComposerExecutionEvent(peerId: nil, runtimeId: "manual")
    let value = WindowExecutionChoice(peerID: nil, runtimeID: "manual", choice: TurnChoice(), project: nil, temporary: true)
    let older = WindowExecutionChoice(peerID: nil, runtimeID: "older", choice: TurnChoice(), project: nil, temporary: false)
    precondition(left.executionHistory.record(value, event: manual))
    precondition(!left.executionHistory.record(older, event: submitted))
    precondition(right.executionHistory.choice == nil, "另一窗口没有提交或手选，仍从应用读取")

    let journal = WindowWorkspaceJournal(directory: home.appendingPathComponent("window-intent")) { fatalError($0) }
    let leftID = UUID().uuidString, rightID = UUID().uuidString
    journal.save(left.savedLayout, id: leftID)
    journal.save(right.savedLayout, id: rightID)
    journal.flush()
    let restoredLeft = ConversationWindowModel(application: device, kind: .workspace)
    let restoredRight = ConversationWindowModel(application: device, kind: .workspace)
    restoredLeft.start(.reopen(id: leftID), scene: journal.restore(.exact(leftID)))
    restoredRight.start(.reopen(id: rightID), scene: journal.restore(.exact(rightID)))
    precondition(restoredLeft.listBrowser.grouping == .project && restoredLeft.aggregated.archived && restoredLeft.listSearch.isEmpty)
    precondition(restoredRight.listBrowser.grouping == .runtime && restoredRight.listBrowser.runtimeID == "synthetic-agent")
    precondition(restoredLeft.executionHistory.choice == value && restoredRight.executionHistory.choice == nil)

    var seed = WindowSeed()
    seed.inheritedList = restoredLeft.aggregated.listIntent
    let opened = ConversationWindowModel(application: device, kind: .workspace)
    opened.start(.open(seed))
    precondition(opened.listBrowser.grouping == .project && opened.aggregated.archived && opened.executionHistory.choice == nil)
    FileHandle.standardError.write(Data("PASS window intent: divergent lists, scoped archive, exact recovery, inherited list, late creation and untouched window\n".utf8))
}

@MainActor private func workspaceColdOpeningChecks(home: URL) throws {
    let directory = home.appendingPathComponent("cold-workspace-" + UUID().uuidString)
    try FileManager.default.createDirectory(at: directory, withIntermediateDirectories: true)
    let state = directory.appendingPathComponent("state")
    try prepareMessageEditorFixture(home: directory, stateDirectory: state)
    let transport = Transport(stateDirectory: state, resourcesDirectory: Bundle.main.resourceURL!)
    // The editor fixture has no origin evidence. Save the scope without reading the list, which must stay unread here.
    var allOrigins = ConversationBrowser().preferences
    allOrigins.initiator = .all
    _ = try transport.setConversationBrowserPreferences(allOrigins)
    let device = DeviceStore(transport: transport)
    let fixture = try JSONDecoder().decode([String: String].self,
        from: Data(contentsOf: directory.appendingPathComponent("fixture.json")))
    let id = fixture["conversationID"]!
    let otherID = "review:" + id.drop(while: { $0 != ":" }).dropFirst()
    let release = DispatchSemaphore(value: 0)
    device.performOnQueue { NativeCheck.require(release.wait(timeout: .now() + 60) == .success) }
    device.performListRead { NativeCheck.require(release.wait(timeout: .now() + 60) == .success) }
    func wait(_ step: String, _ condition: () -> Bool) {
        let started = Date(), deadline = started.addingTimeInterval(25)
        while !condition(), Date() < deadline { RunLoop.main.run(until: Date().addingTimeInterval(0.01)) }
        NativeCheck.require(condition(), "工作区冷启动检查超时：\(step)，等待 \(Int(Date().timeIntervalSince(started)))s")
    }
    let known = ConversationStore(device: device), other = ConversationStore(device: device)
    let first = ConversationStore(device: device), draft = ConversationStore(device: device)
    let closed = ConversationStore(device: device), list = ConversationStore(device: device)
    list.start(.observeOnly)
    let firstListRead = device.configurationListReadIDForCheck
    var initialChoice: (selected: String, firstAtSelection: String?)?
    let initialChoiceWatch = first.selectedConversationChanges.compactMap { $0 }.prefix(1).sink { id in
        initialChoice = (id, first.sidebarConversations.first?.id)
    }
    first.start(.firstOrDraft)
    closed.start(.firstOrDraft)
    closed.close()
    draft.start(.draft)
    let deferred = ConversationTab(store: known, start: .open(id))
    NativeCheck.require(known.selectedConversationID == id && known.loadedConversationID == nil,
                 "后台标签在激活前就能定位，不能提前加载正文")
    deferred.activate()
    deferred.activate()
    other.start(.firstOrDraft)
    other.openLinkedConversation(id: otherID)

    wait("两个指定来源打开") { known.loadedConversationID == id && other.loadedConversationID == otherID }
    NativeCheck.require(known.conversation(id: id)?.runtimeID == fixture["runtimeID"]
                 && other.conversation(id: otherID)?.runtimeID == "review")
    NativeCheck.require(!device.initialConfigurationReadyForCheck && first.loadedConversationID == nil && draft.loadedConversationID == nil,
                 "两个来源的详情应在设备首列表返回前打开；草稿须等待运行时配置 ready=\(device.initialConfigurationReadyForCheck) first=\(String(describing: first.loadedConversationID)) draft=\(String(describing: draft.loadedConversationID))")
    let peer = DeviceStore(transport: Transport(stateDirectory: directory.appendingPathComponent("other-device"),
                                               resourcesDirectory: Bundle.main.resourceURL!), peerID: "synthetic-other")
    let switched = ConversationStore(device: peer)
    switched.start(.open(id))
    wait("另一设备解析失败") { switched.openingFailure != nil }
    NativeCheck.require(switched.loadedConversationID == nil && known.loadedConversationID == id,
                 "切换设备后同一 ID 必须由目标设备解析，不能借用旧设备的详情")
    switched.close()
    release.signal()
    release.signal()
    wait("首列表后初始选择与草稿") { first.loadedConversationID != nil && draft.isUnsentConversation }
    NativeCheck.require(firstListRead != nil && firstListRead == device.configurationListReadIDForCheck,
                 "同一设备冷启动时各标签须共用一次列表读取")
    NativeCheck.require(device.listRevision > 0 && initialChoice?.selected == initialChoice?.firstAtSelection
                 && first.loadedConversationID == initialChoice?.selected,
                 "初始选择须打开选中时首个已交付的列表项，后续来源合入应保留该会话")
    withExtendedLifetime(initialChoiceWatch) {}
    NativeCheck.require(closed.loadedConversationID == nil && list.loadedConversationID == nil
                 && other.loadedConversationID == otherID, "迟到的首列表不能改变显式导航或关闭的标签")
    for tab in [known, other, first, draft, list] { tab.close() }
    FileHandle.standardError.write(Data("PASS 同设备一次首列表，两个指定来源先打开，初始选择、草稿、导航与关闭均正确\n".utf8))
}

@MainActor func workspaceContinuityChecks(home: URL) {
    func note(_ text: String) { FileHandle.standardError.write(Data((text + "\n").utf8)) }
    let device = DeviceStore.preview(peerID: "synthetic-peer")
    let source = ConversationWindowModel(application: device, kind: .workspace)
    let document = ArtifactDocument.mermaid(source: "graph TD; A-->B", conversationID: "sample-0", sourceID: "message")
    source.openArtifact(document)
    let artifact = source.artifactSheet!
    artifact.showsSource = true
    var seed: WindowSeed?
    source.openWorkspaceWindow = { kind, value, _ in precondition(kind == .single); seed = value }
    source.moveArtifactSheetToWindow()
    precondition(seed?.tab == artifact.id && seed?.device == "synthetic-peer")
    let target = ConversationWindowModel(application: device, kind: .single)
    target.start(.open(seed!))
    precondition(target.focusedEditor === artifact && artifact.showsSource)
    source.openArtifact(document)
    precondition(source.artifactSheet == nil && target.focusedEditor === artifact && artifact.showsSource,
                 "再次查看必须复用移到另一个窗口的 Artifact")
    source.openInNewWindow(source.application.address(of: "sample-1"))
    precondition(seed?.conversationID == "sample-1" && seed?.device == "synthetic-peer")

    let otherDevice = DeviceStore.preview()
    let local = ConversationWindowModel(application: otherDevice, kind: .workspace)
    let count = local.tabCount
    local.drop(TabDragSource.link(for: artifact.id, conversation: nil), on: local.focusedPaneID, zone: .center)
    precondition(target.focusedEditor === artifact && local.tabCount == count,
                 "跨执行设备拖放不能把远端标签接到本机 core")
    let rowDevice = DeviceStore.preview(peerID: "row-owner")
    let row = ListDragSource.Row(conversationID: "sample-1", device: rowDevice, window: source)
    let url = ConversationLink.url(runtimeID: "sample-instance", conversationID: "sample-1")
    local.openInNewTab(otherDevice.address(of: "sample-1"))
    let sameIDOnLocal = local.focused
    let before = local.tabCount
    local.drop(url, on: local.focusedPaneID, zone: .center, from: row)
    precondition(local.tabCount == before + 1 && local.focused.store.device === rowDevice && local.focused.store.loadedConversationID == "sample-1"
                 && sameIDOnLocal.store.device === otherDevice && local.tab(showing: otherDevice.address(of: "sample-1"))?.1 === sameIDOnLocal,
                 "聚合工作区列表拖放不能复用另一设备的同名会话或由本机打开远端行")
    let matched = local.focused
    local.drop(url, on: local.focusedPaneID, zone: .center, from: row)
    precondition(local.tabCount == before + 1 && local.focused === matched)
    let single = ConversationWindowModel(application: otherDevice, kind: .single)
    let unchangedTab = single.focused
    single.drop(url, on: single.focusedPaneID, zone: .center, from: row)
    precondition(single.tabCount == 1 && single.focused === unchangedTab && otherDevice.problemLog.operationNotice?.detail.contains("同一设备") == true,
                 "单会话窗口拒绝其他设备的列表行并说明执行设备冲突")
    local.openArtifact(document)
    precondition(local.artifactSheet != nil && local.artifactSheet !== artifact,
                 "不同执行设备中相同消息 ID 不代表同一个 Artifact")
    note("PASS window ownership: remote seeds preserve device; Artifact reuse survives window handoff and source selection; aggregate drags preserve row device and same-ID local tabs; foreign-device single-window drops rejected")

    let remoteTarget = ConversationWindowModel(application: rowDevice, kind: .single)
    remoteTarget.start(.open(WindowSeed(conversationID: "sample-0")))
    local.composer(for: matched).fillIfEmpty("随标签移动的草稿", attachments: [])
    TabDragSource.shared.begin(tab: matched.id, link: url)
    precondition(!single.acceptsDrop(url, from: nil, on: single.focusedPaneID)
                 && remoteTarget.acceptsDrop(url, from: nil, on: remoteTarget.focusedPaneID),
                 "聚合工作区的远端标签只能拖向对应设备的单窗口")
    single.drop(url, on: single.focusedPaneID, zone: .center)
    precondition(local.focused === matched && single.focused === unchangedTab
                 && local.composer(for: matched).submission == "随标签移动的草稿", "拒绝错投时原标签与草稿保持不变")
    TabDragSource.shared.end()
    precondition(!local.canMoveTab(matched.id, to: single) && !local.canMoveTab(matched.id, to: local))
    precondition(local.canMoveTab(matched.id, to: remoteTarget) && local.moveTab(matched.id, to: remoteTarget))
    precondition(remoteTarget.focused === matched && local.pane(holding: matched.id) == nil
                 && remoteTarget.composer(for: matched).submission == "随标签移动的草稿",
                 "跨窗移动聚合列表打开的远端 Tab 应保留身份和草稿")

    let onlyTab = TabDragSource.link(for: unchangedTab.id, conversation: nil)
    precondition(!single.acceptsDrop(onlyTab, from: nil, on: single.focusedPaneID, zone: .edge(.leading)),
                 "仅有一个标签时不能预告从自身拆分出新面板")

    precondition(local.moveConversation(otherDevice.address(of: "sample-1"), to: single))
    precondition(single.focused === sameIDOnLocal && local.pane(holding: sameIDOnLocal.id) == nil,
                 "列表里的已打开会话应移动原 Tab")
    single.openInNewTab(otherDevice.address(of: "sample-2"))
    precondition(single.focused !== sameIDOnLocal)
    var broughtSingle = 0
    single.onBringWindowToFront = { broughtSingle += 1 }
    let localBeforeOpen = local.tabCount
    let localFocusedBeforeOpen = local.focused
    local.open(otherDevice.address(of: "sample-1"))
    precondition(broughtSingle == 1 && single.focused === sameIDOnLocal
                 && local.tabCount == localBeforeOpen && local.focused === localFocusedBeforeOpen,
                 "点击已在另一窗口打开的会话应切换并前置目标窗口，而不是在当前窗口重复打开")
    local.open(rowDevice.address(of: "sample-1"))
    precondition(broughtSingle == 1 && remoteTarget.focused === matched,
                 "同 ID 但不同设备的会话应跳往对应设备的窗口，不能串窗")
    let remoteCount = remoteTarget.tabCount
    precondition(local.moveConversation(rowDevice.address(of: "sample-1"), to: remoteTarget)
                 && remoteTarget.focused === matched && remoteTarget.tabCount == remoteCount,
                 "列表里的会话已在目标窗口打开时，应复用该设备的 Tab")
    precondition(local.moveConversation(rowDevice.address(of: "sample-2"), to: remoteTarget)
                 && remoteTarget.focused.store.device === rowDevice
                 && remoteTarget.focused.store.loadedConversationID == "sample-2"
                 && remoteTarget.tabCount == remoteCount + 1)
    remoteTarget.noteWindowClosed()
    precondition(!local.moveConversation(rowDevice.address(of: "sample-0"), to: remoteTarget))
    note("PASS move to existing window: moves the same tab and draft, preserves the row device, reuses an open target, and rejects closed or incompatible windows")

    workspaceRecoveryChecks(home: home)

    let notifiedDevice = DeviceStore.preview()
    var openings: [WindowSeed] = []
    notifiedDevice.openConversationWindow = { openings.append($0) }
    notifiedDevice.showConversation("sample-1")
    precondition(openings.count == 1 && openings[0].conversationID == "sample-1",
                 "所有会话窗口关闭时也必须请求打开通知目标")
    let notifiedWindow = ConversationWindowModel(application: notifiedDevice, kind: .workspace)
    notifiedWindow.start(.open(openings[0]))
    precondition(notifiedWindow.focused.store.loadedConversationID == "sample-1")
    precondition(openings[0].focus == .notification("sample-1"))
    let host = NSWindow(contentRect: NSRect(x: 0, y: 0, width: 520, height: 420), styleMask: [.borderless], backing: .buffered, defer: false)
    host.contentView = PaneGridView(window: notifiedWindow, previewEmpty: false)
    precondition(notifiedDevice.isShowingConversation("sample-1", keyWindow: host, active: true))
    precondition(!notifiedDevice.isShowingConversation("sample-1", keyWindow: host, active: false))
    let settings = NSWindow(contentRect: .zero, styleMask: [.borderless], backing: .buffered, defer: false)
    precondition(!notifiedDevice.isShowingConversation("sample-1", keyWindow: settings, active: true),
                 "设置窗口成为key时不能仍把上一个会话当作正在查看")
    notifiedWindow.openArtifact(document)
    precondition(!notifiedDevice.isShowingConversation("sample-1", keyWindow: host, active: true))
    notifiedWindow.moveArtifactSheetToTab()
    precondition(!notifiedDevice.isShowingConversation("sample-1", keyWindow: host, active: true),
                 "聚焦Artifact后不能继续抑制旧会话通知")
    notifiedWindow.noteWindowClosed()
    notifiedDevice.showConversation("sample-2")
    precondition(openings.count == 2 && openings[1].conversationID == "sample-2",
                 "已关闭但尚被scene保留的模型不能吞掉开窗请求")
    precondition(openings[1].focus == .notification("sample-2"))
    precondition(!host.isVisible && !settings.isVisible)
    note("PASS notification presentation: no-window scene dispatch preserves target; closed models are excluded; key settings and Artifact content do not suppress a conversation's notification")
    precondition(!NSApp.isActive)
}

/// One unreadable settings file used to disable saving for good.
@MainActor private func checkUnreadableSettingsKeepSaving(home parent: URL) {
    let home = parent.appendingPathComponent("unreadable-settings", isDirectory: true)
    try! FileManager.default.createDirectory(at: home, withIntermediateDirectories: true)
    let broken = Data("{".utf8)
    let names = ["mac-aggregated-list.json", "mac-tool-layout.json", "mac-shortcuts.json"]
    for name in names { try! broken.write(to: home.appendingPathComponent(name)) }
    var reports = 0

    let list = AggregatedListPersistence(home: home) { _ in reports += 1 }
    var intent = list.intent
    intent.collapsed = ["synthetic"]
    list.save(intent)
    let tools = RememberedToolLayout(home: home) { _ in reports += 1 }
    var layout = tools.layout
    layout.leftWidth = 300
    tools.remember(layout)
    tools.flush()
    let shortcuts = KeyboardShortcutSettings()
    shortcuts.load(home: home) { _ in reports += 1 }
    shortcuts.setSendMode(.commandReturnSends)

    precondition(reports == 3)
    for name in names {
        let kept = home.appendingPathComponent(name + ".unreadable.bak")
        precondition((try? Data(contentsOf: kept)) == broken, "\(name) 的原始内容须另存")
    }
    let deadline = Date().addingTimeInterval(5)
    while !FileManager.default.fileExists(atPath: home.appendingPathComponent(names[0]).path), Date() < deadline {
        RunLoop.main.run(until: Date().addingTimeInterval(0.05))
    }
    let fail: (Error) -> Void = { preconditionFailure($0.localizedDescription) }
    precondition(AggregatedListPersistence(home: home, failed: fail).intent == intent)
    precondition(RememberedToolLayout(home: home, failed: fail).layout == layout)
    let reloaded = KeyboardShortcutSettings()
    reloaded.load(home: home, failed: fail)
    precondition(reloaded.sendMode == .commandReturnSends)
}
#endif
