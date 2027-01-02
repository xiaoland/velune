import Combine
import Foundation
import AppKit
import VeluneBindings

@MainActor
final class DeviceDirectory: ObservableObject {
    @Published fileprivate(set) var preferences: ConversationBrowserPreferences?
    fileprivate var savedBrowserPreferences: ConversationBrowserPreferences?
    fileprivate var browserPreferencesGeneration: UInt64 = 0
    fileprivate var browserPreferencesSaving = 0
    @Published fileprivate(set) var limits = ConversationBrowserLimits(page: 20, total: 200)
    @Published fileprivate(set) var conversations: [Conversation] = [] {
        didSet { conversationRevision += 1 }
    }
    private(set) var conversationRevision = 0
    @Published fileprivate(set) var groups: [ConversationGroup] = []
    @Published fileprivate(set) var problem: AppProblem?
    var readError: String? { problem?.localizedDetail }
    @Published fileprivate(set) var loading: Set<ConversationGroupKey> = []
    @Published fileprivate(set) var groupErrors: [ConversationGroupKey: String] = [:]
    @Published fileprivate(set) var projects: [ConversationProject] = []
    fileprivate(set) var projectNames = ConversationBrowser.ProjectNames()
    @Published fileprivate(set) var workingDirectoryProjects: [String: [WorkingDirectoryProject]] = [:]
    @Published fileprivate(set) var showsArchived = false
    struct ConversationManagement: Identifiable, Sendable {
        let id: UUID
        let source: String
        let conversations: Set<String>
        let deleting: Bool
        let gate = ConversationManagementGate()
        var running = false
    }
    @Published fileprivate(set) var management: [ConversationManagement] = []
    let managedConversations = PassthroughSubject<Set<String>, Never>()
    @Published fileprivate(set) var remembered: [String: Conversation] = [:]
    @Published fileprivate(set) var deletedIDs: Set<String> = []
    fileprivate var reads = DisplayedReadReceipts()
    var isLoading: Bool { browserPreferencesSaving > 0 || !loading.isEmpty }

    func recordFailure(_ failure: AppProblem?) { problem = failure }

    func accept(_ data: ConfigurationSnapshot) {
        problem = nil
        let rows = data.conversations.map(BindingMapping.listed)
        for row in rows where remembered[row.id] != nil { remembered[row.id] = row }
        savedBrowserPreferences = data.conversationBrowserPreferences
        if browserPreferencesSaving == 0 {
            if preferences != savedBrowserPreferences { preferences = savedBrowserPreferences }
            conversations = rows
            groups = data.conversationGroups
            if projects != data.conversationProjects {
                projectNames = .init(data.conversationProjects)
                projects = data.conversationProjects
            }
        }
        limits = data.conversationBrowserLimits
        workingDirectoryProjects = data.workingDirectoryProjects
        showsArchived = data.showsArchived
    }

    func seedPreview(_ rows: [Conversation]) {
        preferences = ConversationBrowser().preferences
        conversations = rows
        groups = [ConversationGroup(key: .all, name: nil, total: UInt32(rows.count), loaded: UInt32(rows.count), latestActivityUnixMs: rows.first?.updatedAtUnixMs, collapsed: false)]
    }

    func renamePreview(_ id: String, title: String) {
        if let index = conversations.firstIndex(where: { $0.id == id }) { conversations[index].title = title }
    }

    func removePreview(_ ids: Set<String>) {
        conversations.removeAll { ids.contains($0.id) }
    }
}

extension DeviceStore {
    func noteForkCompleted() { refreshConversations() }
    func rememberConversationTitle(_ conversation: Conversation) {
        if let index = directory.conversations.firstIndex(where: { $0.id == conversation.id }), directory.conversations[index].title != conversation.title {
            directory.conversations[index].title = conversation.title
        }
        if directory.remembered[conversation.id] != nil { directory.remembered[conversation.id]?.title = conversation.title }
    }
    func rememberOrganization(_ targets: [Conversation], _ change: ConversationOrganizationChange) {
        for var target in targets {
            switch change {
            case .archive: target.archived = true; target.pinned = false; target.group = nil
            case .unarchive: target.archived = false
            default: continue
            }
            directory.remembered[target.id] = target
        }
    }

    func manageConversations<T: Sendable>(source: String, ids: Set<String>, deleting: Bool = false,
                                         operation: @escaping () throws -> T, completedIDs: ((T) -> Set<String>)? = nil,
                                         apply: @escaping (T) -> Void) {
        guard !isShuttingDown else { return }
        let request = DeviceDirectory.ConversationManagement(id: UUID(), source: source, conversations: ids, deleting: deleting)
        directory.management.append(request)
        performOnQueue { [weak self] in
            guard request.gate.begin() else { return }
            ProblemWork.complete {
                guard let self, let index = self.directory.management.firstIndex(where: { $0.id == request.id }) else { return }
                self.directory.management[index].running = true
            }
            let result = Result { try operation() }
            ProblemWork.complete {
                guard let self else { return }
                self.directory.management.removeAll { $0.id == request.id }
                switch result {
                case .success(let value):
                    apply(value)
                    let completed = completedIDs?(value) ?? ids
                    if !completed.isEmpty { self.directory.managedConversations.send(completed) }
                case .failure(let error): self.recordProblem(error, source: source); self.refreshConversations()
                }
            }
        }
    }

    func manageConversationsAsync<T: Sendable>(source: String, ids: Set<String>, deleting: Bool = false,
                                               operation: @escaping () async throws -> T,
                                               completedIDs: ((T) -> Set<String>)? = nil,
                                               apply: @escaping (T) -> Void) {
        guard !isShuttingDown else { return }
        let request = DeviceDirectory.ConversationManagement(id: UUID(), source: source, conversations: ids, deleting: deleting)
        directory.management.append(request)
        Task {
            guard request.gate.begin() else { return }
            await MainActor.run {
                guard let index = directory.management.firstIndex(where: { $0.id == request.id }) else { return }
                directory.management[index].running = true
            }
            let work = await ProblemWork.beginAsync(transport: transport)
            let result: Result<T, Error>
            do {
                result = .success(try await operation())
            } catch {
                result = .failure(error)
            }
            ProblemWork.$current.withValue(work) {
                directory.management.removeAll { $0.id == request.id }
                switch result {
                case .success(let value):
                    apply(value)
                    let completed = completedIDs?(value) ?? ids
                    if !completed.isEmpty { directory.managedConversations.send(completed) }
                case .failure(let error):
                    recordProblem(error, source: source)
                    refreshConversations()
                }
            }
        }
    }

    @discardableResult func cancelConversationManagement(_ id: UUID) -> Bool {
        guard let index = directory.management.firstIndex(where: { $0.id == id }) else { return false }
        guard directory.management[index].gate.cancel() else {
            directory.management[index].running = true
            return false
        }
        directory.management.remove(at: index)
        return true
    }
    func setConversationBrowserPreferences(_ preferences: ConversationBrowserPreferences) {
        guard preferences != directory.preferences, !isShuttingDown else { return }
        if isPreview { directory.preferences = preferences; return }
        guard let transport else { recordProblem(L10n.text("本地核心未配置")); return }
        directory.browserPreferencesGeneration &+= 1
        let revision = directory.browserPreferencesGeneration
        directory.preferences = preferences
        directory.browserPreferencesSaving += 1
        performListRead { [weak self] in
            let result = Result { try transport.setConversationBrowserPreferences(preferences) }
            ProblemWork.complete {
                guard let self else { return }
                self.directory.browserPreferencesSaving -= 1
                let latest = revision == self.directory.browserPreferencesGeneration
                switch result {
                case .success(let data):
                    self.directory.savedBrowserPreferences = data.conversationBrowserPreferences
                    guard latest else { return }
                    self.directory.preferences = data.conversationBrowserPreferences
                    self.applyList(data)
                case .failure(let failure):
                    self.recordProblem(failure)
                    guard latest else { return }
                    self.directory.preferences = self.directory.savedBrowserPreferences
                    self.refreshConversations()
                }
            }
        }
    }
    func setConversationBrowserLimits(_ limits: ConversationBrowserLimits,
                                      completion: @escaping (Result<ConversationBrowserLimits, Error>) -> Void) {
        guard limits.page > 0, limits.total > 0 else {
            completion(.failure(TransportError.rejected(L10n.text("会话加载数量须为正整数"))))
            return
        }
        if isPreview {
            directory.limits = limits
            completion(.success(limits))
            return
        }
        guard !isShuttingDown, let transport else {
            completion(.failure(TransportError.rejected(L10n.text("暂时无法连接设备。"))))
            return
        }
        performListRead { [weak self] in
            let result = Result { try transport.setConversationBrowserLimits(limits) }
            let snapshot = result.map { _ in Result { try transport.list() } }
            ProblemWork.complete {
                if case .success(let saved) = result { self?.directory.limits = saved }
                if case .success(let read) = snapshot {
                    switch read {
                    case .success(let data):
                        self?.problemLog.reconcileListProblems(data)
                        self?.clearActivityProblem("configuration-list")
                        self?.applyList(data)
                    case .failure(let error): self?.recordProblem(error, source: L10n.text("加载会话"), activityKey: "configuration-list")
                    }
                }
                completion(result)
            }
        }
    }

    func browse(_ operation: @escaping () throws -> ConfigurationSnapshot, source: String,
                actualList: Bool = false, finished: ((Result<ConfigurationSnapshot, Error>) -> Void)? = nil) {
        guard !isPreview, !isShuttingDown else { return }
        performListRead { [weak self] in
            let result = Result { try operation() }
            ProblemWork.complete {
                defer { finished?(result) }
                guard let self, !self.isShuttingDown else { return }
                switch result {
                case .success(let data):
                    if actualList { self.problemLog.reconcileListProblems(data); self.clearActivityProblem("configuration-list") }
                    self.applyList(data)
                case .failure(let failure): self.recordProblem(failure, source: source, activityKey: actualList ? "configuration-list" : nil)
                }
            }
        }
    }
    func loadMoreConversations(in group: ConversationGroupKey) {
        guard !isPreview, !isShuttingDown else { return }
        guard let transport else { directory.groupErrors[group] = L10n.text("暂时无法连接设备。"); return }
        guard directory.loading.insert(group).inserted else { return }
        let preferences = directory.preferences
        browse({
            if var expanded = preferences, expanded.collapsed.contains(group) {
                expanded.collapsed.removeAll { $0 == group }
                _ = try transport.setConversationBrowserPreferences(expanded)
            }
            return try transport.loadMoreConversations(group: group)
        }, source: L10n.text("加载会话"), finished: { [weak self] result in
            guard let self else { return }
            self.directory.loading.remove(group)
            switch result {
            case .success(let data):
                self.directory.groupErrors[group] = data.listFailures.first { $0.group == group }
                    .map { L10n.diagnostic($0.diagnostic.failure.message) }
            case .failure(let error): self.directory.groupErrors[group] = error.localizedDescription
            }
        })
    }
    func setShowsArchived(_ archived: Bool) {
        guard let transport, archived != directory.showsArchived else { return }
        directory.showsArchived = archived
        browse({ try transport.showArchivedConversations(archived) }, source: L10n.text("切换已归档会话"), actualList: true)
    }
    func noteListedRead(_ id: String) { directory.reads.forget(id) }

    func markRead(_ reference: ConversationReference, visit: ConversationVisit, listedActivity: Int64? = nil,
                  refocused: Bool = false) {
        guard !isPreview, !isShuttingDown, let transport,
              directory.reads.begin(reference, visit: visit, listedActivity: listedActivity, refocused: refocused) else { return }
        performOnQueue { [weak self] in
            let result = Result {
                let receipt = try transport.organizeConversations([reference], .noteDisplayed(viewingMs: visit.milliseconds))
                if let error = receipt.items.first?.status.managementError { throw error }
                return receipt.listing
            }
            ProblemWork.complete {
                guard let self else { return }
                let problemKey = "mark-read:" + reference.conversationId
                switch result {
                case .success(let listing):
                    self.directory.reads.finish(reference, retryable: false)
                    self.clearActivityProblem(problemKey)
                    if let snapshot = listing.managementSnapshot { self.applyList(snapshot) }
                    if listing.managementProblem != nil { self.refreshConversations() }
                case .failure(let error):
                    let failure = AppProblem.failure(error, source: L10n.text("标为已读"))
                    let retryable = reference.nativeReadState == nil || (failure.code != "read_state_conflict" && failure.code != "runtime_operation_indeterminate")
                    self.directory.reads.finish(reference, retryable: retryable)
                    if failure.code != "displayed_activity_conflict" {
                        self.recordProblem(error, source: L10n.text("标为已读"), activityKey: problemKey)
                    }
                    if failure.code == "runtime_operation_indeterminate" { self.refreshConversations() }
                }
                var foreground = ConversationWindowModel.readForegroundStore
                #if VELUNE_DEV_CHECKS
                if foreground == nil, self.focusedConversation?.readForegroundForCheck == true {
                    foreground = self.focusedConversation
                }
                #endif
                if foreground?.device === self { foreground?.noteSeen() }
            }
        }
    }
    func noteRenamed(_ id: String, title: String) {
        conversationRenamed.send((id, title))
    }
    func noteDeleted(_ ids: Set<String>) {
        directory.deletedIDs.formUnion(ids)
        for id in ids {
            directory.remembered[id] = nil
            directory.reads.forget(id)
        }
        forgetComposerChoices(for: ids)
    }
    func resolveAgentURI(_ uri: String, completion: @escaping (Result<AgentUriResolution, Error>) -> Void) {
        guard let transport, !isShuttingDown else { completion(.failure(NSError(domain: "Velune", code: 1, userInfo: [NSLocalizedDescriptionKey: L10n.text("核心尚未就绪")]))); return }
        performOnQueue {
            let result = Result { try transport.resolveAgentURI(uri) }
            ProblemWork.complete { completion(result) }
        }
    }
}
