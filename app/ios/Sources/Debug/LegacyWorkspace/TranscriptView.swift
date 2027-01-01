#if DEBUG
import SwiftUI

struct TranscriptView: View {
    @ObservedObject var model: ConversationModel
    var openLinked: (String, Bool) -> Void = { _, _ in }
    var runtimeName: (String) -> String = { $0 }
    var loadOlder: () -> Void
    var didDisplayRead: (ConversationReference) -> Void = { _ in }
    var body: some View {
        let read = model.snapshot?.localReadPresentation
        LazyVStack(alignment: .leading, spacing: 20) {
            if model.loading && model.target.conversation != nil {
                ProgressView(L10n.text("读取会话…")).padding(.top, 40).frame(minWidth: 0, maxWidth: .infinity)
            }
            if model.hasOlderHistory {
                VStack(spacing: 6) {
                    if let failure = model.historyFailure {
                        Text(failure).font(.caption).foregroundStyle(.secondary)
                    }
                    if model.historyNeedsRefresh || model.historyFailure != nil {
                        Button(action: loadOlder) {
                            Label(model.historyNeedsRefresh ? L10n.text("重新读取历史") : L10n.text("重试"), systemImage: "arrow.clockwise")
                        }
                        .buttonStyle(.borderless).disabled(model.loadingOlderHistory)
                        .accessibilityIdentifier("loadOlderHistory")
                        .frame(minHeight: 32)
                    } else {
                        ProgressView().controlSize(.small).accessibilityLabel(L10n.text("正在读取更早消息"))
                            .accessibilityIdentifier("loadOlderHistory")
                            .frame(minHeight: 32)
                            .task(id: OlderHistoryTrigger(firstRow: model.snapshot?.transcriptItems.first?.rowID,
                                                          ready: !model.loadingOlderHistory)) {
                                if !model.loadingOlderHistory { loadOlder() }
                            }
                    }
                }.frame(minWidth: 0, maxWidth: .infinity)
            }
            ForEach(model.snapshot?.transcriptItems ?? [], id: \.rowID) { item in
                TranscriptRow(model: model, item: item, openLinked: openLinked, runtimeName: runtimeName)
                    .modifier(ReadVisibility(reference: read?.rowID == item.rowID ? read?.reference : nil, report: didDisplayRead))
                    .transcriptColumn()
            }
            if let sending = model.composer.sending {
                HStack { Spacer(); VStack(alignment: .trailing) { Text(sending); Text(L10n.text("发送中")).font(.caption).foregroundStyle(.secondary) } }
                    .transcriptColumn()
            }
            if let workStatus = model.transcriptWorkStatus {
                TranscriptWorkStatusRow(workStatus: workStatus).transcriptColumn()
            }
            Color.clear.frame(height: 1).id("bottom")
        }.scrollTargetLayout()
    }
}

private struct ReadVisibility: ViewModifier {
    let reference: ConversationReference?
    let report: (ConversationReference) -> Void
    @State private var visible = false

    func body(content: Content) -> some View {
        if let reference {
            content.overlay(alignment: .bottom) {
                Color.clear
                    .frame(height: 1)
                    .accessibilityHidden(true)
                    .onScrollVisibilityChange(threshold: .leastNonzeroMagnitude) { visible in
                        self.visible = visible
                        if visible { report(reference) }
                    }
            }
            .onChange(of: reference) { _, next in if visible { report(next) } }
            .onDisappear { visible = false }
        } else {
            content
        }
    }
}

private struct OlderHistoryTrigger: Equatable {
    let firstRow: String?
    let ready: Bool
}

private extension View {
    /// A transcript row: the reading column (at most 920 wide, inset 28)
    /// centred in a row exactly as wide as the scroll view. Rows are the
    /// scroll targets; when one was narrower than the content, a jump to it
    /// aligned its own edge and left the transcript scrolled sideways by the
    /// inset. A row never widens the content either: what overflows the
    /// column stays inside its row.
    func transcriptColumn() -> some View {
        padding(.horizontal, 28)
            .frame(maxWidth: 920, alignment: .leading)
            .frame(minWidth: 0, maxWidth: .infinity)
    }
}
#endif
