#if VELUNE_DEV_CHECKS
import AppKit
import Combine
import VeluneBindings

extension ConversationStore {
    static func checkIndependentRequests(transport: Transport, seed: SnapshotResult, home: URL) throws {
        func note(_ text: String) { FileHandle.standardError.write(Data(("PASS " + text + "\n").utf8)) }
        func wait(_ label: @autoclosure () -> String, _ condition: () -> Bool) {
            let deadline = Date().addingTimeInterval(12)
            while !condition(), Date() < deadline { RunLoop.main.run(until: Date().addingTimeInterval(0.01)) }
            guard condition() else {
                FileHandle.standardError.write(Data(("FAIL independent requests timeout: \(label())\n").utf8))
                exit(1)
            }
        }
        func require(_ condition: @autoclosure () -> Bool, _ detail: String = "synthetic invariant", line: UInt = #line) {
            guard condition() else {
                FileHandle.standardError.write(Data(("FAIL independent requests at line \(line): \(detail)\n").utf8))
                exit(1)
            }
        }
        let device = DeviceStore(transport: transport)
        device.applyList(try transport.list())
        let workspace = ConversationWindowModel(application: device, kind: .workspace)
        let store = workspace.focused.store
        let native = ModelSelection.native(providerId: "openai", modelId: "synthetic-native")
        store.checkAccess.seedModelCatalog(.ready([RuntimeModel(selection: native, name: "Synthetic", reasoningEfforts: [])]), runtimeID: "synthetic-codex")
        store.adopt(seed)
        store.checkAccess.started = true
        let hidden = OffscreenMessageEditorWindow(contentRect: NSRect(x: 0, y: 0, width: 640, height: 400),
                                                   styleMask: [.borderless], backing: .buffered, defer: true)
        hidden.contentView = PaneGridView(window: workspace, previewEmpty: false)
        require(workspace.window === hidden && !hidden.isVisible && ConversationWindowModel.isConversationStoreSelected(store, in: workspace))
        func requireNoRead() {
            store.noteVisible()
            device.nativeUserMessageWakes.send(store.loadedConversationID)
            require(!store.checkAccess.pollPending, "hidden or closed transcript must not dispatch a Core read")
        }
        requireNoRead()
        workspace.openInNewTab()
        require(!ConversationWindowModel.isConversationStoreSelected(store, in: workspace))
        requireNoRead()
        workspace.selectTab(workspace.conversationTabs.first { $0.store === store }!.id)
        require(ConversationWindowModel.isConversationStoreSelected(store, in: workspace), "the tab must be selected just before its window closes")
        workspace.noteWindowClosed()
        require(!ConversationWindowModel.isConversationStoreSelected(store, in: workspace), "closing the workspace withdraws selection")
        requireNoRead()
        wait("idle seed") { store.checkAccess.pollProjection(); return store.checkAccess.snapshot?.runState == .idle }
        let target = resolveNextTurn(input: NextTurnInput(runtimeId: "synthetic-codex",
            runtimeType: device.runtimeTypes.first { $0.id == .codex166 }, providers: [],
            catalog: RuntimeModelCatalog.preview([RuntimeModel(selection: native, name: "Synthetic", reasoningEfforts: [])]).observation, turnSettings: [],
            conversationRuntimeId: "synthetic-codex", modelRecordKey: nil, kept: TurnChoice(model: native), runtimeChoices: nil,
            newConversation: .chosen(choice: TurnChoice(model: native))))
        var accepted = 0
        require(store.submit(.init(text: "one held warm submission", next: target), via: .send()) {
            if case .accepted = $0 { accepted += 1 }
        } == .started, "warm Send must be admitted")
        require(store.checkAccess.isLoading, "ordinary Send must remain pending")
        wait("send reached peer") { FileManager.default.fileExists(atPath: home.appendingPathComponent("send-entered").path) }
        wait("poll installs question during ordinary ACK") {
            store.checkAccess.pollProjection()
            return !store.pendingInteractions.isEmpty
        }
        require(store.checkAccess.isLoading, "poll must finish before ordinary ACK")
        let deferredIDs = store.checkAccess.snapshot!.messages.filter(\.hasDeferredPayload).map(\.id)
        require(!deferredIDs.isEmpty, "real helper must deliver deferred payload")
        store.loadPayloads(messageIDs: deferredIDs)
        require(store.checkAccess.payloadPending && store.checkAccess.payloadDemand.count == max(0, deferredIDs.count - 32), "one payload batch must contain at most 32 messages")
        for _ in 0..<20 { store.loadPayloads(messageIDs: deferredIDs) }
        require(store.checkAccess.payloadPending && store.checkAccess.payloadDemand.count <= deferredIDs.count, "payload admission must coalesce")
        wait("payload during held ACK") { !store.checkAccess.payloadPending && store.checkAccess.payloadDemand.isEmpty }
        require(store.checkAccess.isLoading && store.checkAccess.snapshot!.messages.allSatisfy { !$0.hasDeferredPayload }, "shown message payload must read independently")
        guard let interaction = store.pendingInteractions.first else { throw TransportError.rejected("synthetic question disappeared before reply") }
        require(store.canReply(to: interaction), "card buttons/submit must remain admitted while ordinary loading")
        var replaced = interaction
        replaced.id += "-obsolete"
        require(!store.canReply(to: replaced), "expired interaction must not be admitted")
        store.replyInteraction(interaction, reply: .decision(optionId: "accept"))
        store.replyInteraction(interaction, reply: .decision(optionId: "accept"))
        require(!store.canReply(to: interaction), "independent reply admission must prevent double-submit")
        wait("reply ACK consumed while ordinary ACK held") {
            store.checkAccess.pollProjection()
            return store.checkAccess.replyAttempt == nil && FileManager.default.fileExists(atPath: home.appendingPathComponent("reply-wire").path)
        }
        require(store.checkAccess.isLoading && accepted == 0, "ordinary ACK must still be held after reply settles")
        let lines = try String(contentsOf: home.appendingPathComponent("reply-wire"), encoding: .utf8).split(separator: "\n")
        require(lines.count == 1, "reply must reach wire exactly once")
        store.cancel()
        wait("native cancellation before send ACK") { FileManager.default.fileExists(atPath: home.appendingPathComponent("cancel-wire").path) }
        require(store.checkAccess.isLoading, "native stop must reach peer before ordinary ACK release")
        try Data().write(to: home.appendingPathComponent("release-send"))
        wait("ordinary ACK release") { !store.checkAccess.isLoading }
        require(accepted == 1 && store.acceptedSubmissions == 1, "Send receipt must settle exactly once")
        let promptProcesses = try String(contentsOf: home.appendingPathComponent("prompt-wire"), encoding: .utf8).split(separator: "\n")
        require(promptProcesses.count == 2 && Set(promptProcesses).count == 1, "warm Send must reuse the confirmed owner without replay")
        note("Store/Core/helper: held warm Send ACK does not block poll/question, coalesced payload, one-shot reply or native stop; one accepted receipt, no replay")
        store.close()
        require(!store.canReply(to: interaction), "closed Store cannot reply")

        let payloadSeed = try transport.snapshot(runtimeID: "synthetic-codex", conversationID: seed.snapshot!.conversation.id)
        let refreshing = ConversationStore(device: device)
        refreshing.checkAccess.seedModelCatalog(.ready([]), runtimeID: "synthetic-codex")
        refreshing.adopt(payloadSeed)
        guard let payloadMessage = refreshing.checkAccess.snapshot?.messages.first(where: \.hasDeferredPayload) else { throw TransportError.rejected("refresh gate needs real deferred content") }
        let payloadScopeBeforeRefresh = refreshing.checkAccess.projectionScope()
        let releaseOldPayload = DispatchSemaphore(value: 0), releaseRefresh = DispatchSemaphore(value: 0)
        refreshing.checkAccess.payloadQueue.async { _ = releaseOldPayload.wait(timeout: .now() + 12) }
        refreshing.loadPayloads(messageIDs: [payloadMessage.id])
        require(refreshing.checkAccess.payloadPending && refreshing.checkAccess.payloadDemand.isEmpty, "sole demand must be owned by the held batch")
        require(refreshing.canReloadFromRuntimes, "same-conversation refresh must be admitted during a payload read")
        refreshing.checkAccess.reloadProjection {
            guard releaseRefresh.wait(timeout: .now() + 12) == .success else { throw TransportError.rejected("refresh completion gate timed out") }
            return payloadSeed
        }
        require(refreshing.checkAccess.generation != payloadScopeBeforeRefresh.storeGeneration && refreshing.checkAccess.navigationID == payloadScopeBeforeRefresh.navigationID, "refresh changes request generation without navigating")
        releaseOldPayload.signal()
        wait("payload automatically reread under refreshed scope") {
            !refreshing.checkAccess.payloadPending && refreshing.checkAccess.payloadDemand.isEmpty
                && refreshing.message(id: payloadMessage.id)?.hasDeferredPayload == false
        }
        require(refreshing.checkAccess.isLoading, "new-scope payload read must finish before refresh receipt")
        releaseRefresh.signal()
        wait("identical deferred refresh projection") { !refreshing.checkAccess.isLoading }
        require(refreshing.message(id: payloadMessage.id)?.hasDeferredPayload == false, "identical refreshed projection must retain the independently loaded payload")
        require(refreshing.reloadFeedback.phase == .idle, "background refresh must not animate the refresh button")
        refreshing.reloadFromRuntimes()
        require(refreshing.reloadFeedback.phase == .reading, "a requested refresh must stay visible until its receipt")
        wait("requested refresh settles") { refreshing.reloadFeedback.phase != .reading }
        refreshing.checkAccess.payloadDemand.removeAll()
        refreshing.checkAccess.generation += 1; refreshing.checkAccess.navigationID = UUID()
        refreshing.checkAccess.loadedPayloads.removeAll()
        if let delivered = payloadSeed.snapshot { refreshing.checkAccess.apply(BindingMapping.snapshot(delivered)) }
        require(refreshing.message(id: payloadMessage.id)?.hasDeferredPayload == true, "navigation counterexample must still have deferred content to request")
        refreshing.checkAccess.consumePayloads(.success([]), scope: payloadScopeBeforeRefresh, stamps: [payloadMessage.id: payloadMessage.stamp])
        require(refreshing.checkAccess.payloadDemand.isEmpty, "navigation must not resurrect an old viewport demand")
        refreshing.close()
        note("held sole payload → same-conversation refresh → old callback → automatic new-scope read; no viewport repeat or cross-navigation demand")

        device.composerInputs.poll(force: true)
        wait("composer authority for operation-owned promotion") { device.composerInputs.ownerID != nil && device.composerInputs.state != nil }

        // A submission seals the saved input, so its binding must have reached the core.
        func inputIsSaved(_ input: ComposerModel, in context: String) -> Bool {
            let inputs = device.composerInputs
            return inputs.inputID(for: context) == input.id && inputs.pendingBinding(context) == nil && !inputs.isDirty(input.id)
        }
        let creating = ConversationStore(device: device)
        require(creating.createConversation(runtimeID: "synthetic-codex", cwd: home.path))
        let creationDraftID = creating.unsentContextID
        let creationInput = ComposerModel()
        // Registration seals the saved original, so a submission must match its input.
        creationInput.restoreSavedDraft(.init(text: "one created submission", attachments: []))
        device.composerInputs.bind(creationDraftID, input: creationInput)
        wait("creation input binding") { inputIsSaved(creationInput, in: creationDraftID) }
        creating.checkAccess.started = true
        var creationEvents = 0, creationReceipts: [String?] = []
        let creationWatch = creating.composerEvents.sink { if case .created = $0 { creationEvents += 1 } }
        require(creating.submit(.init(text: "one created submission", next: target), via: .send(input: creationInput)) {
            if case .accepted(let id, _) = $0 { creationReceipts.append(id) }
        } == .started)
        wait("first turn reached the native peer") {
            FileManager.default.fileExists(atPath: home.appendingPathComponent("created-send-entered").path)
        }
        require(creating.isLoading && creationReceipts.isEmpty, "the combined creation and first turn must still await ACK")
        try Data().write(to: home.appendingPathComponent("release-created-send"))
        wait("combined creation and first-turn receipt") { !creating.isLoading }
        guard let createdID = creating.loadedConversationID, !creating.isUnsentConversation else {
            throw TransportError.rejected("combined reply omitted the created identity")
        }
        let createdEpoch = creating.checkAccess.projectionEpoch
        creating.checkAccess.needsResync = true
        creating.checkAccess.pollProjection()
        wait("Core poll of created conversation") { !creating.checkAccess.pollPending && creating.checkAccess.projectionEpoch > createdEpoch }
        require(creationReceipts == [createdID] && creating.acceptedSubmissions == 1 && creating.loadedConversationID == createdID
                && creationEvents == 1, "the combined reply and subsequent poll must preserve the created identity and exactly one receipt")
        let promptsAfterCreation = try String(contentsOf: home.appendingPathComponent("prompt-wire"), encoding: .utf8).split(separator: "\n")
        require(promptsAfterCreation.count == promptProcesses.count + 1, "created Send must reach wire once, never replay")
        creationWatch.cancel(); creating.close()
        note("real Store Send: held first-turn ACK → combined creation and receipt → Core poll preserves identity, one event and one wire submission")

        let client = device.composerInputs
        let newEntry = Self.legacyNewConversationID
        let submittedChoices = ComposerTargetChoices(runtimeId: "synthetic-codex", runtimeOwnerId: client.ownerID, choices: [], choiceEdited: true)
        let closedInput = ComposerModel()
        closedInput.restoreSavedDraft(.init(text: "closed-create", attachments: []))
        let closedCreation = ConversationStore(device: device)
        require(closedCreation.createConversation(runtimeID: "synthetic-codex", cwd: home.path))
        let closedContext = closedCreation.unsentContextID
        client.bind(closedContext, input: closedInput)
        wait("closed creation source binding") { inputIsSaved(closedInput, in: closedContext) }
        client.captureTarget(closedInput.id, choices: submittedChoices)
        var closedEvents = 0, closedReceipts: [String?] = []
        let closedWatch = closedCreation.composerEvents.sink { if case .created = $0 { closedEvents += 1 } }
        require(closedCreation.submit(.init(text: "closed-create", next: target), via: .send(input: closedInput)) {
            if case .accepted(let id, _) = $0 { closedReceipts.append(id) }
        } == .started)
        require(closedInput.isEmpty, "a started submission must clear its input at once")
        closedCreation.close()
        wait("closed created Send receipt") { !closedCreation.isLoading && !closedReceipts.isEmpty }
        guard let closedID = closedReceipts[0] else { throw TransportError.rejected("closed create lost identity") }
        wait("closed source promoted without a window subscriber") {
            client.state?.creations.contains { $0.conversationId == closedID && $0.inputId == closedInput.id.uuidString.lowercased() } == true
                && client.pendingPromotions[closedID] == nil
        }
        require(client.targetChoices(for: closedID) == submittedChoices && closedEvents == 0
                && closedCreation.loadedConversationID == closedCreation.unsentContextID, "closed view must not reopen or lose its submitted choices")
        require(closedReceipts.count == 1 && closedCreation.acceptedSubmissions == 1
                && client.state?.creations.filter { $0.conversationId == closedID }.count == 1, "closed operation must retain one receipt and one promotion")
        closedWatch.cancel()

        let failureInput = ComposerModel()
        let failureText = "created-failure"
        failureInput.restoreSavedDraft(.init(text: failureText, attachments: []))
        let failedCreation = ConversationStore(device: device)
        require(failedCreation.createConversation(runtimeID: "synthetic-codex", cwd: home.path))
        let failedContext = failedCreation.unsentContextID
        client.bind(failedContext, input: failureInput)
        wait("failed creation source binding") { inputIsSaved(failureInput, in: failedContext) }
        client.captureTarget(failureInput.id, choices: submittedChoices)
        var failedID: String?, failedReceipts = 0
        require(failedCreation.submit(.init(text: failureText, next: target), via: .send(input: failureInput)) {
            guard case .interrupted(let createdID, _) = $0 else { return }
            failedID = createdID; failedReceipts += 1
        } == .started, "created-failure Send must be admitted")
        let untouchedNewInput = client.inputID(for: newEntry)
        failedCreation.close()
        wait("created then native Send rejection") { !failedCreation.checkAccess.isLoading && failedReceipts == 1 }
        guard let failedID else { throw TransportError.rejected("failed Send omitted its created identity") }
        wait("failed created input remains associated and saved") {
            client.state?.creations.contains { $0.conversationId == failedID && $0.inputId == failureInput.id.uuidString.lowercased() } == true
                && client.pendingPromotions[failedID] == nil && !client.isDirty(failureInput.id)
                && client.draft(failureInput.id)?.text == failureText
        }
        require(failedCreation.isUnsentConversation && failedCreation.loadedConversationID == failedCreation.unsentContextID, "closed failure must not reopen presentation")
        require(client.inputID(for: newEntry) == untouchedNewInput && untouchedNewInput != failureInput.id,
                "created failure must not restore the consumed input to a fresh creation entry even when the closed Store looks draft")
        require(client.inputID(for: failedID) == failureInput.id && client.targetChoices(for: failedID) == submittedChoices
                && client.draft(failureInput.id)?.text == failureText && failedCreation.acceptedSubmissions == 0,
                "created identity, submitted choices and failed draft must survive independently of the closed view")
        let promptsAfterClosedCases = try String(contentsOf: home.appendingPathComponent("prompt-wire"), encoding: .utf8).split(separator: "\n")
        require(promptsAfterClosedCases.count == promptsAfterCreation.count + 2, "closed success and created rejection each dispatch once without recreation or resend")
        note("closed before onCreated: one operation-owned input/choice promotion; created Send rejection preserves primary identity and failed draft, not a new creation")

        let fixture = ConversationStore(device: DeviceStore.preview())
        var base = fixture.checkAccess.snapshot!
        base.cursor = TranscriptCursor(generation: 41, sequence: 10)
        fixture.checkAccess.apply(base)
        let old = fixture.checkAccess.projectionScope()
        var newer = base; newer.cursor = TranscriptCursor(generation: 41, sequence: 12)
        fixture.checkAccess.consumePolledSnapshot(.complete(newer), scope: old)
        fixture.checkAccess.consumePolledSnapshot(.complete(base), scope: old)
        require(fixture.checkAccess.snapshot?.cursor == newer.cursor, "late full cannot roll back sequence")
        var delta = newer; delta.cursor = TranscriptCursor(generation: 41, sequence: 13)
        fixture.checkAccess.consumePolledSnapshot(.changes(base: newer.cursor!, header: delta, order: newer.messages.map(\.id), changed: []), scope: fixture.checkAccess.projectionScope())
        fixture.checkAccess.consumePolledSnapshot(.changes(base: base.cursor!, header: base, order: [], changed: []), scope: old)
        require(fixture.checkAccess.snapshot?.cursor == delta.cursor && !fixture.checkAccess.needsResync,
                "an older delta must be ignored without a new read")
        var mismatchedDelta = delta
        mismatchedDelta.cursor = TranscriptCursor(generation: 41, sequence: 14)
        fixture.checkAccess.consumePolledSnapshot(.changes(base: base.cursor!, header: mismatchedDelta,
            order: newer.messages.map(\.id), changed: []), scope: old)
        require(fixture.checkAccess.snapshot?.cursor == delta.cursor && fixture.checkAccess.needsResync,
                "a newer delta with an unavailable base must request a full read")
        var otherGeneration = base; otherGeneration.cursor = TranscriptCursor(generation: 1, sequence: 99)
        require(!fixture.checkAccess.installProjection(otherGeneration, scope: old), "opaque generations cannot be numerically ordered")
        require(!fixture.checkAccess.installProjection(nil, scope: old) && fixture.checkAccess.snapshot != nil, "stale nil cannot reset projection")
        fixture.checkAccess.needsResync = false
        fixture.checkAccess.consumePolledSnapshot(.absent, scope: old)
        require(fixture.checkAccess.snapshot?.cursor == delta.cursor && fixture.checkAccess.needsResync, "stale polled absence must preserve the newer view and request resync")
        let absentFixture = ConversationStore(device: DeviceStore.preview())
        var absentBase = base; absentBase.pendingInteractions = [interaction]
        absentFixture.checkAccess.apply(absentBase)
        let absentScope = absentFixture.checkAccess.projectionScope()
        absentFixture.checkAccess.consumePolledSnapshot(.unchanged, scope: absentScope)
        require(absentFixture.loadedConversationID != nil && absentFixture.pendingInteractions == [interaction], "unchanged must retain projection and interaction")
        absentFixture.checkAccess.consumePolledSnapshot(.absent, scope: absentScope)
        require(absentFixture.loadedConversationID == nil && absentFixture.pendingInteractions.isEmpty, "fresh polled absence must clear projection and interaction")
        absentFixture.close()
        let fresh = fixture.checkAccess.projectionScope()
        otherGeneration.contextRuntimeID = "synthetic-new-tail"
        require(fixture.checkAccess.installProjection(otherGeneration, scope: fresh), "unchanged base permits Core context/generation transition")
        require(fixture.checkAccess.projectionScope().source == base.conversation.runtimeID && fixture.projectionRuntimeID == "synthetic-new-tail", "poll/resync addresses logical source, not obsolete tail")
        note("full/delta ordering, stale nil, opaque-generation CAS, logical-source versus tail context")

        var draft = base
        draft.conversation = Conversation(id: draftConversationId(tabIdentity: "synthetic-two-phase"), title: "Synthetic draft", updatedAtUnixMs: nil, runtimeID: base.conversation.runtimeID, cwd: nil)
        fixture.checkAccess.isDraft = true
        fixture.checkAccess.apply(draft)
        let ticket = SendProjectionTicket(scope: fixture.checkAccess.projectionScope())
        fixture.checkAccess.publishCreatedIdentity(seed, ticket: ticket, previous: draft.conversation.id)
        let createdBase = ticket.scope
        var polled = fixture.checkAccess.snapshot!
        polled.cursor = TranscriptCursor(generation: createdBase.cursor!.generation, sequence: createdBase.cursor!.sequence + 5)
        fixture.checkAccess.consumePolledSnapshot(.complete(polled), scope: createdBase)
        fixture.checkAccess.applySnapshotResult(seed, scope: ticket.scope)
        require(!fixture.checkAccess.isDraft && fixture.loadedConversationID == seed.snapshot!.conversation.id
                     && ticket.createdID == fixture.loadedConversationID && fixture.checkAccess.snapshot?.cursor == polled.cursor,
                     "created identity survives onCreated → poll → final Send without using draft or completion-time base")
        note("Create two-stage ticket: created identity is published before poll; late Send snapshot cannot revert poll")

        let deferred = DeliveredMessage(stamp: 7, completed: true, id: "synthetic-payload", role: .assistant, timestampUnixMs: nil,
            blocks: [.reasoning(summary: "synthetic", text: .deferred(bytes: 100))])
        func setPayloadFixtureMessages(_ messages: [DeliveredMessage], in value: inout ConversationSnapshot) {
            value.messages = messages
            value.transcriptTurns = []
            value.transcriptOutline = []
            value.transcriptMessageIdentities = messages.map { .init(id: "payload-presentation:" + $0.id, messageId: $0.id) }
            value.transcriptItems = messages.map { .message(id: "payload-presentation:" + $0.id, messageId: $0.id) }
        }
        var payloadView = polled
        setPayloadFixtureMessages([deferred], in: &payloadView)
        fixture.checkAccess.apply(payloadView)
        let payloadScope = fixture.checkAccess.projectionScope(), payloadEpoch = fixture.checkAccess.projectionEpoch
        var loaded = deferred; loaded.blocks = [.reasoning(summary: "synthetic", text: .inline(text: "complete payload"))]
        fixture.checkAccess.consumePayloads(.success([loaded]), scope: payloadScope, stamps: [deferred.id: 7])
        require(fixture.checkAccess.snapshot?.messages == [loaded] && fixture.checkAccess.projectionEpoch == payloadEpoch)
        var changed = deferred; changed.stamp = 8
        setPayloadFixtureMessages([changed], in: &payloadView)
        fixture.checkAccess.apply(payloadView)
        fixture.checkAccess.consumePayloads(.success([loaded]), scope: payloadScope, stamps: [deferred.id: 7])
        require(fixture.checkAccess.snapshot?.messages == [changed], "payload stamp changes cannot receive old content")
        setPayloadFixtureMessages([deferred], in: &payloadView)
        payloadView.cursor = TranscriptCursor(generation: 987, sequence: 1)
        fixture.checkAccess.apply(payloadView)
        fixture.checkAccess.consumePayloads(.success([loaded]), scope: payloadScope, stamps: [deferred.id: 7])
        require(fixture.checkAccess.snapshot?.messages == [deferred] && fixture.checkAccess.payloadDemand.contains(deferred.id), "new delivery generation may reuse a stamp and must retain viewport demand")
        let previousContext = fixture.checkAccess.projectionScope()
        payloadView.contextRuntimeID = "synthetic-payload-tail"
        fixture.checkAccess.apply(payloadView)
        fixture.checkAccess.consumePayloads(.success([loaded]), scope: previousContext, stamps: [deferred.id: 7])
        require(fixture.checkAccess.snapshot?.messages == [deferred] && fixture.checkAccess.payloadDemand.contains(deferred.id), "old context payload cannot cross into new tail or discard the sole viewport demand")
        note("payload: content stamp, delivery generation and context isolation; filling payload does not advance projection CAS epoch")

        let bounded = ConversationStore(device: device)
        bounded.checkAccess.seedModelCatalog(.ready([]), runtimeID: "synthetic-codex")
        bounded.checkAccess.payloadPending = true
        var changingViewport = payloadView
        for replacement in 0..<8 {
            let messages = (0..<40).map { index in
                var message = deferred
                message.id = "viewport-\(replacement)-\(index)"
                return message
            }
            setPayloadFixtureMessages(messages, in: &changingViewport)
            bounded.checkAccess.apply(changingViewport)
            require(bounded.checkAccess.payloadDemand.isEmpty, "replacing messages must remove obsolete queued demand even while a batch is in flight")
            bounded.loadPayloads(messageIDs: changingViewport.messages.map(\.id) + ["not-in-projection"])
            require(bounded.checkAccess.payloadDemand.count == 40, "busy demand must be bounded by the current projection, not accumulated request history")
        }
        setPayloadFixtureMessages([], in: &changingViewport)
        bounded.checkAccess.apply(changingViewport)
        require(bounded.checkAccess.payloadDemand.isEmpty, "removed messages cannot retain queued payload demand")
        bounded.checkAccess.payloadPending = false; bounded.close()
        note("payload demand: busy replacement retains only current deferred IDs; batch size is bounded at 32")

        let equalScope = fixture.checkAccess.projectionScope()
        var headerOnly = payloadView; headerOnly.conversation.title = "new header"
        fixture.checkAccess.apply(headerOnly)
        require(!fixture.checkAccess.installProjection(payloadView, scope: equalScope) && fixture.checkAccess.snapshot?.conversation.title == "new header")
        let epoch = fixture.checkAccess.projectionEpoch
        fixture.checkAccess.apply(otherGeneration, coreDelivery: false)
        require(fixture.checkAccess.projectionEpoch == epoch)
        fixture.checkAccess.apply(otherGeneration)
        require(!fixture.checkAccess.baseIsCurrent(fresh))
        let nav = fixture.checkAccess.projectionScope()
        fixture.checkAccess.generation += 1
        require(!fixture.checkAccess.installProjection(base, scope: nav))

        let key = InteractionDraftKey(conversationID: fixture.loadedConversationID!, interactionID: interaction.id)
        let oldAttempt = UUID(), newAttempt = UUID()
        fixture.checkAccess.interactionReplyInFlight = (key, "new attempt", newAttempt, interaction)
        fixture.checkAccess.replyAttempt = newAttempt
        fixture.checkAccess.finishInteractionReply(.failure(TransportError.rejected("old failure")), interaction: interaction,
            key: key, scope: fixture.checkAccess.projectionScope(), attempt: oldAttempt)
        require(fixture.checkAccess.replyAttempt == newAttempt && fixture.checkAccess.interactionReplyInFlight?.attempt == newAttempt && fixture.checkAccess.interactionReplyFailures[key] == nil)
        note("navigation invalidates late projections; old same-key reply attempt cannot clear or fail a newer attempt")

        let receiptStore = ConversationStore(device: device)
        receiptStore.checkAccess.apply(base)
        let release = DispatchSemaphore(value: 0)
        var receipts = 0
        receiptStore.checkAccess.enqueueSnapshot({
            guard release.wait(timeout: .now() + 5) == .success else { throw TransportError.rejected("synthetic receipt release timed out") }
            return SnapshotResult(snapshot: nil)
        }, scope: receiptStore.checkAccess.projectionScope(), consumeReceipt: { result in
            if case .success = result { receipts += 1 }
        })
        receiptStore.checkAccess.apply(newer)
        receiptStore.close()
        release.signal()
        wait("late receipt") { !receiptStore.checkAccess.isLoading }
        require(receipts == 1 && receiptStore.checkAccess.snapshot?.cursor == newer.cursor)
        fixture.close()
        note("business receipt settles exactly once before closed-view/stale-projection rejection")
    }
}
#endif
