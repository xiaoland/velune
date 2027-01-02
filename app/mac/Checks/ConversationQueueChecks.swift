#if VELUNE_DEV_CHECKS
import AppKit
import Combine
import VeluneBindings

extension ConversationStore {
    static func checkQueueWithdrawal(transport: Transport, seed: SnapshotResult, home: URL) throws {
        let runtimeID = "synthetic-codex"
        let native = ModelSelection.native(providerId: "openai", modelId: "synthetic-native")
        guard let conversationID = seed.snapshot?.conversation.id else {
            throw TransportError.rejected("missing queue withdrawal fixture conversation")
        }
        func wait(_ operation: String, until ready: () -> Bool) throws {
            let deadline = Date().addingTimeInterval(8)
            while !ready(), Date() < deadline { RunLoop.main.run(until: Date().addingTimeInterval(0.01)) }
            guard ready() else { throw TransportError.rejected("queue withdrawal: \(operation)") }
        }
        try wait("the initial turn must be idle") {
            (try? transport.snapshot(runtimeID: runtimeID, conversationID: conversationID).snapshot?.runState) == .idle
        }
        let running = try transport.send(TurnSubmission(runtimeID: runtimeID, selection: native,
            turn: ComposedTurn(text: "hold for queue withdrawal", effort: nil, permissionMode: nil, attachments: [])),
            to: .conversation(sourceRuntimeID: runtimeID, id: conversationID))
        let device = DeviceStore(transport: transport)
        device.applyList(try transport.list())
        let window = ConversationWindowModel(application: device, kind: .workspace)
        let tab = window.focused
        let store = tab.store
        defer { store.close(); window.list.close() }
        store.adopt(running)
        device.composerInputs.poll(force: true)
        try wait("input directory must be available") { device.composerInputs.ownerID != nil }
        let previous = window.composer(for: tab)
        previous.restoreSavedDraft(.init(text: "existing unsent draft", attachments: []))
        device.composerInputs.bind(conversationID, input: previous)
        try wait("original draft must be saved") {
            device.composerInputs.inputID(for: conversationID) == previous.id && !device.composerInputs.isDirty(previous.id)
        }
        let attachment = home.appendingPathComponent("queue-withdrawal.txt")
        let bytes = Data("queued attachment".utf8)
        try bytes.write(to: attachment)
        let queued = try transport.sendQueue(runtimeID: runtimeID, conversationID: conversationID,
            operation: .add(sourceRuntimeId: runtimeID, targetRuntimeId: runtimeID, selection: native,
                turn: ComposedTurn(text: "queued draft", effort: "low", permissionMode: "read-only", attachments: [attachment.path])))
        guard case .queued(let id) = queued.submissionReceipt,
              let original = queued.snapshot?.followUp.queue.first(where: { $0.id == id }) else {
            throw TransportError.rejected("the fixture message must remain queued")
        }
        let edited = try transport.sendQueue(runtimeID: runtimeID, conversationID: conversationID,
            operation: .edit(id: id, text: "revised queued draft"))
        store.adopt(edited)
        guard let revised = store.followUp.queue.first(where: { $0.id == id }),
              original.editContext?.revision != revised.editContext?.revision else {
            throw TransportError.rejected("the fixture must expose a newer queue revision")
        }
        let settledProblems = Set(device.problems.map(\.id))
        store.removeQueued(original)
        try wait("the stale removal rejection must become visible") {
            device.problems.contains { !settledProblems.contains($0.id) && $0.detail.contains(L10n.text("此排队消息已变化")) }
        }
        print("PASS queue rejection: the core refusal reason is visible instead of dropping the reviewed click")

        let probeReceipt = try transport.sendQueue(runtimeID: runtimeID, conversationID: conversationID,
            operation: .add(sourceRuntimeId: runtimeID, targetRuntimeId: runtimeID, selection: native,
                turn: ComposedTurn(text: "removal probe", effort: nil, permissionMode: nil, attachments: [])))
        guard case .queued(let probeID) = probeReceipt.submissionReceipt,
              let probe = probeReceipt.snapshot?.followUp.queue.first(where: { $0.id == probeID }) else {
            throw TransportError.rejected("the action-only probe must remain queued")
        }
        var actionOnly = probeReceipt
        guard let actionIndex = actionOnly.snapshot?.followUp.queue.firstIndex(where: { $0.id == probeID }) else {
            throw TransportError.rejected("the action-only fixture must keep its queue row")
        }
        actionOnly.snapshot?.followUp.queue[actionIndex].actions.remove.enabled = false
        actionOnly.snapshot?.followUp.queue[actionIndex].actions.remove.disabledReason = "合成刷新后不可删除"
        store.adopt(actionOnly)
        let queueController = SendQueueController(store: store, composer: previous, prepareContext: {}, edit: { _ in })
        queueController.remove([probe])
        try wait("the reviewed removal must reach the core after an actions-only refresh") {
            store.followUp.queue.contains { $0.id == id } && !store.followUp.queue.contains { $0.id == probeID }
        }
        print("PASS reviewed queue action: actions-only refresh still submits the captured review")

        store.withdrawQueued(original)
        try wait("the stale request must settle") { !store.checkAccess.isLoading }
        guard device.composerInputs.inputID(for: conversationID) == previous.id,
              store.followUp.queue.contains(revised) else {
            throw TransportError.rejected("a stale withdrawal must keep both the old draft and the revised queue item")
        }
        store.withdrawQueued(revised)
        try wait("the queue item and input binding must both be updated") {
            !store.checkAccess.isLoading && store.followUp.queue.isEmpty &&
                device.composerInputs.inputID(for: conversationID).map { $0 != previous.id } == true
        }
        let restored = window.composer(for: tab)
        let choice = device.composerInputs.targetChoices(for: conversationID)
        guard restored.submission == revised.text,
              restored.attachments.count == 1,
              try Data(contentsOf: restored.attachments[0]) == bytes,
              choice?.runtimeId == runtimeID,
              choice?.choices.contains(where: { $0.runtimeId == runtimeID && $0.choice == TurnChoice(model: native, effort: "low", permissionMode: "read-only") }) == true,
              device.composerInputs.state?.drafts.contains(where: { UUID(uuidString: $0.inputId) == previous.id && $0.summary == "existing unsent draft" }) == true,
              store.isGenerating else {
            throw TransportError.rejected("the restored input must include the exact bytes and execution choices, with its prior draft and active turn preserved")
        }
        print("PASS queue withdrawal: stale revision retained, revised item moved to composer, attachment bytes and execution choices restored, original draft accessible")
    }

    static func checkLateSendEcho(transport: Transport, seed: SnapshotResult, home: URL) throws {
        let runtimeID = "synthetic-codex"
        let native = ModelSelection.native(providerId: "openai", modelId: "synthetic-native")
        let device = DeviceStore(transport: transport)
        device.applyList(try transport.list())
        let catalog = try transport.runtimeModelSnapshot(runtimeID: runtimeID, mode: .automatic).lastGood?.models ?? []
        let store = ConversationStore(device: device)
        store.receivesOffscreenNativeWakesForCheck = true
        store.adopt(seed)
        store.checkAccess.seedModelCatalog(.ready(catalog), runtimeID: runtimeID)
        store.checkAccess.started = true
        defer { store.close() }

        func wait(until ready: () -> Bool) {
            let deadline = ProcessInfo.processInfo.systemUptime + 2
            while !ready(), ProcessInfo.processInfo.systemUptime < deadline {
                RunLoop.main.run(until: Date().addingTimeInterval(0.01))
            }
        }
        store.checkAccess.pollProjection()
        wait { !store.checkAccess.pollPending && store.checkAccess.snapshot?.runState == .idle }
        let target = resolveNextTurn(input: NextTurnInput(runtimeId: runtimeID,
            runtimeType: device.runtimeTypes.first { $0.id == .codex166 }, providers: [],
            catalog: RuntimeModelCatalog.preview(catalog).observation, turnSettings: [], conversationRuntimeId: runtimeID, modelRecordKey: nil,
            kept: TurnChoice(model: native), runtimeChoices: nil, newConversation: .chosen(choice: TurnChoice(model: native))))
        let tab = ConversationTab(activeStore: store)
        let composer = tab.composer
        device.composerInputs.poll(force: true)
        wait { device.composerInputs.ownerID != nil }
        store.checkAccess.requestComposerTarget()
        wait { store.composerTargetIssue == nil && store.canSend }
        let attachment = home.appendingPathComponent("restore-on-rejection.txt")
        try Data("isolated attachment".utf8).write(to: attachment)
        let rejected = "created-failure"
        let history = store.transcript.rows.map(\.id)
        composer.restoreSavedDraft(.init(text: rejected, attachments: [attachment]))
        guard let conversationID = store.loadedConversationID else {
            throw TransportError.rejected("late echo fixture lost its opened conversation")
        }
        device.composerInputs.bind(conversationID, input: composer)
        // A window syncs its inputs with the core through this owner. Restoring a draft needs it.
        let drafts = ComposerDrafts(device: device)
        drafts.adopt(composer, conversationID: conversationID, tab: tab)
        let pinned = ComposerContext(tab: tab, model: composer, fixedTarget: target)
        wait { pinned.submission().canSubmitDraft && device.composerInputs.inputID(for: conversationID) == composer.id }
        let firstSubmission = pinned.submission()
        let firstIssue = ComposerContext(tab: tab, model: composer).inputIssue
        pinned.send()
        guard composer.isEmpty, store.transcript.previews.first?.sending == true else {
            throw TransportError.rejected("clicking Send must stage the draft; action=\(firstSubmission.action), enabled=\(firstSubmission.enabled), issue=\(firstIssue ?? "none")")
        }
        wait { !store.checkAccess.isLoading && composer.submission == rejected }
        // The core restores its own copy, so the path differs while name and bytes must not.
        let restored = composer.attachments.map { "\($0.lastPathComponent):\((try? String(contentsOf: $0, encoding: .utf8)) ?? "unreadable")" }
        guard composer.submission == rejected, restored == ["restore-on-rejection.txt:isolated attachment"],
              store.transcript.rows.map(\.id) == history, store.acceptedSubmissions == 0 else {
            throw TransportError.rejected("rejected input must disappear from the list and restore its exact draft; text=\(composer.submission), attachments=\(restored), accepted=\(store.acceptedSubmissions)")
        }
        let retained = Set(device.composerInputs.state?.inputs.map(\.id) ?? [])
        wait { pinned.submission().canSubmitDraft }
        let retryIssue = ComposerContext(tab: tab, model: composer).inputIssue
        pinned.send()
        guard store.transcript.previews.first?.sending == true else {
            throw TransportError.rejected("retry must stage the retained input; issue=\(retryIssue ?? "none")")
        }
        composer.restoreSavedDraft(.init(text: "new draft while sending", attachments: []))
        func savedFailedInput() -> Bool {
            device.composerInputs.state?.inputs.contains { row in
                guard !retained.contains(row.id), let id = UUID(uuidString: row.id),
                      let saved = device.composerInputs.draft(id) else { return false }
                return saved.text == rejected && saved.attachments.map(\.lastPathComponent) == [attachment.lastPathComponent]
            } == true
        }
        wait { !store.checkAccess.isLoading && savedFailedInput() }
        guard savedFailedInput(), composer.submission == "new draft while sending",
              store.transcript.rows.map(\.id) == history else {
            throw TransportError.rejected("a late failure must preserve the new draft and save the original input")
        }

        let warmSeed = try transport.createAndSend(TurnSubmission(runtimeID: runtimeID, selection: native,
            turn: ComposedTurn(text: "synthetic seed", effort: nil, permissionMode: nil, attachments: [])), in: .directory(home.path), onCreated: { _, _ in })
        guard let warmID = warmSeed.snapshot?.conversation.id, warmID != conversationID else {
            throw TransportError.rejected("late echo needs a separate warm fixture")
        }
        store.adopt(warmSeed)
        store.checkAccess.pollProjection()
        wait { !store.checkAccess.pollPending && store.checkAccess.snapshot?.runState == .idle }
        let warmCatalog = try transport.runtimeModelSnapshot(runtimeID: runtimeID, conversationID: warmID, mode: .automatic).lastGood?.models ?? []
        store.checkAccess.seedModelCatalog(.ready(warmCatalog), runtimeID: runtimeID)
        let prompt = "synthetic late user echo"
        func lastUserRowID() -> String? {
            store.transcript.rows.last(where: { $0.message.role == .user })?.id
        }
        composer.restoreSavedDraft(.init(text: prompt, attachments: []))
        device.composerInputs.bind(warmID, input: composer)
        drafts.adopt(composer, conversationID: warmID, tab: tab)
        wait { pinned.submission().canSubmitDraft }
        let unrecorded = ComposerContext(tab: tab, model: composer)
        guard unrecorded.nextTurnEffort == nil, unrecorded.nextTurn?.canStart == true else {
            throw TransportError.rejected("an unrecorded effort must stay unclaimed and must not block sending")
        }
        unrecorded.selectEffort("medium")
        // A context captures one resolution, so read the store until the choice is resolved.
        wait { store.nextTurn?.effectiveEffort == "medium" && ComposerContext(tab: tab, model: composer).submission().canSubmitDraft }
        let composerContext = ComposerContext(tab: tab, model: composer)
        guard composerContext.nextTurnEffort == "medium" else {
            throw TransportError.rejected("the ordinary composer must display the chosen medium effort")
        }
        composerContext.send()
        guard let staged = store.transcript.previews.first, staged.id.hasPrefix("submission:"),
              staged.blocks == [.text(text: prompt)], staged.sending, composer.isEmpty else {
            throw TransportError.rejected("send must synchronously show its own in-flight message")
        }
        wait { store.acceptedSubmissions == 1 && !store.checkAccess.isLoading }
        device.nativeUserMessageWakes.send("unrelated-conversation")
        guard !store.checkAccess.pollPending else {
            throw TransportError.rejected("a wake for another conversation must not start a read")
        }
        RunLoop.main.run(until: Date().addingTimeInterval(0.5))
        guard store.acceptedSubmissions == 1, store.transcript.previews.first?.id == staged.id,
              !store.transcript.rows.contains(where: { $0.message.copiedText == prompt }),
              store.transcript.previews.first?.sending == false, store.isGenerating else {
            let previews = store.transcript.previews.map { "\($0.id == staged.id ? "staged" : $0.id):\($0.sending)" }
            let echoed = store.transcript.rows.contains { $0.message.copiedText == prompt }
            throw TransportError.rejected("ACK must remove the sending badge without hiding the bubble while waiting for native history; accepted=\(store.acceptedSubmissions), previews=\(previews), echoed=\(echoed), generating=\(store.isGenerating), problems=\(store.device.problems.suffix(3).map { $0.source + ": " + $0.detail })")
        }
        let released = ProcessInfo.processInfo.systemUptime
        try Data().write(to: home.appendingPathComponent("release-user-echo"))
        wait { store.transcript.previews.isEmpty && lastUserRowID() != nil }
        let matching = store.transcript.rows.filter { $0.message.role == .user && $0.message.copiedText == prompt }
        guard matching.count == 1, lastUserRowID() == matching.first?.id,
              matching.first?.id.hasPrefix("submission:") == false, store.isGenerating else {
            throw TransportError.rejected("expected one native input row before any assistant reply")
        }
        let wire = try String(contentsOf: home.appendingPathComponent("wire.jsonl"), encoding: .utf8)
        let requests = try wire.split(separator: "\n").map { try JSONSerialization.jsonObject(with: Data($0.utf8)) as? [String: Any] }
        guard let request = requests.compactMap({ $0 }).first(where: { request in
            guard request["method"] as? String == "turn/start",
                  let params = request["params"] as? [String: Any],
                  let input = params["input"] as? [[String: Any]] else { return false }
            return input.contains { $0["text"] as? String == prompt }
        }), (request["params"] as? [String: Any])?["effort"] as? String == composerContext.nextTurnEffort else {
            throw TransportError.rejected("Codex turn/start must receive the effort displayed in the composer")
        }
        let elapsedMS = Int((ProcessInfo.processInfo.systemUptime - released) * 1000)
        print("PASS Composer send: the displayed medium matches Codex turn/start; immediate pending row, native rejection restored draft, native wake replaced row in \(elapsedMS)ms without polling")
    }

    static func checkBusyGate(transport: Transport, seed: SnapshotResult, home: URL) throws {
        func wait(until ready: () -> Bool) -> Bool {
            let deadline = ProcessInfo.processInfo.systemUptime + 8
            while !ready(), ProcessInfo.processInfo.systemUptime < deadline {
                RunLoop.main.run(until: Date().addingTimeInterval(0.01))
            }
            return ready()
        }
        var failures: [String] = []
        func expect(_ condition: Bool, _ message: String) {
            print("\(condition ? "PASS" : "FAIL") busy gate: \(message)")
            if !condition { failures.append(message) }
        }
        let device = DeviceStore(transport: transport)
        device.applyList(try transport.list())
        let window = ConversationWindowModel(application: device, kind: .workspace)
        let tab = window.focused
        let store = tab.store
        defer { store.close(); window.list.close() }
        let client = device.composerInputs
        let runtimeID = "synthetic-codex"
        let native = ModelSelection.native(providerId: "openai", modelId: "synthetic-native")
        let next = resolveNextTurn(input: NextTurnInput(runtimeId: runtimeID,
            runtimeType: device.runtimeTypes.first { $0.id == .codex166 }, providers: [],
            catalog: try transport.runtimeModelSnapshot(runtimeID: runtimeID, mode: .automatic), turnSettings: [], conversationRuntimeId: runtimeID,
            modelRecordKey: nil, kept: TurnChoice(model: native), runtimeChoices: nil,
            newConversation: .chosen(choice: TurnChoice(model: native))))

        guard store.createConversation(runtimeID: runtimeID, cwd: home.path) else {
            throw TransportError.rejected("could not create the busy gate draft")
        }
        let draftID = store.unsentContextID
        let input = window.composer(for: tab)
        input.restoreSavedDraft(.init(text: "busy gate first turn", attachments: []))
        client.bind(draftID, input: input)
        client.poll(force: true)
        guard wait(until: { client.ownerID != nil && client.inputID(for: draftID) == input.id
                  && client.pendingBinding(draftID) == nil && !client.isDirty(input.id) }),
              window.composerDrafts.owns(input, for: tab) else {
            throw TransportError.rejected("workspace does not own the first-turn input")
        }

        // Let the authority publish the creation to the workspace before the Store receives its reply.
        let releaseReply = DispatchSemaphore(value: 0)
        let replyReady = DispatchSemaphore(value: 0)
        let openedConversation = DispatchSemaphore(value: 0)
        transport.beforeConversationReadForCheck = { _ in openedConversation.signal() }
        transport.firstTurnReplyForCheck = { _ in
            replyReady.signal()
            _ = releaseReply.wait(timeout: .now() + 15)
        }
        let queuedBeforeReply: Bool
        do {
            defer { releaseReply.signal() }
            guard store.submit(.init(text: "busy gate first turn", next: next), via: .send(input: input)) == .started,
                  replyReady.wait(timeout: .now() + 8) == .success else {
                throw TransportError.rejected("could not hold the combined first-turn reply")
            }
            client.poll(force: true)
            guard wait(until: { store.pendingConversationID != nil }), store.acceptedSubmissions == 0 else {
                throw TransportError.rejected("workspace did not follow the authoritative creation while the reply was held")
            }
            queuedBeforeReply = openedConversation.wait(timeout: .now()) == .timedOut
        }
        let createdID = store.pendingConversationID
        let anonymous = device.problems.contains {
            $0.detail == L10n.text("请等待当前操作完成后重试") &&
            $0.code == nil && $0.phase == nil && $0.operationID == nil
        }
        if anonymous { print("OBSERVED busy gate: anonymous Actions rejection during the workspace creation notification") }
        let creationSettled = wait { !store.checkAccess.isLoading }
        let readOnce = openedConversation.wait(timeout: .now()) == .success &&
            openedConversation.wait(timeout: .now()) == .timedOut
        expect(queuedBeforeReply && creationSettled && readOnce && createdID != nil && store.loadedConversationID == createdID
            && !store.isOpeningConversation && store.acceptedSubmissions == 1 && !anonymous,
            "a: workspace creation read settles after Send, with one accepted first turn and no anonymous problem")
        transport.firstTurnReplyForCheck = nil
        transport.beforeConversationReadForCheck = nil

        let probe = ConversationStore(device: device)
        defer { probe.close() }
        let release = DispatchSemaphore(value: 0)
        let entered = DispatchSemaphore(value: 0)
        var order: [String] = []
        probe.checkAccess.enqueue({
            entered.signal()
            guard release.wait(timeout: .now() + 10) == .success else { throw TransportError.rejected("A timed out") }
            return "A"
        }) { order.append($0) }
        let aEntered = entered.wait(timeout: .now() + 5) == .success
        probe.checkAccess.enqueue({ "B" }) { order.append($0) }
        let orderWhileHeld = order
        release.signal()
        expect(wait { !probe.checkAccess.isLoading } && aEntered && orderWhileHeld.isEmpty && order == ["A", "B"],
            "b: B runs after blocked A")

        let releaseDevice = DispatchSemaphore(value: 0)
        device.performOnQueue { _ = releaseDevice.wait(timeout: .now() + 10) }
        let usage: UsageDisplay = device.usageDisplay == .used ? .remaining : .used
        let context: UsageDisplay = device.contextUsageDisplay == .used ? .remaining : .used
        device.setUsageDisplay(usage)
        device.setContextUsageDisplay(context)
        let preferencesHeld = device.usageDisplay != usage && device.contextUsageDisplay != context
        releaseDevice.signal()
        expect(wait { !device.isLoading } && preferencesHeld && device.usageDisplay == usage && device.contextUsageDisplay == context,
            "b: both DeviceStore preference writes settle after the queue is released")

        let failing = ConversationStore(device: device)
        defer { failing.close() }
        guard failing.createConversation(runtimeID: runtimeID, cwd: home.path) else {
            throw TransportError.rejected("could not create the failure fixture")
        }
        let releaseFailure = DispatchSemaphore(value: 0)
        failing.checkAccess.enqueue({
            _ = releaseFailure.wait(timeout: .now() + 10)
            return true
        }) { _ in }
        var failed = false
        let sent = failing.submit(.init(text: "created-failure", next: next), via: .send()) {
            if case .interrupted = $0 { failed = true }
        } == .started
        releaseFailure.signal()
        let settled = wait { !failing.checkAccess.isLoading }
        let reset = !failing.executionStarting && failing.composerRequest == nil &&
            failing.checkAccess.outgoing.previews.isEmpty && failing.checkAccess.outgoing.queued.isEmpty
        var retried = false
        if sent && failed && settled && reset {
            try Data().write(to: home.appendingPathComponent("release-send"))
            retried = failing.submit(.init(text: "busy gate retry", next: next), via: .send()) == .started
                && wait { !failing.checkAccess.isLoading && failing.acceptedSubmissions == 1 }
        }
        expect(sent && failed && settled && reset && retried,
            "c: send admitted behind unrelated work, native rejection clears all sending state, and retry is accepted")

        let reported = device.problems.count
        for reportsFailure in [false, true] {
            var consumed = false
            failing.checkAccess.enqueue({ () throws -> Bool in throw TransportError.rejected("synthetic settled failure") },
                                        consumeReceipt: { _ in consumed = true }, reportsFailure: reportsFailure) { _ in }
            expect(wait { !failing.checkAccess.isLoading && consumed } &&
                   device.problems.count == reported + (reportsFailure ? 1 : 0),
                "c: a failure settled by its receipt consumer is not also reported by the request")
        }

        let stale = ConversationStore(device: device)
        defer { stale.close() }
        let releaseStale = DispatchSemaphore(value: 0)
        let scope = stale.checkAccess.projectionScope(destination: seed.snapshot?.conversation.id)
        stale.checkAccess.enqueueSnapshot({
            _ = releaseStale.wait(timeout: .now() + 10)
            return seed
        }, scope: scope)
        stale.checkAccess.generation += 1
        releaseStale.signal()
        let discarded = wait { !stale.checkAccess.isLoading } && stale.loadedConversationID == nil
        stale.checkAccess.enqueueSnapshot({ seed }, scope: stale.checkAccess.projectionScope(destination: seed.snapshot?.conversation.id))
        expect(discarded && wait { stale.loadedConversationID == seed.snapshot?.conversation.id && !stale.checkAccess.isLoading },
            "control: stale snapshot is discarded and the same snapshot installs in the current generation")

        var shutdown: Result<ShutdownReceipt, Error>?
        device.shutdown(mode: .stoppingWork) { shutdown = $0 }
        let oldProblems = Set(device.problems.map(\.id))
        var appliedDuringShutdown = false
        probe.checkAccess.enqueue({ true }) { _ in appliedDuringShutdown = true }
        let rejected = device.problems.filter { !oldProblems.contains($0.id) }
        expect(device.isShuttingDown && !appliedDuringShutdown && !probe.checkAccess.isLoading &&
            rejected.contains { $0.source != L10n.text("操作") && $0.detail.contains(L10n.text("设备正在关闭")) },
            "control: shutdown rejects the operation and records its name and reason")
        if wait(until: { shutdown != nil }) { _ = try shutdown?.get() }
        else { throw TransportError.rejected("shutdown did not finish") }
        guard failures.isEmpty else { throw TransportError.rejected(failures.joined(separator: "; ")) }
    }
}

private extension ComposerContext {
    init(tab: ConversationTab, model: ComposerModel, fixedTarget: NextTurn) {
        self.tab = tab
        self.model = model
        self.editingTarget = nil
        self.nextTurn = fixedTarget
    }
}
#endif
