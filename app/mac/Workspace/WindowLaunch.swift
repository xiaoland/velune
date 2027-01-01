import Foundation

/// AppKit reopening must never borrow another window’s layout.
enum WindowLaunch {
    case resumeWorkspace(id: String = UUID().uuidString)
    case open(WindowSeed)
    case reopen(id: String, device: String? = nil)

    var id: String {
        switch self {
        case .resumeWorkspace(let id), .reopen(let id, _): id
        case .open(let seed): seed.id.uuidString
        }
    }

    var seed: WindowSeed? {
        if case .open(let seed) = self { return seed }
        return nil
    }

    var device: String? {
        if case .reopen(_, let device) = self { return device }
        return seed?.device
    }

    func lookup(for kind: ConversationWindowKind, hasScene: Bool) -> WindowWorkspaceJournal.Lookup {
        if case .resumeWorkspace = self, kind == .workspace, !hasScene { return .exactOrLatest(id) }
        return .exact(id)
    }
}

struct WindowSeed: Codable {
    // Preserve the archived identity and destination. Focus is a one-time user action.
    private enum CodingKeys: CodingKey { case id, conversationID, tab, device }
    enum Focus: Hashable { case notification(String), deviceList(String) }

    private(set) var id = UUID()
    private(set) var conversationID: String?
    private(set) var tab: UUID?
    private(set) var device: String?
    private(set) var focus: Focus?
    var inheritedList: WindowListIntent? = nil

    init(device: String? = nil) { self.device = device }

    init(conversationID: String, device: String? = nil) {
        self.conversationID = conversationID
        self.device = device
    }

    init(id: UUID = UUID(), tab: UUID, device: String? = nil) {
        self.id = id
        self.tab = tab
        self.device = device
    }

    static func notification(_ conversationID: String, device: String?) -> Self {
        var seed = Self(conversationID: conversationID, device: device)
        seed.focus = .notification(conversationID)
        return seed
    }

    static func deviceList(_ peerID: String) -> Self {
        var seed = Self(device: peerID)
        seed.focus = .deviceList(peerID)
        return seed
    }
}
