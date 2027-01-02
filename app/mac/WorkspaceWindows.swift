import AppKit
import Combine

@MainActor final class WorkspaceWindows: NSObject, ObservableObject {
    static let shared = WorkspaceWindows()
    static let minimumContentSize = NSSize(width: 520, height: 420)

    struct Context {
        let store: DeviceStore
        let previewEmpty: Bool
        let previewSettings: Bool
    }
    private var context: Context?
    @Published private(set) var controllers: [WorkspaceWindowController] = []
    private var launched = false
    /// AppKit closes every window after this notification. Only the user closing a window may drop its saved layout.
    private(set) var isTerminating = false
    private var terminationObserver: AnyCancellable?
    #if VELUNE_DEV_CHECKS
    private weak var keyWindowForCheck: NSWindow?
    #endif

    func start(_ context: Context) {
        self.context = context
        isTerminating = false
        terminationObserver = NotificationCenter.default.publisher(for: NSApplication.willTerminateNotification)
            .sink { [weak self] _ in self?.keepWindowsForNextLaunch() }
        context.store.openConversationWindow = { [weak self] seed in self?.open(.workspace, seed: seed) }
        DeviceHub.shared?.openWorkspaceWindow = { [weak self] seed in self?.open(.workspace, seed: seed) }
    }

    var commandKeyWindow: NSWindow? {
        #if VELUNE_DEV_CHECKS
        if let keyWindowForCheck { return ChildPanel.commandWindow(for: keyWindowForCheck) }
        #endif
        return ChildPanel.commandWindow(for: NSApp.keyWindow)
    }

    var commandTarget: ConversationWindowModel? {
        guard let key = commandKeyWindow, MessageEditingSession.owning(window: key) == nil else { return nil }
        let parent = key.sheetParent ?? key
        if let model = controllers.first(where: { $0.window === parent })?.model {
            if parent.attachedSheet != nil && model.commandTab !== model.sheetTab && model.commandTab !== model.composerSheetTab {
                return nil
            }
            return model
        }
        guard let owner = ConversationWindowModel.owning(detached: key),
              controllers.contains(where: { $0.model === owner }),
              owner.window?.attachedSheet == nil else { return nil }
        return owner
    }

    #if VELUNE_DEV_CHECKS
    func setKeyWindowForCheck(_ window: NSWindow?) {
        precondition(NSApp.activationPolicy() == .prohibited && !NSApp.isActive)
        keyWindowForCheck = window
    }
    #endif

    @discardableResult
    func open(_ kind: ConversationWindowKind, seed: WindowSeed = WindowSeed(), frame: NSRect? = nil) -> WorkspaceWindowController? {
        return present(kind, launch: .open(seed), frame: frame)
    }

    @discardableResult
    private func resumeWorkspace() -> WorkspaceWindowController? {
        present(.workspace, launch: .resumeWorkspace(), frame: nil)
    }

    private func present(_ kind: ConversationWindowKind, launch: WindowLaunch, frame: NSRect?) -> WorkspaceWindowController? {
        guard let controller = make(kind, launch: launch) else { return nil }
        controller.present(cascadingFrom: commandKeyWindow ?? NSApp.mainWindow, frame: frame)
        return controller
    }

    func restore(_ kind: ConversationWindowKind, id: String, device: String?) -> NSWindow? {
        if kind == .workspace, let store = context?.store,
           let named = store.windowWorkspaceJournal.restore(.exact(id))?.namedWindow,
           let active = controllers.first(where: { $0.model.namedWindow?.id == named.id }) {
            return active.window
        }
        return make(kind, launch: .reopen(id: id, device: device))?.window
    }

    var namedWindows: [NamedWorkspaceWindow] { context?.store.windowWorkspaceJournal.namedWindows() ?? [] }

    @discardableResult
    func openNamed(_ id: String) -> WorkspaceWindowController? {
        if let active = controllers.first(where: { $0.model.namedWindow?.id == id }) {
            active.model.bringWindowToFront()
            return active
        }
        guard let snapshot = context?.store.windowWorkspaceJournal.namedLayout(id),
              let controller = make(.workspace, launch: .reopen(id: UUID().uuidString), snapshot: snapshot.forNewWindow()) else { return nil }
        controller.present(cascadingFrom: commandKeyWindow, frame: nil)
        return controller
    }

    func deleteNamed(_ id: String) {
        guard context?.store.windowWorkspaceJournal.deleteNamedWindow(id) == true else { return }
        for controller in controllers where controller.model.namedWindow?.id == id {
            controller.model.namedWindow = nil
            controller.model.persistWorkspace()
        }
    }

    private func make(_ kind: ConversationWindowKind, launch: WindowLaunch, snapshot: SavedWindowLayout? = nil) -> WorkspaceWindowController? {
        guard let context else { return nil }
        if let existing = controllers.first(where: { $0.id == launch.id }) { return existing }
        let application: DeviceStore
        if kind == .single, let device = launch.device {
            guard let peer = DeviceHub.shared?.store(for: device) else { return nil }
            application = peer
        } else {
            application = context.store
        }
        let controller = WorkspaceWindowController(kind: kind, launch: launch, application: application,
                                                   previewEmpty: context.previewEmpty)
        controllers.append(controller)
        controller.start(previewSettings: context.previewSettings, snapshot: snapshot)
        return controller
    }

    private func keepWindowsForNextLaunch() {
        isTerminating = true
        for controller in controllers { controller.model.application.windowWorkspaceJournal.flush() }
    }

    func closed(_ controller: WorkspaceWindowController) {
        controllers.removeAll { $0 === controller }
    }

    func finishLaunching() {
        guard !launched, context != nil else { return }
        launched = true
        guard !controllers.contains(where: { $0.kind == .workspace }) else { return }
        resumeWorkspace()
    }

    func reopen() {
        if controllers.isEmpty { resumeWorkspace() }
        else if NSApp.activationPolicy() != .prohibited { controllers.last?.showWindow(nil) }
    }

    func openLocalConversation(prefilled text: String, onFailure: @escaping (String) -> Void) {
        guard let store = context?.store else {
            onFailure(L10n.text("本机工作区尚未就绪，请重试。"))
            return
        }
        func openDraft() {
            guard !store.enabledRuntimeInstances.isEmpty else {
                onFailure(L10n.text("请先在「代理」中启用本机代理，再创建配置会话。"))
                return
            }
            let controller: WorkspaceWindowController
            if let existing = controllers.last(where: { $0.kind == .workspace && $0.window?.attachedSheet == nil }) {
                controller = existing
            } else {
                guard let created = open(.workspace) else {
                    onFailure(L10n.text("无法打开本机工作区，请重试。"))
                    return
                }
                controller = created
            }
            guard controller.model.openNewConversationTab(device: store, prefilledText: text) != nil else {
                onFailure(L10n.text("无法创建本机会话，请重试。"))
                return
            }
            if NSApp.activationPolicy() != .prohibited {
                controller.showWindow(nil)
                controller.window?.makeKeyAndOrderFront(nil)
            }
            controller.model.focusComposer()
        }
        if store.isPreview {
            openDraft()
        } else {
            store.start()
            store.whenInitialConfigurationReady { result in
                switch result {
                case .success: openDraft()
                case .failure: onFailure(L10n.text("无法读取本机代理，请重试。"))
                }
            }
        }
    }

    func handle(_ url: URL) {
        let window = commandTarget ?? controllers.last(where: { $0.kind == .workspace })?.model
        if !MacExecutionContext.admitted.isDevelopment, url.scheme == "agents" {
            if let window { window.openAgentURI(url.absoluteString) }
            else if let controller = resumeWorkspace() {
                DispatchQueue.main.async { controller.model.openAgentURI(url.absoluteString) }
            }
            return
        }
        guard let link = ConversationLink.conversation(in: url) else { return }
        if let window {
            window.openUnqualifiedLink(link.conversationID)
            if NSApp.activationPolicy() != .prohibited { window.window?.makeKeyAndOrderFront(nil) }
        }
        else { open(.workspace, seed: WindowSeed(conversationID: link.conversationID)) }
    }
}

@MainActor final class WorkspaceWindowController: NSWindowController, NSWindowDelegate {
    private let launch: WindowLaunch
    var id: String { launch.id }
    let kind: ConversationWindowKind
    var device: String? { model.device }
    let model: ConversationWindowModel
    private(set) var shell: WorkspaceShell!
    private(set) var sheets: WorkspaceSheetCoordinator!

    init(kind: ConversationWindowKind, launch: WindowLaunch, application: DeviceStore, previewEmpty: Bool) {
        self.launch = launch
        self.kind = kind
        model = ConversationWindowModel(application: application, kind: kind, hub: DeviceHub.shared)
        let size = kind == .workspace ? NSSize(width: 1060, height: 760) : NSSize(width: 720, height: 760)
        let window = NSWindow(contentRect: NSRect(origin: .zero, size: size),
                              styleMask: [.titled, .closable, .miniaturizable, .resizable, .fullSizeContentView],
                              backing: .buffered, defer: true)
        window.title = "Velune"
        window.tabbingMode = .disallowed
        if case .reopen = launch {
            window.collectionBehavior.insert(.fullScreenPrimary)
        }
        window.isReleasedWhenClosed = false
        window.identifier = NSUserInterfaceItemIdentifier("velune.window.\(launch.id)")
        window.isRestorable = true
        window.restorationClass = WorkspaceWindowRestoration.self
        super.init(window: window)
        window.delegate = self
        model.openWorkspaceWindow = { [weak model] kind, seed, frame in
            var seed = seed
            seed.inheritedList = model?.aggregated.listIntent
            WorkspaceWindows.shared.open(kind, seed: seed, frame: frame)
        }
        shell = WorkspaceShell(window: window, model: model, previewEmpty: previewEmpty)
        sheets = WorkspaceSheetCoordinator(window: window, model: model)
        window.setContentSize(size)
        window.contentMinSize = WorkspaceWindows.minimumContentSize
        window.invalidateRestorableState()
    }

    @available(*, unavailable)
    required init?(coder: NSCoder) { fatalError("init(coder:) has not been implemented") }

    func start(previewSettings: Bool, snapshot: SavedWindowLayout? = nil) {
        if let forced = Self.developmentFrameOverride() {
            window?.setFrame(forced, display: true)
            // 状态恢复会在窗口创建后写回旧位置，因此在恢复完成的几个时刻再落一次。
            for delay in [0.3, 1.0, 2.5] {
                DispatchQueue.main.asyncAfter(deadline: .now() + delay) { [weak self] in
                    self?.window?.setFrame(forced, display: true)
                }
            }
        }
        model.start(launch, scene: snapshot)
        #if VELUNE_DEV_CHECKS
        DevelopmentCheck.runAfterWindowStart(model)
        #endif
        if previewSettings, NSApp.activationPolicy() != .prohibited {
            DispatchQueue.main.async { AuxiliaryWindows.shared.showSettings() }
        }
    }

    private var developmentFrameReapplied = 0

    /// AppKit 状态恢复在窗口创建后才写回保存的位置；开发实例的强制位置在最初几次移动后重新落定。
    private func reapplyDevelopmentFrame() -> Bool {
        guard developmentFrameReapplied < 3, let forced = Self.developmentFrameOverride(), let window,
              window.frame != forced else { return false }
        developmentFrameReapplied += 1
        window.setFrame(forced, display: true)
        return true
    }

    func windowDidBecomeKey(_ notification: Notification) {
        model.focused.store.noteFocused()
        model.detached.showRestoredWindows()
    }

    private var frameName: NSWindow.FrameAutosaveName { kind == .workspace ? "velune.workspace" : "velune.conversation" }

    func present(cascadingFrom source: NSWindow?, frame: NSRect?) {
        guard let window else { return }
        if let forced = Self.developmentFrameOverride() {
            window.setFrame(forced, display: false)
        } else if let frame {
            window.setFrame(frame, display: false)
        } else if let saved = model.workspaceFrame?.frame(beside: .zero) {
            let screen = NSScreen.screens.first { $0.visibleFrame.intersects(saved) } ?? NSScreen.main
            window.setFrame(screen.map { saved.fitted(in: $0.visibleFrame) } ?? saved, display: false)
        } else {
            let remembered = window.setFrameUsingName(frameName) || adoptSceneFrame(window)
            if let source, source !== window, !source.styleMask.contains(.fullScreen) {
                window.setFrameTopLeftPoint(window.cascadeTopLeft(from: NSPoint(x: source.frame.minX, y: source.frame.maxY)))
            } else if !remembered {
                window.center()
            }
        }
        model.workspaceFrame = ToolFrame(window.frame, attachedTo: nil)
        if NSApp.activationPolicy() != .prohibited { showWindow(nil) }
    }

    /// 仅开发实例：环境变量 VELUNE_DEV_WINDOW_FRAME 或状态目录下的 dev-window-frame 文件，
    /// 内容 "x,y,宽,高"，坐标为主显示器可见区域左上角起算，用于把验收窗口放到可被辅助功能访问的位置。
    static func developmentFrameOverride() -> NSRect? {
        guard let context = try? MacExecutionContext.application(), context.isDevelopment, let screen = NSScreen.screens.first else { return nil }
        let text = ProcessInfo.processInfo.environment["VELUNE_DEV_WINDOW_FRAME"]
            ?? (try? String(contentsOf: context.stateDirectory.appendingPathComponent("dev-window-frame"), encoding: .utf8))
        let parts = (text ?? "").trimmingCharacters(in: .whitespacesAndNewlines).split(separator: ",").compactMap { Double($0) }
        guard parts.count == 4, parts[2] >= 400, parts[3] >= 300 else { return nil }
        let visible = screen.visibleFrame
        return NSRect(x: visible.minX + parts[0], y: visible.maxY - parts[1] - parts[3], width: parts[2], height: parts[3])
    }

    private func adoptSceneFrame(_ window: NSWindow) -> Bool {
        let scene = kind == .workspace ? "conversation" : "single-conversation"
        guard let frame = UserDefaults.standard.string(forKey: "NSWindow Frame \(scene)-AppWindow-1") else { return false }
        window.setFrame(from: frame)
        window.saveFrame(usingName: frameName)
        return true
    }

    private func rememberFrame() {
        guard let window, window.isVisible, !window.styleMask.contains(.fullScreen) else { return }
        window.saveFrame(usingName: frameName)
        model.workspaceFrame = ToolFrame(window.frame, attachedTo: nil)
        model.persistWorkspace()
    }

    func windowDidEndLiveResize(_ notification: Notification) { rememberFrame() }
    func windowDidMove(_ notification: Notification) { if !reapplyDevelopmentFrame() { rememberFrame() } }

    func window(_ window: NSWindow, willEncodeRestorableState state: NSCoder) {
        state.encode(id as NSString, forKey: WorkspaceWindowRestoration.idKey)
        state.encode(kind.rawValue as NSString, forKey: WorkspaceWindowRestoration.kindKey)
        if let device { state.encode(device as NSString, forKey: WorkspaceWindowRestoration.deviceKey) }
    }

    func windowWillClose(_ notification: Notification) {
        if !WorkspaceWindows.shared.isTerminating { model.persistWorkspace(closing: true) }
        model.noteWindowClosed()
        model.detached.closeAll()
        WorkspaceWindows.shared.closed(self)
    }
}

final class WorkspaceWindowRestoration: NSObject, NSWindowRestoration {
    static let idKey = "veluneWindowID", kindKey = "veluneWindowKind", deviceKey = "veluneWindowDevice"

    static func restoreWindow(withIdentifier identifier: NSUserInterfaceItemIdentifier, state: NSCoder,
                              completionHandler: @escaping (NSWindow?, Error?) -> Void) {
        let id = state.decodeObject(of: NSString.self, forKey: idKey) as String?
        let kind = (state.decodeObject(of: NSString.self, forKey: kindKey) as String?).flatMap(ConversationWindowKind.init(rawValue:))
        let device = state.decodeObject(of: NSString.self, forKey: deviceKey) as String?
        MainActor.assumeIsolated {
            guard let id, UUID(uuidString: id) != nil, let kind,
                  let window = WorkspaceWindows.shared.restore(kind, id: id, device: device) else {
                return completionHandler(nil, CocoaError(.coderReadCorrupt))
            }
            completionHandler(window, nil)
        }
    }
}
