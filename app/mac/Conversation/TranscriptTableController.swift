import AppKit
import Combine
import QuartzCore
import VeluneBindings
import VeluneTranscriptModel
import VeluneTranscriptRendering

@MainActor final class TranscriptTableController: NSObject, NSTextViewDelegate {
    enum Entry {
        case olderHistory(TranscriptOlderHistory)
        case message(TranscriptRow)
        case submission(SubmissionPreview)
        case work(TranscriptModel.WorkPresentation, label: String, expandable: Bool, settings: TurnSettingsSummary?)
        case toolGroup(TranscriptToolGroup, turnID: String)
        case workStatus(TranscriptWorkStatus)
        case end
        var id: String {
            switch self {
            case .olderHistory: return "transcript-older-history"
            case .message(let row): return row.id
            case .submission(let preview): return preview.id
            case .work(let turn, _, _, _): return TranscriptModel.Item.workID(for: turn)
            case .toolGroup(let group, _): return group.id
            case .workStatus: return "transcript-work-status"
            case .end: return "transcript-end"
            }
        }
    }
    typealias ContentKey = TranscriptRowContent.Key
    struct Measured {
        var key: ContentKey
        var width: CGFloat
        var layout: TranscriptRowLayout
    }
    final class MeasureToken: @unchecked Sendable {
        private let lock = NSLock()
        private var value = false
        var cancelled: Bool { lock.lock(); defer { lock.unlock() }; return value }
        func cancel() { lock.lock(); value = true; lock.unlock() }
    }
    struct MeasureJob: Sendable {
        var id: String
        var content: TranscriptRowContent
        var rendered: RenderedMessage?
    }
    struct MeasureResult: @unchecked Sendable {
        var id: String
        var key: ContentKey
        var revision: UInt64?
        var rendered: RenderedMessage?
        var layout: TranscriptRowLayout
    }
    typealias Anchor = (id: String, offset: CGFloat)
    struct OutlineTransition {
        var target: [Entry]
        var changing: [Bool]
        var full: [CGFloat]
        var collapsing: Bool
        var anchorID: String
        var startOffset: CGFloat
        var endOffset: CGFloat
        var wasFollowing: Bool
        var start: CFTimeInterval
        var link: CADisplayLink?
        var eased: CGFloat = 0
    }
    static let transitionDuration: CFTimeInterval = 0.3

    var input: TranscriptTableInput?
    var findChanges: AnyCancellable?
    private var dateEnvironmentChanges: AnyCancellable?
    var findQuery = ""
    var anchorBeforeFind: Anchor?

    var scroll: NSScrollView?
    private var shownBy = 0
    weak var document: TranscriptDocumentView?
    var entries: [Entry] = []
    var indexByID: [String: Int] = [:]
    var conversationID: String?
    private var revision: UInt64?
    var hasCurrentReadLayout: Bool {
        input?.conversationID == conversationID && input?.revision == revision
            && input?.outlineCollapsed == outlineCollapsed
    }
    private var workStatus: TranscriptWorkStatus?
    private var olderHistory: TranscriptOlderHistory?
    var needsEntryRebuild = false
    var outlineCollapsed = false
    var transition: OutlineTransition?
    var expandedWork: Set<String> = []
    var workIntent: [String: Bool] = [:]
    var expandedToolGroups: Set<String> = []
    var findToolGroups: Set<String> = []
    var findWork: Set<String> = []
    var findBlocks: [String: Set<String>] = [:]
    var workChildParents: [String: String] = [:]
    var displayedWorkRows: [String: String] = [:]
    var collapsedRunningWork: Set<String> = []
    /// The timeline entry the Rust projection marks as in progress.
    var activeStandaloneToolIDs: Set<String> = []
    var liveStepID: String?
    var expandedBlocks: [String: Set<String>] = [:]
    struct Position {
        var anchor: Anchor?
        var following: Bool
        var workIntent: [String: Bool]
        var expandedToolGroups: Set<String>
        var expandedWork: Set<String>
        var collapsedRunningWork: Set<String>
        var expandedBlocks: [String: Set<String>]
    }
    var positions: [String: Position] = [:]
    var restoring: String?

    var rendered: [String: (revision: UInt64, value: RenderedMessage)] = [:]
    var measured: [String: Measured] = [:]
    var heights: [CGFloat] = []
    var offsets: [CGFloat] = [0]
    var lastKnown: [String: CGFloat] = [:]
    let measurer = TextMeasurer()
    let measureQueue = DispatchQueue(label: "local.velune.transcript-measure", qos: .utility)
    var measureToken: MeasureToken?
    var measureScheduled = false

    var visibleCells: [String: TranscriptCellView] = [:]
    var reusableCells: [TranscriptCellView] = []

    var width: CGFloat = 800
    var following = true
    var programmatic = 0
    var lastOrigin: CGFloat = 0
    var clipSize: NSSize = .zero
    var lastBottomRequest: UInt64?
    var olderLoadRequest: UUID?
    var previousMessagePending = false
    var lastHistoryRefresh: UInt64 = 0
    var lastJumpToken: UInt64?
    var lastReflow: CFTimeInterval = 0
    var reflowPending = false
    var settleWork: DispatchWorkItem?
    var dockMotionAnchor: Anchor?
    static let reflowInterval: CFTimeInterval = 0.1
    static let settleDelay: TimeInterval = 0.15
    #if VELUNE_DEV_CHECKS
    var didReflowForCheck: ((TimeInterval) -> Void)?
    #endif

    var selectedID: String?
    let selectionOutline = TranscriptSelectionOutline()

    func view() -> NSScrollView {
        shownBy += 1
        if let scroll { return scroll }
        let scroll = NSScrollView()
        scroll.hasVerticalScroller = true
        scroll.autohidesScrollers = true
        scroll.drawsBackground = true
        scroll.backgroundColor = .windowBackgroundColor
        let document = TranscriptDocumentView()
        document.controller = self
        // 重新挂载标签时视口会先变成零宽，再回到原尺寸。宽度始终跟随视口，
        // 即使这时消息更新、行高未变，也不依赖下一次重排来恢复。
        document.autoresizingMask = [.width]
        scroll.documentView = document
        self.scroll = scroll
        self.document = document
        let clip = scroll.contentView
        clip.postsBoundsChangedNotifications = true
        clip.postsFrameChangedNotifications = true
        NotificationCenter.default.addObserver(self, selector: #selector(clipBoundsChanged), name: NSView.boundsDidChangeNotification, object: clip)
        NotificationCenter.default.addObserver(self, selector: #selector(clipFrameChanged), name: NSView.frameDidChangeNotification, object: clip)
        NotificationCenter.default.addObserver(self, selector: #selector(liveResizeEnded), name: NSWindow.didEndLiveResizeNotification, object: nil)
        NotificationCenter.default.addObserver(self, selector: #selector(dockMotionStarted), name: .workspaceDockMotionStarted, object: nil)
        NotificationCenter.default.addObserver(self, selector: #selector(dockMotionEnded), name: .workspaceDockMotionEnded, object: nil)
        NotificationCenter.default.addObserver(self, selector: #selector(liveScrollStarted), name: NSScrollView.willStartLiveScrollNotification, object: scroll)
        NotificationCenter.default.addObserver(self, selector: #selector(typographyChanged), name: .veluneAppearanceChanged, object: nil)
        dateEnvironmentChanges = Publishers.MergeMany([
            Notification.Name.NSCalendarDayChanged,
            .NSSystemTimeZoneDidChange,
            .NSSystemClockDidChange,
            NSLocale.currentLocaleDidChangeNotification,
        ].map { NotificationCenter.default.publisher(for: $0) })
            .receive(on: DispatchQueue.main)
            .sink { [weak self] _ in self?.dateEnvironmentChanged() }
        return scroll
    }

    func viewRemoved() {
        shownBy -= 1
        if shownBy == 0 {
            finishTransition()
            input = nil
            measureToken?.cancel()
            settleWork?.cancel()
            olderLoadRequest = nil
            previousMessagePending = false
        }
    }

    @objc func typographyChanged() {
        finishTransition()
        measureToken?.cancel()
        if let clipWidth = scroll?.contentView.bounds.width, clipWidth > 0 { width = clipWidth }
        rendered.removeAll(); measured.removeAll(); lastKnown.removeAll()
        for cell in visibleCells.values { cell.configurationToken = nil }
        rebuildEntries()
    }

    func dateEnvironmentChanged() {
        finishTransition()
        measureToken?.cancel()
        measured.removeAll()
        for cell in visibleCells.values { cell.configurationToken = nil }
        rebuildEntries()
    }

    func update(_ next: TranscriptTableInput) {
        let attaching = input == nil
        let contentChanged = next.conversationID != conversationID || next.revision != revision ||
            next.workStatus != workStatus || next.olderHistory != olderHistory
        let outlineChanged = next.outlineCollapsed != outlineCollapsed
        let newestHistory = next.latestHistoryRefresh != lastHistoryRefresh
        let scrollRequested = newestHistory || lastBottomRequest != next.bottomRequest || next.jump?.token != lastJumpToken
        if scrollRequested || outlineChanged || next.conversationID != conversationID {
            dockMotionAnchor = nil
            previousMessagePending = false
        }
        if contentChanged || outlineChanged || scrollRequested || needsEntryRebuild { finishTransition() }
        let prependAnchor = next.conversationID == conversationID && next.revision != revision
            ? captureHistoryAnchor() : nil
        input = next
        clipFrameChanged()
        var restored: Position?
        if next.conversationID != conversationID {
            if let previous = conversationID {
                let anchor = following ? nil : (captureHistoryAnchor() ?? captureAnchor())
                positions[previous] = Position(anchor: anchor, following: following, workIntent: workIntent,
                    expandedToolGroups: expandedToolGroups, expandedWork: expandedWork,
                    collapsedRunningWork: collapsedRunningWork, expandedBlocks: expandedBlocks)
            }
            if let id = next.conversationID {
                if restoring == id { restored = positions[id] }
                restoring = nil
            }
            conversationID = next.conversationID
            selectedID = nil
            expandedWork = restored?.expandedWork ?? []; collapsedRunningWork = restored?.collapsedRunningWork ?? []; expandedBlocks = restored?.expandedBlocks ?? [:]
            workIntent = restored?.workIntent ?? [:]
            expandedToolGroups = restored?.expandedToolGroups ?? []
            findToolGroups = []; findWork = []; findBlocks = [:]; workChildParents = [:]
            rendered = [:]; measured = [:]; lastKnown = [:]
            entries = []; indexByID = [:]; heights = []; offsets = [0]
            for cell in visibleCells.values { recycle(cell) }
            visibleCells = [:]
            revision = nil
            following = true
            measureToken?.cancel()
        }
        if contentChanged || outlineChanged || needsEntryRebuild {
            revision = next.revision
            workStatus = next.workStatus
            olderHistory = next.olderHistory
            outlineCollapsed = next.outlineCollapsed
            if outlineChanged, !contentChanged, !scrollRequested, !needsEntryRebuild, !entries.isEmpty {
                changeOutline(anchorID: next.outlineAnchorID)
            } else {
                rebuildEntries(anchor: prependAnchor)
            }
        }
        if newestHistory || lastBottomRequest != next.bottomRequest {
            lastHistoryRefresh = next.latestHistoryRefresh
            lastBottomRequest = next.bottomRequest
            setFollowing(true)
            scrollToBottom()
            materializeVisibleRows()
        }
        if let jump = next.jump, jump.token != lastJumpToken {
            lastJumpToken = jump.token
            scrollTo(revealFindResult(jump.id), alignBottom: true)
        }
        if let restored, !restored.following, let anchor = restored.anchor { scrollTo(anchor.id, offset: anchor.offset) }
        if contentChanged || attaching { requestFindPayloads() }
        if attaching { scheduleBackgroundMeasure() }
        if contentChanged { continuePreviousMessage() }
        loadOlderNearTop()
    }

}

#if VELUNE_DEV_CHECKS
extension TranscriptTableController {
    var selectionOutlineIsFrontmostForCheck: Bool { document?.subviews.last === selectionOutline }
    var scrollForCheck: NSScrollView? { scroll }
    var contentWidthForCheck: CGFloat { TranscriptRowLayout.column(for: width).width }
    var readingAnchorForCheck: (id: String, offset: CGFloat)? { captureAnchor() }
    func positionReadingForCheck(on id: String) { scrollTo(id) }
}
#endif
