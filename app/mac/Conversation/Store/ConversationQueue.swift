import Combine
import Foundation
import AppKit
import VeluneBindings

extension ConversationStore {
    func steerQueued(_ message: QueuedMessage) {
        changeQueue(.steer(id: message.id, expectedRevision: message.actions.steer.expectedRevision))
    }
    func replaceQueued(_ replacement: QueuedMessageReplacement, completion: @escaping (QueuedMessageReplacement.Outcome) -> Void) {
        let address = replacement.address
        guard selectedAddress == nil || selectedAddress == address,
              loadedAddress == address, let runtimeID = projectionRuntimeID else {
            completion(.failed(L10n.text("已切换会话，当前修改仍保留。"))); return
        }
        guard !isPreview, let transport else {
            completion(.failed(L10n.text("执行端未连接，当前修改仍保留。"))); return
        }
        enqueueSnapshot(.replaceQueued, {
            try transport.sendQueue(runtimeID: runtimeID, conversationID: address.conversationID, operation: replacement.operation)
        }, scope: projectionScope(), consumeReceipt: { result in
            switch result {
            case .success: completion(.saved)
            case .failure(let error):
                let problem = AppProblem.failure(error, source: L10n.text("编辑排队消息"))
                let operation = problem.operationID.map { L10n.text("操作编号 {value}", $0) }
                completion(.failed([problem.localizedDetail, operation].compactMap { $0 }.joined(separator: "\n")))
            }
        }, onRejected: { completion(.failed($0.localizedDescription)) })
    }
    func removeQueued(_ message: QueuedMessage) {
        changeQueue(.remove(id: message.id, expectedRevision: message.actions.remove.expectedRevision))
    }
    func withdrawQueued(_ message: QueuedMessage) {
        guard let revision = message.actions.withdraw.expectedRevision else {
            presentOperationNotice(L10n.text("此操作当前不可用"), source: L10n.text("撤回")); return
        }
        let inputs = device.composerInputs
        changeQueue(.withdraw(id: message.id, expectedRevision: revision), completion: { _ in inputs.poll(force: true) })
    }
    func moveQueued(_ message: QueuedMessage, move: QueuedMessageMoveReview) {
        changeQueue(.move(id: message.id, index: move.operationIndex, expectedRevision: move.expectedRevision))
    }
    func resolveQueuedDelivery(_ message: QueuedMessage, by resolution: QueuedDeliveryResolution) {
        let review = resolution == .retry ? message.actions.retryUnknown : message.actions.discardUnknown
        guard let operation = review.operationId else {
            presentOperationNotice(L10n.text("此操作当前不可用"), source: L10n.text("核对发送结果")); return
        }
        switch resolution {
        case .retry:
            changeQueue(.retryUnknown(id: message.id, operationId: operation))
        case .discard:
            changeQueue(.discardUnknown(id: message.id, operationId: operation))
        }
    }
    func resumeQueue() { guard inputAccess == .editable else { return }; changeQueue(.resume) }
    @discardableResult
    func changeQueue(_ operation: SendQueueOperation, submissionId: String? = nil,
                             beforeDispatch: (@Sendable () throws -> Void)? = nil, prepare: () -> Void = {},
                             reportsFailure: Bool = true, completion: ((Result<SnapshotResult, Error>) -> Void)? = nil) -> Bool {
        guard !isPreview else { return false }
        guard let runtimeID = projectionRuntimeID, let conversationID = loadedConversationID else {
            presentOperationNotice(L10n.text("请选择会话"), source: L10n.text(Operation.changeQueue.rawValue)); return false
        }
        guard let transport else {
            recordProblem(L10n.text("本地核心未配置"), source: L10n.text(Operation.changeQueue.rawValue)); return false
        }
        let scope = projectionScope()
        return enqueueSnapshot(.changeQueue, {
            try beforeDispatch?()
            return try transport.sendQueue(runtimeID: runtimeID, conversationID: conversationID, operation: operation, submissionId: submissionId)
        }, scope: scope, prepare: prepare, consumeReceipt: { [weak self] result in
            if case .failure(let error) = result, let self, generation == scope.storeGeneration,
               case .add(_, let target, _, _) = operation, target == nextTurnAgentID {
                applyComposerTargetFailure(AppProblem.failure(error), permissionOnly: true)
            }
            completion?(result)
        }, reportsFailure: reportsFailure)
    }
}
