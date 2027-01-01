import AppKit

@MainActor final class ExecutionPickerList: NSObject, NSTableViewDataSource, NSTableViewDelegate, NSSearchFieldDelegate {
    private final class ChoiceCellView: NSTableCellView {
        var activate: (() -> Bool)?

        override func accessibilityPerformPress() -> Bool { activate?() ?? false }
    }

    struct Row: Equatable {
        let id: AnyHashable
        var title: String
        var detail = ""
        var fullDetail: String?
        var aliases: [String] = []
        var enabled = true
        var checked = false
        enum Kind: Equatable { case choice, action, header, notice(retry: String?) }
        var kind: Kind = .choice
        var selectable: Bool { enabled && (kind == .choice || kind == .action) }

        func matches(_ query: String) -> Bool {
            query.isEmpty || ([title, detail, fullDetail ?? ""] + aliases).contains { $0.localizedStandardContains(query) }
        }
    }

    let search = NSSearchField()
    let scroll = NSScrollView()
    let table = NSTableView()
    var searchChanged: (() -> Void)?
    var choose: ((AnyHashable) -> Void)?
    private var rows: [Row] = []

    init(placeholder: String, identifier: String) {
        super.init()
        search.placeholderString = placeholder
        search.setAccessibilityLabel(placeholder)
        search.setAccessibilityIdentifier(identifier + "-search")
        search.delegate = self
        search.sendsSearchStringImmediately = true
        table.setAccessibilityLabel(placeholder)
        table.setAccessibilityIdentifier(identifier + "-list")
        table.headerView = nil
        table.rowHeight = 34
        table.selectionHighlightStyle = .regular
        table.intercellSpacing = NSSize(width: 0, height: 1)
        table.columnAutoresizingStyle = .lastColumnOnlyAutoresizingStyle
        let column = NSTableColumn(identifier: NSUserInterfaceItemIdentifier("choice"))
        column.resizingMask = .autoresizingMask
        table.addTableColumn(column)
        table.delegate = self
        table.dataSource = self
        table.target = self
        table.action = #selector(rowClicked)
        scroll.documentView = table
        scroll.hasVerticalScroller = true
        scroll.autohidesScrollers = true
        scroll.borderType = .bezelBorder
        scroll.drawsBackground = false
    }

    var query: String { search.stringValue.trimmingCharacters(in: .whitespacesAndNewlines) }

    func reset() {
        search.stringValue = ""
        replace([], resetScroll: true)
    }

    func replace(_ value: [Row], resetScroll: Bool = false) {
        guard rows != value || resetScroll else { return }
        let selected = rows.indices.contains(table.selectedRow) ? rows[table.selectedRow].id : nil
        let origin = scroll.contentView.bounds.origin
        let top = table.row(at: origin)
        let anchor = origin.y > 0 && rows.indices.contains(top) ? rows[top].id : nil
        let offset = anchor == nil ? 0 : origin.y - table.rect(ofRow: top).minY
        rows = value
        table.reloadData()
        if let selected, let index = rows.firstIndex(where: { $0.id == selected && $0.selectable }) {
            table.selectRowIndexes(IndexSet(integer: index), byExtendingSelection: false)
        } else {
            table.deselectAll(nil)
        }
        let restoredY = anchor.flatMap { id in rows.firstIndex { $0.id == id } }
            .map { table.rect(ofRow: $0).minY + offset } ?? origin.y
        let point = NSPoint(x: 0, y: resetScroll ? 0 : restoredY)
        scroll.contentView.scroll(to: scroll.contentView.constrainBoundsRect(
            NSRect(origin: point, size: scroll.contentView.bounds.size)
        ).origin)
        scroll.reflectScrolledClipView(scroll.contentView)
    }

    func numberOfRows(in tableView: NSTableView) -> Int { rows.count }
    func tableView(_ tableView: NSTableView, isGroupRow row: Int) -> Bool { rows[row].kind == .header }
    func tableView(_ tableView: NSTableView, shouldSelectRow row: Int) -> Bool { rows[row].selectable }
    func tableView(_ tableView: NSTableView, heightOfRow row: Int) -> CGFloat {
        if case .notice(let retry) = rows[row].kind {
            let label = noticeLabel(rows[row].title)
            let width = max(1, tableView.bounds.width - 20 - (retry == nil ? 0 : 30))
            let bounds = NSRect(x: 0, y: 0, width: width, height: .greatestFiniteMagnitude)
            return max(30, ceil(label.cell?.cellSize(forBounds: bounds).height ?? label.fittingSize.height) + 10)
        }
        let scale = AppearancePreferences.shared.values.uiScale
        if rows[row].kind == .header { return max(22, 17 * scale) }
        return rows[row].detail.isEmpty ? max(27, 19 * scale) : max(36, 29 * scale)
    }

    func tableView(_ tableView: NSTableView, viewFor tableColumn: NSTableColumn?, row: Int) -> NSView? {
        let item = rows[row]
        if case .notice(let retry) = item.kind {
            let label = noticeLabel(item.title)
            let row = NSStackView(views: [label])
            row.edgeInsets = NSEdgeInsets(top: 0, left: 8, bottom: 0, right: 8)
            row.spacing = 8
            if let retry {
                label.textColor = .labelColor
                let button = ComposerButton(retry, symbol: "arrow.clockwise")
                button.toolTip = retry
                button.perform = { [weak self] in self?.choose?(item.id) }
                button.widthAnchor.constraint(equalToConstant: 22).isActive = true
                button.heightAnchor.constraint(equalToConstant: 22).isActive = true
                row.addArrangedSubview(button)
            }
            return row
        }
        let cell = ChoiceCellView()
        if item.kind == .action {
            cell.setAccessibilityElement(true)
            cell.setAccessibilityRole(.button)
            cell.activate = { [weak self, weak cell] in
                guard let self, let cell else { return false }
                return self.activate(self.table.row(for: cell))
            }
            let title = NSTextField(labelWithString: item.title)
            title.lineBreakMode = .byTruncatingMiddle
            title.font = AppearancePreferences.shared.values.uiFont(size: 12, weight: .medium)
            title.textColor = .controlAccentColor
            title.translatesAutoresizingMaskIntoConstraints = false
            cell.textField = title
            cell.addSubview(title)
            NSLayoutConstraint.activate([
                title.leadingAnchor.constraint(equalTo: cell.leadingAnchor, constant: 26),
                title.trailingAnchor.constraint(lessThanOrEqualTo: cell.trailingAnchor, constant: -8),
                title.centerYAnchor.constraint(equalTo: cell.centerYAnchor),
            ])
            cell.toolTip = item.title
            cell.setAccessibilityLabel(item.title)
            return cell
        }
        if self.tableView(tableView, shouldSelectRow: row) {
            cell.setAccessibilityElement(true)
            cell.setAccessibilityRole(.button)
            cell.activate = { [weak self, weak cell] in
                guard let self, let cell else { return false }
                return self.activate(self.table.row(for: cell))
            }
        }
        let title = NSTextField(labelWithString: item.title)
        title.lineBreakMode = .byTruncatingMiddle
        let appearance = AppearancePreferences.shared.values
        title.font = appearance.uiFont(size: item.kind == .header ? 11 : 12, weight: item.kind == .header ? .semibold : .regular)
        title.textColor = item.enabled ? .labelColor : .secondaryLabelColor
        cell.textField = title
        let labels = item.detail.isEmpty ? [title] : [title, NSTextField(labelWithString: item.detail)]
        if labels.count == 2 {
            labels[1].lineBreakMode = .byTruncatingMiddle
            labels[1].font = appearance.uiFont(size: 10)
            labels[1].textColor = .secondaryLabelColor
        }
        let stack = ToolUI.column(labels, spacing: 1)
        let body: NSView
        if item.checked {
            let check = NSTextField(labelWithString: "✓")
            check.font = title.font
            check.textColor = title.textColor
            check.setContentCompressionResistancePriority(.required, for: .horizontal)
            body = ListValueRow(stack, value: check)
            cell.setAccessibilityValue(L10n.text("已选中"))
        } else {
            body = stack
        }
        body.translatesAutoresizingMaskIntoConstraints = false
        cell.addSubview(body)
        NSLayoutConstraint.activate([
            body.leadingAnchor.constraint(equalTo: cell.leadingAnchor, constant: 8),
            body.trailingAnchor.constraint(equalTo: cell.trailingAnchor, constant: -8),
            body.centerYAnchor.constraint(equalTo: cell.centerYAnchor)
        ])
        let detail = item.fullDetail ?? item.detail
        cell.toolTip = detail.isEmpty ? item.title : item.title + "\n" + detail
        cell.setAccessibilityLabel(cell.toolTip)
        return cell
    }

    private func noticeLabel(_ text: String) -> NSTextField {
        let label = NSTextField.executionDetail(text)
        label.maximumNumberOfLines = 4
        label.cell?.truncatesLastVisibleLine = true
        label.toolTip = text
        label.setContentCompressionResistancePriority(.defaultLow, for: .horizontal)
        return label
    }

    func controlTextDidChange(_ notification: Notification) {
        guard (search.currentEditor() as? NSTextView)?.hasMarkedText() != true else { return }
        searchChanged?()
    }

    func control(_ control: NSControl, textView: NSTextView, doCommandBy selector: Selector) -> Bool {
        guard !textView.hasMarkedText() else { return false }
        switch selector {
        case #selector(NSResponder.moveUp(_:)): moveSelection(by: -1)
        case #selector(NSResponder.moveDown(_:)): moveSelection(by: 1)
        case #selector(NSResponder.insertNewline(_:)):
            if table.selectedRow < 0 { moveSelection(by: 1) }
            activate(table.selectedRow)
        default: return false
        }
        return true
    }

    private func moveSelection(by distance: Int) {
        let current = table.selectedRow
        let start = current >= 0 ? current + distance : distance > 0 ? 0 : rows.count - 1
        guard let next = stride(from: start, to: distance > 0 ? rows.count : -1, by: distance)
            .first(where: { rows.indices.contains($0) && rows[$0].selectable }) else { return }
        table.selectRowIndexes(IndexSet(integer: next), byExtendingSelection: false)
        table.scrollRowToVisible(next)
    }

    @objc private func rowClicked() { activate(table.clickedRow) }
    @discardableResult private func activate(_ index: Int) -> Bool {
        guard rows.indices.contains(index), tableView(table, shouldSelectRow: index), let choose else { return false }
        choose(rows[index].id)
        return true
    }

#if VELUNE_DEV_CHECKS
    var checkRows: [Row] { rows }

    func checkSearch(_ query: String) {
        search.stringValue = query
        searchChanged?()
    }

    func checkActivate(_ title: String) {
        guard let index = rows.firstIndex(where: { $0.title == title }) else { preconditionFailure("找不到选择项 \(title)") }
        activate(index)
    }
#endif
}

@MainActor extension NSStackView {
    static func executionPopoverStack(_ views: [NSView]) -> NSStackView {
        let stack = NSStackView(views: views)
        stack.orientation = .vertical
        stack.alignment = .leading
        stack.spacing = 8
        stack.edgeInsets = NSEdgeInsets(top: 12, left: 12, bottom: 12, right: 12)
        return stack
    }
}

@MainActor extension NSTextField {
    static func executionDetail(_ value: String = "") -> NSTextField {
        let field = NSTextField(wrappingLabelWithString: value)
        field.font = AppearancePreferences.shared.values.uiFont(size: 11)
        field.textColor = .secondaryLabelColor
        field.maximumNumberOfLines = 0
        return field
    }
}

@MainActor final class ExecutionMenuItem: NSMenuItem {
    private var perform: (() -> Void)?

    init(_ title: String, detail: String? = nil, checked: Bool = false, enabled: Bool = true,
         symbol: String? = nil, perform: (() -> Void)? = nil) {
        self.perform = perform
        super.init(title: title, action: #selector(chosen), keyEquivalent: "")
        target = self
        isEnabled = enabled && perform != nil
        state = checked ? .on : .off
        toolTip = detail
        subtitle = detail
        if let symbol { image = NSImage(systemSymbolName: symbol, accessibilityDescription: nil) }
    }

    @available(*, unavailable)
    required init(coder: NSCoder) { fatalError("init(coder:) has not been implemented") }

    @objc private func chosen() { perform?() }

    static func menu() -> NSMenu {
        let menu = NSMenu()
        menu.autoenablesItems = false
        return menu
    }

    static func popup(_ menu: NSMenu, from button: NSButton) {
        guard let window = button.window, window.isVisible, NSApp.activationPolicy() != .prohibited else { return }
        menu.popUp(positioning: nil, at: NSPoint(x: button.bounds.minX, y: button.isFlipped ? button.bounds.maxY : button.bounds.minY), in: button)
    }
}
