import AppKit

@MainActor final class ToolTable: NSTableView, NSTableViewDataSource, NSTableViewDelegate {
    struct Row: Equatable {
        let id: String
        let title: String
        var detail: String? = nil
        var footnote: String? = nil
        var trailing: String? = nil
        var symbol: String? = nil
        var group = false
        var muted = false
        var help: String? = nil
        var disclosed: Bool? = nil
        var tint: NSColor? = nil
        var alignsUnderDisclosure = false
        var height: CGFloat? = nil
    }

    private(set) var rows: [Row] = []
    var selectionChanged: (() -> Void)?
    var activate: ((String) -> Void)?
    var preview: ((String) -> Void)?
    var tabFocus: (() -> Bool)?
    var contextMenu: ((String?) -> NSMenu?)?
    var toggleDisclosure: ((String) -> Void)?
    var returnActivates = false
    var singleClickActivates = false {
        didSet { action = singleClickActivates ? #selector(singleClick) : nil }
    }
    var inlineDetail = false
    var trailingWidthFraction: CGFloat = 0.45
    var reservesCheckmark = false
    var titleLines = 1
    var detailLines = 1
    /// A tool with its own cell layout builds and refreshes it here.
    var customCell: ((Row) -> NSView?)?
    var updateCell: ((NSView, Row) -> Void)?
    private var applying = false
    private var settingsScale: CGFloat?
    private var toggledDisclosure: (id: String, expanded: Bool, focused: Bool)?

    func useSettingsTypography() {
        let scale = AppearancePreferences.shared.values.uiScale
        guard settingsScale != scale else { return }
        let indexes = selectedRowIndexes
        applying = true
        defer { applying = false }
        settingsScale = scale
        rowHeight = 40 * scale
        reloadData()
        if selectedRowIndexes != indexes { selectRowIndexes(indexes, byExtendingSelection: false) }
    }

    init(label: String, sidebar: Bool = false, multiple: Bool = false) {
        super.init(frame: .zero)
        let column = NSTableColumn(identifier: NSUserInterfaceItemIdentifier("content"))
        column.resizingMask = .autoresizingMask
        addTableColumn(column)
        headerView = nil
        style = .inset
        if sidebar { backgroundColor = .clear }
        allowsMultipleSelection = multiple
        columnAutoresizingStyle = .lastColumnOnlyAutoresizingStyle
        rowHeight = 40
        dataSource = self
        delegate = self
        target = self
        doubleAction = #selector(doubleClick)
        setAccessibilityLabel(label)
    }

    @available(*, unavailable)
    required init?(coder: NSCoder) { fatalError("init(coder:) has not been implemented") }

    var selection: [String] {
        selectedRowIndexes.compactMap { rows.indices.contains($0) ? rows[$0].id : nil }
    }

    func apply(_ rows: [Row], selection ids: [String]? = nil) {
        let selected = Set(ids ?? selection)
        applying = true
        if updateCell != nil {
            updateInPlace(rows)
        } else if rows != self.rows {
            self.rows = rows
            reloadData()
        }
        let indexes = IndexSet(rows.indices.filter { selected.contains(rows[$0].id) })
        if selectedRowIndexes != indexes { selectRowIndexes(indexes, byExtendingSelection: false) }
        applying = false
    }

    /// Moves rows and refreshes shown cells without a reload, so scroll position,
    /// selection and running indicators survive an update.
    private func updateInPlace(_ next: [Row]) {
        let changes = next.map(\.id).difference(from: rows.map(\.id))
        rows = next
        if !changes.isEmpty {
            beginUpdates()
            for change in changes {
                switch change {
                case .remove(let offset, _, _): removeRows(at: [offset])
                case .insert(let offset, _, _): insertRows(at: [offset])
                }
            }
            endUpdates()
        }
        for index in next.indices {
            rowView(atRow: index, makeIfNecessary: false).map { ($0 as? TintedRowView)?.tint = next[index].tint }
            guard let cell = view(atColumn: 0, row: index, makeIfNecessary: false) else { continue }
            if next[index].disclosed == nil { updateCell?(cell, next[index]) }
            else {
                reloadData(forRowIndexes: [index], columnIndexes: [0])
            }
        }
    }

    func tableView(_ tableView: NSTableView, rowViewForRow row: Int) -> NSTableRowView? {
        guard updateCell != nil else { return nil }
        let view = TintedRowView()
        view.tint = rows[row].tint
        return view
    }

    func scrollHost() -> NSScrollView {
        let scroll = NSScrollView()
        scroll.documentView = self
        scroll.hasVerticalScroller = true
        scroll.autohidesScrollers = true
        scroll.borderType = .noBorder
        return scroll
    }

    func numberOfRows(in tableView: NSTableView) -> Int { rows.count }

    func tableView(_ tableView: NSTableView, isGroupRow row: Int) -> Bool { rows[row].group }
    func tableView(_ tableView: NSTableView, heightOfRow row: Int) -> CGFloat { rows[row].height ?? rowHeight }
    func tableView(_ tableView: NSTableView, shouldSelectRow row: Int) -> Bool { !rows[row].group }
    func tableViewSelectionDidChange(_ notification: Notification) { if !applying { selectionChanged?() } }

    func tableView(_ tableView: NSTableView, viewFor tableColumn: NSTableColumn?, row: Int) -> NSView? {
        let entry = rows[row]
        if let cell = customCell?(entry) { return cell }
        // Hard breaks in diagnostics must not turn a fixed-height row into a stack of paragraphs.
        func singleLine(_ text: String) -> String {
            text.split(whereSeparator: \.isNewline).joined(separator: " ")
        }
        let heading = titleLines == 1 ? singleLine(entry.title) : entry.title
        let title = entry.group ? ToolUI.heading(heading) : ToolUI.label(heading, lines: titleLines)
        if settingsScale != nil { title.font = SettingsControls.font(weight: entry.group ? .semibold : .regular) }
        if titleLines > 1 { title.cell?.truncatesLastVisibleLine = true }
        if entry.muted { title.textColor = .tertiaryLabelColor }
        let cell = NSTableCellView()
        cell.textField = title
        if let disclosed = entry.disclosed {
            let disclosure = DisclosureRow(heading) { [weak self] in
                guard let self else { return }
                let focused = (window?.firstResponder as? DisclosureRow).map { self.row(for: $0) == row } ?? false
                toggledDisclosure = (entry.id, disclosed, focused)
                toggleDisclosure?(entry.id)
            }
            disclosure.setExpanded(disclosed)
            if let transition = toggledDisclosure, transition.id == entry.id, transition.expanded != disclosed {
                toggledDisclosure = nil
                disclosure.restoreTransition(from: transition.expanded, expanded: disclosed, focused: transition.focused)
            }
            disclosure.setAccessibilityIdentifier("tool-table-disclosure")
            cell.fill(with: disclosure)
            return cell
        }
        var labels = [title]
        if let detail = entry.detail, !detail.isEmpty {
            let caption = ToolUI.label(detailLines == 1 ? singleLine(detail) : detail, secondary: true, lines: detailLines)
            if detailLines > 1 { caption.cell?.truncatesLastVisibleLine = true }
            caption.font = settingsScale == nil ? .systemFont(ofSize: NSFont.smallSystemFontSize)
                : SettingsControls.font(size: NSFont.smallSystemFontSize)
            labels.append(caption)
        }
        if let footnote = entry.footnote {
            let line = ToolUI.label(singleLine(footnote), secondary: true)
            line.font = .monospacedDigitSystemFont(ofSize: NSFont.smallSystemFontSize, weight: .regular)
            labels.append(line)
        }
        let content: NSView
        if labels.count == 1 {
            content = title
        } else if inlineDetail {
            let line = NSStackView(views: labels)
            line.alignment = .firstBaseline
            line.spacing = 7
            title.setContentCompressionResistancePriority(.defaultHigh, for: .horizontal)
            labels.last?.setContentHuggingPriority(.defaultLow, for: .horizontal)
            content = line
        } else {
            content = ToolUI.column(labels, spacing: 1)
        }
        let body: NSView
        if let trailing = entry.trailing, !trailing.isEmpty {
            let label = ToolUI.label(singleLine(trailing), secondary: true)
            label.font = settingsScale == nil
                ? .monospacedDigitSystemFont(ofSize: NSFont.systemFontSize, weight: .regular)
                : SettingsControls.font(digits: true)
            label.setContentCompressionResistancePriority(.defaultHigh, for: .horizontal)
            body = ListValueRow(content, value: label, spacing: 7)
            label.widthAnchor.constraint(lessThanOrEqualTo: body.widthAnchor, multiplier: trailingWidthFraction).isActive = true
        } else {
            body = content
        }

        // The inset table already supplies the gutter inside the selection.
        body.translatesAutoresizingMaskIntoConstraints = false
        cell.addSubview(body)
        let indent = entry.symbol != nil || reservesCheckmark || entry.alignsUnderDisclosure ? DisclosureGlyph.indent : 0
        body.leadingAnchor.constraint(equalTo: cell.leadingAnchor, constant: indent).isActive = true
        body.trailingAnchor.constraint(equalTo: cell.trailingAnchor).isActive = true
        if titleLines > 1 {
            body.topAnchor.constraint(equalTo: cell.topAnchor, constant: 6).isActive = true
            body.bottomAnchor.constraint(equalTo: cell.bottomAnchor, constant: -6).isActive = true
        } else {
            body.centerYAnchor.constraint(equalTo: cell.centerYAnchor).isActive = true
        }

        if let symbol = entry.symbol {
            ToolSidebar.addSymbol(symbol, beside: title, in: cell, help: entry.help)
        }
        cell.toolTip = entry.help ?? [entry.title, entry.detail, entry.footnote, entry.trailing].compactMap { $0 }.joined(separator: "\n")
        cell.setAccessibilityHelp(entry.help)
        return cell
    }

    override func menu(for event: NSEvent) -> NSMenu? {
        let index = row(at: convert(event.locationInWindow, from: nil))
        return contextMenu?(rows.indices.contains(index) ? rows[index].id : nil)
    }

    override var acceptsFirstResponder: Bool { tabFocus != nil || super.acceptsFirstResponder }

    override func keyDown(with event: NSEvent) {
        if event.keyCode == 48, event.modifierFlags.isDisjoint(with: [.command, .control, .option]),
           tabFocus?() == true { return }
        if event.isBareKey(49), let preview {
            if !event.isARepeat, numberOfSelectedRows == 1, let id = selection.first { preview(id) }
            return
        }
        if returnActivates, (event.keyCode == 36 || event.keyCode == 76),
           event.modifierFlags.intersection([.command, .control, .option, .shift]).isEmpty,
           numberOfSelectedRows == 1, let id = selection.first {
            activate?(id)
        } else {
            super.keyDown(with: event)
        }
    }

    @objc private func singleClick() {
        if singleClickActivates { activateClickedRow() }
    }

    @objc private func doubleClick() {
        if !singleClickActivates { activateClickedRow() }
    }

    private func activateClickedRow() {
        guard rows.indices.contains(clickedRow), !rows[clickedRow].group else { return }
        activate?(rows[clickedRow].id)
    }
}

private final class TintedRowView: NSTableRowView {
    var tint: NSColor? { didSet { if tint != oldValue { needsDisplay = true } } }

    override func drawBackground(in dirtyRect: NSRect) {
        super.drawBackground(in: dirtyRect)
        guard let tint, !isSelected else { return }
        tint.setFill()
        bounds.fill(using: .sourceOver)
    }
}
