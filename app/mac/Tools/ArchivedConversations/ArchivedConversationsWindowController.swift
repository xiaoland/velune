import AppKit
import Combine
import VeluneBindings

@MainActor final class ArchivedConversationsWindowController: NSViewController, NSSearchFieldDelegate, AuxiliaryToolbarSource {
    let model: ArchivedConversationsModel
    let table = ToolTable(label: L10n.text("已归档会话"), multiple: true)
    private let search = NSSearchField()
    private let status = ToolUI.label(secondary: true)
    private let empty = ToolUI.label(secondary: true)
    private lazy var clear = ToolButton(L10n.text("清除搜索与筛选")) { [weak self] in self?.clearSearchAndFilters() }
    private lazy var placeholder = ToolUI.column([empty, clear])
    private let errors = ToolUI.column([])
    private var observation: ToolObservation?
    private var completed: AnyCancellable?
    private var activation: AnyCancellable?
    private var searchTask: Task<Void, Never>?
    private var groupActions: [String: (key: ConversationGroupKey, page: Bool)] = [:]
    private lazy var openButton = ToolButton(L10n.text("打开会话")) { [weak self] in
        if let self, let value = selected.first { open(value) }
    }
    private lazy var unarchiveButton = ToolButton(L10n.text("取消归档")) { [weak self] in
        if let self { model.unarchive(selected) }
    }
    private let deleteButton = WorkspaceActionButton(symbol: "trash", label: L10n.text("删除…"))
    private lazy var selectionActions = ToolUI.row(openButton, unarchiveButton, deleteButton)
    private lazy var filter = WorkspaceActionButton(symbol: "line.3.horizontal.decrease", label: L10n.text("代理、项目、分组与排序"))
    private lazy var refresh = WorkspaceActionButton(symbol: "arrow.clockwise", label: L10n.text("刷新归档会话"))
    private lazy var operations = ToolButton(L10n.text("操作")) { [weak self] in self?.showOperations() }
    private var source: DeviceStore { model.source }
    private var selected: [Conversation] {
        let ids = Set(table.selection)
        return model.conversations.filter { ids.contains($0.id) }
    }

    init(model: ArchivedConversationsModel) {
        self.model = model
        super.init(nibName: nil, bundle: nil)
    }

    @available(*, unavailable)
    required init?(coder: NSCoder) { fatalError("init(coder:) has not been implemented") }

    deinit { searchTask?.cancel() }

    private weak var embeddedToolbar: NSStackView?

    func toolbarControls() -> [AuxiliaryToolToolbar.Control] {
        _ = view
        embeddedToolbar?.isHidden = true
        return [.init("search", L10n.text("搜索归档会话"), search), .init("filter", L10n.text("筛选"), filter),
                .init("refresh", L10n.text("刷新归档会话"), refresh)]
    }

    override func loadView() {
        view = NSView()
        search.placeholderString = L10n.text("搜索归档会话")
        search.stringValue = model.searchText
        search.delegate = self
        search.setAccessibilityLabel(L10n.text("搜索归档会话"))
        search.widthAnchor.constraint(greaterThanOrEqualToConstant: 140).isActive = true
        filter.perform = { [weak self] in
            guard let self else { return }
            ExecutionMenuItem.popup(filterMenu(), from: filter)
        }
        refresh.observeFeedback(model.reloadFeedback)
        refresh.perform = { [weak model] in model?.refresh(manual: true) }
        deleteButton.perform = { [weak self] in
            if let self { confirmDelete(selected) }
        }
        let header = ToolUI.row(search, filter, refresh)
        embeddedToolbar = header
        let list = NSView()
        list.fill(with: table.scrollHost())
        placeholder.alignment = .centerX
        ToolUI.center(placeholder, in: list, inset: 16)
        empty.alignment = .center
        let footer = ToolUI.row(status, operations, NSView(), selectionActions)
        footer.heightAnchor.constraint(greaterThanOrEqualToConstant: 24).isActive = true
        let stack = ToolUI.column([header, errors, list, footer])
        ToolUI.pin(stack, in: view, inset: 10)
        for child in [header, errors, list, footer] { ToolUI.width(child, in: stack) }
        table.preview = { [weak self] id in
            self?.preview(id)
        }
        table.returnActivates = true
        table.activate = { [weak self] in self?.activate($0) }
        table.toggleDisclosure = table.activate
        table.selectionChanged = { [weak self] in self?.updateActions() }
        table.contextMenu = { [weak self] in self?.menu($0) }
        let changes = ToolObservation { [weak self] in self?.render() }
        changes.watch(model)
        changes.watch(source)
        observation = changes
        completed = model.completed.sink { [weak self] ids in
            guard let self else { return }
            table.apply(table.rows, selection: table.selection.filter { !ids.contains($0) })
            updateActions()
        }
        render()
    }

    override func viewWillAppear() {
        super.viewWillAppear()
        source.start()
        model.start()
        activation = NotificationCenter.default.publisher(for: NSApplication.didBecomeActiveNotification)
            .sink { [weak model] _ in model?.refreshOnActivation() }
    }

    override func viewDidDisappear() {
        super.viewDidDisappear()
        activation = nil
        searchTask?.cancel()
        model.stop()
    }

    func controlTextDidChange(_ notification: Notification) {
        guard (search.currentEditor() as? NSTextView)?.hasMarkedText() != true else { return }
        changeSearch(search.stringValue)
    }

    private func changeSearch(_ text: String) {
        guard model.searchText != text else { return }
        table.deselectAll(nil)
        model.searchText = text
        searchTask?.cancel()
        searchTask = Task { [weak model] in
            if !text.isEmpty {
                do { try await Task.sleep(for: .milliseconds(250)) } catch { return }
            }
            guard !Task.isCancelled else { return }
            model?.search()
        }
    }

    private func render() {
        var rows: [ToolTable.Row] = []
        groupActions.removeAll(keepingCapacity: true)
        let grouped = Dictionary(grouping: model.conversations, by: \.group)
        if model.groups.isEmpty {
            rows = model.conversations.map(row)
        }
        for (index, group) in model.groups.enumerated() {
            let collapsed = model.browser.isCollapsed(group.key)
            if group.key != .all {
                let id = "archive:group:\(index)"
                groupActions[id] = (group.key, false)
                rows.append(.init(id: id, title: groupName(group.key), disclosed: !collapsed))
            }
            if !collapsed {
                rows += (grouped[group.key] ?? []).map(row)
                if group.loaded < group.total, model.searchText.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty {
                    let id = "archive:page:\(index)"
                    groupActions[id] = (group.key, true)
                    let title = model.loadingGroups.contains(group.key) ? L10n.text("正在加载…") : L10n.text("加载更多（{0}/{1}）", group.loaded, group.total)
                    rows.append(.init(id: id, title: title, symbol: "ellipsis"))
                }
            }
        }
        table.apply(rows)
        placeholder.isHidden = !rows.isEmpty || model.loadError != nil
        empty.stringValue = model.isLoading ? L10n.text("正在读取已归档会话…") : model.loadError != nil ? ""
            : model.searchText.isEmpty && !model.browser.hasFilters ? L10n.text("没有已归档的会话") : L10n.text("没有匹配的会话")
        clear.isHidden = model.isLoading || (model.searchText.isEmpty && !model.browser.hasFilters)
        clear.title = model.browser.hasFilters ? L10n.text("清除搜索与筛选") : L10n.text("清除搜索")
        filter.isEnabled = model.ready
        filter.setSymbol(model.browser.hasFilters ? "line.3.horizontal.decrease.circle.fill" : "line.3.horizontal.decrease",
                         label: L10n.text("代理、项目、分组与排序"))
        operations.title = L10n.text("{value} 项操作", source.directory.management.count)
        operations.isHidden = source.directory.management.isEmpty
        renderErrors()
        updateActions()
    }

    private func row(_ value: Conversation) -> ToolTable.Row {
        let path = (value.project ?? value.cwd).flatMap { path in
            value.group != .project(path: path) ? value.project.map { ConversationBrowser.projectName($0, projects: model.projects) } ?? path : nil
        }
        let date = value.createdAtUnixMs.map {
            Date(timeIntervalSince1970: Double($0) / 1000).formatted(.dateTime.year().month().day())
        }
        let pending = model.pendingIDs.contains(value.id) ? L10n.text("待处理") : nil
        let metadata = [pending, date].compactMap { $0 }.joined(separator: L10n.text("，"))
        let runtime: String? = if case .runtime = value.group { nil } else { model.runtimeName(value.runtimeID) }
        let detail = [runtime, path, value.worktreeLabel, value.worktreeBranch].compactMap { $0 }.joined(separator: L10n.text("，"))
        return .init(id: value.id, title: value.title.isEmpty ? L10n.text("未命名会话") : value.title,
                     detail: detail.isEmpty ? nil : detail, trailing: metadata,
                     alignsUnderDisclosure: value.group != .all)
    }

    private func groupName(_ key: ConversationGroupKey) -> String {
        switch key {
        case .all: L10n.text("所有会话")
        case .pinned: L10n.text("置顶")
        case .runtime(let id): model.runtimeName(id)
        case .project(let path?): ConversationBrowser.projectName(path, projects: model.projects)
        case .project(nil): L10n.text("无项目")
        case .status(let status): status.title
        }
    }

    private func activate(_ id: String) {
        if let group = groupActions[id] {
            if group.page { model.loadMore(group.key) }
            else {
                model.browser.setCollapsed(group.key, !model.browser.isCollapsed(group.key))
                model.setPreferences()
            }
        } else if let value = model.conversations.first(where: { $0.id == id }) {
            open(value)
        }
    }

    private func preview(_ id: String) {
        guard let value = model.conversations.first(where: { $0.id == id }) else { return }
        AuxiliaryWindowController.previewConversation(source.address(of: id), resolved: value, from: table)
    }

    private func open(_ value: Conversation) {
        WorkspaceWindows.shared.open(.single, seed: WindowSeed(conversationID: value.id, device: source.peerID))
    }

    private func updateActions() {
        let values = selected
        selectionActions.isHidden = values.isEmpty
        openButton.isHidden = values.count != 1
        ToolUI.availability(unarchiveButton, blocked: model.blockedReason(values, deleting: false))
        ToolUI.availability(deleteButton, blocked: model.blockedReason(values, deleting: true), help: L10n.text("删除…"))
        let count = values.isEmpty ? L10n.text("已显示 {value} 个会话", model.conversations.count) : L10n.text("已选择 {value} 个会话", values.count)
        status.stringValue = model.isLoading ? L10n.text("正在读取…") : count
    }

    private func confirmDelete(_ values: [Conversation]) {
        guard !values.isEmpty, values.allSatisfy(model.canDelete) else { return }
        let title = values.count == 1 && !values[0].title.isEmpty ? L10n.text("删除“{value}”？", values[0].title) : L10n.text("删除 {value} 个会话？", values.count)
        ToolUI.confirm(in: view.window, title: title,
                       detail: L10n.text("将永久删除所选会话及其在各代理中的关联数据。此操作无法撤销。"),
                       action: L10n.text("删除"), destructive: true) { [weak model] in model?.delete(values) }
    }

    private func menu(_ id: String?) -> NSMenu? {
        guard let id else { return nil }
        let menu = NSMenu.workspace()
        if let group = groupActions[id] {
            let title = group.page ? L10n.text("加载更多") : model.browser.isCollapsed(group.key) ? L10n.text("展开") : L10n.text("折叠")
            menu.command(title) { [weak self] in self?.activate(id) }
            return menu
        }
        guard let value = model.conversations.first(where: { $0.id == id }) else { return nil }
        let values = table.selection.contains(id) ? selected : [value]
        let restore = model.blockedReason(values, deleting: false)
        let remove = model.blockedReason(values, deleting: true)
        var items: [ConversationMenu.Item] = [
            .init(.unarchive, L10n.text("取消归档"), help: restore) { [weak model] in model?.unarchive(values) },
            .init(.delete, L10n.text("删除…"), help: remove) { [weak self] in self?.confirmDelete(values) },
        ]
        if values.count == 1 {
            items.append(ConversationMenu.previewItem { [weak self] in self?.preview(value.id) })
            items.append(.init(.openNative, L10n.text("在原生代理查看"), help: source.nativeOpenDisabledReason(value)) { [weak self] in
                guard let self, let current = model.conversations.first(where: {
                    $0.id == value.id && $0.runtimeID == value.runtimeID && $0.archived
                }), current.resolvedNativeID == value.resolvedNativeID,
                      source.nativeOpenDisabledReason(current) == nil else { return }
                source.openNative(value)
            })
        }
        ConversationMenu.render(menu, surface: .archivedRow, count: values.count, items: items)
        return menu
    }

    private func renderErrors() {
        errors.arrangedSubviews.forEach { $0.removeFromSuperview() }
        if let error = model.loadError {
            let notice = ReadFailureView(title: L10n.text("归档会话未能完整更新"), detail: error, retryDisabled: model.isLoading) { [weak model] in model?.refresh() }
            errors.addArrangedSubview(notice)
            ToolUI.width(notice, in: errors)
        }
        if let error = model.operationError {
            let text = ToolUI.label(error, lines: 3)
            text.isSelectable = true
            text.toolTip = error
            let message = ToolUI.row(text, ToolButton(L10n.text("关闭提示")) { [weak model] in model?.dismissOperationError() })
            errors.addArrangedSubview(message)
            ToolUI.width(message, in: errors)
        }
        errors.isHidden = errors.arrangedSubviews.isEmpty
    }

    private func showOperations() {
        let menu = NSMenu.workspace()
        for request in source.directory.management {
            menu.command(L10n.text("{0}：{1}", request.source, request.running ? L10n.text("执行中") : L10n.text("排队中")), enabled: false) {}
            if !request.running {
                menu.command(L10n.text("取消“{value}”", request.source)) { [weak self] in self?.source.cancelConversationManagement(request.id) }
            }
        }
        ExecutionMenuItem.popup(menu, from: operations)
    }

    private func clearSearchAndFilters() {
        search.stringValue = ""
        changeSearch("")
        model.browser.runtimeID = nil
        model.browser.project = .all
        model.browser.initiator = .human
        model.setPreferences()
    }

    private func filterMenu() -> NSMenu {
        let browser = model.browser
        let menu = NSMenu.workspace()
        func choices<Value: Equatable>(_ title: String, _ entries: [(String, Value)], _ key: WritableKeyPath<ConversationBrowser, Value>) {
            menu.group(title) { submenu in
                for (label, value) in entries {
                    let item = submenu.command(label) { [weak model] in
                        model?.browser[keyPath: key] = value
                        model?.setPreferences()
                    }
                    item.state = browser[keyPath: key] == value ? .on : .off
                }
            }
        }
        choices(L10n.text("分组"), ConversationBrowser.Grouping.allCases.map { ($0.title, $0) }, \.grouping)
        choices(L10n.text("发起者"), ConversationBrowser.InitiatorFilter.allCases.map { ($0.title, $0) }, \.initiator)
        choices(L10n.text("代理"), [(L10n.text("所有代理"), nil)] + source.runtimeInstances.map { ($0.name, Optional($0.id)) }, \.runtimeID)
        choices(L10n.text("项目"), [(L10n.text("所有项目"), .all), (L10n.text("无项目"), .unspecified)] + model.projects.map {
            (ConversationBrowser.projectName($0.path, projects: model.projects), .path($0.path))
        }, \.project)
        if browser.hasFilters || !model.searchText.isEmpty {
            menu.divider()
            menu.command(L10n.text("清除搜索与筛选")) { [weak self] in self?.clearSearchAndFilters() }
        }
        return menu
    }
}
