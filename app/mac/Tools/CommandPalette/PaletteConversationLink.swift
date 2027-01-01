import Foundation

/// A pasted link or ID that names one conversation, as opposed to words to search for.
struct PaletteConversationLink: Equatable {
    let id: String
    /// Addresses that also reach archived and child conversations, which the list search leaves out.
    let agentURIs: [String]
    /// A Velune link carries the full conversation ID, so it opens without being found first.
    let opensDirectly: Bool

    init?(_ text: String) {
        let text = text.trimmingCharacters(in: .whitespacesAndNewlines.union(CharacterSet(charactersIn: "<>\"'`")))
        guard !text.isEmpty, text.rangeOfCharacter(from: .whitespacesAndNewlines) == nil else { return nil }
        if UUID(uuidString: text) != nil {
            self.init(uuid: text)
            return
        }
        guard let url = URL(string: text), let scheme = url.scheme?.lowercased(), text.contains("://") else { return nil }
        let parts = ([url.host ?? ""] + url.pathComponents).filter { $0 != "/" && !$0.isEmpty }
        if let link = ConversationLink.conversation(in: url) {
            self.init(id: link.conversationID, opensDirectly: true)
        } else if scheme == "agents" {
            self.init(id: parts.last ?? text, agentURIs: [text])
        } else if let space = parts.lastIndex(of: "spaces"), parts.count >= space + 4, parts[space + 2] == "sessions" {
            self.init(id: parts[space + 1] + "/" + parts[space + 3])
        } else if let uuid = parts.last(where: { UUID(uuidString: $0) != nil }) {
            self.init(uuid: uuid)
        } else {
            return nil
        }
    }

    private init(uuid: String) {
        let id = uuid.lowercased()
        self.init(id: id, agentURIs: ["codex", "claude", "pi"].map { "agents://\($0)/\(id)" })
    }

    private init(id: String, agentURIs: [String] = [], opensDirectly: Bool = false) {
        self.id = id
        self.agentURIs = agentURIs
        self.opensDirectly = opensDirectly
    }

    func names(_ conversation: Conversation) -> Bool {
        [conversation.id, conversation.resolvedNativeID].contains { $0.caseInsensitiveCompare(id) == .orderedSame }
            || conversation.agentsURI.map { agentURIs.contains($0) } == true
    }
}
