import VeluneBindings

/// The core identifies history by its owning runtime. Execution and attachments
/// may belong to a different runtime after a handoff.
struct VersionedMessage {
    let reference: BindingMessageReference
    let revision: String
}

extension ConversationSnapshot {
    func confirmedMessageID(_ id: String) -> String {
        resolveMessageIdentity(messageId: id, confirmations: messageIdentityConfirmations)
    }

    func versionedMessage(_ editable: EditableMessage) -> VersionedMessage? {
        guard let revision = editable.revision else { return nil }
        return VersionedMessage(reference: .init(runtimeId: conversation.runtimeID, conversationId: conversation.id,
                                                 messageId: editable.messageId), revision: revision)
    }
}

enum MessageDeletionScope { case messageOnly, includingFollowing }

struct MessageEdit {
    /// Everything needed to open an independent editor comes from one snapshot.
    struct Source {
        let address: ConversationAddress
        let contextRuntimeID: String
        let message: DeliveredMessage
        let original: VersionedMessage
        let allowsReplacement: Bool
        let recordedModel: String?
        let choices: ConversationChoices

        init?(device: DeviceStore, snapshot: ConversationSnapshot, messageID: String) {
            let messageID = snapshot.confirmedMessageID(messageID)
            guard let message = snapshot.messages.first(where: { $0.id == messageID }),
                  let eligibility = snapshot.followUp.editable.first(where: { $0.messageId == messageID }),
                  let original = snapshot.versionedMessage(eligibility) else { return nil }
            address = device.address(of: snapshot.conversation.id)
            contextRuntimeID = snapshot.contextRuntimeID
            self.message = message
            self.original = original
            allowsReplacement = eligibility.inPlace
            let settings = snapshot.transcriptTurns.first { $0.userMessageId == message.id }?.settings
            recordedModel = settings?.model
            var choices = ConversationChoices()
            choices.runtimeID = snapshot.contextRuntimeID
            if let settings, settings.runtimeId == snapshot.contextRuntimeID {
                choices.choices[snapshot.contextRuntimeID] = TurnChoice()
            }
            self.choices = choices
        }
    }

    let source: Source
    let expectedRevision: String
    let placement: EditPlacement
    let draft: SavedComposerDraft
    let choices: ConversationChoices

    /// One request owns the confirmed history and the execution choices to save
    /// on delivery. For an in-place edit the core stops the live turn first.
    struct Submission {
        let original: VersionedMessage
        let placement: EditPlacement
        let targetRuntimeID: String
        let selection: ModelSelection?
        let turn: ComposedTurn
        let target: EditedTarget

        init(_ edit: MessageEdit, next: NextTurn, target: EditedTarget) {
            original = VersionedMessage(reference: edit.source.original.reference, revision: edit.expectedRevision)
            placement = edit.placement
            targetRuntimeID = next.runtimeId
            selection = next.deliveryModel
            let choice = next.deliveryChoice ?? TurnChoice()
            turn = ComposedTurn(text: edit.draft.text, effort: choice.effort, permissionMode: choice.permissionMode,
                                attachments: edit.draft.attachments.map(\.path))
            self.target = target
        }
    }

    /// Both success cases close the editor. Only a fork needs another window or tab.
    enum Outcome {
        case replaced
        case forked(SnapshotResult)
        case historyChanged(String)
        case failed(String)
        case unconfirmed(String)

        static func failure(_ problem: AppProblem) -> Self {
            problem.isEditHistoryConflict ? .historyChanged(problem.detail) : .failed(problem.detail)
        }
    }

    enum Refresh {
        case editable(revision: String)
        case unavailable
        case failed(String)
    }
}

extension AppProblem {
    var isEditHistoryConflict: Bool { code == "edit_history_changed" }
}

/// A confirmation covers exactly the history and the consequence shown to the user.
struct MessageEditHistory {
    let originalRevision: String
    private enum Phase {
        case ready
        case refreshing(EditPlacement)
        case awaitingProjection(revision: String, placement: EditPlacement)
        case confirming(revision: String, placement: EditPlacement)
    }
    private var phase = Phase.ready

    init(revision: String) { originalRevision = revision }

    var isRefreshing: Bool {
        switch phase {
        case .refreshing, .awaitingProjection: true
        case .ready, .confirming: false
        }
    }

    func isAwaitingConfirmation(_ revision: String, placement: EditPlacement) -> Bool {
        guard case .confirming(revision, placement) = phase else { return false }
        return true
    }

    mutating func changePlacement() {
        if case .confirming = phase { phase = .ready }
    }

    enum Decision: Equatable { case wait, submit(revision: String) }

    /// A failed attempt leaves the original baseline intact. Retrying against
    /// changed history requires a new confirmation.
    mutating func attempt(_ revision: String, placement: EditPlacement) -> Decision {
        guard !isRefreshing else { return .wait }
        let confirmed = isAwaitingConfirmation(revision, placement: placement)
        phase = .ready
        return .submit(revision: confirmed ? revision : originalRevision)
    }

    mutating func beginRefresh(for placement: EditPlacement) { phase = .refreshing(placement) }

    mutating func finishRefresh(_ result: MessageEdit.Refresh) {
        guard case .refreshing(let placement) = phase else { return }
        switch result {
        case .editable(let revision): phase = .awaitingProjection(revision: revision, placement: placement)
        case .unavailable, .failed: phase = .ready
        }
    }

    /// A refresh can return before its history becomes visible. Offer the
    /// confirmation for the first updated projection the user can act on.
    mutating func observeProjection(revision: String, placement: EditPlacement) {
        guard case .awaitingProjection(let refreshed, let requested) = phase else { return }
        if revision == originalRevision && refreshed != originalRevision { return }
        if revision != originalRevision && requested == placement {
            phase = .confirming(revision: revision, placement: placement)
        } else {
            phase = .ready
        }
    }
}
