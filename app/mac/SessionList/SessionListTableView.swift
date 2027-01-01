import AppKit

@MainActor final class SessionListTableView: NSTableView {
    weak var controller: SessionListViewController?
    private var press: (row: Int, id: ConversationListItemID, flags: NSEvent.ModifierFlags, count: Int)?
    private var dragged = false
    private var lastPressWasAction: TimeInterval?

    // Use the same outer inset as the search bar, retaining native source-list selection.
    override func frameOfCell(atColumn column: Int, row: Int) -> NSRect {
        let frame = super.frameOfCell(atColumn: column, row: row)
        guard !frame.isEmpty else { return frame }
        return rect(ofRow: row).insetBy(dx: ConversationListLayout.edgeInset, dy: 0)
    }

    override func mouseDown(with event: NSEvent) {
        if event.modifierFlags.contains(.control) {
            super.mouseDown(with: event)
            return
        }
        if event.clickCount > 1, let lastPressWasAction, event.timestamp - lastPressWasAction <= NSEvent.doubleClickInterval {
            return
        }
        let point = convert(event.locationInWindow, from: nil)
        let index = row(at: point)
        if let controller, case .header(let group) = controller.item(at: index)?.content, isEnabled {
            controller.groupDragSource.track(event, row: index, group: group)
            return
        }
        dragged = false
        if let id = controller?.item(at: index)?.id {
            press = (index, id, event.modifierFlags, event.clickCount)
        }
        defer { press = nil }
        super.mouseDown(with: event)
    }

    override func hitTest(_ point: NSPoint) -> NSView? {
        let hit = super.hitTest(point)
        if hit is NSButton, let event = NSApp.currentEvent, event.type == .leftMouseDown {
            lastPressWasAction = event.timestamp
        }
        return hit
    }

    func noteDrag() { dragged = true }

    @objc func click(_ sender: Any?) {
        guard let event = NSApp.currentEvent, event.type == .leftMouseUp else { return }
        completeClick(event)
    }

    override func mouseUp(with event: NSEvent) {
        completeClick(event)
        super.mouseUp(with: event)
    }

    private func completeClick(_ event: NSEvent) {
        guard let press else { return }
        self.press = nil
        guard !dragged, row(at: convert(event.locationInWindow, from: nil)) == press.row,
              controller?.item(at: press.row)?.id == press.id else { return }
        controller?.activate(row: press.row, flags: press.flags, count: press.count)
    }

    override func performKeyEquivalent(with event: NSEvent) -> Bool {
        if window?.firstResponder === self, controller?.handleOpenShortcut(event) == true { return true }
        return super.performKeyEquivalent(with: event)
    }

    override func keyDown(with event: NSEvent) {
        if controller?.handleKey(event) != true { super.keyDown(with: event) }
    }

    override func menu(for event: NSEvent) -> NSMenu? {
        controller?.contextMenu(row: row(at: convert(event.locationInWindow, from: nil)))
    }

    override func accessibilityPerformShowMenu() -> Bool {
        let row = selectedRow
        guard window?.isVisible == true, let menu = controller?.contextMenu(row: row) else { return false }
        scrollRowToVisible(row)
        let rect = rect(ofRow: row).intersection(visibleRect)
        guard !rect.isEmpty else { return false }
        let anchor = NSPoint(x: rect.midX, y: rect.midY)
        DispatchQueue.main.async { [weak self] in
            guard let self, window?.isVisible == true else { return }
            menu.popUp(positioning: nil, at: anchor, in: self)
        }
        return true
    }

    override func viewDidMoveToWindow() {
        super.viewDidMoveToWindow()
        controller?.tableMoved()
    }
}
