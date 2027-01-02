import Foundation

/// One optimistic user row owned by the composer. The receipt ledger is kept
/// separate from the visible draft so a later steer cannot erase an earlier
/// send whose echo has not arrived yet.
struct OutgoingMessage: Equatable, Hashable {
    let id: String
    let content: ComposerInputContent
    let previousLastRowId: String?
    let previousUserCount: Int
    let showsInTranscript: Bool
    let steering: Bool
    var receiptSettled = false
    var unconfirmed = false
    var submittedMessageId: String?
    var echoVisible = false
    var pendingQueueId: String?
    var queueObserved = false
    var visible = true

    init(id: String, content: ComposerInputContent, snapshot: DeliveredSnapshot?, showsInTranscript: Bool, steering: Bool = false) {
        self.id = id
        self.content = content
        previousLastRowId = snapshot?.transcriptOutline.last?.id
        previousUserCount = snapshot?.transcriptOutline.count ?? 0
        self.showsInTranscript = showsInTranscript
        self.steering = steering
    }

    var acknowledged: Bool { receiptSettled }
    var showsPreview: Bool {
        showsInTranscript && visible && !echoVisible && !queueObserved && pendingQueueId == nil
    }

    var blocks: [DeliveredBlock] {
        (content.text.isEmpty ? [] : [DeliveredBlock.text(text: content.text)])
            + content.attachments.map(Self.attachment)
    }

    var message: DeliveredMessage {
        DeliveredMessage(stamp: 0, completed: false, id: "outgoing:" + id, role: .user,
                         timestampUnixMs: nil, blocks: blocks, delivery: acknowledged ? .written : .unconfirmed)
    }

    var queuedMessage: QueuedMessage? {
        guard let pendingQueueId, visible else { return nil }
        return QueuedMessage(id: pendingQueueId, submissionId: id, text: content.text,
                             attachments: content.attachments.map { "composer:" + $0.id }, pendingSteer: steering)
    }

    func reconciled(in snapshot: DeliveredSnapshot, justAcknowledged: Bool,
                    message: (String) -> DeliveredMessage?) -> OutgoingMessage? {
        var next = self
        let queueIDs = Set(snapshot.followUp.queue.map(\.id))
        if let pendingQueueId = next.pendingQueueId, !justAcknowledged || queueIDs.contains(pendingQueueId) {
            return nil
        }
        if snapshot.followUp.queue.contains(where: { $0.submissionId == id }) {
            next.queueObserved = true
        }
        guard next.visible, next.showsInTranscript else {
            return next.receiptSettled && next.queueObserved ? nil : next
        }
        next.echoVisible = next.hasEcho(in: snapshot, message: message)
        let running = snapshot.runState == .running || snapshot.runState == .stopping
        if next.unconfirmed, next.echoVisible || next.queueObserved { return nil }
        if next.receiptSettled,
           next.echoVisible || next.queueObserved || (!justAcknowledged && !running) {
            return nil
        }
        return next
    }

    private func hasEcho(in snapshot: DeliveredSnapshot, message: (String) -> DeliveredMessage?) -> Bool {
        guard let candidate = submissionEchoCandidate(submittedMessageId: submittedMessageId,
                previousAnchor: previousLastRowId, previousCount: UInt64(previousUserCount),
                outline: snapshot.transcriptOutline, confirmations: snapshot.messageIdentityConfirmations) else { return false }
        return submissionEchoMatches(candidate: candidate, text: content.text,
                                     hasAttachments: !content.attachments.isEmpty,
                                     message: message(candidate.messageId))
    }

    private static func attachment(_ file: ComposerAttachment) -> DeliveredBlock {
        switch URL(fileURLWithPath: file.name).pathExtension.lowercased() {
        case "png", "jpg", "jpeg", "gif", "webp":
            .image(mediaType: nil, source: .path(path: file.name))
        default:
            .file(path: file.name, bytes: file.bytes)
        }
    }


}

extension Array where Element == OutgoingMessage {
    var previews: [OutgoingMessage] { filter(\.showsPreview) }

    /// The call ended without an answer. Keep the message in place until its receipt settles.
    mutating func markUnconfirmed(_ id: String) {
        guard let index = firstIndex(where: { $0.id == id }) else { return }
        if self[index].showsInTranscript, self[index].visible { self[index].unconfirmed = true }
        else { remove(at: index) }
    }

    mutating func settleUnconfirmed(_ id: String, _ status: ComposerSubmissionStatus) {
        guard let index = firstIndex(where: { $0.id == id && $0.unconfirmed }) else { return }
        switch status {
        case .accepted:
            self[index].unconfirmed = false
            self[index].receiptSettled = true
        case .notSent: remove(at: index)
        case .unknown, .registered, .dispatching: break
        }
    }
    var pendingQueuedMessages: [QueuedMessage] { compactMap(\.queuedMessage) }

    mutating func reconcile(in snapshot: DeliveredSnapshot, justAcknowledged: Bool,
                            message: (String) -> DeliveredMessage?) {
        self = compactMap { $0.reconciled(in: snapshot, justAcknowledged: justAcknowledged, message: message) }
    }

    mutating func reset() {
        removeAll { $0.pendingQueueId != nil || $0.receiptSettled }
        for index in indices { self[index].visible = false }
    }
}
