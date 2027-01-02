import AppKit
import VeluneBindings

@MainActor final class ResourceLibraryWindowController: NSViewController, AuxiliaryToolbarSource {
    let network: NetworkResources
    let navigator: ResourceLibraryNavigator
    private var displayedOwner: DeviceStore?
    private var displayedLibrary: ResourceLibraryModel?
    private let categories = ResourceLibraryWindowController.categoryTable()
    private let split = NSSplitViewController()
    private let detailPane = NSView()
    private var detail: NSViewController?
    private var displayed: LibrarySelection?
    private var displayedKind: RuntimeResourceKind?
    private var observation: ToolObservation?
    private var pendingReveal: (agent: NetworkAgentID, resource: LibraryResourceKey?)?
    private lazy var list = ResourceListController(network: network, navigator: navigator)
    private let more = WorkspaceActionButton(symbol: "ellipsis.circle", label: L10n.text("资源库操作"))
    private lazy var git = ToolSidebar.action(L10n.text("Git 仓库…"), icon: .repository,
                                              help: L10n.text("从 Git 仓库导入…"), id: "library-git") { [weak self] in
        self?.importGit()
    }
    private lazy var native: NSButton = ToolSidebar.action(L10n.text("代理配置…"), icon: .configuration,
                                                          help: L10n.text("从代理导入…"), id: "library-native") { [weak self] in
        guard let self else { return }
        importResources(from: native)
    }

    init(directory: NetworkEnvironments, navigator: ResourceLibraryNavigator? = nil,
         library: ResourceLibraryModel? = nil) {
        self.navigator = navigator ?? ResourceLibraryNavigator()
        network = library.map { NetworkResources(directory: directory, localLibrary: $0) }
            ?? directory.resources()
        super.init(nibName: nil, bundle: nil)
    }

    func reveal(_ key: NetworkAgentID, resource: LibraryResourceKey? = nil) {
        _ = view
        list.search.stringValue = ""
        pendingReveal = (key, resource)
        render()
    }

    /// A jump from agent settings is consumed once. It never changes which
    /// resources, sync issues or agents the library displays.
    private func resolveReveal(in resources: [NetworkResource]) -> NetworkAgentID? {
        guard let request = pendingReveal else { return nil }
        let loading = network.nodes.contains { $0.library.isRefreshing && !$0.library.isLoaded }
        guard let agent = network.directory.agent(request.agent) else {
            let store = network.directory.store(for: request.agent.peer)
            let awaitingCatalog = store?.hasExecutionCatalog == false && store?.runtimeCatalogError == nil && store?.isPreview == false
            if !awaitingCatalog { pendingReveal = nil }
            return nil
        }
        let destination: NetworkResource?
        if let key = request.resource {
            destination = resources.first { $0.key == key }
        } else if case .resource(let id) = navigator.selection,
                  let current = resources.first(where: { $0.key == LibraryResourceKey(peer: navigator.owner, id: id) }) {
            destination = current
        } else {
            // On a cold open prefer a resource already used by this particular
            // instance, even when another instance has the same name or id.
            if loading { return nil }
            let linked = resources.filter { network.binding($0, to: agent)?.hasEnabledScope == true }
            let preferred = linked.first { $0.item.kind == navigator.kind }
                ?? linked.first { !$0.item.isVeluneMCP } ?? linked.first
            destination = preferred ?? resources.first { $0.item.kind == navigator.kind } ?? resources.first
        }
        guard let destination else {
            if !loading { pendingReveal = nil }
            return nil
        }
        pendingReveal = nil
        if navigator.kind != destination.item.kind { navigator.kind = destination.item.kind }
        if navigator.owner != destination.owner.peer || navigator.selection != .resource(destination.item.id) {
            navigator.select(.resource(destination.item.id), on: destination.owner.peer)
        }
        return request.agent
    }

    func revealUnsaved(on peer: String?) {
        guard let library = network.node(peer)?.library,
              let selection = library.drafts.keys.first(where: library.isDirty),
              let draft = library.drafts[selection] else { return }
        pendingReveal = nil
        navigator.kind = draft.kind
        navigator.select(selection, on: peer)
    }

    @available(*, unavailable)
    required init?(coder: NSCoder) { fatalError("init(coder:) has not been implemented") }

    private weak var embeddedToolbar: NSStackView?

    var leadingToolbarItems: [NSToolbarItem.Identifier] { [.toggleSidebar] }

    func toolbarControls() -> [AuxiliaryToolToolbar.Control] {
        _ = view
        embeddedToolbar?.isHidden = true
        return [.init("library-actions", L10n.text("资源库操作"), more)]
    }

    @objc(toggleSidebar:) func toggleCategories(_ sender: Any?) {
        split.toggleSidebar(sender)
    }

    override func performTextFinderAction(_ sender: Any?) {
        guard (sender as? NSMenuItem)?.tag == NSTextFinder.Action.showFindInterface.rawValue else {
            super.performTextFinderAction(sender)
            return
        }
        view.window?.makeFirstResponder(list.search)
        list.search.selectText(nil)
    }

    static func categoryTable() -> ToolTable {
        let table = ToolTable(label: L10n.text("资源类别"), sidebar: true)
        table.style = .sourceList
        table.rowSizeStyle = .default
        table.trailingWidthFraction = 0.60
        return table
    }

    static func categoryCount(total: Int, attention: Int) -> String? {
        if attention > 0 { return L10n.text("待处理 {value}", attention) }
        return total == 0 ? nil : String(total)
    }

    private func sidebar() -> NSView {
        let scroll = categories.scrollHost()
        scroll.drawsBackground = false
        let row = categories.rowHeight + categories.intercellSpacing.height
        // Reserve the source list's native top and bottom insets.
        let fit = scroll.heightAnchor.constraint(equalToConstant: row * CGFloat(RuntimeResourceKind.templateKinds.count) + 20)
        fit.priority = .defaultHigh
        fit.isActive = true
        // NSSplitViewItem already supplies the sidebar material and its appearance.
        let column = ToolUI.column([
            ToolSidebar.section(L10n.text("资源"), matching: categories), scroll,
            ToolSidebar.section(L10n.text("来源"), matching: categories, actions: [git, native]), NSView(),
        ], spacing: 0)
        for child in column.arrangedSubviews { ToolUI.width(child, in: column) }
        return column
    }

    override func loadView() {
        view = NSView()
        more.setAccessibilityIdentifier("library-actions")
        more.perform = { [weak self] in
            guard let self else { return }
            ExecutionMenuItem.popup(actionMenu(), from: more)
        }
        let header = ToolUI.row(ToolUI.heading(L10n.text("资源库")), NSView(), more)
        embeddedToolbar = header
        split.splitView.isVertical = true
        split.splitView.dividerStyle = .thin
        let category = NSViewController()
        category.view = sidebar()
        let categoryItem = NSSplitViewItem(sidebarWithViewController: category)
        categoryItem.canCollapse = true
        categoryItem.collapseBehavior = .preferResizingSiblingsWithFixedSplitView
        categoryItem.minimumThickness = 185
        categoryItem.maximumThickness = 205
        categoryItem.preferredThicknessFraction = 0.18
        list.userSelected = { [weak self] in self?.pendingReveal = nil }
        let entries = NSSplitViewItem(viewController: list)
        entries.minimumThickness = 210
        entries.maximumThickness = 320
        entries.preferredThicknessFraction = 0.24
        entries.holdingPriority = .defaultHigh
        let content = NSViewController()
        content.view = detailPane
        let document = NSSplitViewItem(viewController: content)
        document.minimumThickness = 420
        for item in [categoryItem, entries, document] { split.addSplitViewItem(item) }
        addChild(split)
        header.edgeInsets = NSEdgeInsets(top: 8, left: 12, bottom: 8, right: 12)
        let stack = ToolUI.column([header, split.view], spacing: 0)
        ToolUI.pin(stack, in: view)
        ToolUI.width(header, in: stack)
        ToolUI.width(split.view, in: stack)
        categories.selectionChanged = { [weak self] in self?.selectKind() }
        let changes = ToolObservation { [weak self] in self?.render() }
        changes.watch(network)
        changes.watch(navigator)
        observation = changes
        render()
    }

    override func viewWillAppear() {
        super.viewWillAppear()
        network.refresh()
    }

    private func showRules() {
        network.directory.chooseNode(from: more) { [weak self] node in
            guard let self, let source = network.node(node.store.peerID) else { return }
            AssemblyRulesController.show(source: source, in: view.window)
        }
    }

    func actionMenu() -> NSMenu {
        let menu = NSMenu.workspace()
        menu.command(L10n.text("会话资源…")) { [weak self] in self?.showRules() }
        menu.command(L10n.text("刷新资源库")) { [weak self] in self?.network.refresh(manual: true) }
        // Collapsing the sidebar must not hide either source.
        if split.splitViewItems.first?.isCollapsed == true {
            menu.divider()
            menu.command(L10n.text("从 Git 仓库导入…"), enabled: git.isEnabled) { [weak self] in self?.importGit() }
            menu.command(L10n.text("从代理导入…"), enabled: native.isEnabled) { [weak self] in
                guard let self else { return }
                importResources(from: more)
            }
        }
        return menu
    }

    private func importGit() {
        guard let node = network.node(nil) else { return }
        ToolUI.sheet(in: view.window, size: NSSize(width: 700, height: 580)) { [weak self] dismiss in
            GitLibraryController(source: node, dismiss: dismiss) { [weak self] item in
                guard let self else { return }
                network.publish(.init(peer: nil, id: item.id))
                pendingReveal = nil
                navigator.kind = item.kind
                list.search.stringValue = ""
                navigator.select(.resource(item.id), on: nil)
            }
        }
    }

    private func selectKind() {
        guard let index = categories.selection.first.flatMap(Int.init),
              RuntimeResourceKind.templateKinds.indices.contains(index) else { return }
        let kind = RuntimeResourceKind.templateKinds[index]
        guard kind != navigator.kind else { return }
        pendingReveal = nil
        navigator.kind = kind
        navigator.selection = nil
    }

    /// A linked copy or built-in may arrive before the node that owns the
    /// visible entry. Follow that entry when catalogs finish in another order.
    private func reconcileSelection(_ resources: [NetworkResource]) {
        if case .native(let runtimeID, let path) = navigator.selection,
           let node = network.node(navigator.owner), node.library.isLoaded, node.issue == nil,
           !node.library.isRefreshing, !node.library.isWorking,
           !node.catalog.sources.contains(where: { source in
               source.runtimeId == runtimeID && source.kind == navigator.kind && source.items.contains { $0.path == path }
           }) {
            navigator.selection = nil
            return
        }
        guard case .resource(let id) = navigator.selection else { return }
        let key = LibraryResourceKey(peer: navigator.owner, id: id)
        guard !resources.contains(where: { $0.key == key }) else { return }
        let source = network.node(key.peer)
        let library = source?.library ?? (displayedOwner?.peerID == key.peer ? displayedLibrary : nil)
        guard library?.isDirty(.resource(id)) != true else { return }
        let origin = library?.catalog.summaries.first(where: { $0.id == id })?.origin ??
            (source?.node.id ?? key.peer).map { ResourceOrigin(deviceId: $0, templateId: id) }
        if let item = resources.first(where: { resource in
            if id == veluneMCPResourceID { return resource.item.isVeluneMCP }
            return origin != nil && resource.origin == origin
        }) {
            navigator.select(.resource(item.item.id), on: item.owner.peer)
        } else if let source, source.issue == nil, source.library.isLoaded,
                  !source.library.isWorking && !source.library.isRefreshing {
            source.library.forget(.resource(id))
            navigator.selection = nil
        }
    }

    private func render() {
        native.isEnabled = network.nodes.contains { !$0.catalog.runtimes.isEmpty }
        git.isEnabled = network.node(nil) != nil
        let kinds = RuntimeResourceKind.templateKinds
        let resources = network.resources
        reconcileSelection(resources)
        let reveal = resolveReveal(in: resources)
        let rows: [ToolTable.Row] = kinds.enumerated().map { index, kind in
            let items = resources.filter { $0.item.kind == kind }
            let attention = items.filter { resource in
                network.bindings(resource).contains { $0.syncIssue != nil || $0.status.needsAttention || $0.needsUpdate }
            }.count
            let count = Self.categoryCount(total: items.count, attention: attention)
            return .init(id: String(index), title: kind.templateTitle, trailing: count, symbol: kind.templateSymbol)
        }
        categories.apply(rows, selection: kinds.firstIndex(of: navigator.kind).map { [String($0)] } ?? [])
        list.render()
        defer {
            if let reveal {
                list.revealSelection()
                (detail as? ResourceDetailController)?.reveal(reveal)
            }
        }
        guard let source = network.node(navigator.owner) else {
            if let previous = displayedOwner, previous.peerID == navigator.owner, let displayed,
               displayed == navigator.selection, displayedLibrary?.isDirty(displayed) == true { return }
            let empty = NSView()
            ToolUI.center(ToolUI.label(L10n.text("请先连接资源的来源节点。"), secondary: true), in: empty)
            detail?.removeFromParent()
            detail = nil
            displayedOwner = nil
            displayedLibrary = nil
            ToolUI.replace(detailPane, with: empty)
            return
        }
        let store = source.store
        let library = source.library
        let selection = navigator.selection
        guard displayedOwner !== store || displayedLibrary !== library || displayed != selection || detailPane.subviews.isEmpty || (selection == nil && displayedKind != navigator.kind) else { return }
        displayedOwner = store
        displayedLibrary = library
        displayed = selection
        displayedKind = navigator.kind
        detail?.removeFromParent()
        let next: NSViewController
        switch selection {
        case .resource, .newResource:
            guard let selection else { return }
            next = ResourceDetailController(network: network, store: store, library: library, navigator: navigator, selection: selection)
        case .native(let runtimeID, let path):
            next = NativeResourceController(store: store, library: library, navigator: navigator, kind: navigator.kind,
                                            runtimeID: runtimeID, path: path)
        case nil:
            let title = ToolUI.heading(L10n.text("选择一项{value}", navigator.kind.templateTitle))
            let hint = ToolUI.label(L10n.text("按条件随会话加载，或写入代理配置并保持同步。"), secondary: true, lines: 0)
            title.alignment = .center
            hint.alignment = .center
            let start = ToolButton(L10n.text("启动预览")) { [weak self] in self?.showRules() }
            let message = ToolUI.column([title, hint, start], spacing: 10)
            message.alignment = .centerX
            let container = NSView()
            container.addSubview(message)
            message.translatesAutoresizingMaskIntoConstraints = false
            NSLayoutConstraint.activate([
                message.centerXAnchor.constraint(equalTo: container.centerXAnchor),
                message.centerYAnchor.constraint(equalTo: container.centerYAnchor),
                message.widthAnchor.constraint(lessThanOrEqualTo: container.widthAnchor, constant: -24),
                hint.widthAnchor.constraint(lessThanOrEqualTo: message.widthAnchor),
            ])
            next = NSViewController()
            next.view = container
        }
        detail = next
        addChild(next)
        ToolUI.replace(detailPane, with: next.view)
    }

    private func importResources(from anchor: NSView) {
        network.directory.chooseNode(from: anchor) { [weak self] selected in
            guard let self, let node = network.node(selected.store.peerID) else { return }
            ToolUI.sheet(in: view.window, size: NSSize(width: 620, height: 540)) { dismiss in
                ResourceImportController(library: node.library, dismiss: dismiss)
            }
        }
    }
}
