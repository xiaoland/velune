import Foundation
import VeluneBindings

extension Transport {
    enum OpenedTranscript: Sendable {
        case window(ConversationHistoryPage)
        case full(SnapshotResult)
    }

    func openTranscript(runtimeID: String, conversationID: String) throws -> OpenedTranscript {
        if let window = try readConversationTranscriptWindow(runtimeID: runtimeID, conversationID: conversationID) {
            return .window(window)
        }
        return .full(try readFullConversation(runtimeID: runtimeID, conversationID: conversationID))
    }

    func readConversationTranscriptWindow(runtimeID: String, conversationID: String, before: String? = nil) throws -> ConversationHistoryPage? {
        try withApplication("readConversationHistoryPage", .browsesConversation, .conversationRead) {
            try $0.readConversationTranscriptWindow(runtimeId: runtimeID, conversationId: conversationID, before: before)
        }
    }

    func readFullConversation(runtimeID: String, conversationID: String) throws -> SnapshotResult {
        #if VELUNE_DEV_CHECKS
        beforeConversationReadForCheck?(conversationID)
        #endif
        return try withApplication("openConversation", .browsesConversation, .conversationRead) {
            try $0.readConversation(runtimeId: runtimeID, conversationId: conversationID)
        }
    }

    func refreshConversation(runtimeID: String, conversationID: String) throws -> SnapshotResult {
        try withApplication("refreshConversation", .browsesConversation, .conversationRead) {
            try $0.openConversation(runtimeId: runtimeID, conversationId: conversationID)
        }
    }

    func renameConversation(runtimeID: String, conversationID: String, title: String) throws -> ConversationRenameReceipt {
        try withApplication("renameConversation", .writes, .conversationWrite) {
            try $0.renameConversation(runtimeId: runtimeID, conversationId: conversationID, title: title)
        }
    }

    func deleteConversation(runtimeID: String, conversationID: String) throws -> ConversationDeletionReceipt {
        try withApplication("deleteConversation", .writes, .conversationWrite) {
            try $0.deleteConversation(runtimeId: runtimeID, conversationId: conversationID)
        }
    }

    func openNativeConversation(runtimeID: String, conversationID: String) throws -> String? {
        try withApplication("openNativeConversation", .reads, .conversationRead) {
            try $0.openNativeConversation(runtimeId: runtimeID, conversationId: conversationID)
        }
    }

    func messagePayloads(runtimeID: String, conversationID: String, messageIDs: [String]) throws -> [DeliveredMessage] {
        try withApplication("messagePayloads", .reads, .conversationRead) {
            try $0.messagePayloads(runtimeId: runtimeID, conversationId: conversationID, messageIds: messageIDs)
        }
    }

    func openTranscriptFile(runtimeID: String, conversationID: String, message: HistoryPageMessageReference, source: TranscriptFileSource) throws -> URL {
        let cache = stateDirectory.appendingPathComponent("opened-transcript-files", isDirectory: true)
        let path = try withApplication("openTranscriptFile", .reads, .conversationRead) {
            try $0.openTranscriptFile(runtimeId: runtimeID, conversationId: conversationID, message: message, source: source, cacheDirectory: cache.path)
        }
        return URL(fileURLWithPath: path)
    }

    func openTranscriptLink(runtimeID: String, conversationID: String, message: HistoryPageMessageReference, href: String) throws -> LinkedFile {
        let cache = stateDirectory.appendingPathComponent("opened-transcript-files", isDirectory: true)
        return try withApplication("openTranscriptLink", .reads, .conversationRead) {
            try $0.openTranscriptLink(runtimeId: runtimeID, conversationId: conversationID, message: message, href: href, cacheDirectory: cache.path)
        }
    }

    func completeAgentFiles(runtimeID: String, conversationID: String?, directory: String?) throws -> [String] {
        try withApplication("completeAgentFiles", .reads, .conversationRead) {
            try $0.completeAgentFiles(runtimeId: runtimeID, conversationId: conversationID, directory: directory)
        }
    }

    func readAttachment(runtimeID: String, conversationID: String, messageID: String,
                        block: UInt32) throws -> AttachmentContent {
        try withApplication("readAttachment", .reads, .conversationRead) {
            try $0.readAttachment(runtimeId: runtimeID, conversationId: conversationID, messageId: messageID,
                                  blockIndex: block)
        }
    }

    func runtimeModels(runtimeID: String, conversationID: String? = nil, project: String? = nil) throws -> [RuntimeModel] {
        try runtimeModelSnapshot(runtimeID: runtimeID, conversationID: conversationID, project: project).models
    }

    /// The host's list with when it was read, whether it is being refreshed, and why the last refresh failed.
    func runtimeModelSnapshot(runtimeID: String, conversationID: String? = nil, project: String? = nil, modelID: String? = nil) throws -> VeluneBindings.RuntimeModelCatalog {
        try withApplication("runtimeModels", .reads, .configurationRead) {
            try $0.runtimeModelsForSelection(runtimeId: runtimeID, conversationId: conversationID, project: project, modelId: modelID)
        }
    }

    func workingBranch(runtimeID: String, conversationID: String) throws -> String? {
        try withApplication("workingBranch", .reads, .conversationRead) {
            try $0.workingBranch(runtimeId: runtimeID, conversationId: conversationID)
        }
    }

    func workingChanges(runtimeID: String, conversationID: String) throws -> WorkingChanges {
        try withApplication("workingChanges", .reads, .conversationRead) {
            try $0.workingChanges(runtimeId: runtimeID, conversationId: conversationID)
        }
    }

    func fileDiff(runtimeID: String, conversationID: String, path: String) throws -> FileDiff {
        try withApplication("fileDiff", .reads, .conversationRead) {
            try $0.fileDiff(runtimeId: runtimeID, conversationId: conversationID, path: path)
        }
    }

    func conversationActivity(since: UInt64) throws -> ConversationActivity {
        try withApplication("conversationActivity", .reads, .conversationRead) {
            try $0.conversationActivity(since: since)
        }
    }
}
