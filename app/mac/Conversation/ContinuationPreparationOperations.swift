import Foundation
import VeluneBindings

struct ContinuationOrigin: Equatable, Sendable {
    let conversationID: String
    let runtimeID: String
    let contextRuntimeID: String

    @MainActor init?(_ store: ConversationStore) {
        guard let conversation = store.loadedConversationID, let runtime = store.loadedConversationRuntimeID,
              let context = store.projectionRuntimeID else { return nil }
        conversationID = conversation
        runtimeID = runtime
        contextRuntimeID = context
    }
}

struct ContinuationPlan: Sendable {
    enum Message: Sendable {
        case draft(turn: ComposedTurn, choice: TurnChoice, submissionID: String)
        case retry(queuedMessageID: String)
    }

    let origin: ContinuationOrigin
    let target: NextTurn
    let message: Message
}

struct SummarySelection: Sendable {
    let model: ModelSelection?
    let effort: String?
}

enum ContinuationRequirement: Sendable {
    case checking(String)
    case ready
    case summary(NextTurnInput, VeluneBindings.RuntimeModelCatalog, String?)
    case failed(String)
}

struct ContinuationPreparationOperations: Sendable {
    let requirements: @Sendable (ContinuationPlan, String?) throws -> ContinuationRequirement
    let queue: @Sendable (ContinuationPlan, SummarySelection) throws -> SnapshotResult?

    static func live(transport: Transport) -> Self {
        Self(requirements: { plan, requestID in
            switch try transport.handoffRequirements(for: plan, requestID: requestID) {
            case .checking(let id): return .checking(id)
            case .ready: return .ready
            case .portableSummaryRequired(let basis, let observation, let issue): return .summary(basis, observation, issue)
            case .failed(_, let detail): return .failed(detail)
            }
        }, queue: { plan, summary in
            try transport.queueHandoffSummary(for: plan, summary: summary).result
        })
    }
}
