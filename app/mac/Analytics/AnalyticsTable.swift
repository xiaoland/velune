import AppKit

@MainActor
final class AnalyticsTable: NSObject, NSTableViewDataSource, NSTableViewDelegate {
    struct Column {
        let title: String
        let width: CGFloat
        let numeric: Bool
        init(_ title: String, _ width: CGFloat, numeric: Bool = false) {
            self.title = title
            self.width = width
            self.numeric = numeric
        }
    }

    let table = AnalyticsNativeTable()
    let scroll = NSScrollView()
    private let columns: [Column]
    private var rows: [[String]] = []
    private var identities: [String] = []
    var open: ((Int) -> Void)?
    var preview: ((Int) -> Void)? {
        didSet {
            table.onPreview = preview.map { preview in
                { [weak self] in
                    guard let self, table.numberOfSelectedRows == 1, rows.indices.contains(table.selectedRow) else { return }
                    preview(table.selectedRow)
                }
            }
        }
    }
    var selectionChanged: (() -> Void)?

    init(_ columns: [Column], label: String, multiple: Bool = false) {
        self.columns = columns
        super.init()
        table.delegate = self
        table.dataSource = self
        table.target = self
        table.doubleAction = #selector(openSelected)
        table.onReturn = { [weak self] in
            guard let self, rows.indices.contains(table.selectedRow) else { return }
            open?(table.selectedRow)
        }
        table.allowsMultipleSelection = multiple
        table.style = .plain
        table.usesAlternatingRowBackgroundColors = true
        table.columnAutoresizingStyle = .firstColumnOnlyAutoresizingStyle
        table.rowHeight = 25
        table.setAccessibilityLabel(label)
        for (index, item) in columns.enumerated() {
            let column = NSTableColumn(identifier: NSUserInterfaceItemIdentifier(String(index)))
            column.title = item.title
            column.minWidth = item.width
            column.width = max(item.width, min(260, ceil(column.headerCell.cellSize.width) + 10))
            column.resizingMask = index == 0 ? [.autoresizingMask, .userResizingMask] : .userResizingMask
            table.addTableColumn(column)
        }
        scroll.documentView = table
        scroll.hasVerticalScroller = true
        scroll.hasHorizontalScroller = true
        scroll.autohidesScrollers = true
        scroll.borderType = .bezelBorder
        scroll.setContentHuggingPriority(.defaultLow, for: .vertical)
    }

    func update(_ rows: [[String]], ids: [String]? = nil) {
        let saved = table.selectedRowIndexes.compactMap { identities.indices.contains($0) ? identities[$0] : nil }
        self.rows = rows
        identities = ids ?? rows.indices.map(String.init)
        table.reloadData()
        let selection = saved.compactMap { identities.firstIndex(of: $0) }
        table.selectRowIndexes(IndexSet(selection), byExtendingSelection: false)
    }

    func numberOfRows(in tableView: NSTableView) -> Int { rows.count }

    func tableView(_ tableView: NSTableView, viewFor tableColumn: NSTableColumn?, row: Int) -> NSView? {
        guard let key = tableColumn?.identifier, let index = Int(key.rawValue) else { return nil }
        let cell = tableView.makeView(withIdentifier: key, owner: nil) as? NSTextField ?? NSTextField(labelWithString: "")
        cell.identifier = key
        cell.stringValue = rows[row][index]
        cell.font = columns[index].numeric ? .monospacedDigitSystemFont(ofSize: 12, weight: .regular) : .systemFont(ofSize: 12)
        cell.alignment = columns[index].numeric ? .right : .left
        cell.lineBreakMode = .byTruncatingTail
        cell.toolTip = cell.stringValue
        return cell
    }

    func tableViewSelectionDidChange(_ notification: Notification) { selectionChanged?() }

    @objc private func openSelected() {
        let row = table.clickedRow
        if rows.indices.contains(row) { open?(row) }
    }
}

final class AnalyticsNativeTable: NSTableView {
    var onReturn: (() -> Void)?
    var onPreview: (() -> Void)?
    override func keyDown(with event: NSEvent) {
        if event.isBareKey(49), let onPreview {
            if !event.isARepeat { onPreview() }
        } else if [36, 76].contains(event.keyCode), let onReturn {
            onReturn()
        } else {
            super.keyDown(with: event)
        }
    }
}
