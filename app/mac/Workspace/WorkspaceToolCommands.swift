import AppKit
import VeluneBindings

enum OutlineForm: Hashable {
    case popover, inPlace, listed
}

extension ConversationWindowModel {
    static func outlineForm(application: DeviceStore) -> OutlineForm {
        if application.rememberedToolLayout.layout[.outline].place != .builtIn { return .listed }
        return application.outlinePresentation == .popover ? .popover : .inPlace
    }

    static func setOutlineForm(_ form: OutlineForm, application: DeviceStore) {
        let presentation: OutlinePresentation = form == .inPlace ? .inPlace : .popover
        if form != .listed, application.outlinePresentation != presentation { application.setOutlinePresentation(presentation) }
        var initial = application.rememberedToolLayout.layout
        switch form {
        case .listed: if initial[.outline].place == .builtIn { initial.move(.outline, to: .docked(.right)) }
        case .popover, .inPlace: initial.move(.outline, to: .builtIn)
        }
        application.rememberedToolLayout.remember(initial)
    }

    func choice(for kind: ToolWindowKind) -> ToolChoice {
        let place = tools[kind].place
        if kind == .outline, place == .builtIn { return .outline(outlinePresentation) }
        return .place(place)
    }

    func choose(_ choice: ToolChoice, for kind: ToolWindowKind) {
        if kind == .agents { agentsPopover = false }
        if kind == .backgroundTasks { backgroundTasksPopover = false }
        switch choice {
        case .place(let place): tools.move(kind, to: place)
        case .outline(let presentation):
            tools.move(.outline, to: .builtIn)
            tools.outlinePresentation = presentation
        }
    }

    var showsOutline: Bool {
        guard tools[.outline].place == .builtIn else { return tools.isOpen(.outline) }
        return outlinePresentation == .popover ? outlinePopover : focused.outlineCollapsed
    }

    var outlineDisabledReason: String? {
        guard tools[.outline].place == .builtIn, !showsOutline else { return nil }
        guard hasConversationFocus, artifactSheet == nil else { return L10n.text("请先选择会话") }
        if focused.store.pendingConversationID != nil { return L10n.text("会话载入后可查看大纲") }
        return focused.store.transcript.userRows.isEmpty && focused.store.olderHistory == nil
            ? L10n.text("会话中还没有用户消息") : nil
    }

    func canToggle(_ kind: ToolWindowKind) -> Bool {
        switch kind {
        case .outline: outlineDisabledReason == nil
        case .agents: tools[kind].place != .builtIn || agentsPopover || focused.store.hasLinkedAgents
        case .backgroundTasks: tools[kind].place != .builtIn || backgroundTasksPopover || focused.store.canShowBackgroundTasks
        default: true
        }
    }

    func toggle(_ kind: ToolWindowKind) {
        guard canToggle(kind) else { return }
        if tools[kind].place == .builtIn {
            switch kind {
            case .agents: agentsPopover.toggle()
            case .backgroundTasks: backgroundTasksPopover.toggle()
            case .outline:
                switch outlinePresentation {
                case .popover: outlinePopover.toggle()
                case .inPlace: focused.outlineCollapsed.toggle()
                }
            case .sessionInfo: tools.move(.sessionInfo, to: .docked(.right))
            case .composer, .list: break
            }
        } else if tools.isOpen(kind) {
            tools.hide(kind)
        } else {
            tools.show(kind)
            detached.bringForward(kind)
        }
    }

    func shows(_ kind: ToolWindowKind) -> Bool {
        switch kind {
        case .outline: showsOutline
        case .agents where tools[.agents].place == .builtIn: agentsPopover
        case .backgroundTasks where tools[.backgroundTasks].place == .builtIn: backgroundTasksPopover
        default: tools.isOpen(kind)
        }
    }

    func placeMenu(for kind: ToolWindowKind, includingCurrent: Bool = true) -> NSMenu {
        let places = NSMenu()
        let current = choice(for: kind)
        for (choice, title) in ToolChoice.all(for: kind) where includingCurrent || choice != current {
            let entry = ClosureMenuItem(title) { [weak self] in self?.choose(choice, for: kind) }
            entry.state = choice == current ? .on : .off
            places.addItem(entry)
        }
        return places
    }

    func placeMenuItem(for kind: ToolWindowKind) -> NSMenuItem {
        let item = NSMenuItem(title: L10n.text("{value}位置", kind.title), action: nil, keyEquivalent: "")
        item.submenu = placeMenu(for: kind)
        return item
    }

    func focusComposer() {
        if !tools.panesHaveComposer, !tools.isOpen(.composer) { tools.show(.composer) }
        if tools.sharesComposer { detached.bringForward(.composer) }
        composer(for: focused).focusWhenShown()
    }
}
