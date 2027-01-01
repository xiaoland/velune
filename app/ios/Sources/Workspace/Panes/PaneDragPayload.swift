import Foundation

private let tabDragPrefix = "velune-tab:"
let conversationDragPrefix = "velune-conversation:"

extension WorkspaceController {
    func draggedRow(_ item: String) -> DeviceRow? {
        guard item.hasPrefix(conversationDragPrefix) else { return nil }
        let parts = item.dropFirst(conversationDragPrefix.count).split(separator: "\n", maxSplits: 1)
        guard parts.count == 2 else { return nil }
        return lists.row(String(parts[0]), String(parts[1]))
    }

    func dragPayload(tab id: UUID) -> String {
        draggingTab = id
        return tabDragPrefix + id.uuidString
    }

    func dragPayload(row: DeviceRow) -> String {
        draggingTab = nil
        return conversationDragPrefix + row.peer + "\n" + row.listed.conversation.id
    }

    @discardableResult func accept(_ item: String, on group: UUID, zone: PaneDropZone, at index: Int? = nil) -> Bool {
        draggingTab = nil
        if item.hasPrefix(tabDragPrefix), let id = UUID(uuidString: String(item.dropFirst(tabDragPrefix.count))) {
            windowStore.drop(tab: id, on: group, zone: zone, at: index); return true
        }
        if let row = draggedRow(item) { drop(row, on: group, zone: zone); return true }
        return false
    }
}
