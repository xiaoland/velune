import Foundation
import VeluneBindings

extension Transport {
    func deleteUserMessage(_ message: VersionedMessage, scope: MessageDeletionScope) throws -> SnapshotResult {
        let ref = message.reference
        return try withApplication("deleteUserMessage", .writes, .conversationWrite) {
            try $0.deleteUserMessage(runtimeId: ref.runtimeId, conversationId: ref.conversationId, messageId: ref.messageId,
                                     truncate: scope == .includingFollowing, expectedRevision: message.revision)
        }
    }

    func editMessage(_ edit: MessageEdit.Submission, submissionID: String) throws -> EditedMessage {
        try withApplication("editMessage", .writes, .conversationWrite) { application in
            let context = ComposerContextKey.conversation(ownerId: try application.composerOwnerId(),
                                                          conversationId: edit.original.reference.conversationId)
            let files = try edit.turn.attachments.map { path in
                let url = URL(fileURLWithPath: path)
                return try application.uploadComposerAttachment(name: url.lastPathComponent, bytes: Data(contentsOf: url))
            }
            var turn = edit.turn
            turn.attachments = files.map { "composer:" + $0.id }
            _ = try application.manageComposerInputs(operation: .registerEditSubmission(
                submissionId: submissionID, context: context, content: .init(text: turn.text, attachments: files)))
            return try application.editMessageWithRuntime(message: edit.original.reference, placement: edit.placement,
                targetRuntimeId: edit.targetRuntimeID, selection: edit.selection, turn: turn,
                expectedRevision: edit.original.revision, target: edit.target, submissionId: submissionID)
        }
    }

    func forkConversation(runtimeID: String, conversationID: String, messageID: String) throws -> SnapshotResult {
        try withApplication("forkConversation", .writes, .conversationWrite) {
            try $0.forkConversation(runtimeId: runtimeID, conversationId: conversationID, messageId: messageID)
        }
    }

    func sendQueue(runtimeID: String, conversationID: String, operation: SendQueueOperation, submissionId: String? = nil) throws -> SnapshotResult {
        try withApplication("sendQueue", .writes, .conversationWrite) { application in
            let delivered: SendQueueOperation
            switch operation {
            case let .add(source, target, selection, turn):
                delivered = .add(sourceRuntimeId: source, targetRuntimeId: target, selection: selection, turn: try deliver(turn, using: application))
            case let .replace(id, revision, target, selection, retained, turn):
                delivered = .replace(id: id, expectedRevision: revision, targetRuntimeId: target, selection: selection,
                                     retainedAttachments: retained, turn: try deliver(turn, using: application))
            default: delivered = operation
            }
            return try application.sendQueue(runtimeId: runtimeID, conversationId: conversationID, operation: delivered, submissionId: submissionId)
        }
    }

    func steerTurn(runtimeID: String, conversationID: String, turn: ComposedTurn,
                   targetRuntimeID: String?, submissionID: String? = nil) throws -> SnapshotResult {
        try withApplication("steerTurn", .writes, .send) {
            try $0.steerTurn(runtimeId: runtimeID, conversationId: conversationID, turn: try deliver(turn, using: $0),
                             targetRuntimeId: targetRuntimeID, submissionId: submissionID)
        }
    }

    func compactConversation(runtimeID: String, conversationID: String, selection: ModelSelection?) throws -> SnapshotResult {
        try withApplication("compactConversation", .writes, .compact) { try $0.compactConversation(runtimeId: runtimeID, conversationId: conversationID, selection: selection) }
    }

    func resumeTurn(runtimeID: String, conversationID: String, selection: ModelSelection?, effort: String?, permissionMode: String?) throws -> SnapshotResult {
        try withApplication("resumeTurn", .writes, .send) { try $0.resumeTurn(runtimeId: runtimeID, conversationId: conversationID, selection: selection, effort: effort, permissionMode: permissionMode) }
    }
}
