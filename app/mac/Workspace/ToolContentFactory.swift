import AppKit
import VeluneBindings

@MainActor enum ToolContentFactory {
    enum Presentation {
        case dock(DockSide), detached, popover
    }

    static func make(_ kind: ToolWindowKind, window: ConversationWindowModel, presentation: Presentation,
                     height: ((CGFloat) -> Void)? = nil,
                     dockActions: (([WorkspaceActionButton]) -> Void)? = nil,
                     dockSummary: ((String) -> Void)? = nil,
                     following: ((ToolTarget?) -> Void)? = nil) -> NSViewController {
        switch kind {
        case .composer:
            let fillsHeight = if case .dock(.bottom) = presentation { true } else { false }
            return SharedComposerController(window: window, fillsHeight: fillsHeight, heightChanged: height)
        case .list:
            switch presentation {
            case .dock(let side):
                let list = SessionListViewController(window: window, place: .docked(side), actionsInDock: dockActions != nil)
                dockActions?([list.header.filter, list.header.newConversation])
                return list
            case .detached: return SessionListViewController(window: window, place: .window)
            case .popover: return SessionListViewController(window: window, place: .builtIn)
            }
        case .sessionInfo:
            let focused = FocusedToolController(window: window, preferredSize: .zero, following: following) { tab -> NSViewController in
                SessionInfoViewController(store: tab.store)
            }
            // Docked, the panel follows the focused conversation until the user pins the one it shows.
            let pin = WorkspaceActionButton(symbol: "pin", label: L10n.text("固定当前会话"))
            pin.setAccessibilityIdentifier("session-info-pin")
            pin.perform = { [weak focused] in focused?.togglePin() }
            focused.pinChanged = { [weak pin] pinned in
                pin?.setSymbol(pinned ? "pin.fill" : "pin", label: pinned ? L10n.text("取消固定，跟随聚焦会话") : L10n.text("固定当前会话"))
            }
            dockActions?([pin])
            return focused
        case .outline, .agents, .backgroundTasks:
            let popover = if case .popover = presentation { true } else { false }
            let sidebar = if case .dock(.left) = presentation { true } else { false }
            let size = popover ? NSSize(width: 360, height: kind == .backgroundTasks ? 400 : kind == .outline ? 380 : 360) : .zero
            return FocusedToolController(window: window, preferredSize: size, showsSubject: popover && kind != .outline, following: following) { [weak window] tab -> NSViewController in
                guard let window else { return NSViewController() }
                let places = { [weak window] in window?.placeMenuItem(for: kind) ?? NSMenuItem() }
                let open: (String, LinkedConversationOpening?) -> Void = { [weak window, weak tab] id, opening in
                    guard let window, let tab else { return }
                    if popover {
                        if kind == .agents { window.agentsPopover = false }
                        else { window.backgroundTasksPopover = false }
                    }
                    window.openLinked(id, from: tab, opening: opening)
                }
                let preview: (String, NSView) -> Void = { [weak window, weak tab] id, panel in
                    guard let window, let tab else { return }
                    var origin = panel
                    // A sheet cannot hang off a popover: close it and give focus back to where it was.
                    if popover {
                        guard let held = window.window?.focusedControl ?? window.window?.contentView else { return }
                        window.agentsPopover = false
                        origin = held
                    }
                    window.previewConversation(tab.store.device.address(of: id),
                                               resolved: tab.store.conversation(id: id), from: origin)
                }
                switch kind {
                case .outline: return OutlineController(window: window, tab: tab, inPopover: popover, sidebar: sidebar)
                case .agents: return LinkedAgentsController(store: tab.store, inPopover: popover, sidebar: sidebar, places: places,
                                                          dockSummary: dockSummary, preview: preview, open: open)
                case .backgroundTasks:
                    let tasks = BackgroundTaskListController(model: BackgroundTasksModel(dismissals: tab.store.device.backgroundTaskDismissals),
                                                            store: tab.store, sidebar: sidebar, inPopover: popover,
                                                            places: places, refreshInDock: dockActions != nil, open: open)
                    dockActions?([tasks.refreshButton])
                    return tasks
                default: preconditionFailure("Expected a conversation tool")
                }
            }
        }
    }
}

@MainActor private final class FocusedToolController: NSViewController {
    private weak var workspace: ConversationWindowModel?
    private let make: (ConversationTab) -> NSViewController
    private var observation: ToolObservation?
    private var titleObservation: ToolObservation?
    private var tabID: UUID?
    private var content: NSViewController?
    private let following: ((ToolTarget?) -> Void)?
    /// Set while the user holds the tool on one conversation; the focused one is ignored until it is released or closed.
    private var pinned: ToolTarget?
    var pinChanged: ((Bool) -> Void)?
    private let body = NSView()
    private let empty = NSTextField(labelWithString: L10n.text("此分组没有会话"))
    /// The conversation the content below was built for; the header label is published from the same snapshot.
    var followedTabID: UUID? { tabID }

    /// Names the conversation at the top of a popover, which has no title bar of its own.
    private let subject: NSTextField?

    init(window: ConversationWindowModel, preferredSize: NSSize, showsSubject: Bool = false, following: ((ToolTarget?) -> Void)?,
         make: @escaping (ConversationTab) -> NSViewController) {
        workspace = window
        subject = showsSubject ? NSTextField(labelWithString: "") : nil
        self.following = following
        self.make = make
        super.init(nibName: nil, bundle: nil)
        preferredContentSize = preferredSize
    }

    @available(*, unavailable)
    required init?(coder: NSCoder) { fatalError("init(coder:) has not been implemented") }

    override func loadView() {
        view = NSView()
        empty.identifier = .init("tool-empty-target")
        empty.textColor = .secondaryLabelColor
        empty.alignment = .center
        empty.translatesAutoresizingMaskIntoConstraints = false
        empty.isHidden = true
        view.addSubview(empty)
        NSLayoutConstraint.activate([
            empty.centerXAnchor.constraint(equalTo: view.centerXAnchor), empty.centerYAnchor.constraint(equalTo: view.centerYAnchor),
            empty.leadingAnchor.constraint(greaterThanOrEqualTo: view.leadingAnchor, constant: 12),
        ])
        body.translatesAutoresizingMaskIntoConstraints = false
        view.addSubview(body)
        var bodyTop = body.topAnchor.constraint(equalTo: view.topAnchor)
        if let subject {
            subject.identifier = .init("tool-popover-subject")
            subject.font = AppearancePreferences.shared.values.uiFont(size: 12)
            subject.textColor = .secondaryLabelColor
            subject.lineBreakMode = .byTruncatingTail
            subject.setContentCompressionResistancePriority(.defaultLow, for: .horizontal)
            subject.translatesAutoresizingMaskIntoConstraints = false
            view.addSubview(subject)
            bodyTop = body.topAnchor.constraint(equalTo: subject.bottomAnchor, constant: 4)
            NSLayoutConstraint.activate([
                subject.topAnchor.constraint(equalTo: view.topAnchor, constant: 12),
                subject.leadingAnchor.constraint(equalTo: view.leadingAnchor, constant: 14),
                subject.trailingAnchor.constraint(equalTo: view.trailingAnchor, constant: -12),
            ])
        }
        NSLayoutConstraint.activate([
            bodyTop, body.leadingAnchor.constraint(equalTo: view.leadingAnchor),
            body.trailingAnchor.constraint(equalTo: view.trailingAnchor), body.bottomAnchor.constraint(equalTo: view.bottomAnchor),
        ])
        if let workspace {
            let changes = ToolObservation { [weak self] in self?.refresh() }
            changes.watch(workspace)
            observation = changes
        }
        refresh()
    }

    func togglePin() {
        pinned = pinned == nil ? workspace?.toolTarget : nil
        pinChanged?(pinned != nil)
        refresh()
    }

    private func refresh() {
        if let held = pinned, workspace?.conversationTabs.contains(where: { $0.id == held.tab.id }) != true {
            pinned = nil
            pinChanged?(false)
        }
        let target = pinned ?? workspace?.toolTarget
        defer { following?(target) }
        subject?.stringValue = target?.subject ?? ""
        subject?.toolTip = target?.subject
        guard target?.tab.id != tabID else { return }
        tabID = target?.tab.id
        content?.view.removeFromSuperview()
        content?.removeFromParent()
        content = nil
        titleObservation = nil
        empty.isHidden = target != nil
        view.identifier = target.map { .init("tool-following:\($0.tab.id.uuidString)") }
        guard let tab = target?.tab else { return }
        let titles = ToolObservation { [weak self] in self?.refresh() }
        titles.watch(tab.store)
        titleObservation = titles
        let next = make(tab)
        content = next
        addChild(next)
        body.fill(with: next.view)
    }
}
