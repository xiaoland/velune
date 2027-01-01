import AppKit
import Combine
import VeluneBindings

/// Keep one sidebar while changing the node that owns the editor. A late edit
/// completion stays with the editor and transport that initiated it.
@MainActor final class AgentSettingsController: NSViewController, NSSearchFieldDelegate {
    private enum Target {
        case node(String?)
        case agent(NetworkAgentID, ExecutableField?, Bool)
        var peer: String? {
            switch self {
            case .node(let peer): peer
            case .agent(let agent, _, _): agent.peer
            }
        }
    }

    private typealias Row = AgentDetailController.Row
    let directory: NetworkEnvironments
    lazy var resources = directory.resources(includeNative: false)
    var revealEnvironment: ((EnvironmentPath.Key) -> Void)?
    var didChoose: ((String?) -> Void)?
    private let table = ToolTable(label: L10n.text("代理"), sidebar: true)
    private let search = NSSearchField()
    private let pane = NSView()
    private var observation: ToolObservation?
    private var sources: [NetworkNode] = []
    private var appearance: AnyCancellable?
    private var rows: [Row] = []
    private var pending: Target?
    private var filter: EnvironmentPath.Key?
    private var choices: [NetworkEnvironment] = []
    private(set) var detail: AgentDetailController?
    private lazy var environments = ToolPicker([], selected: -1) { [weak self] index in
        guard let self else { return }
        filter = index > 0 ? choices[index - 1].primary.key : nil
        pending = nil
        refresh()
    }
    private lazy var add = SettingsControls.button("") { [weak self] in self?.create() }
    private lazy var remove = SettingsControls.button("") { [weak self] in
        guard let detail = self?.detail, let instance = detail.selected else { return }
        detail.confirmDeletion(instance)
    }
    private lazy var importButton = SettingsControls.button(L10n.text("导入…")) { [weak self] in self?.importAgents() }
    var selection: NetworkAgentID? { selected?.agent.key }
    private var selected: Row? { rows.indices.contains(table.selectedRow) ? rows[table.selectedRow] : nil }

    init(directory: NetworkEnvironments) {
        self.directory = directory
        super.init(nibName: nil, bundle: nil)
    }

    convenience init(store: DeviceStore) {
        self.init(directory: NetworkEnvironments(local: store, hub: nil))
    }

    @available(*, unavailable)
    required init?(coder: NSCoder) { fatalError("init(coder:) has not been implemented") }

    override func loadView() {
        table.setAccessibilityIdentifier("settings-agent-list")
        table.returnActivates = true
        table.allowsEmptySelection = false
        table.selectionChanged = { [weak self] in
            guard let self, let row = selected else { return }
            pending = nil
            present(row)
            didChoose?(row.agent.key.peer)
        }
        table.activate = { [weak self] id in
            guard let self, let row = selectRow(id) else { return }
            detail?.edit(row.instance)
        }
        table.contextMenu = { [weak self] id in
            guard let self, let id, let row = selectRow(id) else { return nil }
            return detail?.menu(for: row.instance)
        }
        search.delegate = self
        search.placeholderString = L10n.text("搜索代理")
        search.setAccessibilityLabel(L10n.text("搜索代理"))
        search.setAccessibilityIdentifier("agent-search")
        SettingsInspector.picker(environments, alignment: .left)
        environments.setAccessibilityLabel(L10n.text("筛选环境"))
        environments.setAccessibilityIdentifier("agent-environment-filter")
        environments.setContentCompressionResistancePriority(.defaultLow, for: .horizontal)
        let header = ToolUI.column([search, environments], spacing: 4)
        for field in [search, environments] as [NSView] { ToolUI.width(field, in: header) }
        let container = NSView()
        ToolUI.pin(header, in: container, inset: 10)
        add.setAccessibilityLabel(L10n.text("添加代理…"))
        remove.setAccessibilityLabel(L10n.text("删除代理…"))
        let sidebar = SettingsInspector.sidebar(table, add: add, remove: remove, trailing: importButton)
        sidebar.addCatalogSelector(container)
        view = SettingsCatalogLayout(sidebar: sidebar, detail: pane)
        appearance = AppearancePreferences.shared.$values.map(\.uiScale).removeDuplicates().dropFirst()
            .receive(on: DispatchQueue.main).sink { [weak self] _ in
                guard let self else { return }
                table.useSettingsTypography()
                detail?.showDetail(selected)
            }
        refresh()
    }

    private func selectRow(_ id: String) -> Row? {
        guard let row = rows.first(where: { $0.agent.key.rowID == id }) else { return nil }
        if selection != row.agent.key {
            table.apply(rows.map(\.entry), selection: [id])
            pending = nil
            present(row)
            didChoose?(row.agent.key.peer)
        }
        return row
    }

    func controlTextDidChange(_ notification: Notification) {
        pending = nil
        refresh()
    }

    func select(peer: String?) {
        // A device navigation update can arrive before the just-imported
        // agent appears in its catalog. Keep the more specific destination.
        if case .agent(let key, _, _) = pending, key.peer == peer { return }
        guard selection == nil || selection?.peer != peer else { return }
        open(.node(peer))
    }

    func reveal(_ key: NetworkAgentID, field: ExecutableField? = nil, signIn: Bool = false) {
        open(.agent(key, field, signIn))
    }

    private func open(_ target: Target) {
        pending = target
        search.stringValue = ""
        filter = nil
        directory.store(for: target.peer)?.start()
        if isViewLoaded { refresh() }
    }

    func showExecutableStatus(_ id: String, field: ExecutableField?, signIn: Bool = false) {
        reveal(NetworkAgentID(peer: directory.nodes.first?.store.peerID, id: id), field: field, signIn: signIn)
    }

    func refresh(selecting id: String? = nil) {
        if let id {
            let peer = detail?.store.peerID ?? directory.nodes.first?.store.peerID
            reveal(.init(peer: peer, id: id))
            return
        }
        guard isViewLoaded else { return }
        if sources != directory.nodes {
            sources = directory.nodes
            let watch = ToolObservation { [weak self] in self?.refresh() }
            watch.watch(directory)
            for node in sources { watch.watch(node.store) }
            observation = watch
        }

        let oldSelection = selection
        choices = directory.groups.filter { $0.primary.runtime != nil }
        let selectedGroup = filter.flatMap { directory.group(for: $0) }
        if selectedGroup == nil { filter = nil }
        let index = choices.firstIndex { $0.id == selectedGroup?.id }.map { $0 + 1 } ?? 0
        environments.replace([L10n.text("全部环境")] + choices.map(directory.title), selected: index)
        environments.isHidden = choices.count < 2 && filter == nil
        let query = search.stringValue.trimmingCharacters(in: .whitespacesAndNewlines)
        let all = directory.collectAgents()
        rows = all.compactMap { agent in
            guard selectedGroup == nil || agent.path.flatMap(directory.group)?.id == selectedGroup?.id,
                  query.isEmpty || agent.searchText.localizedStandardContains(query),
                  let store = directory.store(for: agent.key.peer) else { return nil }
            let instance = agent.instance
            let descriptor = store.runtimeTypes.first { $0.id == instance.typeId }
            return Row(agent: agent, type: descriptor?.name ?? instance.typeId.description,
                health: store.executableHealth[instance.id] ?? store.historyFailures.lazy
                    .filter { $0.runtimeId == instance.id }.compactMap(\.health).first,
                binding: store.agentSummaries.first { $0.id == instance.id }?.runtimeBinding, descriptor: descriptor)
        }
        let requested = pending
        let target: Row?
        switch requested {
        case .node(let peer):
            target = rows.first { $0.agent.key.peer == peer } ?? rows.first
            if target?.agent.key.peer == peer || directory.store(for: peer)?.hasExecutionCatalog == true { pending = nil }
        case .agent(let key, _, _):
            target = rows.first { $0.agent.key == key }
            if target != nil { pending = nil }
        case nil:
            target = rows.first { $0.agent.key == oldSelection } ?? rows.first
        }
        table.apply(rows.map(\.entry), selection: target.map { [$0.agent.key.rowID] } ?? [])
        if requested != nil && table.selectedRow >= 0 { table.scrollRowToVisible(table.selectedRow) }
        present(target)
        if case .agent(let key, let field, let signIn) = requested, target != nil, field != nil || signIn {
            detail?.showExecutableStatus(key.id, field: field, signIn: signIn)
        }
        let failed = sources.filter { $0.store.runtimeCatalogError != nil }
        let notice = failed.isEmpty ? nil : ReadFailureView(title: L10n.text("无法读取设备配置"),
            detail: failed.map(\.name).joined(separator: L10n.text("、"))) { [weak directory] in directory?.refresh() }
        (view as? SettingsCatalogLayout)?.setNotice(notice)
    }

    private func present(_ row: Row?) {
        let store = row.flatMap { directory.store(for: $0.agent.key.peer) }
        if store !== detail?.store {
            detail?.removeFromParent()
            detail = nil
        }
        let busy = store?.isUpdatingAgents == true
        ToolUI.availability(remove, blocked: row == nil ? L10n.text("请选择要删除的代理。") :
            busy ? L10n.text("正在更新代理配置。") : nil, help: L10n.text("删除代理"))
        let paths = creationPaths
        let ready = paths.contains { unavailable($0, importing: false) == nil }
        let reason = paths.first.flatMap { unavailable($0, importing: false) } ?? L10n.text("正在读取设备配置…")
        ToolUI.availability(add, blocked: ready ? nil : reason, help: L10n.text("添加代理"))
        let canImport = directory.groups.lazy.flatMap(\.paths).contains { self.unavailable($0, importing: true) == nil }
        ToolUI.availability(importButton, blocked: canImport ? nil : L10n.text("连接执行设备后可以导入代理。"))
        guard let row, let store else {
            let text: String
            if let pending {
                let target = directory.store(for: pending.peer)
                let loading = target?.hasExecutionCatalog == false && target?.runtimeCatalogError == nil
                text = loading ? L10n.text("正在读取设备配置…") : L10n.text("代理不可用")
            } else {
                text = filter != nil || !search.stringValue.isEmpty ? L10n.text("没有匹配的代理") : L10n.text("暂无代理")
            }
            let empty = NSView()
            ToolUI.center(SettingsControls.label(text, secondary: true), in: empty)
            ToolUI.replace(pane, with: empty)
            return
        }
        if detail == nil {
            store.start()
            let content = AgentDetailController(store: store)
            content.browser = self
            addChild(content)
            ToolUI.replace(pane, with: content.view)
            detail = content
        }
        detail?.show(row)
    }

    private var creationPaths: [EnvironmentPath] {
        filter.flatMap { directory.group(for: $0) }?.paths ?? directory.groups.flatMap(\.paths)
    }

    private func unavailable(_ path: EnvironmentPath, importing: Bool) -> String? {
        guard let store = directory.store(for: path.key.peer) else { return L10n.text("代理不可用") }
        if let error = store.runtimeCatalogError { return error }
        if store.isUpdatingAgents { return L10n.text("正在更新代理配置。") }
        if importing {
            guard !store.isPreview, let runtime = path.runtime,
                  runtime.capabilities.processExecution || runtime.kind == .cohubRuntime else {
                return L10n.text("连接执行设备后可以导入代理。")
            }
        } else if path.runtime?.kind == .cohubRuntime {
            return L10n.text("代理由 Cohub 管理，导入后可在 Velune 中使用。")
        }
        return path.runtime != nil || store.isPreview ? nil : L10n.text("正在读取设备配置…")
    }

    private func importAgents() {
        let options = directory.groups.flatMap { group in
            group.paths.compactMap { path -> HarnessImportController.Source? in
                guard unavailable(path, importing: true) == nil, let runtime = path.runtime,
                      let store = directory.store(for: path.key.peer) else { return nil }
                let title: String
                if group.paths.count > 1 {
                    title = L10n.text("{0}（经由 {1}）", directory.title(group), group.routeLabel(path))
                } else if runtime.kind == .local {
                    title = runtime.agentLocation(on: store, nodeName: path.node)
                } else if path.key.peer != nil {
                    title = L10n.text("{0}（经由 {1}）", directory.title(group), path.node)
                } else {
                    title = directory.title(group)
                }
                return .init(store: store, runtime: runtime, title: title)
            }
        }
        guard !options.isEmpty else { return }
        let initial = selected?.agent.path ?? filter ?? directory.preferred
        let wizard = HarnessImportController(sources: options, initial: initial)
        wizard.didFinish = { [weak self] peer, imported in
            guard let first = imported.first else { return }
            self?.reveal(.init(peer: peer, id: first.id))
            self?.didChoose?(peer)
        }
        SettingsControls.sheet(self, wizard, title: L10n.text("导入代理"))
    }

    private func create() {
        let sender = add
        let paths = creationPaths
        if paths.count == 1, let path = paths.first {
            create(on: path)
            return
        }
        let menu = NSMenu.workspace()
        for path in paths {
            let title = directory.group(for: path.key).map { group in
                group.name == path.node && path.runtime?.kind == .local ? group.name :
                    L10n.text("{0}（经由 {1}）", group.name, group.pathTitle(path))
            } ?? path.title
            let reason = unavailable(path, importing: false)
            menu.command(title, enabled: reason == nil, help: reason) { [weak self] in
                self?.create(on: path)
            }
        }
        menu.popUp(positioning: nil, at: NSPoint(x: 0, y: sender.bounds.maxY + 4), in: sender)
    }

    func create(on path: EnvironmentPath) {
        guard let store = directory.store(for: path.key.peer), unavailable(path, importing: false) == nil else { return }
        store.start()
        let select: (RuntimeInstance) -> Void = { [weak self] instance in
            self?.reveal(.init(peer: path.key.peer, id: instance.id))
            self?.didChoose?(path.key.peer)
        }
        let editor = RuntimeEditorController(store: store, instance: nil, startingEnvironmentID: path.key.runtime,
                                             page: .setup, onSaved: select)
        SettingsControls.sheet(self, editor, title: L10n.text("添加代理"))
    }
}
