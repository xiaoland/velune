#if VELUNE_DEV_CHECKS
import AppKit
import Darwin
import Foundation
import VeluneBindings

@MainActor func markReadEvidenceCheck() -> Never {
    func check() throws -> Bool {
        let common = CommandLine.arguments.contains("--check-mark-read-common")
        let app = NSApplication.shared
        if common {
            NativeCheck.require(Bundle.main.object(forInfoDictionaryKey: "LSUIElement") as? Bool == true)
            NativeCheck.require(app.setActivationPolicy(.accessory))
            MacNativePersistenceGate.close()
        } else {
            NativeCheck.require(Bundle.main.object(forInfoDictionaryKey: "LSBackgroundOnly") as? Bool == true)
        }
        guard let path = ProcessInfo.processInfo.environment["VELUNE_COMPOSER_CHECK_HOME"], path.hasPrefix("/tmp/") else {
            NativeCheck.fail("MarkRead Eval requires an isolated state directory")
        }
        try FileManager.default.createDirectory(atPath: path, withIntermediateDirectories: true)
        guard let canonical = path.withCString({ realpath($0, nil) }) else {
            NativeCheck.fail("MarkRead Eval requires a canonical state directory")
        }
        let home = URL(fileURLWithPath: String(cString: canonical), isDirectory: true)
        free(canonical)
        let project = home.appendingPathComponent("claude/projects/-synthetic-project", isDirectory: true)
        try FileManager.default.createDirectory(at: project, withIntermediateDirectories: true)
        let organization = home.appendingPathComponent("conversation-organization.json")
        try Data(#"{"schemaVersion":4,"organization":{"readBaselineUnixMs":0,"conversations":[],"projects":[]}}"#.utf8).write(to: organization)

        let runtime = "synthetic-mark-read"
        let native = "00000000-0000-4000-8000-000000000009"
        let id = "\(runtime):\(native)"
        let file = project.appendingPathComponent(native + ".jsonl")
        func record(_ message: String, parent: String?, date: String, session: String? = nil) throws -> Data {
            var data = try JSONSerialization.data(withJSONObject: [
                "uuid": message, "parentUuid": parent as Any? ?? NSNull(), "sessionId": session ?? native,
                "cwd": "/synthetic/project", "type": "user", "timestamp": date,
                "message": ["role": "user", "content": message],
            ])
            data.append(10)
            return data
        }
        let first = try record("visible-T0", parent: nil, date: "2026-01-01T00:00:00Z")
        try first.write(to: file)
        let resources = common ? URL(fileURLWithPath: ProcessInfo.processInfo.environment["VELUNE_CHECK_MARK_READ_RESOURCES"]!)
                               : Bundle.main.resourceURL!
        let transport = Transport(stateDirectory: home, resourcesDirectory: resources)
        defer { _ = try? transport.close() }
        try transport.showAllOriginsForCheck()
        let bootstrap = try transport.list()
        for var existing in bootstrap.runtimeInstances where existing.enabled {
            existing.enabled = false
            _ = try transport.upsertRuntime(existing)
        }
        _ = try transport.upsertRuntime(RuntimeInstance(enabled: true, id: runtime, name: "Synthetic MarkRead",
            typeId: .claudeCode, gatewayId: bootstrap.gateways.first?.id ?? "default",
            settings: ["binary": "/synthetic/unused-agent", "agentDir": home.appendingPathComponent("claude").path]),
            execution: RuntimeExecution(transport: .local, home: .existing(path: home.path), remoteResourcesDirectory: nil))
        let opened = try transport.readFullConversation(runtimeID: runtime, conversationID: id).snapshot!
        let evidenceViewport = NSRect(x: 0, y: 0, width: 300, height: 100)
        NativeCheck.require(transcriptRowEndVisible(NSRect(x: 0, y: -40, width: 300, height: 50), in: evidenceViewport),
            "a result end inside the viewport must count")
        NativeCheck.require(!transcriptRowEndVisible(NSRect(x: 0, y: 0, width: 300, height: 101), in: evidenceViewport),
            "a partially shown long result must not count")
        NativeCheck.require(!transcriptRowEndVisible(NSRect(x: 0, y: 90, width: 300, height: 30), in: evidenceViewport),
            "a result ending below the viewport must not count")
        NativeCheck.require(opened.messageIds.count == 1 && opened.conversation.updatedAtUnixMs == 1_767_225_600_000)
        NativeCheck.require(opened.conversation.nativeReadState == nil)

        let second = try record("unseen-T1", parent: "visible-T0", date: "2026-01-02T00:00:00Z")
        if common {
            let device = DeviceStore(transport: transport)
            WorkspaceWindows.shared.start(.init(store: device, previewEmpty: false, previewSettings: false))
            func exercise(_ title: String, id: String, count: Int, open: (ConversationWindowModel, ConversationStore) -> Void) throws {
                var page = try transport.list()
                let listingDeadline = Date().addingTimeInterval(10)
                while !page.conversations.contains(where: { $0.conversation.id == id }), Date() < listingDeadline {
                    RunLoop.main.run(until: Date().addingTimeInterval(0.05))
                    page = try transport.list()
                }
                guard let listed = page.conversations.first(where: { $0.conversation.id == id }) else {
                    NativeCheck.fail("Mac MarkRead \(title): synthetic conversation missing from the list; \(page.historyFailures)")
                }
                NativeCheck.require(listed.unread)
                device.applyList(page)
                let controller = readCheckWindow()
                defer { controller.close() }
                let window = controller.model
                open(window, window.focused.store)
                let tab = window.focused
                let store = tab.store
                let table = tab.reading.table
                let deadline = Date().addingTimeInterval(10)
                while Date() < deadline {
                    controller.window?.contentView?.layoutSubtreeIfNeeded()
                    table.scrollToBottom()
                    table.measureVisibleBand()
                    if store.loadedConversationID == id, store.transcript.rows.count == count,
                       let rowID = table.entries.dropLast().last?.id, let scroll = table.scroll, let cell = table.visibleCells[rowID],
                       (cell.frame.maxY >= scroll.contentView.bounds.minY && cell.frame.maxY <= scroll.contentView.bounds.maxY), table.isAtBottom,
                       device.conversations.contains(where: { $0.id == id && !$0.unread }) {
                        let stored = try JSONSerialization.jsonObject(with: Data(contentsOf: organization)) as? [String: Any]
                        let marks = (stored?["organization"] as? [String: Any])?["conversations"] as? [[String: Any]]
                        let seen = marks?.first { $0["conversationID"] as? String == id }?["seenActivityUnixMs"] as? Int64
                        if let version = store.snapshot?.conversation.contentVersion {
                            let mark = marks?.first { $0["conversationID"] as? String == id }
                            let storedVersion = mark?["seenContentVersion"] as? [String: Any]
                            NativeCheck.require(storedVersion?["messageId"] as? String == version.messageId)
                        } else {
                            NativeCheck.require(seen != nil, "MarkRead must persist legacy evidence")
                        }
                        NativeCheck.require(ConversationWindowModel.readForegroundStore === store)
                        FileHandle.standardError.write(Data("PASS Mac MarkRead \(title)\n".utf8))
                        return
                    }
                    RunLoop.main.run(until: Date().addingTimeInterval(0.01))
                }
                NativeCheck.fail("Mac MarkRead \(title): loaded=\(store.loadedConversationID == id) " +
                    "listedActivity=\(String(describing: listed.conversation.updatedAtUnixMs)) " +
                    "candidate=\(String(describing: store.readCandidate?.messageID)) " +
                    "modelRows=\(store.transcript.rows.map(\.id)) cells=\(table.visibleCells.keys.sorted()) " +
                    "readLocation=\(String(describing: table.input?.displayedReadLocation)) " +
                    "unread=\(device.conversations.first { $0.id == id }?.unread ?? false) " +
                    "following=\(tab.reading.table.isAtBottom) problems=\(device.problems.count)")
            }
            try exercise("open-at-bottom", id: id, count: 1) { window, _ in
                window.open(device.address(of: id))
            }
            let sidebarNative = "00000000-0000-4000-8000-000000000010"
            let sidebarID = "\(runtime):\(sidebarNative)"
            let lines = try record("sidebar-first", parent: nil, date: "2026-01-01T00:00:00Z", session: sidebarNative)
                + record("sidebar-latest", parent: "sidebar-first", date: "2026-01-02T00:00:00Z", session: sidebarNative)
            try lines.write(to: project.appendingPathComponent(sidebarNative + ".jsonl"))
            try exercise("sidebar-open", id: sidebarID, count: 2) { window, _ in
                window.open(device.address(of: sidebarID), resolved: device.conversations.first { $0.id == sidebarID })
            }
            try checkReadTabSwitch(device: device, transport: transport, ids: [id, sidebarID])
            let cohub = "synthetic-cohub-mark-read"
            _ = try transport.upsertRuntime(RuntimeInstance(enabled: true, id: cohub, name: "Synthetic Cohub MarkRead",
                typeId: .cohub, gatewayId: bootstrap.gateways.first?.id ?? "default",
                settings: ["binary": "/usr/bin/false", "nodeBinary": resources.appendingPathComponent("node").path,
                           "agentDir": home.path]),
                execution: RuntimeExecution(transport: .local, home: .existing(path: home.path), remoteResourcesDirectory: nil))
            for session in ["text-reply", "tool-only"] {
                let cohubID = "\(cohub):space/\(session)"
                try exercise("cohub-\(session)", id: cohubID, count: 2) { window, _ in
                    window.open(device.address(of: cohubID), resolved: device.conversations.first { $0.id == cohubID })
                }
            }
            try exerciseCohubReadDelivery(device: device, transport: transport, runtime: cohub, resources: resources, organization: organization)
            try exerciseCodexReadDelivery(device: device, transport: transport, home: home, resources: resources)
            NativeCheck.require(WorkspaceWindows.shared.controllers.isEmpty)
            return true
        }
        try (first + second).write(to: file)
        let latest = try transport.list()
        let row = NativeCheck.unwrap(latest.conversations.first { $0.conversation.id == id }, "更新后找不到已读检查的会话")
        NativeCheck.require(row.unread && row.conversation.updatedAtUnixMs == 1_767_312_000_000)
        NativeCheck.require(row.conversation.nativeReadState == nil)
        let stale = ConversationReference(runtimeId: runtime, conversationId: id, nativeReadState: nil,
                                          displayedActivityUnixMs: nil,
                                          displayedContentVersion: opened.conversation.contentVersion)
        _ = try transport.organizeConversations([stale], .markRead)
        let afterPartialRead = try transport.list()
        NativeCheck.require(afterPartialRead.conversations.first { $0.conversation.id == id }?.unread == true)

        let device = DeviceStore(transport: transport)
        device.applyList(latest)
        device.markRead(stale, visit: ConversationVisit())
        drainReadCheckQueue(device)
        let journal = try problemWorkerResultForCheck {
            try transport.telemetryResult.get().binding.problemRecords(scope: home.path).records
        }
        let conflicts = device.problems.filter { $0.failureClass == .stale }.map(\.source)
            + journal.filter { $0.failure.failureClass == .stale || $0.activity.operation.template == "bindings.organize_conversations" }.map { $0.activity.operation.template }
        NativeCheck.require(conflicts.isEmpty, "Automatic read conflicts appeared in Problems: \(conflicts)")
        let result = try transport.list().conversations.first { $0.conversation.id == id }!
        let stored = try JSONSerialization.jsonObject(with: Data(contentsOf: organization)) as? [String: Any]
        let marks = (stored?["organization"] as? [String: Any])?["conversations"] as? [[String: Any]]
        let seen = marks?.first { $0["conversationID"] as? String == id }?["seenActivityUnixMs"] as? Int64
        NativeCheck.require(!NSApp.isActive && NSApp.windows.isEmpty)
        print("Mac MarkRead Eval: displayed=1767225600000 indexed=1767312000000 unread=\(result.unread) seen=\(seen.map(String.init) ?? "none")")
        return result.unread && seen == opened.conversation.contentVersion?.legacyUnixMs
    }
    do { exit(try check() ? 0 : 1) }
    catch {
        FileHandle.standardError.write(Data("Mac MarkRead Eval fixture failed\n".utf8))
        exit(2)
    }
}

@MainActor private func readCheckWindow(seed: WindowSeed = WindowSeed()) -> WorkspaceWindowController {
    let controller = NativeCheck.unwrap(WorkspaceWindows.shared.open(.workspace, seed: seed), "read window unavailable")
    NSApp.activate(ignoringOtherApps: true)
    controller.window?.makeKeyAndOrderFront(nil)
    awaitReadCheck("real read window never became key and active") {
        NSApp.isActive && NSApp.keyWindow === controller.window &&
            ConversationWindowModel.readForegroundStore === controller.model.focused.store
    }
    return controller
}

@MainActor private func checkReadTabSwitch(device: DeviceStore, transport: Transport, ids: [String]) throws {
    let controller = readCheckWindow(seed: WindowSeed(conversationID: ids[0]))
    defer { controller.close() }
    let window = controller.model
    var tabs: [ConversationTab] = []
    for id in ids {
        window.openInNewTab(device.address(of: id))
        let tab = window.focused
        awaitReadCheck("tab did not load") {
            controller.window?.contentView?.layoutSubtreeIfNeeded()
            tab.reading.table.scrollToBottom()
            tab.reading.table.measureVisibleBand()
            return tab.store.loadedConversationID == id && tab.store.readCandidate?.messageID != nil
        }
        drainReadCheckQueue(device)
        tabs.append(tab)
    }
    for tab in tabs + tabs {
        let other = tabs.first { $0 !== tab }!
        window.selectTab(other.id)
        let reference = tab.store.readCandidate!.reference
        _ = try transport.organizeConversations([reference], .markUnread)
        device.applyList(try transport.list())
        NativeCheck.require(device.conversations.contains { $0.id == reference.conversationId && $0.unread })
        let version = tab.store.snapshot?.conversation.contentVersion
        window.selectTab(tab.id)
        awaitReadCheck("unchanged transcript stayed unread after tab switch") {
            controller.window?.contentView?.layoutSubtreeIfNeeded()
            return ConversationWindowModel.readForegroundStore === tab.store &&
                device.conversations.contains { $0.id == reference.conversationId && !$0.unread }
        }
        NativeCheck.require(tab.store.snapshot?.conversation.contentVersion == version)
    }
    print("PASS Mac MarkRead unchanged transcripts across real tab switches")
}

@MainActor private func awaitReadCheck(_ message: String, _ condition: () throws -> Bool) rethrows {
    let deadline = Date().addingTimeInterval(20)
    while try !condition() {
        NativeCheck.require(Date() < deadline, message)
        RunLoop.main.run(until: Date().addingTimeInterval(0.05))
    }
}

@MainActor private func drainReadCheckQueue(_ device: DeviceStore) {
    let drained = DispatchGroup()
    drained.enter()
    device.performOnQueue { DispatchQueue.main.async { drained.leave() } }
    awaitReadCheck("MarkRead write did not finish") { drained.wait(timeout: .now()) == .success }
    var journalDrained = false
    device.problemLog.afterPendingWrites { journalDrained = true }
    awaitReadCheck("MarkRead problem journal did not finish") { journalDrained }
}

@MainActor private func exerciseCohubReadDelivery(device: DeviceStore, transport: Transport, runtime: String,
                                                   resources: URL, organization: URL) throws {
    let id = "\(runtime):space/lagging-directory"
    let offListID = "\(runtime):space/off-list"
    let failureID = "\(runtime):space/write-failure"
    let displayed: Int64 = 1_767_312_000_000
    let readID = NativeCheck.unwrap(device.conversations.first { !$0.unread && $0.runtimeID != runtime }?.id,
                                    "background control requires an already read conversation")
    let controller = readCheckWindow(seed: WindowSeed(conversationID: readID))
    let window = controller.model
    defer { controller.close() }
    let firstMessage = "cohub-assistant:turn"
    let nextMessage = "cohub-assistant:next"
    func seen(_ id: String) throws -> String? {
        let stored = try JSONSerialization.jsonObject(with: Data(contentsOf: organization)) as? [String: Any]
        let marks = (stored?["organization"] as? [String: Any])?["conversations"] as? [[String: Any]]
        let mark = marks?.first { $0["conversationID"] as? String == id }
        return (mark?["seenContentVersion"] as? [String: Any])?["messageId"] as? String
    }
    func render(_ tab: ConversationTab) -> Bool {
        controller.window?.contentView?.layoutSubtreeIfNeeded()
        let table = tab.reading.table
        table.scrollToBottom()
        table.measureVisibleBand()
        return table.isAtBottom
    }

    let initial = try transport.list()
    NativeCheck.require(initial.conversations.contains { $0.conversation.id == id && $0.unread && $0.conversation.updatedAtUnixMs != displayed })
    NativeCheck.require(initial.conversations.contains { $0.conversation.id == failureID && $0.unread && $0.conversation.updatedAtUnixMs == displayed })
    device.applyList(initial)
    controller.window?.orderOut(nil)
    window.openInNewTab(device.address(of: failureID))
    let background = window.focused
    window.openInNewTab(device.address(of: id))
    let tab = window.focused
    window.openInNewTab()
    awaitReadCheck("background Cohub transcript did not load") {
        background.store.loadedConversationID == failureID
            && background.store.snapshot?.conversation.updatedAtUnixMs == displayed
    }
    drainReadCheckQueue(device)
    let backgroundSeen = try seen(failureID)
    NativeCheck.require(backgroundSeen == nil && device.conversations.contains { $0.id == failureID && $0.unread },
                 "a displayed background tab must remain unread")
    print("PASS Mac MarkRead Cohub background control")
    awaitReadCheck("lagging-directory Cohub transcript did not load") {
        tab.store.loadedConversationID == id
            && tab.store.snapshot?.conversation.updatedAtUnixMs == displayed
    }
    controller.window?.makeKeyAndOrderFront(nil)
    window.open(device.address(of: id))
    NativeCheck.require(window.focused === tab)
    try awaitReadCheck("visible Cohub content did not mark read before the list caught up") {
        try render(tab) && seen(id) == firstMessage
    }

    try Data().write(to: resources.appendingPathComponent("directory-caught-up"))
    try awaitReadCheck("Cohub index did not catch up") {
        let page = try transport.list()
        guard page.conversations.contains(where: { $0.conversation.id == id && $0.conversation.updatedAtUnixMs == displayed }) else { return false }
        device.applyList(page)
        return true
    }
    try awaitReadCheck("focused Cohub tab stayed unread after the directory caught up") {
        try seen(id) == firstMessage && device.conversations.contains { $0.id == id && !$0.unread }
    }
    print("PASS Mac MarkRead Cohub directory catch-up")

    try Data().write(to: resources.appendingPathComponent("foreground-next"))
    let next = displayed + 86_400_000
    try awaitReadCheck("Cohub index did not report the new activity") {
        let page = try transport.list()
        guard page.conversations.first(where: { $0.conversation.id == id })?.conversation.updatedAtUnixMs == next else { return false }
        device.applyObservedList(page)
        return true
    }
    // The history fixture has no live Cohub event stream. Use the normal refresh to deliver its appended message.
    tab.store.reloadFromRuntimes()
    awaitReadCheck("the new Cohub message did not reach the foreground transcript") {
        tab.store.snapshot?.conversation.updatedAtUnixMs == next && render(tab)
    }
    try awaitReadCheck("a new Cohub message displayed in the foreground was not marked read") {
        try seen(id) == nextMessage && device.conversations.contains { $0.id == id && !$0.unread }
    }
    print("PASS Mac MarkRead Cohub foreground arrival")

    NativeCheck.require(!device.conversations.contains { $0.id == offListID })
    window.openInNewTab(device.address(of: offListID))
    let offList = window.focused
    try awaitReadCheck("visible off-list Cohub history was not marked read") {
        try render(offList) && seen(offListID) == firstMessage
    }
    print("PASS Mac MarkRead Cohub off-list open")

    let backup = organization.appendingPathExtension("backup")
    let files = FileManager.default
    try files.moveItem(at: organization, to: backup)
    try files.createDirectory(at: organization, withIntermediateDirectories: false)
    window.open(device.address(of: failureID))
    NativeCheck.require(window.focused === background)
    let key = "mark-read:" + failureID
    awaitReadCheck("Cohub persistence failure did not appear in Problems") {
        device.conversations.contains { $0.id == failureID && $0.unread } && device.problems.contains {
            $0.activityKey?.hasSuffix(":" + key) == true && !$0.detail.isEmpty && $0.resolvedAt == nil
        }
    }
    try files.removeItem(at: organization)
    try files.moveItem(at: backup, to: organization)
    window.selectTab(offList.id)
    window.selectTab(background.id)
    try awaitReadCheck("the read failure did not recover on refocus") {
        try seen(failureID) == firstMessage && device.problems.contains { $0.activityKey?.hasSuffix(":" + key) == true && $0.resolvedAt != nil }
    }
    print("PASS Mac MarkRead Cohub write failure and recovery")
}

@MainActor private func exerciseCodexReadDelivery(device: DeviceStore, transport: Transport, home: URL, resources: URL) throws {
    let runtime = "synthetic-codex-mark-read"
    let id = "\(runtime):thread-0"
    _ = try transport.upsertRuntime(RuntimeInstance(enabled: true, id: runtime, name: "Synthetic Codex MarkRead",
        typeId: .codex166, gatewayId: "default",
        settings: ["binary": resources.appendingPathComponent("codex").path, "agentDir": home.path,
                   "nodeBinary": resources.appendingPathComponent("node").path]),
        execution: RuntimeExecution(transport: .local, home: .existing(path: home.path), remoteResourcesDirectory: nil))
    try awaitReadCheck("synthetic Codex receipt missing from the directory") {
        let page = try transport.list()
        guard page.conversations.contains(where: { $0.conversation.id == id && $0.conversation.nativeReadState?.unread == true }) else { return false }
        device.applyList(page)
        return true
    }
    let controller = readCheckWindow()
    let window = controller.model
    defer { controller.close() }
    window.openInNewTab(device.address(of: id))
    let tab = window.focused
    let stateFile = resources.appendingPathComponent("synthetic-read-state.json")
    awaitReadCheck("visible Codex thread did not persist a native read receipt") {
        controller.window?.contentView?.layoutSubtreeIfNeeded()
        tab.reading.table.scrollToBottom()
        tab.reading.table.measureVisibleBand()
        return FileManager.default.fileExists(atPath: stateFile.path) && device.conversations.contains { $0.id == id && !$0.unread }
    }
    print("PASS Mac MarkRead Codex native receipt after display")
}
#endif
