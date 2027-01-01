struct SidebarActions {
    var open: (DeviceRow, OpenPlacement) -> Void
    var openInNewWindow: ((DeviceRow) -> Void)?
    var newConversation: (ConversationGroupKey?, String?) -> Void
    var deleted: ([ListedConversation], String) -> Void
    var dragPayload: (DeviceRow) -> String = { conversationDragPrefix + $0.peer + "\n" + $0.listed.conversation.id }
}
