import AppKit
import VeluneBindings

@MainActor final class ResourceListController: NSViewController, NSSearchFieldDelegate {
    private let network: NetworkResources
    private let navigator: ResourceLibraryNavigator
    private let table = ToolTable(label: L10n.text("资源"))
    let search = NSSearchField()
    var userSelected: (() -> Void)?
    private let status = ToolUI.label(secondary: true)
    private let failure = NSView()
    private let create = WorkspaceActionButton(symbol: "plus", label: L10n.text("新建资源"))
    private var selections: [String: (LibraryNode, LibrarySelection)] = [:]
    private var kind: RuntimeResourceKind?
    private var retries: [String: ResourceLibraryModel] = [:]

    init(network: NetworkResources, navigator: ResourceLibraryNavigator) {
        self.network = network
        self.navigator = navigator
        super.init(nibName: nil, bundle: nil)
    }

    @available(*, unavailable)
    required init?(coder: NSCoder) { fatalError("init(coder:) has not been implemented") }

    override func loadView() {
        view = NSView()
        search.delegate = self
        search.setAccessibilityIdentifier("library-search")
        search.setContentCompressionResistancePriority(.defaultLow, for: .horizontal)
        create.setAccessibilityIdentifier("library-new")
        create.perform = { [weak self] in
            guard let self else { return }
            search.stringValue = ""
            userSelected?()
            navigator.select(.newResource(navigator.kind), on: nil)
        }
        let tools = ToolUI.row(search, create, spacing: 6)
        tools.edgeInsets = NSEdgeInsets(top: 8, left: 8, bottom: 0, right: 6)
        let scroll = table.scrollHost()
        let stack = ToolUI.column([tools, failure, status, scroll], spacing: 2)
        stack.alignment = .centerX
        status.alignment = .center
        status.widthAnchor.constraint(lessThanOrEqualTo: stack.widthAnchor, constant: -28).isActive = true
        ToolUI.pin(stack, in: view)
        for child in [tools, failure, scroll] { ToolUI.width(child, in: stack) }
        table.setAccessibilityIdentifier("library-resources")
        table.selectionChanged = { [weak self] in
            guard let self, let id = table.selection.first, let (source, selected) = selections[id] else { return }
            userSelected?()
            navigator.select(selected, on: source.peer)
        }
        table.customCell = { [weak self] row in
            guard let library = self?.retries[row.id] else { return nil }
            let title = ToolUI.label(row.title)
            let reason = ToolUI.label(row.detail ?? "", secondary: true, lines: 2)
            reason.cell?.truncatesLastVisibleLine = true
            var labels = [title, reason]
            if let footnote = row.footnote { labels.append(ToolUI.label(footnote, secondary: true)) }
            let text = ToolUI.column(labels, spacing: 1)
            text.toolTip = row.help
            for label in labels {
                label.toolTip = row.help
                ToolUI.width(label, in: text)
            }
            let retry = ToolButton(L10n.text("重试")) { library.reload(manual: true) }
            retry.isEnabled = !library.isRefreshing
            retry.setContentCompressionResistancePriority(.required, for: .horizontal)
            return ToolUI.row(text, retry, spacing: 4)
        }
        table.activate = { [weak self] id in self?.retries[id]?.reload(manual: true) }
        table.returnActivates = true
        table.contextMenu = { [weak self] in self?.menu($0) }
        render()
    }

    func controlTextDidChange(_ notification: Notification) { render() }

    func render() {
        guard isViewLoaded else { return }
        if kind != navigator.kind {
            kind = navigator.kind
            search.placeholderString = L10n.text("搜索")
            let label = navigator.kind == .mcpServers ? L10n.text("搜索 MCP 服务器") : L10n.text("搜索{value}", navigator.kind.templateTitle)
            search.setAccessibilityLabel(label)
        }
        let query = search.stringValue
        func matches(_ text: String) -> Bool { query.isEmpty || text.localizedStandardContains(query) }
        let resources = network.resources.filter {
            $0.item.kind == navigator.kind && (matches($0.item.name) || matches($0.item.displayName) || matches($0.sourceName))
        }
        let sources = network.nodes.flatMap { node in
            node.catalog.sources.filter { $0.kind == navigator.kind }.map { (node, $0) }
        }
        func agentName(_ node: LibraryNode, _ runtimeID: String) -> String {
            let key = NetworkAgentID(peer: node.peer, id: runtimeID)
            return network.directory.agent(key)?.title ?? L10n.text("{0}，{1}", node.catalog.runtimeName(runtimeID), node.name)
        }
        func matchesSource(_ node: LibraryNode, _ source: ResourceSourceObservation) -> Bool {
            matches(agentName(node, source.runtimeId)) || matches(node.name)
        }
        let others = sources.flatMap { node, source in
            source.items.filter { matches($0.path) || matchesSource(node, source) }.map { (node, $0) }
        }
        // An agent with nothing to import is not worth a row here; the import sheet says so when asked.
        let displayedSources = sources.filter { node, source in
            (source.failure != nil && matchesSource(node, source)) || source.items.contains { matches($0.path) || matchesSource(node, source) }
        }
        retries.removeAll(keepingCapacity: true)
        selections.removeAll(keepingCapacity: true)
        var rows: [ToolTable.Row] = []
        if !displayedSources.isEmpty && !resources.isEmpty { rows.append(.init(id: "library", title: L10n.text("资源库"), group: true)) }
        let nameCounts = Dictionary(grouping: resources, by: { $0.item.displayName }).mapValues(\.count)
        for resource in resources {
            let source = resource.owner
            let item = resource.item
            let id = resource.key.rowID
            selections[id] = (source, .resource(item.id))
            let dirty = source.library.isDirty(.resource(item.id))
            let trailing = item.isVeluneMCP ? L10n.text("内置") : dirty ? L10n.text("已修改") : nil
            let info = network.bindings(resource).scopeSummary
            let full = item.isVeluneMCP ? info : L10n.text("{0}，{1}", info, resource.sourceName)
            let showSource = (nameCounts[item.displayName] ?? 0) > 1 || (!query.isEmpty && matches(resource.sourceName))
            let summary = showSource ? full : info
            rows.append(.init(id: id, title: item.displayName, detail: summary, trailing: trailing, help: full))
        }
        let draft = LibrarySelection.newResource(navigator.kind)
        let drafts = network.nodes.filter { $0.library.isDirty(draft) || (navigator.owner == $0.peer && navigator.selection == draft) }
        for source in drafts {
            let id = "draft:" + (source.peer ?? "")
            selections[id] = (source, draft)
            let name = source.library.drafts[draft]?.name ?? ""
            rows.append(.init(id: id, title: name.isEmpty ? L10n.text("未命名") : name, detail: drafts.count > 1 ? source.name : nil, trailing: L10n.text("草稿"), help: source.name))
        }
        if !displayedSources.isEmpty { rows.append(.init(id: "native", title: L10n.text("代理中的其他内容"), group: true)) }
        let shortPaths = Dictionary(grouping: others, by: { TargetPathDisplay.path($0.1.path) })
        for (node, source) in displayedSources {
            let key = NetworkAgentID(peer: node.peer, id: source.runtimeId)
            let name = agentName(node, source.runtimeId)
            for entry in source.items where matches(entry.path) || matchesSource(node, source) {
                let id = "native:" + key.rowID + "\n" + entry.path
                selections[id] = (node, .native(runtimeID: entry.runtimeId, path: entry.path))
                let short = TargetPathDisplay.path(entry.path)
                let unique = shortPaths[short]?.count == 1
                let title = unique && (matches(short) || !matches(entry.path)) ? short : entry.path
                rows.append(.init(id: id, title: title, detail: name, help: name + "\n" + entry.path))
            }
            if let failure = source.failure {
                let id = "source:" + key.rowID
                retries[id] = node.library
                let previous = ResourceReadFailure.lastSuccessCaption(source.lastGood?.observedAtMs)
                rows.append(.init(id: id, title: name, detail: failure.message(lastSuccess: nil), footnote: previous, muted: true,
                                  help: L10n.text("{0}：{1}", name, failure.message(lastSuccess: source.lastGood?.observedAtMs)),
                                  height: previous == nil ? 54 : 72))
            }
        }
        let selected = selections.first { $0.value.0.peer == navigator.owner && $0.value.1 == navigator.selection }
        table.apply(rows, selection: selected.map { [$0.key] } ?? [])
        // A retry button tracks the library’s current read state even when its text is unchanged.
        let retryRows = IndexSet(rows.indices.filter { retries[rows[$0].id] != nil })
        if !retryRows.isEmpty { table.reloadData(forRowIndexes: retryRows, columnIndexes: IndexSet(integer: 0)) }
        let loading = network.nodes.contains { $0.library.isRefreshing && !$0.library.isLoaded }
        let problems = network.nodes.filter { $0.issue != nil }
        status.stringValue = if rows.isEmpty && loading { L10n.text("正在读取资源库…") }
            else if rows.isEmpty && !problems.isEmpty { "" }
            else if rows.isEmpty && query.isEmpty { L10n.text("此分类还没有资源") }
            else if rows.isEmpty { L10n.text("没有匹配项") } else { "" }
        status.isHidden = status.stringValue.isEmpty
        create.setSymbol("plus", label: navigator.kind.creationTitle)
        create.isEnabled = network.node(nil) != nil
        failure.subviews.forEach { $0.removeFromSuperview() }
        if !problems.isEmpty {
            let detail = problems.map { L10n.text("{0}：{1}", $0.name, $0.issue ?? "") }.joined(separator: "\n")
            ToolUI.pin(ReadFailureView(title: L10n.text("无法读取资源库"), detail: detail) { [weak network] in
                network?.refresh(manual: true)
            }, in: failure)
        }
        failure.isHidden = problems.isEmpty
    }

    func revealSelection() {
        if table.selectedRow >= 0 { table.scrollRowToVisible(table.selectedRow) }
    }

    private func menu(_ id: String?) -> NSMenu? {
        guard let id, let (source, selection) = selections[id], case .resource(let resource) = selection,
              let item = source.catalog.summaries.first(where: { $0.id == resource }), !item.isVeluneMCP else { return nil }
        let library = source.library
        let menu = NSMenu.workspace()
        let blocked = library.isWorking ? L10n.text("正在处理资源。") :
            library.isDirty(.newResource(item.kind)) ? L10n.text("请先保存或还原该类别下的新建草稿。") : nil
        menu.command(L10n.text("复制"), enabled: blocked == nil, help: blocked) { [weak library, weak navigator] in
            library?.duplicate(item) { selection in
                guard navigator?.kind == item.kind else { return }
                navigator?.select(selection, on: source.peer)
            }
        }
        if item.origin == nil {
            menu.command(L10n.text("删除…"), enabled: !library.isWorking) { [weak self] in
                guard let self else { return }
                network.confirmDeletion(NetworkResource(owner: source, item: item), in: view.window, navigator: navigator)
            }
        }
        return menu
    }
}
