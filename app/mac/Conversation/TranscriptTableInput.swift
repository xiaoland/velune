import Foundation
import VeluneBindings
import VeluneTranscriptModel

struct TranscriptJump: Equatable {
    var id: String
    var token: UInt64
}

struct TranscriptWorkStatus: Equatable, Sendable {
    var text: String
    var isLive: Bool
    var hidesWhenToolVisible = false
}

struct TranscriptOlderHistory: Equatable, Sendable {
    let title: String
    let enabled: Bool
    var automatic = false
}

struct TranscriptTableInput {
    let conversationID: String?
    let items: [TranscriptModel.Item]
    let revision: UInt64
    var previews: [SubmissionPreview] = []
    let workStatus: TranscriptWorkStatus?
    let outlineCollapsed: Bool
    let outlineAnchorID: String?
    let bottomRequest: UInt64
    let jump: TranscriptJump?
    var olderHistory: TranscriptOlderHistory? = nil
    var latestHistoryRefresh: UInt64 = 0
    var loadOlderHistory: () -> Void = {}
    var displayedReadLocation: TranscriptReadLocation? = nil
    var displayedRead: () -> Void = {}
    let followingChanged: (Bool) -> Void
    let outlineToggle: (String) -> Void
    let loadPayloads: ([String]) -> Void
    let openConversation: (String) -> Void
    let openAgentURI: (String) -> Void
    var openRemotePage: (URL) -> Bool = { _ in false }
    var openFile: (DeliveredMessage, TranscriptFileSource) -> Void = { _, _ in }
    var resolveAttachment: (DeliveredMessage, UInt32, @escaping (URL?) -> Void) -> Void = { _, _, reply in reply(nil) }
    let openArtifact: (ArtifactDocument) -> Void
    let editMessage: (String) -> (() -> Void)?
    var deleteMessage: (String) -> (() -> Void)? = { _ in nil }
    let forkConversation: (String) -> Void
    let describeSettings: (TranscriptTurn) -> TurnSettingsSummary?
}

struct TranscriptReadLocation: Equatable {
    let rowID: String?
    let workID: String?
}
