import Foundation
import VeluneBindings

/// One uninterrupted stay on a conversation. The host decides whether it may mark the
/// conversation read; the client only reports how long the stay has lasted.
struct ConversationVisit: Equatable {
    private let id = UUID()
    private let started = ContinuousClock.now
    var milliseconds: UInt64 { UInt64(max(0, started.duration(to: .now) / .milliseconds(1))) }
}

/// One write at a time per conversation. After it finishes the foreground
/// transcript offers its current evidence again.
struct DisplayedReadReceipts {
    private struct Evidence: Equatable {
        let reference: ConversationReference
        let visit: ConversationVisit
    }
    private enum Status { case writing, finished }
    private struct Attempt {
        let evidence: Evidence
        var status: Status
    }
    private var attempts: [String: Attempt] = [:]

    mutating func begin(_ reference: ConversationReference, visit: ConversationVisit) -> Bool {
        let id = reference.conversationId
        let evidence = Evidence(reference: reference, visit: visit)
        if let attempt = attempts[id] {
            guard attempt.status != .writing,
                  attempt.evidence != evidence else { return false }
        }
        attempts[id] = Attempt(evidence: evidence, status: .writing)
        return true
    }

    mutating func finish(_ reference: ConversationReference) {
        attempts[reference.conversationId]?.status = .finished
    }

    mutating func forget(_ id: String) {
        guard attempts[id]?.status != .writing else { return }
        attempts[id] = nil
    }
}
