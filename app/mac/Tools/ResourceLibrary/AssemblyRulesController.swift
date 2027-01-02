import AppKit
import VeluneBindings

/// Preview a new session, edit shared rules or inspect the running session on one node.
@MainActor final class AssemblyRulesController: NSViewController {
    private let source: LibraryNode
    private var library: ResourceLibraryModel { source.library }
    private let resourceID: String?
    private let runtimeID: String?
    private let panel = NSView()
    private let tabs = NSSegmentedControl(labels: [L10n.text("启动预览"), L10n.text("使用条件"), L10n.text("当前会话")],
                                          trackingMode: .selectOne, target: nil, action: nil)
    private lazy var preview = AssemblyPreviewController(source: source, model: model, runtimeID: runtimeID)
    private var rulesView: NSView!
    private lazy var editSelected = ToolButton(L10n.text("编辑…")) { [weak self] in
        guard let self, let id = table.selection.first, let rule = model.rules.first(where: { "rule:" + $0.id == id }) else { return }
        edit(rule)
    }
    private let model: ResourceAssemblyModel
    private let dismiss: () -> Void
    private let table = ToolTable(label: L10n.text("装配规则"))
    private let status = ToolUI.label(secondary: true)
    private let failure = ToolUI.label(secondary: false, lines: 0)
    private var observation: ToolObservation?
    private lazy var add = ToolButton(L10n.text("新建装配规则")) { [weak self] in self?.edit(nil) }
    private lazy var loadedView = LoadedResourcesController(model: model)

    static func show(source: LibraryNode, runtimeID: String? = nil, resourceID: String? = nil, in window: NSWindow?) {
        ToolUI.sheet(in: window, size: NSSize(width: 700, height: 590)) { dismiss in
            AssemblyRulesController(source: source, runtimeID: runtimeID, resourceID: resourceID, dismiss: dismiss)
        }
    }

    init(source: LibraryNode, runtimeID: String?, resourceID: String?, dismiss: @escaping () -> Void) {
        self.source = source
        self.runtimeID = runtimeID
        self.resourceID = resourceID
        model = ResourceAssemblyModel(transport: source.store.transport, store: source.store)
        self.dismiss = dismiss
        super.init(nibName: nil, bundle: nil)
    }

    @available(*, unavailable)
    required init?(coder: NSCoder) { fatalError("init(coder:) has not been implemented") }

    private func kindName(_ kind: String) -> String {
        library.catalog.runtimes.first { $0.kind == kind }?.name ?? kind
    }

    override func loadView() {
        view = NSView()
        let hint = ToolUI.label(L10n.text("手动设置优先。条件越多，规则越优先。条件数相同时优先停用。"), secondary: true, lines: 0)
        failure.textColor = .systemRed
        table.detailLines = 2
        table.activate = { [weak self] id in self?.edit(self?.model.rules.first { "rule:" + $0.id == id }) }
        table.contextMenu = { [weak self] id in
            guard let self, let id, let rule = model.rules.first(where: { "rule:" + $0.id == id }) else { return nil }
            let menu = NSMenu.workspace()
            menu.command(L10n.text("编辑…")) { [weak self] in self?.edit(rule) }
            menu.command(L10n.text("删除…"), enabled: !model.isWorking) { [weak self] in self?.confirmDelete(rule) }
            return menu
        }
        let done = ToolButton(L10n.text("完成"), key: "\r") { [weak self] in self?.dismiss() }
        let scroll = table.scrollHost()
        table.selectionChanged = { [weak self] in self?.render() }
        let actions = ToolUI.row(add, editSelected, NSView())
        let rules = ToolUI.column([hint, status, scroll, actions], spacing: 10)
        for child in [hint, status, scroll, actions] { ToolUI.width(child, in: rules) }
        rulesView = rules
        tabs.target = self
        tabs.action = #selector(switchTab)
        tabs.selectedSegment = resourceID == nil ? 0 : 1
        let top = ToolUI.row(tabs, NSView(), ToolUI.label(source.name, secondary: true))
        let stack = ToolUI.column([top, failure, panel, ToolUI.row(NSView(), done)], spacing: 12)
        ToolUI.pin(stack, in: view, inset: 16)
        for child in stack.arrangedSubviews { ToolUI.width(child, in: stack) }
        addChild(loadedView)
        addChild(preview)
        preview.edit = { [weak self] rule, id, condition in self?.edit(rule, id: id, condition: condition) }
        switchTab()
        let changes = ToolObservation { [weak self] in self?.render() }
        changes.watch(model)
        changes.watch(library)
        observation = changes
        render()
    }

    override func viewWillAppear() {
        super.viewWillAppear()
        model.reload()
    }

    @objc private func switchTab() {
        switch tabs.selectedSegment {
        case 0: ToolUI.replace(panel, with: preview.view)
        case 1: ToolUI.replace(panel, with: rulesView)
        default: ToolUI.replace(panel, with: loadedView.view)
        }
    }

    private func render() {
        guard isViewLoaded else { return }
        let filtered = model.rules.filter { rule in
            guard let resourceID else { return true }
            guard rule.templateIds.contains(resourceID) else { return false }
            guard let runtimeID else { return true }
            return rule.condition.applies(to: runtimeID, kind: library.catalog.runtimes.first { $0.runtimeId == runtimeID }?.kind,
                                          device: source.node.id)
        }
        table.apply(filtered.map { rule in
            let names = library.catalog.summaries.filter { rule.templateIds.contains($0.id) }.map(\.displayName)
            let condition = rule.condition.summary(kindName: kindName)
            let resources = names.joined(separator: L10n.text("、"))
            let full = [condition, resources].joined(separator: "\n")
            let detail = names.count == 1 && (resources == rule.name || resourceID != nil) ? condition : full
            return .init(id: "rule:" + rule.id, title: rule.name, detail: detail, trailing: rule.effect.title, help: full)
        })
        let name = library.catalog.summaries.first { $0.id == resourceID }?.displayName
        status.stringValue = [name, filtered.isEmpty ? L10n.text("还没有装配规则") : nil].compactMap { $0 }.joined(separator: L10n.text("，"))
        status.isHidden = status.stringValue.isEmpty
        failure.stringValue = model.failure ?? ""
        failure.isHidden = model.failure == nil
        add.isEnabled = !model.isWorking
        editSelected.isEnabled = !model.isWorking && !table.selection.isEmpty
    }

    private func edit(_ rule: AssemblyRule?, id: String? = nil, condition: AssemblyCondition? = nil) {
        if let rule, RelatedEditorWindows.shared.showIfOpen(.init(kind: .rule, peer: source.peer, id: rule.id)) { return }
        ToolUI.sheet(in: view.window, size: AssemblyRuleEditor.sheetSize) { [self] close in
            let runtime = library.catalog.runtimes.first { $0.runtimeId == runtimeID }
            let initial = runtime.map {
                AssemblyCondition(project: nil, agentKind: $0.kind, provider: nil, model: nil, device: nil, runtimeId: $0.runtimeId)
            }
            return AssemblyRuleEditor(source: source, model: model, rule: rule, preselect: id ?? resourceID,
                                      seed: condition ?? initial, dismiss: close)
        }
    }

    private func confirmDelete(_ rule: AssemblyRule) {
        rule.confirmDeletion(in: view.window) { [weak model] in model?.delete(rule.id) {} }
    }
}

private extension AssemblyRule {
    @MainActor func confirmDeletion(in window: NSWindow?, perform: @escaping () -> Void) {
        ToolUI.confirm(in: window, title: L10n.text("删除“{value}”？", name),
                       detail: L10n.text("已打开的会话不受影响，下次启动时按剩余规则重新求值。"),
                       action: L10n.text("删除"), destructive: true, perform: perform)
    }
}

/// One rule: a name, what it does, the conditions it applies under, and the resources it affects.
@MainActor final class AssemblyRuleEditor: NSViewController, RelatedEditor {
    static let sheetSize = NSSize(width: 590, height: 600)
    var isSaving: Bool { model.isWorking }
    private let library: ResourceLibraryModel
    private let model: ResourceAssemblyModel
    private let existing: AssemblyRule?
    private let linked: Bool
    private var resourceToggles: [String: ToolToggle] = [:]
    private let dismiss: () -> Void
    private var draft: AssemblyRule
    private let choices: AssemblyChoices
    private let warning = ToolUI.label(secondary: true, lines: 0)
    private let modelPane = NSView()
    private let saveFeedback = ReloadFeedback()
    private let saveFailure = ToolUI.label(secondary: true, lines: 0)
    private var observation: ToolObservation?
    private lazy var cancel = ToolButton(L10n.text("取消"), key: "\u{1b}") { [weak self] in
        guard let self, !isSaving else { return }
        dismiss()
    }
    private lazy var remove = ToolButton(L10n.text("删除")) { [weak self] in
        guard let self, let existing, !isSaving, !changedElsewhere else { return }
        existing.confirmDeletion(in: view.window) { [weak self] in
            guard let self, !changedElsewhere else { return }
            model.delete(existing.id, done: finish)
        }
    }
    private lazy var save = ToolButton(L10n.text("保存"), key: "\r") { [weak self] in
        guard let self, !isSaving, !changedElsewhere else { return }
        var rule = draft
        rule.name = rule.name.trimmingCharacters(in: .whitespaces)
        model.save(rule, feedback: saveFeedback, done: finish)
    }

    private var changedElsewhere: Bool {
        guard linked, let existing else { return false }
        return library.catalog.rules.first { $0.id == existing.id } != existing
    }

    private func finish() {
        if linked { library.reload() }
        dismiss()
    }

    func revealAffectedMember(in keys: Set<String>) {
        guard let id = draft.templateIds.first(where: keys.contains), let toggle = resourceToggles[id] else { return }
        view.window?.initialFirstResponder = toggle
        toggle.scrollToVisible(toggle.bounds)
    }

    init(source: LibraryNode, model: ResourceAssemblyModel, rule: AssemblyRule?, preselect: String?, seed: AssemblyCondition?,
         linked: Bool = false, dismiss: @escaping () -> Void) {
        let library = source.library
        self.library = library
        self.choices = AssemblyChoices(source: source, model: model)
        self.model = model
        self.existing = rule
        self.linked = linked
        self.dismiss = dismiss
        draft = rule ?? AssemblyRule(
            id: UUID().uuidString, name: library.catalog.summaries.first { $0.id == preselect }?.displayName ?? "", condition: seed ?? AssemblyCondition(project: nil, agentKind: nil, provider: nil, model: nil, device: nil),
            effect: .enable, templateIds: preselect.map { [$0] } ?? [])
        super.init(nibName: nil, bundle: nil)
    }

    @available(*, unavailable)
    required init?(coder: NSCoder) { fatalError("init(coder:) has not been implemented") }

    private var kinds: [ResourceRuntime] {
        var seen = Set<String>()
        return library.catalog.runtimes.filter { seen.insert($0.kind).inserted }
    }

    private func change(_ edit: (inout AssemblyRule) -> Void) {
        edit(&draft)
        refresh()
    }

    private func refresh() {
        let stale = changedElsewhere
        saveFailure.stringValue = stale ? L10n.text("这条规则已更改或删除，请重新打开。") : model.failure ?? ""
        saveFailure.isHidden = saveFailure.stringValue.isEmpty
        cancel.isEnabled = !isSaving
        let canEdit = !isSaving && !stale
        remove.isEnabled = canEdit
        save.isEnabled = canEdit && !draft.name.trimmingCharacters(in: .whitespaces).isEmpty && !draft.templateIds.isEmpty
        let affected = library.catalog.summaries.filter { draft.templateIds.contains($0.id) }
        let runtimes = library.catalog.runtimes.filter { draft.condition.applies(to: $0.runtimeId, kind: $0.kind, device: choices.source.node.id) }
        var notes: [String] = []
        if affected.contains(where: { item in runtimes.contains { library.catalog.state(item.id, $0.runtimeId).isEnabled } }) {
            notes.append(L10n.text("部分资源已写入代理配置，停用会话规则不会移除它们。"))
        }
        if draft.effect == .enable, let kind = draft.condition.agentKind {
            for item in affected {
                if let reason = sessionResourceLimitation(agentKind: kind, kind: item.kind), !notes.contains(L10n.diagnostic(reason)) {
                    notes.append(L10n.diagnostic(reason))
                }
            }
        }
        warning.stringValue = notes.joined(separator: "\n")
        warning.isHidden = notes.isEmpty
        renderModel()
    }

    override func loadView() {
        let name = ToolField.resource(draft.name) { [weak self] value in self?.change { $0.name = value } }
        name.setAccessibilityLabel(L10n.text("名称"))
        let effects: [AssemblyEffect] = [.enable, .disable]
        let effect = ToolPicker(effects.map(\.title), selected: effects.firstIndex(of: draft.effect) ?? 0) { [weak self] index in
            self?.change { $0.effect = effects[index] }
        }
        effect.setAccessibilityLabel(L10n.text("效果"))
        let choices = kinds
        var kindTitles = [L10n.text("不限")] + choices.map(\.name)
        var selectedKind = choices.firstIndex { $0.kind == draft.condition.agentKind }.map { $0 + 1 } ?? 0
        if let kind = draft.condition.agentKind, selectedKind == 0 { kindTitles.append(kind); selectedKind = kindTitles.count - 1 }
        let kind = ToolPicker(kindTitles, selected: selectedKind) { [weak self] index in
            guard let self else { return }
            change {
                if index == 0 { $0.condition.agentKind = nil } else if index <= choices.count { $0.condition.agentKind = choices[index - 1].kind }
                $0.condition.model = nil
            }
        }
        if let id = draft.condition.runtimeId {
            kind.replace([library.catalog.runtimes.first { $0.runtimeId == id }?.name ?? id], selected: 0)
            kind.isEnabled = false
        }
        kind.setAccessibilityLabel(L10n.text("代理"))
        let project = field(L10n.text("项目路径"), draft.condition.project, options: { [weak self] in
            self?.choices.projects(runtimeID: self?.draft.condition.runtimeId) ?? []
        }) { $0.condition.project = $1 }
        let provider = field(L10n.text("提供商"), draft.condition.provider, options: { [weak self] in
            guard let self else { return [] }
            var entries = self.choices.source.store.providers.map { ($0.name == $0.id ? $0.name : L10n.text("{0}（{1}）", $0.name, $0.id), $0.id) }
            for name in Set(model.models.values.flatMap { $0 }.compactMap { item -> String? in
                if case .native(let id, _) = item.selection { return id }
                return nil
            }).sorted() where !entries.contains(where: { $0.1 == name }) { entries.append((name, name)) }
            return entries
        }) { $0.condition.provider = $1 }
        let device = field(L10n.text("设备"), draft.condition.device, options: { [weak self] in
            guard let node = self?.choices.source.node, let id = node.id else { return [] }
            return [(node.name, id)]
        }) { $0.condition.device = $1 }
        let resources: [NSView] = library.catalog.summaries.filter { !$0.isVeluneMCP }.map { item in
            let toggle = ToolToggle("\(item.name)（\(item.kind.templateTitle)）", checked: draft.templateIds.contains(item.id)) { [weak self] on in
                self?.change {
                    $0.templateIds.removeAll { $0 == item.id }
                    if on { $0.templateIds.append(item.id) }
                }
            }
            resourceToggles[item.id] = toggle
            return toggle
        }
        let list = resources.isEmpty ? [ToolUI.label(L10n.text("资源库中还没有资源"), secondary: true)] : resources
        remove.isHidden = existing == nil
        remove.hasDestructiveAction = true
        let form = ToolUI.form([(L10n.text("名称"), name), (L10n.text("效果"), effect), (L10n.text("代理"), kind)])
        let more = ToolUI.form([(L10n.text("项目路径"), project), (L10n.text("提供商"), provider), (L10n.text("设备"), device)])
        let optional = DisclosureSectionView(title: L10n.text("项目、提供商与设备"), content: more,
                                             expanded: additionalConditions > 0)
        optional.identify("assembly-extra-conditions")
        optional.onChange = { [weak self, weak optional] expanded in
            guard !expanded, let self else { return }
            optional?.summary = additionalConditions == 0 ? nil : DisclosureSectionView.itemCount(additionalConditions)
        }
        let scroll = ToolUI.scroll(ToolUI.column(list, spacing: 4), inset: 4)
        let stack = ToolUI.column([
            ToolUI.heading(existing == nil ? L10n.text("新建装配规则") : L10n.text("装配规则")), form, modelPane, optional,
            ToolUI.heading(L10n.text("影响的资源")), scroll, warning, saveFailure, ToolUI.row(remove, NSView(), cancel, save),
        ], spacing: 10)
        view = NSView()
        ToolUI.pin(stack, in: view, inset: 16)
        for child in [form, modelPane, optional, scroll, warning, saveFailure] { ToolUI.width(child, in: stack) }
        save.observeFeedback(saveFeedback)
        let changes = ToolObservation { [weak self] in self?.refresh() }
        changes.watch(model)
        if linked { changes.watch(library) }
        observation = changes
        refresh()
    }

    private var additionalConditions: Int {
        [draft.condition.project, draft.condition.provider, draft.condition.device].compactMap { $0 }.count
    }

    private func field(_ label: String, _ value: String?, options: @escaping () -> [(String, String)], _ set: @escaping (inout AssemblyRule, String?) -> Void) -> NSView {
        let input = ToolField.resource(value ?? "", placeholder: L10n.text("不限")) { [weak self] text in
            let trimmed = text.trimmingCharacters(in: .whitespaces)
            self?.change { set(&$0, trimmed.isEmpty ? nil : trimmed) }
        }
        input.setAccessibilityLabel(label)
        let picker = ToolButton(L10n.text("选择…")) { [weak input] in
            guard let input else { return }
            let menu = NSMenu.workspace()
            let entries = [(L10n.text("不限"), "")] + options()
            for (title, key) in entries {
                menu.command(title) { [weak input] in input?.stringValue = key; input?.changed?(key) }
            }
            menu.popUp(positioning: nil, at: NSPoint(x: 0, y: input.bounds.maxY + 3), in: input)
        }
        picker.setAccessibilityLabel(L10n.text("选择{value}", label))
        return ToolUI.row(input, picker)
    }

    /// The model condition uses the composer's own model catalog for the chosen agent kind.
    private func renderModel() {
        guard isViewLoaded else { return }
        modelPane.subviews.forEach { $0.removeFromSuperview() }
        let keys: [String]
        let targets = library.catalog.runtimes.filter { runtime in
            (draft.condition.agentKind == nil || runtime.kind == draft.condition.agentKind)
                && (draft.condition.runtimeId == nil || runtime.runtimeId == draft.condition.runtimeId)
        }
        if let kind = draft.condition.agentKind {
            keys = library.catalog.runtimes.filter { $0.kind == kind && (draft.condition.runtimeId == nil || $0.runtimeId == draft.condition.runtimeId) }
                .flatMap { choices.models($0.runtimeId) }
                .filter { draft.condition.provider == nil || $0.provider == draft.condition.provider }
                .map(\.model)
        } else {
            keys = choices.source.store.providers
                .filter { draft.condition.provider == nil || $0.id == draft.condition.provider }
                .flatMap { $0.models.map(\.providerModelId) }
        }
        var seen = Set<String>()
        var options = keys.filter { seen.insert($0).inserted }.map { (id: $0, name: $0) }
        if let chosen = draft.condition.model, !options.contains(where: { $0.id == chosen }) { options.append((id: chosen, name: chosen)) }
        let shown = options
        let picker = ToolPicker([L10n.text("不限")] + shown.map(\.name), selected: shown.firstIndex { $0.id == draft.condition.model }.map { $0 + 1 } ?? 0) { [weak self] index in
            self?.change { $0.condition.model = index == 0 ? nil : shown[index - 1].id }
        }
        picker.setAccessibilityLabel(L10n.text("模型"))
        var fields: [(String, NSView)] = [(L10n.text("模型"), picker)]
        for target in targets {
            guard let catalog = model.modelObservations[target.runtimeId], let caption = catalog.caption else { continue }
            let label = ToolUI.label(L10n.text("{0}：{1}", target.name, caption), secondary: true, lines: 0)
            if catalog.failure != nil {
                let retry = ToolButton(L10n.text("重试")) { [weak model] in model?.loadModels(runtimeID: target.runtimeId, mode: .refresh) }
                fields.append(("", ToolUI.row(label, retry)))
            } else { fields.append(("", label)) }
        }
        ToolUI.pin(ToolUI.form(fields), in: modelPane)
    }
}
