import AppKit

extension SessionListViewController {
    static let groupType = NSPasteboard.PasteboardType(ConversationLink.groupDragType.identifier)
    static let conversationType = NSPasteboard.PasteboardType(ConversationLink.dragType.identifier)

    func tableView(_ tableView: NSTableView, pasteboardWriterForRow index: Int) -> NSPasteboardWriting? {
        guard let item = item(at: index) else { return nil }
        let writer = NSPasteboardItem()
        switch item.content {
        case .row(let row, _):
            let url = ConversationLink.url(runtimeID: row.conversation.runtimeID, conversationID: row.conversation.id)
            writer.setData(url.dataRepresentation, forType: Self.conversationType)
        case .header(let group) where snapshot.orderable.count > 1 && snapshot.orderable.contains(group.section.id):
            writer.setString(group.section.id, forType: Self.groupType)
        default: return nil
        }
        return writer
    }

    func tableView(_ tableView: NSTableView, draggingSession session: NSDraggingSession,
                   willBeginAt screenPoint: NSPoint, forRowIndexes indexes: IndexSet) {
        self.tableView.noteDrag()
        guard let index = indexes.first, let item = item(at: index) else { return }
        switch item.content {
        case .row(let row, _):
            draggedConversation = indexes.count == 1 ? conversationOrder(for: row.id) : nil
            ListDragSource.shared.begin(.init(conversationID: row.conversation.id, device: row.device.store, window: model))
        case .header(let group): draggedGroup = group.section.id
        default: break
        }
    }

    func tableView(_ tableView: NSTableView, draggingSession session: NSDraggingSession,
                   endedAt screenPoint: NSPoint, operation: NSDragOperation) {
        draggedGroup = nil
        draggedConversation = nil
        if operation.isEmpty { ListDragSource.shared.finish(at: screenPoint) }
        else { ListDragSource.shared.accepted() }
    }

    func tableView(_ tableView: NSTableView, validateDrop info: NSDraggingInfo,
                   proposedRow row: Int, proposedDropOperation: NSTableView.DropOperation) -> NSDragOperation {
        if let order = draggedConversation, (info.draggingSource as? NSTableView) === tableView,
           let move = order.drop(at: row, operation: proposedDropOperation) {
            tableView.setDropRow(move.gap, dropOperation: .above)
            return .move
        }
        guard let move = groupDrop(info) else { return [] }
        let destination = move.before.flatMap { before in snapshot.items.firstIndex { $0.sectionID == before } } ?? snapshot.items.count
        tableView.setDropRow(destination, dropOperation: .above)
        return .move
    }

    func tableView(_ tableView: NSTableView, acceptDrop info: NSDraggingInfo,
                   row: Int, dropOperation: NSTableView.DropOperation) -> Bool {
        if let order = draggedConversation, (info.draggingSource as? NSTableView) === tableView,
           let move = order.drop(at: row, operation: dropOperation) {
            return commitOrder(order, to: move.destination)
        }
        guard let move = groupDrop(info) else { return false }
        moveGroup(move.section, before: move.before)
        return true
    }

    private func groupDrop(_ info: NSDraggingInfo) -> (section: AggregatedListModel.Section, before: String?)? {
        let source = info.draggingSource as AnyObject?
        guard source === tableView || source === groupDragSource, let draggedGroup,
              info.draggingPasteboard.string(forType: Self.groupType) == draggedGroup,
              let from = snapshot.orderable.firstIndex(of: draggedGroup),
              let section = snapshot.sections.first(where: { $0.id == draggedGroup }) else { return nil }
        let point = tableView.convert(info.draggingLocation, from: nil)
        let before = groupDropDestination(at: point)
        guard before != draggedGroup, before != snapshot.orderable.dropFirst(from + 1).first else { return nil }
        return (section, before)
    }

    func groupDropDestination(at point: NSPoint) -> String? {
        let index = tableView.row(at: point)
        guard let item = item(at: index) else {
            return point.y <= tableView.rect(ofRow: 0).minY ? snapshot.orderable.first : nil
        }
        guard let section = item.sectionID, let position = snapshot.orderable.firstIndex(of: section) else {
            return snapshot.orderable.first
        }
        var first = index
        var last = index
        while self.item(at: first - 1)?.sectionID == section { first -= 1 }
        while self.item(at: last + 1)?.sectionID == section { last += 1 }
        let midpoint = tableView.rect(ofRow: first).union(tableView.rect(ofRow: last)).midY
        return point.y < midpoint ? section : snapshot.orderable.dropFirst(position + 1).first
    }

    func moveGroup(_ section: AggregatedListModel.Section, before target: String?) {
        if list.filter == .all {
            list.move(section, before: target.flatMap { id in snapshot.sections.first { $0.id == id } })
        } else {
            let ordered = snapshot.sections.filter { ConversationBrowser.orderable($0.key) }.map(\.key)
            let key = target.flatMap { id in snapshot.sections.first { $0.id == id }?.key }
            var browser = model.listBrowser
            browser.move(section.key, before: key, shown: ordered)
            guard browser.preferences != model.listBrowser.preferences else { return }
            pendingGroupMoves.append((section.id, target))
            model.listBrowser = browser
        }
        scheduleRefresh()
    }
}

@MainActor final class SessionListGroupDragSource: NSObject, NSDraggingSource {
    private weak var controller: SessionListViewController?

    init(controller: SessionListViewController) { self.controller = controller }

    func track(_ press: NSEvent, row: Int, group: SessionListSnapshot.Group) {
        guard let controller, let window = controller.tableView.window else { return }
        let table = controller.tableView
        let writer = controller.tableView(table, pasteboardWriterForRow: row)
        while let event = window.nextEvent(matching: [.leftMouseDragged, .leftMouseUp], until: .distantFuture,
                                           inMode: .eventTracking, dequeue: true) {
            if event.type == .leftMouseUp {
                if press.clickCount == 2, table.row(at: table.convert(event.locationInWindow, from: nil)) == row,
                   controller.item(at: row)?.sectionID == group.section.id,
                   hypot(event.locationInWindow.x - press.locationInWindow.x,
                         event.locationInWindow.y - press.locationInWindow.y) <= 4 {
                    controller.activate(row: row, flags: press.modifierFlags, count: press.clickCount)
                }
                return
            }
            guard let writer, hypot(event.locationInWindow.x - press.locationInWindow.x,
                                    event.locationInWindow.y - press.locationInWindow.y) > 4 else { continue }
            let item = NSDraggingItem(pasteboardWriter: writer)
            let image = NSImage(systemSymbolName: "folder", accessibilityDescription: nil)
            let point = table.convert(event.locationInWindow, from: nil)
            item.setDraggingFrame(NSRect(x: point.x - 9, y: point.y - 9, width: 18, height: 18), contents: image)
            controller.draggedGroup = group.section.id
            table.beginDraggingSession(with: [item], event: event, source: self)
            return
        }
    }

    func draggingSession(_ session: NSDraggingSession, sourceOperationMaskFor context: NSDraggingContext) -> NSDragOperation {
        context == .withinApplication ? .move : []
    }

    func draggingSession(_ session: NSDraggingSession, endedAt screenPoint: NSPoint, operation: NSDragOperation) {
        controller?.draggedGroup = nil
    }
}
