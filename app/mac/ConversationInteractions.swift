import Combine
import Foundation
import VeluneBindings

@MainActor
final class ConversationInteractions: ObservableObject {
    struct InteractionDraftKey: Hashable { let conversationID: String; let interactionID: String }
    private(set) var interactionDrafts: [InteractionDraftKey: RuntimeInteractionDraft] = [:]
    private let replyQueue = DispatchQueue(label: "local.velune.interaction", qos: .userInitiated)
    var replyAttempt: UUID?

    func draft(for interaction: RuntimeInteraction, conversationID: String?, pending: [RuntimeInteraction]) -> RuntimeInteractionDraft {
        guard pending.contains(interaction) else { return RuntimeInteractionDraft() }
        let key = InteractionDraftKey(conversationID: conversationID ?? "", interactionID: interaction.id)
        if let draft = interactionDrafts[key] { return draft }
        let draft = RuntimeInteractionDraft(interaction: interaction)
        interactionDrafts[key] = draft
        return draft
    }
    @Published var interactionReplyFailures: [InteractionDraftKey: String] = [:]
    @Published var interactionReplyInFlight: (key: InteractionDraftKey, title: String, attempt: UUID, interaction: RuntimeInteraction)?
    func replyStatus(_ id: String, conversationID: String?, pending: [RuntimeInteraction]) -> String? {
        guard let conversationID,
              let flight = interactionReplyInFlight, pending.contains(flight.interaction),
              flight.key == InteractionDraftKey(conversationID: conversationID, interactionID: id) else { return nil }
        return interactionReplyInFlight?.title
    }
    func replyFailure(_ id: String, conversationID: String?) -> String? {
        guard let conversationID else { return nil }
        return interactionReplyFailures[InteractionDraftKey(conversationID: conversationID, interactionID: id)]
    }
    func discard(conversationID: String) {
        if interactionReplyInFlight?.key.conversationID == conversationID { interactionReplyInFlight = nil }
        for (key, draft) in interactionDrafts where key.conversationID == conversationID { draft.clear() }
        interactionDrafts = interactionDrafts.filter { $0.key.conversationID != conversationID }
        interactionReplyFailures = interactionReplyFailures.filter { $0.key.conversationID != conversationID }
    }

    func discardDeletedConversations(_ deleted: Set<String>) {
        for id in Set(interactionDrafts.keys.map(\.conversationID)).intersection(deleted) {
            discard(conversationID: id)
        }
    }

    func reconcile(conversationID: String, pending: [RuntimeInteraction], retainedIDs: Set<String> = []) {
        let ids = Set(pending.map(\.id)).union(retainedIDs)
        for (key, draft) in interactionDrafts where key.conversationID == conversationID && !ids.contains(key.interactionID) {
            draft.clear()
        }
        interactionDrafts = interactionDrafts.filter { key, _ in
            key.conversationID != conversationID || ids.contains(key.interactionID)
        }
        interactionReplyFailures = interactionReplyFailures.filter { key, _ in
            key.conversationID != conversationID || ids.contains(key.interactionID)
        }
    }

    func reply(to interaction: RuntimeInteraction, reply: RuntimeInteractionReply,
               runtimeID: String, conversationID: String, transport: Transport,
               settled: @escaping (Result<SnapshotResult, Error>) -> Void,
               completed: @escaping (Result<SnapshotResult, Error>, InteractionDraftKey) -> Void) {
        let attempt = UUID()
        let key = InteractionDraftKey(conversationID: conversationID, interactionID: interaction.id)
        interactionReplyFailures[key] = nil
        let title: String
        switch reply {
        case .answers: title = L10n.text("正在提交回答")
        case .decision: title = L10n.text("正在提交决定")
        case .cancel: title = L10n.text("正在取消请求")
        }
        replyAttempt = attempt
        interactionReplyInFlight = (key, title, attempt, interaction)
        replyQueue.async { [weak self] in
            ProblemWork.run(transport: transport) {
                let result = Result { try transport.replyRuntimeInteraction(runtimeID: runtimeID, conversationID: conversationID, interactionID: interaction.id, reply: reply) }
                ProblemWork.complete {
                    settled(result)
                    guard let self, self.finish(attempt: attempt) else { return }
                    completed(result, key)
                }
            }
        }
    }

    func finish(attempt: UUID) -> Bool {
        if replyAttempt == attempt { replyAttempt = nil }
        guard interactionReplyInFlight?.attempt == attempt else { return false }
        interactionReplyInFlight = nil
        return true
    }
}
