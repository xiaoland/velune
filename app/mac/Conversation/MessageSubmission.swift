import Foundation
import VeluneBindings

/// A captured draft and the execution choices that belong to that draft.
struct MessageSubmission {
    let text: String
    var attachments: [String] = []
    var next: NextTurn?
    var choice: TurnChoice?
    var ignoreDailyLimit = false
    /// Runs after the core restores an unsent input. Return true when the failure is handled.
    var onNotSent: ((Error) -> Bool)?
    /// Runs when a failed call turns out to have been accepted.
    var onAccepted: (() -> Void)?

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
        case receiptPending
        case cancelled

        var error: Error {
            switch self {
            case .rejected(let error), .deliveryUnknown(let error): error
            case .receiptPending: TransportError.rejected(L10n.text("发送结果待核对；不会自动重发。"))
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
        switch submissionOutcome(result: result) {
        case .sent(let accepted):
            return .accepted(conversationID: conversationID, receipt: accepted.submissionReceipt)
        case .accepted:
            return .accepted(conversationID: conversationID, receipt: nil)
        case .notSent(let failure, _):
            return .interrupted(createdConversationID: createdID, reason: .rejected(TransportError.observation(failure)))
        case .unknown(let failure, _):
            return .interrupted(createdConversationID: createdID, reason: .deliveryUnknown(TransportError.observation(failure)))
        }
    }

    /// Queue observation is evidence of acceptance even if the write reply was lost.
    private static func failed(_ error: Error, conversationID: String, createdID: String?, queueObserved: Bool) -> Self {
        if queueObserved { return .accepted(conversationID: conversationID, receipt: nil) }
        if (error as? TransportError)?.isSubmissionCancelled == true {
            return .interrupted(createdConversationID: createdID, reason: .cancelled)
        }
        let problem = AppProblem.failure(error)
        switch submissionFailureOutcome(code: problem.code ?? "", failureClass: problem.failureClass ?? .defect, message: problem.detail) {
        case .sent, .accepted:
            return .accepted(conversationID: conversationID, receipt: nil)
        case .notSent:
            return .interrupted(createdConversationID: createdID, reason: .rejected(error))
        case .unknown:
            return .interrupted(createdConversationID: createdID, reason: .deliveryUnknown(error))
        }
    }
}
