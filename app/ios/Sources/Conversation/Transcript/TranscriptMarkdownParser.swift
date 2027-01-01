import Foundation
import Markdown

extension TranscriptMarkdownModel {
    typealias Segment = TranscriptMarkdownSegment

    static func parse(_ source: String, imagePlaceholder: String = "image") -> TranscriptMarkdownModel {
        var builder = TranscriptMarkdownModelBuilder()
        var root = TranscriptMarkdownContext()
        root.imagePlaceholder = imagePlaceholder
        for child in parseTranscriptDocument(source).children {
            builder.add(child, context: root)
        }
        builder.finish()
        return TranscriptMarkdownModel(segments: builder.segments)
    }
}

private struct TranscriptMarkdownContext {
    var imagePlaceholder = "image"
    var bold = false
    var italic = false
    var strikethrough = false
    var code = false
    var link: String?
    var placement = TranscriptMarkdownPlacement()
}

private struct TranscriptMarkdownModelBuilder {
    var segments: [TranscriptMarkdownSegment] = []
    private var prose: [TranscriptMarkdownParagraph] = []

    mutating func finish() { flushProse() }

    mutating func add(_ markup: Markup, context: TranscriptMarkdownContext) {
        if let paragraph = markup as? Markdown.Paragraph {
            prose.append(TranscriptMarkdownParagraph(
                inlines: Self.inlineNodes(in: paragraph, context: context),
                headingLevel: nil,
                placement: context.placement
            ))
            return
        }
        if let heading = markup as? Markdown.Heading {
            prose.append(TranscriptMarkdownParagraph(
                inlines: Self.inlineNodes(in: heading, context: context),
                headingLevel: heading.level,
                placement: context.placement
            ))
            return
        }
        if let html = markup as? Markdown.HTMLBlock {
            prose.append(TranscriptMarkdownParagraph(
                inlines: [TranscriptMarkdownInline(text: html.rawHTML.hasSuffix("\n") ? String(html.rawHTML.dropLast()) : html.rawHTML)],
                headingLevel: nil,
                placement: context.placement
            ))
            return
        }
        if markup is Markdown.ThematicBreak {
            flushProse()
            segments.append(.thematicBreak(placement: context.placement))
            return
        }
        if let code = markup as? Markdown.CodeBlock {
            flushProse()
            // swift-markdown includes the fence line's final newline in the
            // literal. It is syntax rather than authored content; the Mac
            // renderer drops the same byte before display and copying.
            let source = code.code.hasSuffix("\n") ? String(code.code.dropLast()) : code.code
            segments.append(.code(language: code.language?.isEmpty == false ? code.language : nil, source: source,
                                  placement: context.placement))
            return
        }
        if let table = markup as? Markdown.Table {
            flushProse()
            segments.append(.table(Self.table(table, context: context), placement: context.placement))
            return
        }
        if let quote = markup as? Markdown.BlockQuote {
            var inner = context
            inner.placement.beginQuote()
            for child in quote.children {
                add(child, context: inner)
                inner.placement.consumeMarker()
            }
            return
        }
        if let unordered = markup as? Markdown.UnorderedList {
            addList(Array(unordered.listItems), orderedStart: nil, context: context)
            return
        }
        if let ordered = markup as? Markdown.OrderedList {
            addList(Array(ordered.listItems), orderedStart: Int(ordered.startIndex), context: context)
            return
        }
        for child in markup.children { add(child, context: context) }
    }

    private mutating func flushProse() {
        guard !prose.isEmpty else { return }
        segments.append(.prose(prose))
        prose = []
    }

    private mutating func addList(_ items: [Markdown.ListItem], orderedStart: Int?, context: TranscriptMarkdownContext) {
        if context.placement.marker != nil {
            prose.append(TranscriptMarkdownParagraph(inlines: [], placement: context.placement))
        }
        for (index, item) in items.enumerated() {
            var inner = context
            let marker: String
            if let checkbox = item.checkbox {
                marker = checkbox == .checked ? "☑" : "☐"
            } else if let orderedStart {
                marker = "\(orderedStart + index)."
            } else {
                marker = ["•", "◦", "▪"][inner.placement.listDepth % 3]
            }
            inner.placement.beginListItem(marker)
            if item.childCount == 0 {
                prose.append(TranscriptMarkdownParagraph(inlines: [], placement: inner.placement))
            }
            for child in item.children {
                add(child, context: inner)
                inner.placement.consumeMarker()
            }
        }
    }

    private static func table(_ table: Markdown.Table, context: TranscriptMarkdownContext) -> TranscriptMarkdownTable {
        func row(_ cells: LazyMapSequence<MarkupChildren, Markdown.Table.Cell>, header: Bool) -> TranscriptMarkdownTableRow {
            TranscriptMarkdownTableRow(header: header, cells: cells.map { inlineNodes(in: $0, context: context) })
        }
        var rows = [row(table.head.cells, header: true)]
        rows += table.body.rows.map { row($0.cells, header: false) }
        return TranscriptMarkdownTable(
            alignments: table.columnAlignments.map { alignment in
                switch alignment {
                case .left: .left
                case .center: .center
                case .right: .right
                default: nil
                }
            },
            rows: rows,
            markdown: table.format()
        )
    }

    private static func inlineNodes(in markup: Markup, context: TranscriptMarkdownContext) -> [TranscriptMarkdownInline] {
        var result: [TranscriptMarkdownInline] = []
        appendInline(markup, context: context, into: &result)
        return autolinkInlineText(result)
    }

    private static func appendInline(_ markup: Markup, context: TranscriptMarkdownContext, into result: inout [TranscriptMarkdownInline]) {
        func append(_ text: String, context: TranscriptMarkdownContext) {
            guard !text.isEmpty else { return }
            let next = TranscriptMarkdownInline(text: text, bold: context.bold, italic: context.italic,
                                                strikethrough: context.strikethrough, code: context.code, link: context.link)
            if var last = result.last,
               last.bold == next.bold, last.italic == next.italic, last.strikethrough == next.strikethrough,
               last.code == next.code, last.link == next.link {
                last.text += next.text
                result[result.count - 1] = last
            } else {
                result.append(next)
            }
        }

        if let text = markup as? Markdown.Text {
            append(text.string, context: context)
        } else if let code = markup as? Markdown.InlineCode {
            var inner = context
            inner.code = true
            append(code.code, context: inner)
        } else if markup is Markdown.SoftBreak {
            append(" ", context: context)
        } else if markup is Markdown.LineBreak {
            append("\n", context: context)
        } else if let html = markup as? Markdown.InlineHTML {
            let tag = html.rawHTML.trimmingCharacters(in: .whitespacesAndNewlines).lowercased()
            if tag.range(of: #"^</?br[\s/>]"#, options: .regularExpression) != nil {
                append("\n", context: context)
            } else {
                append(html.rawHTML, context: context)
            }
        } else if let strong = markup as? Markdown.Strong {
            var inner = context
            inner.bold = true
            for child in strong.children { appendInline(child, context: inner, into: &result) }
        } else if let emphasis = markup as? Markdown.Emphasis {
            var inner = context
            inner.italic = true
            for child in emphasis.children { appendInline(child, context: inner, into: &result) }
        } else if let strike = markup as? Markdown.Strikethrough {
            var inner = context
            inner.strikethrough = true
            for child in strike.children { appendInline(child, context: inner, into: &result) }
        } else if let link = markup as? Markdown.Link {
            var inner = context
            inner.link = link.destination
            for child in link.children { appendInline(child, context: inner, into: &result) }
        } else if let image = markup as? Markdown.Image {
            var inner = context
            // Display a link, never fetch an image URL from agent-written Markdown.
            inner.link = context.link ?? image.source
            let text = image.plainText.isEmpty ? (image.source ?? context.imagePlaceholder) : image.plainText
            append(text, context: inner)
        } else {
            for child in markup.children { appendInline(child, context: context, into: &result) }
        }
    }

    /// Bare URLs, email addresses and file references were clickable under
    /// MarkdownUI's GFM autolink extension. swift-markdown only parses angle-
    /// bracket autolinks, so split plain inline text here without touching
    /// existing links or inline code. The file rule is the Mac renderer's.
    private static func autolinkInlineText(_ inlines: [TranscriptMarkdownInline]) -> [TranscriptMarkdownInline] {
        let url = try? NSRegularExpression(pattern: #"(?<![\w@])(?:https?://|www\.)[^\s<>\[\]"`]+"#)
        let file = try? NSRegularExpression(pattern: #"(?<![\w:/])(?:/|~/)[^\s<>\[\]"`]+?:[0-9]+(?::[0-9]+)?(?=$|[\s),.;])"#)
        let email = try? NSRegularExpression(pattern: #"(?<![\w.+-])[\w.+-]+@[\w-]+(?:\.[\w-]+)+"#)
        var result = autolink(inlines, pattern: url) { text in
            text.hasPrefix("www.") ? "https://" + text.dropFirst(4) : text
        }
        result = autolink(result, pattern: file) { $0 }
        result = autolink(result, pattern: email) { "mailto:" + $0 }
        return result
    }

    private static func autolink(_ inlines: [TranscriptMarkdownInline], pattern: NSRegularExpression?,
                                 destination: (String) -> String) -> [TranscriptMarkdownInline] {
        guard let pattern else { return inlines }
        return inlines.flatMap { inline in
            guard inline.link == nil, !inline.code else { return [inline] }
            let text = inline.text as NSString
            let matches = pattern.matches(in: inline.text, range: NSRange(location: 0, length: text.length))
            guard !matches.isEmpty else { return [inline] }
            var pieces: [TranscriptMarkdownInline] = []
            var cursor = 0
            func appendPlain(_ range: NSRange) {
                guard range.length > 0 else { return }
                var plain = inline
                plain.text = text.substring(with: range)
                pieces.append(plain)
            }
            for match in matches {
                var range = match.range
                // GFM autolinks do not consume ordinary closing punctuation.
                // Keep balanced parentheses, but drop an unmatched final ')'.
                let trailingCharacters = "?!.,:;*_\"'。！？，；：”’】"
                while range.length > 0, let scalar = text.substring(with: NSRange(location: range.upperBound - 1, length: 1)).unicodeScalars.first,
                      trailingCharacters.unicodeScalars.contains(scalar) {
                    range.length -= 1
                }
                while range.length > 0, text.substring(with: NSRange(location: range.upperBound - 1, length: 1)) == ")",
                      text.substring(with: range).components(separatedBy: "(").count < text.substring(with: range).components(separatedBy: ")").count {
                    range.length -= 1
                }
                guard range.length > 0 else { continue }
                appendPlain(NSRange(location: cursor, length: match.range.location - cursor))
                var linked = inline
                linked.text = text.substring(with: range)
                linked.link = destination(linked.text)
                pieces.append(linked)
                appendPlain(NSRange(location: range.upperBound, length: match.range.upperBound - range.upperBound))
                cursor = match.range.upperBound
            }
            appendPlain(NSRange(location: cursor, length: text.length - cursor))
            return pieces
        }
    }

}
