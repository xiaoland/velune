import SwiftUI

enum TranscriptWorkRow: Equatable {
    case group(TranscriptToolGroup)
    case step(TranscriptBlockRange, isCall: Bool)
}

/// One row of the transcript: a message, or a turn's work with its steps.
struct TranscriptRow: View {
    @ObservedObject var model: ConversationModel
    let item: TranscriptItem
    var openLinked: (String, Bool) -> Void = { _, _ in }
    var openRemotePage: ((URL) -> Void)?
    var runtimeName: (String) -> String = { $0 }
    var workRow: TranscriptWorkRow?
    var forceOpen = false
    var inlineWork = true
    var usesUIKitAttachments = false
    var readOnly = false
    var linkedActions: ((String) -> [UIAction])?
    // 「查看变更」已挂起，见 DESIGN.md「工作状态」。
    private static let toolChangeReviewEnabled = false
    @State private var edits: [TranscriptToolEdit] = []
    @State private var showingEdits = false
    var body: some View {
        Group { switch item {
        case .message(let id, let messageID):
            if let message = model.message(messageID) {
                let turns = model.snapshot?.transcriptTurns ?? []
                let reply = turns.flatMap(\.segments).compactMap(\.reply).first { $0.id == id }
                let detailTurn = turns.first { turn in
                    guard let segment = turn.segments.last, segment.showsTurnDetails, segment.workMessageIds.isEmpty else { return false }
                    return segment.reply?.id == id || (segment.reply == nil && turn.userMessageId == messageID)
                }
                MessageView(message: message, blocks: transcriptBlocks(message, reply: reply), model: model, openLinked: openLinked, openRemotePage: openRemotePage, showsActions: !readOnly,
                            details: detailTurn.flatMap { $0.hasDetails ? $0 : nil }, runtimeName: runtimeName,
                            usesUIKitAttachments: usesUIKitAttachments,
                            attachmentOffset: Int(reply?.start ?? 0),
                            readOnly: readOnly, linkedActions: linkedActions)
            }
        case .work(let turnID, let segmentID):
            if let turn = model.snapshot?.transcriptTurns.first(where: { $0.id == turnID })?.workPresentation(segmentID) {
                Group {
                    switch workRow {
                    case .group(let group):
                        groupRow(group, turn: turn)
                    case .step(let range, let isCall):
                        workStep(range).padding(.leading, isCall ? 16 : 0)
                    case nil:
                        let hasWork = !turn.workMessageIds.isEmpty
                        let expanded = Binding(get: { forceOpen || model.showsWork(turn) }, set: { open in
                            model.setWork(turn, expanded: open)
                        })
                        let heading = model.workHeading(turn, collapsed: !expanded.wrappedValue)
                        let liveReasoning = if case .step? = turn.live { true } else { false }
                        VStack(alignment: .leading, spacing: 14) {
                            TranscriptDisclosure(title: L10n.transcriptSummary(!expanded.wrappedValue ? turn.workStatus : [], prefix: heading.title),
                                                 symbol: heading.symbol, expanded: hasWork ? expanded : nil,
                                                 live: liveReasoning && !expanded.wrappedValue) {
                                if Self.toolChangeReviewEnabled {
                                    changesButton(turn.workSteps.flatMap {
                                        if case .toolGroup(let group) = $0 { return group.edits }
                                        return []
                                    }, turn: turn)
                                }
                                if turn.segment.showsTurnDetails && turn.turn.hasDetails { TurnSettingsBrief(turn: turn.turn, runtimeName: runtimeName) }
                            }
                            if inlineWork && hasWork && expanded.wrappedValue {
                                ForEach(turn.workSteps, id: \.rowID) { step in
                                    switch step {
                                    case .blocks(let range): workStep(range)
                                    case .toolGroup(let group): groupRow(group, turn: turn)
                                    }
                                }
                            }
                        }
                    }
                }
                .padding(.vertical, 4)
            }
        } }
    }

    @ViewBuilder private func changesButton(_ changes: [TranscriptToolEdit], turn: TranscriptWorkPresentation) -> some View {
        if !changes.isEmpty {
            Button(L10n.text("查看变更")) { edits = changes; showingEdits = true }
                .buttonStyle(.plain)
                .confirmationDialog(L10n.text("查看变更"), isPresented: $showingEdits, titleVisibility: .visible) {
                    ForEach(edits, id: \.call.id) { edit in
                        Button(edit.paths.isEmpty ? L10n.text("文件修改") : edit.paths.joined(separator: L10n.text("、"))) {
                            model.setWork(turn, expanded: true)
                            if let group = turn.workSteps.first(where: {
                                if case .toolGroup(let group) = $0 { return group.calls.contains(edit.call) }
                                return false
                            }), case .toolGroup(let group) = group {
                                model.expandedToolGroups.insert(group.id)
                            }
                            model.expandedBlocks.insert(TranscriptSearch.disclosureKey(edit.call.messageId, Int(edit.call.start)))
                            model.jump(to: edit.call.findID)
                        }
                    }
                }
        }
    }

    @ViewBuilder private func groupRow(_ group: TranscriptToolGroup, turn: TranscriptWorkPresentation) -> some View {
        let status = group.waitingApproval > 0 || group.failed > 0 || group.declined > 0 || group.interrupted > 0
        let open = Binding(get: {
            model.expandedToolGroups.contains(group.id) || forceOpen
        }, set: { open in
            if open { model.expandedToolGroups.insert(group.id) } else { model.expandedToolGroups.remove(group.id) }
        })
        VStack(alignment: .leading, spacing: 10) {
            TranscriptDisclosure(title: L10n.transcriptSummary(group.summary),
                                 symbol: status ? "exclamationmark.circle" : nil, expanded: open,
                                 live: !group.activeCallIds.isEmpty) {
                if Self.toolChangeReviewEnabled {
                    changesButton(group.edits, turn: turn)
                }
            }
            if inlineWork && open.wrappedValue {
                ForEach(group.calls, id: \.id) { range in
                    workStep(range)
                }
                .padding(.leading, 16)
            }
        }
    }

    @ViewBuilder private func workStep(_ range: TranscriptBlockRange) -> some View {
        if let message = model.message(range.messageId) {
            MessageView(message: message, blocks: range.blocks(in: message),
                        model: model, openLinked: openLinked, openRemotePage: openRemotePage, usesUIKitAttachments: usesUIKitAttachments,
                        attachmentOffset: Int(range.start), readOnly: readOnly, linkedActions: linkedActions,
                        live: model.isLiveStep(range.id))
        }
    }
}

extension TranscriptWorkStep {
    var rowID: String {
        switch self {
        case .blocks(let range): range.id
        case .toolGroup(let group): group.id
        }
    }

    var ranges: [TranscriptBlockRange] {
        switch self {
        case .blocks(let range): [range]
        case .toolGroup(let group): group.calls
        }
    }
}

extension TranscriptBlockRange {
    var findID: String { "step:" + id }

    func blocks(in message: DeliveredMessage) -> [DeliveredBlock] {
        let lower = min(Int(start), message.blocks.count)
        let upper = min(Int(end), message.blocks.count)
        return lower < upper ? Array(message.blocks[lower..<upper]) : []
    }
}

struct TranscriptWorkPresentation {
    let turn: TranscriptTurn
    let segment: TranscriptSegment
    var id: String { segment.id }
    var workMessageIds: [String] { segment.workMessageIds }
    var workSteps: [TranscriptWorkStep] { segment.workSteps }
    var workStatus: [TranscriptSummaryPart] { segment.workStatus }
    var live: TranscriptLive? { segment.live }
    var isRunning: Bool { segment.isRunning }
    var outcome: TurnOutcome? { segment.showsTurnDetails ? turn.outcome : .completed }
    var durationMs: UInt64? { segment.showsTurnDetails ? turn.durationMs : nil }
    var workRanges: [TranscriptBlockRange] { workSteps.flatMap(\.ranges) }
}

extension TranscriptTurn {
    var workRanges: [TranscriptBlockRange] { segments.flatMap { $0.workSteps.flatMap(\.ranges) } }
    func workPresentation(_ id: String) -> TranscriptWorkPresentation? {
        segments.first { $0.id == id }.map { TranscriptWorkPresentation(turn: self, segment: $0) }
    }
}

extension TranscriptItem {
    var rowID: String {
        switch self {
        case .message(let id, _): id
        case .work(_, let segmentID): "work:" + segmentID
        }
    }
}

struct TranscriptWorkStatusRow: View {
    let workStatus: TranscriptWorkStatus
    @ScaledMetric(relativeTo: .callout) private var height: CGFloat = 24

    var body: some View {
        HStack(spacing: 6) {
            if workStatus.isLive {
                ProgressView().controlSize(.small).frame(width: 16).accessibilityHidden(true)
            } else {
                Color.clear.frame(width: 16)
            }
            Text(workStatus.text).lineLimit(1).transcriptShimmer(workStatus.isLive)
        }
        .font(.callout).foregroundStyle(.secondary)
        .frame(maxWidth: .infinity, alignment: .leading)
        .frame(height: height)
        .accessibilityIdentifier("transcriptWorkStatus")
        .accessibilityLabel(L10n.text("工作状态"))
        .accessibilityValue(workStatus.text)
    }
}

/// The Mac's work header label: working, how long it worked, or how long a
/// turn without work steps took.
func workLabel(_ turn: TranscriptWorkPresentation, hasWork: Bool) -> String {
    if turn.isRunning { return L10n.text("工作中") }
    guard let milliseconds = turn.durationMs else { return hasWork ? L10n.text("工作过程") : "" }
    let duration = Duration.milliseconds(Double(milliseconds)).formatted(.units(allowed: [.hours, .minutes, .seconds], width: .abbreviated, fractionalPart: .show(length: 1)))
    return hasWork ? L10n.text("工作了 {value}", duration) : L10n.text("用时 {value}", duration)
}
