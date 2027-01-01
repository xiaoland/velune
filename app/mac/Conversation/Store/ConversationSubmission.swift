import Combine
import Foundation
import AppKit
import VeluneBindings

/// Receipts outlive the projection that submitted them. Identity keeps an old receipt
/// from clearing a newer delivery after the tab changes conversations.
final class PendingDelivery {
    enum Action {
        case send(VeluneSendCancellation)
        case resume
        case queue
        case steer
    }

    private let action: Action

    init(_ action: Action) { self.action = action }

    var cancellation: VeluneSendCancellation? {
        if case .send(let cancellation) = action { return cancellation }
        return nil
    }

    var startsExecution: Bool {
        switch action {
        case .send, .resume: true
        case .queue, .steer: false
        }
    }

    var indicator: ComposerSubmission.Pending {
        switch action {
        case .send, .steer: .sending
        case .queue: .queueing
        case .resume: .resuming
        }
    }
}

extension ConversationStore {
    func submit(_ request: MessageSubmission, via route: MessageSubmission.Route,
                completion: @escaping (MessageSubmission.Outcome) -> Void = { _ in }) -> MessageSubmission.Admission {
        guard !request.text.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty || !request.attachments.isEmpty else { return .declined }
        let finish: (MessageSubmission.Outcome) -> Void = { [self] outcome in
            if case .accepted = outcome { recordAcceptance() }
            completion(outcome)
        }
        let started: Bool
        switch route {
        case .send(let input): started = send(request, input: input, completion: finish)
        case .queue: started = queue(request, completion: finish)
        case .steer: started = steer(request, completion: finish)
        }
        return started ? .started : .declined
    }

    private func send(_ request: MessageSubmission, input: ComposerModel?,
                      completion: @escaping (MessageSubmission.Outcome) -> Void) -> Bool {
        guard let next = request.next ?? nextTurn, next.canStart else { return false }
        let text = request.text, attachments = request.attachments
        guard allowsAttachments || attachments.isEmpty else { return false }
        guard checkAdmission(.send) else { return false }
        guard canSend, let source = snapshot?.conversation.runtimeID, let conversationID = loadedConversationID else { return false }
        let target = next.runtimeId
        if let project = snapshot?.conversation.creationProject, project.runtimeID != target {
            recordProblem(L10n.text("所选项目属于另一代理，请重新选择项目或工作目录"))
            return false
        }
        let model = next.deliveryModel
        if isPreview {
            guard var value = snapshot else { return false }
            if case .managed(let key)? = model { value.modelRecordKey = key }
            let message = DeliveredMessage(id: UUID().uuidString, role: .user, blocks: [.text(text: text)])
            value.messages.append(message)
            value.transcriptItems.append(.message(id: message.id, messageId: message.id))
            value.transcriptOutline.append(TranscriptOutlineEntry(id: message.id, messageId: message.id))
            value.transcriptMessageIdentities.append(TranscriptMessageIdentity(id: message.id, messageId: message.id))
            apply(value)
            completion(.accepted(conversationID: conversationID, receipt: .sending))
            return true
        }
        guard let transport else { recordProblem(L10n.text("本地核心未配置")); return false }
        let cancellation = VeluneSendCancellation()
        let pending = PendingDelivery(.send(cancellation))
        let submission = OutgoingSubmissions.makeID()
        let creating = isDraft && !isSideChat
        let runtimeKind = creating ? device.runtimeInstances.first(where: { $0.id == target })?.typeId : nil
        // Cohub can acquire its conversation identity during dispatch.
        let prepareComposer: (@Sendable () throws -> FirstTurnComposer)? = if runtimeKind != nil, let input {
            device.composerInputs.prepareFirstTurn(input, sourceDraftID: conversationID)
        } else { nil }
        let ticket = SendProjectionTicket(scope: projectionScope(), input: input, device: device)
        let destination: TurnDestination = isSideChat
            ? .sideChat(id: conversationID)
            : .conversation(sourceRuntimeID: source, id: conversationID)
        let location = if snapshot?.conversation.temporaryWorkingDirectory == true { CreationLocation.temporary }
            else { creationProjectKey(for: target).map(CreationLocation.project) ?? .directory(snapshot?.conversation.cwd) }
        var turn = composedTurn(text: text, attachments: attachments, runtimeID: next.runtimeId, choice: request.choice)
        turn.ignoreDailyLimit = request.ignoreDailyLimit
        let delivery = TurnSubmission(runtimeID: target, selection: model, turn: turn,
                                      cancellation: cancellation, id: submission)
        return enqueue(.send, {
            if cancellation.isCancelled() { throw TransportError.submissionCancelled }
            if creating {
                let composer = try prepareComposer?()
                return try transport.createAndSend(delivery, in: location, runtimeKind: runtimeKind, composer: composer) { [weak self] created, promoted in
                    DispatchQueue.main.async {
                        if let self { self.publishCreatedIdentity(created, ticket: ticket, previous: conversationID, promoted: promoted) }
                        else if let identity = created.snapshot?.conversation { ticket.consumeCreated(identity, promoted: promoted) }
                    }
                }
            }
            return try transport.send(delivery, to: destination)
        }, prepare: {
            if creating { ticket.onCreated = executionConfirmation(next, submission: submission, input: input) }
            updateCreationFailure()
            beginDelivery(pending)
            _ = outgoing.begin(text: text, attachments: attachments, sendingFrom: snapshot, id: submission)
        }, consumeReceipt: { [self] result in
            if case .failure(let error) = result, (error as? TransportError)?.isSubmissionCancelled == true {
                device.composerInputs.cancelExecutionCreation(submission)
            }
            finishDelivery(pending)
            let outcome = settleSubmission(submission, result: result, conversationID: conversationID, createdID: ticket.createdID)
            if case .interrupted(_, let reason) = outcome {
                if generation == ticket.scope.storeGeneration {
                    if nextTurnAgentID == target {
                        applyComposerTargetFailure(AppProblem.failure(reason.error), permissionOnly: true)
                    }
                    if creating, ticket.createdID == nil, case .failure(let error) = result,
                       (error as? TransportError)?.isSubmissionCancelled != true {
                        updateCreationFailure(error)
                    }
                }
                completion(outcome)
                return
            }
            if case .failure = result, generation == ticket.scope.storeGeneration { requestProjectionResync() }
            if cancellation.isCancelled(), case .accepted(let acceptedID, let receipt) = outcome {
                if case .success(let response) = result,
                   let operation = OutgoingSubmissions.queuedCancellation(receipt, snapshot: response.snapshot) {
                    let removing = requestControl(.cancelQueuedSend, key: .execution, operation: {
                        try transport.sendQueue(runtimeID: source, conversationID: acceptedID, operation: operation)
                    }, consumeReceipt: { removal in
                        switch removal {
                        case .success: completion(.interrupted(createdConversationID: ticket.createdID, reason: .cancelled))
                        case .failure: completion(outcome)
                        }
                    })
                    if removing { return }
                    recordProblem(L10n.text("消息已排队；取消操作暂未执行，请在发送队列中删除该消息。"))
                } else {
                    requestStop(runtimeID: target, conversationID: acceptedID, transport: transport)
                }
            }
            completion(outcome)
        }) { [weak self] value in
            self?.applySnapshotResult(value, scope: ticket.scope)
        }
    }

    private func queue(_ request: MessageSubmission, completion: @escaping (MessageSubmission.Outcome) -> Void) -> Bool {
        guard let next = request.next ?? nextTurn, next.canStart,
              canQueue, let conversationID = loadedConversationID, let source = snapshot?.conversation.runtimeID else { return false }
        var turn = composedTurn(text: request.text, attachments: request.attachments, runtimeID: next.runtimeId, choice: request.choice)
        turn.ignoreDailyLimit = request.ignoreDailyLimit
        let submission = OutgoingSubmissions.makeID()
        let pending = PendingDelivery(.queue)
        return changeQueue(.add(sourceRuntimeId: source, targetRuntimeId: next.runtimeId, selection: next.deliveryModel, turn: turn),
                           submissionId: submission, prepare: {
            beginDelivery(pending)
            _ = outgoing.begin(text: request.text, attachments: request.attachments, id: submission)
        }) { [self] result in
            finishDelivery(pending)
            completion(settleSubmission(submission, result: result, conversationID: conversationID))
        }
    }

    /// Steering uses the active turn's model and effort. Only permission can be supplied.
    private func steer(_ request: MessageSubmission, completion: @escaping (MessageSubmission.Outcome) -> Void) -> Bool {
        guard canSteer, let runtimeID = projectionRuntimeID,
              let conversationID = loadedConversationID, let transport else { return false }
        let next = request.next ?? nextTurn
        let mode = next.flatMap { (request.choice ?? submissionChoice(for: $0.runtimeId)).permissionMode }
        let turn = ComposedTurn(text: request.text, effort: nil, permissionMode: mode, attachments: request.attachments)
        let submission = OutgoingSubmissions.makeID()
        let pending = PendingDelivery(.steer)
        return enqueueSnapshot(.steer, {
            try transport.steerTurn(runtimeID: runtimeID, conversationID: conversationID, turn: turn,
                                    targetRuntimeID: next?.runtimeId)
        }, scope: projectionScope(), prepare: {
            beginDelivery(pending)
            _ = outgoing.begin(text: request.text, attachments: request.attachments, sendingFrom: snapshot, steering: true, id: submission)
        }, consumeReceipt: { [self] result in
            finishDelivery(pending)
            completion(settleSubmission(submission, result: result, conversationID: conversationID))
        })
    }

    func settleSubmission(_ id: String, result: Result<SnapshotResult, Error>, conversationID: String,
                                  createdID: String? = nil) -> MessageSubmission.Outcome {
        let outcome = outgoing.settle(id, result: result, conversationID: conversationID, createdID: createdID)
        if case .success(let value) = result {
            if let continuation = value.continuation { observeContinuation(continuation) }
            switch outcome {
            case .accepted:
                if let snapshot { outgoing.reconcile(snapshot, afterReceipt: true) }
            case .interrupted(_, let reason):
                recordProblem(L10n.diagnostic(AppProblem.failure(reason.error).detail))
            }
        }
        return outcome
    }

    func observeContinuation(_ receipt: ContinuationReceipt) {
        if case .pending(_, let recoveryID?, _) = receipt.association {
            continuationRecovery = (receipt.conversationId, recoveryID)
        }
        if case .accepted(let diagnostic?) = receipt.dispatch {
            recordProblem(L10n.diagnostic(diagnostic.message))
        }
    }

    @MainActor final class SendProjectionTicket {
        var scope: ProjectionScope
        private(set) var createdID: String?
        let input: ComposerModel?
        private let device: DeviceStore?
        var onCreated: ((ConversationSummary) -> Void)?
        init(scope: ProjectionScope, input: ComposerModel? = nil, device: DeviceStore? = nil, onCreated: ((ConversationSummary) -> Void)? = nil) {
            self.scope = scope; self.input = input; self.device = device
            self.onCreated = onCreated
        }
        func consumeCreated(_ identity: ConversationSummary, promoted: Bool) {
            guard createdID == nil else { return }
            createdID = identity.id
            onCreated?(identity)
            if let input {
                if promoted { device?.composerInputs.didCommitFirstTurn(input.id) }
                else { device?.composerInputs.promote(input, to: identity.id, runtimeID: identity.runtimeId) }
            }
        }
    }
    func publishCreatedIdentity(_ created: SnapshotResult, ticket: SendProjectionTicket, previous: String, promoted: Bool = false) {
        guard let identity = created.snapshot?.conversation else { return }
        #if VELUNE_DEV_CHECKS
        beforeCreatedIdentityForCheck?(identity)
        #endif
        ticket.consumeCreated(identity, promoted: promoted)
        guard generation == ticket.scope.storeGeneration, !composerTargetClosed,
              baseIsCurrent(ticket.scope), isDraft else { return }
        var creation = ticket.scope
        creation.destination = identity.id
        isDraft = false
        if let input = ticket.input { composerEvents.send(.created(previous: previous, id: identity.id, runtimeID: identity.runtimeId, input: input)) }
        applySnapshotResult(created, scope: creation)
        ticket.scope = projectionScope()
    }
}
