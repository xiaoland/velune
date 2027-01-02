#if VELUNE_DEV_CHECKS
import AppKit
import Darwin
import Foundation
import VeluneBindings

@MainActor func markReadEvidenceCheck() -> Never {
    func check() throws -> Bool {
        NativeCheck.require(Bundle.main.object(forInfoDictionaryKey: "LSBackgroundOnly") as? Bool == true)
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
        let common = CommandLine.arguments.contains("--check-mark-read-common")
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
                let window = ConversationWindowModel(application: device, kind: .workspace)
                let tab = window.focused
                let store = tab.store
                defer { window.noteWindowClosed() }
                let pane = ConversationTranscriptViewController(tab: tab, window: window)
                pane.view.frame = CGRect(x: 0, y: 0, width: 800, height: 600)
                store.readForegroundForCheck = true
                store.noteFocused()
                open(window, store)
                pane.setShowingTranscript(true)
                let table = tab.reading.table
                let deadline = Date().addingTimeInterval(10)
                while Date() < deadline {
                    pane.view.layoutSubtreeIfNeeded()
                    table.scrollToBottom()
                    table.measureVisibleBand()
                    if store.loadedConversationID == id, store.transcript.rows.count == count,
                       let rowID = table.entries.dropLast().last?.id, let scroll = table.scroll, let cell = table.visibleCells[rowID],
                       (cell.frame.maxY >= scroll.contentView.bounds.minY && cell.frame.maxY <= scroll.contentView.bounds.maxY), table.isAtBottom,
                       device.conversations.contains(where: { $0.id == id && !$0.unread }) {
                        let stored = try JSONSerialization.jsonObject(with: Data(contentsOf: organization)) as? [String: Any]
                        let marks = (stored?["organization"] as? [String: Any])?["conversations"] as? [[String: Any]]
                        let seen = marks?.first { $0["conversationID"] as? String == id }?["seenActivityUnixMs"] as? Int64
                        NativeCheck.require(seen != nil && seen == listed.conversation.updatedAtUnixMs, "MarkRead must persist the displayed activity")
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
            try exercise("open-at-bottom", id: id, count: 1) { _, store in
                store.adopt(SnapshotResult(snapshot: opened))
                store.noteFocused()
            }
            let sidebarNative = "00000000-0000-4000-8000-000000000010"
            let sidebarID = "\(runtime):\(sidebarNative)"
            let lines = try record("sidebar-first", parent: nil, date: "2026-01-01T00:00:00Z", session: sidebarNative)
                + record("sidebar-latest", parent: "sidebar-first", date: "2026-01-02T00:00:00Z", session: sidebarNative)
            try lines.write(to: project.appendingPathComponent(sidebarNative + ".jsonl"))
            try exercise("sidebar-open", id: sidebarID, count: 2) { window, _ in
                window.open(device.address(of: sidebarID), resolved: device.conversations.first { $0.id == sidebarID })
            }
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
            NativeCheck.require(NSApp.activationPolicy() == .prohibited && !NSApp.isActive
                && NSApp.windows.allSatisfy { !$0.isVisible && !$0.isKeyWindow && !$0.isMainWindow },
                "MarkRead checks must stay offscreen without taking focus")
            return true
        }
        try (first + second).write(to: file)
        let latest = try transport.list()
        let row = NativeCheck.unwrap(latest.conversations.first { $0.conversation.id == id }, "更新后找不到已读检查的会话")
        NativeCheck.require(row.unread && row.conversation.updatedAtUnixMs == 1_767_312_000_000)
        NativeCheck.require(row.conversation.nativeReadState == nil)
        let stale = ConversationReference(runtimeId: runtime, conversationId: id, nativeReadState: nil,
                                          displayedActivityUnixMs: opened.conversation.updatedAtUnixMs)
        do {
            _ = try transport.organizeConversations([stale], .markRead)
            NativeCheck.fail("Explicit T0 must conflict with the indexed T1")
        } catch {
            NativeCheck.require(AppProblem.failure(error).code == "displayed_activity_conflict", "Expected a displayed activity conflict for explicit T0")
        }

        let device = DeviceStore(transport: transport)
        device.applyList(latest)
        device.markRead(stale, visit: ConversationVisit())
        let drained = DispatchGroup()
        drained.enter()
        device.performOnQueue { drained.leave() }
        NativeCheck.require(drained.wait(timeout: .now() + 10) == .success, "MarkRead write did not finish")
        RunLoop.main.run(until: Date().addingTimeInterval(0.02))
        let journal = try transport.telemetryResult.get().binding.problemRecords(scope: home.path).records
        let conflicts = device.problems.filter { $0.failureClass == .stale }.map(\.source)
            + journal.filter { $0.failure.failureClass == .stale || $0.activity.operation.template == "bindings.organize_conversations" }.map { $0.activity.operation.template }
        NativeCheck.require(conflicts.isEmpty, "Automatic read conflicts appeared in Problems: \(conflicts)")
        let result = try transport.list().conversations.first { $0.conversation.id == id }!
        let stored = try JSONSerialization.jsonObject(with: Data(contentsOf: organization)) as? [String: Any]
        let marks = (stored?["organization"] as? [String: Any])?["conversations"] as? [[String: Any]]
        let seen = marks?.first { $0["conversationID"] as? String == id }?["seenActivityUnixMs"] as? Int64
        NativeCheck.require(!NSApp.isActive && NSApp.windows.isEmpty)
        print("Mac MarkRead Eval: displayed=1767225600000 indexed=1767312000000 unread=\(result.unread) seen=\(seen.map(String.init) ?? "none")")
        return result.unread && seen == nil
    }
    do { exit(try check() ? 0 : 1) }
    catch {
        FileHandle.standardError.write(Data("Mac MarkRead Eval fixture failed\n".utf8))
        exit(2)
    }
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
    device.performOnQueue { drained.leave() }
    NativeCheck.require(drained.wait(timeout: .now() + 10) == .success)
    RunLoop.main.run(until: Date().addingTimeInterval(0.05))
}

@MainActor private func exerciseCohubReadDelivery(device: DeviceStore, transport: Transport, runtime: String,
                                                   resources: URL, organization: URL) throws {
    let id = "\(runtime):space/lagging-directory"
    let offListID = "\(runtime):space/off-list"
    let failureID = "\(runtime):space/write-failure"
    let displayed: Int64 = 1_767_312_000_000
    let window = ConversationWindowModel(application: device, kind: .workspace)
    defer { window.noteWindowClosed() }
    func seen(_ id: String) throws -> Int64? {
        let stored = try JSONSerialization.jsonObject(with: Data(contentsOf: organization)) as? [String: Any]
        let marks = (stored?["organization"] as? [String: Any])?["conversations"] as? [[String: Any]]
        return marks?.first { $0["conversationID"] as? String == id }?["seenActivityUnixMs"] as? Int64
    }
    func pane(for tab: ConversationTab) -> ConversationTranscriptViewController {
        tab.store.readForegroundForCheck = true
        let pane = ConversationTranscriptViewController(tab: tab, window: window)
        pane.view.frame = CGRect(x: 0, y: 0, width: 800, height: 600)
        pane.setShowingTranscript(true)
        return pane
    }
    func render(_ pane: ConversationTranscriptViewController, tab: ConversationTab) -> Bool {
        pane.view.layoutSubtreeIfNeeded()
        let table = tab.reading.table
        table.scrollToBottom()
        table.measureVisibleBand()
        guard let row = table.entries.dropLast().last, let cell = table.visibleCells[row.id], let scroll = table.scroll else { return false }
        return (cell.frame.maxY >= scroll.contentView.bounds.minY && cell.frame.maxY <= scroll.contentView.bounds.maxY) && table.isAtBottom
    }

    let initial = try transport.list()
    NativeCheck.require(initial.conversations.contains { $0.conversation.id == id && $0.unread && $0.conversation.updatedAtUnixMs != displayed })
    NativeCheck.require(initial.conversations.contains { $0.conversation.id == failureID && $0.unread && $0.conversation.updatedAtUnixMs == displayed })
    device.applyList(initial)
    window.openInNewTab(device.address(of: failureID))
    let background = window.focused
    window.openInNewTab(device.address(of: id))
    let tab = window.focused
    window.openInNewTab()
    let backgroundPane = pane(for: background)
    let transcript = pane(for: tab)
    awaitReadCheck("background Cohub transcript did not load") {
        render(backgroundPane, tab: background) && background.store.loadedConversationID == failureID
            && background.store.snapshot?.conversation.updatedAtUnixMs == displayed
    }
    drainReadCheckQueue(device)
    let backgroundSeen = try seen(failureID)
    NativeCheck.require(backgroundSeen == nil && device.conversations.contains { $0.id == failureID && $0.unread },
                 "a displayed background tab must remain unread")
    print("PASS Mac MarkRead Cohub background control")
    awaitReadCheck("lagging-directory Cohub transcript did not load") {
        render(transcript, tab: tab) && tab.store.loadedConversationID == id
            && tab.store.snapshot?.conversation.updatedAtUnixMs == displayed
    }
    window.open(device.address(of: id))
    NativeCheck.require(window.focused === tab)
    drainReadCheckQueue(device)

    try Data().write(to: resources.appendingPathComponent("directory-caught-up"))
    try awaitReadCheck("Cohub index did not catch up") {
        let page = try transport.list()
        guard page.conversations.contains(where: { $0.conversation.id == id && $0.conversation.updatedAtUnixMs == displayed }) else { return false }
        device.applyList(page)
        return true
    }
    try awaitReadCheck("focused Cohub tab stayed unread after the directory caught up") {
        try seen(id) == displayed && device.conversations.contains { $0.id == id && !$0.unread }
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
        tab.store.snapshot?.conversation.updatedAtUnixMs == next && render(transcript, tab: tab)
    }
    try awaitReadCheck("a new Cohub message displayed in the foreground was not marked read") {
        try seen(id) == next && device.conversations.contains { $0.id == id && !$0.unread }
    }
    print("PASS Mac MarkRead Cohub foreground arrival")

    NativeCheck.require(!device.conversations.contains { $0.id == offListID })
    window.openInNewTab(device.address(of: offListID))
    let offList = window.focused
    let offListPane = pane(for: offList)
    try awaitReadCheck("visible off-list Cohub history was not marked read") {
        try render(offListPane, tab: offList) && seen(offListID) == displayed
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
    window.open(device.address(of: failureID))
    try awaitReadCheck("the read failure did not recover on refocus") {
        try seen(failureID) == displayed && device.problems.contains { $0.activityKey?.hasSuffix(":" + key) == true && $0.resolvedAt != nil }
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
    let window = ConversationWindowModel(application: device, kind: .workspace)
    defer { window.noteWindowClosed() }
    window.openInNewTab(device.address(of: id))
    let tab = window.focused
    tab.store.readForegroundForCheck = true
    awaitReadCheck("Codex transcript did not load its native read receipt") { tab.store.loadedConversationID == id }
    drainReadCheckQueue(device)
    let stateFile = resources.appendingPathComponent("synthetic-read-state.json")
    NativeCheck.require(!FileManager.default.fileExists(atPath: stateFile.path), "Codex marked the thread read before the transcript was displayed")
    let pane = ConversationDetailViewController(window: window, tab: tab)
    pane.view.frame = CGRect(x: 0, y: 0, width: 800, height: 600)
    awaitReadCheck("visible Codex thread did not persist a native read receipt") {
        pane.view.layoutSubtreeIfNeeded()
        return FileManager.default.fileExists(atPath: stateFile.path) && device.conversations.contains { $0.id == id && !$0.unread }
    }
    print("PASS Mac MarkRead Codex native receipt after display")
}
#endif
