import Combine
import VeluneBindings

@MainActor
package final class TranscriptModel: ObservableObject {
    package enum Editing { case asReported, disabled }
    package enum Display { case conversation, outline, search }

    package enum Item: @MainActor Identifiable {
        case message(TranscriptRow)
        case work(WorkPresentation, [TranscriptRow])

        package static func workID(for turn: WorkPresentation) -> String { "work:" + turn.id }

        @MainActor package var id: String {
            switch self {
            case .message(let row): row.id
            case .work(let turn, _): Self.workID(for: turn)
            }
        }
    }

    package struct WorkPresentation {
        package let turn: TranscriptTurn
        package let segment: TranscriptSegment
        package var id: String { segment.id }
        package var workSteps: [TranscriptWorkStep] { segment.workSteps }
        package var workStatus: [TranscriptSummaryPart] { segment.workStatus }
        package var live: TranscriptLive? { segment.live }
        package var isRunning: Bool { segment.isRunning }
        package var durationMs: UInt64? { segment.showsTurnDetails ? turn.durationMs : nil }
        package var outcome: TurnOutcome? { segment.showsTurnDetails ? turn.outcome : .completed }
    }

    private struct Presentation {
        var rows: [TranscriptRow] = []
        var turns: [TranscriptTurn] = []
        var items: [TranscriptItem] = []
        var outline: [TranscriptOutlineEntry] = []
        var previews: [SubmissionPreview] = []
        var revision: UInt64 = 0
    }
    @Published private var presentation = Presentation()

    package init() {}

    package var rows: [TranscriptRow] { presentation.rows }
    package var previews: [SubmissionPreview] { presentation.previews }
    package var contentRevision: UInt64 { presentation.revision }

    package var userRows: [TranscriptRow] {
        let byID = Dictionary(uniqueKeysWithValues: rows.map { ($0.id, $0) })
        return presentation.outline.compactMap { byID[$0.id] }
    }

    package func reset() {
        presentation = Presentation(revision: contentRevision &+ 1)
    }

    package func apply(_ source: some TranscriptSource, editing: Editing) {
        let result = TranscriptRow.reconcile(source, reusing: rows, editing: editing)
        guard result.changed || presentation.turns != source.transcriptTurns
            || presentation.items != source.transcriptItems || presentation.outline != source.transcriptOutline else { return }
        presentation = Presentation(rows: result.rows, turns: source.transcriptTurns, items: source.transcriptItems,
                                    outline: source.transcriptOutline, previews: previews, revision: contentRevision &+ 1)
    }

    package func showSubmissions(_ previews: [SubmissionPreview]) {
        guard presentation.previews != previews else { return }
        var next = presentation
        next.previews = previews
        next.revision &+= 1
        presentation = next
    }

    package func location(of messageID: String) -> (rowID: String?, workID: String?) {
        let row = rows.last { $0.message.id == messageID }
        let work = presentation.turns.flatMap(\.segments).last { $0.workMessageIds.contains(messageID) }
        return (row?.id, work.map { "work:" + $0.id })
    }

    /// Retain the delivered item order in all three views. Search includes work
    /// members but skips the extra settings headers shown in the conversation.
    package func items(for display: Display) -> [Item] {
        let visible = display == .outline ? Set(presentation.outline.map(\.id)) : nil
        let turns = presentation.turns
        let worked = Set(presentation.items.compactMap { item -> String? in
            if case .work(let id, _) = item { return id }
            return nil
        })
        let headed = display == .conversation ? Dictionary(turns.compactMap { turn -> (String, WorkPresentation)? in
            guard turn.settings != nil || turn.usage != nil, !worked.contains(turn.id) else { return nil }
            guard let segment = turn.segments.last else { return nil }
            return (turn.userMessageId, WorkPresentation(turn: turn, segment: segment))
        }, uniquingKeysWith: { first, _ in first }) : [:]
        let byID = Dictionary(uniqueKeysWithValues: rows.map { ($0.id, $0) })
        let byMessage = Dictionary(rows.map { ($0.message.id, $0) }, uniquingKeysWith: { first, _ in first })
        let byTurn = Dictionary(uniqueKeysWithValues: turns.map { ($0.id, $0) })
        return presentation.items.flatMap { item -> [Item] in
            switch item {
            case .message(let id, let messageID):
                guard let row = byID[id], visible?.contains(id) != false else { return [] }
                return [.message(row)] + (headed[messageID].map { [.work($0, [])] } ?? [])
            case .work(let turnID, let segmentID):
                guard let turn = byTurn[turnID], let segment = turn.segments.first(where: { $0.id == segmentID }) else { return [] }
                let members = segment.workMessageIds.compactMap { byMessage[$0] }.filter { visible?.contains($0.id) != false }
                guard !members.isEmpty else { return [] }
                return [.work(WorkPresentation(turn: turn, segment: segment), members)]
            }
        }
    }
}
