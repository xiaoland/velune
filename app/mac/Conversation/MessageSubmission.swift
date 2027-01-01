import Foundation
import VeluneBindings

/// A captured draft and the execution choices that belong to that draft.
struct MessageSubmission {
    let text: String
    var attachments: [String] = []
    var next: NextTurn?
    var choice: TurnChoice?
    var ignoreDailyLimit = false

    enum Route {
        case send(input: ComposerModel? = nil)
        case queue
        case steer
    }

    /// Declined requests do not consume the draft or call completion.
    /// Started requests complete once, even after navigating away or closing the tab.
    enum Admission { case declined, started }

    enum Outcome {
        case accepted(conversationID: String, receipt: SubmissionReceipt?)
        /// The first turn can create a conversation before dispatch is confirmed.
        case interrupted(createdConversationID: String?, reason: Interruption)
    }

    enum Interruption {
        case rejected(Error)
        /// Preserve the input. Never automatically retry an indeterminate dispatch.
        case deliveryUnknown(Error)
        case cancelled

        var error: Error {
            switch self {
            case .rejected(let error), .deliveryUnknown(let error): error
            case .cancelled: TransportError.submissionCancelled
            }
        }
    }
}

extension MessageSubmission.Outcome {
    static func resolve(_ result: Result<SnapshotResult, Error>, conversationID: String,
                        createdID: String? = nil, queueObserved: Bool = false) -> Self {
        let destination = createdID ?? conversationID
        switch result {
        case .success(let value):
            return .received(value, conversationID: destination, createdID: createdID)
        case .failure(let error):
            return .failed(error, conversationID: destination, createdID: createdID, queueObserved: queueObserved)
        }
    }

    /// A successful transport response may contain an unsuccessful continuation.
    private static func received(_ result: SnapshotResult, conversationID: String, createdID: String?) -> Self {
        var receipt = result.submissionReceipt
        if let continuation = result.continuation {
            if let failure = continuationInputFailure(receipt: continuation) {
                let error = TransportError.observation(failure)
                let reason: MessageSubmission.Interruption
                switch continuation.dispatch {
                case .unknown, .awaitingReceipt: reason = .deliveryUnknown(error)
                default: reason = .rejected(error)
                }
                return .interrupted(createdConversationID: createdID, reason: reason)
            }
            if case .queued(let id) = continuation.dispatch { receipt = .queued(queueId: id) }
        }
        return .accepted(conversationID: conversationID, receipt: receipt)
    }

    /// Queue observation and the core's acceptance marker survive a failed refresh.
    private static func failed(_ error: Error, conversationID: String, createdID: String?, queueObserved: Bool) -> Self {
        let problem = AppProblem.failure(error)
        if queueObserved || problem.code == "message_delivery_accepted" {
            return .accepted(conversationID: conversationID, receipt: nil)
        }
        let reason: MessageSubmission.Interruption
        if (error as? TransportError)?.isSubmissionCancelled == true { reason = .cancelled }
        else if problem.failureClass == .outcomeUnknown || problem.code == "runtime_operation_indeterminate" {
            reason = .deliveryUnknown(error)
        } else { reason = .rejected(error) }
        return .interrupted(createdConversationID: createdID, reason: reason)
    }
}
