import SwiftUI

/// A group the sidebar shows. Grouped by project, agent or nothing, it is one
/// device's group with its rows in fork order; grouped by status, it holds
/// every shown device's group of that status, as the Mac's merged list does.
struct ListSection: Identifiable {
    let id: String
    let key: ConversationGroupKey
    /// The device groups it shows: one, or one per device under status grouping.
    let sources: [DeviceSection]
    let rows: [ListRow]
    let title: String
    /// Source device and, for namesakes, the project's actual location.
    let deviceLabel: String?
    let collapsed: Bool
    var browser: ConversationBrowserModel { sources[0].browser }
    var merged: Bool { key.isStatus }
    var total: UInt32 { sources.reduce(0) { $0 + $1.group.total } }
    var loaded: UInt32 { sources.reduce(0) { $0 + $1.group.loaded } }
    /// The devices that hold more of it than they have sent.
    var unloaded: [DeviceSection] { sources.filter { $0.group.loaded < $0.group.total } }
}

struct ListRow: Identifiable {
    let row: DeviceRow
    let id: SidebarRowID
    var fork: ForkNode?
    // The temporary leaf participates in folding but never in conversation management.
    var sideFork: ForkNode?
    /// Under status grouping: the project or agent, and the device among several.
    var subtitle: String?
}

/// A row's place in its group's fork tree, as the Mac's list draws it.
struct ForkNode: Equatable {
    static let maxDepth = 3
    let depth: Int
    /// For each ancestor column, whether its stem continues past this row.
    let ancestorContinuations: [Bool]
    let continuesBelow: Bool
    let hasChildren: Bool
    let expanded: Bool
    /// Open because a branch waits, runs or is unread, or a search is shown; it cannot be folded then.
    let autoExpanded: Bool
    let hiddenDescendants: Int
    let collapseKey: String
}

extension ConversationGroupKey {
    var isStatus: Bool { if case .status = self { return true }; return false }
}

/// Orders one group's rows as a fork forest: each fork under the conversation
/// it came from, when that one is in the same group.
@MainActor func forkOrder(_ rows: [DeviceRow], group: ConversationGroupKey, collapsed: Set<String>, searching: Bool,
               urgent: (DeviceRow) -> Bool) -> [ListRow] {
    let index = Dictionary(rows.enumerated().map { ($0.element.listed.conversation.id, $0.offset) }, uniquingKeysWith: { first, _ in first })
    var parents: [Int?] = rows.map { row in
        guard let parent = row.listed.conversation.forkParentId, parent != row.listed.conversation.id else { return nil }
        return index[parent]
    }
    breakCycles(&parents)
    var roots: [Int] = []
    var children = [[Int]](repeating: [], count: rows.count)
    for i in rows.indices {
        if let parent = parents[i] { children[parent].append(i) } else { roots.append(i) }
    }
    // The whole forest first, so a folded branch still counts its rows and keeps open for urgent ones.
    var stack = roots, order: [Int] = []
    while let i = stack.popLast() { order.append(i); stack.append(contentsOf: children[i]) }
    let sides = rows.map { $0.browser.sideChats[$0.listed.conversation.id] }
    var counts = sides.map { $0 == nil ? 0 : 1 }
    var urgentBelow = sides.map { $0?.unread == true }
    for i in order.reversed() {
        guard let parent = parents[i] else { continue }
        counts[parent] += 1 + counts[i]
        urgentBelow[parent] = urgentBelow[parent] || urgentBelow[i] || urgent(rows[i])
    }
    typealias Position = (index: Int, depth: Int, continuations: [Bool], last: Bool, carried: Bool)
    var pending: [Position] = roots.reversed().map { ($0, 0, [], $0 == roots.last, false) }
    var result: [ListRow] = []
    while let (i, depth, continuations, last, carried) = pending.popLast() {
        let key = rows[i].peer + "‖" + rows[i].listed.conversation.id
        let hasChildren = counts[i] > 0
        let auto = hasChildren && (searching || urgentBelow[i])
        let expanded = hasChildren && (auto || !collapsed.contains(key))
        let id = SidebarRowID(peer: rows[i].peer, group: group, conversation: rows[i].listed.conversation.id)
        let node = ForkNode(depth: depth, ancestorContinuations: continuations,
                            continuesBelow: !last || carried || (expanded && depth == ForkNode.maxDepth),
                            hasChildren: hasChildren, expanded: expanded, autoExpanded: auto,
                            hiddenDescendants: expanded ? 0 : counts[i], collapseKey: key)
        result.append(ListRow(row: rows[i], id: id, fork: node))
        guard expanded else { continue }
        var next = continuations
        if depth > 0 && depth < ForkNode.maxDepth { next.append(!last) }
        let siblings = children[i]
        // Rows deeper than the last column share it and keep its stem.
        let carry = depth == ForkNode.maxDepth && (!last || carried)
        let childDepth = min(depth + 1, ForkNode.maxDepth)
        if let side = sides[i] {
            result[result.count - 1].sideFork = ForkNode(
                depth: childDepth, ancestorContinuations: next, continuesBelow: !siblings.isEmpty || carry,
                hasChildren: false, expanded: false, autoExpanded: false, hiddenDescendants: 0,
                collapseKey: rows[i].peer + "‖" + side.sideChatId)
        }
        pending.append(contentsOf: siblings.reversed().map { ($0, childDepth, next, $0 == siblings.last, carry) })
    }
    return result
}

private func breakCycles(_ parents: inout [Int?]) {
    enum Visit { case unseen, visiting, done }
    var visits = [Visit](repeating: .unseen, count: parents.count)
    for start in parents.indices where visits[start] == .unseen {
        var path: [Int] = [], current: Int? = start
        while let i = current, visits[i] == .unseen { visits[i] = .visiting; path.append(i); current = parents[i] }
        if let current, visits[current] == .visiting { parents[current] = nil }
        for i in path { visits[i] = .done }
    }
}

/// The stems and elbow that tie a fork to the conversation it came from.
struct ForkConnectors: View {
    let node: ForkNode
    static let step: CGFloat = 12
    static func indent(_ depth: Int) -> CGFloat { CGFloat(depth) * step }

    static func path(_ node: ForkNode, height: CGFloat, step: CGFloat) -> CGPath {
        let path = CGMutablePath()
        let center = (height / 2).rounded(.down) + 0.5
        for (level, continues) in node.ancestorContinuations.enumerated() where continues {
            let x = CGFloat(level) * step + 5.5
            path.move(to: CGPoint(x: x, y: 0))
            path.addLine(to: CGPoint(x: x, y: height))
        }
        let x = CGFloat(node.depth - 1) * step + 5.5
        path.move(to: CGPoint(x: x, y: 0))
        path.addLine(to: CGPoint(x: x, y: node.continuesBelow ? height : center))
        path.move(to: CGPoint(x: x, y: center))
        path.addLine(to: CGPoint(x: CGFloat(node.depth) * step - 3, y: center))
        return path
    }

    var body: some View {
        GeometryReader { geometry in
            Path(Self.path(node, height: geometry.size.height + 16, step: Self.step))
                .stroke(Color(.separator), lineWidth: 1)
                .offset(y: -8)
        }
        .frame(width: Self.indent(node.depth))
    }
}

/// What a group holds that the user should notice, shown on its folded header.
enum GroupSignal: CaseIterable, Hashable {
    case waiting, running, failed, unread
    func description(_ count: Int) -> String {
        switch self {
        case .waiting: L10n.text("{value} 个会话等待你处理", count)
        case .running: L10n.text("{value} 个正在运行", count)
        case .failed: L10n.text("{value} 个未读的失败会话", count)
        case .unread: L10n.text("{value} 个未读", count)
        }
    }
    var label: String {
        switch self {
        case .waiting: L10n.text("有会话等待你处理")
        case .running: L10n.text("有会话正在运行")
        case .failed: L10n.text("有未读的失败会话")
        case .unread: L10n.text("有未读会话")
        }
    }
    @ViewBuilder var icon: some View {
        switch self {
        case .waiting: Image(systemName: "hand.raised.fill").foregroundStyle(.orange).imageScale(.small)
        case .running: ProgressView().controlSize(.mini)
        case .failed: Image(systemName: "exclamationmark.circle.fill").foregroundStyle(.red).imageScale(.small)
        case .unread: Circle().fill(.tint).frame(width: 6, height: 6)
        }
    }
}

struct GroupSummary: Equatable {
    var counts: [GroupSignal: Int] = [:]
    var loadedOnly: Int?

    var present: [GroupSignal] { GroupSignal.allCases.filter { counts[$0, default: 0] > 0 } }
    var scope: String? {
        guard let loadedOnly else { return nil }
        return loadedOnly == 0 ? L10n.text("未加载会话，状态未知") : L10n.text("状态仅统计已加载的 {value} 个会话", loadedOnly)
    }
}

@MainActor extension ListSection {
    var signals: Set<GroupSignal> { Set(summary.present) }

    var summary: GroupSummary {
        guard collapsed, !key.isStatus, browser.preferences?.grouping != .status else { return GroupSummary() }
        // Non-status groups belong to one device. Its counts cover even pages
        // that were never sent, including a collapsed group with zero rows.
        if let signals = sources[0].group.signals {
            return GroupSummary(counts: [.waiting: Int(signals.waiting), .running: Int(signals.running),
                                         .failed: Int(signals.failed), .unread: Int(signals.unread)])
        }
        // Older peers: count before local fork folding, using the same
        // per-conversation priority as the execution device.
        let loaded = sources[0].projectedRows
        var result = GroupSummary(loadedOnly: loaded.count)
        for listed in loaded {
            let activity = browser.activity(listed.conversation.id)
            if activity.waiting { result.counts[.waiting, default: 0] += 1 }
            else if activity.running { result.counts[.running, default: 0] += 1 }
            else if listed.status == .unread { result.counts[listed.failed ? .failed : .unread, default: 0] += 1 }
        }
        return result
    }
}

extension ConversationGroupKey {
    /// A stable text for the group, part of the sidebar's section identity.
    var sidebarID: String {
        switch self {
        case .all: "all"
        case .pinned: "pinned"
        case .project(let path): path.map { "project:" + $0 } ?? "project-none"
        case .runtime(let id): "runtime:" + id
        case .status(let status): "status:\(status)"
        }
    }
}

struct SidebarRowID: Hashable {
    let peer: String
    let group: ConversationGroupKey
    let conversation: String
}
