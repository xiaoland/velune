import AppKit
import VeluneBindings

@MainActor final class ScheduledTaskEditor: NSViewController {
    private(set) var task: ScheduledTask
    private var original: ScheduledTask
    var hasUnsavedChanges: Bool { task != original }
    private let store: DeviceStore
    private let changed: () -> Void
    private(set) var scheduleReady = false
    private var catalog: RuntimeModelCatalog = .unread
    private var modelChanges: Task<Void, Never>?
    private var modelRequest = UUID()
    private var keptDirectories: [String] = []
    private var keptWorktree = false
    private var keptConversation = ""
    private var chosenConversation: Conversation?
    private let targetFields = NSView()
    private let modelFields = NSView()
    private var busy = false
    private var disabledControls: [NSControl] = []
    private var disabledEditors: [NSTextView] = []
    private var runtime: String { task.target.runtimeID }
    private var existing: Bool { if case .existingConversation = task.target { true } else { false } }

    init(task: ScheduledTask, store: DeviceStore, changed: @escaping () -> Void) {
        self.task = task
        original = task
        self.store = store
        self.changed = changed
        super.init(nibName: nil, bundle: nil)
    }

    @available(*, unavailable)
    required init?(coder: NSCoder) { fatalError("init(coder:) has not been implemented") }

    deinit { modelChanges?.cancel() }

    override func loadView() {
        let name = ToolField(task.name, placeholder: L10n.text("任务名称")) { [weak self] value in
            self?.task.name = value
            self?.changed()
        }
        name.setAccessibilityLabel(L10n.text("任务名称"))
        let prompt = ToolUI.text(task.prompt, editable: true) { [weak self] value in
            self?.task.prompt = value
            self?.changed()
        }
        prompt.setAccessibilityLabel(L10n.text("任务指令"))
        let text = prompt.scrollHost()
        text.heightAnchor.constraint(equalToConstant: 125).isActive = true
        let schedule = ScheduleEditor(task: task, store: store) { [weak self] rule, zone, ready in
            guard let self else { return }
            task.rrule = rule
            task.timeZone = zone
            scheduleReady = ready
            changed()
        }
        addChild(schedule)
        let content = ToolUI.column([ToolUI.heading(L10n.text("任务指令")), name, text, ToolUI.heading(L10n.text("日程")), schedule.view,
                                    ToolUI.heading(L10n.text("执行目标")), targetFields, ToolUI.heading(L10n.text("模型与权限")), modelFields,
                                    ToolToggle(L10n.text("仅失败时通知"), checked: task.notifyOnlyFailures) { [weak self] value in
            self?.task.notifyOnlyFailures = value
            self?.changed()
        }], spacing: 12)
        for field in [name, text, schedule.view, targetFields, modelFields] { ToolUI.width(field, in: content) }
        view = ToolUI.scroll(content, inset: 12)
        renderTarget()
        loadModels()
        let changes = store.dataChanges([.runtimeModels])
        modelChanges = Task { [weak self] in
            for await _ in changes {
                guard let self else { return }
                loadModels(mode: .observe)
            }
        }
    }

    func applyStatusChange(from requested: ScheduledTask, to updated: ScheduledTask) {
        // Only the direct status change on our own definition may advance a draft's revision.
        guard original.id == requested.id, original.revision == requested.revision,
              updated.revision == requested.revision + 1 else { return }
        func withStatus(_ definition: ScheduledTask) -> ScheduledTask {
            var value = definition
            value.revision = updated.revision
            value.status = updated.status
            value.nextRunAtUnixMs = updated.nextRunAtUnixMs
            value.issue = updated.issue
            return value
        }
        guard withStatus(original) == updated else { return }
        task = withStatus(task)
        original = updated
    }

    func enableOnSave(_ enabled: Bool) {
        task.status = enabled ? .active : .paused
        changed()
    }

    func setBusy(_ value: Bool) {
        guard busy != value else { return }
        busy = value
        if value {
            if let responder = view.window?.focusedControl, responder.isDescendant(of: view) {
                view.window?.makeFirstResponder(nil)
            }
            disableEditing(in: view)
        } else {
            for control in disabledControls { control.isEnabled = true }
            for editor in disabledEditors { editor.isEditable = true }
            disabledControls.removeAll()
            disabledEditors.removeAll()
        }
    }

    private func disableEditing(in root: NSView) {
        if let control = root as? NSControl, control.isEnabled {
            control.isEnabled = false
            disabledControls.append(control)
        }
        if let editor = root as? NSTextView, editor.isEditable {
            editor.isEditable = false
            disabledEditors.append(editor)
        }
        for child in root.subviews { disableEditing(in: child) }
    }

    private func renderTarget() {
        var runtimes = store.runtimeInstances.map { ($0.id, $0.name + (store.availability(of: $0).executionEnabled ? "" : L10n.text("（已停用）"))) }
        if !runtimes.contains(where: { $0.0 == runtime }) { runtimes.insert((runtime, L10n.text("请选择代理")), at: 0) }
        let choices = runtimes
        let agent = ToolPicker(choices.map(\.1), selected: choices.firstIndex { $0.0 == runtime } ?? 0) { [weak self] index in
            self?.changeRuntime(choices[index].0)
        }
        let context = ToolPicker([L10n.text("每次新建会话"), L10n.text("继续已有会话")], selected: existing ? 1 : 0) { [weak self] index in
            self?.changeContext(index == 1)
        }
        var fields: [(String, NSView)] = [(L10n.text("代理"), agent), (L10n.text("上下文"), context)]
        switch task.target {
        case .newConversation(_, let directories, let worktree):
            for index in directories.indices {
                let directory = ToolField(directories[index], placeholder: L10n.text("执行设备上的绝对路径")) { [weak self] path in
                    guard let self, case .newConversation(_, var paths, _) = task.target, paths.indices.contains(index) else { return }
                    paths[index] = path
                    setDirectories(paths)
                }
                directory.setAccessibilityLabel(L10n.text("工作目录 {value}", index + 1))
                let remove = WorkspaceActionButton(symbol: "minus.circle", label: L10n.text("移除此目录"))
                remove.perform = { [weak self] in
                    guard let self, case .newConversation(_, var paths, _) = task.target, paths.indices.contains(index) else { return }
                    paths.remove(at: index)
                    setDirectories(paths)
                    renderTarget()
                }
                fields.append((index == 0 ? L10n.text("工作目录") : "", ToolUI.row(directory, remove)))
            }
            fields.append(("", ToolUI.row(ToolButton(L10n.text("添加目录…")) { [weak self] in self?.addDirectory() }, NSView())))
            fields.append(("", ToolToggle(L10n.text("每次创建独立 Git 工作树"), checked: worktree) { [weak self] value in
                guard let self, case .newConversation(_, let paths, _) = task.target else { return }
                task.target = .newConversation(runtimeId: runtime, workingDirectories: paths, worktree: value)
                changed()
            }))
        case .existingConversation(_, let id):
            let title = chosenConversation.flatMap { $0.id == id ? $0.title : nil }
                ?? store.conversations.first { $0.id == id }?.title ?? (id.isEmpty ? L10n.text("尚未选择会话") : L10n.text("已选择的会话"))
            let choose = ToolButton(L10n.text("选择会话…")) { [weak self] in self?.pickConversation() }
            fields.append((L10n.text("会话"), ToolUI.row(ToolUI.label(title), NSView(), choose)))
        }
        targetFields.subviews.forEach { $0.removeFromSuperview() }
        ToolUI.pin(ToolUI.form(fields), in: targetFields)
    }

    private var runtimeType: RuntimeTypeDescriptor? {
        let type = store.runtimeInstances.first { $0.id == runtime }?.typeId
        return store.runtimeTypes.first { $0.id == type }
    }

    private var executionChoice: NextTurn {
        let choice = TurnChoice(model: task.model, effort: task.effort, permissionMode: task.permissionMode)
        return resolveObservedNextTurn(input: NextTurnInput(runtimeId: runtime, runtimeType: runtimeType,
            providers: store.gateway.providers, catalog: nil, conversationRuntimeId: nil,
            modelRecordKey: nil, kept: nil, runtimeChoices: nil, newConversation: .chosen(choice: choice), routes: store.gateway.routes), observation: catalog.planningObservation)
    }

    private func renderModels() {
        let next = executionChoice
        var models: [(String, ModelSelection?)] = [(L10n.text("代理默认"), nil)]
            + next.models.map { ($0.name, $0.selection) }
        if let model = next.choice.model ?? task.model, !models.contains(where: { $0.1 == model }) {
            let title = switch next.modelUnavailableReason {
            case .providerDisabled, .routeDisabled: L10n.text("{value}（已停用）", model.scheduleName)
            case .noAvailableMembers: L10n.text("{value}（无可用成员）", model.scheduleName)
            case .missing, nil: next.chosenModelUnavailable ? L10n.text("{value}（当前不可用）", model.scheduleName) : L10n.text("已选模型，尚未确认")
            }
            models.append((title, model))
        }
        let choices = models
        let model = ToolPicker(choices.map(\.0), selected: choices.firstIndex { $0.1 == (next.choice.model ?? task.model) } ?? 0) { [weak self] index in
            guard let self else { return }
            task.model = choices[index].1
            if let effort = task.effort, !executionChoice.efforts.contains(effort) { task.effort = nil }
            renderModels()
            changed()
        }
        var fields: [(String, NSView)] = [(L10n.text("模型"), model)]
        if next.modelUnavailable != nil, next.modelUnavailableReason != .missing {
            let message = switch next.modelUnavailableReason {
            case .providerDisabled: L10n.text("定时任务模型属于已停用的提供商。")
            case .routeDisabled: L10n.text("定时任务模型路由已停用。")
            case .noAvailableMembers: L10n.text("定时任务模型路由没有可用成员。")
            case .missing, nil: ""
            }
            if !message.isEmpty {
                let object = store.disabledManagedObject(for: next.modelUnavailable, reason: next.modelUnavailableReason)
                let warning = ToolUI.label(message, secondary: true)
                if let object {
                    let enable = ToolButton(object.enableTitle) { object.enable(on: self.store) }
                    fields.append(("", ToolUI.row(warning, NSView(), enable)))
                } else {
                    fields.append(("", warning))
                }
            }
        }
        if let caption = catalog.caption {
            fields.append(("", ToolUI.label(caption, secondary: true)))
            if catalog.failure != nil {
                fields.append(("", ToolButton(L10n.text("重试")) { [weak self] in self?.loadModels(mode: .refresh) }))
            }
        }
        if !next.chosenModelUnavailable, !next.efforts.isEmpty {
            let levels = [nil] + next.efforts.map(Optional.some)
            let current = task.effort ?? (existing ? nil : next.effectiveEffort)
            let effort = ToolPicker(levels.map { $0 ?? L10n.text("发送前确定") }, selected: levels.firstIndex(of: current) ?? 0) { [weak self] index in
                self?.task.effort = levels[index]
                self?.changed()
            }
            fields.append((L10n.text("推理强度"), effort))
        } else if let effort = task.effort { fields.append((L10n.text("已保存的推理强度"), ToolUI.label(effort))) }
        let permissions = runtimeType?.permissionModes ?? []
        if !permissions.isEmpty || task.permissionMode != nil {
            var options: [(String, String?)] = [(existing ? L10n.text("沿用当前") : L10n.text("代理默认"), nil)] + permissions.map { ($0.localizedLabel, $0.id) }
            if let value = task.permissionMode, !options.contains(where: { $0.1 == value }) {
                options.append((L10n.text("{value}（当前不可用）", value), value))
            }
            let choices = options
            let permission = ToolPicker(choices.map(\.0), selected: choices.firstIndex { $0.1 == task.permissionMode } ?? 0) { [weak self] index in
                self?.task.permissionMode = choices[index].1
                self?.renderModels()
                self?.changed()
            }
            fields.append((L10n.text("权限"), permission))
            if let mode = permissions.first(where: { $0.id == task.permissionMode }) {
                fields.append(("", ToolUI.label(mode.localizedDetail, secondary: true, lines: 0)))
            }
        }
        modelFields.subviews.forEach { $0.removeFromSuperview() }
        ToolUI.pin(ToolUI.form(fields), in: modelFields)
        if busy { disableEditing(in: modelFields) }
    }

    private func loadModels(mode: RuntimeModelReadMode = .automatic) {
        let id = runtime
        let request = UUID()
        modelRequest = request
        let conversation: String? = if case .existingConversation(_, let id) = task.target { id } else { nil }
        renderModels()
        store.readModelCatalog(runtimeID: id, conversationID: conversation, mode: mode, previous: catalog) { [weak self] result in
            guard let self, runtime == id, modelRequest == request else { return }
            catalog = result
            renderModels()
        }
    }

    private func changeRuntime(_ id: String) {
        guard id != runtime else { return }
        catalog = .unread
        switch task.target {
        case .newConversation(_, let paths, let worktree): task.target = .newConversation(runtimeId: id, workingDirectories: paths, worktree: worktree)
        case .existingConversation(_, let conversation): task.target = .existingConversation(runtimeId: id, conversationId: conversation)
        }
        task.model = nil
        task.effort = nil
        task.permissionMode = nil
        renderTarget()
        loadModels()
        changed()
    }

    private func changeContext(_ value: Bool) {
        guard value != existing else { return }
        switch task.target {
        case .newConversation(_, let paths, let worktree): keptDirectories = paths; keptWorktree = worktree
        case .existingConversation(_, let id): keptConversation = id
        }
        task.target = value
            ? .existingConversation(runtimeId: runtime, conversationId: keptConversation)
            : .newConversation(runtimeId: runtime, workingDirectories: keptDirectories, worktree: keptWorktree)
        catalog = .unread
        renderTarget()
        loadModels()
        changed()
    }

    private func setDirectories(_ paths: [String]) {
        guard case .newConversation(_, _, let worktree) = task.target else { return }
        task.target = .newConversation(runtimeId: runtime, workingDirectories: paths, worktree: worktree)
        changed()
    }

    private func addDirectory() {
        guard case .newConversation(_, let paths, _) = task.target else { return }
        if store.location(ofAgent: runtime) != .local {
            setDirectories(paths + [""])
            renderTarget()
            return
        }
        guard let window = view.window, NSApp.activationPolicy() != .prohibited else { return }
        let panel = NSOpenPanel()
        panel.canChooseFiles = false
        panel.canChooseDirectories = true
        panel.allowsMultipleSelection = true
        panel.beginSheetModal(for: window) { [weak self] result in
            guard let self, result == .OK else { return }
            setDirectories(paths + panel.urls.map(\.path).filter { !paths.contains($0) })
            renderTarget()
        }
    }

    private func pickConversation() {
        ToolUI.sheet(in: view.window, size: NSSize(width: 600, height: 440)) { dismiss in
            ScheduledConversationPicker(store: store, dismiss: dismiss) { [weak self] conversation in
                guard let self else { return }
                chosenConversation = conversation
                keptConversation = conversation.id
                task.target = .existingConversation(runtimeId: runtime, conversationId: conversation.id)
                catalog = .unread
                renderTarget()
                loadModels()
                changed()
            }
        }
    }
}
