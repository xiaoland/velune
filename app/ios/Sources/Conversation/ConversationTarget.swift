import Foundation

extension ConversationTitle {
    var localizedText: String {
        if case .untitled = self { return L10n.text("未命名会话") }
        return displayText()
    }
}

struct ConversationTarget: Hashable, Codable {
    /// The draft survives runtime changes. A native conversation belongs to its exact address.
    static func == (lhs: Self, rhs: Self) -> Bool { lhs.peer == rhs.peer && lhs.address == rhs.address }
    func hash(into hasher: inout Hasher) { hasher.combine(peer); hasher.combine(address) }

    /// Preserve the keys used by saved windows, including pre-migration drafts.
    var storageKey: String { peer + "/" + (conversation.map { runtime + ":" + $0 } ?? "new-conversation") }

    var peer: String
    var runtime: String
    var conversation: String?
    private var savedTitle: String
    var title: String {
        get { conversation == nil ? L10n.text("新会话") : savedTitle }
        set { savedTitle = newValue }
    }
    var cwd: String?
    var draftID = UUID()
    init(_ listed: ListedConversation, peer: String) {
        self.init(listed.conversation, peer: peer)
    }
    init(_ summary: ConversationSummary, peer: String) {
        self.peer = peer
        runtime = summary.runtimeId
        conversation = summary.id
        savedTitle = summary.title.localizedText
        cwd = summary.cwd
        draftID = UUID(uuidString: "00000000-0000-0000-0000-000000000000")!
    }
    init(peer: String, runtime: String, cwd: String?) {
        self.peer = peer; self.runtime = runtime; self.cwd = cwd; savedTitle = L10n.text("新会话")
    }
    private enum CodingKeys: String, CodingKey { case peer, runtime, conversation, savedTitle = "title", cwd, draftID }
    init(from decoder: Decoder) throws {
        let values = try decoder.container(keyedBy: CodingKeys.self)
        peer = try values.decodeIfPresent(String.self, forKey: .peer) ?? ""
        runtime = try values.decode(String.self, forKey: .runtime)
        conversation = try values.decodeIfPresent(String.self, forKey: .conversation)
        savedTitle = conversation == nil ? L10n.text("新会话") : try values.decode(String.self, forKey: .savedTitle)
        cwd = try values.decodeIfPresent(String.self, forKey: .cwd)
        draftID = try values.decodeIfPresent(UUID.self, forKey: .draftID) ?? UUID()
    }
}

/// A native conversation has an address. A draft has only a destination and
/// cannot be read, watched or retried as if it already existed.
struct ConversationAddress: Hashable {
    let peer: String
    let runtime: String
    let id: String

    init(peer: String, runtime: String, id: String) {
        self.peer = peer
        self.runtime = runtime
        self.id = id
    }

    init(_ summary: ConversationSummary, peer: String) {
        self.init(peer: peer, runtime: summary.runtimeId, id: summary.id)
    }

    func checked(_ snapshot: DeliveredSnapshot?) throws -> DeliveredSnapshot {
        guard let snapshot, snapshot.conversation.id == id else { throw MobileError.missingConversation }
        return snapshot
    }
}

extension ConversationTarget {
    var address: ConversationAddress? { conversation.map { .init(peer: peer, runtime: runtime, id: $0) } }
}
