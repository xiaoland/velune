import Combine
import Foundation
import VeluneBindings
import VeluneTranscriptModel

enum TranscriptSearch {
    private static func firstRange(in source: NSString, query: String, from offset: Int = 0) -> NSRange? {
        guard !query.isEmpty, offset < source.length else { return nil }
        let range = source.range(of: query, options: [.caseInsensitive, .diacriticInsensitive, .widthInsensitive],
                                 range: NSRange(location: offset, length: source.length - offset), locale: .current)
        return range.location != NSNotFound && range.length > 0 ? range : nil
    }

    static func ranges(in text: String, query: String) -> [NSRange] {
        guard !query.isEmpty else { return [] }
        let source = text as NSString
        var result: [NSRange] = [], offset = 0
        while let range = firstRange(in: source, query: query, from: offset) {
            result.append(range)
            offset = NSMaxRange(range)
        }
        return result
    }

    static func text(of block: DeliveredBlock) -> [String] {
        switch block {
        case .text(let text): return [text]
        case .notice(let text): return [L10n.diagnostic(text)]
        case .contextCompaction(let text):
            let parts = contextCompactionParts(text)
            return [L10n.diagnostic(parts.status), parts.detail].compactMap { $0 }
        case .runtimeFailure(let failure, let detail, _): return [failure.title, L10n.diagnostic(detail)]
        case .reasoning(let summary, let payload):
            if case .inline(let detail) = payload { return [summary, detail] }
            return [summary]
        case .tool(_, let title, _, let output, _):
            let label = DeliveredBlock.toolTitle(title)
            if case .inline(let detail)? = output { return [label, detail] }
            return [label]
        case .agentSender(_, let runtime, let title): return [runtime, title]
        case .file, .image: return []
        }
    }

    static func matches(_ message: DeliveredMessage, query: String) -> Bool {
        message.blocks.contains { text(of: $0).contains { firstRange(in: $0 as NSString, query: query) != nil } }
    }

    static func disclosureKeys(in message: DeliveredMessage, query: String) -> Set<String> {
        Set(message.blocks.enumerated().compactMap { index, block in
            guard text(of: block).contains(where: { firstRange(in: $0 as NSString, query: query) != nil }) else { return nil }
            return RenderedMessage.disclosureKey(block, at: index)
        })
    }
}

@MainActor final class TranscriptFind: ObservableObject {
    @Published var isShown = false {
        didSet { if !isShown { search = nil } }
    }
    @Published var query = ""
    @Published private(set) var index = 0
    @Published var focusRequest = 0

    private struct Search {
        let conversationID: String?
        let query: String
        let revision: UInt64
        let matches: [String]
    }
    private var search: Search?
    var count: Int { search?.matches.count ?? 0 }

    func refresh(in model: TranscriptModel, conversationID: String?) -> String? {
        let sameQuery = search?.query == query && search?.conversationID == conversationID
        guard !sameQuery || search?.revision != model.contentRevision else { return nil }
        let matches = matches(in: model)
        let previous = search?.matches ?? []
        let selected = sameQuery && previous.indices.contains(index) ? previous[index] : nil
        let fallback = sameQuery || search == nil ? min(index, max(0, matches.count - 1)) : 0
        let next = selected.flatMap { matches.firstIndex(of: $0) } ?? fallback
        search = Search(conversationID: conversationID, query: query, revision: model.contentRevision, matches: matches)
        if index != next { index = next }
        // 翻页、流式更新和视图重挂载只更新计数。新查询或首个迟到的匹配才需要定位。
        guard (!sameQuery || previous.isEmpty), matches.indices.contains(next) else { return nil }
        return matches[next]
    }

    func step(_ direction: Int) -> String? {
        guard let matches = search?.matches, !matches.isEmpty else { return nil }
        index = (index + direction + matches.count) % matches.count
        return matches[index]
    }

    func matches(in model: TranscriptModel) -> [String] {
        let query = query.trimmingCharacters(in: .whitespacesAndNewlines)
        guard !query.isEmpty else { return [] }
        return model.items(for: .search).flatMap { item -> [TranscriptRow] in
            switch item {
            case .message(let row): return [row]
            case .work(let turn, let rows):
                guard !turn.workSteps.isEmpty else { return rows }
                let byMessage = Dictionary(rows.map { ($0.message.id, $0) }, uniquingKeysWith: { first, _ in first })
                return turn.workSteps.flatMap { step -> [TranscriptRow] in
                    switch step {
                    case .blocks(let range): return byMessage[range.messageId]?.slice(range).map { [$0] } ?? []
                    case .toolGroup(let group): return group.calls.compactMap { byMessage[$0.messageId]?.slice($0) }
                    }
                }
            }
        }.compactMap { TranscriptSearch.matches($0.message, query: query) ? $0.id : nil }
    }
}
