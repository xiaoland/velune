#if VELUNE_DEV_CHECKS
import Foundation
import UserNotifications
import VeluneBindings

@MainActor func checkOwnerEvents(transport: Transport, seed: SnapshotResult, home: URL) throws {
    let runtime = "synthetic-codex"
    let selection = ModelSelection.native(providerId: "openai", modelId: "synthetic-native")
    func turn(_ text: String) -> ComposedTurn {
        ComposedTurn(text: text, effort: nil, permissionMode: nil, attachments: [])
    }
    func wireTime(_ marker: String) throws -> Int64 {
        let path = home.appendingPathComponent(marker)
        let until = ProcessInfo.processInfo.systemUptime + 12
        while ProcessInfo.processInfo.systemUptime < until {
            if let value = try? String(contentsOf: path, encoding: .utf8),
               let received = Int64(value.trimmingCharacters(in: .whitespacesAndNewlines)) { return received }
            RunLoop.main.run(until: Date().addingTimeInterval(0.05))
        }
        throw TransportError.rejected("no native receipt for \(marker)")
    }
    guard let id = seed.snapshot?.conversation.id else {
        throw TransportError.rejected("missing synthetic seed")
    }
    func observe(_ label: String, until predicate: () -> Bool) throws {
        let deadline = ProcessInfo.processInfo.systemUptime + 6
        while !predicate(), ProcessInfo.processInfo.systemUptime < deadline {
            RunLoop.main.run(until: Date().addingTimeInterval(0.01))
        }
        guard predicate() else { throw TransportError.rejected("missing presentation change: \(label)") }
    }

    let device = DeviceStore(transport: transport)
    var notifications: [UNNotificationRequest] = []
    device.captureCheckNotifications { notifications.append($0) }
    device.applyList(try transport.list())
    device.start()
    let conversation = ConversationStore(device: device)
    conversation.openLinkedConversation(id: id)
    try observe("open synthetic conversation") { conversation.loadedConversationID == id && conversation.canShowBackgroundTasks }
    let panel = BackgroundTasksModel()
    let panelWatch = Task { await panel.follow(conversation) }
    defer {
        panelWatch.cancel()
        conversation.close()
    }
    let sent = try transport.send(TurnSubmission(runtimeID: runtime, selection: selection,
            turn: turn("hold for owner queue")),
            to: .conversation(sourceRuntimeID: runtime, id: id))
    _ = try wireTime("owner-event-stream")
    let streamEnd = ProcessInfo.processInfo.systemUptime + 8
    var streaming = sent.snapshot
    while streaming?.runState != .running ||
            streaming?.messages.contains(where: { $0.blocks.contains(.text(text: "synthetic stream delta")) }) != true {
        guard ProcessInfo.processInfo.systemUptime < streamEnd else {
            throw TransportError.rejected("live snapshot must show the streamed delta during the active turn")
        }
        guard let cursor = streaming?.cursor ?? seed.snapshot?.cursor else {
            throw TransportError.rejected("synthetic conversation must have a delivery cursor")
        }
        let watch = ConversationWatch(runtimeId: runtime, conversationId: id, since: cursor)
        if let change = try transport.waitForChanges(conversations: [watch]).conversations.first,
           case .changed(let value) = change.update {
            streaming = value
        }
    }
    print("PASS native foreground Send and streaming delta visible together")
    for (gate, expected) in [("begin-owner-background", BackgroundTaskStatus.running),
                            ("end-owner-background", .completed)] {
        try Data().write(to: home.appendingPathComponent(gate))
        try observe("background task \(expected)") {
            panel.listedTasks.contains { $0.title == "synthetic background work" && $0.status == expected }
        }
    }
    print("PASS background panel model received running and completed task through AwaitChanges")
    let queued = try transport.sendQueue(runtimeID: runtime, conversationID: id,
        operation: .add(sourceRuntimeId: runtime, targetRuntimeId: runtime, selection: selection,
                        turn: turn("continue owner queue")))
    guard case .queued = queued.submissionReceipt else {
        throw TransportError.rejected("foreground turn must hold the queue entry")
    }
    try Data().write(to: home.appendingPathComponent("release-owner-queue"))
    _ = try wireTime("owner-event-owner")
    print("PASS native terminal event dispatched the next queued submission")

    let format = DateFormatter()
    format.locale = Locale(identifier: "en_US_POSIX")
    format.timeZone = TimeZone(secondsFromGMT: 0)
    format.dateFormat = "yyyyMMdd'T'HHmmss'Z'"
    let scheduledWindow = ScheduledTasksModel(store: device)
    let scheduledWatch = Task { await scheduledWindow.follow() }
    defer { scheduledWatch.cancel() }
    try observe("initial scheduled tasks") { scheduledWindow.state != nil }
    let start = format.string(from: Date().addingTimeInterval(4))
    let scheduled = try transport.scheduledTasks(.save(task: ScheduledTask(
        id: "", revision: 0, name: "Synthetic deadline", prompt: "synthetic scheduled dispatch",
        rrule: "DTSTART:\(start)\nRRULE:FREQ=DAILY;COUNT=1", timeZone: "UTC", status: .active,
        target: .newConversation(runtimeId: runtime, workingDirectories: [home.path], worktree: false),
        model: selection, effort: nil, permissionMode: nil, notifyOnlyFailures: false,
        nextRunAtUnixMs: nil, source: nil, issue: nil)))
    guard let task = scheduled.tasks.first, let due = task.nextRunAtUnixMs else {
        throw TransportError.rejected("missing scheduled deadline")
    }
    let dispatched = try wireTime("owner-event-scheduled")
    guard dispatched >= due else { throw TransportError.rejected("scheduled prompt dispatched before its deadline") }
    try observe("scheduled task completed") {
        let runs = scheduledWindow.state?.runs.filter { $0.taskId == task.id } ?? []
        return runs.count == 1 && runs.first?.phase == .completed
    }
    print("PASS scheduled prompt dispatched once, \(dispatched - due) ms after deadline, and settled through AwaitChanges")
    try checkQuotaAlertEvent(transport: transport, device: device, home: home)
    try observe("quota notification") {
        notifications.contains { $0.content.title == "Synthetic quota events" && $0.identifier.hasPrefix("quota:") }
    }
    print("PASS device notifier submitted synthetic quota alert from its data cursor")
    try checkExternalHistoryEvents(home: home)
    try checkHistoryProblemJournal(home: home)
}

private func dataCursor(_ transport: Transport, _ topic: DataTopic) throws -> DataCursor {
    guard let value = try transport.waitForChanges(topics: [DataCursor(topic: topic, cursor: 0)]).topics.first else {
        throw TransportError.rejected("missing initial cursor for \(topic)")
    }
    return value
}

private func awaitData(_ transport: Transport, _ cursor: inout DataCursor,
                       read: () throws -> Bool) throws {
    let end = ProcessInfo.processInfo.systemUptime + 8
    while ProcessInfo.processInfo.systemUptime < end {
        guard let change = try transport.waitForChanges(topics: [cursor]).topics.first else { continue }
        cursor = change
        if try read() { return }
    }
    throw TransportError.rejected("did not receive updated \(cursor.topic) state")
}

@MainActor private func checkQuotaAlertEvent(transport: Transport, device: DeviceStore, home: URL) throws {
    let binary = home.appendingPathComponent("synthetic-agy")
    let script = """
    #!/bin/sh
    if [ "$1" = --version ]; then printf '%s\n' 1.5.9; exit 0; fi
    if [ "$1" = acp ]; then
        IFS= read -r request
        printf '%s\n' '{"jsonrpc":"2.0","id":1,"result":{"protocolVersion":1}}'
        IFS= read -r request
        printf '%s\n' '{"jsonrpc":"2.0","id":2,"result":{"sessionId":"fixture-session","models":{"availableModels":[{"modelId":"gemini-4-hydrogen-medium","name":"Gemini 4 Hydrogen (Medium)"}]}}}'
        exit 0
    fi
    [ "$1" = -p ] && [ "$2" = /usage ] || exit 1
    printf '%s\n' '{"status":"SUCCESS","command":{"name":"usage","data":{"groups":[{"name":"Gemini Models","description":"Models within this group: Gemini 4 Hydrogen","buckets":[{"id":"gemini-weekly","window":"weekly","remaining_fraction":0,"reset_time":"2031-04-09T11:19:33Z"}]}]}}}'
    """
    try script.write(to: binary, atomically: true, encoding: .utf8)
    try FileManager.default.setAttributes([.posixPermissions: 0o700], ofItemAtPath: binary.path)
    let provider = "synthetic-quota-events"
    _ = try transport.saveProvider(gatewayID: "default", provider: ProviderDraft(
        id: provider, name: "Synthetic quota events", protocol: .messages, endpoint: "",
        executionBackend: .antigravityCli(binary: binary.path, sshDestination: nil), requestProfile: .native,
        authenticationSource: .antigravityCli, quotaSource: .antigravityCliUsage, models: [],
        quotaLimits: [QuotaLimit(windowId: "gemini-weekly", maxUsedPercent: 70)], codexClientVersion: nil),
        authenticationEdit: .keep)
    device.applyList(try transport.list())
    var cursor = try dataCursor(transport, .quotaAlerts)
    let since = try transport.quotaAlerts(since: 0).cursor
    _ = try transport.providerQuota(gatewayID: "default", providerID: provider, refresh: true)
    try awaitData(transport, &cursor) {
        try transport.quotaAlerts(since: since).alerts.contains {
            $0.providerId == provider && $0.windowId == "gemini-weekly"
        }
    }
    print("PASS synthetic quota alert arrived through its own data cursor")
}

@MainActor private func checkExternalHistoryEvents(home: URL) throws {
    let transport = Transport(stateDirectory: home.appendingPathComponent("external-history-core"),
                              resourcesDirectory: Bundle.main.resourceURL!)
    defer { _ = try? transport.close() }
    // This transcript is written outside Velune and has no recorded initiator.
    try transport.showAllOriginsForCheck()
    let runtime = "external-claude"
    let nativeID = "00000000-0000-4000-8000-0000000000f1"
    let id = "\(runtime):\(nativeID)"
    let agent = home.appendingPathComponent("external-claude-files")
    let project = home.path.map { $0.isASCII && ($0.isLetter || $0.isNumber) ? $0 : "-" }
    let directory = agent.appendingPathComponent("projects/\(String(project))")
    try FileManager.default.createDirectory(at: directory, withIntermediateDirectories: true)
    let file = directory.appendingPathComponent("\(nativeID).jsonl")
    func record(_ uuid: String, parent: String?, text: String, timestamp: String) throws -> Data {
        let value: [String: Any] = [
            "type": "user", "uuid": uuid, "parentUuid": parent.map { $0 as Any } ?? NSNull(),
            "sessionId": nativeID, "cwd": home.path, "timestamp": timestamp,
            "message": ["role": "user", "content": text],
        ]
        var bytes = try JSONSerialization.data(withJSONObject: value)
        bytes.append(10)
        return bytes
    }
    try record("user-1", parent: nil, text: "External first line", timestamp: "2026-01-01T00:00:00Z").write(to: file)
    let binary = home.appendingPathComponent("synthetic-external-claude")
    try "#!/bin/sh\nprintf '2.1.286 (Claude Code)\\n'\n".write(to: binary, atomically: true, encoding: .utf8)
    try FileManager.default.setAttributes([.posixPermissions: 0o700], ofItemAtPath: binary.path)
    let configuration = try transport.list()
    _ = try transport.upsertRuntime(RuntimeInstance(enabled: true, id: runtime, name: "Synthetic external Claude",
        typeId: .claudeCode, gatewayId: configuration.gateways.first?.id ?? "default",
        settings: ["binary": binary.path, "agentDir": agent.path]),
        execution: RuntimeExecution(transport: .local, home: .existing(path: home.path), remoteResourcesDirectory: nil))
    let listed = try transport.list()
    guard let oldRow = listed.conversations.first(where: { $0.conversation.id == id }),
          let old = try transport.readFullConversation(runtimeID: runtime, conversationID: id).snapshot else {
        throw TransportError.rejected("external history fixture unavailable")
    }
    var token = try transport.waitForConversationListChange(0)
    var watch: [ConversationWatch] = [ConversationWatch(runtimeId: runtime, conversationId: id, since: old.cursor)]
    let bytes = try record("user-2", parent: "user-1", text: "External appended line", timestamp: "2026-01-02T00:00:00Z")
    DispatchQueue.global().asyncAfter(deadline: .now() + .milliseconds(160)) {
        guard let writer = try? FileHandle(forWritingTo: file) else { return }
        defer { _ = try? writer.close() }
        _ = try? writer.seekToEnd()
        try? writer.write(contentsOf: bytes)
    }
    let started = ProcessInfo.processInfo.systemUptime
    var listChanged = false
    var lastUpdated = oldRow.conversation.updatedAtUnixMs
    var listNotices = 0
    var historyNotices = 0
    while ProcessInfo.processInfo.systemUptime - started < 6 {
        let notice = try transport.waitForChanges(list: listChanged ? nil : token, conversations: watch)
        if notice.list != token, !listChanged {
            listNotices += 1
            if let row = try transport.indexedConversationList().visibleSnapshot?.conversations.first(where: { $0.conversation.id == id }) {
                lastUpdated = row.conversation.updatedAtUnixMs
                listChanged = lastUpdated != oldRow.conversation.updatedAtUnixMs
            }
            token = notice.list
        }
        if let change = notice.conversations.first, case .changed(let update) = change.update {
            historyNotices += 1
            watch = [ConversationWatch(runtimeId: runtime, conversationId: id, since: update.cursor)]
            if update.messages.contains(where: { $0.blocks.contains(.text(text: "External appended line")) }) {
                watch.removeAll()
            }
        }
        if listChanged && watch.isEmpty {
            print("PASS external file append updated watched history and indexed list through AwaitChanges")
            let device = DeviceStore(transport: transport)
            let beforeDeletion = try transport.list()
            device.applyList(beforeDeletion)
            guard beforeDeletion.historyFailures.isEmpty, device.conversations.map(\.id) == [id] else {
                throw TransportError.rejected("expected one indexed row from a healthy runtime before deletion")
            }
            device.start()
            try FileManager.default.removeItem(at: file)
            let deadline = ProcessInfo.processInfo.systemUptime + 6
            while !device.conversations.isEmpty, ProcessInfo.processInfo.systemUptime < deadline {
                RunLoop.main.run(until: Date().addingTimeInterval(0.01))
            }
            guard device.conversations.isEmpty else {
                throw TransportError.rejected("the list subscription kept the last row after deletion")
            }
            print("PASS indexed list subscription cleared the last row after native file deletion")
            return
        }
    }
    let lines = (try? String(contentsOf: file, encoding: .utf8).split(separator: "\n").count) ?? 0
    throw TransportError.rejected("external edit did not reach both deliveries (lines=\(lines), listNotices=\(listNotices), historyNotices=\(historyNotices), transcriptChanged=\(watch.isEmpty), original=\(String(describing: oldRow.conversation.updatedAtUnixMs)), current=\(String(describing: lastUpdated)))")
}

@MainActor private func checkHistoryProblemJournal(home: URL) throws {
    let transport = Transport(stateDirectory: home.appendingPathComponent("history-problem-core"),
                              resourcesDirectory: Bundle.main.resourceURL!)
    defer { _ = try? transport.close() }
    let runtime = RuntimeInstance(enabled: true, id: "synthetic", name: "Synthetic Claude",
                                  typeId: .claudeCode, gatewayId: "default", settings: [:])
    try problemWorkerResultForCheck {
        let binding = try transport.telemetryResult.get().binding
        let scope = transport.stateDirectory.path
        let attempt = try binding.beginProblemAttempt(scope: scope)
        let activity = ProblemActivity(id: "independent-check", operation: LocalizedText(template: runtime.name, args: []),
                                       subject: "Synthetic check", conversationId: nil, peerId: nil)
        _ = try binding.applyProblemEvent(scope: scope, event: .failed(activity: activity, attempt: attempt,
            failure: Failure(message: "independent journal item", code: "synthetic", phase: "check", currentRevision: nil, failureClass: .defect),
            occurredAtUnixMs: 1, operationId: nil, userFacing: nil))
    }
    let device = DeviceStore(transport: transport)
    var snapshot = try transport.list()
    snapshot.runtimeInstances = [runtime]
    func copy(_ title: String) -> UserFacing {
        UserFacing(title: LocalizedText(template: title, args: []),
                   explanation: LocalizedText(template: "这是 Velune 的问题，不是你的操作有误。", args: []), recovery: [.copyDiagnostics])
    }
    let index = HistoryFailure(runtimeId: runtime.id, stage: .index, conversationId: nil,
        failure: Failure(message: "synthetic enumeration failure", code: "list_refused",
                         phase: "history_index", currentRevision: nil, failureClass: .unavailable), health: nil, userFacing: copy("读取会话列表"))
    let summary = HistoryFailure(runtimeId: runtime.id, stage: .summary, conversationId: "synthetic:1",
        failure: Failure(message: "synthetic summary failure", code: "helper_refused",
                         phase: "helper", currentRevision: nil, failureClass: .unavailable), health: nil, userFacing: copy("读取会话摘要"))
    let linked = HistoryFailure(runtimeId: runtime.id, stage: .linkedSegment, conversationId: "synthetic:1",
        failure: Failure(message: "synthetic segment failure", code: "helper_refused",
                         phase: "helper", currentRevision: nil, failureClass: .unavailable), health: nil, userFacing: copy("读取关联会话"))
    snapshot.historyFailures = [index, summary, linked]
    snapshot.harnessExecutableHealth = [runtime.id: .unavailable(
        reason: .probeTimeout(field: .binary, path: "/synthetic/cage/claude"),
        actions: [.retry, .redetect], message: "探测程序超时", failureClass: nil, userFacing: nil)]
    func acceptList() {
        let work = problemWorkForCheck(transport)
        ProblemWork.$current.withValue(work) {
            device.problemLog.reconcileListProblems(snapshot)
            device.applyList(snapshot)
        }
    }
    acceptList()
    acceptList()
    snapshot.historyFailures = [summary, linked]
    snapshot.harnessExecutableHealth = nil
    acceptList()

    func drain(_ log: DeviceProblemLog) throws {
        var complete = false
        log.afterPendingWrites { complete = true }
        let deadline = Date().addingTimeInterval(5)
        while !complete && Date() < deadline { RunLoop.main.run(until: Date().addingTimeInterval(0.01)) }
        guard complete else { throw TransportError.rejected("history problem journal did not finish") }
    }
    try drain(device.problemLog)
    let replay = DeviceStore(transport: transport)
    try drain(replay.problemLog)
    let records = replay.problems
    let activeHistory = records.filter { $0.code == "helper_refused" && $0.phase == "helper" && $0.resolvedAt == nil }
    guard records.count == 5,
          records.contains(where: { $0.detail == "independent journal item" }),
          activeHistory.count == 2, Set(activeHistory.map(\.title)).count == 2,
          activeHistory.allSatisfy({ $0.userFacing?.recovery == [.copyDiagnostics] }),
          records.contains(where: { $0.code == "list_refused" && $0.phase == "history_index" && $0.resolvedAt != nil }),
          records.contains(where: {
              $0.code == "probe_timeout" && $0.phase == "executable_resolution" && $0.resolvedAt == nil &&
              $0.detail.contains("/synthetic/cage/claude") && !$0.detail.contains("ProbeTimeout")
          }),
          records.filter({ $0.detail != "independent journal item" }).allSatisfy({ $0.subject?.contains(runtime.name) == true }) else {
        throw TransportError.rejected("history problem replay lost a stage, cause, runtime, or recovery")
    }
    print("PASS history journal replay preserves independently resolved sources, stages and structured Cage probe timeout")
}
#endif
