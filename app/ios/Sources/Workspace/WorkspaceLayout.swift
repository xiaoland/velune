import Foundation

struct WorkspaceTab: Codable, Identifiable, Equatable {
    var id = UUID()
    var target: ConversationTarget
    var back: [ConversationTarget] = []
    var forward: [ConversationTarget] = []
}

struct PaneGroup: Codable, Identifiable, Equatable {
    var id = UUID()
    var tabs: [WorkspaceTab] = []
    var selected: UUID?
    var shown: WorkspaceTab? { tabs.first { $0.id == selected } ?? tabs.first }
}

enum SplitAxis: String, Codable {
    case horizontal, vertical
    var edge: PaneEdge { self == .horizontal ? .trailing : .bottom }
}

struct WorkspaceLayout: Codable, Equatable {
    static let maximumGroups = 4
    private var savedTools: ToolWindowLayout?
    var tools: ToolWindowLayout {
        get { savedTools ?? ToolWindowLayout() }
        set { savedTools = newValue }
    }
    /// In the grid's reading order once normalized.
    private(set) var groups: [PaneGroup] = [PaneGroup()]
    private(set) var grid: PaneLayout
    private(set) var focused: UUID?
    private(set) var closed: [ConversationTarget] = []
    var focusedIndex: Int { groups.firstIndex { $0.id == focused } ?? 0 }
    var focusedGroup: PaneGroup { groups[focusedIndex] }
    var focusedTab: WorkspaceTab? { focusedGroup.shown }
    var isSplit: Bool { groups.count > 1 }
    var axis: SplitAxis {
        if case .split(let split) = grid, split.axis == .vertical { return .vertical }
        return .horizontal
    }

    init() { grid = .pane(groups[0].id) }
    init(showing target: ConversationTarget) { self.init(tab: WorkspaceTab(target: target)) }
    init(tab: WorkspaceTab) {
        groups = [PaneGroup(tabs: [tab], selected: tab.id)]
        grid = .pane(groups[0].id)
    }

    private enum CodingKeys: String, CodingKey { case groups, grid, axis, focused, closed, tools }

    init(from decoder: Decoder) throws {
        let values = try decoder.container(keyedBy: CodingKeys.self)
        savedTools = try values.decodeIfPresent(ToolWindowLayout.self, forKey: .tools)
        if let savedTools, !savedTools.valid {
            throw DecodingError.dataCorruptedError(forKey: .tools, in: values, debugDescription: "无效的停靠区布局")
        }
        groups = try values.decodeIfPresent([PaneGroup].self, forKey: .groups) ?? [PaneGroup()]
        focused = try values.decodeIfPresent(UUID.self, forKey: .focused)
        closed = try values.decodeIfPresent([ConversationTarget].self, forKey: .closed) ?? []
        if let grid = try values.decodeIfPresent(PaneLayout.self, forKey: .grid) {
            self.grid = grid
        } else {
            let axis = try values.decodeIfPresent(SplitAxis.self, forKey: .axis) ?? .horizontal
            grid = groups.count == 1 ? .pane(groups[0].id)
                : .split(PaneSplit(axis: axis == .vertical ? .vertical : .horizontal, children: groups.map { .pane($0.id) },
                                   fractions: Array(repeating: 1 / Double(groups.count), count: groups.count)))
        }
    }

    func encode(to encoder: Encoder) throws {
        var values = encoder.container(keyedBy: CodingKeys.self)
        try values.encodeIfPresent(savedTools, forKey: .tools)
        try values.encode(groups, forKey: .groups)
        try values.encode(grid, forKey: .grid)
        try values.encode(axis, forKey: .axis)
        try values.encodeIfPresent(focused, forKey: .focused)
        try values.encode(closed, forKey: .closed)
    }

    mutating func normalize() {
        if groups.isEmpty { groups = [PaneGroup()] }
        let ids = Set(groups.map(\.id))
        var grid = self.grid
        for id in Set(grid.paneIDs) where !ids.contains(id) { grid = grid.removing(id) ?? .pane(groups[0].id) }
        for group in groups where !grid.paneIDs.contains(group.id) {
            grid = grid.inserting(group.id, beside: grid.paneIDs.last!, edge: .trailing)
        }
        self.grid = grid.normalized()
        let order = self.grid.paneIDs
        groups.sort { order.firstIndex(of: $0.id)! < order.firstIndex(of: $1.id)! }
        for index in groups.indices where !groups[index].tabs.contains(where: { $0.id == groups[index].selected }) {
            groups[index].selected = groups[index].tabs.first?.id
        }
        if !groups.contains(where: { $0.id == focused }) { focused = groups[0].id }
        if closed.count > 30 { closed.removeFirst(closed.count - 30) }
    }

    private mutating func addGroup(_ tab: WorkspaceTab?, beside group: UUID, edge: PaneEdge) {
        var added = PaneGroup()
        if let tab { added.tabs = [tab]; added.selected = tab.id }
        grid = grid.inserting(added.id, beside: group, edge: edge)
        groups.append(added)
        focused = added.id
    }

    private mutating func removeGroup(_ id: UUID) {
        guard groups.count > 1, let index = groups.firstIndex(where: { $0.id == id }) else { return }
        groups.remove(at: index)
        grid = grid.removing(id) ?? .pane(groups[0].id)
        if focused == id { focused = groups[max(0, index - 1)].id }
    }

    private func locate(_ target: ConversationTarget) -> (group: Int, tab: Int)? {
        for (g, group) in groups.enumerated() {
            if let t = group.tabs.firstIndex(where: { $0.target == target }) { return (g, t) }
        }
        return nil
    }
    private func locate(tab id: UUID) -> (group: Int, tab: Int)? {
        for (g, group) in groups.enumerated() {
            if let t = group.tabs.firstIndex(where: { $0.id == id }) { return (g, t) }
        }
        return nil
    }

    var targets: [ConversationTarget] {
        groups.flatMap { $0.tabs.flatMap { [$0.target] + $0.back + $0.forward } } + closed
    }

    mutating func assign(peer: String) {
        func stamp(_ value: ConversationTarget) -> ConversationTarget {
            var value = value
            if value.peer.isEmpty { value.peer = peer }
            return value
        }
        for g in groups.indices {
            for t in groups[g].tabs.indices {
                groups[g].tabs[t].target = stamp(groups[g].tabs[t].target)
                groups[g].tabs[t].back = groups[g].tabs[t].back.map(stamp)
                groups[g].tabs[t].forward = groups[g].tabs[t].forward.map(stamp)
            }
        }
        closed = closed.map(stamp)
    }

    mutating func prependClosedTabs(from layout: WorkspaceLayout) {
        closed.insert(contentsOf: layout.groups.flatMap { $0.tabs.map(\.target) }, at: 0)
    }

    mutating func replaceTargets(_ old: ConversationTarget, with new: ConversationTarget) {
        func swap(_ value: ConversationTarget) -> ConversationTarget { value == old ? new : value }
        for g in groups.indices {
            for t in groups[g].tabs.indices {
                groups[g].tabs[t].target = swap(groups[g].tabs[t].target)
                groups[g].tabs[t].back = groups[g].tabs[t].back.map(swap)
                groups[g].tabs[t].forward = groups[g].tabs[t].forward.map(swap)
            }
        }
        closed = closed.map(swap)
    }
}

enum OpenPlacement: Equatable { case current, newTab, split(SplitAxis) }

extension WorkspaceLayout {

    mutating func open(_ target: ConversationTarget, _ placement: OpenPlacement = .current) {
        if let found = locate(target) {
            let tabID = groups[found.group].tabs[found.tab].id
            if case .split(let axis) = placement {
                drop(tab: tabID, on: groups[found.group].id, zone: .edge(axis.edge))
            } else {
                select(tab: tabID)
            }
            return
        }
        let g = focusedIndex
        switch placement {
        case .current:
            if let t = groups[g].tabs.firstIndex(where: { $0.id == groups[g].shown?.id }) {
                var tab = groups[g].tabs[t]
                tab.back.append(tab.target); tab.forward.removeAll(); tab.target = target
                groups[g].tabs[t] = tab
            } else { Self.insert(target, into: &groups[g]) }
        case .newTab:
            Self.insert(target, into: &groups[g])
        case .split(let axis):
            if groups.count >= Self.maximumGroups {
                let neighbour = g + 1 < groups.count ? g + 1 : g - 1
                Self.insert(target, into: &groups[neighbour]); focused = groups[neighbour].id
            } else {
                addGroup(WorkspaceTab(target: target), beside: groups[g].id, edge: axis.edge)
            }
        }
    }

    mutating func retarget(tab id: UUID, to target: ConversationTarget) {
        guard let found = locate(tab: id) else { return }
        groups[found.group].tabs[found.tab].target = target
    }

    private static func insert(_ target: ConversationTarget, into group: inout PaneGroup) {
        let tab = WorkspaceTab(target: target)
        let at = group.tabs.firstIndex { $0.id == group.shown?.id }.map { $0 + 1 } ?? group.tabs.count
        group.tabs.insert(tab, at: at); group.selected = tab.id
    }

    mutating func split(_ axis: SplitAxis) {
        guard groups.count < Self.maximumGroups else { return }
        addGroup(nil, beside: groups[focusedIndex].id, edge: axis.edge)
    }

    mutating func moveToSplit(_ tabID: UUID, axis: SplitAxis) {
        guard let found = locate(tab: tabID) else { return }
        drop(tab: tabID, on: groups[found.group].id, zone: .edge(axis.edge))
    }

    func canSplit(tab tabID: UUID?, beside group: UUID) -> Bool {
        let source = tabID.flatMap { locate(tab: $0) }
        let leaves = source.map { groups[$0.group].tabs.count == 1 } ?? false
        if let source, leaves, groups[source.group].id == group { return false }
        return groups.count < Self.maximumGroups || leaves
    }

    mutating func drop(tab tabID: UUID, on group: UUID, zone: PaneDropZone, at index: Int? = nil) {
        guard let found = locate(tab: tabID), groups.contains(where: { $0.id == group }) else { return }
        guard case .edge(let edge) = zone, canSplit(tab: tabID, beside: group) else {
            if case .edge = zone, groups[found.group].id == group {
                return select(tab: tabID)
            }
            return moveTab(tabID, toGroup: group, at: index)
        }
        let source = groups[found.group].id
        let tab = groups[found.group].tabs.remove(at: found.tab)
        if groups[found.group].tabs.isEmpty && source != group { removeGroup(source) }
        addGroup(tab, beside: group, edge: edge)
    }

    mutating func drop(_ target: ConversationTarget, on group: UUID, zone: PaneDropZone) {
        if let found = locate(target) {
            drop(tab: groups[found.group].tabs[found.tab].id, on: group, zone: zone)
            return
        }
        guard let index = groups.firstIndex(where: { $0.id == group }) else { return }
        if case .edge(let edge) = zone, canSplit(tab: nil, beside: group) {
            addGroup(WorkspaceTab(target: target), beside: group, edge: edge)
            return
        }
        Self.insert(target, into: &groups[index])
        focused = group
    }

    mutating func resize(at path: [Int], fractions: [Double]) {
        grid = grid.resizing(at: path, fractions: fractions)
    }

    private mutating func moveTab(_ tabID: UUID, toGroup groupID: UUID, at index: Int?) {
        guard let found = locate(tab: tabID), let destination = groups.firstIndex(where: { $0.id == groupID }) else { return }
        let tab = groups[found.group].tabs.remove(at: found.tab)
        var at = min(index ?? groups[destination].tabs.count, groups[destination].tabs.count)
        if found.group == destination, let index, found.tab < index { at = max(0, at - 1) }
        groups[destination].tabs.insert(tab, at: at)
        groups[destination].selected = tab.id; focused = groupID
        if groups[found.group].tabs.isEmpty { removeGroup(groups[found.group].id) }
    }


    mutating func select(tab id: UUID) {
        guard let found = locate(tab: id) else { return }
        groups[found.group].selected = id; focused = groups[found.group].id
    }
    mutating func focus(group id: UUID) { focused = id }

    mutating func close(tab id: UUID) { remove(tab: id, rememberClosed: true) }
    mutating func detach(tab id: UUID) { remove(tab: id, rememberClosed: false) }

    private mutating func remove(tab id: UUID, rememberClosed: Bool) {
        guard let found = locate(tab: id) else { return }
        let removed = groups[found.group].tabs.remove(at: found.tab)
        if rememberClosed { closed.append(removed.target) }
        let tabs = groups[found.group].tabs
        if groups[found.group].selected == id {
            groups[found.group].selected = tabs.isEmpty ? nil : tabs[min(found.tab, tabs.count - 1)].id
        }
        if tabs.isEmpty { removeGroup(groups[found.group].id) }
    }
    mutating func closeOtherTabs(_ id: UUID) {
        guard let found = locate(tab: id) else { return }
        closed += groups[found.group].tabs.filter { $0.id != id }.map(\.target)
        groups[found.group].tabs.removeAll { $0.id != id }
        groups[found.group].selected = id
    }
    mutating func closeGroup(_ id: UUID) {
        guard let index = groups.firstIndex(where: { $0.id == id }) else { return }
        closed += groups[index].tabs.map(\.target)
        if groups.count == 1 { groups[index].tabs.removeAll() } else { removeGroup(id) }
    }
    var canReopenClosedTab: Bool { !closed.isEmpty }
    mutating func reopenClosedTab() {
        guard let target = closed.last else { return }
        closed.removeLast()
        open(target, .newTab)
    }
    mutating func selectTab(at position: Int) {
        let tabs = focusedGroup.tabs
        guard !tabs.isEmpty else { return }
        let index = position >= 9 ? tabs.count - 1 : position - 1
        guard tabs.indices.contains(index) else { return }
        select(tab: tabs[index].id)
    }
    mutating func selectNeighbourTab(forward: Bool) {
        let tabs = focusedGroup.tabs
        guard tabs.count > 1, let current = tabs.firstIndex(where: { $0.id == focusedTab?.id }) else { return }
        select(tab: tabs[(current + (forward ? 1 : tabs.count - 1)) % tabs.count].id)
    }
    mutating func focusNeighbourGroup(forward: Bool) {
        guard groups.count > 1 else { return }
        focus(group: groups[(focusedIndex + (forward ? 1 : groups.count - 1)) % groups.count].id)
    }

    var canGoBack: Bool { focusedTab?.back.isEmpty == false }
    var canGoForward: Bool { focusedTab?.forward.isEmpty == false }
    mutating func back() { travel(forward: false) }
    mutating func forward() { travel(forward: true) }
    private mutating func travel(forward: Bool) {
        let g = focusedIndex
        guard let t = groups[g].tabs.firstIndex(where: { $0.id == groups[g].shown?.id }) else { return }
        var tab = groups[g].tabs[t]
        if forward {
            guard let next = tab.forward.popLast() else { return }
            tab.back.append(tab.target); tab.target = next
        } else {
            guard let previous = tab.back.popLast() else { return }
            tab.forward.append(tab.target); tab.target = previous
        }
        groups[g].tabs[t] = tab
    }
}
