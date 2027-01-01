import Foundation
import VeluneBindings

// A read may overtake the background flush. Both publish the latest set
// through the same serial gate before asking the core for a snapshot.
final class ConversationObservationDelivery: @unchecked Sendable {
    private let observationStateLock = NSLock()
    private let observationSubmissionLock = NSLock()
    private var desiredObservations: [ObservedConversation] = []
    private var submittedObservations: [ObservedConversation]?
    private var observationPending = false
    private var observationsDirty = true
    private var observationFailureLogged = false

    func submit(_ conversations: [ObservedConversation], via transport: Transport) {
        let shouldSubmit = observationStateLock.withLock {
            if desiredObservations != conversations { desiredObservations = conversations; observationsDirty = true }
            guard observationsDirty, !observationPending else { return false }
            observationPending = true; return true
        }
        guard shouldSubmit else { return }
        DispatchQueue.global(qos: .utility).async { [self] in
            while true {
                do {
                    let published = try transport.withApplication("observedConversations", .reads, .conversationRead) { synchronize($0, via: transport) }
                    if !published {
                        observationStateLock.withLock { observationPending = false }
                        return
                    }
                } catch {
                    observationStateLock.withLock { observationPending = false }
                    return
                }
                let again = observationStateLock.withLock {
                    if observationsDirty { return true }
                    observationPending = false; return false
                }
                if !again { return }
            }
        }
    }
    @discardableResult
    func synchronize(_ application: VeluneApplication, via transport: Transport) -> Bool {
        observationSubmissionLock.lock(); defer { observationSubmissionLock.unlock() }
        let desired = observationStateLock.withLock { desiredObservations }
        if submittedObservations != desired {
            do {
                try application.setObservedConversations(conversations: desired)
                submittedObservations = desired
                observationFailureLogged = false
            } catch {
                observationStateLock.withLock { observationsDirty = true }
                if !observationFailureLogged {
                    observationFailureLogged = true
                    transport.logFailure(operation: "observedConversations", localCorrelation: nil, error: error)
                }
                return false
            }
        }
        observationStateLock.withLock { observationsDirty = desiredObservations != desired }
        return true
    }
}

extension Transport {
    func observeConversations(_ conversations: [ObservedConversation]) {
        observations.submit(conversations, via: self)
    }

    func snapshot(runtimeID: String, conversationID: String) throws -> SnapshotResult {
        try withApplication("snapshot", .reads, .conversationRead) {
            observations.synchronize($0, via: self)
            return try $0.snapshot(runtimeId: runtimeID, conversationId: conversationID)
        }
    }

    func snapshotUpdate(runtimeID: String, conversationID: String, since: TranscriptCursor) throws -> SnapshotUpdate {
        try withApplication("snapshotUpdate", .reads, .conversationRead) {
            observations.synchronize($0, via: self)
            return try $0.snapshotUpdate(runtimeId: runtimeID, conversationId: conversationID, since: since)
        }
    }
}
