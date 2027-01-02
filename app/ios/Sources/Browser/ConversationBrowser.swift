import SwiftUI

@MainActor
final class ConversationBrowserModel: ObservableObject {
    let client: RemoteClient
    let peer: String
    var context: () -> String = { "" }
    var isAvailable: () -> Bool = { false }
    var onIntentChange: ((BrowserIntent, BrowserIntent) -> Void)?
    @Published var conversations: [ListedConversation] = [] {
        didSet { listRowsRevision &+= 1 }
    }
    private(set) var receivedPreferences: ConversationBrowserPreferences?
    private(set) var receivedArchive = false
    private(set) var receivedSearchRevision: UInt64?
    private(set) var listRowsRevision = 0
    private(set) var searchRowsRevision = 0
    private(set) var listGroupsRevision = 0
    private(set) var activeRowsRevision = 0
    var loadedListProjection: BrowserLoadedListProjection?
    @Published var groups: [ConversationGroup] = [] {
        didSet { listGroupsRevision &+= 1 }
    }
    @Published var runtimes: [RuntimeInstance] = []
    @Published private(set) var executableHealth: [String: HarnessExecutableHealth] = [:]
    @Published private(set) var historyFailures: [HistoryFailure] = []
    @Published private(set) var listFailures: [ConversationListFailure] = []
    private(set) var runtimeTypes: [RuntimeTypeDescriptor] = []
    @Published var projects: [ConversationProject] = []
    @Published var harnesses: [HarnessChoice]?
    private var runtimeAvailability: [String: RuntimeExecutionAvailability] = [:]
    @Published var workingDirectoryProjects: [String: [WorkingDirectoryProject]] = [:]
    @Published var preferences: ConversationBrowserPreferences?
    @Published var showsArchived = false
    @Published var active: [ConversationActivityFact] = [] {
        didSet { activeRowsRevision &+= 1 }
    }
    @Published private(set) var sideChats: [String: SideChatActivity] = [:]
    @Published var loaded = false
    @Published var failed = false
    enum SearchState: Equatable {
        case pending(ConversationSearch? = nil), results(ConversationSearch), failed(ConversationSearch?)

        var result: ConversationSearch? {
            switch self {
            case .pending(let previous), .failed(let previous): previous
            case .results(let result): result
            }
        }
    }
    private var searchRequest = 0
    @Published var query = "" {
        didSet {
            guard query != oldValue else { return }
            // Invalidate both success and failure before the input debounce,
            // including an earlier request for the same text after A → B → A.
            searchRequest &+= 1
            update(\.search, .pending())
        }
    }
    @Published private(set) var search = SearchState.pending()
    var searchResults: ConversationSearch? { search.result }
    @Published var renaming: ListedConversation?
    @Published var deleting: [ListedConversation] = []
    @Published private(set) var writes = ConversationWrites()
    /// Groups reading their next page, and why the last read of one failed.
    @Published private(set) var loadingGroups: Set<ConversationGroupKey> = []
    @Published private(set) var pageErrors: [ConversationGroupKey: String] = [:]
    var isPreview: Bool { peer == "preview" }

    init(client: RemoteClient, peer: String) { self.client = client; self.peer = peer }

    var enabledHarnesses: [HarnessChoice] { (harnesses ?? []).filter(\.enabled) }
    func harness(_ id: String) -> HarnessChoice? { harnesses?.first { $0.id == id } }
    var canCreate: Bool { loaded && harnesses != nil }
    func directories(_ runtime: String) -> [String] {
        var seen = Set<String>()
        return (workingDirectoryProjects[runtime] ?? []).flatMap(\.directories).filter { seen.insert($0).inserted }
    }
    var selectableProjects: [WorkingDirectoryProject] {
        var seen = Set<String>()
        return enabledHarnesses.flatMap { workingDirectoryProjects[$0.id] ?? [] }
            .filter { seen.insert($0.project).inserted }
            .sorted { $0.name.localizedStandardCompare($1.name) == .orderedAscending }
    }
    func project(_ key: String, for runtime: String) -> WorkingDirectoryProject? {
        guard enabledHarnesses.contains(where: { $0.id == runtime }) else { return nil }
        let projected = key
        let isCohub = runtimes.first { $0.id == runtime }?.typeId == .cohub
        return workingDirectoryProjects[runtime]?.first {
            $0.project == projected && (isCohub ? $0.canSelectProject : !$0.directories.isEmpty)
        }
    }
    func projectAgent(for project: String, preferred: String?) -> HarnessChoice? {
        let agents = enabledHarnesses.filter { self.project(project, for: $0.id) != nil }
        return agents.first { $0.id == preferred } ?? (agents.count == 1 ? agents.first : nil)
    }
    func agentChoices(for model: ConversationModel) -> [HarnessChoice] {
        let all = harnesses ?? []
        return all.filter { choice in
            let retained = choice.id == model.runtimeID && !choice.enabled
            guard choice.enabled || retained else { return false }
            guard model.isNew, let project = model.composer.destination.project else { return true }
            return retained || self.project(project, for: choice.id) != nil
        }
    }
    func chooseProject(_ project: WorkingDirectoryProject?, for model: ConversationModel, lastUsedAgent: String? = nil) {
        guard model.isNew, !model.busy else { return }
        if let project {
            let preferred = model.composer.explicitAgentID.flatMap { self.project(project.project, for: $0) == nil ? nil : $0 }
                ?? lastUsedAgent
            let agent = projectAgent(for: project.project, preferred: preferred)
            model.composer.chooseProject(key: project.project, name: project.name, awaitingAgent: agent?.id != model.runtimeID)
            if let agent { choose(agent.id, for: model) }
        } else {
            model.composer.chooseProject(nil)
        }
    }
    func choose(_ runtime: String, for model: ConversationModel) {
        guard agentChoices(for: model).contains(where: { $0.id == runtime }) else { return }
        model.composer.chooseRuntime(runtime, suggestedDirectories: directories(runtime))
    }
    var searching: Bool { !query.trimmingCharacters(in: .whitespaces).isEmpty }
    var searchComplete: Bool {
        if isPreview { return true }
        if case .results(let result) = search, case .complete = result.coverage { return true }
        return false
    }
    var searchNotice: String? {
        if case .failed = search { return L10n.text("无法搜索会话") }
        if case .results(let result) = search, case .partial = result.coverage { return L10n.text("搜索结果不完整") }
        return nil
    }
    var hasFilters: Bool {
        guard let preferences else { return false }
        if preferences.runtimeId != nil || (preferences.initiator ?? .human) != .human { return true }
        if case .all = preferences.project { return false }
        return true
    }

    var allRows: [ListedConversation] {
        var seen = Set<String>()
        return conversations.filter { !$0.archived && $0.conversation.parentConversationId == nil && seen.insert($0.conversation.id).inserted }
            .sorted { createdDescending($0.conversation, $1.conversation) }
    }
    func listed(_ id: String) -> ListedConversation? {
        conversations.first { $0.conversation.id == id } ?? searchResults?.conversations.first { $0.conversation.id == id }
    }
    func menuRow(for target: ConversationTarget) async -> ListedConversation? {
        guard target.peer == peer, let id = target.conversation else { return nil }
        let row: ListedConversation?
        if let current = listed(id) { row = current }
        else if isAvailable() {
            row = try? await client.application(peer, operation: .conversationRead) { try $0.findConversation(conversationId: id) }
        } else { row = nil }
        return row.flatMap { ConversationTarget($0, peer: peer) == target ? $0 : nil }
    }
    func runtimeName(_ id: String) -> String { knownRuntimeName(id) ?? id }
    /// Nil until the device's catalog arrives; ids mean nothing to a reader.
    func knownRuntimeName(_ id: String) -> String? { harness(id)?.name ?? runtimes.first { $0.id == id }?.name }


    struct Activity: Equatable {
        var waiting = false
        var subagent = false
        var running = false
        var indicator: ConversationRunIndicator = .none
        var unread = false
    }
    func activity(_ id: String, status: ConversationActivityStatus = .read) -> Activity {
        let fact = active.first { $0.conversationId == id }
        let indicator = conversationListIndicator(activity: fact, status: status)
        return Activity(waiting: fact?.needsAttention == true,
                        subagent: fact?.subagentsRunning == true,
                        running: fact?.running == true, indicator: indicator.activity, unread: indicator.unread)
    }
    func isWaiting(_ id: String) -> Bool { activity(id).waiting }
    func isRunning(_ id: String) -> Bool { activity(id).running }
    func canArchive(_ conversation: ConversationSummary) -> Bool {
        conversationCanArchive(cohub: runtimes.first { $0.id == conversation.runtimeId }?.typeId == .cohub,
                               running: isRunning(conversation.id), waiting: isWaiting(conversation.id))
    }
    func canStopFromList(_ id: String) -> Bool {
        stoppableActivity(id) != nil
    }
    func stoppableActivity(_ id: String) -> ConversationActivityFact? {
        active.first { $0.conversationId == id && $0.stopTarget != nil }
    }

    func beginWrites(_ ids: Set<String>) { writes.begin(ids) }
    func finishWrites(_ ids: Set<String>) { writes.finish(ids) }
    func failWrites(_ ids: Set<String>, detail: String, retry: @escaping () -> Void) { writes.fail(ids, detail: detail, retry: retry) }

    func isManaging(_ id: String) -> Bool { writes.ids.contains(id) }
    func managementFailure(_ id: String) -> String? { writes.failure(id)?.detail }
    func retryManagement(_ id: String) -> (() -> Void)? { writes.failure(id)?.retry }

    func groupTitle(_ group: ConversationGroup) -> String {
        if group.key != .pinned, let name = group.name { return name }
        switch group.key {
        case .all: return showsArchived ? L10n.text("已归档") : L10n.text("会话")
        case .pinned: return L10n.text("已置顶")
        case .project(let path): return path.map(projectName) ?? L10n.text("未归属")
        case .runtime(let id): return runtimeName(id)
        case .status(let status):
            switch status {
            case .attention: return L10n.text("需处理")
            case .running: return L10n.text("进行中")
            case .review: return L10n.text("待验收")
            case .idle: return L10n.text("已读")
            }
        }
    }
    func projectName(_ path: String) -> String {
        projects.first { $0.path == path }?.name ?? L10n.text("未命名项目")
    }


    private var listRefresh: Task<Void, Never>?
    var pendingIntent: BrowserIntent?
    var windowPresentation: ListPresentation?
    private var listPublication = 0
    var viewRevision: UInt64 = 0
    var viewWrite: Task<Void, Never>?

    func requestRefresh() {
        guard !isPreview, listRefresh == nil else { return }
        update(\.failed, false)
        listRefresh = Task { [weak self] in
            guard let self else { return }
            await self.readCompleteList()
            self.listRefresh = nil
        }
    }

    func refresh() async {
        requestRefresh()
        await listRefresh?.value
    }

    func apply(_ activity: ConversationActivity) {
        update(\.active, activity.sessions)
        let chats = Dictionary(activity.sideChats.map { ($0.parentConversationId, $0) }, uniquingKeysWith: { first, _ in first })
        update(\.sideChats, chats)
    }

    func readListChange(readDirectory: Bool = true) async {
        let publication = listPublication
        let revision = viewRevision
        let started = Date.now
        do {
            if readDirectory && viewWrite == nil {
                let indexed = try await client.application(peer, operation: .configurationRead) {
                    try $0.readIndexedConversationDirectory()
                }
                guard !Task.isCancelled else { return }
                if listPublication == publication && revision == viewRevision {
                    let snapshot: ConfigurationSnapshot?
                    switch indexed {
                    case .complete(let complete):
                        snapshot = complete
                    case .partial(let partial, _):
                        snapshot = partial.conversations.isEmpty ? nil : partial
                    case .unknown:
                        snapshot = nil
                    }
                    if let snapshot {
                        apply(snapshot)
                        update(\.failed, false)
                        ProblemStore.shared.recover(source: "刷新会话列表", origin: .device(peer), through: started)
                        await runSearch()
                        await refreshHarnesses()
                    } else {
                        requestRefresh()
                    }
                }
            }
            let activity = try await client.application(peer, operation: .conversationRead) {
                try $0.conversationActivity(since: 0)
            }
            if !Task.isCancelled {
                apply(activity)
            }
        } catch {
            if readDirectory && !Task.isCancelled { requestRefresh() }
        }
    }

    private func readCompleteList() async {
        let started = Date.now
        await viewWrite?.value
        let revision = viewRevision
        let intent = pendingIntent
        do {
            let snapshot = try await client.application(peer, operation: intent == nil ? .configurationRead : .configurationWrite) {
                if let intent { return try intent.apply(to: $0) }
                return try $0.list()
            }
            guard !Task.isCancelled, revision == viewRevision, viewWrite == nil else { return }
            pendingIntent = nil
            apply(snapshot); update(\.failed, false)
            ProblemStore.shared.recover(source: "刷新会话列表", origin: .device(peer), through: started)
            await readListChange(readDirectory: false)
            await runSearch()
            await refreshHarnesses()
        } catch {
            guard !Task.isCancelled, revision == viewRevision else { return }
            update(\.failed, true)
            ProblemStore.shared.record(error, source: "刷新会话列表", context: context(), origin: .device(peer), listRead: true)
        }
    }
    private var runtimesAtHarnessRead: [RuntimeInstance]?
    private var availabilityAtHarnessRead: [String: RuntimeExecutionAvailability]?
    private func refreshHarnesses() async {
        let currentRuntimes = runtimes
        let currentAvailability = runtimeAvailability
        if harnesses != nil, runtimesAtHarnessRead == currentRuntimes,
           availabilityAtHarnessRead == currentAvailability { return }
        let started = Date.now
        do {
            let result = try await client.harnessCatalog(peer)
            guard !Task.isCancelled else { return }
            harnesses = result
            runtimesAtHarnessRead = currentRuntimes
            availabilityAtHarnessRead = currentAvailability
            ProblemStore.shared.recover(source: "读取代理与运行环境", origin: .device(peer), through: started)
        } catch {
            guard !Task.isCancelled else { return }
            report(error, "读取代理与运行环境")
        }
    }
    /// Publishing an unchanged list resets open context menus and redraws every row.
    func apply(_ snapshot: ConfigurationSnapshot) {
        listPublication &+= 1
        receivedPreferences = snapshot.conversationBrowserPreferences
        receivedArchive = snapshot.showsArchived
        // Accepted pages contain the host's entire current window.
        update(\.conversations, snapshot.conversations); update(\.groups, snapshot.conversationGroups)
        update(\.runtimes, snapshot.runtimeInstances); update(\.projects, snapshot.conversationProjects)
        runtimeAvailability = snapshot.runtimeAvailability
        let checkedAt = Date.now
        let origin = AppProblem.Origin.device(peer)
        let previousHistory = historyFailures
        let nextHistory = snapshot.historyFailures
        let nextHealth = snapshot.harnessExecutableHealth ?? [:]
        update(\.historyFailures, nextHistory)
        update(\.listFailures, snapshot.listFailures)
        for issue in previousHistory where !nextHistory.contains(where: {
            $0.runtimeId == issue.runtimeId && $0.stage == issue.stage && $0.conversationId == issue.conversationId
        }) {
            ProblemStore.shared.recover(source: historySource(issue), origin: origin, through: checkedAt, context: historyContext(issue))
        }
        let enabled = snapshot.runtimeInstances.filter(\.enabled).map(\.id)
        for runtime in enabled {
            let location = L10n.text("{0}（{1}）", context(), runtimeName(runtime))
            if let health = nextHealth[runtime], let failure = executableHealthFailure(health: health),
               case .unavailable(_, _, _, _, let copy) = health {
                ProblemStore.shared.record(failure, userFacing: copy, source: "检查代理入口", context: location, origin: origin, listRead: true)
            }
        }
        for runtime in executableHealth.keys {
            if enabled.contains(runtime), case .unavailable? = nextHealth[runtime] { continue }
            let location = L10n.text("{0}（{1}）", context(), runtimeName(runtime))
            ProblemStore.shared.recover(source: "检查代理入口", origin: origin, through: checkedAt, context: location)
        }
        // The core publishes the index failure before later read stages.
        for issue in nextHistory {
            ProblemStore.shared.record(issue.failure, userFacing: issue.userFacing, source: historySource(issue),
                                       context: historyContext(issue), origin: origin, listRead: true)
        }
        update(\.executableHealth, nextHealth)
        runtimeTypes = snapshot.runtimeTypes
        update(\.workingDirectoryProjects, snapshot.workingDirectoryProjects)
        if preferences == nil {
            update(\.preferences, snapshot.conversationBrowserPreferences)
        }
        update(\.loaded, true)
    }
    private func update<Value: Equatable>(_ path: ReferenceWritableKeyPath<ConversationBrowserModel, Value>, _ value: Value) {
        if self[keyPath: path] != value { self[keyPath: path] = value }
    }
    // The core titles each read stage, so the title also keeps the stages' records apart.
    private func historySource(_ issue: HistoryFailure) -> String {
        // A catalog key, localized where shown: a localized label would go stale and split one failure across languages.
        issue.userFacing.flatMap { $0.title.args.isEmpty ? $0.title.template : nil } ?? "读取会话历史"
    }
    private func historyContext(_ issue: HistoryFailure) -> String {
        ([context(), runtimeName(issue.runtimeId)] + [issue.conversationId].compactMap { $0 }).joined(separator: L10n.text("，"))
    }

    func problem(_ runtime: String) -> HarnessExecutableHealth.UnavailableDetails? {
        let health: HarnessExecutableHealth?
        if case .unavailable? = executableHealth[runtime] { health = executableHealth[runtime] }
        else { health = historyFailures.lazy.filter { $0.runtimeId == runtime }.compactMap(\.health).first }
        guard case .unavailable(let reason, let actions, let message, _, _)? = health else { return nil }
        return .init(reason: reason, actions: actions, message: message)
    }

    func runSearch() async {
        guard searching, !isPreview, !Task.isCancelled, viewWrite == nil else { return }
        searchRequest &+= 1
        let request = searchRequest
        let requested = query, revision = viewRevision
        let previous = searchResults
        update(\.search, .pending(previous))
        do {
            let result = try await client.application(peer, operation: .conversationRead) { try $0.searchConversations(text: requested) }
            guard !Task.isCancelled, request == searchRequest, revision == viewRevision else { return }
            receivedSearchRevision = revision
            searchRowsRevision &+= 1
            update(\.search, .results(result))
        } catch {
            guard !Task.isCancelled, request == searchRequest, revision == viewRevision else { return }
            update(\.search, .failed(previous))
            report(error, "搜索会话")
        }
    }
    func pageError(_ group: ConversationGroupKey) -> String? {
        pageErrors[group] ?? listFailures.first { $0.group == group }
            .map { L10n.diagnostic($0.diagnostic.failure.message) }
    }

    func loadMore(_ group: ConversationGroupKey) {
        guard !isPreview, viewWrite == nil, !loadingGroups.contains(group) else { return }
        let revision = viewRevision, publication = listPublication
        loadingGroups.insert(group); pageErrors[group] = nil
        Task {
            defer { loadingGroups.remove(group) }
            do {
                let page = try await client.application(peer, operation: .conversationRead) { try $0.loadMoreConversations(group: group) }
                guard revision == viewRevision, publication == listPublication else { return }
                apply(page)
                await runSearch()
            } catch {
                guard revision == viewRevision else { return }
                pageErrors[group] = L10n.text("无法加载更多会话")
                report(error, "加载会话")
            }
        }
    }

    func manage(_ rows: [ListedConversation], source: String,
                _ body: @escaping (VeluneApplication) throws -> ConversationManagementFeedback, done: (() -> Void)? = nil) {
        guard !isPreview, !rows.isEmpty else { return }
        let ids = Set(rows.map(\.conversation.id))
        let conversation = rows.count == 1 ? rows.first?.conversation : nil
        let target = conversation.map { ConversationTarget($0, peer: peer) }
        let origin = target.map(AppProblem.Origin.conversation) ?? .device(peer)
        let location = [context(), target?.title].compactMap { $0 }.joined(separator: L10n.text("，"))
        let started = Date.now
        let revision = viewRevision
        beginWrites(ids)
        let retry = { [weak self] in
            guard let self else { return }
            self.manage(rows, source: source, body, done: done)
        }
        Task {
            var writeFailure: String?
            defer {
                finishWrites(ids)
                if let writeFailure { failWrites(ids, detail: writeFailure, retry: retry) }
            }
            do {
                let result = try await client.application(peer, operation: .conversationWrite, body)
                var issues = result.issues
                switch result.listing {
                case .refreshed(let snapshot):
                    if revision == viewRevision && viewWrite == nil { apply(snapshot) }
                    else { requestRefresh() }
                case .failed(let failure): issues.append(L10n.text("{0}：{1}", L10n.text("刷新会话列表"), failure.managementDetail))
                case .notAttempted: break
                }
                if !result.complete { writeFailure = issues.first ?? L10n.text("操作结果尚未确认") }
                if issues.isEmpty {
                    ProblemStore.shared.recover(source: source, origin: origin, through: started, context: location)
                } else {
                    ProblemStore.shared.record(issues.joined(separator: "\n"), source: source, context: location, origin: origin)
                }
                await runSearch()
                if result.complete { done?() }
            } catch {
                writeFailure = mobileError(error)
                report(error, source, conversation: conversation)
                if case .Diagnostic(_, _, _, _, _, .stale, _)? = error as? BindingError { await refresh() }
            }
        }
    }

    func report(_ error: Error, _ source: String, conversation: ConversationSummary? = nil) {
        let target = conversation.map { ConversationTarget($0, peer: peer) }
        ProblemStore.shared.record(error, source: source, context: [context(), target?.title].compactMap { $0 }.joined(separator: L10n.text("，")),
                                   origin: target.map(AppProblem.Origin.conversation) ?? .device(peer))
    }
}
