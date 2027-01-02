import AppKit
import CoreServices
import OSLog

let windowRecoveryLogger = Logger(subsystem: Bundle.main.bundleIdentifier ?? "Velune", category: "WindowRecovery")

@MainActor
final class VeluneApplicationDelegate: NSObject, NSApplicationDelegate {
    private let termination: TerminationCoordinator
    private var quitListener: LocalQuit.Listener?

    #if VELUNE_DEV_CHECKS
    var quitAssessmentCount: Int { termination.assessmentCount }
    #endif

    init(store: DeviceStore, presenter: TerminationCoordinator.Presenter? = nil,
         dismisser: TerminationCoordinator.Dismisser? = nil, revealer: TerminationCoordinator.Revealer? = nil) {
        termination = TerminationCoordinator(store: store, presenter: presenter, dismisser: dismisser, revealer: revealer)
    }

    #if VELUNE_DEV_CHECKS
    func simulateSystemQuit(_ app: NSApplication, reason: OSType) -> NSApplication.TerminateReply {
        let event = NSAppleEventDescriptor(eventClass: AEEventClass(kCoreEventClass), eventID: AEEventID(kAEQuitApplication),
                                           targetDescriptor: nil, returnID: AEReturnID(kAutoGenerateReturnID),
                                           transactionID: AETransactionID(kAnyTransactionID))
        event.setParam(NSAppleEventDescriptor(enumCode: reason), forKeyword: AEKeyword(kAEQuitReason))
        return termination.appKitRequested(app, event: event)
    }
    #endif

    func startLocalQuit(ready: (@MainActor @Sendable () -> Void)? = nil) throws {
        quitListener = try LocalQuit.Listener(ready: ready, reportError: { error in
            terminationLogger.error("Local quit listener failed: \(error.localizedDescription, privacy: .public)")
        }) { [weak self] reply in
            self?.termination.helperRequested(reply)
        }
    }

    func applicationWillFinishLaunching(_ notification: Notification) {
        NSAppleEventManager.shared().setEventHandler(self, andSelector: #selector(handleURLEvent(_:reply:)),
                                                     forEventClass: AEEventClass(kInternetEventClass), andEventID: AEEventID(kAEGetURL))
    }

    func applicationSupportsSecureRestorableState(_ app: NSApplication) -> Bool { true }

    func applicationDidFinishLaunching(_ notification: Notification) {
        #if VELUNE_DEV_CHECKS
        if DevelopmentCheck.checksQuitRefusal { return }
        if DevelopmentCheck.checksSidebarShortcut {
            DispatchQueue.main.async { sidebarShortcutChecks() }
            return
        }
        if DevelopmentCheck.checksAppKitBootstrap {
            RunLoop.main.perform { MainActor.assumeIsolated { appKitBootstrapChecks() } }
            return
        }
        #endif
        do { try startLocalQuit() }
        catch { terminationLogger.error("Local quit listener failed: \(error.localizedDescription, privacy: .public)") }
        DispatchQueue.main.async { WorkspaceWindows.shared.finishLaunching() }
    }

    func applicationWillTerminate(_ notification: Notification) {
        quitListener?.stop()
    }

    func applicationShouldHandleReopen(_ sender: NSApplication, hasVisibleWindows: Bool) -> Bool {
        if !hasVisibleWindows {
            WorkspaceWindows.shared.reopen()
        }
        return false
    }

    @objc private func handleURLEvent(_ event: NSAppleEventDescriptor, reply: NSAppleEventDescriptor) {
        guard let text = event.paramDescriptor(forKeyword: AEKeyword(keyDirectObject))?.stringValue, let url = URL(string: text) else { return }
        WorkspaceWindows.shared.handle(url)
    }

    func applicationShouldTerminate(_ sender: NSApplication) -> NSApplication.TerminateReply {
        termination.appKitRequested(sender, event: NSAppleEventManager.shared().currentAppleEvent)
    }

    var isWaitingToQuit: Bool { termination.isWaiting }

    func cancelPendingQuit() { termination.cancelWaiting() }
}

@main
@MainActor
enum VeluneEntry {
    static func main() {
#if VELUNE_DEV_CHECKS
        DevelopmentCheck.runBeforeAppBootstrap(admit: admitMacExecution)
#endif
        admitMacExecution()
        // Finder starts apps at "/", and every agent without a project inherits this directory.
        if FileManager.default.currentDirectoryPath == "/" {
            FileManager.default.changeCurrentDirectoryPath(NSHomeDirectory())
        }
#if VELUNE_DEV_CHECKS
        DevelopmentCheck.configureBackgroundApplication()
        DevelopmentCheck.runInApp()
#endif
        let app = NSApplication.shared
        let requestedPreview = CommandLine.arguments.contains { $0.hasPrefix("--preview") }
        #if VELUNE_DEV_CHECKS
        let preview = requestedPreview || DevelopmentCheck.checksApplicationBootstrap
        #else
        let preview = requestedPreview
        #endif
        MacNativePersistenceGate.close()
        let applicationStore: DeviceStore
        if preview {
            applicationStore = .preview()
        } else {
            let transport: Transport
            do { transport = try Transport.applicationDefault() }
            catch { MacExecutionContext.failAndExit(error) }
            let startupWork = ProblemWork.beforeSynchronousOperation(transport: transport)
            var startupError: Error?
            do {
                try transport.prepareForLaunch()
                MacNativePersistenceGate.open()
            } catch {
                startupError = error
            }
            applicationStore = DeviceStore(transport: transport)
            if let startupError { applicationStore.recordProblem(startupError, source: L10n.text("初始化"), presentWindow: false, work: startupWork) }
        }
        let nativeHome = MacNativePersistenceGate.isEnabled ? applicationStore.transport?.stateDirectory : nil
        AppearancePreferences.shared.load(home: nativeHome, problemTransport: applicationStore.transport) { [weak applicationStore] detail in
            applicationStore?.recordProblem(TransportError.rejected(detail), source: L10n.text("外观设置"))
        }
        let previewEmpty = CommandLine.arguments.contains("--preview-empty")
        let previewSettings = CommandLine.arguments.contains("--preview-settings")
        if MacNativePersistenceGate.isEnabled, let transport = applicationStore.transport {
            let hub = DeviceHub(local: transport)
            hub.localStore = applicationStore
            hub.start()
        }
        KeyboardShortcutSettings.shared.load(home: nativeHome, problemTransport: applicationStore.transport) { [weak applicationStore] in
            applicationStore?.recordProblem($0, source: L10n.text("保存快捷键"))
        }
        let delegate = VeluneApplicationDelegate(store: applicationStore)
        app.delegate = delegate
        let auxiliary = AuxiliaryWindows.shared
        auxiliary.start(store: applicationStore)
        let menus = ApplicationMenus(auxiliary: auxiliary)
        menus.install(on: app)
        NSWindow.allowsAutomaticWindowTabbing = false
        KeyRouter.install()
        if app.activationPolicy() != .prohibited { GlobalHotKeys.shared.start() }
        WorkspaceWindows.shared.start(.init(store: applicationStore, previewEmpty: previewEmpty, previewSettings: previewSettings))
        withExtendedLifetime((applicationStore, delegate, menus)) { app.run() }
    }
}

@MainActor private func admitMacExecution() {
    do {
        let context = try MacExecutionContext.application()
        try context.activateDevelopmentEnvironment()
        try context.validateLaunchArguments(CommandLine.arguments)
#if VELUNE_DEV_CHECKS
        try context.validateCheckDirectories(environment: ProcessInfo.processInfo.environment)
#endif
    } catch { MacExecutionContext.failAndExit(error) }
}
