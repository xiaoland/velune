import VeluneBindings

/// All fields describe one revision. A presentation never joins messages from
/// one refresh to the outline, stable row IDs or edit permissions of another.
package protocol TranscriptSource {
    var messages: [DeliveredMessage] { get }
    var transcriptTurns: [TranscriptTurn] { get }
    var transcriptItems: [TranscriptItem] { get }
    var transcriptOutline: [TranscriptOutlineEntry] { get }
    var transcriptMessageIdentities: [TranscriptMessageIdentity] { get }
    var editableMessageIDs: Set<String> { get }
}

/// Local submissions can appear and settle between two delivered revisions.
package struct SubmissionPreview: Equatable {
    package enum Status: Equatable, Sendable { case sending, unconfirmed, accepted }

    package let id: String
    package let blocks: [DeliveredBlock]
    package let status: Status

    package init(id: String, blocks: [DeliveredBlock], status: Status) {
        self.id = id
        self.blocks = blocks
        self.status = status
    }
}
