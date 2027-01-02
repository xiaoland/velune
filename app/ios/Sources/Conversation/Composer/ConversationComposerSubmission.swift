import Foundation

enum ComposerSubmissionInterruption {
    case rejected(Error)
    case deliveryUnknown(Error)

    var error: Error {
        switch self {
        case .rejected(let error), .deliveryUnknown(let error): error
        }
    }
}

enum ComposerSubmissionOutcome {
    case accepted(receipt: SubmissionReceipt?)
    case interrupted(createdConversationID: String?, reason: ComposerSubmissionInterruption)

    static func received(_ result: SnapshotResult, createdConversationID: String?) -> Self {
        switch submissionOutcome(result: result) {
        case .sent(let accepted): return .accepted(receipt: accepted.submissionReceipt)
        case .accepted: return .accepted(receipt: nil)
        case .notSent(let failure, _):
            return .interrupted(createdConversationID: createdConversationID, reason: .rejected(ContinuationIssue(detail: failure.message)))
        case .unknown(let failure, _):
            return .interrupted(createdConversationID: createdConversationID, reason: .deliveryUnknown(ContinuationIssue(detail: failure.message)))
        }
    }
}

extension ConversationComposerSession {
    func send(deferred: Bool = false) {
        guard let mode = deferred ? deferredMode : primarySubmit else { return }
        if let recovery, let snapshot {
            recoverAssociation(recovery, runtime: snapshot.conversation.runtimeId)
        } else {
            submit(mode, deferred: deferred)
        }
    }

    func steer() {
        guard canSteer else { return }
        submit(.steer)
    }

    private func recoverAssociation(_ recovery: AssociationRecovery, runtime: String) {
        conversation?.act("完成原生副本关联", problemKey: "association:" + recovery.recoveryID) {
            _ = try await self.client.application(self.peer, operation: .conversationWrite) {
                try $0.recoverContinuationAssociation(runtimeId: runtime, conversationId: recovery.conversationID,
                                                      recoveryId: recovery.recoveryID)
            }
            self.associationRecovery = nil
        }
    }

    var inputForSubmission: SubmittedInput? {
        inputSync.submission(composerContent)
    }

    private func submit(_ mode: TurnSubmission.Mode, deferred: Bool = false) {
        guard !submittingDraft, pendingSubmission == nil, let conversation, let input = inputForSubmission,
              let source = inputSync.input, let owner = composerOwner else { return }
        let plan = executionPlan
        let next = plan?.next
        let submission = turnSubmission(mode, input: input, next: next)
        if deferred {
            guard let snapshot, let command = submission.deferredCommand(in: snapshot) else { return }
            let peerID = peer, title = snapshot.conversation.title.localizedText
            submittingDraft = true
            Task {
                defer { self.submittingDraft = false }
                let work = await ProblemStore.shared.begin()
                do {
                    _ = try await self.client.service { try $0.enqueueOperation(peerId: peerID, title: title, command: command) }
                } catch { conversation.report(error, source: mode.source, work: work); return }
                guard self.inputForSubmission == input else { return }
                self.applyingComposer = true
                self.draft = ""
                self.inputAttachments = []
                self.applyingComposer = false
                self.composerChanged()
            }
            return
        }
        let submissionID = composerSubmissionId(nonce: UUID().uuidString.lowercased())
        let project = isNew ? destination.project.flatMap { projects?.project($0, for: submission.runtime) } : nil
        let choices = plan?.choices ?? composerTargetContent
        let directory = cwd
        let temporary = destination.temporary == true
        let confirmed = captureExecution(next)
        let origin = snapshot
        let requestedAt = conversation.transcriptVersion
        beginOutgoing(input, id: submissionID, mode: mode)
        pendingSubmission = .init(id: submissionID, ownerID: owner,
                                  conversationID: composerTargetContext.flatMap { context in
                                      if case .conversation(_, let id) = context { return id }; return nil
                                  },
                                  original: .init(id: source.id, revision: source.revision, content: input.content))
        clearForSubmission(input)
        if mode == .send || mode == .steer { conversation.scrollToLatest() }
        submittingDraft = true
        conversation.act(mode.source, problemKey: "submission:" + submissionID, problemOrigin: .device(peer)) {
            self.pendingSubmission?.problemAttempt = ProblemWork.current?.attempt
            self.changed()
            defer {
                if let pending = self.pendingSubmission {
                    self.pendingSubmissionChecks.append(pending)
                    self.pendingSubmission = nil
                    self.changed()
                }
                self.submittingDraft = false
                Task { await self.pollComposer(recoverSubmission: true) }
            }
            do { try await self.registerPendingSubmission() }
            catch {
                self.outgoingMessages.removeAll { $0.id == submissionID }
                throw error
            }
            let result = await self.perform(submission, mode: mode, submissionID: submissionID, input: input,
                                            choices: choices, project: project, cwd: directory, temporary: temporary,
                                            confirmed: confirmed, origin: origin, in: conversation)
            if case .success(let value) = result {
                conversation.apply(value, requestedAt: origin == nil ? conversation.transcriptVersion : requestedAt)
                if let receipt = value.continuation { self.noteContinuation(receipt, submissionID: submissionID) }
            }
            let createdID = origin == nil ? self.snapshot?.conversation.id : nil
            guard case .success(let value) = result else {
                self.outgoingMessages.markUnconfirmed(submissionID)
                if let pending = self.pendingSubmission {
                    self.pendingSubmissionChecks.append(pending)
                    self.pendingSubmission = nil
                    switch try? await self.recoverSubmission(pending) {
                    case .accepted: return
                    case .notSent: _ = try result.get()
                    case .unknown: throw ContinuationIssue(detail: L10n.text("发送结果未知"))
                    default: break
                    }
                }
                throw ContinuationIssue(detail: L10n.text("发送结果待核对；不会自动重发。"))
            }
            let outcome = ComposerSubmissionOutcome.received(value, createdConversationID: createdID)
            self.settleOutgoing(submissionID, result: result, outcome: outcome)
            switch outcome {
            case .accepted:
                self.reconcileOutgoing(afterReceipt: true)
            case .interrupted(_, let reason):
                self.applyPermissionFailure(reason.error)
                throw reason.error
            }
        }
    }

    private func beginOutgoing(_ input: SubmittedInput, id: String, mode: TurnSubmission.Mode) {
        let current = snapshot
        let shows = mode != .queue && current != nil
        outgoingMessages.removeAll(where: \.unconfirmed)
        outgoingMessages.append(OutgoingMessage(id: id, content: input.content, snapshot: current,
                                                showsInTranscript: shows, steering: mode == .steer))
    }

    private func settleOutgoing(_ id: String, result: Result<SnapshotResult, Error>, outcome: ComposerSubmissionOutcome) {
        guard let index = outgoingMessages.firstIndex(where: { $0.id == id }) else { return }
        switch outcome {
        case .accepted(let receipt):
            let response = try? result.get()
            switch receipt {
            case .queued(let queueID):
                if response?.snapshot == nil, !outgoingMessages[index].queueObserved, outgoingMessages[index].visible {
                    outgoingMessages[index].pendingQueueId = queueID
                } else {
                    outgoingMessages.remove(at: index)
                }
            case .sending, nil:
                if outgoingMessages[index].showsInTranscript, outgoingMessages[index].visible,
                   !outgoingMessages[index].queueObserved {
                    outgoingMessages[index].receiptSettled = true
                    outgoingMessages[index].submittedMessageId = response?.submittedMessageId
                } else {
                    outgoingMessages.remove(at: index)
                }
            }
        case .interrupted:
            outgoingMessages.remove(at: index)
        }
    }

    private func perform(_ submission: TurnSubmission, mode: TurnSubmission.Mode, submissionID: String,
                         input: SubmittedInput, choices: ComposerTargetChoices, project: WorkingDirectoryProject?,
                         cwd: String?, temporary: Bool, confirmed: (() -> Void)?, origin: DeliveredSnapshot?,
                         in conversation: ConversationModel) async -> Result<SnapshotResult, Error> {
        if let current = origin {
            do {
                let value = try await client.application(peer, operation: .send) {
                    try submission.submit(in: current, submissionId: submissionID, via: $0)
                }
                return .success(value)
            } catch { return .failure(error) }
        }
        do {
            guard mode == .send, isNew, let owner = composerOwner else { throw MobileError.missingConversation }
            let composer = FirstTurnComposer(inputId: input.id, ownerId: owner, choices: choices, sourceDraftId: nil)
            let confirm = confirmed.flatMap {
                executionConfirmations?.track(submissionID, inputID: input.id, ownerID: owner, runtime: submission.runtime, complete: $0)
            }
            return try await createConversation(submission, id: submissionID, composer: composer, project: project,
                                                cwd: cwd, temporary: temporary, confirmed: confirm, in: conversation)
        } catch { return .failure(error) }
    }

    private func createConversation(_ submission: TurnSubmission, id: String, composer: FirstTurnComposer,
                                    project: WorkingDirectoryProject?, cwd: String?, temporary: Bool,
                                    confirmed: ((ConversationSummary) -> Void)?, in conversation: ConversationModel) async throws -> Result<SnapshotResult, Error> {
        let version = conversation.transcriptVersion
        let reply = try await client.application(peer, operation: .send) {
            try submission.create(composer, id: id, project: project, cwd: cwd, temporary: temporary, via: $0)
        }
        guard let native = reply.created.snapshot else {
            do { return .success(try firstTurnResult(outcome: reply.turn)) }
            catch { return .failure(error) }
        }
        confirmed?(native.conversation)
        // Persist promotion before announcing the new identity. A sent turn must not
        // be retried just because its draft binding still needs repair.
        pendingCreation = .init(inputID: composer.inputId, ownerID: composer.ownerId,
                                runtimeID: native.conversation.runtimeId, conversationID: native.conversation.id,
                                choices: composer.choices, submissionID: id)
        conversation.apply(reply.created, requestedAt: version)
        changed()
        do { try await completeCreation(promoted: reply.composer) }
        catch { if case .notSent = reply.turn { return .failure(error) } }
        guard snapshot != nil else { return .failure(MobileError.missingConversation) }
        do { return .success(try firstTurnResult(outcome: reply.turn)) }
        catch { return .failure(error) }
    }

    private func noteContinuation(_ receipt: ContinuationReceipt, submissionID: String) {
        if case .accepted(let diagnostic?) = receipt.dispatch {
            ProblemStore.shared.record(diagnostic, source: "发送消息", context: conversation?.problemContext ?? target.title,
                                       origin: .device(peer), work: ProblemWork.current, key: "continuation:" + submissionID)
        }
        guard continuationInputFailure(receipt: receipt) != nil else { return }
        if case .pending(_, let recoveryID?, _) = receipt.association {
            associationRecovery = .init(conversationID: receipt.conversationId, recoveryID: recoveryID)
        }
    }

    private func reconcileOutgoing(afterReceipt: Bool = false) {
        guard let current = snapshot, let conversation else { return }
        outgoingMessages.reconcile(in: current, justAcknowledged: afterReceipt) { conversation.message($0) }
    }

    func reconcileOutgoing() { reconcileOutgoing(afterReceipt: false) }

    func resetOutgoing() {
        outgoingMessages.reset()
    }

    private func clearForSubmission(_ input: SubmittedInput) {
        guard inputForSubmission == input else { return }
        applyingComposer = true
        draft = ""
        inputAttachments = []
        applyingComposer = false
        inputSync.beginSubmission()
        changed()
    }

    func registerPendingSubmission() async throws {
        try await waitForComposerWrite()
        guard var pending = pendingSubmission else { throw MobileError.unavailable }
        if let current = inputSync.input, current.id == pending.original.id {
            pending.original.revision = current.revision
            if current.content != pending.original.content {
                let saved = try await directory.save(pending.original.content, inputID: current.id, baseline: current.revision)
                pending.original.revision = saved.revision
            }
        }
        pendingSubmission = pending
        changed()
        let registration = pending.registration
        let update = try await client.application(peer, operation: .conversationWrite) {
            try $0.manageComposerInputs(operation: .registerSubmission(registration: registration))
        }
        guard update.submission?.status == .registered else { throw MobileError.unavailable }
        if let saved = update.state?.inputs.first(where: { $0.id == pending.original.id }) {
            inputSync.saved(saved, sent: .init(text: "", attachments: []), current: composerContent)
        }
    }

    func recoverPendingSubmission() async {
        for pending in pendingSubmissionChecks {
            if Task.isCancelled { return }
            _ = try? await recoverSubmission(pending)
        }
    }

    private func recoverSubmission(_ pending: PendingComposerSubmission) async throws -> ComposerSubmissionStatus? {
        let update = try await client.application(peer, operation: .conversationWrite) {
            try $0.manageComposerInputs(operation: .querySubmission(submissionId: pending.id, original: pending.registration))
        }
        guard let state = update.state, let receipt = update.submission,
              receipt.status != .registered, receipt.status != .dispatching else { return nil }
        if receipt.status == .accepted, let attempt = pending.problemAttempt {
            ProblemStore.shared.recover(key: "submission:" + pending.id, origin: .device(peer), work: ProblemWork(attempt: attempt))
        }
        pendingSubmissionChecks.removeAll { $0.id == pending.id }
        outgoingMessages.settleUnconfirmed(pending.id, receipt.status)
        if state.revision >= (inputSync.directoryRevision ?? 0) {
            draftDirectoryEntries = state.drafts
            if !inputSync.pendingContent, let context = composerTargetContext,
               let binding = state.bindings.first(where: { $0.context == context }),
               let saved = state.inputs.first(where: { $0.id == binding.inputId }) {
                inputSync.bound(binding)
                receiveComposer(saved)
            }
        }
        changed()
        return receipt.status
    }
}
