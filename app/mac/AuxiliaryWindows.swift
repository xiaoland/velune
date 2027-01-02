import AppKit
import Combine
import VeluneBindings

extension NSWindow.CollectionBehavior {
    static let workspaceAccessory: Self = [.auxiliary, .fullScreenAuxiliary, .moveToActiveSpace]
}

@MainActor final class ProblemSelection: ObservableObject {
    @Published var id: String?
}

@MainActor final class AuxiliaryWindows {
    static let shared = AuxiliaryWindows()

    enum Kind: String, CaseIterable {
        case settings, problems, analytics
        case projectLibrary = "project-library"
        case archivedConversations = "archived-conversations"
        case scheduledTasks = "scheduled-tasks"
        case resourceLibrary = "resource-library"

        var windowIdentifier: NSUserInterfaceItemIdentifier { .init("velune.\(rawValue)") }

        var title: String {
            switch self {
            case .settings: L10n.text("设置")
            case .projectLibrary: L10n.text("管理项目")
            case .problems: L10n.text("问题")
            case .analytics: L10n.text("分析")
            case .archivedConversations: L10n.text("已归档会话")
            case .scheduledTasks: L10n.text("定时任务")
            case .resourceLibrary: L10n.text("资源库")
            }
        }

        var sizes: (initial: NSSize, minimum: NSSize) {
            switch self {
            case .settings: (NSSize(width: 790, height: 620), NSSize(width: 720, height: 460))
            case .projectLibrary: (NSSize(width: 790, height: 570), NSSize(width: 690, height: 440))
            case .problems: (NSSize(width: 760, height: 480), NSSize(width: 600, height: 320))
            case .analytics: (NSSize(width: 860, height: 640), NSSize(width: 680, height: 460))
            case .archivedConversations: (NSSize(width: 920, height: 640), NSSize(width: 680, height: 420))
            case .scheduledTasks: (NSSize(width: 1040, height: 700), NSSize(width: 860, height: 560))
            case .resourceLibrary: (NSSize(width: 1040, height: 680), NSSize(width: 820, height: 500))
            }
        }
    }

    private var store: DeviceStore?
    private var controllers: [Kind: AuxiliaryWindowController] = [:]
    let settings = SettingsNavigator()
    let problems = ProblemSelection()
    let quitEditsChanged = PassthroughSubject<Void, Never>()

    func notifyQuitEditsChanged() {
        DispatchQueue.main.async { self.quitEditsChanged.send(()) }
    }

    var unsavedChangesOnQuit: [String] {
        var changes: [String] = []
        for (_, names) in ResourceLibraryModel.unsaved {
            changes.append(L10n.text("资源库中的“{value}”", names.joined(separator: L10n.text("”、“"))))
        }
        if controllers[.scheduledTasks]?.unsavedSchedule != nil { changes.append(L10n.text("正在编辑的定时任务")) }
        changes += MessageEditingSession.openSessions.filter(\.hasUnsavedChanges).map { _ in
            L10n.text("正在编辑的消息")
        }
        return changes
    }

    /// The windows that hold the edits named by `unsavedChangesOnQuit`, so a refused logout can show them.
    func windowsWithUnsavedEdits() -> [NSWindow] {
        var kinds: [Kind] = []
        if let first = ResourceLibraryModel.unsaved.first {
            let content = controller(for: .resourceLibrary)?.window?.contentViewController as? ResourceLibraryWindowController
            content?.revealUnsaved(on: first.peer)
            kinds.append(.resourceLibrary)
        }
        if controllers[.scheduledTasks]?.unsavedSchedule != nil { kinds.append(.scheduledTasks) }
        return kinds.compactMap { controller(for: $0)?.window }
            + MessageEditingSession.openSessions.filter(\.hasUnsavedChanges).compactMap(\.window)
    }

    func start(store: DeviceStore) {
        precondition(self.store == nil)
        self.store = store
    }

    @discardableResult func showSettings(tab: SettingsTab? = nil, peer: String? = nil) -> NSWindowController? {
        if let tab { settings.open(tab, peer: peer) }
        return show(.settings)
    }

    func showExecutableSettings(peer: String?, id: String, field: ExecutableField?, signIn: Bool = false) {
        guard let controller = showSettings(tab: .runtimes, peer: peer) as? SettingsWindowController,
              let settings = controller.currentPage as? AgentSettingsController else { return }
        settings.reveal(NetworkAgentID(peer: peer, id: id), field: field, signIn: signIn)
    }

    func showProviderSettings(device: DeviceStore, id: String, metric: QuotaMetric?) {
        (showSettings() as? SettingsWindowController)?.revealProvider(device: device, id: id, metric: metric)
    }

    func showStatusLineSettings() {
        guard let settings = showSettings(tab: .conversation) as? SettingsWindowController,
              let page = settings.currentPage as? ConversationSettingsController else { return }
        page.revealStatusLine()
    }

    @discardableResult func showProblems(selection: String? = nil) -> NSWindowController? {
        if let selection { problems.id = selection }
        return show(.problems)
    }

    @discardableResult func showResourceLibrary(runtime: String, on device: DeviceStore, resource: LibraryResourceKey? = nil) -> NSWindowController? {
        let content = controller(for: .resourceLibrary)?.window?.contentViewController as? ResourceLibraryWindowController
        content?.reveal(.init(peer: device.peerID, id: runtime), resource: resource)
        return show(.resourceLibrary)
    }

    func manageProjects(projectID: String? = nil, on store: DeviceStore? = nil) {
        let content = show(.projectLibrary)?.window?.contentViewController as? ProjectLibraryController
        content?.open(projectID: projectID, on: store)
    }

    func createProject(seed: ProjectLocationSeed? = nil, preferred: DeviceStore? = nil,
                       completed: ((DeviceStore, String, String) -> Void)? = nil) {
        let content = show(.projectLibrary)?.window?.contentViewController as? ProjectLibraryController
        content?.create(seed: seed, preferred: preferred, completed: completed)
    }

    @discardableResult func show(_ kind: Kind) -> NSWindowController? {
        if kind == .problems { store?.problemLog.load() }
        let controller = controller(for: kind)
        if NSApp.activationPolicy() != .prohibited { controller?.showWindow(nil) }
        return controller
    }

    func restore(_ identifier: NSUserInterfaceItemIdentifier) -> NSWindow? {
        guard let kind = Kind.allCases.first(where: { $0.windowIdentifier == identifier }), kind != .settings else { return nil }
        return controller(for: kind)?.window
    }

    private func controller(for kind: Kind) -> AuxiliaryWindowController? {
        guard let store else { return nil }
        if let existing = controllers[kind] { return existing }
        let onClose: () -> Void = { [weak self] in
            self?.controllers[kind] = nil
            if kind == .scheduledTasks { self?.notifyQuitEditsChanged() }
            if kind == .problems { self?.problems.id = nil }
        }
        let controller: AuxiliaryWindowController
        if kind == .settings {
            controller = SettingsWindowController(store: store, navigator: settings, onClose: onClose)
        } else if kind == .analytics {
            controller = AnalyticsWindowController(store: AnalyticsStore(store: store), onClose: onClose)
        } else {
            controller = AuxiliaryWindowController(kind: kind, content: content(for: kind, store: store), onClose: onClose)
        }
        controllers[kind] = controller
        return controller
    }

    private func content(for kind: Kind, store: DeviceStore) -> NSViewController {
        switch kind {
        case .settings, .analytics: preconditionFailure("Dedicated auxiliary window controller")
        case .projectLibrary: return ProjectLibraryController(local: store, hub: DeviceHub.shared)
        case .problems: return ProblemsWindowController(model: store.mergedProblems, selection: problems)
        case .archivedConversations:
            return DeviceToolController(local: store, hub: DeviceHub.shared) {
                ArchivedConversationsWindowController(model: ArchivedConversationsModel(source: $0))
            }
        case .scheduledTasks:
            return DeviceToolController(local: store, hub: DeviceHub.shared) { ScheduledTasksWindowController(store: $0) }
        case .resourceLibrary:
            return ResourceLibraryWindowController(directory: .shared(local: store, hub: DeviceHub.shared))
        }
    }

    #if VELUNE_DEV_CHECKS
    func controllerForCheck(_ kind: Kind) -> NSWindowController? { controllers[kind] }
    #endif
}

#if VELUNE_DEV_CHECKS
@MainActor final class AuxiliaryCheckWindow: NSWindow {
    var attachedSheetForCheck: NSWindow?
    override var attachedSheet: NSWindow? { attachedSheetForCheck ?? super.attachedSheet }
}
#endif

@MainActor class AuxiliaryWindowController: NSWindowController, NSWindowDelegate {
    private let onClose: () -> Void
    private var nativeToolbar: AuxiliaryToolToolbar?
    #if VELUNE_DEV_CHECKS
    var previewModelForCheck: ConversationWindowModel? { previewHost?.model }
    #endif

    private var previewHost: (model: ConversationWindowModel, sheets: WorkspaceSheetCoordinator)?

    static func previewConversation(_ address: ConversationAddress, resolved: Conversation? = nil, from origin: NSView) {
        guard let controller = origin.window?.windowController as? AuxiliaryWindowController,
              let window = controller.window else { return }
        if controller.previewHost == nil {
            let model = ConversationWindowModel(application: address.device, kind: .single, registerInWorkspace: false)
            model.openWorkspaceWindow = { kind, seed, frame in WorkspaceWindows.shared.open(kind, seed: seed, frame: frame) }
            controller.previewHost = (model, WorkspaceSheetCoordinator(window: window, model: model))
        }
        controller.previewHost?.model.previewConversation(address, resolved: resolved, from: origin)
    }

    init(kind: AuxiliaryWindows.Kind, content: NSViewController, onClose: @escaping () -> Void) {
        self.onClose = onClose
        let style: NSWindow.StyleMask = [.titled, .closable, .miniaturizable, .resizable]
        let frame = NSRect(origin: .zero, size: kind.sizes.initial)
#if VELUNE_DEV_CHECKS
        let window: NSWindow = NSApp.activationPolicy() == .prohibited
            ? AuxiliaryCheckWindow(contentRect: frame, styleMask: style, backing: .buffered, defer: true)
            : NSWindow(contentRect: frame, styleMask: style, backing: .buffered, defer: true)
#else
        let window = NSWindow(contentRect: frame, styleMask: style, backing: .buffered, defer: true)
#endif
        window.title = kind.title
        window.identifier = kind.windowIdentifier
        window.tabbingMode = .disallowed
        window.isRestorable = kind != .settings && kind != .projectLibrary
        if window.isRestorable { window.restorationClass = AuxiliaryWindowRestoration.self }
        window.isReleasedWhenClosed = false
        if kind == .settings || kind == .problems { window.collectionBehavior = .workspaceAccessory }
        super.init(window: window)
        window.delegate = self
        window.contentViewController = content
        if let source = content as? AuxiliaryToolbarSource {
            let toolbar = AuxiliaryToolToolbar(identifier: kind.rawValue)
            nativeToolbar = toolbar
            window.toolbar = toolbar.toolbar
            source.attachToolbar(toolbar)
        }
        window.contentMinSize = kind.sizes.minimum
        window.setContentSize(kind.sizes.initial)
        let name = kind.windowIdentifier.rawValue
        if !window.setFrameUsingName(name) {
            if let old = UserDefaults.standard.string(forKey: "NSWindow Frame \(kind.rawValue)-AppWindow-1") {
                window.setFrame(from: old)
            } else {
                window.center()
            }
        }
        window.setFrameAutosaveName(name)
        if window.isRestorable { window.invalidateRestorableState() }
    }

    @available(*, unavailable)
    required init?(coder: NSCoder) { fatalError("init(coder:) has not been implemented") }

    fileprivate var unsavedSchedule: ScheduledTasksWindowController? {
        (window?.contentViewController as? DeviceToolController)?.unsavedSchedule
    }

    func windowShouldClose(_ sender: NSWindow) -> Bool {
        guard let tasks = unsavedSchedule else { return true }
        tasks.discardIfNeeded { [weak sender] in sender?.close() }
        return false
    }

    func windowWillClose(_ notification: Notification) {
        if let window {
            window.saveFrame(usingName: window.frameAutosaveName)
            window.setFrameAutosaveName("")
        }
        previewHost?.model.closeSheet()
        onClose()
    }
}

final class AuxiliaryWindowRestoration: NSObject, NSWindowRestoration {
    static func restoreWindow(withIdentifier identifier: NSUserInterfaceItemIdentifier, state: NSCoder,
                              completionHandler: @escaping (NSWindow?, Error?) -> Void) {
        MainActor.assumeIsolated {
            guard let window = AuxiliaryWindows.shared.restore(identifier) else {
                return completionHandler(nil, CocoaError(.coderReadCorrupt))
            }
            completionHandler(window, nil)
        }
    }
}
