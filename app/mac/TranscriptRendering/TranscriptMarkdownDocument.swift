import Foundation
import Markdown
#if canImport(VeluneBindings)
import VeluneBindings
#endif

func parseTranscriptDocument(_ source: String) -> Document {
    guard let prepared = prepareTranscriptMarkdown(source: source) else { return Document(parsing: source) }
    let document = Document(parsing: prepared.source)
    var remover = MarkdownGuardRemover(marker: prepared.marker)
    return remover.visit(document) as? Document ?? document
}

private struct MarkdownGuardRemover: MarkupRewriter {
    let marker: String

    mutating func visitText(_ text: Markdown.Text) -> Markup? {
        guard text.string.contains(marker) else { return text }
        let cleaned = text.string.replacingOccurrences(of: marker, with: "")
        return cleaned.isEmpty ? nil : Markdown.Text(cleaned)
    }
}
