import UIKit
import Combine

/// A window's workspace: the conversation list beside the shown conversation.
/// It owns the `WorkspaceController` (change feeds, link handling, commands)
/// and starts and stops what only runs while the window is in front.
@MainActor
final class WorkspaceViewController: UISplitViewController {
    let controller: WorkspaceController
    private let windowStore: WindowStore
    private let sidebar: SidebarViewController
    private let detail: DetailViewController
    var paneCommandArea: PaneAreaViewController? { detail.isViewLoaded ? detail.paneArea : nil }
    private(set) weak var focusedConversation: ConversationViewController?
    var sideChats: [UUID: SideChatPresentation] = [:]
    private var docks: WorkspaceDocks?
    private lazy var inspector = ConversationInspectorViewController(controller: controller)
    private lazy var inspectorNavigation = UINavigationController(rootViewController: inspector)
    private var inspectorObservation: AnyCancellable?
    private var toolbarObservation: AnyCancellable?
    private var panelSheets: WorkspacePanelSheets?
    private var feeds: Task<Void, Never>?
    private var search: Task<Void, Never>?
    private var queryObservation: AnyCancellable?
    private var browsersObservation: AnyCancellable?
    private var active = false
    private var needsInitialKeyboardFocus = true
    private var commandPresentation: WorkspaceCommandPresentation?
    private var dialogs: ManagementDialogs?
    private var peers: [String] = []

    init(controller: WorkspaceController) {
        self.controller = controller
        windowStore = controller.windowStore
        sidebar = SidebarViewController(controller: controller)
        detail = DetailViewController(controller: controller)
        super.init(style: .doubleColumn)
        if UIDevice.current.userInterfaceIdiom == .pad {
            let docks = WorkspaceDocks(host: self, sidebar: sidebar, detail: detail)
            self.docks = docks
            let primary = UINavigationController(rootViewController: docks.left)
            primary.isNavigationBarHidden = true
            setViewController(primary, for: .primary)
        } else {
            setViewController(UINavigationController(rootViewController: sidebar), for: .primary)
        }
        let secondary = UINavigationController(rootViewController: detail)
        if docks != nil {
            secondary.isNavigationBarHidden = true
            displayModeButtonVisibility = .never
        }
        setViewController(secondary, for: .secondary)
        let opensSidebar = docks == nil ? controller.sidebarVisible : windowStore.layout.tools.isOpen(.left)
        preferredDisplayMode = opensSidebar ? .oneBesideSecondary : .secondaryOnly
        preferredSplitBehavior = .tile
        primaryBackgroundStyle = .sidebar
        minimumPrimaryColumnWidth = 220
        preferredPrimaryColumnWidth = 270
        maximumPrimaryColumnWidth = 380
        presentsWithGesture = true
        WorkspaceController.current = controller
    }
    required init?(coder: NSCoder) { fatalError() }

    override func viewDidLoad() {
        super.viewDidLoad()
        controller.presenter = self
        if docks != nil {
            updateDockWidth()
            registerForTraitChanges([UITraitHorizontalSizeClass.self]) { (host: WorkspaceViewController, _) in
                host.updateDockWidth()
            }
        }
        configureInspector()
        if docks != nil { detail.loadViewIfNeeded() }
        detail.paneArea.onRender = { [weak self] conversation, focus in
            guard let self else { return }
            focusedConversation = conversation
            let tabs = windowStore.layout.groups.flatMap(\.tabs)
            for (id, sideChat) in sideChats where !tabs.contains(where: { $0.id == id && $0.target == sideChat.source.target }) {
                sideChat.chat.end()
                sideChats[id] = nil
            }
            updateSceneTitle()
            docks?.render(conversation, focus: focus)
            if focus, docks != nil, isCollapsed, controller.sidebarVisible { controller.sidebarVisible = false }
        }
        panelSheets = WorkspacePanelSheets(host: self)
        commandPresentation = WorkspaceCommandPresentation(host: self)
        queryObservation = controller.lists.$query.dropFirst().sink { [weak self] _ in self?.scheduleSearch() }
        dialogs = ManagementDialogs(host: self) { [weak controller] rows, peer in controller?.closeTabs(showing: rows, on: peer) }
        dialogs?.follow(controller.lists.browsers)
        peers = controller.lists.browsers.map(\.peer)
        browsersObservation = controller.lists.$browsers.dropFirst().sink { [weak self] browsers in
            guard let self else { return }
            self.dialogs?.follow(browsers)
            let next = browsers.map(\.peer)
            if next != self.peers { self.peers = next; self.setActive(self.active) }
        }
    }

    override var canBecomeFirstResponder: Bool { true }

    func setActive(_ value: Bool) {
        active = value
        feeds?.cancel()
        feeds = nil
        if value {
            WorkspaceController.current = controller
            feeds = Task { [controller] in await controller.followChanges() }
        }
    }

    override func viewDidAppear(_ animated: Bool) {
        super.viewDidAppear(animated)
        if docks != nil, isCollapsed { commandPresentation?.reflectSidebarVisibility(sidebarVisible) }
        updateSceneTitle()
        if controller.inspectorVisible { updateInspector(true) }
        if needsInitialKeyboardFocus {
            needsInitialKeyboardFocus = false
            becomeFirstResponder()
        }
        panelSheets?.refresh()
        #if DEBUG
        PreviewData.validateComposerKeyboard(in: self)
        #endif
    }

    func showExecutionSettings() {
        guard let conversation = focusedConversation else { return }
        controller.revealComposer()
        // The pane's layout subscription mounts a previously hidden composer.
        DispatchQueue.main.async { [weak self, weak conversation] in
            guard let self, let conversation, focusedConversation === conversation else { return }
            if !controller.panesHaveComposer { docks?.reveal(.composer) }
            view.layoutIfNeeded()
            conversation.composer.showExecution()
        }
    }

    private func updateSceneTitle() {
        guard let scene = view.window?.windowScene else { return }
        let title = windowStore.namedWindow?.name ?? controller.model?.title ?? "Velune"
        if scene.title != title { scene.title = title }
    }

    override func willMove(toParent parent: UIViewController?) {
        if parent == nil { viewIfLoaded?.window?.windowScene?.title = nil }
        super.willMove(toParent: parent)
    }

    private func updateDockWidth() {
        let regular = traitCollection.horizontalSizeClass == .regular
        guard controller.usesDocks != regular else { return }
        controller.usesDocks = regular
        if viewIfLoaded?.window != nil { updateInspector(!regular && controller.inspectorVisible) }
        docks?.left.viewIfLoaded?.setNeedsLayout()
    }

    private var sidebarVisible: Bool {
        if #available(iOS 26, *) { return isShowing(.primary) }
        return isCollapsed ? sidebar.viewIfLoaded?.window != nil : displayMode != .secondaryOnly
    }

    func focusListSearch() {
        docks?.reveal(.list)
        sidebar.focusSearch()
    }

    private func configureInspector() {
        delegate = self
        inspectorNavigation.modalPresentationStyle = .pageSheet
        inspectorNavigation.sheetPresentationController?.detents = [.medium(), .large()]
        let menu = UIMenu(children: [UIDeferredMenuElement.uncached { [weak controller] complete in
            guard let controller else { return complete([]) }
            var items: [UIMenuElement] = [UIMenu(options: .displayInline, children: controller.panelMenuItems())]
            // A view of the transcript, not a panel: its own group, one fixed name and a checkmark.
            if controller.canPerform(.inlineOutline) {
                items.append(UIMenu(options: .displayInline, children: [
                    UIAction(title: WorkspaceCommand.inlineOutline.title, image: UIImage(systemName: "text.bubble"),
                             state: controller.model?.inlineOutline == true ? .on : .off) { [weak controller] _ in
                        controller?.perform(.inlineOutline)
                    },
                ]))
            }
            if controller.canPerform(.sideChat) {
                items.append(UIAction(title: WorkspaceCommand.sideChat.title, image: SideChatIcon.image) { [weak controller] _ in
                    controller?.perform(.sideChat)
                })
            }
            if controller.usesDocks {
                items.append(UIMenu(title: L10n.text("工具与位置"), image: UIImage(systemName: "rectangle.3.group"), children: controller.dockMenuItems()))
            }
            complete(items)
        }])
        let split = PaneTabBarView.splitMenu(controller: controller)
        if docks != nil {
            let buttons = PaneTabBarView.WindowButtons(inspector: menu, split: split) { [weak self] in
                guard let self else { return }
                if controller.usesDocks { windowStore.mutate { $0.tools.toggleArea(.left) } }
                else { controller.sidebarVisible = true }
            }
            detail.paneArea.windowButtons = buttons
            toolbarObservation = WorkspaceToolbarSettings.shared.$showsSplit.sink { buttons.showSplit($0) }
        } else {
            detail.navigationItem.largeTitleDisplayMode = .never
            let divide = UIBarButtonItem(title: L10n.text("拆分"), image: UIImage(systemName: "rectangle.split.2x1"), menu: split)
            let inspect = UIBarButtonItem(title: L10n.text("检查器"), image: UIImage(systemName: "sidebar.trailing"), menu: menu)
            toolbarObservation = WorkspaceToolbarSettings.shared.$showsSplit.sink { [weak detail] visible in
                detail?.navigationItem.rightBarButtonItems = visible ? [divide, inspect] : [inspect]
            }
        }
        inspectorObservation = controller.$inspectorVisible.dropFirst().removeDuplicates().sink { [weak self] visible in
            DispatchQueue.main.async { [weak self] in
                guard let self, self.controller.inspectorVisible == visible else { return }
                self.updateInspector(visible)
            }
        }
    }

    private func updateInspector(_ visible: Bool) {
        let visible = visible && !controller.usesDocks
        inspector.setInspectorVisible(visible)
        if visible {
            guard viewIfLoaded?.window != nil, presentedViewController == nil else { return }
            present(inspectorNavigation, animated: true)
            inspectorNavigation.presentationController?.delegate = self
        } else if inspectorNavigation.presentingViewController != nil {
            inspectorNavigation.dismiss(animated: true)
        }
    }

    private func scheduleSearch() {
        search?.cancel()
        search = Task { [controller] in
            do { try await Task.sleep(for: .milliseconds(250)) } catch { return }
            await controller.lists.runSearch()
        }
    }

    deinit {
        feeds?.cancel()
        search?.cancel()
    }
}

extension WorkspaceViewController: UISplitViewControllerDelegate, UIAdaptivePresentationControllerDelegate {
    func splitViewController(_ splitViewController: UISplitViewController,
                             displayModeForExpandingToProposedDisplayMode proposed: UISplitViewController.DisplayMode) -> UISplitViewController.DisplayMode {
        guard docks != nil else { return proposed }
        return windowStore.layout.tools.isOpen(.left) ? .oneBesideSecondary : .secondaryOnly
    }

    func splitViewController(_ splitViewController: UISplitViewController, willChangeTo mode: UISplitViewController.DisplayMode) {
        let visible = mode != .secondaryOnly
        if controller.usesDocks {
            guard !needsInitialKeyboardFocus, !isCollapsed, traitCollection.horizontalSizeClass == .regular, mode != .automatic,
                  windowStore.layout.tools.isOpen(.left) != visible else { return }
            windowStore.mutate { $0.tools.toggleArea(.left) }
        } else if docks == nil {
            commandPresentation?.reflectSidebarVisibility(visible)
        }
    }

    func splitViewController(_ splitViewController: UISplitViewController, willShow column: UISplitViewController.Column) {
        guard docks != nil, isCollapsed else { return }
        commandPresentation?.reflectSidebarVisibility(column == .primary)
    }

    func splitViewControllerDidCollapse(_ splitViewController: UISplitViewController) {
        if docks != nil { commandPresentation?.reflectSidebarVisibility(sidebarVisible) }
    }

    func presentationControllerDidDismiss(_ presentationController: UIPresentationController) {
        if presentationController.presentedViewController === inspectorNavigation {
            controller.inspectorVisible = false
        }
    }
}

#if DEBUG
extension WorkspaceViewController {
    var acceptancePanes: PaneAreaViewController { detail.acceptancePanes }
    var acceptanceSidebar: SidebarViewController { sidebar }
    var acceptancePresentation: UIViewController? {
        presentedViewController ?? detail.acceptancePanes.acceptancePresentation
            ?? sidebar.presentedViewController ?? acceptanceInspector?.navigationController?.topViewController?.presentedViewController
    }

    var acceptanceInspector: ConversationInspectorViewController? {
        inspectorNavigation.viewIfLoaded?.window == nil ? docks?.inspector : inspector
    }
    var acceptanceDocks: [String: Any]? {
        guard let docks else { return nil }
        return docks.report(leftVisible: acceptanceSidebarVisible)
    }

    var acceptanceSidebarVisible: Bool { sidebarVisible }
}
#endif
