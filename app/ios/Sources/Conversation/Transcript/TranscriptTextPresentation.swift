import Foundation

enum TranscriptTextKind: Equatable {
    case assistantProse
    case reasoning
    case toolOutput
    case contextCompactionDetail
}

enum TranscriptTextPresentation: Equatable {
    case markdown
    case plain(codeFont: Bool)
}

/// Assistant prose is the only transcript text shaped as Markdown. Tool-shaped
/// content keeps its original text: scripts and compaction summaries must not
/// become headings or lists just because they contain Markdown punctuation.
func transcriptTextPresentation(for kind: TranscriptTextKind) -> TranscriptTextPresentation {
    switch kind {
    case .assistantProse: return .markdown
    case .reasoning, .contextCompactionDetail: return .plain(codeFont: false)
    case .toolOutput: return .plain(codeFont: true)
    }
}
