#if VELUNE_DEV_CHECKS
import VeluneBindings
import VeluneTranscriptModel

struct TranscriptFixture: TranscriptSource {
    let messages: [DeliveredMessage]
    let transcriptTurns: [TranscriptTurn]
    let transcriptItems: [TranscriptItem]
    let transcriptOutline: [TranscriptOutlineEntry]
    let transcriptMessageIdentities: [TranscriptMessageIdentity]
    let editableMessageIDs: Set<String>

    init(_ messages: [DeliveredMessage], turns: [TranscriptTurn] = [], items: [TranscriptItem]? = nil,
         outline: [String] = [], editable: Set<String> = [], rowID: (String) -> String = { $0 }) {
        self.messages = messages
        transcriptTurns = turns
        transcriptItems = items ?? messages.map { .message(id: rowID($0.id), messageId: $0.id) }
        transcriptOutline = outline.map { .init(id: rowID($0), messageId: $0) }
        transcriptMessageIdentities = messages.map { .init(id: rowID($0.id), messageId: $0.id) }
        editableMessageIDs = editable
    }
}
#endif
