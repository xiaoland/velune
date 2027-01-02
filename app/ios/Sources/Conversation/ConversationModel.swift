import Combine
import SwiftUI

struct TranscriptScrollRequest: Equatable {
    let id = UUID()
    let item: String?
}

enum ManualTranscriptRefresh: Equatable {
    case idle, running, succeeded
}

@MainActor
final class ConversationModel: ObservableObject {
    let client: RemoteClient
    var peer: String { target.peer }
    let target: ConversationTarget
    private var transcript = ConversationTranscript()
    private(set) var requests: [ConversationRequest] = []
    private var retainedRequests: [ConversationRequest] = []
    private var settledRequestIDs: Set<String> = []
    private var opening = false
    private let intents = ConversationIntentQueue()
    private var olderHistory: Task<Void, Never>?
    @Published var busy = false
    @Published var pendingStop: String?
    @Published var activeTakeover: ExternalController?
    @Published var takeoverFailure: (runtimeID: String, conversationID: String, owner: ExternalController, message: String)?
    var currentTakeoverFailure: String? {
        guard let failure = takeoverFailure, let snapshot,
              failure.runtimeID == snapshot.contextRuntimeId, failure.conversationID == snapshot.conversation.id,
              failure.owner == snapshot.followUp.externalController else { return nil }
        return failure.message
    }
    @Published var loading = true
    @Published var failure: String? { didSet { clearFailureOnRead = false } }
    private var clearFailureOnRead = false
    @Published private(set) var observationFailure: String?
    @Published private(set) var loadingOlderHistory = false
    @Published private(set) var historyFailure: String?
    @Published private(set) var historyNeedsRefresh = false
    @Published private(set) var manualRefresh: ManualTranscriptRefresh = .idle
    private var manualRefreshTask: Task<Void, Never>?
    private var manualRefreshGeneration = 0
    /// The open history edit, kept until it is sent or dismissed.
    @Published var editing: HistoryEdit?
    @Published var submittingEdit = false
    @Published private(set) var queueChanges: Set<String> = []
    @Published private(set) var queueChangeFailures: [String: String] = [:]
    @Published private(set) var stoppingSubAgents = false
    @Published var historyDeletion: HistoryDeletion?
    @Published private(set) var deletingHistory: String?
    @Published private(set) var historyDeletionFailure: HistoryDeletionFailure?
    /// The user message of the turn a fork awaits confirmation for.
    @Published var forkRequest: String?
    @Published private(set) var forking = false
    private var composerObservation: AnyCancellable?
    private(set) lazy var composer: ConversationComposerSession = {
        let session = ConversationComposerSession(conversation: self)
        composerObservation = session.objectWillChange.sink { [weak self] _ in self?.objectWillChange.send() }
        return session
    }()
    @Published var scrollRequest: TranscriptScrollRequest?
    @Published var inlineOutline = false
    @Published var sideChatRuntime: String?
    /// Open tool and reasoning details, by `TranscriptSearch.disclosureKey`.
    @Published var expandedBlocks: Set<String> = []
    @Published var expandedToolGroups: Set<String> = []
    @Published var findExpandedBlocks: Set<String> = []
    /// The tab's search through the transcript.
    let find = TranscriptFind()
    var onComposerChange: ((ConversationModel) -> Void)?
    var onIdentityChange: ((ConversationModel) -> Void)?
    var problemContext = ""
    var following = true
    /// The transcript is scrolled away from its end: the composer then
    /// offers the way back.
    @Published var awayFromLatest = false
    var readingOffset: CGFloat = 0
    private let receipts = ReadReceipts()

    init(client: RemoteClient, target: ConversationTarget) {
        self.client = client
        self.target = target
    }

    var snapshot: DeliveredSnapshot? { transcript.snapshot }
    /// Canonical queue rows plus queue receipts whose projection has not caught up.
    var presentedFollowUp: FollowUp? {
        guard var followUp = snapshot?.followUp else { return nil }
        let known = Set(followUp.queue.map(\.id))
        followUp.queue.append(contentsOf: composer.pendingQueuedMessages.filter { !known.contains($0.id) })
        return followUp
    }
    var transcriptWorkStatus: TranscriptWorkStatus? { transcript.workStatus }
    /// Whether the Rust projection marks this timeline entry as the one in progress.
    func isLiveStep(_ id: String) -> Bool {
        if case .step(let live)? = snapshot?.transcriptTurns.last?.segments.last?.live { return live == id }
        return false
    }
    var hasOlderHistory: Bool { snapshot?.olderCursor != nil }
    var runtimeRecovery: FailureNotice? { snapshot?.followUp.failureNotice }

    func dismissFailure(_ id: String) async {
        guard let shown = snapshot, shown.followUp.failureNotice?.id == id, peer != "preview" else { return }
        let work = await ProblemStore.shared.begin()
        do {
            try await client.application(peer, operation: .conversationWrite) { app in
                try app.dismissConversationFailure(runtimeId: shown.contextRuntimeId,
                    conversationId: shown.conversation.id, failureId: id)
            }
            ProblemStore.shared.recover(key: "dismiss-notice:" + id, origin: .conversation(target), work: work)
            if snapshot?.conversation.id == shown.conversation.id { await reload() }
        } catch is CancellationError {
            return
        } catch {
            report(error, source: "忽略此提示", work: work, key: "dismiss-notice:" + id)
        }
    }
    var runtimeID: String { composer.runtimeID }
    var title: String {
        if snapshot?.conversation.parentConversationId != nil { return target.title }
        return snapshot?.conversation.title.localizedText ?? target.title
    }
    var currentTarget: ConversationTarget {
        var result = snapshot.map { ConversationTarget($0.conversation, peer: peer) } ?? target
        result.title = title
        return result
    }
    var cwd: String? { composer.cwd }
    var isNew: Bool { composer.isNew }
    var composerState: ComposerState { composer.savedState(following: following, offset: readingOffset) }

    func restore(_ state: ComposerState) {
        following = state.following; readingOffset = state.offset
        composer.restore(state)
    }

    func report(_ error: Error, source: String, work: ProblemWork?, key: String? = nil) {
        failure = conversationFailure(error)
        ProblemStore.shared.record(error, source: source, context: problemContext, origin: .conversation(target), work: work, key: key)
    }
    func resumeReading() { receipts.resume() }
    func beginVisit() { receipts.beginVisit() }

    func markSeen(listed: ListedConversation?, displayed: ConversationReference?, listRevision: Int) async -> ConfigurationSnapshot? {
        await receipts.markSeen(in: self, listed: listed, displayed: displayed, listRevision: listRevision)
    }

    func open() async {
        guard peer != "preview", !opening, snapshot == nil else { return }
        opening = true
        defer { opening = false }
        let work = await ProblemStore.shared.begin()
        do {
            if let address = target.address {
                let version = transcriptVersion
                let next = try await client.openTranscript(address, for: .workspace)
                guard !Task.isCancelled, version == transcriptVersion else { return }
                guard installTranscript(next, requestedAt: version) else { throw MobileError.unavailable }
            }
            if snapshot != nil {
                ProblemStore.shared.recover(key: "open-conversation", origin: .conversation(target), work: work)
            }
            failure = nil
        } catch {
            guard !Task.isCancelled else { return }
            report(error, source: "读取会话", work: work, key: "open-conversation")
        }
        loading = false
        await composer.pollComposer(recoverSubmission: true)
    }

    func loadOlderHistory() async {
        if let olderHistory {
            await olderHistory.value
            return
        }
        let request = intents.submit { await self.readOlderHistory() }
        olderHistory = request
        await request.value
        olderHistory = nil
    }

    private func readOlderHistory() async {
        guard let current = snapshot, let cursor = current.olderCursor else { return }
        if historyNeedsRefresh { await reloadTranscript(); return }
        loadingOlderHistory = true
        defer { loadingOlderHistory = false }
        let requestedAt = transcript.requestVersion
        do {
            let page = try await client.olderTranscript(in: .init(current.conversation, peer: peer), before: cursor)
            guard !Task.isCancelled, snapshot?.olderCursor == cursor else { return }
            if let page, page.snapshot.conversation.id == current.conversation.id, page.snapshot.olderCursor != cursor {
                _ = installTranscript(page.snapshot, requestedAt: requestedAt)
            } else {
                historyNeedsRefresh = true
                historyFailure = L10n.text("会话历史已变化，请重新读取。")
            }
        } catch {
            guard !Task.isCancelled, snapshot?.olderCursor == cursor else { return }
            if case .Diagnostic(_, _, _, _, _, .stale, _)? = error as? BindingError { historyNeedsRefresh = true }
            historyFailure = mobileError(error)
        }
    }

    func beginQueueChange(_ key: String) -> Bool {
        guard !queueChanges.contains(key) else { return false }
        queueChanges.insert(key)
        queueChangeFailures[key] = nil
        return true
    }

    func endQueueChange(_ key: String) {
        queueChanges.remove(key)
    }

    func failQueueChange(_ key: String, detail: String) {
        queueChangeFailures[key] = detail
    }

    func beginStoppingSubAgents() -> Bool {
        guard !stoppingSubAgents else { return false }
        stoppingSubAgents = true
        return true
    }

    func endStoppingSubAgents() {
        stoppingSubAgents = false
    }

    func beginHistoryDeletion(_ messageID: String) {
        deletingHistory = messageID
        historyDeletionFailure = nil
    }

    func finishHistoryDeletion() {
        deletingHistory = nil
    }

    func failHistoryDeletion(_ failure: HistoryDeletionFailure) {
        historyDeletionFailure = failure
    }

    func requestReload() {
        guard peer != "preview", target.conversation != nil, manualRefresh != .running else { return }
        manualRefresh = .running
        failure = nil
        manualRefreshTask?.cancel()
        manualRefreshGeneration += 1
        let generation = manualRefreshGeneration
        manualRefreshTask = Task { [weak self] in
            guard let self else { return }
            let started = ContinuousClock.now
            await intents.submit { await self.reloadTranscript() }.value
            let remaining = Duration.milliseconds(600) - started.duration(to: .now)
            if remaining > .zero { try? await Task.sleep(for: remaining) }
            guard !Task.isCancelled, generation == manualRefreshGeneration else { return }
            if failure == nil { manualRefresh = .succeeded }
            else { manualRefresh = .idle }
            if manualRefresh == .succeeded {
                try? await Task.sleep(for: .milliseconds(1200))
                if generation == manualRefreshGeneration, manualRefresh == .succeeded { manualRefresh = .idle }
            }
        }
    }

    func reload() async {
        await intents.submit { await self.reloadTranscript() }.value
    }

    private func reloadTranscript() async {
        guard peer != "preview" else { return }
        if historyNeedsRefresh, let current = snapshot {
            loadingOlderHistory = true
            defer { loadingOlderHistory = false }
            let requestedAt = transcript.requestVersion
            let work = await ProblemStore.shared.begin()
            do {
                let refreshed = try await client.application(peer, operation: .conversationRead) {
                    try $0.openConversation(runtimeId: current.conversation.runtimeId, conversationId: current.conversation.id)
                }
                if !Task.isCancelled, let next = refreshed.snapshot, installTranscript(next, requestedAt: requestedAt) {
                    ProblemStore.shared.recover(key: "read-history", origin: .conversation(target), work: work)
                    historyNeedsRefresh = false; historyFailure = nil
                }
            } catch {
                if !Task.isCancelled { report(error, source: "重新读取历史", work: work, key: "read-history") }
            }
        } else {
            await composer.pollComposer()
            await pollTranscript()
        }
        await composer.loadModels()
    }

    func poll() async {
        guard peer != "preview" else { return }
        await composer.pollComposer()
        guard !busy else { return }
        await pollTranscript()
    }

    private func pollTranscript() async {
        guard let current = snapshot else {
            if target.conversation != nil { await open() }
            return
        }
        let requestedAt = transcript.requestVersion
        let work = await ProblemStore.shared.begin()
        do {
            if transcript.needsFullSnapshot {
                try await readFullTranscript(current, requestedAt: requestedAt)
            } else {
                let update = try await client.application(peer, operation: .conversationRead) {
                    try $0.snapshotUpdate(runtimeId: current.contextRuntimeId, conversationId: current.conversation.id, since: current.cursor)
                }
                guard !Task.isCancelled else { return }
                switch update {
                case .changed(let next): installTranscript(next, requestedAt: requestedAt)
                case .absent:
                    if requestedAt == transcript.requestVersion {
                        try await readFullTranscript(current, requestedAt: requestedAt)
                    }
                case .unchanged:
                    if !busy, clearFailureOnRead { recoverReadFailure() }
                }
            }
            ProblemStore.shared.recover(key: "poll-conversation", origin: .conversation(target), work: work)
            if !busy, clearFailureOnRead { failure = nil }
        } catch {
            if !Task.isCancelled, requestedAt == transcript.requestVersion, !busy { reportReadFailure(error, work: work) }
        }
    }

    private func recoverReadFailure() {
        failure = nil
    }

    private func reportReadFailure(_ error: Error, work: ProblemWork?) {
        report(error, source: "更新会话", work: work, key: "poll-conversation")
        clearFailureOnRead = true
    }

    var watch: ConversationWatch? {
        guard peer != "preview", !busy else { return nil }
        return transcript.watch
    }

    // Install a delta before the next watch is built. Only a missing or unusable
    // delta needs a separate read, which the caller can schedule independently.
    func applyChange(_ update: SnapshotUpdate, for watch: ConversationWatch, observation: ConversationObservation? = nil, work: ProblemWork? = nil) -> (@MainActor () async -> Void)? {
        guard let current = snapshot, current.cursor == watch.since,
              current.contextRuntimeId == watch.runtimeId,
              current.conversation.id == watch.conversationId, !busy else { return nil }
        if let observation {
            ProblemStore.shared.observe(observation, source: "观察会话", context: problemContext, origin: .conversation(target), work: work)
        }
        ProblemStore.shared.recover(key: "poll-conversation", origin: .conversation(target), work: work)
        if let observation, observation.cursor != transcript.observationCursor {
            transcript.observationCursor = observation.cursor
            if let failure = observation.failure {
                observationFailure = L10n.text("会话内容可能过期") + "\n" + L10n.diagnostic(failure.message)
            } else {
                observationFailure = nil
            }
        }
        let requestedAt = transcript.requestVersion
        switch update {
        case .changed(let next):
            installTranscript(next, requestedAt: requestedAt)
            guard transcript.needsFullSnapshot else { return nil }
        case .absent: break
        case .unchanged:
            if clearFailureOnRead { recoverReadFailure() }
            return nil
        }
        return { [self] in
            guard !Task.isCancelled, requestedAt == transcript.requestVersion else { return }
            let work = await ProblemStore.shared.begin()
            do {
                try await readFullTranscript(current, requestedAt: requestedAt)
                ProblemStore.shared.recover(key: "poll-conversation", origin: .conversation(target), work: work)
            }
            catch {
                if !Task.isCancelled, !busy, requestedAt == transcript.requestVersion { reportReadFailure(error, work: work) }
            }
        }
    }

    func readFullTranscript(_ current: DeliveredSnapshot, requestedAt: UInt64) async throws {
        let next = try await client.fullTranscript(.init(current.conversation, peer: peer))
        if !Task.isCancelled { installTranscript(next, requestedAt: requestedAt) }
    }

    var transcriptVersion: UInt64 { transcript.requestVersion }

    func apply(_ result: SnapshotResult, requestedAt: UInt64) {
        if let next = result.snapshot { installTranscript(next, requestedAt: requestedAt) }
    }

    func recoverCreation(_ address: ConversationAddress) async throws {
        let version = transcriptVersion
        let next = try await client.fullTranscript(address)
        try Task.checkCancellation()
        guard installTranscript(next, requestedAt: version) || snapshot?.conversation.id == address.id else {
            throw MobileError.unavailable
        }
    }

    func merge(_ next: DeliveredSnapshot) { _ = installTranscript(next, requestedAt: transcript.requestVersion) }

    @discardableResult
    private func installTranscript(_ next: DeliveredSnapshot, requestedAt: UInt64) -> Bool {
        let previousID = snapshot?.conversation.id
        let previousOlder = snapshot?.olderCursor
        var updated = transcript
        let installed = updated.install(next, requestedAt: requestedAt)
        if installed { objectWillChange.send() }
        transcript = updated
        if installed {
            if clearFailureOnRead { recoverReadFailure() }
            // Keep unfinished answers across tab changes, only for the original live request.
            let previousRequests = requests + retainedRequests
            requests = next.pendingInteractions.compactMap { interaction in
                guard !settledRequestIDs.contains(interaction.id) else { return nil }
                let request = (requests + retainedRequests).first { $0.matches(interaction, in: next) } ?? ConversationRequest(interaction, in: next)
                request.updateAccess(in: next)
                return request
            }
            let retainedIDs = Set(next.followUp.interactionReplies.map(\.interactionId))
            retainedRequests = previousRequests.filter { request in
                request.conversation == next.conversation.id && retainedIDs.contains(request.interaction.id)
                    && !requests.contains { $0 === request }
            }
            composer.reconcileOutgoing()
        }
        if installed, previousOlder != next.olderCursor { historyNeedsRefresh = false; historyFailure = nil }
        if installed, transcript.observationCursor == 0 { observationFailure = nil }
        if installed, previousID != next.conversation.id { onIdentityChange?(self) }
        return installed
    }

    func message(_ id: String) -> DeliveredMessage? { transcript.message(id) }

    func showsWork(_ turn: TranscriptWorkPresentation) -> Bool {
        transcript.showsWork(turn, hasOpenGroup: turn.workSteps.contains {
            if case .toolGroup(let group) = $0 { return expandedToolGroups.contains(group.id) }
            return false
        })
    }

    func setWork(_ turn: TranscriptWorkPresentation, expanded: Bool) {
        guard showsWork(turn) != expanded else { return }
        objectWillChange.send()
        transcript.setWork(turn, expanded: expanded)
    }

    func openTranscriptFile(_ message: DeliveredMessage, source: TranscriptFileSource) async throws -> LinkedFile {
        guard let snapshot else { throw CocoaError(.fileNoSuchFile) }
        var cache = FileManager.default.urls(for: .cachesDirectory, in: .userDomainMask)[0]
        cache.appendPathComponent("opened-transcript-files", isDirectory: true)
        let runtime = snapshot.contextRuntimeId, conversation = snapshot.conversation.id
        let reference = HistoryPageMessageReference(id: message.id, stamp: message.stamp)
        let directory = cache.path
        return try await client.application(peer, operation: .conversationRead) { app in
            switch source {
            case .link(let href):
                return try app.openTranscriptLink(runtimeId: runtime, conversationId: conversation, message: reference,
                                                  href: href, cacheDirectory: directory)
            case .attachment:
                let path = try app.openTranscriptFile(runtimeId: runtime, conversationId: conversation, message: reference,
                                                      source: source, cacheDirectory: directory)
                return LinkedFile(path: path, text: nil)
            }
        }
    }

    func loadPayload(_ id: String) async {
        guard let current = snapshot, transcript.message(id) != nil else { return }
        let work = await ProblemStore.shared.begin()
        do {
            let loaded = try await client.application(peer, operation: .conversationRead) {
                try $0.messagePayloads(runtimeId: current.contextRuntimeId, conversationId: current.conversation.id, messageIds: [id])
            }
            ProblemStore.shared.recover(key: "message-payload:" + id, origin: .conversation(target), work: work)
            guard !Task.isCancelled, transcript.cachePayloads(loaded, for: current) else { return }
            objectWillChange.send()
        } catch {
            if !Task.isCancelled, snapshot?.cursor == current.cursor { report(error, source: "读取完整内容", work: work, key: "message-payload:" + id) }
        }
    }

    // MARK: History edits and forks

    /// Editable in this conversation, with the history revision the core offered.
    /// Creates a branch through the confirmed turn; the source keeps running.
    func confirmFork(opened: @escaping (ConversationTarget) -> Void, completion: @escaping (String?) -> Void = { _ in }) {
        guard let userMessageID = forkRequest, let current = snapshot, !forking else { return }
        forking = true
        act("创建分叉会话") {
            var issue: String?
            defer {
                self.forking = false
                completion(issue)
            }
            do {
                let result = try await self.client.application(self.peer, operation: .conversationWrite) {
                    try $0.forkConversation(runtimeId: current.conversation.runtimeId, conversationId: current.conversation.id, messageId: userMessageID)
                }
                guard let created = result.snapshot else { throw MobileError.missingConversation }
                opened(ConversationTarget(created.conversation, peer: self.peer))
                ProblemStore.shared.recover(key: "fork:" + userMessageID, origin: .conversation(self.target), work: ProblemWork.current)
            } catch {
                issue = conversationFailure(error)
                self.report(error, source: "创建分叉会话", work: ProblemWork.current, key: "fork:" + userMessageID)
            }
        }
    }

    func removeRequest(_ request: ConversationRequest) {
        requests.removeAll { $0 === request }
        objectWillChange.send()
    }

    func settleRequest(_ request: ConversationRequest) {
        settledRequestIDs.insert(request.interaction.id)
        removeRequest(request)
    }

    func scrollToLatest() { following = true; scrollRequest = .init(item: nil) }
    func jump(to item: String) { following = false; scrollRequest = .init(item: item) }

    func act(_ source: String, problemKey: String? = nil, problemOrigin: AppProblem.Origin? = nil, _ body: @escaping () async throws -> Void) {
        intents.submit {
            self.busy = true
            self.failure = nil
            let work = await ProblemStore.shared.begin()
            let origin = problemOrigin ?? .conversation(self.target)
            await ProblemWork.$current.withValue(work) {
                do {
                    try await body()
                    if let problemKey { ProblemStore.shared.recover(key: problemKey, origin: origin, work: work) }
                } catch {
                    self.failure = conversationFailure(error)
                    ProblemStore.shared.record(error, source: source, context: self.problemContext,
                                               origin: origin, work: work, key: problemKey)
                }
            }
            self.busy = false
            await self.composer.pollComposer(recoverSubmission: true)
        }
    }
}
