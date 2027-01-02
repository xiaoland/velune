import AppKit
import VeluneBindings

extension AssemblyCondition {
    /// A directory, provider or model narrows this agent's scope. None changes its identity.
    func applies(to id: String, kind: String?, device node: String?) -> Bool {
        (runtimeId == nil || runtimeId == id) && (agentKind == nil || agentKind == kind) && (device == nil || device == node)
    }

    var restricted: Bool { project != nil || provider != nil || model != nil }
}

extension Array where Element == NetworkBinding {
    @MainActor var scopeSummary: String {
        let enabled = filter(\.hasEnabledScope)
        if contains(where: { $0.syncIssue != nil }) { return L10n.text("有代理需要处理") }
        if enabled.contains(where: { $0.status.needsAttention || $0.needsUpdate }) { return L10n.text("有代理需要处理") }
        guard !enabled.isEmpty else { return L10n.text("未启用") }
        if enabled.allSatisfy({ binding in
            !binding.status.isEnabled && !binding.scopeRules.contains { $0.effect == .enable && !$0.condition.restricted }
        }) { return L10n.text("按条件启用") }
        return L10n.text("已启用于 {value} 个代理", enabled.count)
    }
}

extension NetworkBinding {
    var scopeRules: [AssemblyRule] {
        guard let id = copy?.id else { return [] }
        return target.catalog.rules.filter {
            $0.templateIds.contains(id) && $0.condition.applies(to: agent.key.id, kind: agent.instance.typeId.description,
                                                              device: target.node.id)
        }
    }

    var hasEnabledScope: Bool {
        status.isEnabled || scopeRules.contains { $0.effect == .enable }
    }

    var sessionLimit: String? {
        sessionResourceLimitation(agentKind: agent.instance.typeId.description, kind: resource.item.kind)
    }

    var nativeAvailable: Bool {
        if case .unsupported? = status { return false }
        // A first delivery to another node has no native status until a copy exists.
        return resourceNativeLimitation(agentKind: agent.instance.typeId.description, kind: resource.item.kind) == nil
    }

    var scopeTitle: String {
        if status == nil { return L10n.text("尚未读取同步状态") }
        if status.isEnabled {
            guard status == .synced else { return status.title }
            let count = scopeRules.count
            return count == 0 ? L10n.text("所有项目") : L10n.text("所有项目（另有 {value} 条规则）", count)
        }
        let rules = scopeRules
        guard let rule = rules.first else {
            return !nativeAvailable && sessionLimit != nil ? L10n.text("不支持") : L10n.text("未启用")
        }
        guard rules.count == 1 else { return L10n.text("{value} 条规则", rules.count) }
        if rule.effect == .disable { return L10n.text("按规则停用") }
        if sessionLimit != nil { return L10n.text("条件无法生效") }
        let c = rule.condition
        guard c.restricted else { return L10n.text("所有项目") }
        let locations = target.store.directory.workingDirectoryProjects[agent.key.id] ?? []
        let project = c.project.map { path in
            locations.first { $0.directories.contains(path) }?.name ?? path
        }
        let provider = c.provider.map { id in target.store.providers.first { $0.id == id }?.name ?? id }
        return [project, provider, c.model].compactMap { $0 }.joined(separator: L10n.text("、"))
    }

    var scopeBlock: String? {
        if let issue = target.issue { return issue }
        if target.library.isWorking || !target.library.isLoaded { return L10n.text("正在处理资源。") }
        if status == nil { return syncIssue ?? L10n.text("尚未读取同步状态") }
        if !scopeRules.isEmpty || status.isEnabled { return nil }
        if resource.item.origin != nil { return L10n.text("请先连接资源的来源节点。") }
        if let issue = resource.owner.issue { return issue }
        if !nativeAvailable, let sessionLimit {
            if case .unsupported(let reason)? = status { return L10n.diagnostic(reason) }
            return L10n.diagnostic(sessionLimit)
        }
        return nil
    }

    var independentRule: AssemblyRule? {
        let rules = scopeRules
        guard rules.count == 1, let rule = rules.first, rule.templateIds.count == 1,
              rule.condition.runtimeId == agent.key.id, rule.effect == .enable else { return nil }
        return rule
    }
}

@MainActor final class ResourceScopeEditor: NSViewController {
    enum Choice: Int { case disabled, all, conditional }
    private let binding: NetworkBinding
    private let model: ResourceAssemblyModel
    private let choices: AssemblyChoices
    private let dismiss: () -> Void
    private let write: () -> Void
    private let disable: () -> Void
    private let rule: AssemblyRule?
    private var condition: AssemblyCondition
    private var observation: ToolObservation?
    private var mode: Choice
    private let note = ToolUI.label(secondary: true, lines: 0)
    private let fields = NSView()
    private lazy var retryModels = ToolButton(L10n.text("重试")) { [weak self] in
        guard let self else { return }
        model.loadModels(runtimeID: binding.agent.key.id, mode: .refresh)
    }
    private lazy var apply = ToolButton(L10n.text("应用")) { [weak self] in self?.commit() }
    private lazy var provider = ToolPicker([], selected: 0) { [weak self] i in self?.selectProvider(i) }
    private lazy var engine = ToolPicker([], selected: 0) { [weak self] i in
        guard let self else { return }
        condition.model = i == 0 ? nil : models[i-1]
        refresh()
    }
    private lazy var providerID = idField(\.provider, L10n.text("提供商"), "resource-scope-provider")
    private lazy var modelID = idField(\.model, L10n.text("模型"), "resource-scope-model")
    private var models: [String] = []
    private var providers: [(String, String)] = []

    init(binding: NetworkBinding, dismiss: @escaping () -> Void, write: @escaping () -> Void, disable: @escaping () -> Void) {
        self.binding = binding
        self.dismiss = dismiss
        self.write = write
        self.disable = disable
        model = ResourceAssemblyModel(transport: binding.target.store.transport, store: binding.target.store)
        choices = AssemblyChoices(source: binding.target, model: model)
        rule = binding.independentRule
        condition = rule?.condition ?? AssemblyCondition(project: nil, agentKind: binding.agent.instance.typeId.description,
                                                          provider: nil, model: nil, device: nil, runtimeId: binding.agent.key.id)
        mode = condition.restricted && !binding.status.isEnabled ? .conditional : .all
        super.init(nibName: nil, bundle: nil)
    }

    @available(*, unavailable)
    required init?(coder: NSCoder) { fatalError("init(coder:) has not been implemented") }

    var contentSize: NSSize { NSSize(width: 490, height: mode == .conditional ? 298 : 202) }

    override func loadView() {
        view = NSView(frame: NSRect(origin: .zero, size: contentSize))
        let choices = [L10n.text("未启用"), L10n.text("所有项目"), L10n.text("按条件启用")]
        let modePicker = ToolPicker(choices, selected: mode.rawValue) { [weak self] i in
            guard let self, let choice = Choice(rawValue: i) else { return }
            mode = choice
            refresh()
            view.window?.setContentSize(contentSize)
        }
        modePicker.setAccessibilityIdentifier("resource-scope-mode")
        modePicker.setAccessibilityLabel(L10n.text("启用范围"))
        modePicker.autoenablesItems = false
        modePicker.item(at: 2)?.isEnabled = binding.sessionLimit == nil
        let title = ToolUI.heading(L10n.text("{0} 中的「{1}」", binding.agent.instance.name, binding.resource.item.displayName))
        title.toolTip = title.stringValue
        title.font = .systemFont(ofSize: 15, weight: .semibold)
        title.lineBreakMode = .byTruncatingMiddle
        let route = ToolUI.label(binding.agent.location, secondary: true)
        route.lineBreakMode = .byTruncatingMiddle
        route.toolTip = binding.agent.route
        let heading = ToolUI.column([title, route], spacing: 3)
        for label in [title, route] { ToolUI.width(label, in: heading) }
        let modeRow = ToolUI.form([(L10n.text("启用范围"), modePicker)])
        let cancel = ToolButton(L10n.text("取消"), key: "\u{1b}") { [dismiss] in dismiss() }
        apply.keyEquivalent = "\r"
        apply.setAccessibilityIdentifier("resource-scope-apply")
        let footer = ToolUI.row(NSView(), cancel, apply)
        let stack = ToolUI.column([heading, modeRow, fields, ToolUI.row(note, retryModels), NSView(), footer], spacing: 10)
        stack.setCustomSpacing(18, after: heading)
        ToolUI.pin(stack, in: view, inset: 18)
        for row in stack.arrangedSubviews { ToolUI.width(row, in: stack) }
        let changes = ToolObservation { [weak self] in self?.refresh() }
        changes.watch(model)
        observation = changes
        refresh()
    }

    private func idField(_ key: WritableKeyPath<AssemblyCondition, String?>, _ label: String, _ identifier: String) -> ToolField {
        let field = ToolField.resource(condition[keyPath: key] ?? "", placeholder: L10n.text("不限")) { [weak self] value in
            let trimmed = value.trimmingCharacters(in: .whitespacesAndNewlines)
            self?.condition[keyPath: key] = trimmed.isEmpty ? nil : trimmed
            self?.refresh()
        }
        field.setAccessibilityLabel(label)
        field.setAccessibilityIdentifier(identifier)
        field.setContentCompressionResistancePriority(.defaultLow, for: .horizontal)
        field.isHidden = true
        return field
    }

    private func setupFields() {
        let path = ToolField.resource(condition.project ?? "", placeholder: L10n.text("不限")) { [weak self] text in
            guard let self else { return }
            let value = text.trimmingCharacters(in: .whitespacesAndNewlines)
            condition.project = value.isEmpty ? nil : value
            refresh()
        }
        path.setAccessibilityLabel(L10n.text("项目路径"))
        path.setAccessibilityIdentifier("resource-scope-project")
        path.setContentCompressionResistancePriority(.defaultLow, for: .horizontal)
        let pick = ToolButton(L10n.text("选择…")) { [weak self, weak path] in
            guard let self, let path else { return }
            let menu = NSMenu.workspace()
            for (title, value) in [(L10n.text("不限"), "")] + choices.projects(runtimeID: binding.agent.key.id) {
                menu.command(title) { [weak path] in path?.stringValue = value; path?.changed?(value) }
            }
            menu.popUp(positioning: nil, at: NSPoint(x: 0, y: path.bounds.maxY + 3), in: path)
        }
        pick.isHidden = choices.projects(runtimeID: binding.agent.key.id).isEmpty
        for control in [engine, provider] { control.setContentCompressionResistancePriority(.defaultLow, for: .horizontal) }
        provider.setAccessibilityLabel(L10n.text("提供商"))
        engine.setAccessibilityLabel(L10n.text("模型"))
        let entries = [(L10n.text("项目路径"), ToolUI.row(path, pick)),
                       (L10n.text("提供商"), ToolUI.row(provider, providerID)),
                       (L10n.text("模型"), ToolUI.row(engine, modelID))]
        for (_, row) in entries { row.alignment = .firstBaseline }
        let grid = ToolUI.form(entries.map { ($0.0, $0.1) })
        grid.rowAlignment = .firstBaseline
        ToolUI.pin(grid, in: fields)
    }

    private func selectProvider(_ i: Int) {
        condition.provider = i == 0 ? nil : providers[i-1].1
        condition.model = nil
        refresh()
    }

    private func refresh() {
        fields.isHidden = mode != .conditional
        if mode == .conditional {
            if fields.subviews.isEmpty { setupFields() }
            let list = choices.models(binding.agent.key.id)
            // Keep the project field and its first responder intact while the catalog loads.
            let manual = list.isEmpty && (model.modelObservations[binding.agent.key.id]?.failure != nil || model.models[binding.agent.key.id] != nil)
            provider.isHidden = manual
            engine.isHidden = manual
            providerID.isHidden = !manual
            modelID.isHidden = !manual
            var ids = Set<String>()
            providers = list.compactMap { choice -> (String, String)? in
                guard let id = choice.provider, ids.insert(id).inserted else { return nil }
                let title = binding.target.store.providers.first { $0.id == id }?.name ?? id
                return (title, id)
            }
            if let id = condition.provider, !ids.contains(id) { providers.append((id, id)) }
            provider.replace([L10n.text("不限")] + providers.map(\.0),
                             selected: providers.firstIndex { $0.1 == condition.provider }.map { $0 + 1 } ?? 0)
            models = Array(Set(list.filter { condition.provider == nil || $0.provider == condition.provider }.map(\.model))).sorted()
            if let id = condition.model, !models.contains(id) { models.append(id) }
            engine.replace([L10n.text("不限")] + models, selected: models.firstIndex { $0 == condition.model }.map { $0+1 } ?? 0)
        }
        let native = binding.status.isEnabled
        let text: String
        switch mode {
        case .disabled:
            text = native ? L10n.text("选择保留或删除此代理中的原生内容。") : L10n.text("下次启动时停用，保留库中的内容。")
            apply.isEnabled = native || rule != nil
        case .all:
            if binding.status == .synced { text = L10n.text("已写入代理配置，从终端启动也会使用。") }
            else if native { text = binding.status.title }
            else if binding.nativeAvailable && rule == nil { text = L10n.text("将写入代理配置，从终端启动也会使用。") }
            else { text = L10n.text("下次启动时加载，不改动原生配置。") }
            apply.isEnabled = !native && (rule == nil || rule?.condition.restricted == true)
        case .conditional:
            text = native ? L10n.text("需要先移除原生配置，直接启动的会话将不再使用它。") :
                condition.restricted ? L10n.text("下次启动时需满足所有条件。") : L10n.text("请至少选择一个条件。")
            apply.isEnabled = condition.restricted && condition != rule?.condition
        }
        let extra: String?
        if mode == .conditional {
            let catalog = model.modelObservations[binding.agent.key.id]
            extra = catalog?.caption
            retryModels.isHidden = catalog?.failure == nil
            note.toolTip = catalog?.failure
        } else {
            extra = binding.sessionLimit.map { L10n.diagnostic($0) }
            retryModels.isHidden = true
            note.toolTip = nil
        }
        note.stringValue = [text, extra].compactMap { $0 }.joined(separator: " ")
    }

    private func commit() {
        guard !binding.target.library.isWorking else { return }
        switch mode {
        case .disabled:
            if binding.status.isEnabled {
                dismiss()
                disable()
                return
            } else if let rule { binding.target.library.run({ try $0.deleteAssemblyRule(rule.id) }) }
        case .all where binding.nativeAvailable && rule == nil:
            write()
        case .conditional where binding.status.isEnabled:
            ToolUI.confirm(in: view.window, title: L10n.text("移除原生配置并改为按条件启用？"),
                           detail: note.stringValue, action: L10n.text("移除并应用"), destructive: true) { [self] in
                saveCondition(removeNative: true)
                dismiss()
            }
            return
        case .all, .conditional:
            saveCondition(removeNative: false)
        }
        dismiss()
    }

    private func saveCondition(removeNative: Bool) {
        let item = binding.resource.item
        let copyID = binding.copy?.id
        var when = condition
        if mode == .all { when.project = nil; when.provider = nil; when.model = nil }
        let name = rule?.name ?? L10n.text("{0} 中的「{1}」", binding.agent.instance.name, item.name)
        let scope = AssemblyRule(id: rule?.id ?? UUID().uuidString, name: name,
                                 condition: when, effect: .enable, templateIds: [copyID ?? item.id])
        let target = binding.target.library
        let runtimeID = binding.agent.key.id
        if let copyID {
            target.run({ transport -> String? in
                try transport.saveAssemblyRule(scope)
                guard removeNative else { return nil }
                let receipt = try transport.resolveResourceBinding(runtimeID: runtimeID, templateID: copyID, resolution: .remove)
                return receipt.target.incompleteDetail
            }) { issue in if let issue { target.failure = issue } }
        } else if let owner = binding.resource.owner.store.transport, let device = binding.resource.owner.node.id {
            target.run({ transport in
                let saved = try owner.readResourceTemplate(item.id)
                return try transport.distributeResourceRule(from: device, template: saved, rule: scope)
            })
        } else { target.failure = L10n.text("请先连接资源的来源节点。") }
    }
}
