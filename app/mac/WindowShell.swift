import AppKit
import Combine

extension Notification.Name {
    static let workspaceDockMotionStarted = Notification.Name("workspaceDockMotionStarted")
    static let workspaceDockMotionEnded = Notification.Name("workspaceDockMotionEnded")
}

enum ConversationToolbar {
    static let id = "conversation-window"

    enum Item: String, CaseIterable {
        case back, forward, device, operations
        case reload, outline
        case subAgents = "sub-agents"
        case backgroundTasks = "background-tasks"
        case pin, split, problems

        var identifier: NSToolbarItem.Identifier { .init(rawValue) }

        init?(_ button: ToolbarButton) {
            switch button {
            case .reload: self = .reload
            case .outline: self = .outline
            case .subAgents: self = .subAgents
            case .backgroundTasks: self = .backgroundTasks
            case .pin: self = .pin
            case .split: self = .split
            case .problems: self = .problems
            }
        }
    }
}

@MainActor final class WorkspaceShell {
    let split: WorkspaceSplitController
    let toolbar: WorkspaceToolbar
    private let palette: WorkspacePalettePresenter
    private var pin: AnyCancellable?

    init(window: NSWindow, model: ConversationWindowModel, previewEmpty: Bool) {
        split = WorkspaceSplitController(model: model, previewEmpty: previewEmpty)
        toolbar = WorkspaceToolbar(model: model, previewEmpty: previewEmpty)
        palette = WorkspacePalettePresenter(window: window, model: model)
        window.titleVisibility = .hidden
        window.toolbarStyle = .unifiedCompact
        window.contentViewController = split
        window.toolbar = toolbar.toolbar
        toolbar.attach(to: window)
        pin = model.$pinned.removeDuplicates().sink { [weak window] pinned in
            if let window { WindowPinning.apply(pinned, to: window) }
        }
    }
}

@MainActor final class WorkspaceSplitController: NSSplitViewController {
    let model: ConversationWindowModel
    let sidebarItem: NSSplitViewItem
    let contentItem: NSSplitViewItem
    let inspectorItem: NSSplitViewItem
    private var subscriptions: Set<AnyCancellable> = []
    private var collapseObservations: [NSKeyValueObservation] = []
    private var syncScheduled = false
    #if VELUNE_DEV_CHECKS
    var animateOffscreenForCheck = false
    var willAnimateForCheck: (() -> Void)?
    #endif
    private var sized: Set<DockSide> = []

    init(model: ConversationWindowModel, previewEmpty: Bool) {
        self.model = model
        let sidebar = DockAreaViewController(window: model, side: .left)
        sidebarItem = NSSplitViewItem(sidebarWithViewController: sidebar)
        sidebarItem.minimumThickness = 190
        sidebarItem.maximumThickness = 600
        sidebarItem.canCollapse = true
        let editor = EditorColumnViewController(window: model, previewEmpty: previewEmpty)
        contentItem = NSSplitViewItem(viewController: editor)
        contentItem.minimumThickness = 320
        let inspector = DockAreaViewController(window: model, side: .right)
        inspectorItem = NSSplitViewItem(inspectorWithViewController: inspector)
        inspectorItem.minimumThickness = 200
        inspectorItem.maximumThickness = 720
        inspectorItem.canCollapse = true
        super.init(nibName: nil, bundle: nil)
        let splitView = WindowSplitView()
        splitView.isVertical = true
        splitView.dividerStyle = .thin
        splitView.dragEnded = { [weak self] widths in self?.recordWidths(changedFrom: widths) }
        self.splitView = splitView
        sidebarItem.isCollapsed = model.tools.tools(in: .left).isEmpty
        inspectorItem.isCollapsed = model.tools.tools(in: .right).isEmpty
        addSplitViewItem(sidebarItem)
        addSplitViewItem(contentItem)
        addSplitViewItem(inspectorItem)
        model.toolLayouts.observeChanges({ [$0.isOpen(.left), $0.isOpen(.right)] }) { [weak self] _ in
            self?.scheduleSync()
        }.store(in: &subscriptions)
        for (item, side) in [(sidebarItem, DockSide.left), (inspectorItem, .right)] {
            collapseObservations.append(item.observe(\.isCollapsed, options: [.new]) { [weak self] item, _ in
                MainActor.assumeIsolated { self?.collapsed(item.isCollapsed, side) }
            })
        }
    }

    @available(*, unavailable)
    required init?(coder: NSCoder) { fatalError("init(coder:) has not been implemented") }

    private func collapsed(_ collapsed: Bool, _ side: DockSide) {
        guard collapsed != model.tools.tools(in: side).isEmpty else { return }
        if collapsed { model.tools.collapse(side) } else { model.tools.showArea(side) }
    }

    override func toggleSidebar(_ sender: Any?) { model.perform(.leftArea) }
    override func toggleInspector(_ sender: Any?) { model.tools.toggleArea(.right) }

    private func scheduleSync() {
        guard !syncScheduled else { return }
        syncScheduled = true
        RunLoop.main.afterViewsUpdate { [weak self] in
            guard let self else { return }
            self.syncScheduled = false
            #if VELUNE_DEV_CHECKS
            let animate = (self.model.acceptsWorkspacePersistence && self.view.window?.isVisible == true
                && !NSWorkspace.shared.accessibilityDisplayShouldReduceMotion) || self.animateOffscreenForCheck
            #else
            let animate = self.model.acceptsWorkspacePersistence && self.view.window?.isVisible == true
                && !NSWorkspace.shared.accessibilityDisplayShouldReduceMotion
            #endif
            self.sync(animated: animate)
        }
    }

    private static var movingAreas: [ObjectIdentifier: Int] = [:]
    static func areasMoving(in window: NSWindow?) -> Bool { window.map { movingAreas[ObjectIdentifier($0)] != nil } ?? false }

    private func width(_ side: DockSide) -> Double {
        (side == .left ? model.tools.leftWidth : model.tools.rightWidth) ?? (side == .left ? 260 : 280)
    }

    func sync(animated: Bool) {
        let tools = model.tools
        for (item, side) in [(sidebarItem, DockSide.left), (inspectorItem, .right)] {
            let collapsed = tools.tools(in: side).isEmpty
            if !collapsed, item.isCollapsed, !sized.contains(side) {
                let width = self.width(side)
                let view = item.viewController.view
                view.setFrameSize(NSSize(width: CGFloat(width), height: view.frame.height))
                sized.insert(side)
            }
            if item.isCollapsed != collapsed {
                guard animated, let window = view.window else { item.isCollapsed = collapsed; continue }
                #if VELUNE_DEV_CHECKS
                willAnimateForCheck?()
                #endif
                let id = ObjectIdentifier(window)
                Self.movingAreas[id, default: 0] += 1
                if Self.movingAreas[id] == 1 {
                    NotificationCenter.default.post(name: .workspaceDockMotionStarted, object: window)
                }
                NSAnimationContext.runAnimationGroup { _ in item.animator().isCollapsed = collapsed } completionHandler: { [weak window] in
                    MainActor.assumeIsolated {
                        if Self.movingAreas[id, default: 1] > 1 {
                            Self.movingAreas[id, default: 1] -= 1
                        } else {
                            Self.movingAreas.removeValue(forKey: id)
                            if let window { NotificationCenter.default.post(name: .workspaceDockMotionEnded, object: window) }
                        }
                    }
                }
            }
        }
        view.needsLayout = true
    }

    override func viewDidLayout() {
        super.viewDidLayout()
        guard splitView.bounds.width > 0, !sizingScheduled, needsSavedWidths else { return }
        sizingScheduled = true
        DispatchQueue.main.async { [weak self] in
            guard let self else { return }
            self.sizingScheduled = false
            self.applySavedWidths()
        }
    }

    private var sizingScheduled = false

    private var needsSavedWidths: Bool {
        (!sized.contains(.left) && !sidebarItem.isCollapsed) || (!sized.contains(.right) && !inspectorItem.isCollapsed)
    }

    private func applySavedWidths() {
        let total = splitView.bounds.width
        let divider = splitView.dividerThickness
        let minEditor = contentItem.minimumThickness
        let wantsLeft = !sized.contains(.left) && !sidebarItem.isCollapsed
        let wantsRight = !sized.contains(.right) && !inspectorItem.isCollapsed
        var leftWidth = wantsLeft ? CGFloat(width(.left)) : (sidebarItem.isCollapsed ? 0 : sidebarItem.viewController.view.frame.width)
        var rightWidth = wantsRight ? CGFloat(width(.right)) : (inspectorItem.isCollapsed ? 0 : inspectorItem.viewController.view.frame.width)
        let separators = (!sidebarItem.isCollapsed ? divider : 0) + (!inspectorItem.isCollapsed ? divider : 0)
        let budget = max(0, total - minEditor - separators)
        if !sidebarItem.isCollapsed, !inspectorItem.isCollapsed, leftWidth + rightWidth > budget {
            let overflow = leftWidth + rightWidth - budget
            let leftMin = sidebarItem.minimumThickness
            let rightMin = inspectorItem.minimumThickness
            let leftSlack = max(0, leftWidth - leftMin)
            let rightSlack = max(0, rightWidth - rightMin)
            let totalSlack = leftSlack + rightSlack
            if totalSlack > 0 {
                let take = min(overflow, totalSlack)
                leftWidth -= (take * (leftSlack / totalSlack)).rounded()
                rightWidth -= (take * (rightSlack / totalSlack)).rounded()
            }
        }
        if wantsLeft {
            sized.insert(.left)
            splitView.setPosition(leftWidth, ofDividerAt: 0)
        }
        if wantsRight {
            sized.insert(.right)
            splitView.setPosition(total - rightWidth - divider, ofDividerAt: 1)
        }
        splitView.layoutSubtreeIfNeeded()
    }

    private func recordWidths(changedFrom previous: [CGFloat]) {
        var tools = model.tools
        let left = sidebarItem.viewController.view.frame.width
        let right = inspectorItem.viewController.view.frame.width
        if !sidebarItem.isCollapsed, previous.first != left {
            tools.leftWidth = Double(left)
            sized.insert(.left)
        }
        if !inspectorItem.isCollapsed, previous.last != right {
            tools.rightWidth = Double(right)
            sized.insert(.right)
        }
        model.tools = tools
    }
}

extension RunLoop {
    func afterViewsUpdate(_ body: @escaping @MainActor () -> Void) {
        let observer = CFRunLoopObserverCreateWithHandler(nil, CFRunLoopActivity.beforeWaiting.rawValue, false, CFIndex.max) { _, _ in
            MainActor.assumeIsolated { body() }
        }
        CFRunLoopAddObserver(getCFRunLoop(), observer, .commonModes)
        CFRunLoopWakeUp(getCFRunLoop())
    }
}

@MainActor final class WindowSplitView: NSSplitView {
    var dragEnded: (([CGFloat]) -> Void)?

    override func mouseDown(with event: NSEvent) {
        let before = arrangedSubviews.map { $0.frame.width }
        super.mouseDown(with: event)
        dragEnded?(before)
    }
}
