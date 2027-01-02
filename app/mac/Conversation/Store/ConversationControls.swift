import Combine
import Foundation
import AppKit
import VeluneBindings

extension ConversationStore {
    func acceptContextPreparationQueue(_ result: SnapshotResult, conversationID: String, sourceContext: String) {
        guard loadedConversationID == conversationID, projectionRuntimeID == sourceContext else { return }
        guard let incoming = result.snapshot.map(BindingMapping.snapshot),
              let current = snapshot?.cursor, let cursor = incoming.cursor,
              incoming.contextRuntimeID == sourceContext, current.generation == cursor.generation else { requestProjectionResync(); return }
        guard cursor.sequence > current.sequence else {
            if cursor.sequence == current.sequence { requestProjectionResync() }
            return
        }
        installProjection(incoming, scope: projectionScope(), preserveSelection: true)
    }
    var canCancelContextPreparation: Bool {
        guard let context = followUp.contextPreparation else { return false }
        return (context.isPreparing || context.isDispatching) && !requests.isBusy(.preparation)
    }

    func cancelContextPreparation() {
        guard canCancelContextPreparation, let context = followUp.contextPreparation, let transport else { return }
        requestControl(.cancelSummary, key: .preparation, operation: { _ = try transport.cancelHandoffSummary(workID: context.workId); return nil })
    }
    func recoverContinuationAssociation() {
        guard let pending = continuationRecovery, pending.conversationID == loadedConversationID,
              let transport, let runtimeID = snapshot?.conversation.runtimeID, !executionStarting else { return }
        enqueue(.recoverContinuation, {
            try transport.recoverContinuationAssociation(runtimeID: runtimeID, conversationID: pending.conversationID,
                                                         recoveryID: pending.recoveryID)
        }, prepare: { startingControl = true }, consumeReceipt: { [weak self] result in
            guard let self else { return }
            startingControl = false
            if case .success = result, continuationRecovery?.recoveryID == pending.recoveryID {
                continuationRecovery = nil
                requestProjectionResync()
            }
        }) { _ in }
    }

    var canStopSubAgents: Bool {
        followUp.canStopSubAgents && receivesExecutionControl
    }

    func stopSubAgents() {
        guard canStopSubAgents, !isPreview else { return }
        guard let runtimeID = projectionRuntimeID, let conversationID = loadedConversationID else { presentOperationNotice(L10n.text("请选择会话")); return }
        guard let transport else { recordProblem(L10n.text("本地核心未配置")); return }
        requestControl(.stopSubAgents, key: .execution, operation: { try transport.stopSubAgents(runtimeID: runtimeID, conversationID: conversationID) })
    }
    func changeControl(_ command: ConversationControlCommand, in window: NSWindow? = nil) {
        guard command.enabled, command == controlCommand else { return }
        if command.method == .processConfirmed, let external = command.external {
            guard let window, window.isVisible, window.attachedSheet == nil else { return }
            guard let confirmation = external.takeover.confirmation else { return }
            let alert = ToolUI.confirmationAlert(
                title: L10n.text(confirmation.title),
                detail: confirmation.paragraphs.map(L10n.text).joined(separator: "\n\n"),
                action: L10n.text(confirmation.action), destructive: true)
            alert.buttons.first?.keyEquivalent = "\r"
            alert.beginSheetModal(for: window) { [weak self] response in
                if response == .alertSecondButtonReturn, let self {
                    guard command == controlCommand else {
                        takeoverFailure = (command, L10n.text("会话状态已变化，请重新确认"))
                        return
                    }
                    performControl(command)
                }
            }
            return
        }
        performControl(command)
    }

    private func performControl(_ command: ConversationControlCommand) {
        guard command.enabled, command == controlCommand, let transport else { return }
        takeoverFailure = nil
        enqueueSnapshot(.handoff, { try transport.changeControl(command) }, scope: projectionScope(), prepare: {
            if command.action == .takeover { activeTakeover = command.disabled() }
        }, consumeReceipt: { [weak self] _ in
            self?.activeTakeover = nil
        }, onFailure: { [weak self] error in
            if command.action == .takeover {
                self?.takeoverFailure = (command, AppProblem.failure(error).localizedDetail)
            }
        }, presentFailure: { _ in command.action != .takeover })
    }
    func cancel() {
        guard canCancel else { return }
        if let pendingSendCancellation {
            pendingSendCancellation.cancel()
            objectWillChange.send()
            return
        }
        if isPreview {
            snapshot?.runState = .idle; snapshot?.actions.canCancel = false
            if var value = snapshot {
                for index in value.messages.indices {
                    value.messages[index].blocks = value.messages[index].blocks.map { block in
                        if case let .runtimeFailure(failure, detail, retry) = block, retry != nil {
                            return .runtimeFailure(failure: failure, detail: detail, retry: .cancelled)
                        }
                        return block
                    }
                }
                apply(value)
            }
            return
        }
        guard let runtimeID = projectionRuntimeID, let conversationID = loadedConversationID else { presentOperationNotice(L10n.text("请选择代理")); return }
        guard let transport else { recordProblem(L10n.text("本地核心未配置")); return }
        requestStop(runtimeID: runtimeID, conversationID: conversationID, transport: transport)
    }
    var deferredPeer: String? {
        guard !isDraft, !isSideChat, !isPreview, let id = loadedConversationID, let peer = device.peerID,
              let state = DeviceHub.shared?.state,
              let contact = state.contacts.first(where: { $0.peerId == peer }),
              contact.hostsSessions, !contact.paused, case .confirmed = contact.confirmation else { return nil }
        let phase = state.controllers.first { $0.peerId == peer }?.phase
        guard phase != .blocked else { return nil }
        if phase != .connected || state.outbox.contains(where: {
            $0.peerId == peer && $0.conversationId == id && !$0.needsAttention
        }) { return peer }
        return nil
    }

    func requestStop(runtimeID: String, conversationID: String, transport: Transport) {
        guard let target = snapshot?.stopTarget else { return }
        if let peer = deferredPeer, let hub = DeviceHub.shared {
            stopRequested = true
            hub.deferAction(peer: peer, title: selectedConversationTitle ?? conversationID, command: .cancelObservedTurn(
                runtimeId: runtimeID, conversationId: conversationID, turnId: target)) { [weak self] saved in
                guard let self, self.loadedConversationID == conversationID else { return }
                self.stopRequested = false
                if !saved { self.recordProblem(hub.failure ?? L10n.text("未执行")) }
            }
            return
        }
        if requestControl(.stop, key: .execution, operation: {
            try transport.cancelObserved(runtimeID: runtimeID, conversationID: conversationID, stopTarget: target)
        }, consumeReceipt: { [weak self] _ in self?.stopRequested = false }) {
            stopRequested = true
        }
    }
    func compactContext(next: NextTurn? = nil) {
        guard canCompact(next: next ?? nextTurn), let runtimeID = snapshot?.contextRuntimeID, let conversationID = loadedConversationID, let transport else { return }
        let selection = (next ?? nextTurn)?.model
        enqueueSnapshot(.compact, { try transport.compactConversation(runtimeID: runtimeID, conversationID: conversationID, selection: selection) },
                        scope: projectionScope(), prepare: { startingControl = true },
                        consumeReceipt: { [weak self] _ in self?.startingControl = false })
    }
    func continueTurn(next: NextTurn? = nil) {
        guard canResume(next: next ?? nextTurn) else { return }
        guard let runtimeID = snapshot?.contextRuntimeID, let conversationID = loadedConversationID, let transport else { return }
        let selection = (next ?? nextTurn)?.deliveryModel
        let choice = submissionChoice(for: runtimeID)
        let effort = choice.effort
        let mode = choice.permissionMode
        let scope = projectionScope()
        let pending = PendingDelivery(.resume)
        enqueueSnapshot(.resume, { try transport.resumeTurn(runtimeID: runtimeID, conversationID: conversationID, selection: selection, effort: effort, permissionMode: mode) }, scope: scope,
                prepare: { beginDelivery(pending) },
                consumeReceipt: { [weak self] result in
                    guard let self else { return }
                    finishDelivery(pending)
                    guard case .accepted = MessageSubmission.Outcome.resolve(result, conversationID: conversationID) else { return }
                    self.recordAcceptance()
                    if case .failure = result, self.generation == scope.storeGeneration { self.requestProjectionResync() }
                })
    }
    var canSteer: Bool { canQueue && followUp.canSteer }
}
