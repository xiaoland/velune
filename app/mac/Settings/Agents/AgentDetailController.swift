import AppKit
import Combine
import VeluneBindings

extension RuntimeInstance {
    /// Cohub runs imported Space Harnesses. Velune can enable or remove the import.
    var isCohubRuntimeAgent: Bool { settings["cohubAgentOf"] != nil }
}

@MainActor
final class AgentDetailController: NSViewController {
    struct Row: Equatable {
        let agent: NetworkAgent
        var instance: RuntimeInstance { agent.instance }
        let type: String
        var environment: String { agent.location }
        let health: HarnessExecutableHealth?
        let binding: AgentHarnessBindingSummary?
        let descriptor: RuntimeTypeDescriptor?
        var needsBinding: Bool { binding == .legacyUnresolved }

        var issue: String? {
            if needsBinding { return L10n.text("请选择运行环境以修复代理绑定。") }
            if case .unavailable(let reason, _, _, _, _)? = health { return reason.descriptionForSettings }
            return nil
        }

        var entry: ToolTable.Row {
            let state: String?
            if !instance.enabled { state = L10n.text("已停用") }
            else if issue != nil { state = L10n.text("需要处理") }
            else { state = nil }
            let help = [instance.name, type, agent.route, state, issue].compactMap { $0 }.joined(separator: "\n")
            let symbol = !instance.enabled ? "pause.circle" : issue == nil ? "terminal" : "exclamationmark.triangle"
            return ToolTable.Row(id: agent.key.rowID, title: instance.name, detail: environment,
                                 symbol: symbol, muted: !instance.enabled, help: help)
        }
    }

    let store: DeviceStore
    weak var browser: AgentSettingsController?
    private(set) var selectedRow: Row?
    var selected: RuntimeInstance? { selectedRow?.instance }
    let form = SettingsFormView(style: .inspector)
    private var resources: ResourceTargetsController?
    private lazy var addResource: ToolButton = SettingsControls.button(L10n.text("添加…")) { [weak self] in
        guard let self else { return }
        resources?.addResource(from: addResource)
    }
    private var displayed: Row?
    private let recovery = NSStackView()
    private var detection: UUID?
    private let detectionFeedback = ReloadFeedback()
    private let retryFeedback = ReloadFeedback()
    var editControls: [(control: NSControl, help: String?)] = []
    var inlineErrors: [String: [InlineField: String]] = [:]
    var homeEdit: (agentID: String, text: String)?
    var models: RuntimeModelCatalog?
    var modelRequest: UUID?
    private var modelChanges: Task<Void, Never>?
    var editorDetails: AgentEditorDetails?
    var detailsRequest: UUID?
    #if VELUNE_DEV_CHECKS
    var presentForCheck: ((RuntimeEditorController) -> Void)?
    #endif
    private var displayedRevision: UInt64?
    private lazy var toggle = SettingsSwitch(L10n.text("启用此代理"), value: false) { [weak self] _ in
        if let self, let instance = selected { toggleEnabled(instance) }
    }

    init(store: DeviceStore) {
        self.store = store
        super.init(nibName: nil, bundle: nil)
    }

    @available(*, unavailable)
    required init?(coder: NSCoder) { fatalError("init(coder:) has not been implemented") }

    override func loadView() {
        toggle.setAccessibilityIdentifier("settings-agent-enabled")
        recovery.orientation = .vertical
        recovery.alignment = .width
        recovery.isHidden = true
        view = SettingsInspector.scroll(form)
        let changes = store.dataChanges([.runtimeModels])
        modelChanges = Task { [weak self] in
            for await _ in changes {
                guard let self else { return }
                if let agent = selected, models != nil { loadModels(agent, mode: .observe) }
            }
        }
    }

    deinit { modelChanges?.cancel() }

    func show(_ row: Row) {
        selectedRow = row
        updateActions()
    }

    func updateActions() {
        if selectedRow != displayed || displayedRevision != store.configurationRevision || form.arrangedSubviews.isEmpty {
            showDetail(selectedRow)
        }
        if let selected {
            toggle.state = selected.enabled ? .on : .off
            ToolUI.availability(toggle, blocked: toggleUnavailable(selected), help: L10n.text("启用后可读取历史并创建和执行任务。"))
        }
        let reason = editUnavailable(selected)
        for (control, help) in editControls {
            ToolUI.availability(control, blocked: reason, help: help)
        }
    }

    func editUnavailable(_ instance: RuntimeInstance?) -> String? {
        guard let instance else { return L10n.text("请选择要编辑的代理。") }
        if instance.isCohubRuntimeAgent { return L10n.text("此代理的设置在 Cohub 中管理。") }
        if store.isUpdatingAgents { return L10n.text("正在更新代理配置。") }
        return nil
    }

    func showDetail(_ row: Row?) {
        let changedAgent = displayed?.instance.id != row?.instance.id
        let changedExecution = changedAgent || displayed?.binding != row?.binding || displayed?.instance.typeId != row?.instance.typeId
        let changedDetails = changedExecution || displayed?.instance.settings != row?.instance.settings
        if displayed?.instance != row?.instance || displayed?.environment != row?.environment { dismissRecovery() }
        if changedAgent { homeEdit = nil }
        if changedExecution {
            resources?.removeFromParent()
            resources = nil
            models = nil
            modelRequest = nil
        }
        if changedDetails {
            detailsRequest = nil
            editorDetails = nil
        }
        displayed = row
        displayedRevision = store.configurationRevision
        editControls.removeAll()
        let window = form.window
        let first = window?.firstResponder as? NSControl
        let focus = first?.isDescendant(of: form) == true ? first?.accessibilityIdentifier() : nil
        form.clear()
        if changedAgent { form.enclosingScrollView?.contentView.scroll(to: .zero) }
        guard let row else {
            form.section(L10n.text("暂无代理"))
            form.note(L10n.text("点按 ＋ 添加代理，或用导入向导查找已安装的代理。"))
            return
        }
        let instance = row.instance
        let versions: [String]
        if case .available(let programs)? = row.health { versions = programs.filter { $0.field != .nodeBinary }.compactMap(\.version) }
        else { versions = [] }
        let program = versions.first.map { L10n.text("版本 {value}", $0) } ?? row.type
        let subtitle = program == instance.name ? nil : program
        let title = settingsIdentityHeading(instance.name, subtitle: subtitle, compact: true, style: form.style)
        let header = ToolUI.row(title, toggle)
        header.distribution = .fill
        form.header(header)
        addInlineError(.enabled, agent: instance)
        if let issue = row.issue {
            let status = form.warning(issue, id: "runtime-health-\(instance.id)", action: recoveryAction(for: row))
            status.isSelectable = true
            form.add(recovery)
        }
        if instance.isCohubRuntimeAgent {
            form.note(L10n.text("此代理的设置在 Cohub 中管理。"))
        } else {
            addSessionSettings(row)
            addExecutionSettings(row)
        }
        if !instance.isCohubRuntimeAgent {
            addResource.setAccessibilityIdentifier("agent-add-resource")
            addResource.setAccessibilityLabel(L10n.text("添加资源…"))
            addResource.toolTip = L10n.text("添加资源…")
            form.section(L10n.text("资源"), trailing: row.needsBinding ? nil : addResource)
            if !row.needsBinding {
                if resources == nil, let browser {
                    let targets = ResourceTargetsController(network: browser.resources, agent: row.agent.key)
                    addChild(targets)
                    resources = targets
                }
                if let resources { form.add(resources.view) }
            }
            let link = SettingsLink(L10n.text("打开资源库"), symbol: "arrow.up.right") { [store] in
                AuxiliaryWindows.shared.showResourceLibrary(runtime: instance.id, on: store)
            }
            form.add(link)
        }
        if row.issue == nil { form.add(recovery) }
        if !changedAgent, let focus, let replacement = editControls.first(where: { $0.control.accessibilityIdentifier() == focus })?.control,
           replacement.acceptsFirstResponder,
           window?.firstResponder == nil || window?.firstResponder === first || window?.firstResponder === window {
            window?.makeFirstResponder(replacement)
        }
        if changedDetails && !instance.isCohubRuntimeAgent { loadEditorDetails(row) }
        if models == nil, instance.enabled, !instance.isCohubRuntimeAgent, !row.needsBinding {
            loadModels(instance, mode: .automatic)
        }
    }

    private func loadEditorDetails(_ row: Row) {
        guard !store.isPreview, !row.needsBinding else { return }
        let managed: Bool
        if case .bound(_, .managed) = row.binding { managed = true } else { managed = false }
        guard managed || row.descriptor?.launchOptions == true else { return }
        let ticket = UUID()
        detailsRequest = ticket
        store.loadAgentEditorDetails(for: AgentID(row.instance.id)) { [weak self] result in
            DispatchQueue.main.async {
                guard let self, self.detailsRequest == ticket, let selectedRow = self.selectedRow else { return }
                if case .success(let details) = result {
                    self.editorDetails = details
                    let editingPath = self.editControls.contains { $0.control.accessibilityIdentifier() == "settings-agent-home-path"
                        && ($0.control as? NSTextField)?.currentEditor() != nil }
                    guard !editingPath else { return }
                    self.showDetail(selectedRow)
                    self.updateActions()
                }
            }
        }
    }

    private func recoveryAction(for row: Row) -> NSButton? {
        let instance = row.instance
        guard let health = row.health else { return nil }
        if case .unavailable(.authenticationRequired, _, _, _, _) = health,
           row.descriptor?.runtimeAuthentication == true && !instance.isCohubRuntimeAgent {
            return SettingsControls.button(L10n.text("登录…")) { [weak self] in self?.edit(instance, page: .account) }
        }
        if let field = health.redetectField, canRedetect(instance, field: field) {
            let button = SettingsControls.button(L10n.text("重新检测")) { [weak self] in
                self?.redetect(instance.id, field: field)
            }
            button.observeFeedback(detectionFeedback)
            button.setAccessibilityIdentifier("runtime-health-redetect-\(instance.id)")
            return button
        }
        if case .unavailable(_, let actions, _, _, _) = health, actions.contains(.retry) {
            let button = SettingsControls.button(L10n.text("重试")) { [weak self] in
                guard let self else { return }
                store.retryConfiguration(feedback: retryFeedback)
            }
            button.observeFeedback(retryFeedback)
            return button
        }
        return nil
    }

    private func canRedetect(_ instance: RuntimeInstance, field: ExecutableField) -> Bool {
        !instance.isCohubRuntimeAgent &&
            store.runtimeTypes.first { $0.id == instance.typeId }?.fields.contains {
                $0.key == field.settingKey && $0.executableDiscovery != nil
            } == true
    }

    func showExecutableStatus(_ id: String, field: ExecutableField?, signIn: Bool = false) {
        _ = view
        if let runtime = store.runtimeInstances.first(where: { $0.id == id }) {
            if let field, canRedetect(runtime, field: field) {
                redetect(id, field: field)
            } else if signIn {
                edit(runtime, page: .account)
            }
        }
    }

    private func showRecovery(_ content: NSView?) {
        for old in recovery.arrangedSubviews { old.removeFromSuperview() }
        if let content { recovery.addArrangedSubview(content) }
        recovery.isHidden = content == nil
        if content != nil {
            form.layoutSubtreeIfNeeded()
            recovery.scrollToVisible(recovery.bounds)
        }
    }

    private func dismissRecovery() {
        detection = nil
        detectionFeedback.reset()
        retryFeedback.reset()
        showRecovery(nil)
    }

    private func redetect(_ id: String, field: ExecutableField) {
        guard let runtime = selected, runtime.id == id, detection == nil else { return }
        let requested = UUID()
        detection = requested
        detectionFeedback.begin()
        showRecovery(ToolUI.label(L10n.text("探测中…"), secondary: true))
        store.redetectExecutable(runtime, field: field) { [weak self] result in
            guard let self, detection == requested else { return }
            detection = nil
            detectionFeedback.finish(succeeded: (try? result.get()) != nil)
            switch result {
            case .failure(let error):
                showRecovery(ReadFailureView(title: L10n.text("检测程序失败"), detail: L10n.diagnostic(error.localizedDescription)) { [weak self] in
                    self?.redetect(id, field: field)
                })
            case .success(let candidates):
                showRecovery(ExecutableCandidatesView(candidates: candidates, dismiss: { [weak self] in self?.dismissRecovery() }) { [weak self] path in
                    guard let self, let current = store.runtimeInstances.first(where: { $0.id == id }),
                          current == runtime else { self?.dismissRecovery(); return }
                    var updated = runtime
                    updated.settings[field.settingKey] = path
                    dismissRecovery()
                    store.saveAgent(updated) { [weak self] result in
                        if case .success = result { self?.store.refreshConversations() }
                    }
                })
            }
        }
    }

    private func toggleUnavailable(_ instance: RuntimeInstance) -> String? {
        if !instance.enabled && store.agentSummaries.first(where: { $0.id == instance.id })?.runtimeBinding == .legacyUnresolved {
            return L10n.text("请选择运行环境以修复代理绑定。")
        }
        return store.isUpdatingAgents ? L10n.text("正在更新代理配置。") : nil
    }

    private func toggleEnabled(_ instance: RuntimeInstance) {
        var updated = instance
        updated.enabled.toggle()
        store.saveAgent(updated) { [weak self] result in
            self?.finishInlineSave(.enabled, agentID: instance.id, result: result)
        }
    }

    func menu(for instance: RuntimeInstance) -> NSMenu {
        let menu = NSMenu()
        menu.autoenablesItems = false
        menu.addItem(item(L10n.text("编辑…"), reason: editUnavailable(instance)) { [weak self] in self?.edit(instance) })
        if !instance.isCohubRuntimeAgent {
            menu.addItem(item(L10n.text("打开资源库")) { [store] in AuxiliaryWindows.shared.showResourceLibrary(runtime: instance.id, on: store) })
        }
        menu.addItem(item(instance.enabled ? L10n.text("停用") : L10n.text("启用"), reason: toggleUnavailable(instance)) { [weak self] in
            self?.toggleEnabled(instance)
        })
        menu.addItem(.separator())
        menu.addItem(item(L10n.text("删除…")) { [weak self] in self?.confirmDeletion(instance) })
        return menu
    }

    private func item(_ title: String, reason: String? = nil, _ action: @escaping () -> Void) -> AgentMenuItem {
        let item = AgentMenuItem(title, perform: action)
        item.isEnabled = reason == nil
        item.toolTip = reason
        item.setAccessibilityHelp(reason)
        return item
    }

    func edit(_ instance: RuntimeInstance?, page: RuntimeEditorController.Page = .program) {
        if let instance, editUnavailable(instance) != nil { return }
        let editor = RuntimeEditorController(store: store, instance: instance, page: instance == nil ? .setup : page, onSaved: { [weak self] saved in
            self?.browser?.refresh(selecting: saved.id)
        })
        #if VELUNE_DEV_CHECKS
        if let presentForCheck { presentForCheck(editor); return }
        #endif
        SettingsControls.sheet(self, editor, title: instance == nil ? L10n.text("添加代理") : page.title)
    }

    func confirmDeletion(_ instance: RuntimeInstance) {
        ToolUI.confirm(in: view.window, title: L10n.text("删除「{value}」？", instance.name),
            detail: instance.isCohubRuntimeAgent ? L10n.text("Cohub 中的会话和运行时会保留，之后可以重新导入。") : L10n.text("原生会话、资源和配置文件会保留。"),
            action: L10n.text("删除"), destructive: true) { [weak self] in self?.store.deleteRuntimeInstance(id: instance.id) }
    }

}

@MainActor
private final class AgentMenuItem: NSMenuItem {
    private let perform: () -> Void

    init(_ title: String, perform: @escaping () -> Void) {
        self.perform = perform
        super.init(title: title, action: #selector(invoke), keyEquivalent: "")
        target = self
    }

    @available(*, unavailable)
    required init(coder: NSCoder) { fatalError("init(coder:) has not been implemented") }

    @objc private func invoke() { perform() }
}
