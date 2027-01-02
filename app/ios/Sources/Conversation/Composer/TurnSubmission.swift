import Foundation

extension ConversationComposerSession {
    func turnSubmission(_ mode: TurnSubmission.Mode, input: SubmittedInput, next: NextTurn?) -> TurnSubmission {
        if mode == .queue, let snapshot, snapshot.actions.inputAccess == .externalQueue {
            return TurnSubmission(mode, runtime: snapshot.contextRuntimeId, selection: nil, turn: input.turn(choice: nil))
        }
        let runtime = next?.runtimeId ?? runtimeID
        return TurnSubmission(mode, runtime: runtime, selection: peer == "preview" ? selection : next?.deliveryModel,
                              turn: input.turn(choice: submissionChoice(for: runtime)))
    }
}

/// A draft can be edited, switched or even changed back to the same text while a send is in flight.
final class SubmittedInput: Equatable {
    let id: String
    let generation: UInt64
    let content: ComposerInputContent

    init(id: String, generation: UInt64, content: ComposerInputContent) {
        self.id = id
        self.generation = generation
        self.content = content
    }

    static func == (lhs: SubmittedInput, rhs: SubmittedInput) -> Bool {
        lhs.id == rhs.id && lhs.generation == rhs.generation && lhs.content == rhs.content
    }

    func turn(choice: TurnChoice?) -> ComposedTurn {
        makeMobileComposerTurn(
            text: content.text.trimmingCharacters(in: .whitespacesAndNewlines),
            attachments: content.attachments.map { "composer:" + $0.id }, choice: choice)
    }
}

/// Captures the native identity and the current execution runtime separately.
/// A continued conversation can have a different runtime from its original queue.
struct TurnSubmission {
    enum Mode {
        case send, queue, steer

        var source: String {
            switch self {
            case .send: "发送消息"
            case .queue: "排队消息"
            case .steer: "插入本轮"
            }
        }
    }

    let mode: Mode
    let runtime: String
    let selection: ModelSelection?
    let turn: ComposedTurn

    /// Steering belongs to the current turn. Its effort cannot be changed by the next input.
    init(_ mode: Mode, runtime: String, selection: ModelSelection?, turn: ComposedTurn) {
        self.mode = mode
        self.runtime = runtime
        self.selection = selection
        var prepared = turn
        if mode == .steer { prepared.effort = nil }
        self.turn = prepared
    }

    func deferredCommand(in snapshot: DeliveredSnapshot) -> Command? {
        let context = snapshot.contextRuntimeId, id = snapshot.conversation.id
        switch mode {
        case .send:
            return .sendTurn(submissionId: nil, sourceRuntimeId: context, conversationId: id,
                             targetRuntimeId: runtime, selection: selection, turn: turn)
        case .queue:
            let add = SendQueueOperation.add(sourceRuntimeId: snapshot.conversation.runtimeId,
                                             targetRuntimeId: runtime, selection: selection, turn: turn)
            return .editSendQueue(submissionId: nil, runtimeId: context, conversationId: id, operation: add)
        case .steer: return nil
        }
    }

    func submit(in snapshot: DeliveredSnapshot, submissionId: String, via app: VeluneApplication) throws -> SnapshotResult {
        let runtimeID = snapshot.contextRuntimeId
        let conversationID = snapshot.conversation.id
        switch mode {
        case .send:
            return try app.sendTurn(sourceRuntimeId: runtimeID, conversationId: conversationID,
                                    targetRuntimeId: runtime, selection: selection, turn: turn, submissionId: submissionId)
        case .queue:
            let add = SendQueueOperation.add(sourceRuntimeId: snapshot.conversation.runtimeId,
                                             targetRuntimeId: runtime, selection: selection, turn: turn)
            return try app.sendQueue(runtimeId: runtimeID, conversationId: conversationID, operation: add, submissionId: submissionId)
        case .steer:
            return try app.steerTurn(runtimeId: runtimeID, conversationId: conversationID, turn: turn, targetRuntimeId: runtime, submissionId: submissionId)
        }
    }

    func create(_ composer: FirstTurnComposer, id: String, project: WorkingDirectoryProject?, cwd: String?, temporary: Bool,
                via app: VeluneApplication) throws -> CreatedConversationTurn {
        let first = FirstTurn(submissionId: id, targetRuntimeId: runtime, turn: turn, composer: composer)
        let nativeProject = !temporary && project?.canSelectProject == true ? project?.project : nil
        let directory = !temporary && nativeProject == nil ? project?.directories.first ?? cwd : nil
        return try app.createConversationWithTurn(runtimeId: runtime, cwd: directory, project: nativeProject,
                                                  selection: selection, firstTurn: first, cancellation: nil, temporary: temporary)
    }
}

struct AssociationRecovery {
    let conversationID: String
    let recoveryID: String
}

struct ContinuationIssue: LocalizedError {
    let detail: String
    var errorDescription: String? { L10n.diagnostic(detail) }
}

extension BindingError {
    var deliveryAccepted: Bool {
        if case .Diagnostic(let message, let code, _, _, _, let failureClass, _) = self {
            switch submissionFailureOutcome(code: code, failureClass: failureClass, message: message) {
            case .sent, .accepted: return true
            case .notSent, .unknown: return false
            }
        }
        return false
    }
}
