import Foundation

/// The value sent to the host, reduced to the fields that decide whether a
/// later attempt is the same evidence or a genuinely new attempt.
struct ReadReceiptIdentity: Hashable {
    let runtimeID: String
    let conversationID: String
    let nativeConversationID: String?
    let nativeRevision: String?
    let displayedActivityUnixMs: Int64?
}

struct ConflictedReadReceipt: Equatable {
    let identity: ReadReceiptIdentity
    let listRevision: Int
    let focusGeneration: Int
}

enum ReadReceiptSendDecision: Equatable {
    case send
    case waitForDisplayedEnd
    case waitForListedRow
    case waitForAlignedList
}

enum ReadReceiptPolicy {
    /// Non-native read state is a comparison of the activity in the list row
    /// with the activity whose tail reached the transcript viewport. Sending
    /// earlier only asks the host to reject a stale overwrite.
    static func localSendDecision(listedConversationID: String?, listedUnread: Bool,
                                  listedHasNativeReadState: Bool, listedActivityUnixMs: Int64?,
                                  displayedActivityUnixMs: Int64?, displayedMatches: Bool) -> ReadReceiptSendDecision {
        guard displayedActivityUnixMs != nil, displayedMatches else { return .waitForDisplayedEnd }
        guard listedConversationID != nil, listedUnread else { return .waitForListedRow }
        guard !listedHasNativeReadState, listedActivityUnixMs == displayedActivityUnixMs else { return .waitForAlignedList }
        return .send
    }

    /// A rejection remains valid while nothing about the two inputs changed.
    /// A new list revision or a new focus/open generation is a deliberate new
    /// attempt, but unchanged state must not retry itself in a loop.
    static func mayAttempt(identity: ReadReceiptIdentity, conflict: ConflictedReadReceipt?,
                           listRevision: Int, focusGeneration: Int) -> Bool {
        guard let conflict, conflict.identity == identity else { return true }
        return conflict.listRevision != listRevision || conflict.focusGeneration != focusGeneration
    }
}
