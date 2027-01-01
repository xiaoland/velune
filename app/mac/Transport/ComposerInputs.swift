import Foundation
import VeluneBindings

extension Transport {
    func composerInputs(_ operation: ComposerInputOperation) throws -> ComposerInputUpdate {
        let reading: Bool = if case .read = operation { true } else { false }
        return try withApplication("composerInputs", reading ? .reads : .writes, reading ? .conversationRead : .conversationWrite) { try $0.manageComposerInputs(operation: operation) }
    }

    func promoteComposerInput(_ promotion: ComposerPromotion, sinceRevision: UInt64?) throws -> ComposerInputUpdate {
        try withApplication("promoteComposerInput", .writes, .conversationWrite) {
            try $0.promoteComposerInput(promotion: promotion, sinceRevision: sinceRevision)
        }
    }

    func prepareComposerTarget(_ request: ComposerTargetRequest, overlayChoices: ComposerTargetChoices?) throws -> PreparedComposerTarget {
        try withApplication("prepareComposerTarget", .preparesComposer, .conversationRead) { try $0.prepareComposerTarget(request: request, overlayChoices: overlayChoices) }
    }

    func composerOwnerID() throws -> String {
        try withApplication("composerOwnerID", .reads, .conversationRead) { try $0.composerOwnerId() }
    }

    func uploadComposerAttachment(name: String, bytes: Data) throws -> ComposerAttachment {
        try withApplication("uploadComposerAttachment", .writes, .conversationWrite) {
            try $0.uploadComposerAttachment(name: name, bytes: bytes)
        }
    }

    func declareOversizedComposerAttachment(name: String, bytes: UInt64) throws -> ComposerAttachment {
        try withApplication("declareOversizedComposerAttachment", .writes, .conversationWrite) { try $0.declareOversizedComposerAttachment(name: name, bytes: bytes) }
    }

    func readComposerAttachment(_ id: String) throws -> Data {
        try withApplication("readComposerAttachment", .reads, .conversationRead) {
            try $0.readComposerAttachment(attachmentId: id).bytes
        }
    }

    func composerChoices() throws -> ComposerChoices {
        try withApplication("composerChoices", .reads, .configurationRead) { try $0.composerChoices() }
    }

    func setRuntimeComposerChoices(_ choices: VeluneBindings.RuntimeComposerChoices) throws {
        try withApplication("setRuntimeComposerChoices", .writes, .configurationWrite) {
            try $0.setRuntimeComposerChoices(choices: choices)
        }
    }
}
