import Foundation
import VeluneBindings

extension Transport {
    func organizeConversations(_ conversations: [ConversationReference],
                               _ change: ConversationOrganizationChange) throws -> OrganizationReceipt {
        try withApplication("organizeConversations", .writes, .conversationWrite) {
            try $0.organizeConversations(conversations: conversations, change: change)
        }
    }

    func loadMoreConversations(group: ConversationGroupKey) throws -> ConfigurationSnapshot {
        try withApplication("loadMoreConversations", .reads, .conversationRead) {
            try $0.loadMoreConversations(group: group)
        }
    }

    func showArchivedConversations(_ archived: Bool) throws -> ConfigurationSnapshot {
        try withApplication("showArchivedConversations", .writes, .conversationWrite) {
            try $0.showArchivedConversations(archived: archived)
        }
    }

    func searchConversations(_ text: String) throws -> ConversationSearch {
        try withApplication("searchConversations", .reads, .conversationRead) {
            try $0.searchConversations(text: text)
        }
    }

    func searchConversationsAsync(_ text: String) async -> Result<ConversationSearch, Error> {
        await withCheckedContinuation { continuation in
            DispatchQueue.global(qos: .userInitiated).async {
                continuation.resume(returning: Result { try self.searchConversations(text) })
            }
        }
    }

    func resolveAgentURI(_ uri: String, runtimeID: String? = nil) throws -> AgentUriResolution {
        try withApplication("resolveAgentUri", .reads, .conversationRead) { try $0.resolveAgentUri(uri: uri, runtimeId: runtimeID) }
    }

    func findConversation(_ id: String) throws -> ListedConversation? {
        try withApplication("findConversation", .reads, .conversationRead) {
            try $0.findConversation(conversationId: id)
        }
    }

    private func readDirectory<T>(_ operation: String, _ body: (VeluneApplication) throws -> T) throws -> T {
        try withApplication(operation, .reads, .configurationRead) { app in
            #if VELUNE_DEV_CHECKS
            if let failure = self.conversationListFailureForCheck { throw failure }
            #endif
            return try body(app)
        }
    }

    func list() throws -> ConfigurationSnapshot {
        try readDirectory("list") { try $0.list() }
    }

    func indexedConversationList() throws -> IndexedDirectory {
        try readDirectory("indexedConversationList") { try $0.readIndexedConversationDirectory() }
    }

    func waitForConversationListChange(_ token: UInt64) throws -> UInt64 {
        try waitForChanges(list: token).list
    }

    func waitForChanges(list: UInt64? = nil, composer: UInt64? = nil, conversations: [ConversationWatch] = [], topics: [DataCursor] = [], waitMs: UInt32? = nil) throws -> ChangeNotice {
        try withApplication("waitForChanges", .reads, .configurationRead) { application in
            let wait: UInt32 = waitMs ?? (list == 0 ? 0 : 2_500)
            if topics.isEmpty {
                return try application.awaitChanges(list: list, composer: composer, conversations: conversations, waitMs: wait)
            }
            return try application.awaitChangesWithData(list: list, composer: composer, conversations: conversations, topics: topics, waitMs: wait)
        }
    }
}
