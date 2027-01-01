import VeluneBindings

/// One write at a time per conversation. After it finishes the foreground
/// transcript offers its current evidence again.
struct DisplayedReadReceipts {
    private struct Evidence: Equatable {
        let reference: ConversationReference
        let listedActivity: Int64?
    }
    private enum Status { case writing, finished, retryOnFocus }
    private struct Attempt {
        let evidence: Evidence
        var status: Status
    }
    private var attempts: [String: Attempt] = [:]

    mutating func begin(_ reference: ConversationReference, listedActivity: Int64?, refocused: Bool) -> Bool {
        let id = reference.conversationId
        let evidence = Evidence(reference: reference, listedActivity: listedActivity)
        if let attempt = attempts[id] {
            guard attempt.status != .writing,
                  attempt.evidence != evidence || (refocused && attempt.status == .retryOnFocus) else { return false }
        }
        attempts[id] = Attempt(evidence: evidence, status: .writing)
        return true
    }

    mutating func finish(_ reference: ConversationReference, retryable: Bool) {
        attempts[reference.conversationId]?.status = retryable ? .retryOnFocus : .finished
    }

    mutating func forget(_ id: String) {
        guard attempts[id]?.status != .writing else { return }
        attempts[id] = nil
    }
}
