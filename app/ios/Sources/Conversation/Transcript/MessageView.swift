import SwiftUI

struct MessageView: View {
    let message: DeliveredMessage
    let blocks: [DeliveredBlock]
    @ObservedObject var model: ConversationModel
    var openLinked: (String, Bool) -> Void
    var openRemotePage: ((URL) -> Void)?
    /// User messages and final replies carry the hover bar; work steps do not.
    var showsActions = false
    /// A turn without work steps shows its execution details from its reply.
    var details: TranscriptTurn?
    var runtimeName: (String) -> String = { $0 }
    var usesUIKitAttachments = false
    var attachmentOffset = 0
    var readOnly = false
    var linkedActions: ((String) -> [UIAction])?
    /// The reasoning at the end of this row is the timeline's in-progress entry.
    var live = false
    @State private var hovering = false
    @State private var file: LinkedFileRequest?
    @State private var showingDetails = false
    @Environment(\.transcriptPointerHover) private var pointerHover

    private var isUser: Bool { message.role == .user || message.role == .client }
    private var copyText: String {
        blocks.compactMap { if case .text(let text) = $0 { return text }; return nil }.joined(separator: "\n\n")
    }
    private var edit: (() -> Void)? {
        guard showsActions, isUser, model.mayEdit(message.id) else { return nil }
        return { [model, id = message.id] in model.requestEdit(id) }
    }
    private var fork: (() -> Void)? {
        guard showsActions, !isUser, model.mayFork(message.id) else { return nil }
        return { [model, id = message.id] in model.requestFork(id) }
    }
    private var deletion: HistoryDeletion? {
        guard usesUIKitAttachments, showsActions, isUser else { return nil }
        return model.deletion(message.id)
    }


    var body: some View {
        let textSelection: TranscriptUserMessageTextSelection? = isUser && TranscriptUserMessageBubble.supports(blocks)
            ? TranscriptUserMessageTextSelection()
            : nil
        if showsActions {
            let edit = edit, fork = fork
            let row = VStack(alignment: isUser ? .trailing : .leading, spacing: 2) {
                content(edit: edit, fork: fork, textSelection: textSelection)
                if model.deletingHistory == message.id {
                    Label(L10n.text("正在删除消息…"), systemImage: "trash")
                        .font(.caption).foregroundStyle(.secondary)
                } else if let failure = model.historyDeletionFailure, failure.deletion.messageID == message.id {
                    VStack(alignment: .trailing, spacing: 3) {
                        Text(failure.detail).font(.caption).foregroundStyle(.red).multilineTextAlignment(.trailing)
                        Button(L10n.text("重试")) { model.deleteHistory(failure.deletion, scope: failure.scope) }
                            .font(.caption).buttonStyle(.bordered)
                    }
                }
                MessageActionRow(timestamp: message.timestampUnixMs, copy: { UIPasteboard.general.string = copyText },
                                 edit: usesUIKitAttachments ? nil : edit, fork: fork,
                                 details: details.map { _ in { showingDetails = true } }, visible: hovering,
                                 menu: messageActions(edit: edit, fork: fork, deletion: deletion, textSelection: textSelection),
                                 leading: !isUser)
                    .popover(isPresented: $showingDetails) {
                        if let details { TurnDetailsView(turn: details, runtimeName: runtimeName) }
                    }
            }
            .frame(maxWidth: .infinity, alignment: isUser ? .trailing : .leading)
            .contentShape(Rectangle())
            if pointerHover == nil { row.onHover { hovering = $0 } }
            else { row }
        } else {
            content(edit: nil, fork: nil, textSelection: textSelection)
        }
    }

    private func messageActions(edit: (() -> Void)?, fork: (() -> Void)?, deletion: HistoryDeletion?,
                                textSelection: TranscriptUserMessageTextSelection?) -> () -> [UIAction] {
        return {
            var actions = [UIAction(title: L10n.text("复制消息"), image: UIImage(systemName: "doc.on.doc")) { _ in
                UIPasteboard.general.string = copyText
            }]
            if let textSelection, textSelection.hasText { actions.append(textSelection.action()) }
            if let edit { actions.append(UIAction(title: L10n.text("编辑消息…"), image: UIImage(systemName: "pencil")) { _ in edit() }) }
            if let deletion {
                actions.append(UIAction(title: L10n.text("删除消息…"), image: UIImage(systemName: "trash"), attributes: .destructive) { _ in
                    model.historyDeletion = deletion
                })
            }
            if let fork { actions.append(UIAction(title: L10n.text("从此轮分叉…"), image: UIImage(systemName: "arrow.triangle.branch")) { _ in fork() }) }
            if details != nil { actions.append(UIAction(title: L10n.text("本轮执行详情"), image: UIImage(systemName: "info.circle")) { _ in showingDetails = true }) }
            return actions
        }
    }

    /// Kept on the model so find can open the details holding a match.
    private func disclosure(_ index: Int) -> Binding<Bool> {
        let key = TranscriptSearch.disclosureKey(message.id, attachmentOffset + index)
        return Binding(get: { model.expandedBlocks.contains(key) || model.findExpandedBlocks.contains(key) },
                       set: { open in if open { model.expandedBlocks.insert(key) } else { model.expandedBlocks.remove(key); model.findExpandedBlocks.remove(key) } })
    }

    /// The Mac's tool status symbols.
    private static func symbol(_ state: ToolState) -> String {
        switch state {
        case .running: "circle.dotted"
        case .failed: "exclamationmark.circle"
        case .pending: "circle"
        case .completed: "checkmark.circle"
        }
    }

    @ViewBuilder private func messageBlocks(edit: (() -> Void)?, fork: (() -> Void)?) -> some View {
        VStack(alignment: .leading, spacing: 10) {
            ForEach(Array(blocks.enumerated()), id: \.offset) { index, block in
                switch block {
                case .text(let text):
                    if isUser {
                        // A trailing newline typed before sending is not shown as an empty line.
                        TranscriptPlainText(text: text.trimmingCharacters(in: .whitespacesAndNewlines), primary: true)
                    }
                    else { TranscriptBlockText(text: text, kind: .assistantProse) }
                case .runtimeFailure(_, let detail, _): TranscriptPlainText(text: L10n.diagnostic(detail))
                case .notice(let text): TranscriptPlainText(text: L10n.diagnostic(text)).frame(maxWidth: .infinity, alignment: .leading)
                case .contextCompaction(let text): ContextCompactionView(text: text)
                case .reasoning(let summary, let payload):
                    // A summary without further text is a label only.
                    let empty = if case .inline("") = payload { true } else { false }
                    TranscriptDisclosure(title: summary.isEmpty ? L10n.text("思考") : summary, symbol: nil, expanded: empty ? nil : disclosure(index),
                                         live: live && index == blocks.lastIndex(where: { if case .reasoning = $0 { return true }; return false }))
                    if !empty && disclosure(index).wrappedValue {
                        PayloadView(payload: payload, messageID: message.id, model: model, kind: .reasoning)
                    }
                case .tool(_, let title, let state, let payload, let linked):
                    TranscriptDisclosure(title: transcriptToolTitle(title), symbol: Self.symbol(state), expanded: disclosure(index))
                    if disclosure(index).wrappedValue {
                        PayloadView(payload: payload ?? .inline(text: ""), messageID: message.id, model: model, kind: .toolOutput)
                            .frame(maxWidth: 560, alignment: .leading)
                    }
                    if let linked, !readOnly {
                        linkedButton(linked, title: L10n.text("打开会话"), symbol: "arrow.turn.down.right")
                    }
                case .file, .image:
                    if usesUIKitAttachments {
                        UIKitTranscriptAttachment(model: model, message: message, index: attachmentOffset + index)
                    } else {
                        AttachmentChip(message: message, block: block, model: model, index: attachmentOffset + index)
                    }
                case .agentSender(let id, let runtime, let title):
                    if readOnly { Text(L10n.text("{0}（{1}）", title, runtime)).font(.caption) }
                    else { linkedButton(id, title: L10n.text("{0}（{1}）", title, runtime), symbol: "arrow.turn.down.right") }
                }
            }
        }
        .padding(.horizontal, isUser ? 16 : 0)
        .padding(.vertical, isUser ? 10 : 0)
        .background {
            if isUser { RoundedRectangle(cornerRadius: 18).fill(Color(.secondarySystemFill)) }
        }
    }

    private func content(edit: (() -> Void)?, fork: (() -> Void)?,
                         textSelection: TranscriptUserMessageTextSelection?) -> some View {
        HStack(alignment: .top) {
            if isUser { Spacer(minLength: 80) }
            if isUser && TranscriptUserMessageBubble.supports(blocks) {
                TranscriptUserMessageBubble(blocks: blocks, message: message, model: model,
                                            attachmentOffset: attachmentOffset, textSelection: textSelection,
                                            actions: messageActions(edit: edit, fork: fork, deletion: deletion,
                                                                    textSelection: textSelection))
            } else { messageBlocks(edit: edit, fork: fork) }
            if !isUser { Spacer(minLength: 0) }
        }
        .environment(\.openURL, OpenURLAction { url in
            if let openRemotePage, PortForwardViewController.isLocalPage(url) {
                openRemotePage(url)
                return .handled
            }
            if let scheme = url.scheme?.lowercased(), ["https", "http", "mailto", "tel"].contains(scheme) {
                return .systemAction
            }
            if url.scheme == "cohub", url.host == "spaces",
               let conversation = model.snapshot?.conversation, let colon = conversation.id.firstIndex(of: ":") {
                let parts = url.pathComponents.filter { $0 != "/" }
                if parts.count == 3, parts[1] == "sessions" {
                    if readOnly { return .discarded }
                    openLinked("\(conversation.id[..<colon]):\(parts[0])/\(parts[2])", false)
                    return .handled
                }
            }
            file = LinkedFileRequest(href: transcriptOpenFileHref(url), message: message)
            return .handled
        })
        .sheet(item: $file) { request in LinkedFilePreview(request: request, model: model) }
    }

    @ViewBuilder private func linkedButton(_ id: String, title: String, symbol: String) -> some View {
        if let linkedActions {
            ConversationActionMenu(title: title, symbol: symbol) { linkedActions(id) }
        } else {
            Button { openLinked(id, false) } label: { Label(title, systemImage: symbol) }
                .font(.callout).buttonStyle(.borderless)
        }
    }
}

private struct ContextCompactionView: View {
    let text: String
    @State private var expanded = false
    var body: some View {
        let parts = contextCompactionParts(text)
        if let detail = parts.detail {
            VStack(alignment: .leading, spacing: 10) {
                TranscriptDisclosure(title: L10n.diagnostic(parts.status), symbol: nil, expanded: $expanded)
                if expanded { TranscriptBlockText(text: detail, kind: .contextCompactionDetail) }
            }
        } else {
            TranscriptPlainText(text: L10n.diagnostic(text)).frame(maxWidth: .infinity, alignment: .leading)
        }
    }
}

/// A tool's output or a model's reasoning, as the Mac shows them: plain
/// secondary text (output in the code font), not Markdown, so a script's
/// comments do not become headings. Content the core deferred loads when
/// the disclosure opens.
private struct PayloadView: View {
    let payload: MessagePayload
    let messageID: String
    @ObservedObject var model: ConversationModel
    let kind: TranscriptTextKind
    var body: some View {
        switch payload {
        case .inline(let text):
            TranscriptBlockText(text: text.isEmpty && kind == .toolOutput ? L10n.text("没有附加输出") : text, kind: kind)
        case .deferred(let bytes):
            Text(L10n.text("正在载入（{value}）…", ByteCountFormatter.string(fromByteCount: Int64(bytes), countStyle: .file)))
                .font(.callout).foregroundStyle(.secondary)
                .task(id: messageID) { await model.loadPayload(messageID) }
        }
    }
}

private struct TranscriptBlockText: View {
    let text: String
    let kind: TranscriptTextKind
    var body: some View {
        switch transcriptTextPresentation(for: kind) {
        case .markdown:
            MarkdownText(source: text)
        case .plain(let codeFont):
            TranscriptPlainText(text: text, codeFont: codeFont)
                .frame(maxWidth: .infinity, alignment: .leading)
        }
    }
}
