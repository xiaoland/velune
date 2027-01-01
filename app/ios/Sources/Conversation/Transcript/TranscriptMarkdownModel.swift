import Foundation

/// The platform-neutral structure extracted from Markdown before UIKit lays it
/// out. Continuous prose stays continuous across paragraphs, headings, quotes
/// and list items; code blocks and tables become independent selectable units.
struct TranscriptMarkdownModel: Equatable, Sendable {
    var segments: [TranscriptMarkdownSegment]
}

enum TranscriptMarkdownSegment: Equatable, Sendable {
    case prose([TranscriptMarkdownParagraph])
    case code(language: String?, source: String, placement: TranscriptMarkdownPlacement)
    case table(TranscriptMarkdownTable, placement: TranscriptMarkdownPlacement = .init())
    case thematicBreak(placement: TranscriptMarkdownPlacement)
}

struct TranscriptMarkdownPlacement: Equatable, Sendable {
    var listDepth = 0
    var quoteGuides: [Int] = []
    var marker: String?
    var markerIndent: Int?
    var indent: Int { listDepth * 24 + quoteGuides.count * 18 }

    mutating func beginQuote() {
        quoteGuides.append(indent)
    }

    mutating func beginListItem(_ label: String) {
        marker = label
        markerIndent = indent
        listDepth += 1
    }

    mutating func consumeMarker() {
        marker = nil
        markerIndent = nil
    }
}

struct TranscriptMarkdownParagraph: Equatable, Sendable {
    var inlines: [TranscriptMarkdownInline]
    var headingLevel: Int?
    var placement: TranscriptMarkdownPlacement = .init()
}

struct TranscriptMarkdownInline: Equatable, Sendable {
    var text: String
    var bold = false
    var italic = false
    var strikethrough = false
    var code = false
    var link: String?
}

struct TranscriptMarkdownTable: Equatable, Sendable {
    var alignments: [TranscriptMarkdownTableAlignment?]
    var rows: [TranscriptMarkdownTableRow]
    var markdown: String
}

struct TranscriptMarkdownTableRow: Equatable, Sendable {
    var header: Bool
    var cells: [[TranscriptMarkdownInline]]
}

enum TranscriptMarkdownTableAlignment: Equatable, Sendable {
    case left
    case center
    case right
}
