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
        let activity = native == nil ? shown.updatedAtUnixMs : nil
        guard native?.unread == true || activity != nil else { return nil }
        return (.init(runtimeId: shown.runtimeID, conversationId: shown.id, nativeReadState: native,
                      displayedActivityUnixMs: activity), snapshot.messages.last?.id)
    }
    func noteDisplayedRead(_ reference: ConversationReference) {
        guard readCandidate?.reference == reference, displayedRead != reference else { return }
        displayedRead = reference
        noteSeen()
    }
    var displayedReadTarget: Conversation? {
        guard let id = loadedConversationID, var row = conversation(id: id), row.unread else { return nil }
        if row.nativeReadState == nil {
            guard let displayedRead, displayedRead.conversationId == id else { return nil }
            row.updatedAtUnixMs = displayedRead.displayedActivityUnixMs
        }
        return row
    }
    func noteSeen(refocused: Bool = false) {
        guard !isSideChat, !isPreview, isReadForeground, pendingConversationID == nil,
              let displayedRead, readCandidate?.reference == displayedRead else { return }
        let id = displayedRead.conversationId
        let listed = device.conversations.first { $0.id == id }
        guard (listed ?? device.directory.remembered[id])?.archived != true else { return }
        var listedActivity: Int64?
        if displayedRead.nativeReadState == nil, let listed {
            // The directory and transcript can arrive in either order.
            guard listed.nativeReadState == nil, listed.updatedAtUnixMs == displayedRead.displayedActivityUnixMs else { return }
            guard listed.unread else {
                device.noteListedRead(id)
                return
            }
            listedActivity = listed.updatedAtUnixMs
        }
        device.markRead(displayedRead, visit: visit, listedActivity: listedActivity, refocused: refocused)
    }

    private var isReadForeground: Bool {
        #if VELUNE_DEV_CHECKS
        if readForegroundForCheck { return device.focusedConversation === self }
        #endif
        return ConversationWindowModel.readForegroundStore === self
    }
}
