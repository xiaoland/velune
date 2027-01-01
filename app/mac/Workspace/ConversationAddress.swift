/// A live conversation is scoped to its execution device. Only unqualified
/// links need discovery. Window restoration resolves persisted peer IDs first.
struct ConversationAddress: Sendable, Equatable {
    let device: DeviceStore
    let conversationID: String

    static func == (lhs: Self, rhs: Self) -> Bool {
        lhs.device === rhs.device && lhs.conversationID == rhs.conversationID
    }
}

extension DeviceStore {
    nonisolated func address(of conversationID: String) -> ConversationAddress {
        ConversationAddress(device: self, conversationID: conversationID)
    }
}

extension ConversationStore {
    var selectedAddress: ConversationAddress? { selectedConversationID.map(device.address) }
    var loadedAddress: ConversationAddress? { loadedConversationID.map(device.address) }

    func isShowing(_ address: ConversationAddress) -> Bool {
        device === address.device && (selectedConversationID == address.conversationID || reachingConversationID == address.conversationID)
    }
}
