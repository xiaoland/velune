import AppKit
import VeluneBindings

/// Two views of one relationship. In agent settings each row names a resource.
/// In the library each row names the exact agent that will receive the write.
@MainActor final class ResourceTargetsController: NSViewController {
    private let network: NetworkResources
    private let rowsView = NSView()
    private let resource: LibraryResourceKey?
    private let agent: NetworkAgentID?
    private var scopeViews: [NetworkAgentID: NSView] = [:]
    private var highlight: (agent: NetworkAgentID, request: UUID)?
    private var dirty = false
    private var observation: ToolObservation?
    private var previous: [Row]?
    private var previousNotes: [String] = []
    private var editing: NetworkAgentID?
    private(set) var scopePanel: ResourceScopePanel?
    private lazy var scopeButton = ToolButton(L10n.text("启用范围…")) { [weak self] in self?.openScope() }
    var usesScopeSheet: Bool { resource.map { $0.id != veluneMCPResourceID } ?? false }
    private var actionWindow: NSWindow? { scopePanel ?? view.window }

    private struct Row: Equatable {
        let key: LibraryResourceKey
        let agent: NetworkAgentID
        let title: String
        let subtitle: String
        let state: ResourceSyncState?
        let syncIssue: String?
        let blocked: String?
        let version: String
        let copy: ResourceTemplateSummary?
        let rules: [AssemblyRule]
        let scope: String
    }

    init(network: NetworkResources, resource: LibraryResourceKey? = nil, agent: NetworkAgentID? = nil) {
        self.network = network
        self.resource = resource
        self.agent = agent
        super.init(nibName: nil, bundle: nil)
    }

    @available(*, unavailable)
    required init?(coder: NSCoder) { fatalError("init(coder:) has not been implemented") }

    override func loadView() {
        if usesScopeSheet {
            scopeButton.setAccessibilityIdentifier("resource-scope")
            view = scopeButton
        } else {
            // Agent settings and the built-in MCP have no editable resource body.
            view = rowsView
        }
        let changes = ToolObservation { [weak self] in self?.render() }
        changes.watch(network)
        observation = changes
        render()
    }

    func apply(dirty: Bool) {
        self.dirty = dirty
        if isViewLoaded { render() }
    }

    func reveal(_ key: NetworkAgentID) {
        if usesScopeSheet {
            openScope()
            showAgents()
        }
        if let highlight { scopeViews[highlight.agent]?.layer?.backgroundColor = nil }
        let request = UUID()
        highlight = (key, request)
        // Let the form attach to its scroll view. A refresh may replace the row
        // during the highlight, but must never scroll the user back to it.
        DispatchQueue.main.async { [weak self] in
            guard let self, highlight?.request == request, let row = scopeViews[key] else { return }
            row.window?.contentView?.layoutSubtreeIfNeeded()
            mark(row)
            row.scrollToVisible(row.bounds)
        }
        DispatchQueue.main.asyncAfter(deadline: .now() + 2) { [weak self] in
            guard let self, highlight?.request == request else { return }
            scopeViews[key]?.layer?.backgroundColor = nil
            highlight = nil
        }
    }

    private func mark(_ row: NSView) {
        row.wantsLayer = true
        row.layer?.cornerRadius = 6
        row.layer?.backgroundColor = NSColor.controlAccentColor.withAlphaComponent(0.18).cgColor
    }

    private var bindings: [NetworkBinding] {
        if let agent, let instance = network.directory.agent(agent) {
            return network.resources.compactMap { network.binding($0, to: instance) }
        }
        if let resource, let item = network.resources.first(where: { $0.key == resource }) {
            return network.bindings(item)
        }
        return []
    }

    private func render() {
        let all = bindings
        let visible = agent == nil ? all : all.filter { $0.resource.item.isVeluneMCP || $0.syncIssue != nil || $0.status.isEnabled || !$0.scopeRules.isEmpty }
        let available = all.filter { $0.blocked == nil && !$0.status.isEnabled }
        let relevant = network.nodes.filter { node in
            if let agent { return node.peer == agent.peer }
            return true
        }
        var notes = relevant.compactMap { source -> String? in
            // Library-wide read errors already appear beside the resource list.
            let issue = agent != nil ? source.issue : nil
            let failure = agent == nil && resource?.peer == source.peer ? nil : source.library.failure
            guard let message = issue ?? failure else { return nil }
            return L10n.text("{0}：{1}", source.name, message)
        }
        let problems = !notes.isEmpty
        if dirty && resource != nil { notes.append(L10n.text("启用时写入已保存的内容。")) }
        if agent == nil && visible.contains(where: { $0.target.store.hasRunningWork }) {
            notes.append(L10n.text("正在运行的目标将在空闲后同步已保存的内容。"))
        }
        let nameCounts = agent == nil ? [:] : Dictionary(grouping: all, by: { $0.resource.item.displayName }).mapValues(\.count)
        let entries = visible.map { binding in
            let item = binding.resource
            let title = agent == nil ? binding.agent.instance.name : item.item.displayName
            let hint: String
            if agent == nil { hint = binding.agent.route }
            else if nameCounts[title, default: 0] > 1 || item.item.origin != nil {
                hint = L10n.text("{0}（{1}）", item.item.kind.templateTitle, item.sourceName)
            } else { hint = item.item.kind.templateTitle }
            return Row(key: binding.resource.key, agent: binding.agent.key, title: title, subtitle: hint,
                       state: binding.status, syncIssue: binding.syncIssue, blocked: binding.blocked, version: binding.resource.item.version, copy: binding.copy,
                       rules: binding.scopeRules, scope: binding.scopeTitle)
        }
        let hint: String?
        if visible.isEmpty && resource == nil && agent == nil {
            hint = nil
        } else if visible.isEmpty && network.nodes.contains(where: { $0.library.isRefreshing }) {
            hint = L10n.text("正在读取资源库…")
        } else if visible.isEmpty && agent == nil {
            hint = L10n.text("还没有代理。")
        } else { hint = nil }
        if let hint { notes.append(hint) }
        if usesScopeSheet {
            let text = problems ? L10n.text("有代理需要处理") : all.scopeSummary
            scopeButton.toolTip = text
            scopeButton.setAccessibilityValue(text)
        }
        guard entries != previous || previousNotes != notes else { return }
        if let editing, let before = previous?.first(where: { $0.agent == editing }),
           entries.first(where: { $0.agent == editing }) != before {
            showAgents()
        }
        previous = entries
        previousNotes = notes
        scopeViews.removeAll(keepingCapacity: true)
        var rows: [NSView] = []
        if !usesScopeSheet && resource != nil {
            let heading = ToolUI.row(ToolUI.heading(L10n.text("启用范围")), NSView())
            if available.count > 1 {
                let all = ToolButton(L10n.text("全部启用…")) { [weak self] in self?.enableAll() }
                heading.addArrangedSubview(all)
            }
            rows.append(heading)
        }
        if usesScopeSheet, !visible.isEmpty {
            rows.append(scopeRows(visible))
        } else {
            let lines = ToolUI.statusRows(zip(visible, entries).map { binding, entry -> ToolUI.StatusRow in
                if agent != nil && !entry.rules.isEmpty && !entry.state.isEnabled {
                    let label = ToolUI.label(entry.title)
                    let button = ToolButton(L10n.text("查看…")) { [weak self] in self?.openLibrary(resource: entry.key) }
                    return (label, caption(entry.scope), button)
                }
                return row(binding, entry: entry)
            })
            if agent == nil {
                for (binding, line) in zip(visible, lines) { scopeViews[binding.agent.key] = line }
            }
            for (binding, line) in zip(visible, lines) {
                rows.append(line)
                if let issue = binding.syncIssue { rows.append(syncFailureRow(binding, issue: issue)) }
            }
        }
        if let highlight, let row = scopeViews[highlight.agent] { mark(row) }
        for note in notes { rows.append(caption(note, lines: 0)) }
        if problems {
            let retry = ToolButton(L10n.text("重试")) { [weak self] in
                guard let self else { return }
                for source in relevant { source.library.failure = nil }
                network.refresh(manual: true)
            }
            rows.append(ToolUI.row(retry, NSView()))
        }
        if !usesScopeSheet { view.isHidden = rows.isEmpty }
        let content = ToolUI.column(rows, spacing: 7)
        for row in rows { ToolUI.width(row, in: content) }
        rowsView.subviews.forEach { $0.removeFromSuperview() }
        ToolUI.pin(content, in: rowsView)
    }

    private func scopeRows(_ bindings: [NetworkBinding]) -> NSView {
        let group = NSBox()
        group.boxType = .custom
        group.borderWidth = 1
        group.borderColor = .separatorColor
        group.fillColor = .controlBackgroundColor
        group.cornerRadius = 8
        group.contentViewMargins = .zero
        var rows: [NSView] = []
        for binding in bindings {
            if !rows.isEmpty {
                let line = NSBox()
                line.boxType = .separator
                rows.append(line)
            }
            let line = scopeRow(binding)
            scopeViews[binding.agent.key] = line
            rows.append(line)
            if let issue = binding.syncIssue { rows.append(syncFailureRow(binding, issue: issue)) }
        }
        let stack = ToolUI.column(rows, spacing: 0)
        for row in rows { ToolUI.width(row, in: stack) }
        ToolUI.pin(stack, in: group.contentView!, inset: 1)
        return group
    }

    private func syncFailureRow(_ binding: NetworkBinding, issue: String) -> NSView {
        let library = binding.target.library
        return ReadFailureView(title: L10n.text("{0}：{1}", binding.agent.instance.name, issue), detail: nil,
                               retryDisabled: library.isRefreshing) { library.reload(manual: true) }
    }

    private func scopeRow(_ binding: NetworkBinding) -> NSView {
        let key = binding.agent.key
        let title = ToolUI.label(binding.agent.instance.name)
        title.font = .systemFont(ofSize: NSFont.systemFontSize, weight: .medium)
        title.toolTip = title.stringValue
        title.lineBreakMode = .byTruncatingMiddle
        let route = caption(binding.agent.location)
        route.lineBreakMode = .byTruncatingMiddle
        route.font = .systemFont(ofSize: NSFont.smallSystemFontSize)
        route.toolTip = binding.agent.route
        let identity = ToolUI.column([title, route], spacing: 1)
        for line in [title, route] { ToolUI.width(line, in: identity) }
        let status = caption(binding.scopeTitle, lines: 2)
        status.alignment = .right
        status.setAccessibilityIdentifier("resource-range-" + key.rowID)
        let rules = binding.scopeRules
        let detail = rules.map { $0.condition.summary { _ in binding.agent.instance.name } }.joined(separator: "\n")
        status.toolTip = binding.scopeBlock ?? (detail.isEmpty ? binding.status.title : detail)
        let active = binding.status.isEnabled || !rules.isEmpty
        if active { status.textColor = .labelColor }
        let label = active ? L10n.text("编辑…") : L10n.text("设置…")
        let action: NSButton
        if binding.status.isEnabled, !rules.isEmpty, let id = binding.copy?.id {
            // Legacy rules can coexist with a native write. Let the user manage
            // either without silently turning off the other.
            let choices = NSPopUpButton(frame: .zero, pullsDown: true)
            let menu = NSMenu.workspace()
            menu.addItem(withTitle: label, action: nil, keyEquivalent: "")
            menu.command(L10n.text("编辑条件…")) { [weak self] in
                self?.showRules(binding, id: id)
            }
            menu.command(L10n.text("停止同步原生配置…")) { [weak self] in self?.confirmDisable(binding) }
            choices.menu = menu
            action = choices
        } else {
            action = ToolButton(label) { [weak self] in self?.editScope(binding) }
        }
        action.setAccessibilityIdentifier("resource-target-" + key.rowID)
        action.setAccessibilityLabel(L10n.text("设置 {value} 的启用范围", binding.agent.title))
        ToolUI.availability(action, blocked: binding.scopeBlock)
        let line = ToolUI.row(identity, NSView(), status, action, spacing: 10)
        status.widthAnchor.constraint(lessThanOrEqualTo: line.widthAnchor, multiplier: 0.43).isActive = true
        identity.widthAnchor.constraint(greaterThanOrEqualToConstant: 92).isActive = true
        if binding.status.needsAttention {
            line.insertArrangedSubview(actions(binding), at: 3)
        } else if binding.status == .pending || binding.needsUpdate {
            let sync = ToolButton(L10n.text("同步")) { [weak self] in
                guard let self else { return }
                if binding.status.isEnabled { network.enable([binding], in: actionWindow) }
                else { network.publish(binding.resource.key) }
            }
            sync.isEnabled = binding.target.issue == nil && !binding.target.library.isWorking
            line.insertArrangedSubview(sync, at: 3)
        }
        line.edgeInsets = NSEdgeInsets(top: 0, left: 12, bottom: 0, right: 10)
        line.heightAnchor.constraint(greaterThanOrEqualTo: identity.heightAnchor, constant: 16).isActive = true
        return line
    }

    override func viewWillDisappear() {
        super.viewWillDisappear()
        dismissScope()
    }

    private func openScope() {
        guard scopePanel == nil, let parent = view.window, parent.attachedSheet == nil,
              let resource, let item = network.resources.first(where: { $0.key == resource }) else { return }
        let sheet = ResourceScopePanel(name: item.item.displayName, rows: rowsView) { [weak self] in self?.dismissScope() }
        sheet.appearance = parent.appearance
        scopePanel = sheet
        if NSApp.activationPolicy() != .prohibited { parent.beginSheet(sheet) }
    }

    private func dismissScope() {
        guard let panel = scopePanel else { return }
        editing = nil
        scopePanel = nil
        panel.sheetParent?.endSheet(panel)
    }

    private func showAgents() {
        editing = nil
        scopePanel?.showList()
    }

    private func showRules(_ binding: NetworkBinding, id: String) {
        let rules = AssemblyRulesController(source: binding.target, runtimeID: binding.agent.key.id, resourceID: id) {
            [weak self] in self?.showAgents()
        }
        scopePanel?.show(rules, size: NSSize(width: 700, height: 590))
    }

    private func editScope(_ binding: NetworkBinding) {
        if !binding.scopeRules.isEmpty, binding.independentRule == nil, let id = binding.copy?.id {
            showRules(binding, id: id)
            return
        }
        guard let panel = scopePanel else { return }
        let editor = ResourceScopeEditor(binding: binding, dismiss: { [weak self] in self?.showAgents() },
            write: { [weak self] in
                guard let self else { return }
                network.enable([binding], in: actionWindow)
            }, disable: { [weak self] in self?.confirmDisable(binding) })
        editing = binding.agent.key
        panel.show(editor, size: editor.contentSize)
    }

    private func caption(_ text: String, lines: Int = 1) -> NSTextField {
        let label = ToolUI.label(text, lines: lines)
        label.textColor = agent == nil ? .secondaryLabelColor : SettingsInspector.secondaryText
        return label
    }

    private func row(_ binding: NetworkBinding, entry: Row) -> ToolUI.StatusRow {
        guard entry.state != nil else { return (ToolUI.label(entry.title), caption(entry.state.title), nil) }
        let toggle = ToolToggle(entry.title, checked: entry.state.isEnabled) { [weak self] on in
            guard let self else { return }
            previous = nil
            render()
            if on { network.enable([binding], in: view.window) }
            else { confirmDisable(binding) }
        }
        let identifier = agent == nil ? "resource-target-" + binding.agent.key.rowID :
            binding.resource.item.isVeluneMCP ? "settings-agent-velune-mcp" :
            "agent-resource-" + (binding.resource.key.peer ?? "") + ":" + binding.resource.item.id
        toggle.setAccessibilityIdentifier(identifier)
        toggle.setAccessibilityHelp(entry.blocked ?? entry.subtitle)
        toggle.toolTip = entry.blocked ?? entry.subtitle
        toggle.isEnabled = entry.blocked == nil
        toggle.setContentCompressionResistancePriority(.defaultLow, for: .horizontal)
        toggle.cell?.lineBreakMode = .byTruncatingTail
        if agent != nil { toggle.font = SettingsControls.font() }
        let column = ToolUI.column([toggle], spacing: 1)
        if agent == nil || !binding.resource.item.isVeluneMCP {
            let label = caption(entry.subtitle)
            label.font = SettingsControls.font(size: NSFont.smallSystemFontSize)
            label.toolTip = entry.subtitle
            column.addArrangedSubview(label)
        }
        let unavailable = binding.target.issue != nil
        let status = caption(unavailable ? L10n.text("不可用") : entry.state.title, lines: 2)
        status.toolTip = entry.blocked ?? entry.state.title
        if case .pending? = entry.state {
            let sync = ToolButton(L10n.text("同步")) { [weak self] in
                guard let self else { return }
                network.enable([binding], in: view.window)
            }
            sync.isEnabled = entry.blocked == nil
            return (column, status, sync)
        }
        return (column, status, entry.state.needsAttention ? actions(binding) : nil)
    }

    func addResource(from sender: NSView) {
        resourceMenu().popUp(positioning: nil, at: NSPoint(x: 0, y: sender.bounds.maxY + 4), in: sender)
    }

    func resourceMenu() -> NSMenu {
        let menu = NSMenu.workspace()
        let all = bindings
        for kind in RuntimeResourceKind.templateKinds {
            let candidates = all.filter { $0.resource.item.kind == kind && !$0.status.isEnabled && $0.scopeRules.isEmpty }
            guard !candidates.isEmpty else { continue }
            let category = NSMenuItem(title: kind.templateTitle, action: nil, keyEquivalent: "")
            let choices = NSMenu.workspace()
            let counts = Dictionary(grouping: candidates, by: { $0.resource.item.displayName }).mapValues(\.count)
            for binding in candidates {
                let item = binding.resource
                let title = item.item.displayName
                let name = counts[title, default: 0] > 1 ? L10n.text("{0}（{1}）", title, item.sourceName) : title
                choices.command(name, enabled: binding.blocked == nil, help: binding.blocked) { [weak self] in
                    guard let self else { return }
                    network.enable([binding], in: view.window)
                }
            }
            category.submenu = choices
            category.isEnabled = true
            menu.addItem(category)
        }
        if menu.items.isEmpty { menu.command(L10n.text("没有可添加的资源"), enabled: false) {} }
        menu.divider()
        menu.command(L10n.text("打开资源库…")) { [weak self] in self?.openLibrary() }
        return menu
    }

    private func openLibrary(resource: LibraryResourceKey? = nil) {
        guard let agent, let store = network.directory.store(for: agent.peer) else { return }
        AuxiliaryWindows.shared.showResourceLibrary(runtime: agent.id, on: store, resource: resource)
    }

    private func enableAll() {
        let rows = bindings.filter { $0.blocked == nil && !$0.status.isEnabled }
        guard let first = rows.first else { return }
        let title = L10n.text("在以下代理上启用“{value}”？", first.resource.item.displayName)
        ToolUI.confirm(in: view.window, title: title, detail: rows.map(\.agent.title).joined(separator: "\n"),
                       action: L10n.text("全部启用")) { [weak self] in
            guard let self else { return }
            network.enable(rows, in: view.window)
        }
    }

    private func confirmDisable(_ row: NetworkBinding) {
        guard let window = actionWindow, NSApp.activationPolicy() != .prohibited else { return }
        if row.resource.item.isVeluneMCP && row.status == .synced {
            ToolUI.confirm(in: window, title: L10n.text("从 {0} 移除 Velune MCP？", row.agent.title),
                           detail: L10n.text("新开的外部会话将不再通过此配置连接。由 Velune 启动的会话不受影响。"),
                           action: L10n.text("移除"), destructive: true) { [network] in network.resolve(row, .remove) }
            return
        }
        let alert = NSAlert()
        alert.messageText = L10n.text("在 {0} 上停用“{1}”？", row.agent.title, row.resource.item.displayName)
        alert.informativeText = row.scopeRules.isEmpty ? L10n.text("选择保留或删除此代理中的原生内容。")
            : L10n.text("选择保留或删除此代理中的原生内容。已有的条件规则会继续生效。")
        alert.addButton(withTitle: L10n.text("取消")).keyEquivalent = "\u{1b}"
        alert.addButton(withTitle: L10n.text("保留原生内容")).keyEquivalent = ""
        let remove = alert.addButton(withTitle: L10n.text("删除原生内容"))
        remove.keyEquivalent = ""
        remove.hasDestructiveAction = true
        alert.beginSheetModal(for: window) { [network] response in
            if response == .alertSecondButtonReturn { network.resolve(row, .unmanage) }
            if response == .alertThirdButtonReturn { network.resolve(row, .remove) }
        }
    }

    private func actions(_ row: NetworkBinding) -> NSButton {
        let menu = NSMenu.workspace()
        if case .drifted? = row.status {
            menu.command(L10n.text("查看差异…")) { [weak self] in self?.review(row) }
            menu.divider()
            if row.canTakeNative {
                let dirty = row.resource.owner.library.isDirty(.resource(row.resource.item.id))
                menu.command(L10n.text("用原生内容更新资源库…"), enabled: !dirty,
                             help: dirty ? L10n.text("请先保存或还原修改。") : nil) { [weak self] in self?.take(row) }
            }
        }
        let missing: Bool
        if case .missing? = row.status { missing = true } else { missing = false }
        menu.command(missing ? L10n.text("按资源库重新创建") : L10n.text("用资源库的内容覆盖")) { [weak self] in
            guard let self else { return }
            network.enable([row], overwrite: true, in: actionWindow)
        }
        menu.command(L10n.text("不再同步，保留原生内容")) { [network] in network.resolve(row, .unmanage) }
        let button = WorkspaceActionButton(symbol: "ellipsis.circle", label: L10n.text("处理同步状态"))
        button.perform = { [weak button] in if let button { ExecutionMenuItem.popup(menu, from: button) } }
        button.isEnabled = row.blocked == nil
        return button
    }

    private func review(_ row: NetworkBinding) {
        guard let id = row.copy?.id else { return }
        let library = row.target.library
        let size = NSSize(width: 760, height: 520)
        func make(_ close: @escaping () -> Void) -> NSViewController {
            ResourceDriftController(library: library, runtime: row.agent.instance, resourceID: id, name: row.resource.item.displayName,
                                    canTake: !library.isDirty(.resource(id)) && row.canTakeNative, dismiss: close) { [weak self] resolution in
                DispatchQueue.main.async { [weak self] in
                    guard let self else { return }
                    if resolution == .takeNative { take(row) }
                    else if resolution == .overwrite { network.enable([row], overwrite: true, in: actionWindow) }
                    else { network.resolve(row, resolution) }
                }
            }
        }
        if let scopePanel {
            scopePanel.show(make { [weak self] in self?.showAgents() }, size: size)
        } else {
            ToolUI.sheet(in: view.window, size: size, make: make)
        }
    }

    private func take(_ row: NetworkBinding) {
        let library = row.target.library
        guard let id = row.copy?.id, !library.isDirty(.resource(id)), !library.isWorking else { return }
        let runtimeID = row.agent.key.id
        library.run({ try $0.resourceNativeImport(runtimeID: runtimeID, templateID: id) }) { [weak self] imported in
            guard let self, !library.isDirty(.resource(id)) else { return }
            let others = network.bindings(row.resource).filter { $0.agent.key != row.agent.key && $0.status.isEnabled }.map(\.agent.title)
            let update = others.isEmpty ? L10n.text("资源库中的版本将被替换。") : L10n.text("资源库中的版本将被替换，并写入 {value}。", others.joined(separator: L10n.text("、")))
            let notes = [update] + imported.notes.map(L10n.diagnostic)
            ToolUI.confirm(in: actionWindow, title: L10n.text("用 {0} 中的内容更新“{1}”？", row.agent.title, row.resource.item.displayName),
                           detail: notes.joined(separator: "\n"), action: L10n.text("更新资源库")) { [network] in network.resolve(row, .takeNative) }
        }
    }
}
