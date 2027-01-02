import Combine
import Foundation
import AppKit
import VeluneBindings
import VeluneTranscriptModel

@MainActor
final class ConversationStore: ObservableObject {
    enum ComposerEvent { case conversation(String), newConversation, creationTargetChanged, created(previous: String, id: String, runtimeID: String, input: ComposerModel) }
    var windowExecutionChoice: WindowExecutionChoice?
    var onExecutionEvent: ((ComposerExecutionEvent, WindowExecutionChoice, RuntimeComposerChoices) -> Void)?
    let executionEdits = ComposerExecutionEdits()
    var windowExecutionOrder: ComposerExecutionOrder?
    let composerEvents = PassthroughSubject<ComposerEvent, Never>()
    let device: DeviceStore
    let sideChatContext: SideChatTarget?
    let searchedConversation: ((String) -> Conversation?)?
    var isSideChat: Bool { sideChatContext != nil }
    var allowsAttachments: Bool { !isSideChat && draftEditable }

    // MARK: - Conversation selection

    var temporaryChoices = ConversationChoices()
    @Published private(set) var openingFailure: AppProblem?
    @Published var continuationRecovery: (conversationID: String, recoveryID: String)?
    var canRecoverContinuation: Bool {
        continuationRecovery?.conversationID == loadedConversationID && continuationRecovery != nil
    }
    @Published private(set) var creationFailure: String?
    var offListConversations: [Conversation] = []
    @Published private(set) var selectedConversationIDs: Set<String> = []
    @Published private(set) var activeSelectionID: String?
    @Published var readingConversationID: String?
    var selectedConversationID: String? { deferredSelection?.id ?? activeSelectionID }
    var pendingConversationID: String? { deferredSelection?.id ?? readingConversationID }
    var selectedConversationChanges: AnyPublisher<String?, Never> {
        $activeSelectionID.combineLatest($deferredSelection)
            .map { selection, deferred in deferred?.id ?? selection }
            .eraseToAnyPublisher()
    }
    @Published private(set) var reachingConversationID: String?
    private(set) var linkedConversationRequest: UUID?
    var unopenedConversationID: String?
    var openingNeedsRetry = false
    var openingRetry = PollBackoff()
    var isOpeningConversation: Bool { pendingConversationID != nil || reachingConversationID != nil || openingNeedsRetry || (isSideChat && snapshot == nil && openingFailure == nil) }

    // MARK: - Execution target and composer

    @Published private(set) var projectionRuntimeID: String?
    @Published private(set) var nextTurnAgentID: String? { didSet { if isSideChat, oldValue != nextTurnAgentID { loadModelCatalog() } } }
    @Published private(set) var nextTurn: NextTurn?
    private(set) var deliveryChoices: ComposerTargetChoices?
    let targetPreparation = ComposerTargetPreparation()
    var composerTargetFailure: String? { targetPreparation.failure }
    private(set) var composerTargetClosed = false
    var pendingComposerRuntime: (target: ComposerTargetRequest, runtimeID: String)?
    let modelCatalogs = ConversationModelCatalogs()
#if VELUNE_DEV_CHECKS
    var readModelCatalogForCheck: ConversationModelCatalogs.Read?
#endif
    @Published private(set) var sessionOptions: [AcpConfigOption]?
    var sessionOptionsKey: String?

    // MARK: - Transcript and delivery

    let transcript = TranscriptModel()
    let outgoing = OutgoingSubmissions()
    enum HistoryWindow: Equatable {
        case ready(String), loading(String), failed(String), expired, complete

        init(olderCursor: String?) {
            self = olderCursor.map(Self.ready) ?? .complete
        }
    }
    /// The failed context preparation already reported for this projection.
    @Published var historyWindow: HistoryWindow?
    @Published private(set) var latestHistoryRefresh: UInt64 = 0
    @Published private(set) var isForking = false

    let reloadFeedback = ReloadFeedback()
    let interactions = ConversationInteractions()
    typealias NavigationMove = ConversationNavigation.Move
    let requests = ConversationRequests()
    typealias Operation = ConversationRequests.Operation
    var pendingOperations: [Operation: Int] { requests.pending }
    @Published private(set) var navigation = ConversationNavigation()
    #if VELUNE_DEV_CHECKS
    var isLoading: Bool { !pendingOperations.isEmpty }
    #endif
    var historyReadPending: Bool {
        isOpeningConversation || pendingOperations[.refresh] != nil
    }
    var isChangingSendQueue: Bool { pendingOperations[.changeQueue] != nil || pendingOperations[.replaceQueued] != nil }
    var receivesExecutionControl: Bool { !isShuttingDown && !requests.isBusy(.execution) }
    let projection = ConversationProjection()
    var snapshot: ConversationSnapshot? {
        get { projection.snapshot }
        set { projection.snapshot = newValue }
    }
    typealias ProjectionScope = ConversationProjection.ProjectionScope
    typealias PolledSnapshot = ConversationProjection.PolledSnapshot
    @Published private var pendingDelivery: PendingDelivery?
    @Published var activeTakeover: ConversationControlCommand?
    @Published var takeoverFailure: (command: ConversationControlCommand, message: String)?
    @Published var startingControl = false
    var executionStarting: Bool { startingControl || pendingDelivery?.startsExecution == true }
    var pendingSendCancellation: VeluneSendCancellation? { pendingDelivery?.cancellation }
    var composerRequest: ComposerSubmission.Pending? { pendingDelivery?.indicator }
    @Published private(set) var acceptedSubmissions: UInt64 = 0
    @Published var stopRequested = false
    @Published var deferredSelection: (id: String, runtimeID: String, move: NavigationMove)?

    // MARK: - Tab lifetime

    enum InitialSelection { case firstOrDraft, draft }
    var initialSelection: InitialSelection?
    private(set) var started = false
    var isDraft = false
    var displayedRead: ConversationReference?
    var visit = ConversationVisit()
    private static weak var lastVisited: ConversationStore?
    private var subscriptions: Set<AnyCancellable> = []
    private var deviceUpdateScheduled = false
    private var seenListRevision = -1
    private var seenConfigurationRevision: UInt64 = 0
    private var seenComposerChoicesRevision = 0
    private var seenConnectedEpoch: UInt64?
    private(set) var generation = 0
    private(set) var navigationID = UUID()
    private var followsProjection = false
    var projectionRetry: Task<Void, Never>?
    var claudeModelCatalogTarget: (runtimeID: String, target: ConversationModelCatalogs.Target)?
    var runtimeModelObservation: Task<Void, Never>?
    deinit { runtimeModelObservation?.cancel() }
#if VELUNE_DEV_CHECKS
    var receivesOffscreenNativeWakesForCheck = false
#endif
    static let legacyNewConversationID = legacyNewConversationId()
    static func isDraftConversation(_ conversationID: String) -> Bool { localConversation(conversationId: conversationID) == .draft }
    private(set) var unsentContextID = draftConversationId(tabIdentity: UUID().uuidString.lowercased())
    var pendingWindowDraft: Conversation?
    private(set) var restoresLegacyUnsentInput = false

    convenience init(device: DeviceStore, searchedConversation: ((String) -> Conversation?)? = nil) {
        self.init(device: device, sideChat: nil, searchedConversation: searchedConversation)
    }

    convenience init(sideChat: SideChatTarget) {
        self.init(device: sideChat.source.device, sideChat: sideChat, searchedConversation: nil)
    }

    private init(device: DeviceStore, sideChat: SideChatTarget?, searchedConversation: ((String) -> Conversation?)?) {
        self.device = device
        self.searchedConversation = searchedConversation
        sideChatContext = sideChat
        if let sideChat {
            temporaryChoices = ConversationChoices(runtimeID: sideChat.runtimeID, choices: [sideChat.runtimeID: sideChat.initialChoice])
        }
        seenConfigurationRevision = device.configurationRevision
        seenComposerChoicesRevision = device.composerChoicesRevision
        seenConnectedEpoch = device.lastConnectedEpoch
        requests.objectWillChange.sink { [weak self] in
            self?.objectWillChange.send()
        }.store(in: &subscriptions)
        interactions.objectWillChange.sink { [weak self] in
            self?.objectWillChange.send()
        }.store(in: &subscriptions)
        targetPreparation.objectWillChange.sink { [weak self] in
            self?.objectWillChange.send()
        }.store(in: &subscriptions)
        projection.objectWillChange.sink { [weak self] in
            self?.objectWillChange.send()
        }.store(in: &subscriptions)
        modelCatalogs.objectWillChange.sink { [weak self] in
            self?.objectWillChange.send()
        }.store(in: &subscriptions)
        device.cohubModelCatalogs.objectWillChange.sink { [weak self] in
            self?.objectWillChange.send()
            Task { @MainActor [weak self] in
                guard let self, let runtime = nextTurnAgentID, catalogOwner(for: runtime) === device.cohubModelCatalogs else { return }
                refreshNextTurn()
            }
        }.store(in: &subscriptions)
        outgoing.changes.sink { [weak self] in
            guard let self else { return }
            transcript.showSubmissions(outgoing.previews)
            objectWillChange.send()
        }.store(in: &subscriptions)
        device.objectWillChange.sink { [weak self] in
            guard let self else { return }
            self.objectWillChange.send()
            guard !self.deviceUpdateScheduled else { return }
            self.deviceUpdateScheduled = true
            Task { @MainActor in
                self.deviceUpdateScheduled = false
                self.deviceChanged()
            }
        }.store(in: &subscriptions)
        device.composerInputs.changes.sink { [weak self] in
            self?.composerInputStateChanged()
        }.store(in: &subscriptions)
        device.nativeUserMessageWakes.sink { [weak self] conversationID in
            self?.readNativeUserMessage(for: conversationID)
        }.store(in: &subscriptions)
        device.conversationRenamed.sink { [weak self] change in
            guard let self, snapshot?.conversation.id == change.id else { return }
            snapshot?.conversation.title = change.title
        }.store(in: &subscriptions)
        deviceChanged()
        if isPreview {
            if let sideChat { nextTurnAgentID = sideChat.runtimeID; nextTurn = sideChat.nextTurn }
            apply(device.previewSnapshots["sample-0"])
        }
    }

    var isPreview: Bool { device.isPreview }
    var transport: Transport? { device.transport }
    var isShuttingDown: Bool { device.isShuttingDown }

    // MARK: - Delivery, selection and navigation

    func beginDelivery(_ delivery: PendingDelivery) { pendingDelivery = delivery }

    func finishDelivery(_ delivery: PendingDelivery) {
        if pendingDelivery === delivery { pendingDelivery = nil }
    }

    func recordAcceptance() { acceptedSubmissions &+= 1 }

    func startEdit(fork: Bool) {
        startingControl = true
        isForking = fork
    }

    func finishEdit() {
        startingControl = false
        isForking = false
    }

    func setForkPending(_ pending: Bool) { isForking = pending }

    func updateCreationFailure(_ error: Error? = nil) {
        creationFailure = error.map { AppProblem.failure($0).localizedDetail }
    }

    func updateSessionOptions(_ options: [AcpConfigOption]?) { sessionOptions = options }

    func publishNextTurn(_ value: NextTurn?, choices: ComposerTargetChoices? = nil) {
        deliveryChoices = choices
        if nextTurn != value { nextTurn = value }
    }

    func switchTargetAgent(to id: String) {
        if nextTurnAgentID != id { nextTurnAgentID = id }
    }

    func recordHistoryRefresh() { latestHistoryRefresh &+= 1 }

    func beginReading(_ id: String, alreadyPresented: Bool) {
        isDraft = false
        invalidateRead()
        navigationID = UUID()
        activeSelectionID = id
        readingConversationID = id
        deferredSelection = nil
        if !alreadyPresented { composerEvents.send(.conversation(id)) }
        openingFailure = nil
    }

    func invalidateRead() {
        generation += 1
        invalidateOlderHistoryRequest()
    }

    func restoreSelection(afterFailedRead previous: String?) {
        activeSelectionID = unopenedConversationID ?? previous
        selectedConversationIDs = Set([selectedConversationID].compactMap { $0 })
        if let previous { composerEvents.send(isDraft ? .newConversation : .conversation(previous)) }
    }

    func beginLookup(_ id: String) -> UUID {
        let request = UUID()
        linkedConversationRequest = request
        deferredSelection = nil
        reachingConversationID = id
        return request
    }

    func abandonLinkedConversationLookup() {
        linkedConversationRequest = nil
        reachingConversationID = nil
    }

    func presentOpeningFailure(_ error: Error?) {
        openingFailure = error.map { AppProblem.failure($0, source: L10n.text("打开会话")) }
    }

    func presentSelection(_ ids: Set<String>) {
        if selectedConversationIDs != ids { selectedConversationIDs = ids }
    }

    func recordNavigation(from id: String, move: NavigationMove) {
        navigation.record(departure: id, move: move)
    }

    func openPreview(id: String, runtimeID: String) {
        deferredSelection = nil
        projectionRuntimeID = runtimeID
        apply(device.previewSnapshots[id])
    }

    // MARK: - Device changes and tab lifetime

    func deviceChanged() {
        if isSideChat {
            if seenConfigurationRevision != device.configurationRevision {
                seenConfigurationRevision = device.configurationRevision
                modelCatalogs.invalidateAll()
                loadModelCatalog()
            }
            return
        }
        interactions.discardDeletedConversations(device.directory.deletedIDs)
        if let loadedConversationID, device.directory.deletedIDs.contains(loadedConversationID) { resetProjection() }
        if device.listRevision != seenListRevision {
            seenListRevision = device.listRevision
            let listed = Dictionary(device.conversations.map { ($0.id, $0) }, uniquingKeysWith: { first, _ in first })
            offListConversations = offListConversations.map { listed[$0.id] ?? $0 }
            let selected = selectedConversationIDs.filter { conversation(id: $0) != nil }
            if selected != selectedConversationIDs { selectedConversationIDs = selected }
            applyInitialSelectionIfReady()
            retryOpeningIfNeeded()
        }
        let configurationChanged = device.configurationRevision != seenConfigurationRevision
        let defaultsChanged = device.composerChoicesRevision != seenComposerChoicesRevision
        let connectionChanged = device.lastConnectedEpoch != seenConnectedEpoch
        seenConnectedEpoch = device.lastConnectedEpoch
        seenConfigurationRevision = device.configurationRevision
        seenComposerChoicesRevision = device.composerChoicesRevision
        if configurationChanged { modelCatalogs.invalidateAll() }
        noteSeen()
        if configurationChanged || defaultsChanged || connectionChanged { requestComposerTarget(.refresh) }
    }

    enum Start {
        case observeOnly
        case firstOrDraft
        case draft
        case open(String)
        case restoreDraft(Conversation)
        case adopt(SnapshotResult)

        static func restoring(conversationID: String?, draft: Conversation?, ifEmpty: Self = .draft) -> Self {
            if let draft { return .restoreDraft(draft) }
            if let conversationID { return .open(conversationID) }
            return ifEmpty
        }
    }

    private func beginStart() -> Bool {
        guard !started else { return false }
        if isShuttingDown {
            _ = checkAdmission(isSideChat ? .openSideChat : .open)
            return false
        }
        started = true
        composerTargetClosed = false
        return true
    }

    func startSideChat() {
        guard let target = sideChatContext, let transport, beginStart() else { return }
        let scope = projectionScope()
        enqueue(.openSideChat, {
            try transport.openSideChat(target)
        }, prepare: {
            nextTurnAgentID = target.runtimeID
            publishNextTurn(target.nextTurn)
        }, onFailure: { [weak self] error in self?.openingFailure = AppProblem.failure(error, source: L10n.text("打开侧聊")) }) { [weak self] result in
            if let self {
                var opening = scope
                opening.destination = result.snapshot?.conversation.id
                self.applySnapshotResult(result, scope: opening)
            }
            if self?.started == true { self?.startObservation() }
        }
    }

    func start(_ destination: Start) {
        guard beginStart() else { return }
        device.start()
        switch destination {
        case .restoreDraft(let saved):
            restoreUnsentConversation(saved)
            if !isPreview { startObservation() }
        case .adopt(let result):
            adopt(result)
            startObservation()
        case .open(let id):
            if isPreview { selectConversation(id: id); return }
            guard transport != nil else { return }
            startObservation()
            unopenedConversationID = id
            if snapshot == nil { activeSelectionID = id }
            openLinkedConversation(id: id)
        case .observeOnly:
            if !isPreview, transport != nil { startObservation() }
        case .firstOrDraft:
            startAfterConfiguration(.firstOrDraft)
        case .draft:
            startAfterConfiguration(.draft)
        }
    }

    private func startAfterConfiguration(_ selection: InitialSelection) {
        if isPreview {
            if selection == .draft { createConversation() }
            return
        }
        guard transport != nil else { return }
        startObservation()
        initialSelection = selection
        let openingGeneration = generation
        device.whenInitialConfigurationReady { [weak self] result in
            guard let self, self.started, !self.isShuttingDown, self.generation == openingGeneration,
                  self.initialSelection != nil else { return }
            switch result {
            case .success: self.applyInitialSelectionIfReady()
            case .failure: break // The device configuration read owns its failure.
            }
        }
    }

    private func applyInitialSelectionIfReady() {
        guard let selection = initialSelection, device.listRevision > 0 else { return }
        initialSelection = nil
        guard started, !isShuttingDown, snapshot == nil, pendingConversationID == nil,
              linkedConversationRequest == nil else { return }
        if selection == .firstOrDraft, let id = sidebarConversations.first?.id {
            selectConversation(id: id)
        } else {
            createConversation()
        }
    }
    func close() {
        started = false
        composerTargetClosed = true
        targetPreparation.cancelRequest()
        pendingComposerRuntime = nil
        deferredSelection = nil
        clearInitialOpening()
        abandonLinkedConversationLookup()
        generation += 1
        navigationID = UUID()
        subscriptions.removeAll()
        followsProjection = false
        projectionRetry?.cancel()
        projectionRetry = nil
    }
    private func startObservation() {
        followsProjection = true
        followProjection()
    }
    func followProjection() {
        guard followsProjection, projectionRetry == nil else { return }
        pollProjection(waiting: true)
    }
    func noteFocused() {
        guard !isSideChat else { return }
        // Returning to the app keeps the visit; coming back from another tab starts a new one.
        if Self.lastVisited !== self {
            Self.lastVisited = self
            visit = ConversationVisit()
            displayedRead = nil
        }
        device.focusedConversation = self
        DispatchQueue.main.async { [weak self] in
            guard let self, let tab = WorkspaceWindows.shared.commandTarget?.visibleConversation,
                  tab.store === self else { return }
            tab.reading.table.observeDisplayedRead()
        }
    }
    @discardableResult
    func createConversation(runtimeID requestedRuntimeID: String? = nil, cwd: String? = nil, project: NewConversationProject? = nil,
                            selection: ComposerProjectSelection? = nil, temporary: Bool = false) -> Bool {
        guard !isSideChat, !isShuttingDown, !historyReadPending, !submissionInProgress else { return false }
        let enabled = device.enabledRuntimeInstances
        guard let runtimeID = requestedRuntimeID ?? enabled.first(where: { $0.id == nextTurnAgentID })?.id ?? enabled.first?.id,
              enabled.contains(where: { $0.id == runtimeID }) else { return false }
        clearInitialOpening()
        abandonLinkedConversationLookup()
        let id = unsentContextID
        let conversation = Conversation(id: id, title: L10n.text("新会话"), updatedAtUnixMs: isPreview ? Int64(Date().timeIntervalSince1970 * 1000) : nil, runtimeID: runtimeID, cwd: project?.directories.first ?? cwd, creationProject: project, selectedProject: selection, temporaryWorkingDirectory: temporary ? true : nil, canRename: isPreview, canDelete: isPreview)
        creationFailure = nil
        isDraft = !isPreview
        projectionRuntimeID = runtimeID
        apply(ConversationSnapshot(conversation: conversation, contextRuntimeID: runtimeID, modelRecordKey: nil, runState: .idle, messages: [], actions: ConversationActions(inputAccess: .editable, canSend: true, canCancel: false, canSwitch: true)))
        composerEvents.send(.newConversation)
        return true
    }
    func noteRestoredConversation(_ id: String) {
        guard !started, selectedConversationID == nil || isPreview else { return }
        activeSelectionID = id
    }
    var isUnsentConversation: Bool { isDraft || loadedConversationID.map(Self.isDraftConversation) == true }
    var unsentConversation: Conversation? { isUnsentConversation ? snapshot?.conversation : nil }
    var savedWindowDraft: SavedWindowDraft? {
        (pendingWindowDraft ?? unsentConversation).map { SavedWindowDraft(target: $0, execution: windowExecutionChoice) }
    }
    private func restoreUnsentConversation(_ saved: Conversation) {
        pendingWindowDraft = nil
        restoresLegacyUnsentInput = saved.id == Self.legacyNewConversationID
        if Self.isDraftConversation(saved.id), !restoresLegacyUnsentInput { unsentContextID = saved.id }
        if restoresLegacyUnsentInput { device.composerInputs.restoreLegacyTarget(to: unsentContextID) }
        let conversation = Conversation(id: unsentContextID, title: saved.title, updatedAtUnixMs: saved.updatedAtUnixMs, createdAtUnixMs: saved.createdAtUnixMs, runtimeID: saved.runtimeID, cwd: saved.cwd, creationProject: saved.creationProject, selectedProject: saved.selectedProject,
                                        explicitWorkingDirectory: saved.explicitWorkingDirectory, temporaryWorkingDirectory: saved.temporaryWorkingDirectory, canRename: saved.canRename, canDelete: saved.canDelete)
        isDraft = true
        projectionRuntimeID = conversation.runtimeID
        nextTurnAgentID = conversation.runtimeID
        apply(ConversationSnapshot(conversation: conversation, contextRuntimeID: conversation.runtimeID, modelRecordKey: nil, runState: .idle, messages: [], actions: ConversationActions(inputAccess: .editable, canSend: true, canCancel: false, canSwitch: true)))
    }
    func adopt(_ result: SnapshotResult) { applySnapshotResult(result, scope: projectionScope(destination: result.snapshot?.conversation.id)) }
    func followComposerCreation(_ creation: ComposerCreation) {
        device.composerInputs.recoverExecutionCreation(creation)
        guard isDraft, let transport else { return }
        let id = creation.conversationId
        var scope = projectionScope(destination: id)
        enqueue(.followCreation, {
            let result = try transport.readFullConversation(runtimeID: creation.runtimeId, conversationID: id)
            guard result.snapshot != nil else { throw TransportError.rejected(L10n.text("代理未返回新会话")) }
            return result
        }, prepare: {
            isDraft = false
            snapshot = nil
            projectionRuntimeID = creation.runtimeId
            unopenedConversationID = id
            activeSelectionID = id
            readingConversationID = id
            scope = projectionScope(destination: id)
        }, onFailure: { [weak self] error in
            self?.noteOpeningFailure(error)
            self?.finishConversationLoading()
        }) { [weak self] result in
            self?.applySnapshotResult(result, scope: scope)
            self?.finishConversationLoading()
        }
    }

    // MARK: - Snapshot installation

    func resetProjection() {
        executionEdits.clear()
        if let loadedConversationID { interactions.discard(conversationID: loadedConversationID) }
        projection.clearDelivery()
        historyWindow = nil
        initialSelection = nil
        targetPreparation.reset()
        pendingDelivery = nil
        stopRequested = false
        startingControl = false
        publishNextTurn(nil)
        nextTurnAgentID = nil
        isDraft = false
        generation += 1
        snapshot = nil
        displayedRead = nil
        projectionRuntimeID = nil
        activeSelectionID = nil
        readingConversationID = nil
        abandonLinkedConversationLookup()
        transcript.reset()
        outgoing.reset()
        sessionOptions = nil
        sessionOptionsKey = nil
    }
    func apply(_ value: ConversationSnapshot?, preserveSelection: Bool = false, coreDelivery: Bool = true,
                       history: HistoryWindow? = nil) {
        guard let incoming = value else { return }
        if historyWindow != history {
            historyWindow = history
        }
        initialSelection = nil
        let value = projection.prepare(incoming, coreDelivery: coreDelivery)
        if value.conversation.id != snapshot?.conversation.id { navigationID = UUID() }
        if value.conversation.id == unopenedConversationID {
            clearInitialOpening()
        }
        let conversationChanged = value.conversation.id != snapshot?.conversation.id
        if conversationChanged { displayedRead = nil; visit = ConversationVisit() }
        let targetFactsChanged = conversationChanged
            || value.conversation.runtimeID != snapshot?.conversation.runtimeID
            || value.contextRuntimeID != snapshot?.contextRuntimeID
            || value.modelRecordKey != snapshot?.modelRecordKey
            || value.conversation.parentConversationID != snapshot?.conversation.parentConversationID
            || value.transcriptTurns.compactMap(\.settings) != snapshot?.transcriptTurns.compactMap(\.settings)
        if conversationChanged { creationFailure = nil }
        if coreDelivery { outgoing.reconcile(value) }
        guard snapshot != value else { return }
        interactions.reconcile(conversationID: value.conversation.id, pending: value.pendingInteractions, retainedIDs: Set(value.followUp.interactionReplies.map(\.interactionId)))
        snapshot = value; projectionRuntimeID = value.contextRuntimeID; activeSelectionID = value.conversation.id
        if !isSideChat && !isDraft { device.rememberConversationTitle(value.conversation) }
        if targetFactsChanged {
            if isSideChat {
                refreshSideChatNextTurn()
                if let runtime = nextTurnAgentID, modelCatalog(for: runtime) == nil { loadModelCatalog(runtimeID: runtime) }
            } else { requestComposerTarget(.refresh) }
        }
        if !preserveSelection && deferredSelection == nil && conversationChanged && selectedConversationIDs.count <= 1 { selectedConversationIDs = [value.conversation.id] }
        transcript.apply(value, editing: isPreview || isDraft ? .disabled : .asReported)
        if isPreview { device.keepPreviewSnapshot(value) }
        refreshSessionOptions()
        followProjection()
    }
    #if VELUNE_DEV_CHECKS
    var beforeCreatedIdentityForCheck: ((ConversationSummary) -> Void)?
    #endif
    func recordProblem(_ error: Error, source: String = L10n.text("操作"), activityKey: String? = nil, presentWindow: Bool? = nil, work: ProblemWork? = ProblemWork.current) { device.recordProblem(error, source: source, activityKey: activityKey, presentWindow: presentWindow, conversationID: loadedConversationID, work: work) }
    func presentOperationNotice(_ message: String, source: String = AppProblem.defaultSource, presentWindow: Bool = true) {
        device.presentOperationNotice(message, source: source, presentWindow: presentWindow)
    }
    func recordProblem(_ message: String, source: String = L10n.text("操作")) { device.recordProblem(message, source: source) }
}
#if VELUNE_DEV_CHECKS
extension ConversationStore {
    var checkAccess: CheckAccess { CheckAccess(store: self) }

    @MainActor struct CheckAccess {
        let store: ConversationStore

        var selectedConversationID: String? {
            get { store.selectedConversationID }
            nonmutating set { store.activeSelectionID = newValue }
        }
        var linkedConversationRequest: UUID? {
            get { store.linkedConversationRequest }
            nonmutating set { store.linkedConversationRequest = newValue }
        }
        var started: Bool {
            get { store.started }
            nonmutating set { store.started = newValue }
        }
        var isForking: Bool {
            get { store.isForking }
            nonmutating set { store.isForking = newValue }
        }
        var generation: Int {
            get { store.generation }
            nonmutating set { store.generation = newValue }
        }
        var navigationID: UUID {
            get { store.navigationID }
            nonmutating set { store.navigationID = newValue }
        }
        var composerTargetClosed: Bool {
            get { store.composerTargetClosed }
            nonmutating set { store.composerTargetClosed = newValue }
        }
    }
}
#endif
