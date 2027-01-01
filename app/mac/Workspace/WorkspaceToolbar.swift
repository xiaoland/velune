import AppKit
import Combine

@MainActor final class WorkspaceToolbar: NSObject, NSToolbarDelegate {
    typealias Item = ConversationToolbar.Item
    let toolbar = NSToolbar(identifier: ConversationToolbar.id)
    private unowned let model: ConversationWindowModel
    private let previewEmpty: Bool
    private let problems: MergedProblemsModel
    private var buttons: [Item: ToolbarButtonView] = [:]
    private var items: [Item: NSToolbarItem] = [:]
    private var subscriptions: Set<AnyCancellable> = []
    private var focusSubscriptions: Set<AnyCancellable> = []
    private weak var observedTab: ConversationTab?
    private weak var observedStore: ConversationStore?
    private var refreshScheduled = false
    private let popovers: WorkspaceToolPopovers
    private weak var window: NSWindow?

    init(model: ConversationWindowModel, previewEmpty: Bool) {
        self.model = model
        self.previewEmpty = previewEmpty
        popovers = WorkspaceToolPopovers(model: model)
        problems = model.application.mergedProblems
        super.init()
        toolbar.delegate = self
        toolbar.displayMode = .iconOnly
        if #available(macOS 26, *) {
            toolbar.allowsUserCustomization = true
            toolbar.autosavesConfiguration = true
        }
        let changes: [AnyPublisher<Void, Never>] = [
            model.objectWillChange.map { _ in () }.eraseToAnyPublisher(),
            model.toolLayouts
                .map { layout in
                    [ToolWindowKind.outline, .agents, .backgroundTasks].map { kind in
                        [layout[kind].place == .builtIn, layout.isOpen(kind)]
                    }
                }
                .removeDuplicates().map { _ in () }.eraseToAnyPublisher(),
            model.aggregated.objectWillChange.map { _ in () }.eraseToAnyPublisher(),
            model.list.device.objectWillChange.map { _ in () }.eraseToAnyPublisher(),
            problems.objectWillChange.map { _ in () }.eraseToAnyPublisher(),
            KeyboardShortcutSettings.shared.objectWillChange.map { _ in () }.eraseToAnyPublisher(),
        ]
        for change in changes { change.sink { [weak self] in self?.scheduleRefresh() }.store(in: &subscriptions) }
        if #unavailable(macOS 26) {
            ToolbarSettings.shared.objectWillChange.sink { [weak self] in
                DispatchQueue.main.async { self?.arrange() }
            }.store(in: &subscriptions)
        }
    }

    func attach(to window: NSWindow) {
        self.window = window
        refresh()
    }

    private var arrangement: [NSToolbarItem.Identifier] {
        let editor: [Item]
        if #available(macOS 26, *) {
            editor = ToolbarButton.allCases.filter { !ToolbarButton.hiddenByDefault.contains($0) }.compactMap(Item.init)
        } else {
            editor = ToolbarSettings.shared.shown.compactMap(Item.init)
        }
        let navigation: [Item] = [.back, .forward, .device, .operations]
        var identifiers: [NSToolbarItem.Identifier] = [.toggleSidebar, .sidebarTrackingSeparator]
        identifiers += navigation.map(\.identifier)
        identifiers.append(.flexibleSpace)
        identifiers += editor.map(\.identifier)
        identifiers.append(.inspectorTrackingSeparator)
        return identifiers
    }

    private func arrange() {
        let wanted = arrangement
        guard toolbar.itemIdentifiers != wanted else { return }
        toolbar.itemIdentifiers = wanted
        refresh()
    }

    func toolbarDefaultItemIdentifiers(_ toolbar: NSToolbar) -> [NSToolbarItem.Identifier] { arrangement }

    func toolbarAllowedItemIdentifiers(_ toolbar: NSToolbar) -> [NSToolbarItem.Identifier] {
        [.toggleSidebar, .sidebarTrackingSeparator, .inspectorTrackingSeparator, .flexibleSpace, .space]
            + Item.allCases.map(\.identifier)
    }

    func toolbar(_ toolbar: NSToolbar, itemForItemIdentifier identifier: NSToolbarItem.Identifier,
                 willBeInsertedIntoToolbar flag: Bool) -> NSToolbarItem? {
        guard let kind = Item(rawValue: identifier.rawValue) else { return nil }
        let item = NSToolbarItem(itemIdentifier: identifier)
        item.label = title(kind)
        item.paletteLabel = title(kind)
        switch kind {
        case .device:
            let name = model.device.map { DeviceHub.shared?.name(of: $0) ?? L10n.text("远程设备") } ?? ""
            let label = NSTextField(labelWithString: name)
            label.textColor = .secondaryLabelColor
            label.font = AppearancePreferences.shared.values.uiFont(size: 12)
            let icon = NSImageView()
            icon.image = NSImage(systemSymbolName: "desktopcomputer", accessibilityDescription: nil)
            icon.contentTintColor = .secondaryLabelColor
            icon.setAccessibilityElement(false)
            let badge = NSStackView(views: [icon, label])
            badge.orientation = .horizontal
            badge.alignment = .centerY
            badge.spacing = 5
            item.view = badge
            item.toolTip = L10n.text("此窗口的设备：{value}", name)
            badge.toolTip = item.toolTip
            item.isHidden = model.device == nil
        case .operations:
            let status = WorkspaceOperationsView(aggregated: model.aggregated)
            status.update()
            item.view = status
            item.isHidden = model.aggregated.conversationManagement.isEmpty
        default:
            let button = ToolbarButtonView(symbol: symbol(kind), label: title(kind), identifier: accessibilityIdentifier(kind),
                                           toggles: [.outline, .subAgents, .backgroundTasks, .pin].contains(kind))
            button.perform = { [weak self] in self?.perform(kind) }
            buttons[kind] = button
            item.view = button
            button.contextMenu = { [weak self] in self?.menu(for: kind) }
            let tool: ToolWindowKind? = switch kind {
            case .outline: .outline
            case .subAgents: .agents
            case .backgroundTasks: .backgroundTasks
            default: nil
            }
            if let tool {
                button.dragBegan = { [weak self, weak button] press, now in
                    guard let button else { return false }
                    return ToolDrag.beginIfMoved(kind: tool, model: self?.model, view: button, pressed: press, current: now)
                }
            }
        }
        items[kind] = item
        if flag { scheduleRefresh() }
        return item
    }

    private func menu(for item: Item) -> NSMenu? {
        switch item {
        case .reload:
            let menu = NSMenu()
            let store = model.focused.store
            menu.autoenablesItems = false
            let conversation = ClosureMenuItem(L10n.text("刷新当前会话")) { [weak store] in store?.reloadFromRuntimes() }
            let device = ClosureMenuItem(L10n.text("刷新设备状态")) { [weak store] in store?.reloadDeviceState() }
            conversation.isEnabled = store.canReloadFromRuntimes
            device.isEnabled = store.canReloadFromRuntimes
            menu.addItem(conversation)
            menu.addItem(device)
            return menu
        case .outline: return model.placeMenu(for: .outline)
        case .subAgents: return model.placeMenu(for: .agents)
        case .backgroundTasks: return model.placeMenu(for: .backgroundTasks)
        default: return nil
        }
    }

    private func title(_ item: Item) -> String {
        switch item {
        case .back: L10n.text("后退")
        case .forward: L10n.text("前进")
        case .device: L10n.text("设备")
        case .operations: L10n.text("会话操作")
        case .reload: L10n.text("刷新当前会话")
        case .outline: L10n.text("会话大纲")
        case .subAgents: L10n.text("协作 Agent")
        case .backgroundTasks: L10n.text("后台任务")
        case .pin: L10n.text("保持在最前面")
        case .split: L10n.text("拆分")
        case .problems: L10n.text("问题")
        }
    }

    private func symbol(_ item: Item) -> String {
        switch item {
        case .back: "chevron.backward"
        case .forward: "chevron.forward"
        case .reload: "arrow.clockwise"
        case .outline: "list.bullet"
        case .subAgents: "person.2"
        case .backgroundTasks: "terminal"
        case .pin: "pin"
        case .split: "rectangle.split.2x1"
        case .problems: "exclamationmark.triangle"
        case .device, .operations: ""
        }
    }

    private func accessibilityIdentifier(_ item: Item) -> String {
        switch item {
        case .back: "conversation-back"
        case .forward: "conversation-forward"
        default: "conversation-toolbar-\(item.rawValue)"
        }
    }

    private func perform(_ item: Item) {
        let tab = model.focused
        switch item {
        case .back: tab.goBack()
        case .forward: tab.goForward()
        case .reload: tab.store.reloadFromRuntimes()
        case .outline: model.toggle(.outline)
        case .subAgents: model.toggle(.agents)
        case .backgroundTasks: model.toggle(.backgroundTasks)
        case .pin: model.pinned.toggle()
        case .split: model.split(NSEvent.modifierFlags.contains(.option) ? .vertical : .horizontal)
        case .problems: AuxiliaryWindows.shared.showProblems()
        case .device, .operations: break
        }
        refresh()
    }

    private func scheduleRefresh() {
        guard !refreshScheduled else { return }
        refreshScheduled = true
        DispatchQueue.main.async { [weak self] in
            guard let self else { return }
            self.refreshScheduled = false
            self.refresh()
        }
    }

    private func follow(_ tab: ConversationTab) {
        guard tab !== observedTab || tab.store !== observedStore else { return }
        observedTab = tab
        observedStore = tab.store
        focusSubscriptions = [
            tab.objectWillChange.sink { [weak self] _ in self?.scheduleRefresh() },
            tab.store.objectWillChange.sink { [weak self] _ in self?.scheduleRefresh() },
            tab.store.transcript.objectWillChange.sink { [weak self] _ in self?.scheduleRefresh() },
            tab.store.reloadFeedback.objectWillChange.sink { [weak self] _ in self?.scheduleRefresh() },
        ]
    }

    func refresh() {
        let windowTitle = model.namedWindow?.name ?? (previewEmpty ? L10n.text("新会话") : model.focusedEditor.title)
        if let window, window.title != windowTitle { window.title = windowTitle }
        let tab = model.focused
        follow(tab)
        let store = tab.store
        let shortcuts = KeyboardShortcutSettings.shared
        let tools = model.tools
        let focus = model.hasConversationFocus
        popovers.follow(tab)

        setHidden(.device, model.device == nil)
        setHidden(.operations, model.aggregated.conversationManagement.isEmpty)
        (items[.operations]?.view as? WorkspaceOperationsView)?.update()
        setHidden(.subAgents, !(focus && model.canToggle(.agents)))
        setHidden(.backgroundTasks, !(focus && model.canToggle(.backgroundTasks)))
        setHidden(.pin, !(!model.hasToolWindows || model.pinned))

        let back = focus && store.navigation.back != nil
        let forward = focus && store.navigation.forward != nil
        update(.back, enabled: back, help: shortcuts.help(back ? L10n.text("回到之前查看的会话") : L10n.text("当前没有可后退的会话"), .back))
        update(.forward, enabled: forward, help: shortcuts.help(forward ? L10n.text("前往后退前的会话") : L10n.text("当前没有可前进的会话"), .forward))
        let reload = store.reloadFeedback.phase
        let reloadHint = switch reload {
        case .reading: L10n.text("正在刷新…")
        case .done: L10n.text("已是最新")
        case .idle: store.reloadDisabledReason ?? L10n.text("重新读取会话、控制状态和输入执行配置，右键可刷新设备状态")
        }
        buttons[.reload]?.isWorking = reload == .reading
        buttons[.reload]?.set(symbol: reload == .done ? "checkmark" : symbol(.reload), label: reload == .done ? L10n.text("已是最新") : title(.reload))
        update(.reload, enabled: reload != .reading && store.canReloadFromRuntimes, help: shortcuts.help(reloadHint, .reload))

        let outlineShown = model.showsOutline
        let outlineReason = model.outlineDisabledReason
        let inPlace = tools[.outline].place == .builtIn && model.outlinePresentation == .inPlace
        let outlineHint = inPlace ? (outlineShown ? L10n.text("展开完整会话") : L10n.text("折叠为用户消息大纲")) : (outlineShown ? L10n.text("隐藏会话大纲") : L10n.text("显示会话大纲"))
        update(.outline, on: outlineShown, enabled: outlineReason == nil,
               help: shortcuts.help(outlineReason ?? outlineHint, .showOutline))

        let running = LinkedAgent.all(of: store).contains { store.device.isConversationRunning($0.id) }
        let agents = model.shows(.agents)
        let agentsHint = tools[.agents].place == .builtIn ? LinkedAgent.summary(of: store)
            : agents ? L10n.text("隐藏协作 Agent") : L10n.text("显示协作 Agent")
        update(.subAgents, on: agents, help: shortcuts.help(agentsHint, .showAgents))
        buttons[.subAgents]?.set(symbol: running ? "person.2.fill" : "person.2", label: title(.subAgents))
        let tasks = model.shows(.backgroundTasks)
        let tasksHint = tools[.backgroundTasks].place == .builtIn ? L10n.text("查看后台任务")
            : tasks ? L10n.text("隐藏后台任务") : L10n.text("显示后台任务")
        update(.backgroundTasks, on: tasks, help: shortcuts.help(tasksHint, .showBackgroundTasks))

        update(.pin, on: model.pinned, help: model.pinned ? L10n.text("不再保持在其他应用的窗口前面") : L10n.text("保持在其他应用的窗口前面"))
        buttons[.pin]?.set(symbol: model.pinned ? "pin.fill" : "pin", label: title(.pin))
        update(.split, help: shortcuts.help(L10n.text("在右侧拆分出新面板"), .splitRight) + L10n.text("；") + shortcuts.help(L10n.text("按住 Option 点按则向下拆分"), .splitDown))

        let active = problems.unresolvedCount
        setHidden(.problems, active == 0 && problems.entries.isEmpty)
        if let button = buttons[.problems] {
            let title = active > 0 ? "\(active)" : ""
            if button.title != title {
                button.title = title
                button.imagePosition = active > 0 ? .imageLeading : .imageOnly
            }
            button.setAccessibilityLabel(L10n.text("问题，{value} 项未恢复", String(active)))
        }
        update(.problems, help: L10n.text("查看问题与历史诊断"))

        popovers.present(.outline, anchor: model.outlinePopover ? popoverAnchor(.outline) : nil, shown: model.outlinePopover
                && tools[.outline].place == .builtIn && model.outlinePresentation == .popover)
        popovers.present(.agents, anchor: model.agentsPopover ? popoverAnchor(.subAgents) : nil, shown: model.agentsPopover && tools[.agents].place == .builtIn)
        popovers.present(.backgroundTasks, anchor: model.backgroundTasksPopover ? popoverAnchor(.backgroundTasks) : nil, shown: model.backgroundTasksPopover && tools[.backgroundTasks].place == .builtIn)
    }

    func popoverAnchor(_ kind: Item) -> NSView? {
        if toolbar.isVisible, let item = toolbar.visibleItems?.first(where: { $0.itemIdentifier == kind.identifier }),
           let button = item.view, button.window != nil, !button.isHiddenOrHasHiddenAncestor { return button }
        return model.view(of: model.focusedPaneID)
    }

    private func setHidden(_ kind: Item, _ hidden: Bool) {
        guard let item = items[kind], item.isHidden != hidden else { return }
        item.isHidden = hidden
    }

    private func update(_ kind: Item, on: Bool = false, enabled: Bool = true, help: String) {
        guard let button = buttons[kind] else { return }
        let state: NSControl.StateValue = on ? .on : .off
        if button.state != state { button.state = state }
        if button.isEnabled != enabled { button.isEnabled = enabled }
        if button.toolTip != help {
            button.toolTip = help
            button.setAccessibilityHelp(help)
        }
        items[kind]?.toolTip = help
    }
}
