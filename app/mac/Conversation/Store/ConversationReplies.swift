import Combine
import Foundation
import AppKit
import VeluneBindings

extension ConversationStore {
    typealias InteractionDraftKey = ConversationInteractions.InteractionDraftKey

    func interactionDraft(for interaction: RuntimeInteraction) -> RuntimeInteractionDraft {
        interactions.draft(for: interaction, conversationID: loadedConversationID, pending: pendingInteractions)
    }
    func interactionReplyStatus(_ id: String) -> String? {
        interactions.replyStatus(id, conversationID: loadedConversationID, pending: pendingInteractions)
    }
    func interactionReplyFailure(_ id: String) -> String? {
        interactions.replyFailure(id, conversationID: loadedConversationID)
    }
    var pendingInteractions: [RuntimeInteraction] { snapshot?.pendingInteractions ?? [] }
    func interactionAccess(_ id: String) -> InteractionReplyAccess? {
        followUp.interactionReplies.first { $0.interactionId == id }
    }
    func canReply(to interaction: RuntimeInteraction) -> Bool {
        !isShuttingDown && !composerTargetClosed && pendingConversationID == nil && interactions.replyAttempt == nil
            && pendingInteractions.contains(interaction) && interactionAccess(interaction.id)?.allowed == true
    }
    func replyInteraction(_ interaction: RuntimeInteraction, reply: RuntimeInteractionReply) {
        guard canReply(to: interaction),
              let runtimeID = projectionRuntimeID, let conversationID = loadedConversationID, let transport else { return }
        let scope = projectionScope()
        interactions.reply(to: interaction, reply: reply, runtimeID: runtimeID, conversationID: conversationID,
                           transport: transport) { [weak self] result, key in
            self?.applyInteractionReply(result, interaction: interaction, key: key, scope: scope)
        }
    }
    func applyInteractionReply(_ result: Result<SnapshotResult, Error>, interaction: RuntimeInteraction,
                                       key: InteractionDraftKey, scope: ProjectionScope) {
        guard generation == scope.storeGeneration, !composerTargetClosed,
              loadedConversationID == key.conversationID else { return }
        switch result {
        case .success(let value): applySnapshotResult(value, scope: scope)
        case .failure(let error):
            guard pendingInteractions.contains(interaction) else { return }
            interactions.interactionReplyFailures[key] = error.localizedDescription
            recordProblem(error)
        }
    }
}
