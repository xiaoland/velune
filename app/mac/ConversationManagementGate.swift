import Foundation

final class ConversationManagementGate: @unchecked Sendable {
    private enum State { case waiting, running, cancelled }
    private let lock = NSLock()
    private var state = State.waiting

    func begin() -> Bool {
        lock.withLock {
            guard state == .waiting else { return false }
            state = .running
            return true
        }
    }

    func cancel() -> Bool {
        lock.withLock {
            guard state == .waiting else { return false }
            state = .cancelled
            return true
        }
    }
}
