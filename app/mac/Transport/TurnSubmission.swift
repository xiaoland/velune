import Foundation
import VeluneBindings

struct TurnSubmission: Sendable {
    let runtimeID: String
    let selection: ModelSelection?
    let turn: ComposedTurn
    var cancellation: VeluneSendCancellation? = nil
    var id: String? = nil
}

enum TurnDestination: Sendable {
    case conversation(sourceRuntimeID: String, id: String)
    case sideChat(id: String)

    fileprivate var operation: String {
        switch self {
        case .conversation: "sendTurn"
        case .sideChat: "sendSideChat"
        }
    }
}

enum CreationLocation: Sendable {
    case directory(String?)
    case project(String)
    case temporary

    fileprivate var isTemporary: Bool { if case .temporary = self { return true }; return false }

    fileprivate var cwd: String? {
        if case .directory(let path) = self { return path }
        return nil
    }

    fileprivate var project: String? {
        if case .project(let key) = self { return key }
        return nil
    }
}

extension Transport {
    func send(_ submission: TurnSubmission, to destination: TurnDestination) throws -> SnapshotResult {
        try withApplication(destination.operation, .writes, .send) { application in
            let turn = try deliver(submission.turn, using: application, cancellation: submission.cancellation)
            switch destination {
            case let .conversation(runtimeID, id):
                if let cancellation = submission.cancellation {
                    return try application.sendTurnCancellable(
                        sourceRuntimeId: runtimeID, conversationId: id, targetRuntimeId: submission.runtimeID,
                        selection: submission.selection, turn: turn, cancellation: cancellation, submissionId: submission.id)
                }
                return try application.sendTurn(
                    sourceRuntimeId: runtimeID, conversationId: id, targetRuntimeId: submission.runtimeID,
                    selection: submission.selection, turn: turn, submissionId: submission.id)
            case .sideChat(let id):
                if let cancellation = submission.cancellation {
                    return try application.sendSideChatCancellable(
                        sideChatId: id, targetRuntimeId: submission.runtimeID, selection: submission.selection,
                        turn: turn, cancellation: cancellation, submissionId: submission.id)
                }
                return try application.sendSideChat(
                    sideChatId: id, targetRuntimeId: submission.runtimeID, selection: submission.selection,
                    turn: turn, submissionId: submission.id)
            }
        }
    }

    func createAndSend(_ submission: TurnSubmission, in location: CreationLocation,
                       runtimeKind: RuntimeKind? = nil, composer: FirstTurnComposer? = nil,
                       onCreated: (SnapshotResult, Bool) -> Void) throws -> SnapshotResult {
        try withApplication("sendTurn", .writes, .send) { application in
            let turn = try deliver(submission.turn, using: application, cancellation: submission.cancellation)
            let first = FirstTurn(submissionId: submission.id, targetRuntimeId: submission.runtimeID,
                                  turn: turn, composer: composer)
            let reply = try application.createConversationWithTurn(
                runtimeId: submission.runtimeID, cwd: location.cwd, project: location.project,
                selection: submission.selection, firstTurn: first, cancellation: submission.cancellation, temporary: location.isTemporary)
            #if VELUNE_DEV_CHECKS
            firstTurnReplyForCheck?(reply)
            #endif
            guard reply.created.snapshot != nil else { return try firstTurnResult(outcome: reply.turn) }
            return try Self.sendCreatedConversation(reply.created, runtimeKind: runtimeKind, onCreated: { created in
                onCreated(created, reply.composer != nil)
            }) { _ in
                try firstTurnResult(outcome: reply.turn)
            }
        }
    }

    static func sendCreatedConversation(_ created: SnapshotResult, runtimeKind: RuntimeKind?, onCreated: (SnapshotResult) -> Void,
                                        send: (DeliveredSnapshot) throws -> SnapshotResult) throws -> SnapshotResult {
        guard let native = created.snapshot else { throw TransportError.rejected(L10n.text("代理未返回新会话")) }
        let awaitsCloudIdentity = runtimeKind == .cohub && native.resourceId == nil
        if !awaitsCloudIdentity { onCreated(created) }
        let sent = try send(native)
        if awaitsCloudIdentity, sent.snapshot?.resourceId != nil { onCreated(sent) }
        return sent
    }

    func deliver(_ turn: ComposedTurn, using application: VeluneApplication,
                 cancellation: VeluneSendCancellation? = nil) throws -> ComposedTurn {
        try checkCancellation(cancellation)
        let delivered = try uploadAttachments(in: turn, using: application)
        try checkCancellation(cancellation)
        return delivered
    }

    private func checkCancellation(_ cancellation: VeluneSendCancellation?) throws {
        if cancellation?.isCancelled() == true { throw TransportError.submissionCancelled }
    }

    private func uploadAttachments(in turn: ComposedTurn, using application: VeluneApplication) throws -> ComposedTurn {
        guard isRemote else { return turn }
        var delivered = turn
        delivered.attachments = try turn.attachments.map { path in
            guard path.hasPrefix("/") else { return path }
            let url = URL(fileURLWithPath: path)
            return try application.uploadAttachment(name: url.lastPathComponent, bytes: Data(contentsOf: url)).reference
        }
        return delivered
    }
}
