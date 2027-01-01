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
        if next.receiptSettled,
           next.echoVisible || next.queueObserved || (!justAcknowledged && !running) {
            return nil
        }
        return next
    }

    private func hasEcho(in snapshot: DeliveredSnapshot, message: (String) -> DeliveredMessage?) -> Bool {
        if let submittedMessageId {
            let current = snapshot.messageIdentityConfirmations.first { $0.previousId == submittedMessageId }?.currentId ?? submittedMessageId
            if snapshot.transcriptOutline.contains(where: { $0.messageId == current }) { return true }
            if current != submittedMessageId { return false }
        }
        let outline = snapshot.transcriptOutline
        let index: Int
        if let anchor = previousLastRowId {
            guard let anchorIndex = outline.firstIndex(where: { $0.id == anchor }) else {
                // A read-only history can be rebound with new row identifiers. Only
                // accept that shape when exactly one user row appeared after it.
                guard outline.count == previousUserCount + 1, submittedMessageId == nil else { return false }
                index = outline.endIndex - 1
                return echoMessage(at: index, outline: outline, message: message)
            }
            guard submittedMessageId == nil else { return false }
            index = anchorIndex + 1
        } else {
            guard submittedMessageId == nil else { return false }
            index = 0
        }
        return echoMessage(at: index, outline: outline, message: message)
    }

    private func echoMessage(at index: Int, outline: [TranscriptOutlineEntry],
                             message: (String) -> DeliveredMessage?) -> Bool {
        guard outline.indices.contains(index), let echoed = message(outline[index].messageId), echoed.role == .user else { return false }
        guard !echoed.blocks.contains(where: { if case .agentSender = $0 { return true }; return false }) else { return false }
        let text = echoed.blocks.compactMap { block -> String? in
            if case .text(let text) = block { return text }
            return nil
        }.joined(separator: "\n\n").trimmingCharacters(in: .whitespacesAndNewlines)
        let attachments = echoed.blocks.compactMap(Self.attachmentIdentity).sorted()
        return text == content.text.trimmingCharacters(in: .whitespacesAndNewlines)
            && attachments == blocks.compactMap(Self.attachmentIdentity).sorted()
    }

    private static func attachment(_ file: ComposerAttachment) -> DeliveredBlock {
        switch URL(fileURLWithPath: file.name).pathExtension.lowercased() {
        case "png", "jpg", "jpeg", "gif", "webp":
            .image(mediaType: nil, source: .path(path: file.name))
        default:
            .file(path: file.name, bytes: file.bytes)
        }
    }

    private static func attachmentIdentity(_ block: DeliveredBlock) -> String? {
        switch block {
        case .file(let path, _): "file:" + URL(fileURLWithPath: path).lastPathComponent
        case .image: "image"
        default: nil
        }
    }
}

extension Array where Element == OutgoingMessage {
    var previews: [OutgoingMessage] { filter(\.showsPreview) }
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
