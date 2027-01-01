import AppKit

@MainActor class SettingsOrderCell: NSTableCellView {
    let handle = TableDragHandle()

    func configureHandle(title: String, id: String, enabled: Bool = true, reorderable: Bool = true) {
        handle.configure(title: title, id: id, enabled: enabled, reorderable: reorderable)
        handle.contentTintColor = SettingsInspector.secondaryText
    }
}

@MainActor class SettingsOrderTable: NSTableView, NSTableViewDataSource {
    private static let dragType = NSPasteboard.PasteboardType("app.velune.settings-order")
    private enum Step: Int, CaseIterable {
        case up = -1, down = 1

        var title: String { self == .up ? L10n.text("上移") : L10n.text("下移") }
        var shortcut: String { String(UnicodeScalar(self == .up ? NSUpArrowFunctionKey : NSDownArrowFunctionKey)!) }
    }

    private var keys: () -> [String] = { [] }
    private var moveItem: (Int, Int) -> Bool = { _, _ in false }
    private var remove: ((String) -> Void)?
    private var members: [String] { keys() }

    func configureOrder(keys: @escaping () -> [String], move: @escaping (Int, Int) -> Bool,
                        remove: ((String) -> Void)? = nil) {
        self.keys = keys
        moveItem = move
        self.remove = remove
        dataSource = self
        registerForDraggedTypes([Self.dragType])
        setDraggingSourceOperationMask(.move, forLocal: true)
        setDraggingSourceOperationMask([], forLocal: false)
    }

    func numberOfRows(in tableView: NSTableView) -> Int { members.count }

    var selectedKey: String? {
        members.indices.contains(selectedRow) ? members[selectedRow] : nil
    }

    private func canMove(_ row: Int, by step: Step) -> Bool {
        isEnabled && members.indices.contains(row + step.rawValue)
    }

    @discardableResult
    private func move(_ key: String, by step: Step) -> Bool {
        guard let row = members.firstIndex(of: key), canMove(row, by: step) else { return false }
        return moveItem(row, row + step.rawValue)
    }

    func installOrderActions(_ cell: SettingsOrderCell, row: Int) {
        let key = members[row]
        cell.handle.setAccessibilityCustomActions(Step.allCases.filter { canMove(row, by: $0) }.map { step in
            NSAccessibilityCustomAction(name: step.title) { [weak self] in self?.move(key, by: step) ?? false }
        })
    }

    private func handle(at row: Int) -> TableDragHandle? {
        guard members.count > 1, members.indices.contains(row) else { return nil }
        return (view(atColumn: 0, row: row, makeIfNecessary: false) as? SettingsOrderCell)?.handle
    }

    private func onHandle(_ point: NSPoint, row: Int) -> Bool {
        guard let handle = handle(at: row) else { return false }
        return handle.bounds.contains(handle.convert(point, from: self))
    }

    // Mouse tracking belongs to the table. A grip is a drag region, not an image control.
    override func hitTest(_ point: NSPoint) -> NSView? {
        let hit = super.hitTest(point)
        return hit is TableDragHandle ? self : hit
    }

    override func mouseDown(with event: NSEvent) {
        let point = convert(event.locationInWindow, from: nil)
        if onHandle(point, row: row(at: point)) {
            guard isEnabled, window?.makeFirstResponder(self) != false else { return }
        }
        super.mouseDown(with: event)
    }

    override func menu(for event: NSEvent) -> NSMenu? {
        let point = convert(event.locationInWindow, from: nil)
        let index = row(at: point)
        guard isEnabled, members.indices.contains(index) else { return nil }
        selectRowIndexes(IndexSet(integer: index), byExtendingSelection: false)
        return actions(for: index, includeRemove: remove != nil && !onHandle(point, row: index))
    }

    func appendMemberActions(to menu: NSMenu, key: String) {}

    private func actions(for row: Int, includeRemove: Bool) -> NSMenu {
        // Menu tracking can outlive a selection change. Bind actions to the model under the pointer.
        let key = members[row]
        let menu = NSMenu.workspace()
        if members.count > 1 {
            for step in Step.allCases {
                let item = menu.command(step.title, enabled: canMove(row, by: step)) { [weak self] in
                    self?.move(key, by: step)
                }
                item.keyEquivalent = step.shortcut
                item.keyEquivalentModifierMask = .option
            }
            if includeRemove { menu.divider() }
        }
        if includeRemove { appendMemberActions(to: menu, key: key) }
        if includeRemove { menu.command(L10n.text("移除")) { [weak self] in self?.remove?(key) } }
        return menu
    }

    override func accessibilityPerformShowMenu() -> Bool {
        guard window?.isVisible == true, isEnabled, selectedKey != nil else { return false }
        scrollRowToVisible(selectedRow)
        let rect = rect(ofRow: selectedRow).intersection(visibleRect)
        guard !rect.isEmpty else { return false }
        let anchor = handle(at: selectedRow).map { convert($0.bounds, from: $0).maxX } ?? rect.minX
        let menu = actions(for: selectedRow, includeRemove: remove != nil)
        menu.popUp(positioning: nil, at: NSPoint(x: anchor, y: rect.midY), in: self)
        return true
    }

    override func keyDown(with event: NSEvent) {
        guard isEnabled, let key = selectedKey else { return super.keyDown(with: event) }
        let modifiers = event.modifierFlags.intersection([.command, .control, .option, .shift])
        switch (modifiers, event.keyCode) {
        case ([], 51), ([], 117): if let remove, !event.isARepeat { remove(key) }
        case (.option, 126): move(key, by: .up)
        case (.option, 125): move(key, by: .down)
        case ([], 49): if !event.isARepeat { _ = accessibilityPerformShowMenu() }
        default: super.keyDown(with: event)
        }
    }

    override func canDragRows(with rowIndexes: IndexSet, at mouseDownPoint: NSPoint) -> Bool {
        guard isEnabled, rowIndexes.count == 1, let row = rowIndexes.first else { return false }
        return onHandle(mouseDownPoint, row: row)
    }

    func tableView(_ tableView: NSTableView, pasteboardWriterForRow row: Int) -> (any NSPasteboardWriting)? {
        guard isEnabled, members.count > 1 else { return nil }
        let item = NSPasteboardItem()
        item.setString(members[row], forType: Self.dragType)
        return item
    }

    func tableView(_ tableView: NSTableView, validateDrop info: any NSDraggingInfo, proposedRow row: Int,
                   proposedDropOperation operation: NSTableView.DropOperation) -> NSDragOperation {
        guard let drop = drop(info, row: row, operation: operation) else { return [] }
        setDropRow(drop.gap, dropOperation: .above)
        return .move
    }

    func tableView(_ tableView: NSTableView, acceptDrop info: any NSDraggingInfo, row: Int,
                   dropOperation operation: NSTableView.DropOperation) -> Bool {
        guard let drop = drop(info, row: row, operation: operation) else { return false }
        return moveItem(drop.source, drop.destination)
    }

    private func drop(_ info: any NSDraggingInfo, row: Int, operation: NSTableView.DropOperation)
        -> (source: Int, destination: Int, gap: Int)? {
        guard isEnabled, (info.draggingSource as? NSTableView) === self, (0...members.count).contains(row),
              let key = info.draggingPasteboard.string(forType: Self.dragType),
              let source = members.firstIndex(of: key) else { return nil }
        // Dropping on a model takes its place. A drop between rows already identifies an insertion gap.
        let gap = operation == .on && row > source ? row + 1 : row
        let destination = gap > source ? gap - 1 : gap
        guard destination != source, members.indices.contains(destination) else { return nil }
        return (source, destination, gap)
    }
}
