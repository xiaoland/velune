import AppKit
import VeluneBindings

@MainActor final class BackgroundTaskListController: NSViewController {
    private let model: BackgroundTasksModel
    private let store: ConversationStore?
    private let open: (String, LinkedConversationOpening?) -> Void
    private let places: (() -> NSMenuItem)?
    private let table: ToolTable
    private let container = NSView()
    private let notice = NSView()
    private let status = ToolUI.label(secondary: true, lines: 2)
    private lazy var footer = ToolUI.row(count, NSView(), viewButton)
    private let count = ToolUI.label(secondary: true)
    private let listPane = NSView()
    private var observation: ToolObservation?
    private var detail: BackgroundTaskDetailController?
    private var poll: Task<Void, Never>?
    private var session: Session?
    private var storeObservation: ToolObservation?
    private let refreshInDock: Bool
    let refreshButton = WorkspaceActionButton(symbol: "arrow.clockwise", label: L10n.text("刷新后台任务"))
    private lazy var viewButton = ToolButton(L10n.text("查看任务")) { [weak self] in
        if let self, let id = table.selection.first { show(id) }
    }
    private lazy var finishedButton = DisclosureRow(L10n.text("已结束")) { [weak model] in model?.finishedExpanded.toggle() }
    private lazy var restoreButton = ToolButton(L10n.text("恢复显示")) { [weak model] in model?.restoreFinished() }
    private lazy var clearButton = ToolButton(L10n.text("清理已结束")) { [weak model] in model?.clearFinished() }

    private struct Session: Equatable {
        let conversation: String?
        let runtime: String?
        let available: Bool
    }

    init(model: BackgroundTasksModel, store: ConversationStore? = nil, sidebar: Bool = false, inPopover: Bool = false,
         places: (() -> NSMenuItem)? = nil, refreshInDock: Bool = false,
         open: @escaping (String, LinkedConversationOpening?) -> Void) {
        self.model = model
        self.store = store
        self.open = open
        self.places = places
        self.refreshInDock = refreshInDock
        table = ToolTable(label: L10n.text("后台任务"), sidebar: sidebar)
        super.init(nibName: nil, bundle: nil)
        table.returnActivates = true
        viewButton.keyEquivalent = inPopover ? "\r" : ""
    }

    @available(*, unavailable)
    required init?(coder: NSCoder) { fatalError("init(coder:) has not been implemented") }

    deinit { poll?.cancel() }

    override func loadView() {
        let host = BackgroundTaskVisibilityView()
        host.changed = { [weak self] in self?.updatePolling() }
        view = host
        host.fill(with: container)
        container.fill(with: listPane)
        refreshButton.setAccessibilityIdentifier("background-tasks-refresh")
        refreshButton.perform = { [weak model] in model?.reload(manual: true) }
        let list = NSView()
        let scroll = table.scrollHost()
        list.fill(with: scroll)
        ToolUI.center(status, in: list, inset: 6)
        status.alignment = .center
        let actions = ToolUI.row(finishedButton, clearButton, restoreButton)
        actions.edgeInsets = NSEdgeInsets(top: 0, left: 10, bottom: 0, right: 10)
        footer.edgeInsets = NSEdgeInsets(top: 0, left: 14, bottom: 0, right: 10)
        var rows: [NSView] = [notice, actions, list, footer]
        if !refreshInDock {
            let header = ToolUI.row(ToolUI.heading(L10n.text("后台任务")), NSView(), refreshButton)
            header.edgeInsets = NSEdgeInsets(top: 0, left: 14, bottom: 0, right: 10)
            rows.insert(header, at: 0)
        }
        let stack = ToolUI.column(rows)
        stack.edgeInsets = NSEdgeInsets(top: 8, left: 0, bottom: 8, right: 0)
        ToolUI.pin(stack, in: listPane)
        for child in rows { ToolUI.width(child, in: stack) }
        status.setContentHuggingPriority(.defaultLow, for: .vertical)

        table.activate = { [weak self] in self?.show($0) }
        table.selectionChanged = { [weak self] in self?.validate() }
        table.contextMenu = { [weak self] in self?.menu($0) }
        let changes = ToolObservation { [weak self] in self?.refresh() }
        changes.watch(model)
        changes.watch(model.dismissals)
        changes.watch(model.feedback)
        observation = changes
        if let store {
            let source = ToolObservation { [weak self] in self?.updateSession() }
            source.watch(store)
            source.watch(store.device)
            storeObservation = source
            updateSession()
        } else { refresh() }
    }

    private func updateSession() {
        guard let store else { return }
        let next = Session(conversation: store.loadedConversationID, runtime: store.projectionRuntimeID,
                           available: store.canShowBackgroundTasks)
        if session != next {
            session = next
            poll?.cancel()
            poll = nil
            closeDetail()
            table.apply([], selection: [])
            model.reset(store)
        }
        updatePolling()
        refresh()
    }

    private var isVisible: Bool {
        guard let window = view.window else { return false }
        return window.isVisible && !window.isMiniaturized && window.occlusionState.contains(.visible) && !view.isHiddenOrHasHiddenAncestor
    }

    private func updatePolling() {
        guard store != nil else { return }
        guard isVisible, session?.available == true else {
            poll?.cancel()
            poll = nil
            detail?.setVisible(false)
            return
        }
        detail?.setVisible(true)
        guard poll == nil else { return }
        let changes = model.listChanges()
        model.reload()
        poll = Task { [weak self] in
            for await _ in changes {
                guard !Task.isCancelled, self?.isVisible == true else { self?.poll = nil; return }
                self?.model.reload()
            }
        }
    }

    private func refresh() {
        let listed = model.listedTasks
        let finished = listed.filter { $0.status.isTerminal }
        let active = listed.filter { !$0.status.isTerminal }
        let available = session?.available != false
        let showsFinished = finished.count <= 2 || model.finishedExpanded
        let rows = active + (showsFinished ? finished : [])
        table.apply(rows.map {
            .init(id: $0.id, title: $0.title, detail: $0.kindLabel,
                  trailing: model.stopping.contains($0.id) ? L10n.text("正在停止") : $0.status.label, help: $0.title,
                  alignsUnderDisclosure: finished.count > 2 && $0.status.isTerminal)
        })
        footer.isHidden = listed.isEmpty
        count.stringValue = listed.isEmpty ? "" : L10n.text("{value} 个任务", listed.count)
        let blocked = !available ? L10n.text("请选择支持后台任务的会话。") : model.refreshing ? L10n.text("正在刷新后台任务。") : nil
        let phase = model.feedback.phase
        refreshButton.isWorking = phase == .reading
        refreshButton.setSymbol(phase == .done ? "checkmark" : "arrow.clockwise",
                                label: phase == .done ? L10n.text("已是最新") : L10n.text("刷新后台任务"))
        ToolUI.availability(refreshButton, blocked: blocked,
                            help: phase == .done ? L10n.text("已是最新") : L10n.text("刷新后台任务"))
        finishedButton.isHidden = finished.count <= 2
        finishedButton.setTitle(L10n.text("已结束（{value}）", finished.count))
        finishedButton.setExpanded(model.finishedExpanded, animated: true)
        restoreButton.isHidden = !model.hasClearedTasks
        clearButton.isHidden = finished.isEmpty || !showsFinished

        notice.subviews.forEach { $0.removeFromSuperview() }
        if let issue = model.issue {
            ToolUI.pin(ReadFailureView(title: model.live == true ? L10n.text("后台任务操作失败") : L10n.text("无法读取后台任务"),
                                       detail: L10n.diagnostic(issue), retryDisabled: model.refreshing,
                                       retryLabel: model.live == true ? L10n.text("刷新状态") : L10n.text("重试")) { [weak model] in
                model?.reload(manual: true)
            }, in: notice)
        } else if model.managedElsewhere {
            let note = ToolUI.label(secondary: true, lines: 2)
            note.stringValue = L10n.text("此会话正在其他位置运行，后台任务由那里管理。")
            ToolUI.pin(note, in: notice)
        } else if model.live == false {
            ToolUI.pin(ReadFailureView(title: L10n.text("暂无实时任务状态"), detail: L10n.text("历史任务通知仍可在会话消息中查看。"), icon: "bolt.slash"), in: notice)
        }
        notice.isHidden = notice.subviews.isEmpty
        status.isHidden = !rows.isEmpty
        status.stringValue = if !available {
            store?.pendingConversationID != nil ? L10n.text("正在打开会话…") : L10n.text("请选择支持后台任务的会话")
        } else if model.loading { L10n.text("正在读取后台任务…") }
        else if listed.isEmpty && model.hasClearedTasks { L10n.text("已清理已结束的任务") }
        else if listed.isEmpty && model.live != false && model.issue == nil { L10n.text("没有后台任务") }
        else { "" }
        validate()
    }

    private func validate() {
        ToolUI.availability(viewButton, blocked: table.selection.isEmpty ? L10n.text("请先选择一个后台任务。") : nil)
    }

    private func show(_ id: String) {
        guard let task = model.listedTasks.first(where: { $0.id == id }) else { return }
        let controller = BackgroundTaskDetailController(initial: task, model: model, back: { [weak self] in self?.closeDetail() }, open: open)
        detail = controller
        if refreshInDock { refreshButton.isHidden = true }
        addChild(controller)
        ToolUI.replace(container, with: controller.view)
        controller.setVisible(isVisible)
    }

    private func closeDetail() {
        guard let detail else { return }
        detail.setVisible(false)
        detail.removeFromParent()
        self.detail = nil
        if refreshInDock { refreshButton.isHidden = false }
        ToolUI.replace(container, with: listPane)
    }

    private func menu(_ id: String?) -> NSMenu? {
        let menu = NSMenu.workspace()
        guard let id, let task = model.listedTasks.first(where: { $0.id == id }) else {
            guard let places else { return nil }
            menu.addItem(places())
            return menu
        }
        menu.command(L10n.text("查看任务")) { [weak self] in self?.show(id) }
        if let child = task.conversationId { menu.command(L10n.text("打开子会话")) { [weak self] in self?.open(child, nil) } }
        if task.canStop {
            menu.command(L10n.text("停止任务"), enabled: !model.stopping.contains(id)) { [weak model] in model?.stop(task) }
        }
        return menu
    }
}

@MainActor private final class BackgroundTaskVisibilityView: NSView {
    var changed: (() -> Void)?
    override func viewDidMoveToWindow() {
        super.viewDidMoveToWindow()
        NotificationCenter.default.removeObserver(self)
        if let window {
            for name in [NSWindow.didChangeOcclusionStateNotification, NSWindow.didMiniaturizeNotification, NSWindow.didDeminiaturizeNotification] {
                NotificationCenter.default.addObserver(self, selector: #selector(visibilityChanged), name: name, object: window)
            }
        }
        changed?()
    }
    override func viewDidHide() { changed?() }
    override func viewDidUnhide() { changed?() }
    @objc private func visibilityChanged() { changed?() }
}
