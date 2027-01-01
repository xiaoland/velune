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

    static func resolve(_ result: Result<SnapshotResult, Error>, createdConversationID: String? = nil,
                        queueObserved: Bool = false) -> Self {
        switch result {
        case .success(let value): return received(value, createdConversationID: createdConversationID)
        case .failure(let error): return failed(error, createdConversationID: createdConversationID, queueObserved: queueObserved)
        }
    }

    private static func received(_ result: SnapshotResult, createdConversationID: String?) -> Self {
        var receipt = result.submissionReceipt
        if let continuation = result.continuation {
            if let failure = continuationInputFailure(receipt: continuation) {
                let detail: String
                if case .pending(_, _, _) = continuation.association {
                    detail = L10n.text("{value} 再次提交可完成关联。", failure.message)
                } else {
                    detail = failure.message
                }
                let error = ContinuationIssue(detail: detail)
                let reason: ComposerSubmissionInterruption = switch continuation.dispatch {
                case .unknown, .awaitingReceipt: .deliveryUnknown(error)
                default: .rejected(error)
                }
                return .interrupted(createdConversationID: createdConversationID, reason: reason)
            }
            if case .queued(let id) = continuation.dispatch { receipt = .queued(queueId: id) }
        }
        return .accepted(receipt: receipt)
    }

    private static func failed(_ error: Error, createdConversationID: String?, queueObserved: Bool) -> Self {
        if queueObserved || (error as? BindingError)?.deliveryAccepted == true { return .accepted(receipt: nil) }
        let unknown: Bool
        if case .Diagnostic(_, let code, _, _, _, let failureClass, _)? = error as? BindingError {
            unknown = failureClass == .outcomeUnknown || code == "runtime_operation_indeterminate"
        } else { unknown = false }
        return .interrupted(createdConversationID: createdConversationID,
                            reason: unknown ? .deliveryUnknown(error) : .rejected(error))
    }
}

extension ConversationComposerSession {
    func send() {
        guard let mode = primarySubmit else { return }
        if let recovery, let snapshot {
            recoverAssociation(recovery, runtime: snapshot.conversation.runtimeId)
        } else {
            submit(mode)
        }
    }

    func steer() {
        guard canSteer else { return }
        submit(.steer)
    }

    private func recoverAssociation(_ recovery: AssociationRecovery, runtime: String) {
        conversation?.act("完成原生副本关联") {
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

    private func submit(_ mode: TurnSubmission.Mode) {
        guard !submittingDraft, let conversation, let input = inputForSubmission else { return }
        let plan = executionPlan
        let next = plan?.next
        let submission = turnSubmission(mode, input: input, next: next)
        let submissionID = "submission:" + UUID().uuidString.lowercased()
        let project = isNew ? destination.project.flatMap { projects?.project($0, for: submission.runtime) } : nil
        let choices = plan?.choices ?? composerTargetContent
        let directory = cwd
        let temporary = destination.temporary == true
        let confirmed = captureExecution(next)
        let creating = snapshot == nil
        beginOutgoing(input, id: submissionID, mode: mode)
        if mode == .send {
            if creating {
                creationInputContent = input.content
                creationInputSynced = false
            }
            clearForSubmission(input)
        }
        if mode == .send || mode == .steer { conversation.scrollToLatest() }
        submittingDraft = true
        conversation.act(mode.source) {
            defer { self.submittingDraft = false }
            let result = await self.perform(submission, mode: mode, submissionID: submissionID, input: input,
                                            choices: choices, project: project, cwd: directory, temporary: temporary,
                                            confirmed: confirmed, in: conversation)
            if case .success(let value) = result {
                conversation.apply(value, requestedAt: conversation.transcriptVersion)
                if let receipt = value.continuation { self.noteContinuation(receipt) }
            }
            let createdID = creating ? self.snapshot?.conversation.id : nil
            let observed = self.outgoingMessages.first { $0.id == submissionID }?.queueObserved == true
            let outcome = ComposerSubmissionOutcome.resolve(result, createdConversationID: createdID, queueObserved: observed)
            self.settleOutgoing(submissionID, result: result, outcome: outcome)
            switch outcome {
            case .accepted:
                self.reconcileOutgoing(afterReceipt: true)
                if mode == .send { await self.finishDelivery() }
                else { await self.clearIfUnchanged(input) }
            case .interrupted(_, let reason):
                self.applyPermissionFailure(reason.error)
                if mode == .send { await self.recoverFailedDelivery(input) }
                throw reason.error
            }
        }
    }

    private func beginOutgoing(_ input: SubmittedInput, id: String, mode: TurnSubmission.Mode) {
        let current = snapshot
        let shows = mode != .queue && current != nil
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
                         cwd: String?, temporary: Bool, confirmed: (() -> Void)?,
                         in conversation: ConversationModel) async -> Result<SnapshotResult, Error> {
        if let current = snapshot {
            do {
                let value = try await client.application(peer, operation: .send) {
                    try submission.submit(in: current, submissionId: submissionID, via: $0)
                }
                return .success(value)
            } catch { return .failure(error) }
        }
        do {
            guard mode == .send, isNew, let owner = composerOwner else { throw MobileError.missingConversation }
            if inputSync.input?.id == input.id, await syncDraft() == false { return .failure(MobileError.unavailable) }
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
                                choices: composer.choices)
        conversation.apply(reply.created, requestedAt: version)
        changed()
        do { try await completeCreation(promoted: reply.composer) }
        catch { if case .notSent = reply.turn { return .failure(error) } }
        guard snapshot != nil else { return .failure(MobileError.missingConversation) }
        do { return .success(try firstTurnResult(outcome: reply.turn)) }
        catch { return .failure(error) }
    }

    private func noteContinuation(_ receipt: ContinuationReceipt) {
        if case .accepted(let diagnostic?) = receipt.dispatch {
            report(ContinuationIssue(detail: diagnostic.message), source: "发送消息")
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
        composerChanged()
        input.noteCleared(at: inputSync.currentGeneration)
    }

    private func clearIfUnchanged(_ input: SubmittedInput) async {
        guard inputForSubmission == input else { return }
        clearForSubmission(input)
        _ = await syncDraft()
    }

    private func finishDelivery() async {
        creationInputContent = nil
        creationInputSynced = false
        _ = await syncDraft()
    }

    private func restoreIfUnchanged(_ input: SubmittedInput) -> Bool {
        guard let cleared = input.clearedGeneration, inputSync.currentGeneration == cleared,
              inputSync.input?.id == input.id, composerContent.text.isEmpty, composerContent.attachments.isEmpty else { return false }
        applyingComposer = true
        draft = input.content.text
        inputAttachments = input.content.attachments
        applyingComposer = false
        composerChanged()
        return true
    }

    private func recoverFailedDelivery(_ input: SubmittedInput) async {
        if restoreIfUnchanged(input) {
            creationInputContent = nil
            creationInputSynced = false
            _ = await syncDraft()
            return
        }
        creationInputContent = nil
        creationInputSynced = false
        _ = await syncDraft()
        await retainFailedDelivery(input.content)
    }

    private func retainFailedDelivery(_ content: ComposerInputContent) async {
        guard !content.text.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty || !content.attachments.isEmpty else { return }
        let id = UUID().uuidString.lowercased()
        do {
            _ = try await directory.save(content, inputID: id, baseline: nil)
        } catch {
            pendingRetainedInputs[id] = content
            report(error, source: "保留发送失败的输入")
        }
    }
}
