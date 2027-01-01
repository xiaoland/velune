@MainActor
final class ConversationIntentQueue {
    private var tail: Task<Void, Never>?

    @discardableResult
    func submit(_ operation: @escaping @MainActor () async -> Void) -> Task<Void, Never> {
        let previous = tail
        let next = Task {
            await previous?.value
            await operation()
        }
        tail = next
        return next
    }
}
