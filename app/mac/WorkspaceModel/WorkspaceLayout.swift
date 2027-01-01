import Foundation


public struct TabGroup: Codable, Equatable, Sendable {
    public private(set) var tabs: [UUID]
    public private(set) var selected: UUID
    public private(set) var history: [UUID]

    private enum CodingKeys: String, CodingKey { case tabs, selected }

    public init?(tabs: [UUID], selected: UUID? = nil) {
        guard let first = tabs.first, Set(tabs).count == tabs.count else { return nil }
        let selected = selected ?? first
        guard tabs.contains(selected) else { return nil }
        self.tabs = tabs
        self.selected = selected
        history = [selected]
    }

    public init(from decoder: Decoder) throws {
        let values = try decoder.container(keyedBy: CodingKeys.self)
        let tabs = try values.decode([UUID].self, forKey: .tabs)
        let selected = try values.decode(UUID.self, forKey: .selected)
        guard let group = TabGroup(tabs: tabs, selected: selected) else {
            throw DecodingError.dataCorruptedError(forKey: .tabs, in: values, debugDescription: "标签组为空、重复或未选中其中的标签")
        }
        self = group
    }

    public func encode(to encoder: Encoder) throws {
        var values = encoder.container(keyedBy: CodingKeys.self)
        try values.encode(tabs, forKey: .tabs)
        try values.encode(selected, forKey: .selected)
    }

    mutating func select(_ tab: UUID) {
        guard tabs.contains(tab) else { return }
        history.removeAll { $0 == tab }
        history.append(tab)
        selected = tab
    }

    mutating func insert(_ tab: UUID, at index: Int?) {
        tabs.insert(tab, at: max(0, min(index ?? tabs.count, tabs.count)))
        select(tab)
    }

    mutating func remove(_ tab: UUID) -> Bool {
        guard tabs.count > 1, let index = tabs.firstIndex(of: tab) else { return false }
        tabs.remove(at: index)
        history.removeAll { $0 == tab }
        if selected == tab { select(history.last ?? tabs[max(0, index - 1)]) }
        return true
    }

    mutating func move(_ tab: UUID, to index: Int) {
        guard let from = tabs.firstIndex(of: tab) else { return }
        tabs.remove(at: from)
        tabs.insert(tab, at: max(0, min(from < index ? index - 1 : index, tabs.count)))
        select(tab)
    }
}

public struct WorkspaceLayout: Codable, Equatable, Sendable {
    public private(set) var grid: PaneLayout
    public private(set) var groups: [UUID: TabGroup]
    public private(set) var focused: UUID

    public init(tab: UUID, group: UUID = UUID()) {
        grid = .pane(group)
        groups = [group: TabGroup(tabs: [tab])!]
        focused = group
    }

    public init?(grid: PaneLayout, groups: [UUID: TabGroup], focused: UUID) {
        self.grid = grid.normalized()
        self.groups = groups
        self.focused = focused
        guard isWhole else { return nil }
    }

    private enum CodingKeys: String, CodingKey { case grid, groups, focused }

    public init(from decoder: Decoder) throws {
        let values = try decoder.container(keyedBy: CodingKeys.self)
        guard let layout = WorkspaceLayout(grid: try values.decode(PaneLayout.self, forKey: .grid),
                                           groups: try values.decode([UUID: TabGroup].self, forKey: .groups),
                                           focused: try values.decode(UUID.self, forKey: .focused)) else {
            throw DecodingError.dataCorruptedError(forKey: .grid, in: values, debugDescription: "工作区布局不完整")
        }
        self = layout
    }

    public var isWhole: Bool {
        let ids = grid.paneIDs
        let tabs = ids.flatMap { groups[$0]?.tabs ?? [] }
        return Set(ids).count == ids.count && Set(ids) == Set(groups.keys) && groups[focused] != nil
            && Set(tabs).count == tabs.count && Self.splitsAreWhole(grid)
    }

    private static func splitsAreWhole(_ layout: PaneLayout) -> Bool {
        guard case .split(let split) = layout else { return true }
        return split.children.count >= 2 && split.children.count == split.fractions.count
            && split.children.allSatisfy(splitsAreWhole)
    }


    public var groupIDs: [UUID] { grid.paneIDs }
    public var isSplit: Bool { groups.count > 1 }
    public var tabIDs: [UUID] { groupIDs.flatMap { groups[$0]!.tabs } }
    public var tabCount: Int { groups.values.reduce(0) { $0 + $1.tabs.count } }
    public var focusedGroup: TabGroup { groups[focused]! }
    public var focusedTab: UUID { focusedGroup.selected }

    public func group(holding tab: UUID) -> UUID? {
        groups.first { $0.value.tabs.contains(tab) }?.key
    }

    public func contains(tab: UUID) -> Bool { group(holding: tab) != nil }


    public mutating func focus(_ group: UUID) {
        guard groups[group] != nil else { return }
        focused = group
    }

    public mutating func select(_ tab: UUID) {
        guard let id = group(holding: tab) else { return }
        groups[id]!.select(tab)
        focused = id
    }

    public func neighbour(forward: Bool) -> UUID? {
        let group = focusedGroup
        guard group.tabs.count > 1, let index = group.tabs.firstIndex(of: group.selected) else { return nil }
        return group.tabs[(index + (forward ? 1 : group.tabs.count - 1)) % group.tabs.count]
    }

    public func neighbourGroup(forward: Bool) -> UUID? {
        let ids = groupIDs
        guard ids.count > 1, let index = ids.firstIndex(of: focused) else { return nil }
        return ids[(index + (forward ? 1 : ids.count - 1)) % ids.count]
    }


    public mutating func insert(_ tab: UUID, in group: UUID? = nil, at index: Int? = nil) {
        let id = group.flatMap { groups[$0] == nil ? nil : $0 } ?? focused
        guard !contains(tab: tab) else { return }
        groups[id]!.insert(tab, at: index)
        focused = id
    }

    public mutating func addGroup(_ id: UUID = UUID(), with tab: UUID, beside group: UUID? = nil, edge: PaneEdge) {
        let beside = group.flatMap { groups[$0] == nil ? nil : $0 } ?? focused
        guard groups[id] == nil, !contains(tab: tab) else { return }
        grid = grid.inserting(id, beside: beside, edge: edge).normalized()
        groups[id] = TabGroup(tabs: [tab])!
        focused = id
    }

    @discardableResult public mutating func restoreGroup(_ id: UUID, with tab: UUID, grid restored: PaneLayout) -> Bool {
        let ids = restored.paneIDs
        guard groups[id] == nil, !contains(tab: tab), ids.count == groups.count + 1, Set(ids) == Set(groupIDs + [id]),
              restored.removing(id) == grid else { return false }
        grid = restored.normalized()
        groups[id] = TabGroup(tabs: [tab])!
        focused = id
        return true
    }


    public enum Removal: Equatable, Sendable {
        case removed(group: UUID)
        case closedGroup(UUID)
    }

    @discardableResult public mutating func remove(_ tab: UUID) -> Removal? {
        guard let id = group(holding: tab) else { return nil }
        if groups[id]!.remove(tab) { return .removed(group: id) }
        guard isSplit else { return nil }
        removeGroup(id)
        return .closedGroup(id)
    }

    @discardableResult public mutating func closeGroup(_ id: UUID) -> [UUID] {
        guard isSplit, let group = groups[id] else { return [] }
        removeGroup(id)
        return group.tabs
    }

    public mutating func replaceLastTab(with replacement: UUID) {
        guard tabCount == 1, !contains(tab: replacement) else { return }
        groups[focused] = TabGroup(tabs: [replacement])!
    }

    private mutating func removeGroup(_ id: UUID) {
        let order = groupIDs
        guard let removed = grid.removing(id) else { return }
        grid = removed
        groups[id] = nil
        if focused == id {
            let index = order.firstIndex(of: id)!
            focused = order[..<index].last(where: { groups[$0] != nil }) ?? order[(index + 1)...].first(where: { groups[$0] != nil })!
        }
    }


    public mutating func moveTab(_ tab: UUID, toPlace index: Int) {
        guard let id = group(holding: tab) else { return }
        let from = groups[id]!.tabs.firstIndex(of: tab)!
        groups[id]!.move(tab, to: index > from ? index + 1 : index)
        focused = id
    }

    public mutating func move(_ tab: UUID, to target: UUID, at index: Int? = nil) {
        guard let source = group(holding: tab), groups[target] != nil else { return }
        if source == target {
            groups[target]!.move(tab, to: index ?? groups[target]!.tabs.count)
            focused = target
            return
        }
        if !groups[source]!.remove(tab) { removeGroup(source) }
        groups[target]!.insert(tab, at: index)
        focused = target
    }

    public mutating func split(_ tab: UUID, beside target: UUID? = nil, edge: PaneEdge, group id: UUID = UUID()) {
        guard let source = group(holding: tab), groups[id] == nil else { return }
        let beside = target ?? source
        guard groups[beside] != nil else { return }
        if source == beside && groups[source]!.tabs.count == 1 { return }
        if !groups[source]!.remove(tab) { removeGroup(source) }
        grid = grid.inserting(id, beside: beside, edge: edge).normalized()
        groups[id] = TabGroup(tabs: [tab])!
        focused = id
    }


    public mutating func resize(at path: [Int], fractions: [Double]) {
        grid = grid.resizing(at: path, fractions: fractions)
    }

    public mutating func equalize(at path: [Int]) {
        guard let split = grid.split(at: path) else { return }
        resize(at: path, fractions: Array(repeating: 1, count: split.children.count))
    }


    public func excluding(_ tabs: Set<UUID>) -> WorkspaceLayout? {
        guard !tabs.isEmpty else { return self }
        var kept = self
        for id in groupIDs {
            for tab in groups[id]!.tabs where tabs.contains(tab) {
                if !kept.groups[id]!.remove(tab) {
                    guard kept.isSplit else { return nil }
                    kept.removeGroup(id)
                }
            }
        }
        return kept
    }
}
