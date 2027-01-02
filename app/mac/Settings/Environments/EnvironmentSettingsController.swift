import AppKit
import Combine
import VeluneBindings

@MainActor
final class EnvironmentSettingsController: NSViewController {
    enum CrossWorkspaceCatalog {
        case loading
        case available(WorkspaceCatalog)
        case failed(String)

        var value: WorkspaceCatalog? {
            if case .available(let value) = self { return value }
            return nil
        }

        var unavailableReason: String? {
            switch self {
            case .loading: L10n.text("正在读取跨环境工作区目录…")
            case .available: nil
            case .failed: L10n.text("跨环境工作区目录读取失败，请重试。")
            }
        }
    }

    let store: DeviceStore
    weak var catalog: CatalogSettingsController?
    let table = ToolTable(label: L10n.text("运行环境"), sidebar: true)
    private let detail = NSView()
    private var detailScroll: NSScrollView?
    private weak var addButton: NSButton?
    private var removeButton: NSButton?
    private var subscriptions = Set<AnyCancellable>()
    private var detailTask: Task<Void, Never>?
    private var catalogTask: Task<Void, Never>?
    private var pollTask: Task<Void, Never>?
    private var pendingReload = false
    private var displayedIDs: [String] = []
    private var displayedEpoch: UInt64?
    private(set) var expectingSelection = false
    private(set) var selectedID: String?
    var configuration: Result<AgentRuntimeView, Error>?
    private var configurationAuthBasis: EnvironmentAuth?
    var crossCatalog = CrossWorkspaceCatalog.loading
    #if VELUNE_DEV_CHECKS
    var presentForCheck: ((NSViewController) -> Void)?
    #endif
    var pendingIDs = Set<String>()
    var errors: [String: String] = [:]
    enum DetailSection: Hashable {
        case workspace(String)
        case connection
    }
    var expanded = Set<DetailSection>()
    // A reconnect invalidates the store's catalog before this page receives the new epoch.
    // Follow only an inventory already displayed for the current selection.
    var followsWorkspaceInventory = false
    var workspaceStatus: EnvironmentWorkspaceStatus?
    var selected: AgentRuntimeSummary? { store.executionEnvironments.first { $0.id == selectedID } }

    init(store: DeviceStore, initialSelection: String? = nil) {
        self.store = store
        self.selectedID = initialSelection
        super.init(nibName: nil, bundle: nil)
    }

    required init?(coder: NSCoder) { nil }

    override func loadView() {
        let add = environmentButton("", id: "agent-runtime-add") { [weak self] in
            guard let self else { return }
            if let catalog, let addButton {
                catalog.directory.chooseNode(from: addButton) { [weak self] node in self?.addEnvironment(on: node.store) }
            } else { addEnvironment(on: store) }
        }
        addButton = add
        add.setAccessibilityLabel(L10n.text("添加运行环境"))
        add.toolTip = L10n.text("添加运行环境")
        let remove = environmentButton("", id: "agent-runtime-remove") { [weak self] in
            if let self, let selected { confirmDeletion(selected) }
        }
        remove.setAccessibilityLabel(L10n.text("删除所选运行环境"))
        remove.toolTip = L10n.text("删除所选运行环境")
        removeButton = remove

        table.setAccessibilityIdentifier("agent-runtime-list")
        table.allowsEmptySelection = false
        table.returnActivates = true
        table.selectionChanged = { [weak self] in
            guard let self, let id = table.selection.first else { return }
            if let catalog, let group = catalog.directory.groups.first(where: { $0.id == id }) {
                catalog.choose(group)
            } else if catalog == nil { select(id) }
            schedulePollIfNeeded()
        }
        table.activate = { [weak self] id in
            guard let self, let runtime = selected, (catalog?.group?.id ?? runtime.id) == id,
                  !pendingIDs.contains(runtime.id), !runtime.builtIn || EnvironmentHealth.supportsGovernance(runtime.capabilities) else { return }
            openConfiguration(runtime, governance: runtime.builtIn)
        }
        table.contextMenu = { [weak self] id in
            guard let self else { return nil }
            guard let catalog else { return menu(for: id) }
            guard let group = catalog.directory.groups.first(where: { $0.id == id }) else { return nil }
            if let path = group.paths.first(where: { $0.key == catalog.key }) { return menu(for: path.key.runtime) }
            let choices = NSMenu.workspace()
            for path in group.paths {
                choices.command(group.pathTitle(path)) { [weak catalog] in catalog?.choose(path.key) }
            }
            return choices
        }
        view = SettingsCatalogLayout(sidebar: SettingsInspector.sidebar(table, add: add, remove: remove), detail: detail)

    }

    private func addEnvironment(on target: DeviceStore) {
        target.start()
        let setup = EnvironmentSetupController(store: target) { [weak self] runtime in
            guard let self else { return }
            if target === store { select(runtime.id, expecting: true) }
            catalog?.choose(.init(peer: target.peerID, runtime: runtime.id))
        }
        openSheet(setup, title: L10n.text("添加运行环境"))
    }

    override func viewDidLoad() {
        super.viewDidLoad()
        for publisher in [
            store.$executionCatalog.map { _ in () }.eraseToAnyPublisher(),
            store.$pendingOperations.map { _ in () }.eraseToAnyPublisher(),
            store.$lastConnectedEpoch.map { _ in () }.eraseToAnyPublisher(),
            crossCatalogFeedback.$phase.map { _ in () }.eraseToAnyPublisher(),
            store.runtimeWorkspaces.$catalogs.map { _ in () }.eraseToAnyPublisher(),
            store.runtimeWorkspaces.$mutatingRuntimeIDs.map { _ in () }.eraseToAnyPublisher(),
        ] {
            publisher.dropFirst().sink { [weak self] in self?.scheduleReload() }.store(in: &subscriptions)
        }
        AppearancePreferences.shared.$values.map(\.uiScale).removeDuplicates().dropFirst()
            .receive(on: DispatchQueue.main).sink { [weak self] _ in
                guard let self else { return }
                table.useSettingsTypography()
                reload()
            }.store(in: &subscriptions)
        reload()
    }

    private func scheduleReload() {
        guard !pendingReload else { return }
        pendingReload = true
        DispatchQueue.main.async { [weak self] in
            guard let self else { return }
            pendingReload = false
            reload()
        }
    }

    private func reload() {
        let ids = store.executionEnvironments.map(\.id)
        let connectionChanged = catalogTask == nil || displayedEpoch != store.lastConnectedEpoch
        if displayedIDs != ids || connectionChanged || catalogTask == nil {
            displayedIDs = ids
            displayedEpoch = store.lastConnectedEpoch
            readCrossCatalog()
        }
        if !expectingSelection && !ids.contains(where: { $0 == selectedID }) {
            select(ids.first)
        } else if let runtime = selected, expectingSelection || connectionChanged || configurationAuthBasis != runtime.auth {
            expectingSelection = false
            readConfiguration()
        }
        updateSelection()
        renderDetail()
        schedulePollIfNeeded()
    }

    func select(_ id: String?, expecting: Bool = false) {
        guard selectedID != id else { return }
        selectedID = id
        expectingSelection = expecting && selected == nil
        detailScroll = nil
        expanded.removeAll()
        followsWorkspaceInventory = false
        workspaceStatus = nil
        pollTask?.cancel()
        pollTask = nil
        readConfiguration()
        updateSelection()
        renderDetail()
    }

    func updateSelection() {
        let rows = store.executionEnvironments.map { runtime in
            let state = runtime.health?.lifecycleState
            let stopped = state == .stopped || state == .hibernated
            let healthIssue = runtime.health.flatMap {
                let checks = EnvironmentHealth.checks($0, kind: runtime.kind)
                return checks.firstIssue ?? checks.pendingConnection
            }
            let issue = errors[runtime.id] ?? healthIssue ?? (runtime.auth == .missing ? L10n.text("需要凭据") : nil)
            let status = !runtime.enabled ? L10n.text("已停用") : stopped ? state?.runtimeTitle : issue.map { _ in L10n.text("需要处理") }
            let help = !runtime.enabled ? L10n.text("此运行环境已停用。") : issue
            return ToolTable.Row(id: runtime.id, title: runtime.localizedName, detail: runtime.kind.runtimeTitle,
                                 trailing: status, muted: stopped || !runtime.enabled, help: help)
        }
        if let catalog {
            let entries = catalog.directory.groups.map { group -> ToolTable.Row in
                let path = group.paths.first { $0.key == catalog.key } ?? group.primary
                let local = path.key.peer == store.peerID ? rows.first { $0.id == path.key.runtime } : nil
                return ToolTable.Row(id: group.id, title: catalog.directory.title(group),
                    detail: group.subtitle, trailing: path.issue == nil ? local?.trailing : L10n.text("需要处理"),
                    muted: local?.muted ?? false, help: path.issue ?? local?.help ?? path.title)
            }
            table.apply(entries, selection: catalog.group.map { [$0.id] } ?? [])
        } else {
            table.apply(rows, selection: selectedID.map { [$0] } ?? [])
        }
        if let removeButton {
            let reason: String?
            if let selected {
                reason = selected.builtIn ? L10n.text("内建运行环境无法删除。") : pendingIDs.contains(selected.id) ? L10n.text("正在处理此运行环境。") : nil
            } else { reason = L10n.text("请先选择运行环境。") }
            ToolUI.availability(removeButton, blocked: reason, help: L10n.text("删除所选运行环境"))
        }
    }

    private func menu(for id: String?) -> NSMenu? {
        guard let runtime = store.executionEnvironments.first(where: { $0.id == id }) else { return nil }
        let menu = NSMenu.workspace()
        let enabled = !pendingIDs.contains(runtime.id)
        menu.command(runtime.enabled ? L10n.text("停用") : L10n.text("启用"), enabled: enabled && !runtime.builtIn) { [weak self] in
            self?.setEnabled(runtime, !runtime.enabled)
        }
        if !runtime.builtIn {
            menu.command(L10n.text("编辑连接…"), enabled: enabled) { [weak self] in
                self?.select(runtime.id)
                self?.openConfiguration(runtime, governance: false)
            }
        }
        if EnvironmentHealth.supportsGovernance(runtime.capabilities) {
            menu.command(L10n.text("环境配置…"), enabled: enabled) { [weak self] in
                self?.select(runtime.id)
                self?.openConfiguration(runtime, governance: true)
            }
        }
        if !runtime.builtIn {
            menu.command(L10n.text("删除…"), enabled: enabled) { [weak self] in self?.confirmDeletion(runtime) }
        }
        return menu
    }

    func references(to runtime: AgentRuntimeSummary) -> [AgentHarnessSummary] {
        store.agentSummaries.filter {
            if case .bound(let id, _) = $0.runtimeBinding { return id == runtime.id }
            return false
        }
    }

    func readConfiguration() {
        detailTask?.cancel()
        configuration = nil
        configurationAuthBasis = selected?.auth
        guard let runtime = selected else { return }
        if runtime.kind != .local && runtime.kind != .cohubRuntime {
            store.runtimeWorkspaces.list(runtimeId: runtime.id, force: followsWorkspaceInventory)
            followsWorkspaceInventory = true
        }
        guard !runtime.builtIn || EnvironmentHealth.supportsGovernance(runtime.capabilities) else { return }
        detailTask = Task { [weak self] in
            guard let self else { return }
            let problemWork = await ProblemWork.beginAsync(transport: store.transport)
            do {
                let result = try await store.readAgentRuntimeConfiguration(id: runtime.id)
                guard !Task.isCancelled else { return }
                configuration = .success(result)
            } catch {
                guard !Task.isCancelled else { return }
                store.recordProblem(error, source: "readAgentRuntime", presentWindow: false, work: problemWork)
                configuration = .failure(error)
            }
            renderDetail()
        }
    }

    let crossCatalogFeedback = ReloadFeedback()
    var probeFeedbackByRuntime: [String: ReloadFeedback] = [:]

    func readCrossCatalog(manual: Bool = false) {
        if manual {
            guard crossCatalogFeedback.phase != .reading else { return }
            crossCatalogFeedback.begin()
        }
        catalogTask?.cancel()
        if crossCatalog.value == nil && !manual { crossCatalog = .loading }
        catalogTask = Task { [weak self] in
            guard let self else { return }
            let problemWork = await ProblemWork.beginAsync(transport: store.transport)
            do {
                let catalog = try await store.listWorkspaces()
                guard !Task.isCancelled else { return }
                crossCatalog = .available(catalog)
                crossCatalogFeedback.finish(succeeded: true)
            } catch {
                guard !Task.isCancelled else { return }
                crossCatalogFeedback.finish(succeeded: false)
                crossCatalog = .failed(store.recordProblem(error, source: "listWorkspaces", presentWindow: false, work: problemWork)?.localizedDetail
                                       ?? L10n.diagnostic(error.localizedDescription))
            }
            renderDetail()
        }
    }

    private func schedulePollIfNeeded() {
        guard pollTask == nil, let runtime = selected, runtime.health?.lifecycleState == .starting else { return }
        pollTask = Task { [weak self] in
            repeat {
                try? await Task.sleep(for: .seconds(3))
                guard !Task.isCancelled, let self, let runtime = selected,
                      runtime.health?.lifecycleState == .starting else { break }
                if !store.isUpdatingAgents && !pendingIDs.contains(runtime.id) { probe(runtime, polling: true) }
            } while !Task.isCancelled
            if !Task.isCancelled { self?.pollTask = nil }
        }
    }

    func renderDetail() {
        guard isViewLoaded else { return }
        let form = SettingsFormView(style: .inspector)
        if let runtime = selected { addDetails(runtime, to: form) }
        else if let error = store.runtimeCatalogError { form.warning(error) }
        else {
            form.section(L10n.text("暂无运行环境"))
            form.note(L10n.text("点按 ＋ 添加运行环境。"))
        }
        let previousOrigin = detailScroll?.documentVisibleRect.origin
        let current = detail.window?.firstResponder as? NSButton
        let focusID = current?.isDescendant(of: detail) == true ? current?.accessibilityIdentifier() : nil
        let scroll = SettingsInspector.scroll(form)
        ToolUI.replace(detail, with: scroll)
        detailScroll = scroll
        if let previousOrigin {
            detail.layoutSubtreeIfNeeded()
            scroll.contentView.scroll(to: scroll.contentView.constrainBoundsRect(NSRect(origin: previousOrigin, size: scroll.contentView.bounds.size)).origin)
            scroll.reflectScrolledClipView(scroll.contentView)
        }
        if let focusID, let window = detail.window {
            func target(in view: NSView) -> NSButton? {
                if let button = view as? NSButton, button.accessibilityIdentifier() == focusID { return button }
                for child in view.subviews {
                    if let button = target(in: child) { return button }
                }
                return nil
            }
            if let button = target(in: form), button.acceptsFirstResponder { window.makeFirstResponder(button) }
        }
    }

    func openSheet(_ content: NSViewController, title: String, onDismiss: (() -> Void)? = nil) {
        #if VELUNE_DEV_CHECKS
        if let presentForCheck {
            (content as? EnvironmentSheetController)?.onDismiss = onDismiss
            presentForCheck(content)
            return
        }
        #endif
        if let controller = content as? EnvironmentSheetController {
            controller.onDismiss = { [weak self, weak controller] in
                if let controller { self?.dismiss(controller) }
                onDismiss?()
            }
        }
        SettingsControls.sheet(self, content, title: title)
    }
}
