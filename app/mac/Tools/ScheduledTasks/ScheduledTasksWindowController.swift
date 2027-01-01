import AppKit
import VeluneBindings

@MainActor final class ScheduledTasksWindowController: NSViewController, AuxiliaryToolbarSource {
    static let schedulingNotice = L10n.text("仅在 Velune 运行时执行，错过不补跑。")

    private let model: ScheduledTasksModel
    private var store: DeviceStore { model.store }
    private let table = ToolTable(label: L10n.text("定时任务"), sidebar: true)
    private let detail = NSView()
    private let issue = NSView()
    private var selectedID: String?
    private var editor: ScheduledTaskEditor? {
        didSet { AuxiliaryWindows.shared.notifyQuitEditsChanged() }
    }
    private var overview: ScheduledTaskOverview?
    private var observation: ToolObservation?
    private var polling: Task<Void, Never>?
    private var notice: String?
    private lazy var refreshButton = WorkspaceActionButton(symbol: "arrow.clockwise", label: L10n.text("刷新任务与运行记录"))
    private lazy var add: NSPopUpButton = {
        let button = NSPopUpButton(frame: .zero, pullsDown: true)
        let menu = NSMenu.workspace()
        menu.addItem(withTitle: L10n.text("添加"), action: nil, keyEquivalent: "")
        menu.command(L10n.text("新建任务") + "…") { [weak self] in
            self?.discardIfNeeded { [weak self] in self?.create() }
        }
        menu.command(L10n.text("导入 ChatGPT 本地任务") + "…") { [weak self] in self?.importTasks() }
        button.menu = menu
        button.setAccessibilityLabel(L10n.text("添加定时任务"))
        return button
    }()
    private let saveFeedback = ReloadFeedback()
    private lazy var save = ToolButton(L10n.text("保存修改"), key: "s") { [weak self] in self?.saveTask() }
    private lazy var conflict = ToolButton(L10n.text("载入最新定义…")) { [weak self] in
        guard let self, let saved else { return }
        discardIfNeeded { [weak self] in self?.edit(saved) }
    }
    private lazy var pauseWhileEditing = ToolButton(L10n.text("暂停当前计划")) { [weak self] in
        if let self, let saved { setEnabled(saved, false) }
    }
    private var saved: ScheduledTask? { model.state?.tasks.first { $0.id == selectedID } }

    init(store: DeviceStore, model: ScheduledTasksModel? = nil) {
        self.model = model ?? ScheduledTasksModel(store: store)
        super.init(nibName: nil, bundle: nil)
    }

    @available(*, unavailable)
    required init?(coder: NSCoder) { fatalError("init(coder:) has not been implemented") }

    deinit { polling?.cancel() }

    private weak var embeddedToolbar: NSStackView?

    func toolbarControls() -> [AuxiliaryToolToolbar.Control] {
        _ = view
        embeddedToolbar?.isHidden = true
        return [.init("refresh", L10n.text("刷新任务与运行记录"), refreshButton), .init("new", L10n.text("添加定时任务"), add)]
    }

    override func loadView() {
        view = NSView()
        refreshButton.observeFeedback(model.refreshFeedback)
        save.observeFeedback(saveFeedback)
        refreshButton.perform = { [weak model] in model?.refresh(manual: true) }
        let header = ToolUI.row(ToolUI.heading(L10n.text("定时任务")), NSView(), refreshButton, add)
        embeddedToolbar = header
        let split = ToolUI.split(left: table.scrollHost(), right: detail, leftWidth: 240, leftMinimum: 200, rightMinimum: 520)
        addChild(split)
        let stack = ToolUI.column([header, issue, split.view])
        ToolUI.pin(stack, in: view, inset: 10)
        for child in [header, issue, split.view] { ToolUI.width(child, in: stack) }
        table.selectionChanged = { [weak self] in
            guard let self else { return }
            let requested = table.selection.first
            renderSelection()
            if requested != selectedID { discardIfNeeded { [weak self] in self?.select(requested) } }
        }
        table.activate = { [weak self] id in
            guard let self, let task = model.state?.tasks.first(where: { $0.id == id }) else { return }
            discardIfNeeded { [weak self] in self?.edit(task) }
        }
        table.contextMenu = { [weak self] in self?.menu($0) }
        let changes = ToolObservation { [weak self] in self?.render() }
        changes.watch(model)
        observation = changes
        render()
    }

    override func viewWillAppear() {
        super.viewWillAppear()
        store.openConversationWindow = { seed in WorkspaceWindows.shared.open(.workspace, seed: seed) }
        store.start()
        polling?.cancel()
        polling = Task { [weak model] in await model?.follow() }
    }

    override func viewDidDisappear() {
        super.viewDidDisappear()
        polling?.cancel()
        polling = nil
    }

    private func renderSelection() {
        table.apply((model.state?.tasks ?? []).map {
            .init(id: $0.id, title: $0.name, detail: $0.listDetail, symbol: $0.status.iconName)
        }, selection: selectedID.map { [$0] } ?? [])
    }

    private func render() {
        if editor == nil, saved == nil {
            selectedID = model.state?.tasks.first?.id
            notice = nil
        }
        renderSelection()
        refreshButton.isEnabled = !model.refreshing && !model.busy
        add.isEnabled = !model.busy
        issue.subviews.forEach { $0.removeFromSuperview() }
        if let error = model.error {
            let text = ToolUI.label(error, lines: 3)
            text.textColor = .systemRed
            text.isSelectable = true
            ToolUI.pin(ToolUI.row(text, ToolButton(L10n.text("关闭提示")) { [weak model] in model?.error = nil }), in: issue)
        } else if let error = model.refreshError {
            ToolUI.pin(ReadFailureView(title: L10n.text("无法读取定时任务"), detail: error, retryDisabled: model.refreshing || model.busy || model.refreshFeedback.phase == .reading) { [weak model] in
                model?.refresh(manual: true)
            }, in: issue)
        }
        issue.isHidden = issue.subviews.isEmpty
        if editor != nil { validateEditor(); return }
        renderOverview()
    }

    private func renderOverview() {
        guard let saved else {
            overview?.removeFromParent()
            overview = nil
            let empty = ToolUI.label(L10n.text("新建定时任务，或导入 ChatGPT 本地任务\n") + Self.schedulingNotice,
                                     secondary: true, lines: 0)
            empty.alignment = .center
            let placeholder = NSView()
            ToolUI.center(empty, in: placeholder, inset: 16)
            ToolUI.replace(detail, with: placeholder)
            return
        }
        let availability = model.state?.availability.first { $0.taskId == saved.id }
        let runs = (model.state?.runs ?? []).filter { $0.taskId == saved.id }
        if let overview, overview.task == saved, overview.availability == availability, overview.notice == notice,
           overview.busy == model.busy {
            overview.applyRuns(runs)
            return
        }
        overview?.removeFromParent()
        let next = ScheduledTaskOverview(task: saved, store: store, availability: availability, notice: notice, busy: model.busy,
                                         request: { [weak self] in self?.perform($0, task: saved) })
        let previous = overview
        overview = next
        addChild(next)
        ToolUI.replace(detail, with: next.view)
        next.keepExpansion(from: previous)
        next.applyRuns(runs)
    }

    private func perform(_ action: ScheduledTaskOverview.Action, task: ScheduledTask) {
        switch action {
        case .edit: edit(task)
        case .setEnabled(let enabled): setEnabled(task, enabled)
        case .delete: confirmDelete(task)
        case .run:
            model.request(.runNow(id: task.id, revision: task.revision)) { [weak self] _ in
                guard let self, selectedID == task.id else { return }
                notice = L10n.text("已加入执行队列。")
                render()
            }
        case .handover:
            ToolUI.confirm(in: view.window, title: L10n.text("确认原宿主停止派发？"),
                           detail: L10n.text("请在 ChatGPT 中暂停任务并处理在途运行。确认交接后，Velune 任务仍保持暂停。"),
                           action: L10n.text("确认已暂停")) { [weak self] in
                self?.model.request(.confirmHandover(id: task.id, revision: task.revision)) { [weak self] _ in
                    guard let self, selectedID == task.id else { return }
                    notice = L10n.text("已确认交接。核对配置后可启用计划。")
                    render()
                }
            }
        }
    }

    func select(_ id: String?) {
        selectedID = id
        notice = nil
        model.error = nil
        editor?.removeFromParent()
        editor = nil
        if isViewLoaded { render() }
    }

    var hasUnsavedChanges: Bool { editor?.hasUnsavedChanges == true }

    func discardIfNeeded(_ perform: @escaping () -> Void) {
        guard hasUnsavedChanges else { perform(); return }
        ToolUI.confirm(in: view.window, title: L10n.text("丢弃尚未保存的修改？"), detail: L10n.text("离开此任务将丢弃草稿。"),
                       action: L10n.text("丢弃修改"), destructive: true, perform: perform)
    }

    private func edit(_ task: ScheduledTask) {
        editor?.removeFromParent()
        overview?.removeFromParent()
        overview = nil
        selectedID = task.id.isEmpty ? nil : task.id
        notice = nil
        let next = ScheduledTaskEditor(task: task, store: store) { [weak self] in
            self?.validateEditor()
            AuxiliaryWindows.shared.notifyQuitEditsChanged()
        }
        editor = next
        addChild(next)
        let cancel = ToolButton(L10n.text("取消"), key: "\u{1b}") { [weak self] in
            self?.discardIfNeeded { [weak self] in self?.select(self?.selectedID) }
        }
        let footer = ToolUI.row(conflict, pauseWhileEditing, NSView(), cancel, save)
        var controls: [NSView] = [next.view]
        if task.id.isEmpty {
            footer.insertArrangedSubview(ToolToggle(L10n.text("创建时启用"), checked: task.status == .active) { [weak next] in next?.enableOnSave($0) }, at: 0)
            controls.append(ToolUI.label(Self.schedulingNotice, secondary: true, lines: 0))
        }
        controls.append(footer)
        let pane = ToolUI.column([ToolUI.heading(task.id.isEmpty ? L10n.text("新建任务") : L10n.text("编辑任务"))] + controls)
        for control in controls { ToolUI.width(control, in: pane) }
        let wrapper = NSView()
        ToolUI.pin(pane, in: wrapper, inset: 10)
        ToolUI.replace(detail, with: wrapper)
        render()
    }

    private func validateEditor() {
        guard let editor, editor.isViewLoaded else { return }
        editor.setBusy(model.busy)
        let stale = !editor.task.id.isEmpty && saved?.revision != editor.task.revision
        save.title = editor.task.id.isEmpty ? L10n.text("创建任务") : L10n.text("保存修改")
        let reason = model.busy ? L10n.text("正在处理定时任务。") : stale ? (saved == nil ? L10n.text("此任务已被移除。") : L10n.text("任务已更改，请先载入最新定义。")) :
            !editor.scheduleReady ? L10n.text("请先检查日程设置并等待预览。") : nil
        ToolUI.availability(save, blocked: reason)
        conflict.isHidden = !stale || saved == nil
        pauseWhileEditing.isHidden = saved?.status != .active
        ToolUI.availability(pauseWhileEditing, blocked: saved.flatMap { statusChangeIssue($0, enabled: false) })
    }

    private func create() {
        edit(ScheduledTask(id: "", revision: 0, name: "", prompt: "",
            rrule: "FREQ=DAILY;BYHOUR=9;BYMINUTE=0;BYSECOND=0", timeZone: TimeZone.current.identifier,
            status: .paused, target: .newConversation(runtimeId: store.enabledRuntimeInstances.first?.id ?? "",
            workingDirectories: [], worktree: false), model: nil, effort: nil, permissionMode: nil,
            notifyOnlyFailures: false, nextRunAtUnixMs: nil, source: nil, issue: nil))
    }

    private func saveTask() {
        validateEditor()
        guard let editor, save.isEnabled else { return }
        let task = editor.task
        let existing = Set(model.state?.tasks.map(\.id) ?? [])
        saveFeedback.begin()
        model.request(.save(task: task), feedback: saveFeedback) { [weak self] state in
            guard let self, self.editor === editor else { return }
            select(task.id.isEmpty ? state.tasks.first { !existing.contains($0.id) }?.id : task.id)
            notice = task.id.isEmpty ? (task.status == .active ? L10n.text("已创建并启用。") : L10n.text("已创建，尚未启用。")) : L10n.text("修改已保存。")
            render()
        }
        validateEditor()
    }

    private func statusChangeIssue(_ task: ScheduledTask, enabled: Bool) -> String? {
        if model.busy { return L10n.text("正在处理定时任务。") }
        if model.state?.tasks.first(where: { $0.id == task.id })?.revision != task.revision ||
            (editor?.task.id == task.id && editor?.task.revision != task.revision) {
            return L10n.text("任务已更改，请先载入最新定义。")
        }
        return enabled ? model.state?.availability.first { $0.taskId == task.id }?.enableIssue : nil
    }

    private func setEnabled(_ task: ScheduledTask, _ enabled: Bool) {
        guard statusChangeIssue(task, enabled: enabled) == nil else { render(); return }
        model.request(.setEnabled(id: task.id, revision: task.revision, enabled: enabled)) { [weak self, weak editor] state in
            guard let self, selectedID == task.id, self.editor === editor,
                  let updated = state.tasks.first(where: { $0.id == task.id }),
                  updated.status == (enabled ? .active : .paused) else { return }
            editor?.applyStatusChange(from: task, to: updated)
            notice = enabled ? L10n.text("计划已启用。") : L10n.text("计划已暂停。已启动的运行继续。")
            render()
        }
    }

    private func confirmDelete(_ task: ScheduledTask) {
        let draft = selectedID == task.id && hasUnsavedChanges ? L10n.text("此任务未保存的修改也会丢弃。") : ""
        ToolUI.confirm(in: view.window, title: L10n.text("删除“{value}”？", task.name),
                       detail: draft + L10n.text("运行记录及已创建的会话会保留，进行中的运行会继续。"),
                       action: L10n.text("删除任务"), destructive: true) { [weak self] in
            self?.model.request(.delete(id: task.id, revision: task.revision)) { [weak self] _ in
                if self?.selectedID == task.id { self?.select(nil) }
            }
        }
    }

    private func importTasks() {
        ToolUI.sheet(in: view.window, size: NSSize(width: 835, height: 622)) { dismiss in
            ScheduledImportController(model: model, dismiss: dismiss) { [weak self] id in
                DispatchQueue.main.async { [weak self] in self?.discardIfNeeded { [weak self] in self?.select(id) } }
            }
        }
    }

    private func menu(_ id: String?) -> NSMenu? {
        guard let id, let task = model.state?.tasks.first(where: { $0.id == id }) else { return nil }
        let menu = NSMenu.workspace()
        menu.command(L10n.text("编辑…"), enabled: !model.busy) { [weak self] in
            self?.discardIfNeeded { [weak self] in self?.edit(task) }
        }
        let enable = task.status != .active
        let issue = statusChangeIssue(task, enabled: enable)
        menu.command(enable ? L10n.text("启用") : L10n.text("暂停"), enabled: issue == nil, help: issue.map(L10n.diagnostic)) { [weak self] in self?.setEnabled(task, enable) }
        menu.divider()
        menu.command(L10n.text("删除…"), enabled: !model.busy) { [weak self] in
            self?.confirmDelete(task)
        }
        return menu
    }
}
