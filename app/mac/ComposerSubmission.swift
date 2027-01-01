struct ComposerSubmission: Equatable {
    enum Pending { case sending, queueing, resuming }
    enum Action {
        case send, queue, resume, stopping, sending, queueing, resuming, none
        var title: String {
            switch self {
            case .send: L10n.text("发送")
            case .queue: L10n.text("排队")
            case .resume: L10n.text("继续")
            case .stopping: L10n.text("正在停止…")
            case .sending: L10n.text("正在发送…")
            case .queueing: L10n.text("排队中…")
            case .resuming: L10n.text("正在恢复…")
            case .none: ""
            }
        }
    }
    let action: Action
    let enabled: Bool

    private init(_ action: Action, enabled: Bool = false) {
        self.action = action
        self.enabled = enabled
    }

    static let blocked = ComposerSubmission(.send)
    static let stopping = ComposerSubmission(.stopping)

    static func pending(_ request: Pending) -> Self {
        switch request {
        case .sending: Self(.sending)
        case .queueing: Self(.queueing)
        case .resuming: Self(.resuming)
        }
    }

    struct Input {
        let hasContent: Bool
        let isComposing: Bool

        func idle(canSend: Bool, canResume: Bool = false) -> ComposerSubmission {
            if hasContent { return ComposerSubmission(.send, enabled: canSend && !isComposing) }
            if canResume { return ComposerSubmission(.resume, enabled: canSend && !isComposing) }
            return .blocked
        }

        func duringTurn(canQueue: Bool) -> ComposerSubmission {
            guard hasContent else { return ComposerSubmission(.none) }
            return ComposerSubmission(.queue, enabled: canQueue && !isComposing)
        }
    }

    var canSubmitDraft: Bool { enabled && (action == .send || action == .queue) }
    var canResume: Bool { enabled && action == .resume }
}
