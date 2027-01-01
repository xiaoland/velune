#if VELUNE_DEV_CHECKS
import AppKit
import VeluneTranscriptRendering

@MainActor func checkTranscriptMarkdown(fixtures: URL) {
    struct Sample: Decodable {
        let id, source, text: String
        let strong, emphasis, strike, code, links: [String]?
    }
    let data = try! Data(contentsOf: fixtures)
    let samples = try! JSONDecoder().decode([Sample].self, from: data)
    var failed = false
    for sample in samples {
        let segments = MarkdownAttributedRenderer.render(sample.source, typography: .current)
        var styles: [String: [String]] = [:]
        let text = segments.map { segment -> String in
            switch segment {
            case .code(_, _, let source, _): return source
            case .prose(let prose):
                let fullRange = NSRange(location: 0, length: prose.length)
                let text = prose.string as NSString
                func collect(_ name: String, _ key: NSAttributedString.Key, _ matches: (Any?) -> Bool) {
                    var ranges: [NSRange] = []
                    prose.enumerateAttribute(key, in: fullRange) { value, range, _ in
                        guard matches(value) else { return }
                        if let last = ranges.last, last.upperBound == range.location {
                            ranges[ranges.count - 1] = NSUnionRange(last, range)
                        } else { ranges.append(range) }
                    }
                    styles[name, default: []] += ranges.map { text.substring(with: $0) }
                }
                collect("strong", .font) { ($0 as? NSFont)?.fontDescriptor.symbolicTraits.contains(.bold) == true }
                collect("emphasis", .font) { ($0 as? NSFont)?.fontDescriptor.symbolicTraits.contains(.italic) == true }
                collect("strike", .strikethroughStyle) { ($0 as? Int ?? 0) != 0 }
                collect("code", .backgroundColor) { $0 as? NSColor == NSColor.quaternarySystemFill }
                prose.enumerateAttribute(.link, in: fullRange) { value, _, _ in
                    if let link = value as? String { styles["links", default: []].append(link) }
                    else if let link = value as? URL { styles["links", default: []].append(link.absoluteString.removingPercentEncoding ?? link.absoluteString) }
                }
                return prose.string
            }
        }.joined(separator: "\n")
        let expected = ["strong": sample.strong, "emphasis": sample.emphasis, "strike": sample.strike,
                        "code": sample.code, "links": sample.links]
        if text != sample.text || expected.contains(where: { styles[$0.key, default: []] != ($0.value ?? []) }) {
            failed = true
            FileHandle.standardError.write(Data("FAIL \(sample.id): \(text.debugDescription) \(styles)\n".utf8))
        }
    }
    if failed { exit(1) }
}
#endif
