import VeluneBindings

struct ConversationForkTree {
    static let maxVisualDepth = 3

    struct Node: Identifiable, Equatable {
        let conversation: Conversation
        let activity: ConversationListActivity
        let collapseKey: String
        let depth: Int
        let ancestorContinuations: [Bool]
        let isLastSibling: Bool
        let continuesBelow: Bool
        let hasChildren: Bool
        let isExpanded: Bool
        let isAutoExpanded: Bool
        let hiddenDescendantCount: Int
        // A temporary leaf keeps its owning conversation, but has a separate list identity.
        var sideChat: SideChatActivity?
        var id: String { sideChat?.sideChatId ?? conversation.id }
        var allowsCollapse: Bool { hasChildren && !isAutoExpanded }
    }

    let nodes: [Node]
    var hasTreeStructure: Bool { nodes.contains { $0.depth > 0 } }

    init(conversations: [Conversation], deviceID: String, collapsed: Set<String>, searchActive: Bool,
         sideChats: [String: SideChatActivity] = [:], activity: (String) -> ConversationListActivity) {
        let indices = Dictionary(conversations.enumerated().map { ($0.element.id, $0.offset) },
                                 uniquingKeysWith: { first, _ in first })
        var parents: [Int?] = conversations.map { conversation in
            guard let parent = conversation.forkParentID, parent != conversation.id else { return nil }
            return indices[parent]
        }
        Self.breakCycles(in: &parents)

        var roots: [Int] = []
        var children = [[Int]](repeating: [], count: conversations.count)
        for index in conversations.indices {
            if let parent = parents[index] { children[parent].append(index) }
            else { roots.append(index) }
        }

        var remaining = roots
        var order: [Int] = []
        while let index = remaining.popLast() {
            order.append(index)
            remaining.append(contentsOf: children[index])
        }
        let activities = conversations.map { activity($0.id) }
        var counts = conversations.map { sideChats[$0.id] == nil ? 0 : 1 }
        var urgentDescendants = conversations.map { sideChats[$0.id]?.unread == true }
        for index in order.reversed() {
            guard let parent = parents[index] else { continue }
            counts[parent] += 1 + counts[index]
            let activity = activities[index]
            urgentDescendants[parent] = urgentDescendants[parent] || urgentDescendants[index] ||
                activity.waiting || activity.running || conversations[index].unread
        }

        typealias Position = (index: Int, depth: Int, continuations: [Bool], last: Bool, sharedColumnContinues: Bool)
        var pending: [Position] = roots.reversed().map { ($0, 0, [], $0 == roots.last, false) }
        var rows: [Node] = []
        while let (index, depth, continuations, last, sharedColumnContinues) = pending.popLast() {
            let key = deviceID + "‖" + conversations[index].id
            let hasChildren = counts[index] > 0
            let autoExpanded = hasChildren && (searchActive || urgentDescendants[index])
            let expanded = hasChildren && (autoExpanded || !collapsed.contains(key))
            // Beyond the indentation limit, children continue in their parent's visible column.
            let sharedChild = expanded && depth == Self.maxVisualDepth
            rows.append(Node(conversation: conversations[index], activity: activities[index], collapseKey: key,
                             depth: depth, ancestorContinuations: continuations, isLastSibling: last,
                             continuesBelow: !last || sharedColumnContinues || sharedChild,
                             hasChildren: hasChildren, isExpanded: expanded, isAutoExpanded: autoExpanded,
                             hiddenDescendantCount: expanded ? 0 : counts[index]))
            guard expanded else { continue }
            var nextContinuations = continuations
            if depth > 0 && depth < Self.maxVisualDepth { nextContinuations.append(!last) }
            let nextDepth = min(depth + 1, Self.maxVisualDepth)
            let siblings = children[index]
            let carryStem = depth == Self.maxVisualDepth && (!last || sharedColumnContinues)
            if let side = sideChats[conversations[index].id] {
                rows.append(Node(conversation: conversations[index], activity: .init(), collapseKey: deviceID + "‖" + side.sideChatId,
                                 depth: nextDepth, ancestorContinuations: nextContinuations, isLastSibling: siblings.isEmpty,
                                 continuesBelow: !siblings.isEmpty || carryStem, hasChildren: false, isExpanded: false,
                                 isAutoExpanded: false, hiddenDescendantCount: 0, sideChat: side))
            }
            pending.append(contentsOf: siblings.reversed().map { ($0, nextDepth, nextContinuations, $0 == siblings.last, carryStem) })
        }
        nodes = rows
    }

    private static func breakCycles(in parents: inout [Int?]) {
        enum Visit { case unseen, visiting, finished }
        var visits = [Visit](repeating: .unseen, count: parents.count)
        for start in parents.indices where visits[start] == .unseen {
            var path: [Int] = []
            var current: Int? = start
            while let index = current, visits[index] == .unseen {
                visits[index] = .visiting
                path.append(index)
                current = parents[index]
            }
            if let current, visits[current] == .visiting { parents[current] = nil }
            for index in path { visits[index] = .finished }
        }
    }
}
