import AppKit
import Combine
import VeluneBindings

@MainActor private struct ExecutionPickerScope: Equatable {
    let tab: ObjectIdentifier
    let store: ObjectIdentifier
    let composer: UUID
    let loaded: String?
    let selected: String?
    let agent: String?
    let space: String?

    init(_ input: ComposerContext) {
        tab = ObjectIdentifier(input.tab)
        store = ObjectIdentifier(input.store)
        composer = input.model.id
        loaded = input.store.loadedConversationID
        selected = input.store.selectedConversationID
        agent = input.nextTurnAgentID
        let key = input.usesCohubSpaces
            ? input.nextTurnAgentID.flatMap { input.store.creationProjectKey(for: $0) } ?? input.store.loadedConversationCreationProject?.key
            : nil
        space = key.flatMap(CohubSpaceReference.spaceID(fromProjectKey:)) ?? key
    }

    func sharesConversation(with other: Self) -> Bool {
        tab == other.tab && store == other.store && composer == other.composer
            && loaded == other.loaded && selected == other.selected
    }
}

@MainActor final class ExecutionBarView {
    let choicesView = NSStackView()
    let status = StatusLineController()
    private let whereTo = ComposerButton("", symbol: "folder")
    private let who = ComposerButton("", symbol: "slider.horizontal.3")
    private let measurer: NSButton = {
        let button = ComposerButton("", symbol: "slider.horizontal.3")
        button.imagePosition = .imageLeading
        return button
    }()
    private let whoPopover = NSPopover()
    private let locationPopover = NSPopover()
    private var scope: ExecutionPickerScope?
    private var scopeRevision = UUID()
    private var input: ComposerContext?
    private weak var window: ConversationWindowModel?
    private var wrappedWidth: CGFloat?
    private var labels: (title: String, summary: String, help: String, titleWidth: CGFloat)?
    private var compact: Bool { wrappedWidth != nil }
    private lazy var agentWidthLimit = who.widthAnchor.constraint(lessThanOrEqualToConstant: 360)
    private lazy var locationWidthLimit = whereTo.widthAnchor.constraint(lessThanOrEqualToConstant: 160)
    private var workspaceRead: String?
    private var workspaceEpoch: UInt64?
    private var projectCatalogObservation: AnyCancellable?
#if VELUNE_DEV_CHECKS
    private var inspectPopovers = false
#endif

    init() {
        choicesView.orientation = .horizontal
        choicesView.alignment = .centerY
        choicesView.spacing = 10
        choicesView.detachesHiddenViews = true
        for button in [whereTo, who] {
            button.cell?.lineBreakMode = .byTruncatingMiddle
            choicesView.addArrangedSubview(button)
            button.setContentHuggingPriority(.defaultHigh, for: .horizontal)
            button.heightAnchor.constraint(greaterThanOrEqualToConstant: 22).isActive = true
            button.widthAnchor.constraint(greaterThanOrEqualToConstant: 30).isActive = true
        }
        who.setAccessibilityIdentifier("composer-agent-model")
        who.setAccessibilityLabel(L10n.text("执行设置"))
        whereTo.setAccessibilityIdentifier("composer-execution-location")
        whereTo.setAccessibilityLabel(L10n.text("项目"))
        who.perform = { [weak self] in self?.toggleWho() }
        whereTo.perform = { [weak self] in self?.toggleLocation() }
        status.chooseModel = { [weak self] in self?.showWho() }
        for popover in [whoPopover, locationPopover] {
            popover.behavior = .semitransient
            popover.animates = false
        }
        whoPopover.contentSize = AgentModelPickerController.contentSize
        locationPopover.contentSize = NSSize(width: ExecutionLocationPickerController.contentWidth, height: 415)
        agentWidthLimit.priority = .defaultHigh
        locationWidthLimit.priority = .init(999)
        NSLayoutConstraint.activate([agentWidthLimit, locationWidthLimit])
        who.setContentCompressionResistancePriority(.defaultLow, for: .horizontal)
        whereTo.setContentCompressionResistancePriority(.init(751), for: .horizontal)
    }

    func setWrappedWidth(_ width: CGFloat?) {
        guard wrappedWidth != width else { return }
        let wasCompact = compact
        wrappedWidth = width
        if compact != wasCompact {
            choicesView.spacing = compact ? 6 : 10
            agentWidthLimit.isActive = !compact
            status.setCompact(compact)
        }
        layoutLabels()
    }

    func update(context: ComposerContext, window: ConversationWindowModel) {
        let next = ExecutionPickerScope(context)
        let refresh = scope != next
        let changedConversation = scope?.sharesConversation(with: next) != true
        if refresh || self.window !== window { scopeRevision = UUID() }
        if changedConversation {
            whoPopover.close()
            locationPopover.close()
            workspaceRead = nil
        }
        self.scope = next
        self.input = context
        if self.window !== window {
            projectCatalogObservation = window.aggregated.$composerProjectCatalog.dropFirst().receive(on: RunLoop.main).sink { [weak self, weak window] _ in
                guard let self, let window, self.window === window else { return }
                render()
                guard let current = scopedInput() else { return }
                if let picker = whoPopover.contentViewController as? AgentModelPickerController, whoPopover.isShown {
                    picker.update(input: current, window: window, reset: false)
                }
                if let picker = locationPopover.contentViewController as? ExecutionLocationPickerController, locationPopover.isShown {
                    picker.update(input: current, window: window, reset: false)
                }
            }
        }
        self.window = window
        if context.workspaceRuntime?.id != workspaceRead || context.store.device.lastConnectedEpoch != workspaceEpoch {
            workspaceRead = context.workspaceRuntime?.id
            workspaceEpoch = context.store.device.lastConnectedEpoch
            context.loadRuntimeWorkspaces()
        }
        render()
        status.update(context, reset: changedConversation)
        guard let current = scopedInput() else { return }
        if let picker = whoPopover.contentViewController as? AgentModelPickerController, whoPopover.isShown || refresh || isInspecting {
            picker.update(input: current, window: window, reset: refresh)
        }
        if let picker = locationPopover.contentViewController as? ExecutionLocationPickerController, locationPopover.isShown || refresh || isInspecting {
            picker.update(input: current, window: window, reset: refresh)
        }
    }

    private var isInspecting: Bool {
#if VELUNE_DEV_CHECKS
        inspectPopovers
#else
        false
#endif
    }

    private func scopedInput() -> (() -> ComposerContext?)? {
        guard let expected = scope else { return nil }
        let revision = scopeRevision
        return { [weak self] in
            guard let self, let input, scopeRevision == revision else { return nil }
            let latest = input.editingTarget == nil ? ComposerContext(tab: input.tab, model: input.model) : input
            return ExecutionPickerScope(latest) == expected ? latest : nil
        }
    }

    private func render() {
        guard let input, let window else { return }
        let store = input.store
        var agent = store.device.runtimeInstances.first { $0.id == input.nextTurnAgentID }?.name
        if agent != nil, store.device.disabledEnvironment(for: input.nextTurnAgentID) != nil {
            agent = agent.map { L10n.text("{value}（环境已停用）", $0) }
        }
        let effort = input.displayedEffort
        let display = input.modelDisplay
        let model = display.name.map { name in effort.map { L10n.text("{0}（{1}）", name, $0) } ?? name } ?? effort
        let values = [agent, model].compactMap { $0 }
        let title = values.isEmpty ? L10n.text("执行设置") : values.joined(separator: L10n.text("，"))
        let location = ComposerExecutionLocation(input, window: window)
        let showProject = input.editingTarget == nil && store.isUnsentConversation
        let place = (location.marks + [location.title, location.detail]).joined(separator: L10n.text("，"))
        let detail = [title, place, input.effectivePermissionMode?.localizedLabel].compactMap { $0 }.joined(separator: L10n.text("，"))
        let appearance = AppearancePreferences.shared.values
        let font = appearance.uiFont(size: 13)
        agentWidthLimit.constant = 360 * appearance.uiScale
        whereTo.font = font
        who.font = font
        whereTo.update(title: location.title, visible: showProject, help: place)
        whereTo.setAccessibilityValue(place)
        who.setAccessibilityValue(detail)

        let summary = display.usesDefault && effort == nil ? agent : model
        // Measure on a detached button: copying who's live cell made AppKit stop drawing its icon.
        measurer.font = font
        measurer.title = title
        labels = (title, summary ?? title, detail, measurer.cell?.cellSize.width ?? 0)
        layoutLabels()
    }

    private func layoutLabels() {
        guard let labels else { return }
        let projectLimit = 160 * AppearancePreferences.shared.values.uiScale
        locationWidthLimit.constant = wrappedWidth.map { max(30, min(projectLimit, $0 * 0.4)) } ?? projectLimit

        let available = wrappedWidth ?? .infinity
        let labelWidth = max(56, 4 * (who.font?.pointSize ?? 13))
        let iconsOnly = available < (whereTo.isHidden ? labelWidth : 2 * labelWidth + choicesView.spacing)
        let position: NSControl.ImagePosition = iconsOnly ? .imageOnly : .imageLeading
        if whereTo.imagePosition != position { whereTo.imagePosition = position }
        if who.imagePosition != position { who.imagePosition = position }
        let projectWidth = whereTo.isHidden ? 0 : min(locationWidthLimit.constant, whereTo.intrinsicContentSize.width) + choicesView.spacing
        who.update(title: labels.titleWidth + projectWidth <= available ? labels.title : labels.summary, help: labels.help)
    }

    private func toggleWho() {
        if whoPopover.isShown { whoPopover.close() }
        else { showWho() }
    }

    private func modelPicker() -> AgentModelPickerController {
        if let existing = whoPopover.contentViewController as? AgentModelPickerController { return existing }
        let picker = AgentModelPickerController()
        picker.finishSelection = { [weak self] in self?.whoPopover.close() }
        picker.options = { [weak self] in self?.options() }
        whoPopover.contentViewController = picker
        return picker
    }

    private func showWho() {
        guard let window, let current = scopedInput(), canPresent(from: who) else { return }
        locationPopover.close()
        // A tab can outlive the first catalog reply. Recheck an empty list once
        // on opening, never from a render callback or on every keystroke.
        if let context = current(), context.canSwitchModel, context.modelChoices.isEmpty,
           let id = context.nextTurnAgentID, context.modelCatalog == nil || context.modelCatalog == .ready([]) {
            context.store.loadModelCatalog(runtimeID: id, force: true)
        }
        let picker = modelPicker()
        picker.update(input: current, window: window, reset: false)
        whoPopover.show(relativeTo: who.bounds, of: who, preferredEdge: .maxY)
    }

    private func projectPicker() -> ExecutionLocationPickerController {
        if let existing = locationPopover.contentViewController as? ExecutionLocationPickerController { return existing }
        let picker = ExecutionLocationPickerController()
        picker.chooseProject = { [weak self] in self?.locationPopover.close() }
        picker.createProject = { [weak self] in
            guard let self, let options = options() else { return }
            locationPopover.close()
            options.createProject()
        }
        picker.manageProjects = { [weak self] in
            guard let self, let options = options() else { return }
            locationPopover.close()
            options.manageProjects()
        }
        locationPopover.contentViewController = picker
        return picker
    }

    private func toggleLocation() {
        if locationPopover.isShown { locationPopover.close(); return }
        guard let window, let current = scopedInput(), canPresent(from: whereTo) else { return }
        whoPopover.close()
        let picker = projectPicker()
        picker.update(input: current, window: window, reset: false)
        locationPopover.show(relativeTo: whereTo.bounds, of: whereTo, preferredEdge: .maxY)
    }

    private func options() -> ExecutionOptionsMenu? {
        guard let window, let current = scopedInput(), let input = current() else { return nil }
        return ExecutionOptionsMenu(window: window, input: input, current: current, showQuota: { [weak self] in
            guard let self else { return }
            whoPopover.close()
            status.showQuota(from: who)
        }, presentForm: { [weak self] in self?.presentForm($0) })
    }

    private func closePopovers() {
        whoPopover.close()
        locationPopover.close()
    }

    private func canPresent(from source: NSView) -> Bool {
        source.window?.isVisible == true && NSApp.activationPolicy() != .prohibited
    }

    private func presentForm(_ make: (@escaping () -> Void) -> NSViewController) {
        closePopovers()
        guard canPresent(from: who), let parent = who.window, parent.attachedSheet == nil else { return }
        let sheet = NSPanel(contentRect: NSRect(x: 0, y: 0, width: 450, height: 340),
                            styleMask: [.titled], backing: .buffered, defer: true)
        sheet.contentViewController = make { [weak sheet, weak parent] in
            if let sheet, let parent, parent.attachedSheet === sheet { parent.endSheet(sheet) }
        }
        if let size = sheet.contentView?.fittingSize, size.width > 0, size.height > 0 { sheet.setContentSize(size) }
        parent.beginSheet(sheet)
    }

#if VELUNE_DEV_CHECKS
    func checkPreparePickers() -> (AgentModelPickerController, ExecutionLocationPickerController) {
        inspectPopovers = true
        return (modelPicker(), projectPicker())
    }

    func checkScopedInput() -> (() -> ComposerContext?)? { scopedInput() }
#endif
}
