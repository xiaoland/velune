import Foundation

enum ComposerQuotaReading<Entry> {
    case loading
    case entries([Entry], message: String? = nil, lastReading: Bool = false)
    case unavailable
    case failure(String)

    var entries: [Entry] {
        if case .entries(let values, _, _) = self { return values }
        return []
    }

    func refreshing(message: String?) -> Self {
        guard case .entries(let entries, _, let lastReading) = self else { return .loading }
        return .entries(entries, message: message, lastReading: lastReading)
    }

    func failed(_ issue: String, retainedMessage: String) -> Self {
        entries.isEmpty ? .failure(issue) : .entries(entries, message: retainedMessage, lastReading: true)
    }
}
