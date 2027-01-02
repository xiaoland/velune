import Foundation
import VeluneBindings

extension Transport {
    func cancelObserved(runtimeID: String, conversationID: String, stopTarget: String) throws -> SnapshotResult {
        try withApplication("cancelObservedTurn", .writes, .cancel) {
            try $0.cancelObservedTurn(runtimeId: runtimeID, conversationId: conversationID, turnId: stopTarget)
        }
    }

    func openSideChat(_ target: SideChatTarget) throws -> SnapshotResult {
        switch target.opening {
        case .resume(let id, let runtimeID):
            let result = try snapshot(runtimeID: runtimeID, conversationID: id)
            guard result.snapshot?.conversation.id == id else { throw TransportError.rejected(L10n.text("侧聊已关闭")) }
            return result
        case .create(let next):
            let choice = target.initialChoice
            let result = try withApplication("openSideChat", .writes, .send) {
                try $0.openSideChat(runtimeId: next.runtimeId, conversationId: target.source.conversationID,
                                    selection: choice.model, effort: choice.effort, permissionMode: choice.permissionMode)
            }
            guard result.snapshot != nil else { throw TransportError.rejected(L10n.text("代理未返回侧聊")) }
            return result
        }
    }

    func closeSideChat(sideChatID: String) throws {
        try withApplication("closeSideChat", .writes, .cancel) { try $0.closeSideChat(sideChatId: sideChatID) }
    }

    func sessionInfo(runtimeID: String, conversationID: String) throws -> SessionInfo {
        try withApplication("sessionInfo", .reads, .conversationRead) {
            try $0.sessionInfo(runtimeId: runtimeID, conversationId: conversationID)
        }
    }

    func agentRows(runtimeID: String, conversationID: String) throws -> AgentRows {
        try withApplication("agentRows", .reads, .conversationRead) {
            try $0.agentRows(runtimeId: runtimeID, conversationId: conversationID)
        }
    }

    func backgroundTasks(runtimeID: String, conversationID: String, manual: Bool = false) throws -> BackgroundTaskList {
        try withApplication("backgroundTasks", .reads, .conversationRead) {
            try $0.backgroundTasks(runtimeId: runtimeID, conversationId: conversationID, manual: manual)
        }
    }

    func backgroundTaskOutput(runtimeID: String, conversationID: String, taskID: String,
                              requestID: String?) throws -> BackgroundTaskOutput {
        try withApplication("backgroundTaskOutput", .reads, .conversationRead) {
            try $0.backgroundTaskOutput(runtimeId: runtimeID, conversationId: conversationID, taskId: taskID,
                                        requestId: requestID)
        }
    }

    func stopBackgroundTask(runtimeID: String, conversationID: String, taskID: String) throws -> BackgroundTaskList {
        try withApplication("stopBackgroundTask", .writes, .cancel) {
            try $0.stopBackgroundTask(runtimeId: runtimeID, conversationId: conversationID, taskId: taskID)
        }
    }

    func stopSubAgents(runtimeID: String, conversationID: String) throws -> SnapshotResult {
        try withApplication("stopSubAgents", .writes, .cancel) {
            try $0.stopSubAgents(runtimeId: runtimeID, conversationId: conversationID)
        }
    }

    func recoverContinuationAssociation(runtimeID: String, conversationID: String, recoveryID: String) throws -> ContinuationReceipt {
        try withApplication("recoverContinuationAssociation", .writes, .conversationWrite) {
            try $0.recoverContinuationAssociation(runtimeId: runtimeID, conversationId: conversationID, recoveryId: recoveryID)
        }
    }

    func changeControl(_ command: ConversationControlCommand) throws -> SnapshotResult {
        if let external = command.external, let method = command.method {
            return try withApplication("takeoverConversation", .writes, .conversationWrite) {
                try $0.takeoverConversation(runtimeId: command.runtimeID, conversationId: command.address.conversationID,
                                            ownerToken: external.takeover.ownerToken, method: method)
            }
        }
        return try withApplication("setConversationHandoff", .writes, .conversationWrite) {
            try $0.setConversationHandoff(runtimeId: command.runtimeID, conversationId: command.address.conversationID,
                                          release: command.action == .release)
        }
    }

    func replyRuntimeInteraction(runtimeID: String, conversationID: String, interactionID: String,
                                 reply: RuntimeInteractionReply) throws -> SnapshotResult {
        try withApplication("replyRuntimeInteraction", .writes, .reply) {
            try $0.replyRuntimeInteraction(runtimeId: runtimeID, conversationId: conversationID,
                                           interactionId: interactionID, reply: reply)
        }
    }
}
