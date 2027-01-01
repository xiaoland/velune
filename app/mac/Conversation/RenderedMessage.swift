import AppKit
import VeluneBindings
import VeluneTranscriptRendering

extension MarkdownAttributedRenderer {
    static func render(_ source: String, typography: TranscriptTypography) -> [MarkdownSegment] {
        render(source, typography: typography, imagePlaceholder: L10n.text("图片"))
    }
}

func contextCompactionParts(_ text: String) -> (status: String, detail: String?) {
    guard let newline = text.firstIndex(where: \.isNewline) else { return (text, nil) }
    let detail = String(text[text.index(after: newline)...].drop(while: \.isNewline))
    guard !detail.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty else { return (text, nil) }
    return (String(text[..<newline]), detail)
}

final class RenderedMessage: @unchecked Sendable {
    enum Block {
        case text(NSAttributedString)
        case code(language: String?, text: NSAttributedString, source: String, indent: CGFloat)
        case disclosure(key: String, title: String, symbol: String?, detail: NSAttributedString?, detailMaxWidth: CGFloat?)
        case attachment(TranscriptAttachment)
    }
    let role: MessageRole
    var clientSide: Bool { role == .user || role == .client }
    let blocks: [Block]
    let copiedText: String
    let timestamp: Int64?

    init(_ message: DeliveredMessage) {
        role = message.role
        timestamp = message.timestampUnixMs
        copiedText = message.role == .system ? "" : message.copiedText.trimmingCharacters(in: .whitespacesAndNewlines)
        let alignment: NSTextAlignment = .natural
        blocks = message.blocks.enumerated().flatMap { index, block -> [Block] in
            switch block {
            case .text(let text):
                guard message.role == .assistant else { return [.text(TranscriptTypography.current.plain(text, alignment: alignment))] }
                return MarkdownAttributedRenderer.render(text, typography: .current).map { segment in
                    switch segment {
                    case .prose(let text): return .text(text)
                    case .code(let language, let text, let source, let indent): return .code(language: language, text: text, source: source, indent: indent)
                    }
                }
            case .notice(let notice):
                let text = L10n.diagnostic(notice)
                if message.role == .system, message.id.hasPrefix("cohub-fork-origin:"),
                   let markdown = try? AttributedString(markdown: text, options: .init(interpretedSyntax: .inlineOnlyPreservingWhitespace)) {
                    let rendered = NSMutableAttributedString(attributedString: NSAttributedString(markdown))
                    rendered.addAttributes([
                        .font: TranscriptTypography.current.callout,
                        .foregroundColor: NSColor.secondaryLabelColor,
                        .paragraphStyle: TranscriptTypography.current.paragraph(alignment: alignment),
                    ], range: NSRange(location: 0, length: rendered.length))
                    return [.text(rendered)]
                }
                return [.text(TranscriptTypography.current.plain(text, font: TranscriptTypography.current.callout, color: .secondaryLabelColor, alignment: alignment))]
            case .contextCompaction(let text):
                let parts = contextCompactionParts(text)
                let status = L10n.diagnostic(parts.status)
                guard let detail = parts.detail else {
                    return [.text(TranscriptTypography.current.plain(status, font: TranscriptTypography.current.callout, color: .secondaryLabelColor, alignment: alignment))]
                }
                return [.disclosure(key: Self.disclosureKey(block, at: index)!, title: status, symbol: nil,
                    detail: TranscriptTypography.current.plain(detail, font: TranscriptTypography.current.callout, color: .secondaryLabelColor), detailMaxWidth: nil)]
            case .runtimeFailure(let failure, let detail, let retry):
                let title = failure.title
                return [.disclosure(key: "failure:\(index)", title: title, symbol: retry == .recovered ? "checkmark.circle" : "exclamationmark.circle", detail: TranscriptTypography.current.plain(L10n.diagnostic(detail), font: TranscriptTypography.current.callout, color: .secondaryLabelColor), detailMaxWidth: 560)]
            case .reasoning(let summary, let text):
                let detail: NSAttributedString? = if case .inline("") = text { nil } else { Self.detail(text, font: TranscriptTypography.current.callout, empty: "") }
                return [.disclosure(key: Self.disclosureKey(block, at: index)!, title: summary, symbol: nil, detail: detail, detailMaxWidth: nil)]
            case .tool(_, let title, let state, let output, let conversation):
                let symbol = switch state {
                case .running: "circle.dotted"
                case .failed: "exclamationmark.circle"
                case .pending: "circle"
                case .completed: "checkmark.circle"
                }
                let disclosure = Block.disclosure(key: Self.disclosureKey(block, at: index)!, title: DeliveredBlock.toolTitle(title), symbol: symbol,
                                                  detail: Self.detail(output ?? .inline(text: ""), font: TranscriptTypography.current.code, empty: L10n.text("没有附加输出")), detailMaxWidth: 560)
                guard let conversation else { return [disclosure] }
                return [disclosure, .text(Self.conversationLink(L10n.text("打开会话"), conversation: conversation, alignment: .natural))]
            case .agentSender(let conversationID, let runtimeName, let title):
                let shortTitle = title.count > 40 ? String(title.prefix(40)) + "…" : title
                return [.text(Self.conversationLink(L10n.text("来自 {0} 会话「{1}」", runtimeName, shortTitle), conversation: conversationID, alignment: .natural))]
            case .image(let mediaType, .path(let path)):
                return [.attachment(TranscriptAttachment(blockIndex: index, name: URL(fileURLWithPath: path).lastPathComponent, content: .imageFile(path), mediaType: mediaType))]
            case .image(let mediaType, .data(.inline(let data))):
                return [.attachment(TranscriptAttachment(blockIndex: index, name: L10n.text("图片"), content: .imageData(data), mediaType: mediaType))]
            case .image(let mediaType, .data(.deferred)):
                return [.attachment(TranscriptAttachment(blockIndex: index, name: L10n.text("图片"), content: .imagePending, mediaType: mediaType))]
            case .file(let path, _):
                return [.attachment(TranscriptAttachment(blockIndex: index, name: URL(fileURLWithPath: path).lastPathComponent, content: .file(path), mediaType: nil))]
            }
        }
    }
}

extension RenderedMessage {
    static func disclosureKey(_ block: DeliveredBlock, at index: Int) -> String? {
        switch block {
        case .reasoning: return "reasoning:\(index)"
        case .tool(let id, _, _, _, _): return "tool:" + (id ?? String(index))
        case .runtimeFailure: return "failure:\(index)"
        case .contextCompaction: return "compaction:\(index)"
        case .text, .notice, .image, .file, .agentSender: return nil
        }
    }
    static func deferredDisclosureKeys(_ message: DeliveredMessage) -> Set<String> {
        Set(message.blocks.enumerated().compactMap { index, block in
            switch block {
            case .reasoning(_, .deferred), .tool(_, _, _, .deferred?, _): return disclosureKey(block, at: index)
            case .text, .notice, .contextCompaction, .runtimeFailure, .reasoning(_, .inline), .tool, .image, .file, .agentSender: return nil
            }
        })
    }
    static func conversationLink(_ label: String, conversation: String, alignment: NSTextAlignment) -> NSAttributedString {
        let text = NSMutableAttributedString(attributedString: TranscriptTypography.current.plain(label, font: TranscriptTypography.current.callout, alignment: alignment))
        text.addAttribute(.link, value: TranscriptConversationLink.url(conversation), range: NSRange(location: 0, length: text.length))
        return text
    }
    private static func detail(_ payload: MessagePayload, font: NSFont, empty: String) -> NSAttributedString {
        let text = switch payload {
        case .inline(let text): text.isEmpty ? empty : text
        case .deferred(let bytes): L10n.text("正在载入（{value}）…", ByteCountFormatter.string(fromByteCount: Int64(bytes), countStyle: .file))
        }
        return TranscriptTypography.current.plain(text, font: font, color: .secondaryLabelColor)
    }
}

struct TranscriptAttachment: Sendable, Equatable {
    enum Content: Sendable, Equatable {
        case imageFile(String)
        case imageData(String)
        case imagePending
        case file(String)
    }
    let blockIndex: Int
    let name: String
    let content: Content
    let mediaType: String?

    var isImage: Bool {
        if case .file = content { return false }
        return true
    }
}

struct TurnSettingsSummary: Equatable, Sendable {
    struct Part: Equatable, Sendable {
        let label: String
        let value: String
        let exact: String?

        init(label: String, value: String, exact: String? = nil) {
            self.label = label
            self.value = value
            self.exact = exact
        }
    }
    let parts: [Part]
    let brief: String
    let usage: [Part]
}
