import Combine
import Foundation
import AppKit
import VeluneBindings

@MainActor
final class DeviceStore: ObservableObject {
    // MARK: - Conversation directory and activity

    let directory = DeviceDirectory()
    let defaultsState = DeviceComposerChoices()
    var conversations: [Conversation] { directory.conversations }
    @Published private(set) var outlinePresentation: OutlinePresentation = .popover
    @Published private(set) var linkedConversationOpening: LinkedConversationOpening = .currentTab
    @Published private(set) var usageDisplay: UsageDisplay = .used
    @Published private(set) var contextUsageDisplay: UsageDisplay = .used
    @Published private(set) var statusLine: [StatusLineItem] = [.contextUsage]
    private(set) var selectedAgentID: String?
    private(set) var listRevision = 0
    private var initialConfigurationReady = false
    private lazy var activity = DeviceConversationActivity(device: self, startNotifier: { [weak self] in
        self?.startNotifierIfAvailable()
    }, refreshList: { [weak self] in
        self?.refreshConfiguration()
    }, forwardActivity: { [weak self] in
        self?.notifier?.observe($0)
    })
    var sideChats: [String: SideChatActivity] { activity.sideChats }
    var runningConversationIDs: Set<String> { activity.runningConversationIDs }
    var idleSubmissionBusyIDs: Set<String> { activity.idleSubmissionBusyIDs }
    var waitingConversationIDs: Set<String> { activity.waitingConversationIDs }
    var resumableConversations: [String: String] { activity.resumableConversations }
    var activityFacts: [String: ConversationActivityFact] { activity.facts }
    var stoppingConversationIDs: Set<String> { activity.stoppingConversationIDs }
    var stoppingSubAgentIDs: Set<String> { activity.stoppingSubAgentIDs }

    // MARK: - Execution configuration

    @Published private(set) var gateway = GatewaySummary(id: "default", name: L10n.text("默认网关"), providers: [], routes: []) {
        didSet {
            guard oldValue != gateway else { return }
            quotaStore.gatewayChanged(from: oldValue, to: gateway)
            configurationRevision &+= 1
            invalidateProviderReports()
        }
    }
    private var otherGateways: [GatewaySummary] = []
    func gatewayForQuota(_ id: String) -> GatewaySummary? {
        id == gateway.id ? gateway : otherGateways.first { $0.id == id }
    }

    private func applyGateways(_ gateways: [GatewaySummary]) {
        let selected = gateways.first(where: { $0.id == gateway.id }) ?? gateways.first
            ?? GatewaySummary(id: "default", name: L10n.text("默认网关"), providers: [], routes: [])
        let others = gateways.filter { $0.id != selected.id }
        if others != otherGateways {
            otherGateways = others
            configurationRevision &+= 1
        }
        if gateway != selected { gateway = selected }
        hasGateway = !gateways.isEmpty
    }

    @Published private(set) var runtimeInstances: [RuntimeInstance] = [] {
        didSet {
            if oldValue != runtimeInstances {
                configurationRevision &+= 1
            }
        }
    }
    @Published private(set) var runtimeAvailability: [String: RuntimeExecutionAvailability] = [:] {
        didSet {
            if oldValue != runtimeAvailability {
                configurationRevision &+= 1
            }
        }
    }
    let cohubModelCatalogs = ConversationModelCatalogs()
    @Published private(set) var configurationRevision: UInt64 = 0 {
        didSet { cohubModelCatalogs.invalidateAll() }
    }
    @Published private(set) var providerReportRevision: UInt64 = 0
    func invalidateProviderReports() { providerReportRevision &+= 1 }

    @Published private(set) var executionCatalog: ExecutionCatalog?
    @Published private(set) var runtimeCatalogError: String?
    private var runtimeCatalogRead = LatestRead()
    @Published private(set) var executableHealth: [String: HarnessExecutableHealth] = [:]
    @Published private(set) var historyFailures: [HistoryFailure] = []
    private(set) var listFailures: [ConversationListFailure] = []
    @Published private(set) var runtimeTypes: [RuntimeTypeDescriptor] = []
    @Published private(set) var protocols: [ProtocolDescriptor] = []
    @Published private(set) var modelTemplates: [ModelTemplate] = []
    @Published private(set) var providerImportTypes: [RuntimeTypeDescriptor] = []
    private(set) lazy var authentication = ProviderAuthentication(device: self) { [weak self] progress in
        guard let self else { return }
        if let gateways = progress.gateways { applyGateways(gateways) }
        if progress.executionInvalidated == true { refreshAfterConfigurationChange() }
    }
    var authenticationRunning: Bool { authentication.authenticationRunning }
    private(set) lazy var providerTemplates: [ProviderTemplate] = (try? VeluneBindings.providerTemplates()) ?? []
    let publicModelCatalog = PublicModelCatalog()
    @Published private(set) var pendingOperations: [Operation: Int] = [:]

    func beginOperation(_ operation: Operation) { pendingOperations[operation, default: 0] += 1 }
    func endOperation(_ operation: Operation) {
        if pendingOperations[operation] == 1 { pendingOperations[operation] = nil }
        else { pendingOperations[operation, default: 0] -= 1 }
    }

    @Published private(set) var isShuttingDown = false
    private(set) lazy var quotaStore = DeviceQuotaStore(device: self)
#if VELUNE_DEV_CHECKS
    var previewProviderSaveForCheck: ((ProviderDraft, @escaping (Result<Void, Error>) -> Void) -> Void)?
#endif
    var providerQuotas: [String: QuotaObservation] { quotaStore.providerQuotas }
    private(set) lazy var problemLog = DeviceProblemLog(transport: transport, peerID: peerID, store: self)
    var problems: [AppProblem] { problemLog.problems }

    // Window toolbars and the problems panel share recovery refresh and discard results.
    private weak var sharedProblems: MergedProblemsModel?
    var mergedProblems: MergedProblemsModel {
        if let sharedProblems { return sharedProblems }
        let model = MergedProblemsModel(local: self, hub: DeviceHub.shared)
        sharedProblems = model
        return model
    }

    private(set) lazy var windowWorkspaceJournal = WindowWorkspaceJournal(directory: isPreview || !MacNativePersistenceGate.isEnabled ? nil : transport?.stateDirectory,
        problemTransport: transport, synchronousReport: { [weak self] message in
            self?.problemLog.recordSynchronousProblem(TransportError.rejected(message), source: L10n.text("保存输入与窗口恢复点"), presentWindow: false)
        }) { [weak self] message in
        ProblemWork.complete { self?.recordProblem(message, source: L10n.text("保存输入与窗口恢复点"), presentWindow: false) }
    }

    // MARK: - Connection and observation

    let transport: Transport?
    var isPreview: Bool { transport == nil }
    let peerID: String?
    private(set) lazy var rememberedList = AggregatedListPersistence(home: isPreview || !MacNativePersistenceGate.isEnabled ? nil : transport?.stateDirectory,
        problemTransport: transport, synchronousFailure: { [weak self] in
            self?.problemLog.recordSynchronousProblem($0, source: L10n.text("保存聚合列表设置"))
        }) { [weak self] in
        self?.recordProblem($0, source: L10n.text("保存聚合列表设置"))
    }
    private(set) lazy var rememberedToolLayout = RememberedToolLayout(home: isPreview || !MacNativePersistenceGate.isEnabled ? nil : transport?.stateDirectory) { [weak self] in
        self?.problemLog.recordSynchronousProblem($0, source: L10n.text("保存布局"), presentWindow: false)
    }
    private var subscriptions: Set<AnyCancellable> = []
    private lazy var conversationObservation = ConversationObservation(device: self)
    let nativeUserMessageWakes = PassthroughSubject<String?, Never>()
    private var nativeUserMessageTask: Task<Void, Never>?

    private func followNativeUserMessages() {
        guard nativeUserMessageTask == nil, let events = transport?.nativeUserMessageEvents() else { return }
        nativeUserMessageTask = Task { @MainActor [weak self] in
            while !Task.isCancelled, let wake = await events.next() {
                guard let self, !Task.isCancelled else { return }
                nativeUserMessageWakes.send(wake.conversationId)
            }
            self?.nativeUserMessageTask = nil
        }
    }

    deinit {
        nativeUserMessageTask?.cancel()
    }
    func refreshConversationObservation() {
        guard started, !isPreview, !isShuttingDown else { return }
        conversationObservation.refresh()
    }
    private let queue = DispatchQueue(label: "local.velune.device", qos: .userInitiated)
    /// List reads wait for native agents, so they stay in order on their own queue
    /// and never delay settings writes or quitting.
    private let listQueue = DispatchQueue(label: "local.velune.device-list", qos: .userInitiated)
    @Published private(set) var lastConnectedEpoch: UInt64?
    @Published private(set) var configurationReadPending = false
    private var configurationListReadID: UUID?
    #if VELUNE_DEV_CHECKS
    var configurationListReadIDForCheck: UUID? { configurationListReadID }
    var initialConfigurationReadyForCheck: Bool { initialConfigurationReady }
    #endif
    var isConversationListLoading: Bool {
        configurationReadPending || directory.isLoading
            || (!isPreview && transport != nil && listRevision == 0 && directory.problem == nil)
    }
    private var configurationReadAgain = false
    private var configurationRetryOpen = false
    private var initialConfigurationWaiters: [(Result<Void, Error>) -> Void] = []
    private let dataFeed = DeviceChangeFeed()
    private let conversationDirectoryChanged = PassthroughSubject<Void, Never>()

    func conversationDirectoryChanges() -> AsyncStream<Void> {
        start()
        return AsyncStream(bufferingPolicy: .bufferingNewest(1)) { continuation in
            let subscription = conversationDirectoryChanged.sink { continuation.yield() }
            continuation.onTermination = { _ in
                Task { @MainActor in subscription.cancel() }
            }
            continuation.yield()
        }
    }

    func dataChanges(_ topics: Set<DataTopic>) -> AsyncStream<Void> {
        start()
        return dataFeed.changes(topics)
    }

    private(set) var started = false
    private(set) var hasGateway = false
    private(set) lazy var runtimeWorkspaces = RuntimeWorkspaceStore(device: self) { [weak self] in
        self?.refreshConfiguration()
    }
    private(set) lazy var composerInputs = ComposerInputClient(device: self, transport: transport)
    let conversationRenamed = PassthroughSubject<(id: String, title: String), Never>()
    let backgroundTaskDismissals = BackgroundTaskDismissals()
    private var notifier: ConversationNotifier?
    weak var focusedConversation: ConversationStore?
    var openConversationWindow: ((WindowSeed) -> Void)?
    private(set) var previewSnapshots: [String: ConversationSnapshot] = [:]

    convenience init(transport: Transport, peerID: String? = nil) {
        self.init(connection: transport, peerID: peerID)
    }

    static func preview(peerID: String? = nil) -> DeviceStore {
        DeviceStore(connection: nil, peerID: peerID)
    }

    private init(connection: Transport?, peerID: String?) {
        transport = connection
        self.peerID = peerID
        directory.objectWillChange.sink { [weak self] in
            self?.objectWillChange.send()
        }.store(in: &subscriptions)
        defaultsState.objectWillChange.sink { [weak self] in
            self?.objectWillChange.send()
        }.store(in: &subscriptions)
        runtimeWorkspaces.objectWillChange.sink { [weak self] _ in
            self?.objectWillChange.send()
        }.store(in: &subscriptions)
        authentication.objectWillChange.sink { [weak self] in
            self?.objectWillChange.send()
        }.store(in: &subscriptions)
        activity.objectWillChange.sink { [weak self] in
            self?.objectWillChange.send()
        }.store(in: &subscriptions)
        connectionRetryFeedback.objectWillChange.sink { [weak self] in
            self?.objectWillChange.send()
        }.store(in: &subscriptions)
        quotaStore.objectWillChange.sink { [weak self] in
            self?.objectWillChange.send()
        }.store(in: &subscriptions)
        problemLog.objectWillChange.sink { [weak self] in
            self?.objectWillChange.send()
        }.store(in: &subscriptions)
        if isPreview { seedPreview() }
        else { problemLog.load() }
        self.transport?.configurationChanged.receive(on: DispatchQueue.main).sink { [weak self] in
            guard let self else { return }
            self.invalidateProviderReports()
            guard self.started else { return }
            self.refreshConfiguration()
        }.store(in: &subscriptions)
    }

    func availability(of runtime: RuntimeInstance) -> RuntimeExecutionAvailability {
        runtimeAvailability[runtime.id] ?? RuntimeExecutionAvailability(environmentEnabled: true, executionEnabled: runtime.enabled)
    }
    var enabledRuntimeInstances: [RuntimeInstance] { runtimeInstances.filter { availability(of: $0).executionEnabled } }
    var providers: [ProviderSummary] { gateway.providers }
    var hasRunningWork: Bool { !runningConversationIDs.isEmpty }
    func isIdleSubmissionBusy(_ id: String) -> Bool { activityFacts[id]?.blocksIdleSubmission == true }
    func isConversationRunning(_ id: String) -> Bool { activityFacts[id]?.running == true }
    var veluneModelNames: [(key: String, name: String)] {
        gateway.providers.flatMap { provider in provider.models.map { (key: $0.recordKey, name: L10n.text("{0}（{1}）", $0.displayName, provider.name)) } }
    }

    // MARK: - Connection and configuration lifecycle

    func start() {
        guard !isPreview, !isShuttingDown, let transport else { return }
        if !started {
            started = true
            startNotifierIfAvailable()
            loadComposerChoices(transport)
            composerInputs.poll(force: true)
            refreshConversationObservation()
            dataFeed.start(transport, for: self)
        }
        if listRevision == 0, !configurationReadPending { refreshConfiguration() }
    }

    func connected(epoch: UInt64) {
        guard lastConnectedEpoch != epoch else { return }
        runtimeWorkspaces.invalidateCatalogs()
        lastConnectedEpoch = epoch
        if started, let transport {
            dataFeed.stop()
            dataFeed.start(transport, for: self)
        }
        retryConnection()
    }

    func retryConnection() {
        activity.retryPoll(); quotaStore.retryAlerts(); composerInputs.resumePolling()
        activity.poll(); composerInputs.poll()
        refreshConfiguration(forgetOpenFailure: true)
    }

    func refreshRuntimeState() {
        retryConnection()
        if let transport { loadComposerChoices(transport) }
    }

    func whenInitialConfigurationReady(_ completion: @escaping (Result<Void, Error>) -> Void) {
        if initialConfigurationReady { completion(.success(())); return }
        guard transport != nil, !isShuttingDown else { completion(.failure(TransportError.unavailable)); return }
        initialConfigurationWaiters.append(completion)
        if !configurationReadPending { refreshConfiguration() }
    }

    private var configurationReadWaiters: [(Result<Void, Error>) -> Void] = []

    /// Runs once the in-flight device configuration read settles, including one chained by a
    /// refresh requested during it. Fires immediately when no read is running, so callers
    /// always get exactly one callback. An immediate fire reports success: nothing is failing.
    func afterConfigurationRead(_ completion: @escaping (Result<Void, Error>) -> Void) {
        guard configurationReadPending else { completion(.success(())); return }
        configurationReadWaiters.append(completion)
    }

    func refreshConfiguration(forgetOpenFailure: Bool = false) {
        guard let transport, !isShuttingDown else { return }
        configurationRetryOpen = configurationRetryOpen || forgetOpenFailure
        guard !configurationReadPending else { configurationReadAgain = true; return }
        configurationReadPending = true
        let retryOpen = configurationRetryOpen
        configurationRetryOpen = false
        let readID = UUID()
        configurationListReadID = readID
        if !directory.showsArchived { followConfigurationPreviews(transport, readID: readID) }
        performListRead { [weak self] in
            if retryOpen { transport.retryOpen() }
            let result = Result { try transport.list() }
            ProblemWork.complete {
                guard let self else { return }
                self.configurationReadPending = false
                let problem: AppProblem?
                switch result {
                case .success(let snapshot):
                    self.problemLog.reconcileListProblems(snapshot)
                    self.clearActivityProblem("configuration-list")
                    problem = nil
                case .failure(let error):
                    problem = self.recordProblem(error, source: L10n.text("无法更新会话列表"), activityKey: "configuration-list")
                }
                if self.configurationReadAgain, !self.isShuttingDown {
                    self.configurationReadAgain = false
                    self.refreshConfiguration()
                    return
                }
                let outcome: Result<Void, Error>
                if self.isShuttingDown { outcome = .failure(TransportError.unavailable) }
                else {
                    switch result {
                    case .success(let snapshot):
                        self.applyList(snapshot)
                        self.initialConfigurationReady = true
                        outcome = .success(())
                    case .failure(let error):
                        self.directory.recordFailure(problem)
                        outcome = .failure(error)
                    }
                }
                if !self.isShuttingDown {
                    self.refreshExecutionCatalog()
                }
                let waiters = self.initialConfigurationWaiters
                self.initialConfigurationWaiters.removeAll()
                for waiter in waiters { waiter(outcome) }
                let readWaiters = self.configurationReadWaiters
                self.configurationReadWaiters.removeAll()
                for waiter in readWaiters { waiter(outcome) }
            }
        }
    }

    private func followConfigurationPreviews(_ transport: Transport, readID: UUID) {
        Task { [weak self] in
            var token: UInt64 = 0
            while self?.configurationListReadID == readID, self?.configurationReadPending == true,
                  self?.isShuttingDown == false {
                let previous = token
                let result: (token: UInt64, snapshot: ConfigurationSnapshot?)
                do {
                    result = try await withCheckedThrowingContinuation { continuation in
                        DispatchQueue.global(qos: .userInitiated).async {
                            continuation.resume(with: Result {
                                let next = try transport.waitForConversationListChange(previous)
                                return (next, next != previous ? try transport.indexedConversationList().visibleSnapshot : nil)
                            })
                        }
                    }
                } catch { return }
                guard let self, self.configurationListReadID == readID,
                      self.configurationReadPending, !self.isShuttingDown, !self.directory.showsArchived else { return }
                token = result.token
                if let snapshot = result.snapshot { self.applyList(snapshot) }
            }
        }
    }

    func noteConversationDirectoryChanged() { conversationDirectoryChanged.send() }

    func observeChanges(_ notice: ChangeNotice, previousComposer: UInt64?, previousList: UInt64) {
        if let hub = DeviceHub.shared, notice.topics.contains(where: { $0.topic == .projectLibrary }) {
            if hub.localStore === self {
                hub.projectLibrarySync.localChanged()
            } else if let peerID {
                // A phone or iPad can edit the project library on any execution host.
                // Pull that host before forwarding its changes to the other peers.
                hub.projectLibrarySync.sync(peerID: peerID)
            }
        }
        if notice.topics.contains(where: { $0.topic == .quotaAlerts }) { pollQuotaAlerts(pushed: true) }
        refreshConversationObservation()
        if notice.composer != previousComposer { composerInputs.poll() }
        if notice.list != previousList { activity.poll() }
    }

    func refreshAfterMissedChanges() {
        activity.poll()
        composerInputs.poll()
    }

    var shouldReadObservedConfiguration: Bool { !configurationReadPending }

    func applyQuotaConfiguration(_ snapshot: ConfigurationSnapshot) {
        let display = snapshot.deviceUsageDisplay ?? snapshot.usageDisplay
        if display != usageDisplay { usageDisplay = display }
        applyGateways(snapshot.gateways)
        if snapshot.runtimeInstances != runtimeInstances { runtimeInstances = snapshot.runtimeInstances }
        if snapshot.runtimeAvailability != runtimeAvailability { runtimeAvailability = snapshot.runtimeAvailability }
    }

    func applyObservedList(_ snapshot: ConfigurationSnapshot) {
        let rows = snapshot.conversations.map(BindingMapping.listed)
        if rows != directory.conversations || snapshot.conversationGroups != directory.groups ||
            (snapshot.harnessExecutableHealth ?? [:]) != executableHealth ||
            snapshot.historyFailures != historyFailures ||
            snapshot.gateways.contains(where: { gatewayForQuota($0.id) != $0 }) ||
            snapshot.gateways.count != otherGateways.count + (hasGateway ? 1 : 0) ||
            snapshot.runtimeInstances != runtimeInstances ||
            snapshot.runtimeAvailability != runtimeAvailability ||
            (snapshot.deviceUsageDisplay ?? snapshot.usageDisplay) != usageDisplay {
            applyList(snapshot)
        }
    }

    func refreshExecutionCatalog(retryOpen: Bool = false, completion: ((Error?) -> Void)? = nil) {
        guard !isPreview, !isShuttingDown, let transport else {
            completion?(TransportError.unavailable)
            return
        }
        let readID = runtimeCatalogRead.begin()
        DispatchQueue.global(qos: .userInitiated).async { [weak self] in
            ProblemWork.run(transport: transport) {
                if retryOpen { transport.retryOpen() }
                let catalog = Result { try transport.executionCatalog() }
                ProblemWork.complete {
                    guard let self, !self.isShuttingDown else {
                        completion?(TransportError.unavailable)
                        return
                    }
                    guard self.runtimeCatalogRead.finish(readID) else {
                        // The newer request owns recovery and any visible failure.
                        completion?(nil)
                        return
                    }
                    self.applyCatalogRead(catalog)
                    if case .failure(let error) = catalog { completion?(error) }
                    else { completion?(nil) }
                }
            }
        }
    }

    let problemRefreshFeedback = ReloadFeedback()
    let connectionRetryFeedback = ReloadFeedback()

    func retryConfiguration(feedback: ReloadFeedback, reconnect: Bool = false) {
        guard !isPreview, !isShuttingDown, transport != nil, feedback.phase != .reading else { return }
        feedback.begin()
        if reconnect { retryConnection() } else { refreshConversations() }
        afterConfigurationRead { result in
            feedback.finish(succeeded: (try? result.get()) != nil)
        }
    }

    func refreshConversations() {
        guard !isPreview, !isShuttingDown else { return }
        refreshConfiguration(forgetOpenFailure: true)
    }

    func applyList(_ data: ConfigurationSnapshot) {
        followNativeUserMessages()
        directory.accept(data)
        outlinePresentation = data.outlinePresentation
        linkedConversationOpening = data.linkedConversationOpening
        contextUsageDisplay = data.contextUsageDisplay
        statusLine = data.statusLine
        applyQuotaConfiguration(data)
        runtimeTypes = data.runtimeTypes
        executableHealth = data.harnessExecutableHealth ?? [:]
        listFailures = data.listFailures
        historyFailures = data.historyFailures
        protocols = data.protocols
        modelTemplates = data.modelTemplates
        providerImportTypes = data.providerImportTypes
        selectedAgentID = data.selectedRuntimeInstanceId
        listRevision += 1
    }

    func setStatusLine(_ items: [StatusLineItem]) {
        if isPreview { statusLine = items; return }
        enqueue(.statusLine, { try $0.setStatusLine(items) }) { [weak self] in self?.statusLine = $0 }
    }
    func setOutlinePresentation(_ presentation: OutlinePresentation) {
        if isPreview { outlinePresentation = presentation; return }
        enqueue(.outline, { try $0.setOutlinePresentation(presentation) }) { [weak self] in self?.outlinePresentation = $0 }
    }
    func setLinkedConversationOpening(_ opening: LinkedConversationOpening) {
        if isPreview { linkedConversationOpening = opening; return }
        enqueue(.linkedOpening, { try $0.setLinkedConversationOpening(opening) }) { [weak self] in self?.linkedConversationOpening = $0 }
    }
    func setUsageDisplay(_ display: UsageDisplay) {
        if isPreview { usageDisplay = display; return }
        enqueue(.usageDisplay, { try $0.setUsageDisplay(display) }) { [weak self] in self?.usageDisplay = $0 }
    }
    func setContextUsageDisplay(_ display: UsageDisplay) {
        if isPreview { contextUsageDisplay = display; return }
        enqueue(.contextUsage, { try $0.setContextUsageDisplay(display) }) { [weak self] in self?.contextUsageDisplay = $0 }
    }

    private func startNotifierIfAvailable() {
        if notifier == nil, NSApp.activationPolicy() != .prohibited {
            notifier = ConversationNotifier(application: self)
        }
    }

    private func pollQuotaAlerts(pushed: Bool = false) {
        guard started else { return }
        quotaStore.pollAlerts(pushed: pushed) { [weak self] in self?.notifier?.observe($0) }
    }
    func applyConversationActivity(_ update: ConversationActivity) { activity.applyConversationActivity(update) }
    func stopSubAgents(of id: String) { activity.stopSubAgents(of: id) }
    func observedStop(_ id: String) -> ConversationActivityFact? { activity.observedStop(id) }
    func observedActivity(_ id: String) -> ConversationActivityFact? { activity.observedActivity(id) }
    func stopObserved(_ targets: [ConversationActivityFact]) { activity.stopObserved(targets) }

    // MARK: - Shutdown

    func shutdownImpact(completion: @escaping (Result<ShutdownImpact?, Error>) -> Void) {
        guard let transport else { completion(.success(nil)); return }
        performOnQueue {
            let result = Result { try transport.shutdownImpact() }
            ProblemWork.complete { completion(result) }
        }
    }

    func shutdown(mode: ShutdownMode = .idle, completion: @escaping (Result<ShutdownReceipt, Error>) -> Void) {
        guard !isShuttingDown else { completion(.failure(TransportError.quitting)); return }
        guard !isPreview, let transport else { completion(.success(ShutdownReceipt())); return }
        isShuttingDown = true
        dataFeed.stop()
        composerInputs.flush { [weak self] in
            guard let self else { completion(.failure(TransportError.closed)); return }
            self.windowWorkspaceJournal.flush()
            transport.beginClosing()
            self.performOnQueue { [weak self] in
                DispatchQueue.main.async {
                    guard let self else { completion(.failure(TransportError.closed)); return }
                    // The journal needs the live telemetry writer. Drain admitted receipts
                    // before Transport.close shuts that writer down.
                    self.problemLog.afterPendingWrites {
                        self.performOnQueue { [weak self] in
                            let result = Result { try transport.close(mode: mode) }
                            ProblemWork.complete {
                                guard let self else { completion(.failure(TransportError.closed)); return }
                                self.isShuttingDown = false
                                switch result {
                                case .success(let receipt):
                                    self.started = false
                                    self.nativeUserMessageTask?.cancel()
                                    completion(.success(receipt))
                                case .failure(let failure):
                                    self.recordProblem(failure, source: L10n.text("退出 Velune"), presentWindow: false)
                                    self.dataFeed.start(transport, for: self)
                                    completion(.failure(failure))
                                }
                            }
                        }
                    }
                }
            }
        }
    }

    // MARK: - Configuration updates

    func applyModelTemplates(_ templates: [ModelTemplate]) { modelTemplates = templates }

    func editPreviewGateway(_ edit: (inout GatewaySummary) -> Void) {
        precondition(isPreview)
        edit(&gateway)
    }

    func savePreviewProvider(_ value: ProviderDraft) {
        var saved = value
        if saved.id.isEmpty { saved.id = UUID().uuidString }
        for index in saved.models.indices where saved.models[index].recordKey.isEmpty {
            saved.models[index].recordKey = UUID().uuidString
        }
        gateway.providers.removeAll { $0.id == saved.id }
        gateway.providers.append(ProviderSummary(previewOf: saved))
        hasGateway = true
    }

    func acceptGateway(_ value: GatewaySummary) {
        gateway = value
        hasGateway = true
    }

    func authenticationChanged() {
        configurationRevision &+= 1
        refreshAfterConfigurationChange()
    }

    func replacePreviewAgent(_ agent: RuntimeInstance) {
        removePreviewAgent(agent.id)
        runtimeInstances.append(agent)
    }

    func removePreviewAgent(_ id: String) {
        runtimeInstances.removeAll { $0.id == id }
    }

    func applyRuntimeUpdate(_ data: RuntimeUpdate, includingHealth: Bool = true) {
        runtimeInstances = data.runtimeInstances
        runtimeTypes = data.runtimeTypes
        runtimeAvailability = data.runtimeAvailability
        if includingHealth, let health = data.harnessExecutableHealth { executableHealth = health }
    }

    func applyGatewayUpdate(_ data: GatewayUpdate) {
        applyGateways(data.gateways)
        if data.executionInvalidated { refreshAfterConfigurationChange() }
    }
    func refreshAfterConfigurationChange() {
        request(.refreshGateway, failures: .caller, { try $0.list() }) { [weak self] result in
            guard let self else { return }
            switch result {
            case .success(let snapshot):
                self.problemLog.reconcileListProblems(snapshot)
                self.clearActivityProblem("configuration-list")
                self.applyList(snapshot)
            case .failure(let error):
                self.recordProblem(error, source: L10n.text("无法更新会话列表"), activityKey: "configuration-list", presentWindow: true)
            }
        }
    }

    func applyProbeReport(_ report: RuntimeProbeReport) {
        executionCatalog?.apply(report)
    }

    private func reportCatalogRead(_ result: Result<ExecutionCatalog, Error>) {
        switch result {
        case .success: clearActivityProblem("runtime-catalog")
        case .failure(let error): recordProblem(error, source: L10n.text("读取运行环境与代理"), activityKey: "runtime-catalog")
        }
    }

    func applyCatalogRead(_ result: Result<ExecutionCatalog, Error>) {
        runtimeCatalogRead.invalidate()
        reportCatalogRead(result)
        switch result {
        case .success(let catalog): applyCatalog(catalog)
        case .failure(let error): runtimeCatalogError = error.localizedDescription
        }
    }

    // A successful write remains authoritative if the subsequent catalog read fails.
    func applyConfirmedAgent(_ agent: AgentHarnessSummary) {
        // A read already in flight may predate this write and must not replace it.
        runtimeCatalogRead.invalidate()
        guard let catalog = executionCatalog else { return }
        var agents = catalog.agents
        if let index = agents.firstIndex(where: { $0.id == agent.id }) { agents[index] = agent }
        else { agents.append(agent) }
        configurationRevision &+= 1
        executionCatalog = ExecutionCatalog(environments: catalog.environments, agents: agents,
                                           agentTypes: catalog.agentTypes, isRemote: peerID != nil)
    }

    func applyCatalog(_ catalog: ExecutionCatalog) {
        runtimeCatalogRead.invalidate()
        runtimeCatalogError = nil
        if executionEnvironments != catalog.environments || agentSummaries != catalog.agents {
            configurationRevision &+= 1
        }
        executionCatalog = catalog
        if let types = catalog.agentTypes, types != runtimeTypes { runtimeTypes = types }
        runtimeWorkspaces.retainCatalogs(for: Set(catalog.environments.map(\.id)))
    }

    #if VELUNE_DEV_CHECKS
    func setRuntimeCatalogErrorForCheck(_ detail: String?) {
        runtimeCatalogError = detail
    }
    #endif

    func performOnQueue(_ work: @escaping @Sendable () -> Void) { perform(work, on: queue) }
    func performListRead(_ work: @escaping @Sendable () -> Void) { perform(work, on: listQueue) }

    private func perform(_ work: @escaping @Sendable () -> Void, on queue: DispatchQueue) {
        let transport = transport
        let owner = try? transport?.telemetryResult.get()
        let queuedAt = ProcessInfo.processInfo.systemUptime
        queue.async {
            owner?.recordQueueWait(ProcessInfo.processInfo.systemUptime - queuedAt)
            ProblemWork.run(transport: transport, work)
        }
    }

    // MARK: - Preview

    func renameInPreview(_ id: String, title: String) {
        directory.renamePreview(id, title: title)
        previewSnapshots[id]?.conversation.title = title
        directory.managedConversations.send([id])
    }
    func deleteInPreview(_ ids: Set<String>) {
        directory.removePreview(ids)
        for id in ids { previewSnapshots.removeValue(forKey: id) }
        noteDeleted(ids)
        directory.managedConversations.send(ids)
    }
    func keepPreviewSnapshot(_ value: ConversationSnapshot) { previewSnapshots[value.conversation.id] = value }

    private func seedPreview() {
        let preview = DevicePreview()
        acceptGateway(preview.gateway)
        protocols = preview.protocols
        runtimeTypes = preview.runtimeTypes
        runtimeInstances = preview.runtimeInstances
        runtimeAvailability = defaultRuntimeAvailability(preview.runtimeInstances)
        selectedAgentID = preview.runtimeInstances.first?.id
        previewSnapshots = preview.snapshots
        directory.seedPreview(preview.rows)
    }
}

#if VELUNE_DEV_CHECKS
import UserNotifications

extension DeviceStore {
    func captureCheckNotifications(_ submit: @escaping (UNNotificationRequest) -> Void) {
        notifier = ConversationNotifier(application: self, submit: submit)
    }

    func prepareBackgroundAdmissionFixture() {
        seedPreview()
        composerInputs = ComposerInputClient(device: self, transport: nil)
    }

    func setBackgroundAdmissionActivity(running: Set<String>, busy: Set<String> = [], elsewhere: Set<String> = []) {
        let ids = running.union(busy).union(elsewhere)
        let facts = ids.map { id -> ConversationActivityFact in
            let runtimeID = conversations.first { $0.id == id }?.runtimeID ?? runtimeInstances.first?.id ?? ""
            let external = elsewhere.contains(id)
            let own = busy.contains(id) || external
            return ConversationActivityFact(contextRuntimeId: runtimeID, conversationId: id,
                runState: external ? .elsewhere : .running, parentConversationId: nil,
                needsAttention: false, attentionCount: 0, nativeOnlyAttentionCount: 0,
                running: true, ownRunning: own, backgroundRunning: !own,
                blocksIdleSubmission: own, stopTarget: nil, canStopBackground: false, resumable: false)
        }
        applyConversationActivity(.init(sessions: facts, finished: [], cursor: 0))
    }
}
#endif
