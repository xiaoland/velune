import AppKit
import VeluneBindings

@MainActor final class AgentModelPickerController: NSViewController {
    static let contentSize = NSSize(width: 414, height: 350)
    private enum Choice: Hashable {
        case inherited, model(ModelSelection), nativeID(String), recorded, disabledModel, enableDisabledModel, section(String)
        case access, catalog, unavailable, noMatches
    }

    private let list = ExecutionPickerList(placeholder: L10n.text("搜索模型"), identifier: "composer-model")
    private let location = NSButton(title: "", target: nil, action: nil)
    private let locationDetail = NSTextField(labelWithString: "")
    private lazy var locationRow = NSStackView(views: [location, locationDetail])
    private let agent = ExecutionChoiceButton()
    private let effort = ExecutionChoiceButton()
    private let permission = ExecutionChoiceButton()
    private let more = WorkspaceActionButton(symbol: "ellipsis.circle", label: L10n.text("更多执行选项"))
    private var input: (() -> ComposerContext?)?
    private weak var windowModel: ConversationWindowModel?
    var finishSelection: (() -> Void)?
    var options: () -> ExecutionOptionsMenu? = { nil }

    override func loadView() {
        location.target = self
        location.action = #selector(openLocation)
        location.setAccessibilityIdentifier("composer-location-choices")
        location.setAccessibilityLabel(L10n.text("执行位置"))
        location.cell?.lineBreakMode = .byTruncatingMiddle
        location.setContentCompressionResistancePriority(.init(600), for: .horizontal)
        locationDetail.font = AppearancePreferences.shared.values.uiFont(size: 11)
        locationDetail.textColor = .secondaryLabelColor
        locationDetail.lineBreakMode = .byTruncatingMiddle
        locationDetail.setContentCompressionResistancePriority(.defaultLow, for: .horizontal)
        locationRow.alignment = .centerY
        locationRow.spacing = 8
        agent.choices = { [weak self] in self?.agentMenu() }
        agent.setAccessibilityIdentifier("composer-agent-choices")
        agent.setAccessibilityLabel(L10n.text("代理"))
        agent.cell?.lineBreakMode = .byTruncatingMiddle
        agent.setContentCompressionResistancePriority(.defaultLow, for: .horizontal)
        effort.choices = { [weak self] in self?.effortMenu() }
        effort.setAccessibilityIdentifier("composer-effort-choices")
        effort.setAccessibilityLabel(L10n.text("推理强度"))
        permission.choices = { [weak self] in self?.options()?.permissions() }
        permission.setAccessibilityIdentifier("composer-permissions")
        permission.setAccessibilityLabel(L10n.text("权限模式"))
        permission.cell?.lineBreakMode = .byTruncatingTail
        more.perform = { [weak self] in
            guard let self, let menu = options()?.more() else { return }
            ExecutionMenuItem.popup(menu, from: more)
        }
        more.setAccessibilityIdentifier("composer-execution-options")
        more.widthAnchor.constraint(equalToConstant: 24).isActive = true
        effort.cell?.lineBreakMode = .byTruncatingTail
        effort.setContentCompressionResistancePriority(.init(600), for: .horizontal)
        permission.setContentCompressionResistancePriority(.init(500), for: .horizontal)
        more.setContentCompressionResistancePriority(.required, for: .horizontal)
        let footer = NSStackView(views: [agent, effort, NSView(), permission, more])
        footer.orientation = .horizontal
        footer.alignment = .centerY
        footer.distribution = .fill
        footer.spacing = 8
        footer.detachesHiddenViews = true
        let stack = NSStackView.executionPopoverStack([list.search, list.scroll, locationRow, footer])
        locationRow.widthAnchor.constraint(lessThanOrEqualTo: list.scroll.widthAnchor).isActive = true
        location.widthAnchor.constraint(lessThanOrEqualToConstant: 200).isActive = true
        stack.distribution = .fill
        stack.widthAnchor.constraint(equalToConstant: Self.contentSize.width).isActive = true
        list.scroll.setContentHuggingPriority(.defaultLow, for: .vertical)
        list.scroll.heightAnchor.constraint(greaterThanOrEqualToConstant: 230).isActive = true
        list.searchChanged = { [weak self] in self?.renderList(resetScroll: true) }
        list.choose = { [weak self] row in self?.select(row) }
        view = stack
    }

    override func viewDidAppear() {
        super.viewDidAppear()
        view.window?.makeFirstResponder(list.search)
    }

    func update(input: @escaping () -> ComposerContext?, window: ConversationWindowModel, reset: Bool) {
        loadViewIfNeeded()
        self.input = input
        windowModel = window
        if reset { list.reset() }
        guard let context = input() else {
            list.reset()
            return
        }
        refresh(context)
    }

    private func refresh(_ context: ComposerContext) {
        updateLocation(context)
        let runtime = context.store.device.runtimeInstances.first { $0.id == context.nextTurnAgentID }
        agent.title = runtime?.name ?? L10n.text("选择代理")
        agent.setAccessibilityValue(runtime?.name)
        agent.toolTip = context.executionChoicesEditable ? L10n.text("选择执行代理") : readOnly(context)
        agent.setAccessibilityHelp(agent.toolTip)
        agent.isEnabled = context.executionChoicesEditable && !agents(context).isEmpty
        effort.title = context.displayedEffort ?? L10n.text("推理强度")
        effort.setAccessibilityValue(context.displayedEffort)
        if !context.executionChoicesEditable {
            effort.toolTip = readOnly(context)
        } else {
            effort.toolTip = context.nextTurn?.effortObservationCaption
                ?? context.store.effortPreparationIssue(for: context.nextTurn) ?? L10n.text("选择推理强度")
        }
        effort.setAccessibilityHelp(effort.toolTip)
        effort.isEnabled = context.executionChoicesEditable && (!context.reasoningEffortOptions.isEmpty || context.nextTurn?.choice.effort != nil)
        let mode = context.effectivePermissionMode
        permission.title = mode?.localizedLabel ?? L10n.text("权限模式")
        permission.setAccessibilityValue(mode?.localizedLabel)
        permission.toolTip = context.usesOwnerSettings ? readOnly(context) : mode?.localizedDetail ?? L10n.text("选择权限模式")
        permission.isEnabled = !context.usesOwnerSettings
        permission.setAccessibilityHelp(permission.toolTip)
        permission.contentTintColor = mode?.allowsFullAccess == true ? .systemOrange : nil
        permission.isHidden = mode == nil && context.permissionModeOptions.isEmpty && context.nextTurn?.chosenPermissionUnavailable != true
        renderList()
    }

    private func updateLocation(_ context: ComposerContext) {
        guard context.canChangeProject, context.draftProject != nil, let window = windowModel else {
            locationRow.isHidden = true
            return
        }
        let place = ComposerExecutionLocation(context, window: window)
        let project = window.composerProject(for: context)
        let count = project.map { window.composerProjectTargets(for: $0, input: context).count } ?? 0
        locationRow.isHidden = !place.unresolved && count <= 1
        location.title = place.unresolved ? L10n.text("选择执行位置") : place.device
        let onDevice = context.nextTurnAgentID.map(context.store.device.runsOnDevice) == true
        let path = place.path.map { TargetPathDisplay.path($0) }
        locationDetail.stringValue = place.unresolved ? "" : [onDevice ? nil : place.environment, path]
            .compactMap { $0 }.joined(separator: L10n.text("，"))
        location.toolTip = place.unresolved ? location.title : place.detail
        locationDetail.toolTip = location.toolTip
        location.setAccessibilityValue(location.toolTip)
    }

    @objc private func openLocation() {
        guard let menu = options()?.location() else { return }
        ExecutionMenuItem.popup(menu, from: location)
    }

    private func agents(_ context: ComposerContext) -> [RuntimeInstance] {
        let store = context.store
        return store.device.enabledRuntimeInstances.filter { !store.isSideChat || store.device.supportsSideChat(agentID: $0.id) }
    }

    private func readOnly(_ context: ComposerContext) -> String {
        if context.usesOwnerSettings { return L10n.text("沿用持有方的模型、推理强度和权限。") }
        return context.store.loadedParentConversationID != nil ? L10n.text("子代理的执行配置由父会话继续") : L10n.text("此消息的执行配置只可查看")
    }

    private func renderList(resetScroll: Bool = false) {
        guard let context = input?() else { return }
        let catalog = context.modelCatalog
        let visibleModels = catalog?.models == nil ? [] : context.modelChoices
        let selected = context.chosenModel
        let next = context.nextTurn
        let inherited = next?.hasCurrent == true
        let inheritedTitle = inherited ? L10n.text("沿用当前") : L10n.text("代理默认")
        let inheritedName = next?.currentModel.flatMap { selection in visibleModels.first { $0.selection == selection }?.name }
        let inheritedDetail = inherited ? inheritedName : visibleModels.first(where: \.isDefault)?.name
        var defaults = [ExecutionPickerList.Row(
            id: Choice.inherited, title: inheritedTitle, detail: inheritedDetail ?? "",
            enabled: context.canSwitchModel && context.store.loadedParentConversationID == nil,
            checked: context.chosenModel == nil
        )]
        if let retained = context.retainedQueueModelName {
            defaults.append(.init(id: Choice.recorded, title: retained + L10n.text("（原配置）"), detail: L10n.text("保存时保留原配置"), enabled: false, checked: true))
        }
        if let selected, !context.chosenModelUnavailable, context.retainedQueueModelName == nil,
           runtimeModelEntry(selection: selected, models: visibleModels) == nil {
            defaults.append(.init(id: Choice.recorded, title: next?.modelName ?? L10n.text("所选模型"),
                                  detail: L10n.text("已选模型，尚未确认"), enabled: false, checked: true))
        }
        let gateway = context.store.device.gateway
        let providers = Dictionary(gateway.providers.flatMap { provider in
            provider.models.map { ($0.recordKey, (provider.name, $0)) }
        }, uniquingKeysWith: { first, _ in first })
        let routes = Dictionary(gateway.routes.map { ($0.recordKey, $0) }, uniquingKeysWith: { first, _ in first })
        var native: [ExecutionPickerList.Row] = []
        var managed: [ExecutionPickerList.Row] = []
        for model in visibleModels {
            var row = ExecutionPickerList.Row(id: Choice.model(model.selection), title: model.name,
                                             enabled: context.canSwitchModel, checked: model.selection == selected)
            switch model.selection {
            case .native(let provider, let id):
                row.fullDetail = [provider, id].compactMap { $0 }.joined(separator: L10n.text("，"))
                native.append(row)
            case .managed(let key):
                if let route = routes[key] {
                    row.title = route.name
                    let leaves = context.store.device.expandedMembers(route.members)
                    let members = leaves.compactMap { providers[$0]?.0 }.reduce(into: [String]()) {
                        if !$0.contains($1) { $0.append($1) }
                    }.joined(separator: L10n.text("、"))
                    row.detail = L10n.text("{value}路由", route.strategy.label)
                    if !members.isEmpty { row.fullDetail = L10n.text("{0}路由，{1}", route.strategy.label, members) }
                    row.aliases = [key] + leaves.compactMap { providers[$0]?.1.providerModelId }
                } else if let (name, providerModel) = providers[key] {
                    row.title = providerModel.displayName
                    row.detail = name
                    row.fullDetail = name + L10n.text("，") + providerModel.providerModelId
                    row.aliases = [key, model.name]
                } else {
                    row.fullDetail = model.providerModelId
                    row.aliases = [key]
                }
                if next?.sameAccountModelKeys.contains(key) == true {
                    let association = L10n.text("与 Codex 同一账号")
                    row.detail = [row.detail, association].filter { !$0.isEmpty }.joined(separator: L10n.text("，"))
                    row.fullDetail = [row.fullDetail, association].compactMap { $0 }.joined(separator: L10n.text("，"))
                }
                managed.append(row)
            }
        }
        let query = list.query
        var rows: [ExecutionPickerList.Row] = []
        func notice(_ id: Choice, _ text: String, retry: String? = nil) {
            rows.append(.init(id: id, title: text, enabled: false, kind: .notice(retry: retry)))
        }
        if !context.executionChoicesEditable { notice(.access, readOnly(context)) }
        rows.append(contentsOf: defaults.filter { $0.matches(query) })
        if context.chosenModelUnavailable && context.retainedQueueModelName == nil {
            if context.promptsForUnavailableModel {
                let name = context.nextTurn?.modelName ?? L10n.text("所选模型")
                let title = context.nextTurn?.modelUnavailableReason == .noAvailableMembers
                    ? L10n.text("{value}（无可用成员）", name) : L10n.text("{value}（已停用）", name)
                rows.append(.init(id: Choice.disabledModel, title: title,
                                  detail: context.availabilityIssue ?? "", enabled: false, checked: true))
                if let enable = context.disabledModelObject?.enableTitle {
                    rows.append(.init(id: Choice.enableDisabledModel, title: enable, enabled: true, kind: .action))
                }
            } else {
                notice(.unavailable, L10n.text("所选模型不可用，请重新选择。"))
            }
        }
        func appendGroup(_ title: String, _ models: [ExecutionPickerList.Row]) {
            let matching = models.filter { $0.matches(query) }
            guard !matching.isEmpty else { return }
            rows.append(.init(id: Choice.section(title), title: title, enabled: false, kind: .header))
            // Keep identifiers visible when they distinguish equal names or explain a search result.
            let names = Dictionary(grouping: models, by: { $0.title.lowercased() })
            for var row in matching {
                if let full = row.fullDetail,
                   names[row.title.lowercased(), default: []].count > 1 ||
                    (!query.isEmpty && !row.title.localizedStandardContains(query) && full.localizedStandardContains(query)) {
                    row.detail = full
                }
                rows.append(row)
            }
        }
        if let caption = (catalog ?? .unread).caption {
            notice(.catalog, caption, retry: context.canSwitchModel && catalog?.isLoading != true ? L10n.text("重新读取模型") : nil)
        }
        appendGroup(L10n.text("代理原生"), native)
        appendGroup(L10n.text("Velune 管理"), managed)
        if acceptsNativeID(query, context: context) && !rows.contains(where: { $0.kind == .choice }) {
            rows.append(.init(id: Choice.nativeID(query), title: query, detail: L10n.text("按模型 ID 选择"), enabled: true, checked: false))
        }
        if !rows.contains(where: { $0.kind == .choice }) && catalog?.models != nil && catalog?.isLoading != true && catalog?.failure == nil && !query.isEmpty {
            notice(.noMatches, L10n.text("没有匹配的模型。"))
        }
        list.replace(rows, resetScroll: resetScroll)
    }

    private func acceptsNativeID(_ id: String, context: ComposerContext) -> Bool {
        context.canSwitchModel && context.editingTarget == nil && !context.store.isSideChat
            && context.nextTurn?.runtimeType == .claudeCode && claudeModelIdCanBeEntered(id: id)
    }

    private func select(_ row: AnyHashable) {
        guard let context = input?(), context.canSwitchModel, let row = row.base as? Choice else { return }
        let selection: ModelSelection?
        switch row {
        case .inherited: selection = nil
        case .model(let model):
            guard context.modelChoices.contains(where: { $0.selection == model }) else { return }
            selection = model
        case .nativeID(let id):
            guard acceptsNativeID(id, context: context) else { return }
            selection = .native(providerId: nil, modelId: id)
        case .catalog:
            if context.canSwitchModel && context.modelCatalog?.isLoading != true { context.reloadModelCatalog() }
            return
        case .enableDisabledModel:
            context.disabledModelObject?.enable(on: context.store.device)
            return
        case .recorded, .disabledModel, .section, .access, .unavailable, .noMatches: return
        }
        if selection == context.chosenModel {
            finishSelection?()
            return
        }
        context.selectModel(selection)
        // Message editors publish their new target on the next render. Never use the old model’s levels.
        guard let updated = input?(), updated.chosenModel == selection else { return }
        refresh(updated)
        if updated.nextTurn?.effortReady == true && updated.reasoningEffortOptions.isEmpty { finishSelection?() }
    }

    private func agentMenu() -> NSMenu? {
        guard let currentInput = input, let context = currentInput() else { return nil }
        let menu = ExecutionMenuItem.menu()
        for runtime in agents(context) {
            menu.addItem(ExecutionMenuItem(runtime.name, checked: context.nextTurnAgentID == runtime.id,
                                           enabled: context.executionChoicesEditable) { [weak self] in
                guard let self, let current = currentInput(),
                      agents(current).contains(where: { $0.id == runtime.id }) else { return }
                windowModel?.chooseComposerAgent(runtime, for: current)
            })
        }
        return menu
    }

    private func effortMenu() -> NSMenu? {
        guard let currentInput = input, let context = currentInput(), context.executionChoicesEditable,
              !context.reasoningEffortOptions.isEmpty || context.nextTurn?.choice.effort != nil else { return nil }
        let menu = ExecutionMenuItem.menu()
        let model = context.nextTurnModel
        if context.nextTurn?.choice.effort != nil {
            menu.addItem(ExecutionMenuItem(L10n.text("沿用会话 / 代理默认"), checked: false, enabled: true) { [weak self] in
                guard let current = currentInput(), current.executionChoicesEditable, current.nextTurnModel == model else { return }
                current.selectEffort(nil)
                self?.finishSelection?()
            })
        }
        for level in context.reasoningEffortOptions {
            menu.addItem(ExecutionMenuItem(level, checked: level == context.displayedEffort,
                                           enabled: context.executionChoicesEditable) { [weak self] in
                guard let current = currentInput(), current.executionChoicesEditable, current.nextTurnModel == model else { return }
                current.selectEffort(level)
                self?.finishSelection?()
            })
        }
        return menu
    }

#if VELUNE_DEV_CHECKS
    var checkList: ExecutionPickerList { list }
    var checkAgents: NSMenu? { agentMenu() }
    var checkEfforts: NSMenu? { effortMenu() }
#endif
}

// A pull-down leaves the displayed value under the control of the current draft.
// Resolve choices at open time, including after a catalog refresh while searching.
@MainActor private final class ExecutionChoiceButton: NSPopUpButton, NSMenuDelegate {
    var choices: (() -> NSMenu?)?

    init() {
        super.init(frame: .zero, pullsDown: true)
        addItem(withTitle: "")
        menu?.autoenablesItems = false
        menu?.delegate = self
    }

    @available(*, unavailable)
    required init?(coder: NSCoder) { fatalError("init(coder:) has not been implemented") }

    func menuNeedsUpdate(_ menu: NSMenu) {
        while menu.numberOfItems > 1 { menu.removeItem(at: menu.numberOfItems - 1) }
        guard let source = choices?() else { return }
        let items = source.items
        source.removeAllItems()
        for item in items { menu.addItem(item) }
    }
}
