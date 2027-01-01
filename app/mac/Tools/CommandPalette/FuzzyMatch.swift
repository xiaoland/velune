import Foundation

enum FuzzyMatch {
    static func score(_ query: String, _ fields: [String]) -> Int? {
        let words = query.lowercased().split(whereSeparator: \.isWhitespace).map(String.init)
        guard !words.isEmpty else { return 0 }
        let texts = fields.map { $0.lowercased() }
        var total = 0
        for word in words {
            guard let best = texts.enumerated().compactMap({ index, text in score(word, text).map { $0 - index * 50 } }).max() else { return nil }
            total += best
        }
        return total
    }

    static func contiguous(_ query: String, _ text: String) -> Int? {
        let query = query.trimmingCharacters(in: .whitespacesAndNewlines)
        return query.isEmpty || !text.localizedCaseInsensitiveContains(query) ? nil : 0
    }

    private static func score(_ word: String, _ text: String) -> Int? {
        if text.hasPrefix(word) { return 3000 - text.count }
        if let range = text.range(of: word) { return 2000 - text.distance(from: text.startIndex, to: range.lowerBound) }
        var gaps = 0
        var index = text.startIndex
        for character in word {
            guard let found = text[index...].firstIndex(of: character) else { return nil }
            gaps += text.distance(from: index, to: found)
            index = text.index(after: found)
        }
        return 1000 - gaps
    }
}
