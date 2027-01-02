import AppKit

extension TabItemView {

    func beginRename() {
        guard let store, let conversation, editor == nil,
              ConversationMenu.enabled(.rename, targets: [(store, conversation)]) != nil else { return }
        pressed = nil
        let field = NSTextField(string: tab.title)
        field.font = font
        field.alignment = .center
        field.isBordered = false
        field.drawsBackground = false
        field.focusRingType = .none
        field.placeholderString = L10n.text("会话名称")
        field.delegate = self
        editor = (field, conversation.id)
        label.isHidden = true
        addSubview(field)
        needsLayout = true
        refresh()
        window?.makeFirstResponder(field)
        field.currentEditor()?.selectAll(nil)
    }

    func endRename(commit: Bool) {
        guard let (field, conversationID) = editor else { return }
        editor = nil
        let name = field.stringValue
        field.removeFromSuperview()
        label.isHidden = false
        refresh()
        guard commit, let store, let conversation, conversationID == conversation.id,
              ConversationMenu.enabled(.rename, targets: [(store, conversation)]) != nil,
              name.trimmingCharacters(in: .whitespacesAndNewlines) != conversation.title else { return }
        store.renameConversation(conversation, title: name)
    }

    func control(_ control: NSControl, textView: NSTextView, doCommandBy selector: Selector) -> Bool {
        guard !textView.hasMarkedText() else { return false }
        if selector == #selector(NSResponder.cancelOperation(_:)) { endRename(commit: false); return true }
        return false
    }

    func controlTextDidEndEditing(_ notification: Notification) { endRename(commit: true) }


    func carry(at event: NSEvent) {
        guard let start = pressed else { return }
        pressed = nil
        let link = TabDragSource.link(for: tab.id, conversation: tab.link)
        TabDragSource.shared.begin(tab: tab.id, link: link)
        let board = NSPasteboardItem()
        board.setString(link.absoluteString, forType: .URL)
        board.setString(link.absoluteString, forType: .string)
        let item = NSDraggingItem(pasteboardWriter: board)
        let pressedAt = convert(start.locationInWindow, from: nil), now = convert(event.locationInWindow, from: nil)
        item.setDraggingFrame(bounds.offsetBy(dx: now.x - pressedAt.x, dy: now.y - pressedAt.y), contents: snapshot())
        let session = beginDraggingSession(with: [item], event: event, source: self)
        session.animatesToStartingPositionsOnCancelOrFail = false
    }

    func draggingSession(_ session: NSDraggingSession, sourceOperationMaskFor context: NSDraggingContext) -> NSDragOperation {
        context == .withinApplication ? .move : []
    }

    func draggingSession(_ session: NSDraggingSession, endedAt screenPoint: NSPoint, operation: NSDragOperation) {
        defer { TabDragSource.shared.end() }
        guard operation.isEmpty, let model, TabDrop.releasedOutsideWindow(at: screenPoint) else { return }
        if model.canMoveTabToNewWindow { model.moveToNewWindow(tab.id, at: screenPoint) }
        else { model.window?.setFrameTopLeftPoint(screenPoint) }
    }

    func snapshot() -> NSImage {
        guard let representation = bitmapImageRepForCachingDisplay(in: bounds) else { return NSImage(size: NSSize(width: 1, height: 1)) }
        cacheDisplay(in: bounds, to: representation)
        let image = NSImage(size: bounds.size)
        image.addRepresentation(representation)
        return image
    }
}

