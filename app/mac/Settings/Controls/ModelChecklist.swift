import AppKit

/// Search and grouping only change the rows. The order in which the user
/// checks individual provider models determines their order in the draft.
@MainActor final class ModelChecklist: NSView, NSSearchFieldDelegate, NSTableViewDataSource, NSTableViewDelegate {
    struct Item: Equatable {
        let key: String
        let title: String
        let modelID: String
        var included = false
    }

    struct Group: Equatable {
        let title: String
        let items: [Item]
    }

    private struct Choice {
        let provider: String
        let item: Item
        let detail: String?
    }

    private enum Row {
        case provider(String)
        case model(String, [Choice])
        case choice(Choice)
    }

    private enum ListKey: UInt16 {
        case space = 49, left = 123, right = 124
    }

    let search = NSSearchField()
    private let table = ModelTable()
    private let empty = ToolUI.label("", secondary: true, lines: 0)
    private var grouping: SettingsSegments?
    private var byID: Bool { grouping?.selectedSegment == 0 }
    private var groups: [Group] = []
    private var rows: [Row] = []
    private var expandedIDs: Set<String> = []
    private var matchingKeys: Set<String> = []
    private var message = ""
    private(set) var selected: [String] = []
    var selectionChanged: (() -> Void)?
    var selectionSummary: String {
        guard !selected.isEmpty else { return "" }
        let hidden = selected.filter { !matchingKeys.contains($0) }.count
        if hidden > 0 { return L10n.text("已选 {0} 项，含筛选外 {1} 项", selected.count, hidden) }
        return L10n.text("已选 {value} 项", selected.count)
    }
    var isLocked = false {
        didSet {
            guard isLocked != oldValue else { return }
            search.isEnabled = !isLocked && !groups.isEmpty
            table.reloadData()
        }
    }

    init(accessibilityLabel: String, placeholder: String, trailing: NSView? = nil, allowsGrouping: Bool = false) {
        super.init(frame: .zero)
        let header = ToolUI.row(search)
        if allowsGrouping {
            let segments = SettingsSegments(L10n.text("分组方式"), options: [L10n.text("按模型 ID"), L10n.text("按提供商")],
                                            selected: 0) { [weak self] _ in self?.filter() }
            segments.setAccessibilityIdentifier("model-choices-grouping")
            segments.setContentHuggingPriority(.required, for: .horizontal)
            grouping = segments
            header.insertArrangedSubview(segments, at: 0)
        }
        if let trailing { header.addArrangedSubview(trailing) }
        search.placeholderString = placeholder
        search.setAccessibilityLabel(placeholder)
        search.setAccessibilityIdentifier("model-choices-search")
        search.delegate = self
        search.setContentCompressionResistancePriority(.defaultLow, for: .horizontal)
        let column = NSTableColumn(identifier: .init("model"))
        column.resizingMask = .autoresizingMask
        table.addTableColumn(column)
        table.headerView = nil
        table.style = .plain
        table.rowHeight = 31
        table.intercellSpacing = .zero
        table.columnAutoresizingStyle = .lastColumnOnlyAutoresizingStyle
        table.setAccessibilityLabel(accessibilityLabel)
        table.setAccessibilityIdentifier("model-choices")
        table.dataSource = self
        table.delegate = self
        table.activate = { [weak self] index, key in self?.activate(row: index, key: key) ?? false }
        let scroll = NSScrollView()
        scroll.hasVerticalScroller = true
        scroll.autohidesScrollers = true
        scroll.documentView = table
        scroll.borderType = .bezelBorder
        let host = NSView()
        ToolUI.pin(scroll, in: host)
        empty.alignment = .center
        ToolUI.center(empty, in: host)
        empty.widthAnchor.constraint(lessThanOrEqualTo: host.widthAnchor, constant: -32).isActive = true
        let content = ToolUI.column([header, host], spacing: 10)
        for row in [header, host] { ToolUI.width(row, in: content) }
        ToolUI.pin(content, in: self)
    }

    @available(*, unavailable)
    required init?(coder: NSCoder) { fatalError() }

    func apply(_ groups: [Group], selection: [String], emptyMessage: String) {
        self.groups = groups
        message = emptyMessage
        let keys = Set(groups.flatMap { $0.items.filter { !$0.included }.map(\.key) })
        selected = selection.filter(keys.contains)
        search.isEnabled = !isLocked && !groups.isEmpty
        filter()
    }

    func controlTextDidChange(_ notification: Notification) {
        guard (search.currentEditor() as? NSTextView)?.hasMarkedText() != true else { return }
        filter()
        selectionChanged?()
    }

    func control(_ control: NSControl, textView: NSTextView, doCommandBy selector: Selector) -> Bool {
        guard !textView.hasMarkedText(), selector == #selector(NSResponder.moveDown(_:)) else { return false }
        // A search already opens the matching IDs. Land on the first actionable row.
        let target = rows.indices.first { index in
            if case .model = rows[index] { return !isExpanded(index) }
            return tableView(table, shouldSelectRow: index)
        }
        guard let target, window?.makeFirstResponder(table) == true else { return false }
        table.selectRowIndexes(IndexSet(integer: target), byExtendingSelection: false)
        table.scrollRowToVisible(target)
        return true
    }

    private func filter() {
        let query = search.stringValue.trimmingCharacters(in: .whitespacesAndNewlines)
        let byID = self.byID
        rows.removeAll()
        matchingKeys.removeAll()
        var models: [String: [Choice]] = [:]
        for group in groups {
            let providerMatch = query.isEmpty || group.title.localizedStandardContains(query)
            let identity = { (item: Item) in byID ? item.modelID : item.title.lowercased() }
            let names = Dictionary(grouping: group.items, by: identity)
            let start = rows.count
            for item in group.items {
                let titleMatch = providerMatch || item.title.localizedStandardContains(query)
                let idMatch = providerMatch || item.modelID.localizedStandardContains(query)
                guard titleMatch || idMatch else { continue }
                matchingKeys.insert(item.key)
                let duplicate = names[identity(item), default: []].count > 1
                if byID {
                    let detail = duplicate || !idMatch ? item.title : nil
                    models[item.modelID, default: []].append(Choice(provider: group.title, item: item, detail: detail))
                } else {
                    let detail = (duplicate || !titleMatch) && item.title != item.modelID ? item.modelID : nil
                    rows.append(.choice(Choice(provider: group.title, item: item, detail: detail)))
                }
            }
            if !group.title.isEmpty && rows.count > start { rows.insert(.provider(group.title), at: start) }
        }
        for (id, choices) in models.sorted(by: { $0.key.localizedStandardCompare($1.key) == .orderedAscending }) {
            rows.append(.model(id, choices))
            if !query.isEmpty || expandedIDs.contains(id) { rows.append(contentsOf: choices.map(Row.choice)) }
        }
        table.deselectAll(nil)
        table.reloadData()
        if !rows.isEmpty { table.scrollRowToVisible(0) }
        empty.stringValue = groups.isEmpty ? message : L10n.text("没有匹配的模型")
        empty.isHidden = !rows.isEmpty
    }

    private func headerIndex(_ id: String) -> Int? {
        rows.firstIndex {
            if case .model(let modelID, _) = $0 { return modelID == id }
            return false
        }
    }

    private func isExpanded(_ index: Int) -> Bool {
        guard index + 1 < rows.count, case .choice = rows[index + 1] else { return false }
        return true
    }

    private func toggleModel(at index: Int) {
        guard case .model(let id, let choices) = rows[index] else { return }
        let expand = !isExpanded(index)
        let children = (index + 1)..<(index + 1 + choices.count)
        if expand {
            expandedIDs.insert(id)
            rows.insert(contentsOf: choices.map(Row.choice), at: children.lowerBound)
            table.insertRows(at: IndexSet(integersIn: children), withAnimation: [])
        } else {
            expandedIDs.remove(id)
            rows.removeSubrange(children)
            table.removeRows(at: IndexSet(integersIn: children), withAnimation: [])
        }
        let header = table.view(atColumn: 0, row: index, makeIfNecessary: false) as? DisclosureRow
        header?.setExpanded(expand, animated: true)
        if expand { table.scrollRowToVisible(children.lowerBound) }
    }

    private func activate(row index: Int, key: ListKey) -> Bool {
        guard rows.indices.contains(index) else { return false }
        switch (rows[index], key) {
        case (.model, .space): toggleModel(at: index)
        case (.model, .left): if isExpanded(index) { toggleModel(at: index) }
        case (.model, .right): if !isExpanded(index) { toggleModel(at: index) }
        case (.choice(let choice), .left):
            guard let parent = headerIndex(choice.item.modelID) else { return false }
            table.selectRowIndexes(IndexSet(integer: parent), byExtendingSelection: false)
            table.scrollRowToVisible(parent)
        case (.choice(let choice), .space):
            set(choice.item, checked: !selected.contains(choice.item.key))
            reload(index)
        default: return false
        }
        return true
    }

    private func reload(_ index: Int) {
        table.reloadData(forRowIndexes: IndexSet(integer: index), columnIndexes: IndexSet(integer: 0))
    }

    private func set(_ item: Item, checked: Bool) {
        guard !isLocked, !item.included, checked != selected.contains(item.key) else { return }
        if checked { selected.append(item.key) } else { selected.removeAll { $0 == item.key } }
        if byID, let header = headerIndex(item.modelID) { reload(header) }
        selectionChanged?()
    }

    func numberOfRows(in tableView: NSTableView) -> Int { rows.count }
    func tableView(_ tableView: NSTableView, isGroupRow row: Int) -> Bool {
        if case .provider = rows[row] { return true }
        return false
    }
    func tableView(_ tableView: NSTableView, shouldSelectRow row: Int) -> Bool {
        switch rows[row] {
        case .provider: return false
        case .model: return true
        case .choice(let choice): return !choice.item.included
        }
    }

    func tableView(_ tableView: NSTableView, viewFor tableColumn: NSTableColumn?, row: Int) -> NSView? {
        switch rows[row] {
        case .provider(let name):
            let title = ToolUI.heading(name)
            title.toolTip = name
            let line = ToolUI.row(title, NSView())
            line.edgeInsets = NSEdgeInsets(top: 0, left: 8, bottom: 0, right: 8)
            return line
        case .model(let id, let choices):
            let available = choices.filter { !$0.item.included }
            let count = available.filter { selected.contains($0.item.key) }.count
            let status: String
            if available.isEmpty { status = L10n.text("已添加") }
            else if count > 0 { status = L10n.text("已选 {0}/{1}", count, available.count) }
            else if choices.count == 1 { status = L10n.text("1 个提供商") }
            else if Set(choices.map(\.provider)).count < choices.count { status = L10n.text("{value} 项", choices.count) }
            else { status = L10n.text("{value} 个提供商", choices.count) }
            let summary = ProviderSettingsLayout.caption(status)
            summary.setContentCompressionResistancePriority(.required, for: .horizontal)
            let disclosure = DisclosureRow(id, summary: summary, lineBreakMode: .byTruncatingMiddle, horizontalInset: 8) { [weak self] in
                guard let self, let index = headerIndex(id) else { return }
                toggleModel(at: index)
            }
            disclosure.setExpanded(isExpanded(row))
            disclosure.toolTip = id
            return disclosure
        case .choice(let choice): return choiceView(choice)
        }
    }

    private func choiceView(_ choice: Choice) -> NSView {
        let item = choice.item
        let button = ToolToggle(byID ? choice.provider : item.title, checked: item.included || selected.contains(item.key)) { [weak self] checked in
            self?.set(item, checked: checked)
        }
        button.setAccessibilityIdentifier("model-choice-" + item.key)
        button.setContentCompressionResistancePriority(.defaultLow, for: .horizontal)
        button.lineBreakMode = byID ? .byTruncatingMiddle : .byTruncatingTail
        button.isEnabled = !isLocked && !item.included
        let help = [choice.provider, item.title, item.title == item.modelID ? "" : item.modelID].filter { !$0.isEmpty }
        button.toolTip = help.joined(separator: "\n")
        button.setAccessibilityLabel(help.joined(separator: L10n.text("，")))
        let line = ToolUI.row(button, NSView())
        if let detail = choice.detail {
            let label = ProviderSettingsLayout.caption(detail)
            label.lineBreakMode = .byTruncatingMiddle
            line.addArrangedSubview(label)
            label.widthAnchor.constraint(lessThanOrEqualTo: line.widthAnchor, multiplier: 0.43).isActive = true
        }
        if item.included { line.addArrangedSubview(ProviderSettingsLayout.caption(L10n.text("已添加"))) }
        line.edgeInsets = NSEdgeInsets(top: 0, left: byID ? 8 + DisclosureGlyph.indent : 10, bottom: 0, right: 10)
        return line
    }

    private final class ModelTable: NSTableView {
        var activate: ((Int, ListKey) -> Bool)?
        override func keyDown(with event: NSEvent) {
            if let key = ListKey(rawValue: event.keyCode), event.modifierFlags.intersection([.command, .option, .control, .shift]).isEmpty {
                if key == .space && event.isARepeat { return }
                if activate?(selectedRow, key) == true { return }
            }
            super.keyDown(with: event)
        }
    }
}
