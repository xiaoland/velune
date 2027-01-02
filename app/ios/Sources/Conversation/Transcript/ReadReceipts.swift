import Foundation

/// One attempt for each visible content version during a visit.
@MainActor
final class ReadReceipts {
    private var acknowledged: ConversationReference?
    private var visitStarted = ContinuousClock.now

    func beginVisit() {
        visitStarted = .now
        acknowledged = nil
    }

    func resume() { acknowledged = nil }

    func markSeen(in model: ConversationModel, displayed: ConversationReference?) async -> ConfigurationSnapshot? {
        guard model.peer != "preview", let shown = model.snapshot,
              shown.conversation.parentConversationId == nil,
              let reference = displayed, shown.conversation.organizationReference(markingRead: true) == reference,
              acknowledged != reference else { return nil }
        acknowledged = reference
        let visitStarted = visitStarted
        let work = await ProblemStore.shared.begin()
        let origin = AppProblem.Origin.conversation(model.currentTarget)
        do {
            let receipt = try await model.client.application(model.peer, operation: .conversationWrite) { app in
                try app.organizeConversations(conversations: [reference], change: .noteDisplayed(
                    viewingMs: UInt64(max(0, visitStarted.duration(to: .now) / .milliseconds(1)))))
            }
            if let status = receipt.items.first?.status, status.managementDetail != nil {
                switch status {
                case .unknown(let failure), .rejected(let failure), .partial(_, let failure):
                    ProblemStore.shared.record(failure, source: "标为已读", context: model.problemContext, origin: origin, work: work, key: "mark-read")
                default:
                    break
                }
                return nil
            }
            ProblemStore.shared.recover(key: "mark-read", origin: origin, work: work)
            switch receipt.listing {
            case .refreshed(let snapshot): return snapshot
            case .failed(let failure):
                ProblemStore.shared.record(failure, source: "刷新会话列表", context: model.problemContext,
                                           origin: .device(model.peer), work: work, key: "configuration-list")
            case .notAttempted: break
            }
            return nil
        } catch is CancellationError {
            return nil
        } catch {
            ProblemStore.shared.record(error, source: "标为已读", context: model.problemContext, origin: origin, work: work, key: "mark-read")
            return nil
        }
    }
}
