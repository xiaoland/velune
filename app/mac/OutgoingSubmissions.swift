import Combine
import Foundation
import VeluneBindings
import VeluneTranscriptModel

@MainActor final class OutgoingSubmissions {
    private struct Submission {
        let id: String
        let text: String
        let attachments: [String]
        let steering: Bool
        let showsInTranscript: Bool
        let previousUserRowID: String?
        let previousUserCount: Int
        var receiptSettled = false
        var unconfirmed = false
        var status: SubmissionPreview.Status { receiptSettled ? .accepted : unconfirmed ? .unconfirmed : .sending }
        var submittedMessageID: String?
        var echoVisible = false
        var pendingQueueID: String?
        var queueObserved = false
        var visible = true
    }
    private var submissions: [Submission] = []
    let changes = PassthroughSubject<Void, Never>()
    var previews: [SubmissionPreview] {
        submissions.compactMap { submission in
            guard submission.showsInTranscript, submission.visible, !submission.echoVisible,
                  !submission.queueObserved, submission.pendingQueueID == nil else { return nil }
            let blocks = (submission.text.isEmpty ? [] : [DeliveredBlock.text(text: submission.text)])
                + submission.attachments.map(Self.attachmentBlock)
            return SubmissionPreview(id: submission.id, blocks: blocks, status: submission.status)
        }
    }
    private static func attachmentBlock(_ path: String) -> DeliveredBlock {
        let mediaType: String? = switch URL(fileURLWithPath: path).pathExtension.lowercased() {
        case "png": "image/png"
        case "jpg", "jpeg": "image/jpeg"
        case "gif": "image/gif"
        case "webp": "image/webp"
        default: nil
        }
        return mediaType.map { .image(mediaType: $0, source: .path(path: path)) } ?? .file(path: path)
    }
    var queued: [QueuedMessage] {
        submissions.compactMap { submission in
            guard let queueID = submission.pendingQueueID else { return nil }
            return QueuedMessage(id: queueID, submissionId: submission.id, text: submission.text,
                                 attachments: submission.attachments, pendingSteer: submission.steering)
        }
    }

    nonisolated static func makeID() -> String { "submission:" + UUID().uuidString.lowercased() }

    func begin(text: String, attachments: [String], sendingFrom snapshot: ConversationSnapshot? = nil,
               steering: Bool = false, queued: Bool = false, id: String = OutgoingSubmissions.makeID()) -> String {
        // A new send means the reader moved past an earlier unconfirmed one; its draft and problem record remain.
        submissions.removeAll(where: \.unconfirmed)
        submissions.append(Submission(id: id, text: text, attachments: attachments, steering: steering,
                                      showsInTranscript: !queued, previousUserRowID: snapshot?.transcriptOutline.last?.id,
                                      previousUserCount: snapshot?.transcriptOutline.count ?? 0))
        if !queued { changes.send() }
        return id
    }

    /// Resolve a transport response against the queue already observed by this client.
    func settle(_ id: String, result: Result<SnapshotResult, Error>, conversationID: String,
                createdID: String? = nil) -> MessageSubmission.Outcome {
        let observed = submissions.contains { $0.id == id && $0.queueObserved }
        let outcome = MessageSubmission.Outcome.resolve(result, conversationID: conversationID,
                                                        createdID: createdID, queueObserved: observed)
        switch outcome {
        case .accepted(_, let receipt):
            let response = try? result.get()
            accept(id, receipt: receipt, hasSnapshot: response?.snapshot != nil, submittedMessageID: response?.submittedMessageId)
        case .interrupted:
            if let index = submissions.firstIndex(where: { $0.id == id }) {
                submissions.remove(at: index)
                changes.send()
            }
        }
        return outcome
    }

    private func accept(_ id: String, receipt: SubmissionReceipt?, hasSnapshot: Bool, submittedMessageID: String?) {
        guard let index = submissions.firstIndex(where: { $0.id == id }) else { return }
        submissions[index].unconfirmed = false
        switch receipt {
        case .queued(let queueID):
            if !hasSnapshot, !submissions[index].queueObserved, submissions[index].visible {
                submissions[index].pendingQueueID = queueID
            } else {
                submissions.remove(at: index)
            }
        case .sending, nil:
            if submissions[index].showsInTranscript && submissions[index].visible && !submissions[index].queueObserved {
                submissions[index].receiptSettled = true
                submissions[index].submittedMessageID = submittedMessageID
            } else {
                submissions.remove(at: index)
            }
        }
        changes.send()
    }

    /// The call ended without an answer. Keep the message in place until its receipt settles.
    func markUnconfirmed(_ id: String) {
        guard let index = submissions.firstIndex(where: { $0.id == id }) else { return }
        if submissions[index].showsInTranscript, submissions[index].visible { submissions[index].unconfirmed = true }
        else { submissions.remove(at: index) }
        changes.send()
    }

    func confirm(_ id: String) { accept(id, receipt: nil, hasSnapshot: false, submittedMessageID: nil) }

    func remove(_ id: String) {
        guard let index = submissions.firstIndex(where: { $0.id == id }) else { return }
        submissions.remove(at: index)
        changes.send()
    }

    func reset() {
        submissions.removeAll { $0.pendingQueueID != nil || $0.receiptSettled || $0.unconfirmed }
        for index in submissions.indices { submissions[index].visible = false }
        changes.send()
    }

    func reconcile(_ snapshot: ConversationSnapshot, afterReceipt: Bool = false) {
        guard !submissions.isEmpty else { return }
        let observed = Set(snapshot.followUp.queue.compactMap(\.submissionId))
        let queueIDs = Set(snapshot.followUp.queue.map(\.id))
        var changed = false
        submissions.removeAll { submission in
            if let queueID = submission.pendingQueueID, !afterReceipt || queueIDs.contains(queueID) {
                changed = true
                return true
            }
            return false
        }
        for index in submissions.indices {
            if observed.contains(submissions[index].id), !submissions[index].queueObserved {
                submissions[index].queueObserved = true
                changed = true
            }
            guard submissions[index].visible, submissions[index].showsInTranscript else { continue }
            let echoVisible = Self.echoVisible(for: submissions[index], in: snapshot)
            if submissions[index].echoVisible != echoVisible {
                submissions[index].echoVisible = echoVisible
                changed = true
            }
        }
        let count = submissions.count
        submissions.removeAll { submission in
            if submission.unconfirmed, submission.echoVisible || submission.queueObserved { return true }
            guard submission.receiptSettled else { return false }
            return submission.echoVisible || submission.queueObserved
                || (!afterReceipt && snapshot.runState != .running && snapshot.runState != .stopping)
        }
        if changed || submissions.count != count { changes.send() }
    }

    private static func echoVisible(for submission: Submission, in snapshot: ConversationSnapshot) -> Bool {
        guard let candidate = submissionEchoCandidate(submittedMessageId: submission.submittedMessageID,
                previousAnchor: submission.previousUserRowID, previousCount: UInt64(submission.previousUserCount),
                outline: snapshot.transcriptOutline, confirmations: snapshot.messageIdentityConfirmations) else { return false }
        return submissionEchoMatches(candidate: candidate, text: submission.text,
                                     hasAttachments: !submission.attachments.isEmpty,
                                     message: snapshot.messages.first { $0.id == candidate.messageId })
    }

    static func queuedCancellation(_ receipt: SubmissionReceipt?, snapshot: DeliveredSnapshot? = nil) -> SendQueueOperation? {
        guard case .queued(let id) = receipt else { return nil }
        let revision = snapshot?.followUp.queue.first(where: { $0.id == id })?.actions.remove.expectedRevision
        return .remove(id: id, expectedRevision: revision)
    }
}
