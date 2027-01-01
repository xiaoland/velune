import AppKit
import Combine

@MainActor final class TranscriptReading: ObservableObject {
    @Published var following = true
    var bottomRequest: UInt64 = 0
    var handledScrollRequest: UInt64 = 0
    var outlineAnchorID: String?
    let table = TranscriptTableController()
}
