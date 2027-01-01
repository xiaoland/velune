import Foundation
import VeluneBindings

extension ConversationTab {
    func prepareContinuationIfNeeded(using input: ComposerModel, target: NextTurn,
                                     afterProviderRejection: Bool = false, ignoreDailyLimit: Bool = false) -> Bool {
        guard !store.isPreview, !store.isSideChat, !store.isUnsentConversation,
              let origin = ContinuationOrigin(store), origin.contextRuntimeID != target.runtimeId || afterProviderRejection,
              let transport = store.device.transport else { return false }
        guard continuationPreparation == nil else { return true }
        let choice = store.submissionChoice(for: target.runtimeId)
        prepareContinuation(from: origin, to: target, input: .draft(input, choice: choice, ignoreDailyLimit: ignoreDailyLimit), transport: transport)
        return true
    }

    func showQueuedContextPreparation() {
        if let continuationPreparation { continuationPreparation.show(); return }
        guard let context = store.followUp.contextPreparation, context.canRetrySummary,
              let origin = ContinuationOrigin(store), let transport = store.device.transport else { return }
        let targetInstance = store.device.runtimeInstances.first { $0.id == context.targetRuntimeId }
        let target = resolveNextTurn(input: NextTurnInput(runtimeId: context.targetRuntimeId,
            runtimeType: targetInstance.flatMap { instance in store.device.runtimeTypes.first { $0.id == instance.typeId } },
            providers: store.device.gateway.providers, catalog: [], newConversation: .chosen(choice: TurnChoice()), routes: store.device.gateway.routes))
        prepareContinuation(from: origin, to: target, input: .retry(queuedMessageID: context.queuedMessageId), transport: transport)
    }

    private func prepareContinuation(from origin: ContinuationOrigin, to target: NextTurn,
                                     input: ContinuationPreparationSession.Input, transport: Transport) {
        let drafts = ConversationWindowModel.owning(tab: id)?.drafts(for: store.device)
        let session = ContinuationPreparationSession(source: store, origin: origin, target: target, input: input,
            operations: .live(transport: transport),
            send: { [weak self] session in
                guard let self else { session.close(); return }
                sendCapturedContinuation(session)
            }, finish: { [weak self] id in
                guard self?.continuationPreparation?.id == id else { return }
                self?.continuationPreparation = nil
            }, retainInput: { model in
                drafts?.retain(model, name: L10n.text("未发送的消息"))
            }, receivedQueue: { [weak store] result in
                store?.acceptContextPreparationQueue(result, conversationID: origin.conversationID, sourceContext: origin.contextRuntimeID)
            })
        continuationPreparation = session
        session.start()
    }

    private func sendCapturedContinuation(_ session: ContinuationPreparationSession) {
        guard continuationPreparation === session, ContinuationOrigin(store) == session.plan.origin else {
            session.close()
            return
        }
        guard case .draft(let turn, let choice, _) = session.plan.message else {
            store.resumeQueue()
            session.accepted()
            return
        }
        let request = MessageSubmission(text: turn.text, attachments: turn.attachments, next: session.plan.target, choice: choice, ignoreDailyLimit: turn.ignoreDailyLimit)
        let queueing = store.canQueue
        if queueing { session.beganQueueing() }
        let route: MessageSubmission.Route = queueing ? .queue : .send(input: session.input)
        guard store.submit(request, via: route, completion: session.finishSubmission) == .started else {
            let detail = queueing ? L10n.text("当前无法排队，原输入仍保留。") : L10n.text("当前无法发送，原输入仍保留。")
            session.sendFailed(TransportError.rejected(detail))
            return
        }
        if !queueing { scrollRequest &+= 1 }
    }
}
