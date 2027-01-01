import Combine
import Foundation
import VeluneBindings

enum LibrarySelection: Hashable {
    case resource(String)
    case newResource(RuntimeResourceKind)
    case native(runtimeID: String, path: String)
}

extension ResourceSyncState {
    var isEnabled: Bool {
        switch self {
        case .notEnabled, .unsupported: false
        default: true
        }
    }
    var needsAttention: Bool {
        switch self {
        case .drifted, .missing: true
        default: false
        }
    }
    var title: String {
        switch self {
        case .notEnabled: L10n.text("未启用")
        case .unsupported(let reason): L10n.diagnostic(reason)
        case .synced: L10n.text("已同步")
        case .pending: L10n.text("待同步")
        case .drifted: L10n.text("原生内容已被修改")
        case .missing: L10n.text("原生内容已被删除")
        }
    }
}

@MainActor final class ResourceLibraryModel: ObservableObject {
    private static var libraries: [String?: ResourceLibraryModel] = [:]

    static func shared(for store: DeviceStore) -> ResourceLibraryModel {
        let model = libraries[store.peerID] ?? ResourceLibraryModel(transport: store.transport)
        libraries[store.peerID] = model
        if model.transport !== store.transport {
            // Pairing the same device again creates a new connection. Keep its drafts.
            model.transport = store.transport
            model.editor = nil
            model.reloadGeneration += 1
            model.queuedRead = nil
            model.loadedCatalog = nil
            model.statuses = nil
            model.isRefreshing = false
            model.readFailure = nil
            model.failure = nil
        }
        return model
    }

    static var unsaved: [(peer: String?, names: [String])] {
        libraries.compactMap { peer, library in
            let names = library.unsavedNames
            return names.isEmpty ? nil : (peer, names)
        }
    }

    @Published private var loadedCatalog: ResourceCatalog?
    @Published private var statuses: ResourceCatalog?
    var catalog: ResourceCatalog { loadedCatalog ?? statuses ?? ResourceCatalog() }
    var hasStatuses: Bool { isLoaded || statuses != nil }
    var isLoaded: Bool { loadedCatalog != nil }
    @Published private var pendingOperations = 0
    var isWorking: Bool { pendingOperations > 0 }
    @Published private(set) var isRefreshing = false
    @Published private(set) var readFailure: String?
    @Published var failure: String?
    @Published var invalidJSON: [LibrarySelection: String] = [:] {
        didSet { notifyQuitEditsChanged() }
    }
    @Published var drafts: [LibrarySelection: TemplateDraft] = [:] {
        didSet { notifyQuitEditsChanged() }
    }
    @Published private(set) var saved: [LibrarySelection: TemplateDraft] = [:] {
        didSet { notifyQuitEditsChanged() }
    }
    private var transport: Transport?
    private var editor: Transport?
    private var editVersions: [LibrarySelection: String] = [:]
    private let queue = DispatchQueue(label: "local.velune.resource-library", qos: .userInitiated)
    private enum ReadScope { case statuses, inventory }
    private var queuedRead: ReadScope?
    private var reloadGeneration = 0

    init(transport: Transport?) { self.transport = transport }

    /// A rule opened from this catalog must write against the revision that supplied it.
    func makeRuleEditor() -> ResourceAssemblyModel { ResourceAssemblyModel(transport: editor ?? transport) }

    func run<T: Sendable>(_ work: @escaping @Sendable (Transport) throws -> T, feedback: ReloadFeedback? = nil, done: @escaping (T) -> Void = { _ in }) {
        guard let transport else { failure = L10n.text("本地核心未配置"); return }
        let application = editor ?? transport
        feedback?.begin()
        pendingOperations += 1
        failure = nil
        queue.async { [weak self] in
            let result = Result { try work(application) }
            DispatchQueue.main.async {
                guard let self else { return }
                self.pendingOperations -= 1
                guard self.transport === transport else { return }
                feedback?.finish(succeeded: (try? result.get()) != nil)
                switch result {
                case .success(let value): done(value); self.reload()
                case .failure(let error): self.failure = ResourceFailure(error).message; self.reload()
                }
            }
        }
    }

    let reloadFeedback = ReloadFeedback()

    func reload(manual: Bool = false, statusesOnly: Bool = false) {
        if manual && reloadFeedback.phase == .reading { return }
        // A write notification can arrive during a read. Coalesce bursts, but
        // always read once more after the latest notice. The library needs
        // the inventory even if the agent page first requested only statuses.
        let brief = statusesOnly && !isLoaded
        if isRefreshing && !manual {
            if queuedRead != .inventory { queuedRead = brief ? .statuses : .inventory }
            return
        }
        queuedRead = nil
        guard let transport else { readFailure = L10n.text("本地核心未配置。"); return }
        if manual { reloadFeedback.begin() }
        reloadGeneration += 1
        let generation = reloadGeneration
        let editor = transport.resourceEditor()
        isRefreshing = true
        queue.async { [weak self] in
            if manual { transport.retryOpen() }
            let result = Result {
                if brief {
                    return ResourceCatalog(summaries: try editor.listResourceTemplates(),
                                           statuses: try editor.resourceSyncStatus(), rules: try editor.assemblyRules())
                }
                return try ResourceCatalog.read(from: editor)
            }
            DispatchQueue.main.async {
                guard let self, self.reloadGeneration == generation else { return }
                self.isRefreshing = false
                self.reloadFeedback.finish(succeeded: (try? result.get()) != nil)
                switch result {
                case .success(let catalog):
                    self.editor = editor
                    if brief { self.statuses = catalog }
                    else { self.loadedCatalog = catalog; self.statuses = nil }
                    self.readFailure = nil
                case .failure(let error): self.readFailure = ResourceFailure(error).message
                }
                if let next = self.queuedRead { self.reload(statusesOnly: next == .statuses) }
            }
        }
    }

    var unsavedNames: [String] {
        drafts.keys.filter(isDirty).compactMap { drafts[$0]?.name }
            .map { $0.isEmpty ? L10n.text("未命名") : $0 }.sorted()
    }

    private func notifyQuitEditsChanged() {
        if Self.libraries.values.contains(where: { $0 === self }) { AuxiliaryWindows.shared.notifyQuitEditsChanged() }
    }

    func duplicate(_ item: ResourceTemplateSummary, then: @escaping (LibrarySelection) -> Void) {
        let id = item.id
        run({ try $0.readResourceTemplate(id) }, done: { [weak self] template in
            guard let self else { return }
            var copy = TemplateDraft(template)
            copy.id = ""
            copy.name = item.kind == .userInstructions ? L10n.text("{value} 副本", item.name) : item.name + "-copy"
            let selection = LibrarySelection.newResource(item.kind)
            guard !isDirty(selection) else {
                failure = L10n.text("已有未保存的新建草稿，请先保存或还原后再复制。")
                return
            }
            self.drafts[selection] = copy; self.saved[selection] = TemplateDraft(kind: item.kind)
            then(selection)
        })
    }

    func isDirty(_ selection: LibrarySelection) -> Bool {
        invalidJSON[selection] != nil || (drafts[selection] != nil && drafts[selection] != saved[selection])
    }

    func open(_ selection: LibrarySelection) {
        guard drafts[selection] == nil else { return }
        switch selection {
        case .newResource(let kind):
            let draft = TemplateDraft(kind: kind)
            drafts[selection] = draft; saved[selection] = draft
        case .resource(let id):
            editVersions[selection] = catalog.summaries.first { $0.id == id }?.version
            run({ try $0.readResourceTemplate(id) }, done: { [weak self] template in
                let draft = TemplateDraft(template)
                self?.drafts[selection] = draft; self?.saved[selection] = draft
            })
        case .native: break
        }
    }

    /// Clean editors follow changes made from another window or node. Keep a
    /// modified draft pinned to its original version until the user reverts it.
    func refreshOpenResource(_ selection: LibrarySelection) {
        guard !isRefreshing, !isWorking, readFailure == nil, drafts[selection] != nil,
              !isDirty(selection), changedElsewhere(selection),
              case .resource(let id) = selection, catalog.summaries.contains(where: { $0.id == id }) else { return }
        forget(selection)
        open(selection)
    }

    private func changedElsewhere(_ selection: LibrarySelection) -> Bool {
        guard case .resource(let id) = selection, let version = editVersions[selection] else { return false }
        return catalog.summaries.first { $0.id == id }?.version != version
    }

    func revert(_ selection: LibrarySelection) {
        if changedElsewhere(selection) {
            forget(selection)
            open(selection)
        } else {
            drafts[selection] = saved[selection]
            invalidJSON[selection] = nil
            failure = nil
        }
    }

    func forget(_ selection: LibrarySelection) {
        editVersions[selection] = nil
        drafts[selection] = nil
        saved[selection] = nil
        invalidJSON[selection] = nil
    }

    func save(_ selection: LibrarySelection, runtimeName: @escaping (String) -> String, feedback: ReloadFeedback? = nil, then: @escaping (String) -> Void) {
        guard !isWorking, invalidJSON[selection] == nil, let draft = drafts[selection] else { return }
        guard !changedElsewhere(selection) else {
            failure = L10n.text("此资源已在其他位置修改。请先保留草稿内容，再点还原读取最新版本。")
            return
        }
        let template = draft.template
        run({ try $0.saveResourceTemplate(template) }, feedback: feedback, done: { [weak self] result in
            guard let self else { return }
            var stored = draft; stored.id = result.summary.id
            let key = LibrarySelection.resource(result.summary.id)
            var current = self.drafts[selection] ?? draft
            let pendingJSON = self.invalidJSON[selection]
            current.id = result.summary.id
            self.forget(selection)
            self.drafts[key] = current
            self.saved[key] = stored
            self.editVersions[key] = result.summary.version
            self.invalidJSON[key] = pendingJSON
            let failed = result.reports.compactMap { report -> String? in
                report.incompleteDetail.map { L10n.text("{0}：{1}", runtimeName(report.runtimeId), $0) }
            }
            if !failed.isEmpty { self.failure = L10n.text("已保存，但以下代理未能同步：{value}", failed.joined(separator: L10n.text("；"))) }
            then(result.summary.id)
        })
    }
}

@MainActor final class ResourceLibraryNavigator: ObservableObject {
    @Published var kind: RuntimeResourceKind = .userInstructions
    @Published var selection: LibrarySelection?
    @Published var owner: String?

    func select(_ value: LibrarySelection?, on peer: String?) {
        owner = peer
        selection = value
    }
}

extension TemplateApplyReport {
    /// The wording is written once in Rust; parts without arguments may be core diagnostics, which have their own translation patterns.
    var incompleteDetail: String? {
        let parts = templateReportIncomplete(report: self).map { $0.args.isEmpty ? L10n.diagnostic($0.template) : L10n.text($0) }
        return parts.isEmpty ? nil : parts.joined(separator: L10n.text("；"))
    }
}
