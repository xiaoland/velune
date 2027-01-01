import Foundation
import VeluneBindings

extension Transport {
    func handoffRequirements(for plan: ContinuationPlan, requestID: String?) throws -> HandoffRequirements {
        try withApplication("handoffRequirements", .preparesContinuation, .conversationRead) {
            try $0.readHandoffRequirements(sourceRuntimeId: plan.origin.runtimeID, conversationId: plan.origin.conversationID,
                                           targetRuntimeId: plan.target.runtimeId, requestId: requestID)
        }
    }

    func queueHandoffSummary(for plan: ContinuationPlan, summary: SummarySelection) throws -> QueuedHandoffSummaryStart {
        let origin = plan.origin
        switch plan.message {
        case .draft(let turn, _, let submissionID):
            return try withApplication("queueHandoffSummary", .preparesContinuation, .send) { application in
                let request = BindingQueuedHandoffSummary(
                    sourceRuntimeId: origin.runtimeID, conversationId: origin.conversationID,
                    targetRuntimeId: plan.target.runtimeId, selection: plan.target.model,
                    turn: try deliver(turn, using: application), summaryModel: summary.model, effort: summary.effort
                )
                return try application.queueHandoffSummary(request: request, submissionId: submissionID)
            }
        case .retry(let queuedMessageID):
            return try withApplication("retryQueuedHandoffSummary", .preparesContinuation, .send) {
                try $0.retryQueuedHandoffSummary(sourceRuntimeId: origin.runtimeID, conversationId: origin.conversationID,
                                                queuedMessageId: queuedMessageID, summaryModel: summary.model, effort: summary.effort)
            }
        }
    }

    func cancelHandoffSummary(workID: String) throws -> HandoffSummaryStatus {
        try withApplication("cancelHandoffSummary", .preparesContinuation, .cancel) { try $0.cancelHandoffSummary(workId: workID) }
    }
}
