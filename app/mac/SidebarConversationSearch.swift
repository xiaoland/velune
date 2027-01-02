import Combine
import Foundation
import VeluneBindings

extension SearchCoverage {
    var isPartial: Bool {
        if case .partial = self { return true }
        return false
    }

    var hasPendingHistory: Bool {
        if case .partial(_, _, let pending) = self { return !pending.isEmpty }
        return false
    }
}

@MainActor
final class SidebarConversationSearch: ObservableObject {
    let device: DeviceStore
    private let queue = DispatchQueue(label: "local.velune.sidebar-search", qos: .userInitiated)
    private var seenListRevision: Int
    private var seenRows: Set<String>
    private var scopedTransport: Transport?
    private var scope: ConversationBrowserPreferences?
    private var archived = false
    private var request = 0
    private var scopeRevision = 0
    private var listRequest = 0
    private(set) var windowRows: [Conversation] = []
    private(set) var windowRowsRevision = 0
    private(set) var searchRowsRevision = 0
    private(set) var currentList = false
    private(set) var currentSearch = false
    #if VELUNE_DEV_CHECKS
    var holdListReply: (@Sendable (ConversationBrowserPreferences) -> Void)?
    #endif

    init(device: DeviceStore) {
        self.device = device
        seenListRevision = device.listRevision
        seenRows = Set(device.conversations.map(\.id))
    }

    deinit {
        if let scopedTransport { queue.async { _ = try? scopedTransport.close() } }
    }

    typealias Rows = (conversations: [Conversation], groups: [ConversationGroup])

    struct SearchRead {
        var results: Rows?
        var failure: String?
        var coverage: SearchCoverage?
        var failures: [ConversationListFailure] = []
        var isLoading = false
    }

    @Published private(set) var searchText = ""
    @Published private(set) var searchRead = SearchRead()
    @Published private(set) var scopedList = SearchRead()
    @Published private(set) var loadingGroups: Set<ConversationGroupKey> = []
    @Published private(set) var pageErrors: [ConversationGroupKey: String] = [:]

    func update(preferences: ConversationBrowserPreferences?, archived: Bool = false, query: String) {
        let archiveChanged = self.archived != archived
        let scopeChanged = scope != preferences || archiveChanged
        self.archived = archived
        let queryChanged = searchText != query
        let sourceChanged = seenListRevision != device.listRevision
        seenListRevision = device.listRevision
        guard scopeChanged || queryChanged || sourceChanged else { return }
        if sourceChanged {
            // Every read mark, archive or background refresh lands here. Keep the loaded rows and pages
            // until the new read replaces them; only rows this update took away leave at once.
            let rows = Set(device.conversations.map(\.id))
            let gone = seenRows.subtracting(rows)
            seenRows = rows
            if windowRows.contains(where: { gone.contains($0.id) }) {
                windowRows.removeAll { gone.contains($0.id) }
                windowRowsRevision += 1
            }
        }
        if scopeChanged {
            currentList = false
            currentSearch = false
            scopeRevision += 1
            scope = preferences
            if archiveChanged { scopedList = SearchRead() }
            scopedList.failure = nil
            pageErrors = [:]
            loadingGroups = []
            if preferences == nil, let transport = scopedTransport {
                scopedTransport = nil
                queue.async { _ = try? transport.close() }
            }
        }
        searchText = query
        if queryChanged || archiveChanged {
            currentSearch = false
            searchRead = SearchRead()
        }
        read(updateList: preferences != nil && (scopeChanged || sourceChanged))
    }

    func retrySearch() {
        guard !searchRead.isLoading else { return }
        read(updateList: scope != nil && scopedList.results == nil, retryConnection: true)
    }

    func retryList() {
        guard !scopedList.isLoading else { return }
        read(updateList: true, retryConnection: true)
    }

    func loadMore(_ key: ConversationGroupKey) {
        guard !loadingGroups.contains(key) else { return }
        read(updateList: true, page: key)
    }

    func close() {
        update(preferences: nil, query: "")
    }

    private func read(updateList: Bool, page: ConversationGroupKey? = nil, retryConnection: Bool = false, followPending: Bool = true) {
        request += 1
        if updateList { listRequest += 1 }
        let listID = listRequest, sourceRevision = seenListRevision
        let id = request, revision = scopeRevision, query = searchText, scope = scope, archived = archived
        guard updateList || !query.isEmpty, !device.isPreview, !device.isShuttingDown else { return }
        guard let source = device.transport else {
            if updateList { scopedList.failure = L10n.text("暂时无法连接此设备。") }
            if !query.isEmpty { searchRead.failure = L10n.text("暂时无法连接此设备。") }
            return
        }
        let openingList = scope != nil && scopedTransport == nil
        if openingList {
            scopedTransport = source.clientView("sidebar-status:\(UUID().uuidString)")
        }
        let transport = scopedTransport ?? source
        if let page { loadingGroups.insert(page) }
        if updateList { scopedList.isLoading = true }
        if !query.isEmpty { searchRead.isLoading = true }
        let owner = try? transport.telemetryResult.get()
        let queuedAt = ProcessInfo.processInfo.systemUptime
        let reader = followPending ? queue : DispatchQueue.global(qos: .userInitiated)
        #if VELUNE_DEV_CHECKS
        let holdReply = holdListReply
        #endif
        reader.async { [weak self] in
            ProblemWork.run(transport: transport) {
                owner?.recordQueueWait(ProcessInfo.processInfo.systemUptime - queuedAt)
                if retryConnection { source.retryOpen(); transport.retryOpen() }
                var actualList = false
                let listing = Result { () -> ConfigurationSnapshot? in
                    if let page { return try transport.loadMoreConversations(group: page) }
                    if updateList, let scope {
                        let snapshot = try transport.setConversationBrowserPreferences(scope)
                        if snapshot.showsArchived != archived { actualList = true; return try transport.showArchivedConversations(archived) }
                        if retryConnection || openingList { actualList = true; return try transport.list() }
                        return snapshot
                    }
                    return nil
                }
                let search = listing.flatMap { _ in
                    Result { query.isEmpty ? nil : try transport.searchConversations(query) }
                }
                #if VELUNE_DEV_CHECKS
                if updateList, let scope { holdReply?(scope) }
                #endif
                ProblemWork.complete {
                    guard let self else { return }
                    if actualList {
                        switch listing {
                        case .success(let snapshot?):
                            self.device.problemLog.reconcileListProblems(snapshot)
                            self.device.clearActivityProblem("configuration-list")
                        case .failure(let error): self.device.recordProblem(error, source: L10n.text("无法更新会话列表"), activityKey: "configuration-list")
                        default: break
                        }
                    }
                    if let page, self.scopeRevision == revision { self.loadingGroups.remove(page) }
                    if self.scopeRevision == revision, listID == self.listRequest, updateList {
                        self.scopedList.isLoading = false
                        switch listing {
                        case .success(let listing?):
                            guard sourceRevision == self.device.listRevision else { return }
                            let rows = listing.conversations.map(BindingMapping.listed)
                            self.windowRows = rows
                            self.windowRowsRevision += 1
                            self.currentList = true
                            self.scopedList = SearchRead(results: (rows, listing.conversationGroups), failures: listing.listFailures)
                            if let page { self.pageErrors[page] = nil }
                        case .failure(let error):
                            if let page { self.pageErrors[page] = error.localizedDescription }
                            else { self.scopedList.failure = error.localizedDescription }
                        default: break
                        }
                    }
                    guard id == self.request, sourceRevision == self.device.listRevision, !query.isEmpty else { return }
                    switch search {
                    case .success(let found?):
                        self.currentSearch = true
                        self.searchRowsRevision += 1
                        self.searchRead = SearchRead(results: (found.conversations.map(BindingMapping.listed), found.groups), coverage: found.coverage)
                        if followPending && found.coverage.hasPendingHistory {
                            self.read(updateList: false, followPending: false)
                        }
                    case .failure(let error):
                        let detail = AppProblem.failure(error, source: L10n.text("搜索会话")).localizedDetail
                        self.searchRead = SearchRead(results: self.searchRead.results, failure: detail)
                        self.device.recordProblem(error, source: L10n.text("搜索会话"))
                    default: break
                    }
            }
        }
        }
    }
}
