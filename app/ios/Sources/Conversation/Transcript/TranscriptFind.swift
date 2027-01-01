import SwiftUI

/// The text find searches in a message, with the Mac's matching rules: case,
/// diacritics and width are ignored; work steps, tool output and reasoning
/// shown inline count.
enum TranscriptSearch {
    static func contains(_ text: String, _ query: String) -> Bool {
        text.range(of: query, options: [.caseInsensitive, .diacriticInsensitive, .widthInsensitive], locale: .current) != nil
    }

    static func texts(_ block: DeliveredBlock) -> [String] {
        switch block {
        case .text(let text), .notice(let text), .contextCompaction(let text): return [text]
        case .runtimeFailure(let failure, let detail, _): return [failure.title, detail]
        case .reasoning(let summary, let payload):
            if case .inline(let detail) = payload { return [summary, detail] }
            return [summary]
        case .tool(_, let title, _, let output, _):
            if case .inline(let detail)? = output { return [title, detail] }
            return [title]
        case .agentSender(_, let runtime, let title): return [runtime, title]
        case .file, .image: return []
        }
    }

    static func matches(_ blocks: [DeliveredBlock], _ query: String) -> Bool {
        blocks.contains { texts($0).contains { contains($0, query) } }
    }

    /// Names a tool or reasoning block's disclosure among the blocks a row
    /// shows, so find can open the one holding a match.
    static func disclosureKey(_ messageID: String, _ index: Int) -> String { "\(messageID)#\(index)" }

    static func disclosureKeys(_ messageID: String, _ blocks: [DeliveredBlock], _ query: String, offset: Int = 0) -> [String] {
        blocks.enumerated().compactMap { index, block in
            switch block {
            case .tool, .reasoning: texts(block).contains { contains($0, query) } ? disclosureKey(messageID, offset + index) : nil
            default: nil
            }
        }
    }
}

/// A tab's search through its conversation: kept with the conversation's
/// model, so switching away and back finds it as left.
@MainActor final class TranscriptFind: ObservableObject {
    @Published var shown = false
    @Published var query = ""
    /// The match shown, among the matches in the conversation's order.
    @Published var index = 0
    /// The field takes the focus when this changes.
    @Published var focusRequest = 0

    func show() { shown = true; focusRequest &+= 1 }

    /// The transcript rows holding a match, in order: a message, or, as on
    /// the Mac, each matching step of a turn's work (`step:` and its id).
    func matches(in model: ConversationModel) -> [String] {
        let query = query.trimmingCharacters(in: .whitespacesAndNewlines)
        guard !query.isEmpty, let snapshot = model.snapshot else { return [] }
        let turns = Dictionary(snapshot.transcriptTurns.map { ($0.id, $0) }, uniquingKeysWith: { first, _ in first })
        let replies = Dictionary(snapshot.transcriptTurns.flatMap(\.segments).compactMap(\.reply).map { ($0.id, $0) },
                                 uniquingKeysWith: { first, _ in first })
        return snapshot.transcriptItems.flatMap { item -> [String] in
            switch item {
            case .message(let id, let messageID):
                guard let message = model.message(messageID) else { return [] }
                let reply = replies[id]
                return TranscriptSearch.matches(transcriptBlocks(message, reply: reply), query) ? [id] : []
            case .work(let turnID, let segmentID):
                guard let turn = turns[turnID]?.workPresentation(segmentID) else { return [] }
                return turn.workRanges.compactMap { range in
                    guard let message = model.message(range.messageId) else { return nil }
                    return TranscriptSearch.matches(range.blocks(in: message), query) ? range.findID : nil
                }
            }
        }
    }

    /// Shows a match: a step opens its turn's work and the details holding
    /// the text, then scrolls once they are laid out.
    func reveal(_ row: String, in model: ConversationModel) {
        guard row.hasPrefix("step:") else { return model.jump(to: row) }
        openWork(for: row, in: model)
        model.jump(to: row)
    }

    func openWork(for row: String, in model: ConversationModel) {
        model.findExpandedBlocks = []
        guard row.hasPrefix("step:"), let snapshot = model.snapshot else { return }
        guard let range = snapshot.transcriptTurns.lazy.flatMap(\.workRanges).first(where: { $0.findID == row }),
              let message = model.message(range.messageId) else { return }
        let query = query.trimmingCharacters(in: .whitespacesAndNewlines)
        model.findExpandedBlocks.formUnion(TranscriptSearch.disclosureKeys(range.messageId, range.blocks(in: message), query, offset: Int(range.start)))
    }
}

/// The find bar over a transcript. Return goes to the next match, ⇧Return
/// to the previous, ⌘G and ⇧⌘G too; Escape or Done closes it. A match in a
/// turn's work opens that work.
struct TranscriptFindBar: View {
    @ObservedObject var model: ConversationModel
    @ObservedObject var find: TranscriptFind
    @FocusState private var focused: Bool

    var body: some View {
        let matches = find.matches(in: model)
        HStack(spacing: 6) {
            Image(systemName: "magnifyingglass").foregroundStyle(.secondary)
            TextField(model.hasOlderHistory ? L10n.text("在已加载消息中查找") : L10n.text("在会话中查找"), text: $find.query)
                .textFieldStyle(.plain).focused($focused).frame(minWidth: 140, maxWidth: 220)
                .autocorrectionDisabled().textInputAutocapitalization(.never)
                .submitLabel(.search)
                .onSubmit { step(1, in: matches); focused = true }
                .onKeyPress(.return, phases: .down) { press in
                    guard press.modifiers.contains(.shift) else { return .ignored }
                    step(-1, in: matches); return .handled
                }
                .onKeyPress(.escape) { find.shown = false; return .handled }
                .accessibilityIdentifier("transcriptFind")
            Text(status(matches)).font(.callout).foregroundStyle(.secondary).monospacedDigit()
            Button { step(-1, in: matches) } label: { Image(systemName: "chevron.up").frame(width: 26, height: 26) }
                .keyboardShortcut("g", modifiers: [.command, .shift])
                .help(L10n.text("上一个（⇧⌘G）")).accessibilityLabel(L10n.text("上一个")).disabled(matches.isEmpty)
            Button { step(1, in: matches) } label: { Image(systemName: "chevron.down").frame(width: 26, height: 26) }
                .keyboardShortcut("g", modifiers: .command)
                .help(L10n.text("下一个（⌘G）")).accessibilityLabel(L10n.text("下一个")).disabled(matches.isEmpty)
            Button(L10n.text("完成")) { find.shown = false }
        }
        .buttonStyle(.borderless)
        .padding(.leading, 14).padding(.trailing, 10).frame(height: 40)
        .floatingSurface(Capsule())
        .task(id: find.focusRequest) { focused = true }
        .onAppear { if !matches.isEmpty { show(matches[min(find.index, matches.count - 1)]) } }
        // Later updates can add or remove matches: keep the one shown when it remains.
        .onChange(of: matches) { previous, values in
            let selected = previous.indices.contains(find.index) ? previous[find.index] : nil
            find.index = selected.flatMap { values.firstIndex(of: $0) } ?? 0
        }
        // A new query starts at its first match.
        .onChange(of: find.query) { _, _ in
            find.index = 0
            if let first = find.matches(in: model).first { show(first) }
        }
    }

    private func status(_ matches: [String]) -> String {
        if find.query.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty { return "" }
        return matches.isEmpty ? L10n.text("无结果") : "\(min(find.index, matches.count - 1) + 1)/\(matches.count)"
    }

    private func step(_ direction: Int, in matches: [String]) {
        guard !matches.isEmpty else { return }
        find.index = (min(find.index, matches.count - 1) + direction + matches.count) % matches.count
        show(matches[find.index])
    }

    private func show(_ row: String) { find.reveal(row, in: model) }
}

/// Shows the bar while the tab searches; its own view, since the model does
/// not publish the search's state.
struct TranscriptFindHost: View {
    @ObservedObject var model: ConversationModel
    @ObservedObject var find: TranscriptFind
    var body: some View {
        if find.shown {
            TranscriptFindBar(model: model, find: find)
                .padding(.horizontal, 16).padding(.vertical, 8)
                .frame(maxWidth: .infinity, alignment: .trailing)
                .transition(.opacity)
        }
    }
}

extension View {
    /// Room for the find bar above the transcript. On iPadOS 26 the bar
    /// floats as glass and the transcript fades under it as under the
    /// toolbar; before, it is a strip of its own so text does not show
    /// through beside the field.
    @ViewBuilder func findBar<Bar: View>(@ViewBuilder _ bar: () -> Bar) -> some View {
        if #available(iOS 26, *) {
            safeAreaBar(edge: .top, spacing: 0, content: bar)
        } else {
            safeAreaInset(edge: .top, spacing: 0) {
                bar().background(Color(.systemBackground)).overlay(alignment: .bottom) { Divider() }
            }
        }
    }
}
