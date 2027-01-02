import AppKit
import VeluneBindings

@MainActor final class ModelRouteEditorController: NSViewController, NSPopoverDelegate, RelatedEditor {
    static let sheetSize = NSSize(width: 510, height: 492)
    private let store: DeviceStore
    private let gatewayID: String
    private let application: VeluneApplication?
    private let original: ModelRoute
    private let close: () -> Void
    private var name: String
    private var strategy: RoutingStrategy
    private var sticky: Bool?
    private var preference: RoutePreference
    private var preview = NSPopover()
    private lazy var simulate = ToolButton(L10n.text("试算…")) { [weak self] in self?.simulateDraft() }
    private var limits: [String: [QuotaLimit]]
    private lazy var limitsButton = ToolButton(L10n.text("限额…")) { [weak self] in self?.editLimits() }
    private let table: RouteMemberTable
    private let disclosures = SettingsFormView()
    private weak var notesDisclosure: DisclosureSectionView?
    private let validation = ToolUI.label(secondary: true, lines: 2)
    private var policyPicker: SettingsPicker?
    private var failure: String?
    private var inputs: [NSControl] = []
    var isSaving: Bool { submitting }
    private var submitting = false {
        didSet {
            inputs.forEach { $0.isEnabled = !submitting }
            table.setEditingEnabled(!submitting)
        }
    }
    private let saveFeedback = ReloadFeedback()
    private weak var picker: ModelChecklist?
    private var catalog: [ModelChecklist.Group] = []
    private var nameField: ToolField?
    private let additions = NSPopover()
    private lazy var add = ToolButton("") { [weak self] in self?.chooseModels(initial: false) }
    #if VELUNE_DEV_CHECKS
    var presentAddForCheck: ((NSViewController, NSView) -> Void)?
    #endif
    private var creating: Bool { original.recordKey.isEmpty }
    private lazy var save = ToolButton(creating ? L10n.text("创建") : L10n.text("保存")) { [weak self] in self?.commit() }
    private lazy var cancel = ToolButton(L10n.text("取消"), key: "\u{1b}") { [weak self] in self?.close() }
    private lazy var observation = ToolObservation { [weak self] in self?.refresh() }

    init(store: DeviceStore, route: ModelRoute, application: VeluneApplication? = nil, dismiss: @escaping () -> Void) {
        self.store = store
        gatewayID = store.gateway.id
        self.application = application
        original = route
        limits = route.quotaLimits
        name = route.name
        strategy = route.strategy
        sticky = route.sticky
        preference = route.preference ?? .balanced
        table = RouteMemberTable(store: store, route: route)
        close = dismiss
        super.init(nibName: nil, bundle: nil)
    }

    @available(*, unavailable)
    required init?(coder: NSCoder) { fatalError() }

    override func loadView() {
        view = NSView()
        catalog = groups()
        if creating && table.members.isEmpty { chooseModels(initial: true) }
        else { configure() }
        observation.watch(store)
    }

    override func viewDidAppear() {
        super.viewDidAppear()
        focusPage()
    }

    private func focusPage() {
        if nameField == nil, let picker { view.window?.makeFirstResponder(picker.search) }
        else if creating, let nameField { view.window?.makeFirstResponder(nameField) }
        else { view.window?.makeFirstResponder(table) }
    }

    func revealAffectedMember(in keys: Set<String>) {
        guard let row = table.members.firstIndex(where: keys.contains) else { return }
        table.selectRowIndexes(IndexSet(integer: row), byExtendingSelection: false)
        table.scrollRowToVisible(row)
    }

    private func groups() -> [ModelChecklist.Group] {
        let included = Set(table.members)
        let providers = store.providers.filter { !$0.models.isEmpty }
        let names = Dictionary(grouping: providers, by: { $0.name.lowercased() })
        var groups: [ModelChecklist.Group] = providers.map { provider in
            let duplicate = names[provider.name.lowercased(), default: []].count > 1
            let title = duplicate ? L10n.text("{0}（{1}）", provider.name, provider.id) : provider.name
            return .init(title: title, items: provider.models.map {
                .init(key: $0.recordKey, title: $0.displayName, modelID: $0.providerModelId, included: included.contains($0.recordKey))
            })
        }
        let children = store.gateway.routes.filter { child in
            child.recordKey != original.recordKey && !dependsOnDraft(child)
        }
        if !children.isEmpty {
            groups.append(.init(title: L10n.text("模型路由"), items: children.map {
                .init(key: $0.recordKey, title: $0.name, modelID: $0.recordKey, included: included.contains($0.recordKey))
            }))
        }
        return groups
    }

    private func dependsOnDraft(_ route: ModelRoute) -> Bool {
        route.members.contains { key in
            key == original.recordKey || store.childRoute(key).map(dependsOnDraft) == true
        }
    }

    private func refresh() {
        let current = groups()
        if catalog != current {
            catalog = current
            if let picker {
                picker.apply(catalog, selection: picker.selected, emptyMessage: L10n.text("请先配置提供商模型。"))
                picker.selectionChanged?()
            }
            table.reloadData()
            updateMembers()
        } else { updateSave() }
    }

    private func chooseModels(initial: Bool) {
        guard !submitting, view.window?.makeFirstResponder(nil) != false else { return }
        let choices = ModelChecklist(accessibilityLabel: L10n.text("路由模型"),
                                     placeholder: L10n.text("搜索模型、提供商或 ID"), allowsGrouping: true)
        picker = choices
        let count = ProviderSettingsLayout.caption("")
        let accept = ToolButton(initial ? L10n.text("下一步") : L10n.text("添加"), key: "\r") { [weak self, weak choices] in
            guard let self, let keys = choices?.selected, !keys.isEmpty else { return }
            if !initial { additions.close() }
            table.appendMembers(keys)
            if initial {
                let models = keys.compactMap(store.routeMember)
                if models.count == keys.count, models.count > 1,
                   Set(models.map({ $0.model.providerModelId })).count == 1,
                   Set(models.map({ $0.provider.id })).count == models.count {
                    preference = .load
                    if name.isEmpty { name = models[0].model.providerModelId }
                }
                configure()
            }
            else { view.window?.makeFirstResponder(table) }
        }
        accept.setAccessibilityIdentifier("model-route-apply-selection")
        let cancel = ToolButton(L10n.text("取消"), key: "\u{1b}") { [weak self] in
            guard let self else { return }
            if initial { close() }
            else {
                additions.close()
                view.window?.makeFirstResponder(table)
            }
        }
        choices.selectionChanged = { [weak choices, weak count, weak accept] in
            guard let choices else { return }
            count?.stringValue = choices.selectionSummary
            accept?.isEnabled = !choices.selected.isEmpty
        }
        choices.apply(catalog, selection: [], emptyMessage: L10n.text("请先配置提供商模型。"))
        choices.selectionChanged?()
        let heading = initial ? ToolUI.heading(L10n.text("选择模型")) : nil
        let page = ProviderSettingsLayout.page(choices, header: heading, footer: ToolUI.row(count, NSView(), cancel, accept),
                                               padding: initial ? 18 : 12)
        if initial {
            ToolUI.replace(view, with: page)
            focusPage()
        } else {
            let controller = NSViewController()
            controller.view = page
            controller.preferredContentSize = NSSize(width: 384, height: 320)
            showAdditions(controller)
            choices.window?.makeFirstResponder(choices.search)
        }
    }

    private func showAdditions(_ controller: NSViewController) {
        #if VELUNE_DEV_CHECKS
        if let presentAddForCheck { presentAddForCheck(controller, add); return }
        #endif
        additions.delegate = self
        additions.behavior = .transient
        additions.contentViewController = controller
        additions.contentSize = controller.preferredContentSize
        additions.show(relativeTo: add.bounds, of: add, preferredEdge: .maxY)
    }

    func popoverDidClose(_ notification: Notification) {
        picker = nil
        additions.contentViewController = nil
    }

    private func configure() {
        picker = nil
        ToolUI.replace(view, with: makeConfiguration())
        updateMembers()
        if let window = view.window {
            view.layoutSubtreeIfNeeded()
            window.recalculateKeyViewLoop()
        }
        focusPage()
    }

    private func makeConfiguration() -> NSView {
        let form = SettingsFormView(grouped: true)
        let title = ToolUI.heading(creating ? L10n.text("新建模型路由") : L10n.text("编辑模型路由"))
        let nameField = ProviderSettingsLayout.field(L10n.text("名称"), name, prompt: L10n.text("路由名称")) { [weak self] name in
            self?.name = name
            self?.changed()
        }
        self.nameField = nameField
        SettingsControls.inlineField(nameField)
        nameField.font = SettingsControls.font()
        nameField.setAccessibilityIdentifier("model-route-name")
        form.row(L10n.text("名称"), nameField)
        let strategies: [(RoutingStrategy, String)] = [
            (.order, L10n.text("按顺序")), (.rotate, RoutingStrategy.rotate.label),
            (.weight, L10n.text("按权重")), (.smart, RoutingStrategy.smart.label)
        ]
        let options = RoutePreference.options
        let preferencePicker = SettingsPicker(options.map(\.label), selected: options.firstIndex(of: preference) ?? 0) { [weak self] index in
            self?.preference = options[index]
            self?.renderPolicyHelp()
            self?.changed()
        }
        preferencePicker.setAccessibilityIdentifier("model-route-preference")
        preferencePicker.setAccessibilityLabel(L10n.text("智能偏好"))
        preferencePicker.isHidden = strategy != .smart
        SettingsInspector.picker(preferencePicker)
        let choices = SettingsPicker(strategies.map(\.1), selected: strategies.firstIndex { $0.0 == strategy } ?? 0) { [weak self] index in
            guard let self else { return }
            strategy = strategies[index].0
            preferencePicker.isHidden = strategy != .smart
            table.weighted = strategy == .weight
            renderPolicyHelp()
            changed()
        }
        for (index, entry) in strategies.enumerated() { choices.item(at: index)?.toolTip = entry.0.explanation }
        policyPicker = choices
        SettingsInspector.picker(choices)
        choices.font = SettingsControls.font()
        choices.setAccessibilityIdentifier("model-route-strategy")
        choices.setAccessibilityLabel(L10n.text("分配方式"))
        form.row(L10n.text("分配方式"), ToolUI.row(choices, preferencePicker), trailing: true)
        let modes: [Bool?] = [nil, true, false]
        let keepModel = SettingsPicker(modes.map(affinityTitle), selected: modes.firstIndex(of: sticky) ?? 0) { [weak self] index in
            self?.sticky = modes[index]
            self?.renderPolicyHelp()
            self?.changed()
        }
        keepModel.setAccessibilityIdentifier("model-route-sticky")
        SettingsInspector.picker(keepModel)
        keepModel.toolTip = L10n.text("自动时，智能和顺序路由会在 15 分钟内沿用上次选择。负载均衡、轮询和权重每次重选。")
        keepModel.setAccessibilityHelp(keepModel.toolTip)
        form.row(L10n.text("会话保持"), keepModel, trailing: true)
        inputs = [nameField, choices, preferencePicker, keepModel, simulate, limitsButton]
        table.membersChanged = { [weak self] in
            self?.failure = nil
            self?.updateMembers()
        }
        table.weightChanged = { [weak self] in self?.changed() }
        table.appendEditor(to: form, add: add)
        form.addSection(disclosures)

        save.observeFeedback(saveFeedback)
        save.setAccessibilityIdentifier("model-route-save")
        save.keyEquivalent = "\r"
        renderPolicyHelp()
        simulate.setAccessibilityIdentifier("model-route-preview")
        limitsButton.setAccessibilityIdentifier("model-route-limits")
        let footer = ToolUI.row(simulate, limitsButton, validation, NSView(), cancel, save)
        let scroll = SettingsControls.scroll(form)
        // A long model list should scroll on its own before it pushes +/− below the fold.
        let fit = form.heightAnchor.constraint(lessThanOrEqualTo: scroll.contentView.heightAnchor)
        fit.priority = .init(700)
        fit.isActive = true
        return ProviderSettingsLayout.page(scroll, header: title, footer: footer, padding: 18)
    }

    private func renderPolicyHelp() {
        let help = L10n.text("{0}{1}", draft.policyExplanation, draft.affinityHelp)
        policyPicker?.toolTip = help
        policyPicker?.setAccessibilityHelp(help)
        table.toolTip = strategy == .smart && preference != .load ? L10n.text("条件相同时，排在前面的模型优先。") : nil
    }

    private func updateMembers() {
        guard nameField != nil else { return }
        catalog = groups()
        let first = store.expandedMembers(table.members).first.flatMap(store.routeMember)
        let expanded = notesDisclosure?.isExpanded == true
        disclosures.clear()
        let terms = store.disclosures(of: table.members)
        let notes = terms.isEmpty ? disclosures : SettingsFormView()
        if let first {
            notes.note(L10n.text("上下文窗口和推理强度取自「{value}」。", first.model.displayName)).toolTip = first.title
        }
        if !terms.isEmpty {
            for value in terms { ProviderSettingsLayout.disclosure(value, in: notes) }
            notesDisclosure = disclosures.disclosure(L10n.text("模型与订阅说明"), content: notes, expanded: expanded)
        }
        disclosures.isHidden = first == nil && terms.isEmpty
        updateSave()
    }

    private var quotaProviders: [ProviderSummary] {
        var seen = Set<String>()
        return store.expandedMembers(table.members).compactMap { key in
            guard let p = store.routeMember(key)?.provider, seen.insert(p.id).inserted else { return nil }
            return p
        }
    }

    private func editLimits() {
        guard !submitting, view.window?.makeFirstResponder(nil) != false, let previous = view.subviews.first else { return }
        let page = RouteLimitsPage(store: store, providers: quotaProviders, route: draft) { [weak self] values in
            guard let self else { return }
            if let values { limits = values; changed() }
            ToolUI.replace(view, with: previous)
            view.window?.recalculateKeyViewLoop()
            view.window?.makeFirstResponder(limitsButton)
        }
        ToolUI.replace(view, with: page)
        view.window?.recalculateKeyViewLoop()
        view.window?.selectNextKeyView(nil)
    }

    private func changed() {
        failure = nil
        updateSave()
    }

    private func updateSave() {
        guard nameField != nil else { return }
        let canAdd = catalog.contains { $0.items.contains { !$0.included } }
        let unavailable = catalog.isEmpty ? L10n.text("请先配置提供商模型。") : L10n.text("已添加全部模型。")
        ToolUI.availability(add, blocked: submitting ? L10n.text("正在处理配置。") : canAdd ? nil : unavailable,
                            help: L10n.text("添加模型…"))
        let reason: String?
        if submitting || store.isUpdatingRoutes { reason = L10n.text("正在处理配置。") }
        else if store.gateway.id != gatewayID || (!creating && store.gateway.routes.first(where: { $0.recordKey == original.recordKey }) != original) {
            reason = L10n.text("这条路由已更改或删除，请重新打开。")
        }
        else if table.weights == nil { reason = L10n.text("权重必须是正整数。") }
        else if name.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty { reason = L10n.text("请输入路由名称。") }
        else if table.members.isEmpty { reason = L10n.text("请添加模型。") }
        else if Set(store.expandedMembers(table.members)).count != store.expandedMembers(table.members).count { reason = L10n.text("不同路径包含同一个模型。") }
        else if store.expandedMembers(table.members).contains(where: { store.routeMember($0) == nil }) { reason = L10n.text("请移除已删除的模型。") }
        else { reason = nil }
        let message = failure ?? reason
        validation.stringValue = message ?? ""
        validation.toolTip = message
        validation.textColor = failure != nil || table.weights == nil ? .systemRed : .secondaryLabelColor
        validation.isHidden = message == nil
        ProviderSettingsLayout.disabled(save, when: reason)
        simulate.isEnabled = reason == nil
        let count = draft.quotaLimits.values.reduce(0) { $0 + $1.count }
        limitsButton.title = count == 0 ? L10n.text("限额…") : L10n.text("限额（{value}）…", String(count))
        limitsButton.isEnabled = !submitting && !quotaProviders.isEmpty
        cancel.isEnabled = !submitting
    }

    private var draft: ModelRoute {
        ModelRoute(recordKey: original.recordKey, name: name.trimmingCharacters(in: .whitespacesAndNewlines),
            members: table.members, strategy: strategy, weights: table.weights ?? [:], sticky: sticky,
            preference: strategy == .smart ? preference : nil, standby: table.members.filter(table.standby.contains),
            quotaLimits: limits.filter { id, _ in quotaProviders.contains { $0.id == id } }, enabled: original.enabled)
    }

    private func simulateDraft() {
        let route = draft
        let id = gatewayID
        simulate.isEnabled = false
        store.runRequest({ try $0.previewModelRoute(gatewayID: id, route: route) }) { [weak self] result in
            guard let self else { return }
            updateSave()
            guard draft == route, simulate.window != nil else { return }
            preview = routePreview(store, result)
            preview.show(relativeTo: simulate.bounds, of: simulate, preferredEdge: .maxY)
        }
    }

    private func commit() {
        updateSave()
        guard !submitting, view.window?.makeFirstResponder(nil) != false, save.isEnabled, table.weights != nil else { return }
        failure = nil
        submitting = true
        saveFeedback.begin()
        updateSave()
        store.saveModelRoute(draft, editor: application, onFailure: { [weak self] error in
            guard let self else { return }
            submitting = false
            failure = AppProblem.failure(error, source: "保存模型路由").localizedDetail
            saveFeedback.finish(succeeded: false)
            updateSave()
        }) { [weak self] in self?.close() }
    }
}
