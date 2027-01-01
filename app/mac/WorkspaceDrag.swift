import AppKit

final class TabDragSource: @unchecked Sendable {
    static let shared = TabDragSource()
    private static let scheme = "x-velune-tab"
    private let lock = NSLock()
    private var current: (tab: UUID, link: URL)?

    static func link(for tab: UUID, conversation: URL?) -> URL {
        conversation ?? URL(string: "\(scheme):\(tab.uuidString)")!
    }

    func begin(tab: UUID, link: URL) {
        lock.withLock { current = (tab, link) }
    }

    func end() {
        lock.withLock { current = nil }
    }

    func tab(dropping link: URL) -> UUID? {
        if link.scheme == Self.scheme { return UUID(uuidString: link.absoluteString.dropFirst(Self.scheme.count + 1).description) }
        return lock.withLock { current?.link == link ? current?.tab : nil }
    }
}

@MainActor final class ListDragSource {
    static let shared = ListDragSource()

    struct Row {
        let conversationID: String
        let device: DeviceStore
        let window: ConversationWindowModel
        var address: ConversationAddress { device.address(of: conversationID) }
    }

    private(set) var dragged: Row?

    func begin(_ row: Row) { dragged = row }
    func accepted() { dragged = nil }

    func finish(at point: NSPoint) {
        guard let row = dragged else { return }
        accepted()
        guard TabDrop.releasedOutsideWindow(at: point) else { return }
        row.window.openInNewWindow(row.address, at: point)
    }
}
