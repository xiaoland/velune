import VeluneBindings
import VeluneTranscriptModel

/// Layout, measurement and cell reuse share this identity. Delivered rows use
/// the transcript revision. Pending submissions have a separate lifetime.
enum TranscriptRowContent: Sendable {
    struct Actions: Equatable, Sendable {
        let edit: Bool
        let fork: Bool
    }

    enum Presentation: Equatable, Sendable {
        case delivered(revision: UInt64, expanded: Set<String>, actions: Actions?, live: Bool = false, nested: Bool = false)
        case submission(SubmissionPreview.Status)

        var revision: UInt64 {
            if case .delivered(let revision, _, _, _, _) = self { return revision }
            return 0
        }

        var expanded: Set<String> {
            if case .delivered(_, let expanded, _, _, _) = self { return expanded }
            return []
        }

        var actions: Actions? {
            if case .delivered(_, _, let actions, _, _) = self { return actions }
            return nil
        }

        var deliveryCaption: String? {
            switch self {
            case .submission(.sending): L10n.text("发送中")
            case .submission(.unconfirmed): L10n.text("未确认是否送达，原文已保留")
            case .submission(.accepted), .delivered: nil
            }
        }

        var nested: Bool {
            if case .delivered(_, _, _, _, let nested) = self { return nested }
            return false
        }

        /// The reasoning in this row is the timeline's in-progress entry.
        var live: Bool {
            if case .delivered(_, _, _, let live, _) = self { return live }
            return false
        }
    }

    enum Key: Equatable, Sendable {
        case olderHistory(TranscriptOlderHistory)
        case message(Presentation)
        case work(String, Bool?, TurnSettingsSummary?, Bool, Bool)
        case workStatus(TranscriptWorkStatus)
        case end
    }

    case olderHistory(TranscriptOlderHistory)
    case message(DeliveredMessage, Presentation)
    case work(label: String, expanded: Bool?, settings: TurnSettingsSummary?, changes: Bool = false, live: Bool = false)
    case workStatus(TranscriptWorkStatus)
    case end

    var isNested: Bool {
        if case .message(_, let presentation) = self { return presentation.nested }
        return false
    }

    var key: Key {
        switch self {
        case .olderHistory(let history): .olderHistory(history)
        case .message(_, let presentation): .message(presentation)
        case .work(let label, let expanded, let settings, let changes, let live): .work(label, expanded, settings, changes, live)
        case .workStatus(let workStatus): .workStatus(workStatus)
        case .end: .end
        }
    }
}
