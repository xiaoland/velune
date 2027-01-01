import Foundation

enum TranscriptFileLink {
    static func externalURL(_ original: String) -> URL? {
        guard let url = URL(string: original), let scheme = url.scheme?.lowercased(),
              ["https", "http", "mailto", "tel"].contains(scheme) else { return nil }
        return url
    }
}

enum TranscriptConversationLink {
    private static let scheme = "velune-conversation"
    static func url(_ conversation: String) -> URL {
        var components = URLComponents()
        components.scheme = scheme
        components.path = conversation
        return components.url ?? URL(string: scheme + ":")!
    }
    static func conversation(_ url: URL) -> String? {
        guard url.scheme == scheme, let path = URLComponents(url: url, resolvingAgainstBaseURL: false)?.path, !path.isEmpty else { return nil }
        return path
    }
}

enum CohubSessionLink {
    static func conversationID(from urlString: String, currentConversationID: String?) -> String? {
        guard let currentConversationID,
              let colon = currentConversationID.firstIndex(of: ":"),
              colon > currentConversationID.startIndex else { return nil }
        let runtimeID = String(currentConversationID[..<colon])
        guard let url = URL(string: urlString),
              url.scheme == "cohub",
              url.host == "spaces" else { return nil }
        let parts = url.pathComponents.filter { $0 != "/" }
        guard parts.count == 3, parts[1] == "sessions", !parts[0].isEmpty, !parts[2].isEmpty else { return nil }
        return "\(runtimeID):\(parts[0])/\(parts[2])"
    }
}
