import Foundation

/// Native read markers and local display evidence both need the result end on screen.
/// A conflicting receipt blocks only that exact reference.
@MainActor
final class ReadReceipts {
    private var markingRead: Set<ConversationReference> = []
    private var seenCursor: TranscriptCursor?
    private var conflictedRead: ConflictedReadReceipt?
    private var focusGeneration = 0
    private var visitStarted = ContinuousClock.now

    /// The user opened the conversation again. Returning to the app is not a new visit.
    func beginVisit() { visitStarted = .now }

    func resume() {
        seenCursor = nil
        focusGeneration &+= 1
    }

    private func identity(of reference: ConversationReference) -> ReadReceiptIdentity {
        ReadReceiptIdentity(runtimeID: reference.runtimeId, conversationID: reference.conversationId,
                            nativeConversationID: reference.nativeReadState?.conversationId,
                            nativeRevision: reference.nativeReadState?.revision,
                            displayedActivityUnixMs: reference.displayedActivityUnixMs)
    }

    private func conflict(_ identity: ReadReceiptIdentity, listRevision: Int) {
        conflictedRead = ConflictedReadReceipt(identity: identity, listRevision: listRevision,
                                               focusGeneration: focusGeneration)
    }

    func markSeen(in model: ConversationModel, listed: ListedConversation?, displayed: ConversationReference?,
                  listRevision: Int) async -> ConfigurationSnapshot? {
        guard model.peer != "preview" else { return nil }
        guard let shown = model.snapshot, shown.cursor != seenCursor,
              shown.conversation.parentConversationId == nil else { return nil }
        let reference = shown.conversation.organizationReference(markingRead: true)
        let identity = identity(of: reference)
        if let native = shown.conversation.nativeReadState {
            guard native.unread, displayed == reference,
                  !markingRead.contains(where: { $0.nativeReadState != nil }) else { return nil }
        } else {
            let matchesConversation = listed?.conversation.id == shown.conversation.id
            let decision = ReadReceiptPolicy.localSendDecision(
                listedConversationID: matchesConversation ? listed?.conversation.id : nil,
                listedUnread: listed?.unread == true,
                listedHasNativeReadState: listed?.conversation.nativeReadState != nil,
                listedActivityUnixMs: listed?.conversation.updatedAtUnixMs,
                displayedActivityUnixMs: reference.displayedActivityUnixMs,
                displayedMatches: displayed == reference)
            guard decision == .send else { return nil }
        }
        guard ReadReceiptPolicy.mayAttempt(identity: identity, conflict: conflictedRead,
                                           listRevision: listRevision, focusGeneration: focusGeneration) else { return nil }
        guard markingRead.insert(reference).inserted else { return nil }
        defer { markingRead.remove(reference) }
        let visitStarted = visitStarted
        let work = await ProblemStore.shared.begin()
        let origin = AppProblem.Origin.conversation(model.currentTarget)
        do {
            let receipt = try await model.client.application(model.peer, operation: .conversationWrite) { app in
                try app.organizeConversations(conversations: [reference], change: .noteDisplayed(
                    viewingMs: UInt64(max(0, visitStarted.duration(to: .now) / .milliseconds(1)))))
            }
            if let status = receipt.items.first?.status, status.managementDetail != nil {
                if case .unknown = status { conflict(identity, listRevision: listRevision) }
                if case .rejected(let failure) = status, failure.code == "read_state_conflict" {
                    conflict(identity, listRevision: listRevision)
                    return nil
                }
                switch status {
                case .unknown(let failure), .rejected(let failure), .partial(_, let failure):
                    ProblemStore.shared.record(failure, source: "标为已读", context: model.problemContext, origin: origin, work: work, key: "mark-read")
                default:
                    break
                }
                return nil
            }
            ProblemStore.shared.recover(key: "mark-read", origin: origin, work: work)
            if model.snapshot?.cursor == shown.cursor { seenCursor = shown.cursor }
            if conflictedRead?.identity == identity { conflictedRead = nil }
            switch receipt.listing {
            case .refreshed(let snapshot): return snapshot
            case .failed(let failure):
                ProblemStore.shared.record(failure, source: "刷新会话列表", context: model.problemContext,
                                           origin: .device(model.peer), work: work, key: "configuration-list")
            case .notAttempted: break
            }
            return nil
        } catch is CancellationError {
            return nil
        } catch {
            if case .Diagnostic(_, "displayed_activity_conflict", _, _, _, _, _)? = error as? BindingError {
                conflict(identity, listRevision: listRevision)
                return nil
            }
            ProblemStore.shared.record(error, source: "标为已读", context: model.problemContext, origin: origin, work: work, key: "mark-read")
            return nil
        }
    }
}
