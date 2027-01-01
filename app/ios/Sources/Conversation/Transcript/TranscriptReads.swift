extension RemoteClient {
    enum TranscriptUse {
        case workspace
        case quickActions
    }

    /// Quick actions can use a history page without opening a live transcript.
    /// A missing page permits a full read. A failed or mismatched page does not.
    func openTranscript(_ address: ConversationAddress, for use: TranscriptUse) async throws -> DeliveredSnapshot {
        let page = try await application(address.peer, operation: .conversationRead) { app in
            switch use {
            case .workspace:
                return try app.readConversationTranscriptWindow(runtimeId: address.runtime, conversationId: address.id, before: nil)
            case .quickActions:
                return try app.readConversationHistoryPage(runtimeId: address.runtime, conversationId: address.id, before: nil)
            }
        }
        if let page { return try address.checked(page.snapshot) }
        return try await fullTranscript(address)
    }

    func fullTranscript(_ address: ConversationAddress) async throws -> DeliveredSnapshot {
        let result = try await application(address.peer, operation: .conversationRead) {
            try $0.readConversation(runtimeId: address.runtime, conversationId: address.id)
        }
        return try address.checked(result.snapshot)
    }

    func olderTranscript(in address: ConversationAddress, before cursor: String) async throws -> ConversationHistoryPage? {
        try await application(address.peer, operation: .conversationRead) {
            try $0.readConversationTranscriptWindow(runtimeId: address.runtime, conversationId: address.id, before: cursor)
        }
    }
}
