import VeluneBindings

/// Stable presentation identity survives a native message ID change. Only the
/// model can replace row content or grant a new action to an existing row.
@MainActor
package final class TranscriptRow: @MainActor Identifiable {
    nonisolated package let id: String
    package private(set) var contentRevision: UInt64 = 0
    package private(set) var message: DeliveredMessage
    package private(set) var blockOffset: Int
    package private(set) var copies: Bool
    package private(set) var fork: String?
    package private(set) var edit: Bool

    private init(id: String, message: DeliveredMessage, blockOffset: Int, copies: Bool, fork: String?, edit: Bool) {
        self.id = id
        self.message = message
        self.blockOffset = blockOffset
        self.copies = copies
        self.fork = fork
        self.edit = edit
    }

    package func slice(_ range: TranscriptBlockRange) -> TranscriptRow? {
        let start = Int(range.start), end = Int(range.end)
        guard start < end, end <= message.blocks.count else { return nil }
        if start == 0 && end == message.blocks.count && range.id == id { return self }
        var fragment = message
        fragment.blocks = Array(message.blocks[start..<end])
        let row = TranscriptRow(id: range.id, message: fragment, blockOffset: blockOffset + start,
                                copies: false, fork: nil, edit: false)
        row.contentRevision = contentRevision
        return row
    }

    static func reconcile(_ source: some TranscriptSource, reusing previous: [TranscriptRow],
                          editing: TranscriptModel.Editing) -> (rows: [TranscriptRow], changed: Bool) {
        let identities = Dictionary(uniqueKeysWithValues: source.transcriptMessageIdentities.map { ($0.messageId, $0.id) })
        let existing = Dictionary(uniqueKeysWithValues: previous.map { ($0.id, $0) })
        let editable = editing == .disabled ? [] : source.editableMessageIDs
        var changed = false

        func row(_ id: String, _ message: DeliveredMessage, copies: Bool, fork: String? = nil, blockOffset: Int = 0) -> TranscriptRow {
            let edit = editable.contains(message.id)
            guard let row = existing[id] else {
                changed = true
                return TranscriptRow(id: id, message: message, blockOffset: blockOffset, copies: copies, fork: fork, edit: edit)
            }
            if row.message != message {
                row.message = message
                row.contentRevision &+= 1
                changed = true
            }
            if row.blockOffset != blockOffset { row.blockOffset = blockOffset; changed = true }
            if row.copies != copies { row.copies = copies; changed = true }
            if row.fork != fork { row.fork = fork; changed = true }
            if row.edit != edit { row.edit = edit; changed = true }
            return row
        }

        let turns = source.transcriptTurns
        let replies = Dictionary(turns.flatMap { turn in turn.segments.compactMap { segment in segment.reply.map { ($0.messageId, $0) } } },
                                 uniquingKeysWith: { first, _ in first })
        let forkTurns = Dictionary(turns.compactMap { turn -> (String, String)? in
            guard turn.canFork else { return nil }
            if let reply = turn.segments.compactMap(\.reply).last { return (reply.messageId, turn.userMessageId) }
            return turn.userMessageId.hasPrefix("cohub-user:") ? (turn.userMessageId, turn.userMessageId) : nil
        }, uniquingKeysWith: { first, _ in first })
        let rows = source.messages.flatMap { message -> [TranscriptRow] in
            guard let id = identities[message.id] else { preconditionFailure("Missing transcript presentation identity") }
            let user = message.role == .user
            let fork = forkTurns[message.id]
            guard let replyRange = replies[message.id] else { return [row(id, message, copies: user, fork: fork)] }
            let start = Int(replyRange.start), end = min(Int(replyRange.end), message.blocks.count)
            let final = message.role == .assistant && message.completed
            guard start > 0, start < message.blocks.count else {
                return [row(replyRange.id, message, copies: user || (final && start == 0), fork: start == 0 ? fork : nil)]
            }
            var work = message, reply = message
            work.blocks = Array(message.blocks[..<start])
            reply.blocks = Array(message.blocks[start..<end])
            return [row(id, work, copies: false), row(replyRange.id, reply, copies: final, fork: fork, blockOffset: start)]
        }
        return (rows, changed || previous.count != rows.count || zip(previous, rows).contains { $0 !== $1 })
    }
}
