import Combine
import Foundation
import VeluneBindings

@MainActor final class ArchivedConversationsModel: ObservableObject {
    let source: DeviceStore
    @Published var browser = ConversationBrowser()
    @Published var searchText = ""
    @Published private var presentation: (conversations: [Conversation], groups: [ConversationGroup]) = ([], [])
    var conversations: [Conversation] { presentation.conversations }
    var groups: [ConversationGroup] { presentation.groups }
    @Published private(set) var projects: [ConversationProject] = []
    @Published private(set) var isLoading = false
    @Published private(set) var ready = false
    @Published private(set) var loadingGroups: Set<ConversationGroupKey> = []
    @Published private(set) var loadError: String?
    @Published private(set) var operationError: String?
    let completed = PassthroughSubject<Set<String>, Never>()
    private let reader = DispatchQueue(label: "local.velune.archive", qos: .userInitiated)
    private var transport: Transport?
    private var lifecycle = UUID()
    private var generation = 0
    private var active = false
    private var savedPreferences: ConversationBrowserPreferences?
    private var listing: ConfigurationSnapshot?
    private var loadedRows: [Conversation] = []
    private var searchRows: [Conversation] = []
    private var searchGroups: [ConversationGroup] = []
    private var receivedQuery = ""
    private var watches = Set<AnyCancellable>()
    private(set) lazy var capabilities = ConversationStore(device: source)

    init(source: DeviceStore) {
        self.source = source
        source.directory.managedConversations.sink { [weak self] ids in
            self?.completed.send(ids)
            self?.refresh()
        }.store(in: &watches)
    }

    func runtimeName(_ id: String) -> String { source.runtimeInstances.first { $0.id == id }?.name ?? L10n.text("未知代理") }
    var pendingIDs: Set<String> { source.directory.management.reduce(into: []) { $0.formUnion($1.conversations) } }
    func canDelete(_ value: Conversation) -> Bool { blockedReason([value], deleting: true) == nil }

    func blockedReason(_ values: [Conversation], deleting: Bool) -> String? {
        if values.isEmpty { return L10n.text("请先选择归档会话。") }
        if source.isShuttingDown { return L10n.text("Velune 正在关闭。") }
        let pending = pendingIDs
        if values.contains(where: { pending.contains($0.id) }) { return L10n.text("所选会话仍有待处理操作，请稍后重试。") }
        let action: ConversationMenuAction = deleting ? .delete : .unarchive
        let operations = ConversationMenu.operations(values.map { (capabilities, $0) })
        guard let operation = operations.first(where: { $0.action == action }) else {
            return L10n.text("请选择仍在归档中的会话。")
        }
        return ConversationMenu.help(operation.blocked)
    }

    func start() {
        active = true
        guard transport == nil, !source.isPreview else { return }
        guard let original = source.transport else { loadError = L10n.text("暂时无法连接设备。"); return }
        lifecycle = UUID()
        transport = original.clientView("archived-conversations:\(lifecycle.uuidString)")
        read(reconcile: true) { try $0.showArchivedConversations(true) }
    }

    let reloadFeedback = ReloadFeedback()

    func stop() {
        reloadFeedback.reset()
        active = false
        guard let transport else { return }
        self.transport = nil
        lifecycle = UUID()
        ready = false
        savedPreferences = nil
        isLoading = false
        loadingGroups = []
        // Already accepted management operations still use this view on the device queue.
        source.performOnQueue { _ = try? transport.close() }
    }

    func refresh(manual: Bool = false) {
        guard active, !manual || reloadFeedback.phase != .reading else { return }
        if manual { reloadFeedback.begin() }
        guard transport != nil else {
            start()
            if transport == nil { reloadFeedback.finish(succeeded: false) }
            return
        }
        read(reconcile: true) { [ready] in ready ? try $0.list() : try $0.showArchivedConversations(true) }
    }
    func refreshOnActivation() {
        guard ready || !isLoading else { return }
        refresh()
    }
    func search() {
        guard ready else { return }
        projectLoadedRows()
        if searchText.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty {
            read(reconcile: true) { try $0.list() }
        } else {
            read { _ in nil }
        }
    }
    func setPreferences() {
        let preferences = browser.preferences
        guard ready, preferences != savedPreferences else { return }
        projectLoadedRows()
        read { try $0.setConversationBrowserPreferences(preferences) }
    }
    func loadMore(_ group: ConversationGroupKey) {
        guard ready, loadingGroups.insert(group).inserted else { return }
        read(group: group) { try $0.loadMoreConversations(group: group) }
    }

    private func read(group: ConversationGroupKey? = nil, followPending: Bool = true, reconcile: Bool = false, _ operation: @escaping @Sendable (Transport) throws -> ConfigurationSnapshot?) {
        guard let transport else { return }
        generation += 1
        let request = generation, token = lifecycle, query = searchText.trimmingCharacters(in: .whitespacesAndNewlines)
        isLoading = true
        let owner = try? transport.telemetryResult.get()
        let queuedAt = ProcessInfo.processInfo.systemUptime
        let queue = followPending ? reader : DispatchQueue.global(qos: .userInitiated)
        queue.async { [weak self] in
            owner?.recordQueueWait(ProcessInfo.processInfo.systemUptime - queuedAt)
            ProblemWork.run(transport: transport) {
                let result = Result {
                    let snapshot = try operation(transport)
                    let search = query.isEmpty ? nil : try transport.searchConversations(query)
                    return (snapshot, search)
                }
                ProblemWork.complete {
                    guard let self, token == self.lifecycle else { return }
                    if let group { self.loadingGroups.remove(group) }
                    guard request == self.generation else { return }
                    self.isLoading = false
                    defer {
                        if request == self.generation {
                            self.reloadFeedback.finish(succeeded: self.loadError == nil)
                        }
                    }
                    switch result {
                    case .success(let (snapshot, search)):
                        if let search {
                            self.searchRows = search.conversations.filter { $0.group != nil }.map(BindingMapping.listed)
                            self.searchGroups = search.groups
                            self.receivedQuery = query
                        }
                        if let snapshot {
                            if reconcile { self.source.problemLog.reconcileListProblems(snapshot) }
                            self.apply(snapshot)
                        }
                        else { self.projectLoadedRows() }
                        if search?.coverage.isPartial == true && search?.coverage.hasPendingHistory == false {
                            self.loadError = L10n.text("搜索结果不完整")
                        } else if search == nil && self.listing?.listFailures.isEmpty == false {
                            self.loadError = L10n.text("部分代理的归档会话未能读取，请重试。")
                        } else {
                            self.loadError = nil
                        }
                        if !self.ready {
                            self.ready = true
                            if !self.searchText.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty && query.isEmpty { self.search() }
                        }
                        if followPending && request == self.generation {
                            if search?.coverage.hasPendingHistory == true {
                                self.read(followPending: false) { _ in nil }
                            } else if search == nil && self.listing?.historyPending == true {
                                self.read(followPending: false, reconcile: true) { try $0.list() }
                            }
                        }
                    case .failure(let error): self.loadError = AppProblem.failure(error, source: L10n.text("读取已归档会话")).localizedDetail
                    }
                }
            }
        }
    }

    func apply(_ data: ConfigurationSnapshot) {
        listing = data
        loadedRows = data.conversations.map(BindingMapping.listed)
        projects = data.conversationProjects
        if savedPreferences == nil { browser.restore(data.conversationBrowserPreferences) }
        savedPreferences = data.conversationBrowserPreferences
        projectLoadedRows()
    }

    private func projectLoadedRows() {
        let query = searchText.trimmingCharacters(in: .whitespacesAndNewlines)
        let searching = !query.isEmpty
        let rows = searching ? (query == receivedQuery ? searchRows : []) : loadedRows
        var pages: [ConversationGroup] = []
        if savedPreferences == browser.preferences {
            pages = searching ? (query == receivedQuery ? searchGroups : []) : listing?.conversationGroups ?? []
        }
        let sections = LoadedConversationWindow(rows: rows.map { $0.projectionFacts() }).project(pages: pages,
            preferences: browser.preferences, archived: true, search: searching ? .matched : .none, deviceInScope: true)
        let conversations = sections.flatMap { section in
            section.indices.map { index in
                var row = rows[Int(index)]
                row.group = section.group.key
                return row
            }
        }
        presentation = (conversations, sections.map(\.group))
    }

    func unarchive(_ values: [Conversation]) { manage(values, deleting: false) }
    func delete(_ values: [Conversation]) { manage(values, deleting: true) }
    func dismissOperationError() { operationError = nil }

    private func manage(_ values: [Conversation], deleting: Bool) {
        guard let transport, !values.isEmpty else { return }
        let current = values.compactMap { value in
            conversations.first { $0.id == value.id && $0.runtimeID == value.runtimeID && $0.archived }
        }
        guard current.count == values.count else {
            operationError = L10n.text("请选择仍在归档中的会话。")
            return
        }
        if let reason = blockedReason(current, deleting: deleting) {
            operationError = reason
            return
        }
        let source = source
        operationError = nil
        source.manageConversations(source: deleting ? L10n.text("删除已归档会话") : L10n.text("取消归档"), ids: Set(values.map(\.id)), deleting: deleting,
            operation: {
                var succeeded = Set<String>(), failures: [String] = []
                for value in values {
                    do {
                        if deleting {
                            let receipt = try transport.deleteConversation(runtimeID: value.runtimeID, conversationID: value.id)
                            if receipt.complete { succeeded.insert(value.id) }
                            failures += receipt.managementProblems(title: value.title).map(\.localizedDetail)
                        } else {
                            let receipt = try transport.organizeConversations([ConversationReference(runtimeId: value.runtimeID,
                                conversationId: value.id, nativeReadState: value.nativeReadState)], .unarchive)
                            succeeded.formUnion(receipt.completedConversationIDs)
                            failures += receipt.managementProblems(titles: [value.id: value.title]).map(\.localizedDetail)
                        }
                    } catch { failures.append(L10n.text("{0}：{1}", value.title, AppProblem.failure(error, source: deleting ? L10n.text("删除会话") : L10n.text("取消归档")).localizedDetail)) }
                }
                return ArchiveManagementResult(succeeded: succeeded, failures: failures)
            }, completedIDs: { $0.succeeded }) { [weak self, weak source] result in
                if deleting { source?.noteDeleted(result.succeeded) }
                else { source?.rememberOrganization(values.filter { result.succeeded.contains($0.id) }, .unarchive) }
                if !result.succeeded.isEmpty, let original = source?.transport {
                    source?.browse({ try original.list() }, source: L10n.text("刷新会话列表"), actualList: true)
                }
                self?.operationError = result.failures.isEmpty ? nil : result.failures.joined(separator: "\n")
                if result.succeeded.isEmpty { self?.refresh() }
            }
    }
}

private struct ArchiveManagementResult: Sendable {
    let succeeded: Set<String>
    let failures: [String]
}
