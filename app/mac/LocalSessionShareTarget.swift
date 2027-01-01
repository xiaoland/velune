struct LocalSessionShareTarget: Identifiable, Sendable {
    let conversationID: String
    let runtimeID: String
    let title: String
    var id: String { conversationID }

    init(_ conversation: Conversation) {
        conversationID = conversation.id
        runtimeID = conversation.runtimeID
        title = conversation.title
    }

    @MainActor static func local(_ conversation: Conversation, device: DeviceStore) -> Self? {
        guard DeviceHub.shared?.localStore === device, conversation.parentConversationID == nil else { return nil }
        return Self(conversation)
    }
}
