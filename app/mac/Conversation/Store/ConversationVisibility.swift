import Combine
import Foundation
import AppKit
import VeluneBindings

extension ConversationStore {
    func noteVisible() {
        guard started, ConversationWindowModel.isConversationStoreVisible(self) else { return }
        poll()
    }
    var readCandidate: (reference: ConversationReference, messageID: String?)? {
        guard !isDraft, let snapshot, !snapshot.messages.isEmpty || snapshot.olderCursor == nil else { return nil }
        let shown = snapshot.conversation
        let native = shown.nativeReadState
        let content = shown.contentVersion
        let activity = native == nil && content == nil ? shown.updatedAtUnixMs : nil
        guard native?.unread == true || content != nil || activity != nil else { return nil }
        return (.init(runtimeId: shown.runtimeID, conversationId: shown.id, nativeReadState: native,
                      displayedActivityUnixMs: activity, displayedContentVersion: content), content?.messageId ?? snapshot.messages.last?.id)
    }
    func noteDisplayedRead(_ reference: ConversationReference) {
        guard readCandidate?.reference == reference else { return }
        displayedRead = reference
        noteSeen()
    }
    var displayedReadTarget: Conversation? {
        guard let id = loadedConversationID, var row = conversation(id: id), row.unread else { return nil }
        if row.nativeReadState == nil {
            guard let displayedRead, displayedRead.conversationId == id else { return nil }
            row.contentVersion = displayedRead.displayedContentVersion
            row.updatedAtUnixMs = displayedRead.displayedActivityUnixMs
        }
        return row
    }
    func noteSeen() {
        guard !isSideChat, !isPreview, isReadForeground, pendingConversationID == nil,
              let displayedRead, readCandidate?.reference == displayedRead else { return }
        let id = displayedRead.conversationId
        let listed = device.conversations.first { $0.id == id }
        guard (listed ?? device.directory.remembered[id])?.archived != true else { return }
        device.markRead(displayedRead, visit: visit)
    }

    private var isReadForeground: Bool {
        return ConversationWindowModel.readForegroundStore === self
    }
}
