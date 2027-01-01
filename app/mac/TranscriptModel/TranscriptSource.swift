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
    package let id: String
    package let blocks: [DeliveredBlock]
    package let sending: Bool

    package init(id: String, blocks: [DeliveredBlock], sending: Bool) {
        self.id = id
        self.blocks = blocks
        self.sending = sending
    }
}
