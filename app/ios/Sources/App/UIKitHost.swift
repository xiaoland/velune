import SwiftUI
import UIKit
import Combine

/// Keep the scene's command target stable while UIKit swaps its content.
/// Attachment can happen during a SwiftUI update, so publish on the next turn.
@MainActor
final class WorkspaceCommandTarget: ObservableObject {
    private(set) weak var workspace: WorkspaceViewController?
    private var observation: AnyCancellable?
    private var scheduled = false

    func setWorkspace(_ workspace: WorkspaceViewController?) {
        self.workspace = workspace
        observation = workspace?.controller.objectWillChange.sink { [weak self] in self?.scheduleRefresh() }
        scheduleRefresh()
    }

    private func scheduleRefresh() {
        guard !scheduled else { return }
        scheduled = true
        DispatchQueue.main.async { [weak self] in
            self?.scheduled = false
            self?.objectWillChange.send()
        }
    }
}

/// SwiftUI owns the scene, restoration and main menu. UIKit owns its content.
struct WorkspaceHost: UIViewControllerRepresentable {
    let route: WindowRoute
    let directory: DeviceDirectory
    @Binding var pendingURL: URL?
    let language: InterfaceLanguage
    let openWindow: (WindowRoute) -> Void
    let dismissWindow: () -> Void
    let supportsMultipleWindows: Bool
    let workspaceChanged: (WorkspaceViewController?) -> Void

    func makeUIViewController(context: Context) -> RootViewController {
        RootViewController(route: route, directory: directory, workspaceChanged: workspaceChanged)
    }

    func updateUIViewController(_ controller: RootViewController, context: Context) {
        controller.openWindow = openWindow
        controller.dismissWindow = dismissWindow
        controller.supportsMultipleWindows = supportsMultipleWindows
        controller.updateLanguage(language)
        if let url = pendingURL {
            DispatchQueue.main.async { pendingURL = nil }
            controller.resolve(url)
        }
    }

    static func dismantleUIViewController(_ controller: RootViewController, coordinator: ()) {
        controller.disconnect()
    }
}

/// What a window shows: a connecting state, the device pages while nothing is
/// paired, or the workspace.
@MainActor
final class RootViewController: UIViewController {
    private let route: WindowRoute
    private let directory: DeviceDirectory
    private var windowStore: WindowStore
    private weak var scene: UIWindowScene?
    private var observation: AnyCancellable?
    private var refreshScheduled = false
    private var language = L10n.language
    private var child: UIViewController?
    private let workspaceChanged: (WorkspaceViewController?) -> Void
    private var workspace: WorkspaceViewController? {
        didSet { workspaceChanged(workspace) }
    }
    private var active = false
    private var pendingURL: URL?
    var openWindow: ((WindowRoute) -> Void)? { didSet { workspace?.controller.openWindow = openWindow } }
    var dismissWindow: (() -> Void)? { didSet { workspace?.controller.dismissWindow = dismissWindow } }
    var supportsMultipleWindows = false {
        didSet { workspace?.controller.supportsMultipleWindows = supportsMultipleWindows }
    }

    init(route: WindowRoute, directory: DeviceDirectory, workspaceChanged: @escaping (WorkspaceViewController?) -> Void) {
        self.route = route
        self.directory = directory
        self.workspaceChanged = workspaceChanged
        windowStore = WindowStore(route: route, directory: directory)
        super.init(nibName: nil, bundle: nil)
    }
    required init?(coder: NSCoder) { fatalError() }

    override func loadView() {
        let root = WorkspaceSceneView()
        root.onAttach = { [weak self] scene in self?.attach(to: scene) }
        view = root
    }

    override func viewDidLoad() {
        super.viewDidLoad()
        #if DEBUG
        if Acceptance.enabled { Acceptance.roots.add(self) }
        #endif
        view.backgroundColor = .systemBackground
        for name in [UIScene.didActivateNotification, UIScene.willDeactivateNotification, UIScene.didDisconnectNotification] {
            NotificationCenter.default.addObserver(self, selector: #selector(sceneChanged(_:)), name: name, object: nil)
        }
        observeDevices()
    }

    private func observeDevices() {
        observation = windowStore.objectWillChange.sink { [weak self] _ in self?.scheduleRefresh() }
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

    private func attach(to scene: UIWindowScene) {
        guard self.scene !== scene || windowStore.client.isClosed else { return }
        if self.scene != nil { disconnect() }
        if windowStore.client.isClosed {
            windowStore = WindowStore(route: route, directory: directory)
            observeDevices()
        }
        self.scene = scene
        windowStore.associateScene(scene.session.persistentIdentifier)
        setActive(scene.activationState == .foregroundActive)
        refresh()
    }

    @objc private func sceneChanged(_ notification: Notification) {
        guard let scene = notification.object as? UIWindowScene else { return }
        switch notification.name {
        case UIScene.didActivateNotification:
            guard self.scene === scene || viewIfLoaded?.window?.windowScene === scene else { return }
            attach(to: scene)
            setActive(true)
        case UIScene.willDeactivateNotification where self.scene === scene:
            setActive(false)
        case UIScene.didDisconnectNotification where self.scene === scene:
            disconnect()
        default: break
        }
    }

    private func setActive(_ value: Bool) {
        guard active != value else { return }
        active = value
        windowStore.setActive(value)
        workspace?.setActive(value)
    }

    func disconnect() {
        guard !windowStore.client.isClosed else { return }
        observation = nil
        windowStore.disconnect()
        workspace?.setActive(false)
        active = false
        scene = nil
        workspace = nil
        shown = nil
        swap(to: nil)
    }

    func updateLanguage(_ next: InterfaceLanguage) {
        guard language != next else { return }
        language = next
        DispatchQueue.main.async { [weak self] in self?.rebuildLocalizedInterface() }
    }

    private func rebuildLocalizedInterface() {
        guard scene != nil else { return }
        if let old = workspace {
            old.setActive(false)
            let localized = WorkspaceViewController(controller: old.controller)
            localized.sideChats = old.sideChats
            old.sideChats.removeAll()
            workspace = localized
            swap(to: localized)
            localized.setActive(active)
        } else {
            shown = nil
            refresh()
        }
    }

    func resolve(_ url: URL) {
        guard url.scheme?.lowercased() == "agents" else { return }
        if let workspace { workspace.controller.resolve(url) } else { pendingURL = url }
    }

    private enum Phase { case devices, workspace }
    private var shown: Phase?

    private func refresh() {
        guard scene != nil else { return }
        windowStore.setActive(active)
        let next: Phase = windowStore.directory.peers.isEmpty ? .devices : .workspace
        if next == .workspace, workspace != nil { return }
        guard next != shown else { return }
        shown = next
        let content: UIViewController
        switch next {
        case .devices:
            workspace?.setActive(false)
            workspace = nil
            content = UINavigationController(rootViewController: DevicesViewController(windowStore: windowStore))
        case .workspace:
            let controller = WorkspaceViewController(controller: WorkspaceController(windowStore: windowStore))
            controller.controller.openWindow = openWindow
            controller.controller.dismissWindow = dismissWindow
            controller.controller.supportsMultipleWindows = supportsMultipleWindows
            controller.setActive(active)
            workspace = controller
            content = controller
            if let url = pendingURL { pendingURL = nil; controller.controller.resolve(url) }
        }
        swap(to: content)
    }

    private func swap(to content: UIViewController?) {
        child?.willMove(toParent: nil)
        child?.view.removeFromSuperview()
        child?.removeFromParent()
        child = content
        guard let content else { return }
        addChild(content)
        let body = content.view!
        body.translatesAutoresizingMaskIntoConstraints = false
        view.addSubview(body)
        NSLayoutConstraint.activate([
            body.leadingAnchor.constraint(equalTo: view.leadingAnchor),
            body.trailingAnchor.constraint(equalTo: view.trailingAnchor),
            body.topAnchor.constraint(equalTo: view.topAnchor),
            body.bottomAnchor.constraint(equalTo: view.bottomAnchor),
        ])
        content.didMove(toParent: self)
    }

    override var childForStatusBarStyle: UIViewController? { child }
}

private final class WorkspaceSceneView: UIView {
    var onAttach: ((UIWindowScene) -> Void)?

    override func didMoveToWindow() {
        super.didMoveToWindow()
        if let scene = window?.windowScene { onAttach?(scene) }
    }
}

#if DEBUG
extension RootViewController {
    var acceptanceWorkspace: WorkspaceViewController? { workspace }
    var acceptanceWindowStore: WindowStore { windowStore }

    /// The window's visible page, then each presented page above it, innermost last,
    /// with the container it was read from.
    var acceptancePages: [(container: UIViewController, page: UIViewController)] {
        func visible(_ container: UIViewController) -> UIViewController {
            if let settings = container as? SettingsViewController { return settings.acceptanceDetail }
            return (container as? UINavigationController)?.topViewController ?? container
        }
        guard let child else { return [] }
        var pages = [(child as UIViewController, visible(child))]
        var next = workspace?.acceptancePresentation ?? pages[0].1.presentedViewController ?? child.presentedViewController
            ?? viewIfLoaded?.window?.rootViewController?.presentedViewController
        while let modal = next {
            let page = visible(modal)
            pages.append((modal, page))
            next = page.presentedViewController ?? modal.presentedViewController
        }
        return pages
    }

    var acceptanceReport: [String: Any] {
        var report: [String: Any] = ["screen": workspace == nil ? "devices" : "workspace",
                                     "scene": viewIfLoaded?.window?.windowScene?.session.persistentIdentifier ?? "",
                                     "keyboardHeight": Acceptance.keyboardHeight]
        var presentations: [String] = []
        for (index, (container, page)) in acceptancePages.enumerated() {
            if let settings = container as? SettingsViewController { report["settingsCategories"] = settings.acceptanceCategories }
            if let devices = page as? DeviceSettingsListController {
                report["devicePage"] = ["type": String(describing: type(of: page)), "title": page.navigationItem.title ?? page.title ?? "",
                                        "rows": devices.acceptanceRows] as [String: Any]
            }
            if let palette = page as? PaletteViewController { report["palette"] = String(describing: palette.mode) }
            if let alert = page as? UIAlertController {
                report["alert"] = ["title": alert.title ?? "", "message": alert.message ?? "", "actions": alert.actions.map { $0.title ?? "" }] as [String: Any]
            }
            if index > 0 { presentations.append(String(describing: type(of: page))) }
        }
        report["presentations"] = presentations
        if let workspace {
            report["panes"] = workspace.acceptancePanes.acceptanceReport
            report["sidebarSections"] = workspace.acceptanceSidebar.acceptanceReport
            report["sidebar"] = workspace.acceptanceSidebarVisible
            if let inspector = workspace.acceptanceInspector {
                let page = inspector.navigationController?.topViewController ?? inspector
                report["inspector"] = ["panel": inspector.acceptancePanel, "page": String(describing: type(of: page)),
                                       "rows": page === inspector ? inspector.acceptanceRows : []] as [String: Any]
            }
        }
        return report
    }
}
#endif
