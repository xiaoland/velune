/// A pending or failed read must leave the navigation history untouched.
struct ConversationNavigation {
    enum Move { case new, back, forward }

    private static let limit = 50
    private var previous: [String] = []
    private var next: [String] = []

    var back: String? { previous.last }
    var forward: String? { next.last }

    mutating func record(departure id: String, move: Move) {
        switch move {
        case .new:
            previous.append(id)
            next.removeAll()
        case .back:
            _ = previous.popLast()
            next.append(id)
        case .forward:
            _ = next.popLast()
            previous.append(id)
        }
        if previous.count > Self.limit { previous.removeFirst(previous.count - Self.limit) }
    }
}
