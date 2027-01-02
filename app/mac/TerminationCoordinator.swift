import AppKit
import Combine
import CoreServices
import OSLog
import VeluneBindings

let terminationLogger = Logger(subsystem: Bundle.main.bundleIdentifier ?? "Velune", category: "Termination")

@MainActor final class TerminationCoordinator {
    typealias Choose = @MainActor (TerminationConfirmation.Action) -> Void
    typealias Presenter = @MainActor (TerminationConfirmation, @escaping Choose) -> Void
    typealias Dismisser = @MainActor () -> Void
    typealias Revealer = @MainActor ([NSWindow]) -> Void

    struct Impact {
        let runtime: ShutdownImpact?
        let unsaved: [String]

        init(runtime: ShutdownImpact?, unsaved: [String]) {
            self.runtime = runtime
            self.unsaved = unsaved
        }

        func hasNewLoss(comparedTo approved: Self, resuming: Bool) -> Bool {
            let approvedCounts = Dictionary(grouping: approved.unsaved, by: { $0 }).mapValues(\.count)
            if Dictionary(grouping: unsaved, by: { $0 }).contains(where: { name, entries in
                entries.count > approvedCounts[name, default: 0]
            }) { return true }
            guard let runtime else { return false }
            let previous = approved.runtime
            let oldWork = previous?.affectedWork ?? []
            if resuming, let previous {
                let unrestorable = runtime.stoppingWorkCount - runtime.resumableStoppingWorkCount
                let previouslyUnrestorable = previous.stoppingWorkCount - previous.resumableStoppingWorkCount
                if unrestorable > previouslyUnrestorable ||
                    runtime.nonRestorableStoppingQueuedMessageCount > previous.nonRestorableStoppingQueuedMessageCount {
                    return true
                }
            }
            return runtime.stoppingWorkCount > (previous?.stoppingWorkCount ?? 0)
                || runtime.stoppingQueuedMessageCount > (previous?.stoppingQueuedMessageCount ?? 0)
                || runtime.detachingQueuedMessageCount > (previous?.detachingQueuedMessageCount ?? 0)
                || runtime.detachingPendingInteractionCount > (previous?.detachingPendingInteractionCount ?? 0)
                || runtime.affectedWork.contains { work in
                    // A protected operation that becomes a turn is the same work the user already decided on.
                    work.kind != .pendingOperation && !oldWork.contains {
                        guard $0.id == work.id else { return false }
                        if $0.kind == .pendingOperation && work.kind == .turn { return true }
                        // One background row can cover several terminals. A new
                        // terminal increases the loss even when the row is unchanged.
                        return $0.kind == work.kind &&
                            ($0.session?.terminalCount ?? 0) >= (work.session?.terminalCount ?? 0)
                    }
                }
        }
    }

    private enum Intent {
        case wait
        case stop(Impact, resume: Bool)
    }

    @MainActor private final class Request {
        enum Phase { case assessing, confirming, waiting, closing }

        let app: NSApplication
        var appKitReply: Bool
        var helperReply: ((String) -> Void)?
        var phase: Phase = .assessing
        var noticeShown = false
        var system = false
        var resume: (() -> Void)?
        var sheetEndObserver: AnyCancellable?
        var impactTask: Task<Void, Never>?
        var impactWait: VeluneShutdownImpactWait?
        var editObserver: AnyCancellable?

        func stopWaiting() {
            impactTask?.cancel()
            impactTask = nil
            impactWait?.cancel()
            impactWait = nil
            editObserver = nil
        }

        init(app: NSApplication, appKitReply: Bool, helperReply: ((String) -> Void)? = nil) {
            self.app = app
            self.appKitReply = appKitReply
            self.helperReply = helperReply
        }
    }

    private weak var store: DeviceStore?
    private var request: Request?
    private let alert = TerminationAlert()
    private let presenter: Presenter?
    private let dismisser: Dismisser?
    private let revealer: Revealer

    #if VELUNE_DEV_CHECKS
    private(set) var assessmentCount = 0
    #endif

    init(store: DeviceStore, presenter: Presenter? = nil, dismisser: Dismisser? = nil, revealer: Revealer? = nil) {
        self.store = store
        self.presenter = presenter
        self.dismisser = dismisser
        self.revealer = revealer ?? Self.bringToFront
    }

    /// The system shows only that Velune blocked a logout; the windows holding the edits must be visible.
    private static func bringToFront(_ windows: [NSWindow]) {
        guard NSApp.activationPolicy() != .prohibited, !windows.isEmpty else { return }
        NSApp.activate(ignoringOtherApps: true)
        for window in windows { window.makeKeyAndOrderFront(nil) }
    }

    var isWaiting: Bool { request?.phase == .waiting }

    func cancelWaiting() {
        guard let request, request.phase == .waiting else { return }
        cancel(request)
    }

    func appKitRequested(_ app: NSApplication, event: NSAppleEventDescriptor?) -> NSApplication.TerminateReply {
        let system = Self.isSystemQuit(event)
        if let request {
            if request.phase == .closing { return .terminateLater }
            if !system, let resume = request.resume {
                request.resume = nil
                request.appKitReply = true
                afterAppKitReturns(resume)
                return .terminateLater
            }
            if !system { return request.appKitReply ? .terminateLater : .terminateCancel }
            request.stopWaiting()
            leaveWaiting(request, for: .assessing)
            self.request = nil
            alert.dismiss()
        }
        let request = Request(app: app, appKitReply: true)
        request.system = system
        start(request, source: system ? "system" : "appkit")
        return .terminateLater
    }

    private static func isSystemQuit(_ event: NSAppleEventDescriptor?) -> Bool {
        guard let event, event.eventClass == kCoreEventClass, event.eventID == kAEQuitApplication,
              let reason = event.paramDescriptor(forKeyword: AEKeyword(kAEQuitReason))?.enumCodeValue else { return false }
        switch reason {
        case kAEQuitAll, kAEShutDown, kAERestart, kAEReallyLogOut: return true
        default: return false
        }
    }

    func helperRequested(_ reply: @escaping (String) -> Void) {
        if let request {
            reply(status(for: request))
            return
        }
        start(Request(app: NSApplication.shared, appKitReply: false, helperReply: reply), source: "local_helper")
    }

    private func start(_ request: Request, source: String) {
        terminationLogger.notice("event=quit_requested source=\(source, privacy: .public)")
        self.request = request
        afterAppKitReturns { self.assess(request) }
    }

    private func afterAppKitReturns(_ action: @escaping @MainActor () -> Void) {
        // AppKit pumps the modal run loop while a termination reply is outstanding.
        RunLoop.main.perform(inModes: [.default, .modalPanel]) { MainActor.assumeIsolated(action) }
    }

    private func assess(_ request: Request, intent: Intent? = nil, closeRefusal: Error? = nil) {
        guard self.request === request else { return }
        request.stopWaiting()
        #if VELUNE_DEV_CHECKS
        assessmentCount += 1
        #endif
        if request.system {
            if AuxiliaryWindows.shared.unsavedChangesOnQuit.isEmpty {
                close(request, mode: .stoppingWorkForRestart, intent: nil)
            } else {
                cancel(request)
                revealer(AuxiliaryWindows.shared.windowsWithUnsavedEdits())
            }
            return
        }
        guard let store else {
            evaluated(nil, request: request, intent: intent, closeRefusal: closeRefusal)
            return
        }
        store.shutdownImpact { result in
            guard self.request === request else { return }
            switch result {
            case .success(let impact):
                store.clearActivityProblem("shutdown-impact")
                self.evaluated(impact, request: request, intent: intent, closeRefusal: closeRefusal)
            case .failure(let error):
                self.assessmentFailed(error, request: request)
            }
        }
    }

    private func evaluated(_ impact: ShutdownImpact?, request: Request, intent: Intent?, closeRefusal: Error?) {
        let current = Impact(runtime: impact, unsaved: AuxiliaryWindows.shared.unsavedChangesOnQuit)
        guard let prompt = TerminationConfirmation(impact: impact, unsaved: current.unsaved) else {
            if let impact, impact.blockingFailure != nil {
                showWaiting(request)
                waitForChange(from: current, request: request, intent: intent)
                showWaitingNotice(for: impact, request: request)
            } else if let closeRefusal {
                showError(closeRefusal, title: L10n.text("Velune 无法退出"), request: request)
            } else {
                closeInteractively(request, mode: .idle, intent: intent)
            }
            return
        }
        switch intent {
        case .wait:
            showWaiting(request)
            waitForChange(from: current, request: request, intent: .wait)
        case .stop(let approved, let resume):
            if current.hasNewLoss(comparedTo: approved, resuming: resume) {
                confirm(prompt, impact: current, request: request)
            } else if impact?.blockingFailure != nil {
                showWaiting(request)
                waitForChange(from: current, request: request, intent: intent)
            } else if let closeRefusal {
                showError(closeRefusal, title: L10n.text("Velune 无法退出"), request: request)
            } else {
                let mode: ShutdownMode = resume ? .stoppingWorkForRestart : .stoppingWork
                closeInteractively(request, mode: mode, intent: intent)
            }
        case nil:
            confirm(prompt, impact: current, request: request)
        }
    }

    private func waitForChange(from current: Impact, request: Request, intent: Intent?) {
        guard self.request === request, request.phase == .waiting else { return }
        request.editObserver = AuxiliaryWindows.shared.quitEditsChanged.sink { [weak self, weak request] in
            guard let self, let request, self.request === request,
                  AuxiliaryWindows.shared.unsavedChangesOnQuit != current.unsaved else { return }
            self.assess(request, intent: intent)
        }
        guard let previous = current.runtime, let transport = store?.transport else { return }
        request.impactTask = Task { [weak self, weak request] in
            let work = await ProblemWork.beginAsync(transport: transport)
            guard let self, let request, self.request === request, request.phase == .waiting,
                  !Task.isCancelled else { return }
            do {
                guard let wait = try transport.waitForShutdownImpactChange(from: previous) else {
                    request.impactTask = nil
                    return
                }
                request.impactWait = wait
                let result: Result<ShutdownImpact?, Error>
                do { result = .success(try await wait.next()) }
                catch { result = .failure(transport.shutdownImpactFailure(error)) }
                guard self.request === request, request.impactWait === wait, !Task.isCancelled else { return }
                request.impactTask = nil
                request.stopWaiting()
                switch result {
                case .success(let impact?):
                    self.evaluated(impact, request: request, intent: intent, closeRefusal: nil)
                case .success(nil):
                    break
                case .failure(let error):
                    self.assessmentFailed(error, request: request, work: work)
                }
            } catch {
                request.impactTask = nil
                request.stopWaiting()
                self.assessmentFailed(error, request: request, work: work)
            }
        }
    }

    private func assessmentFailed(_ error: Error, request: Request, work: ProblemWork? = ProblemWork.current) {
        let title = L10n.text("无法检查退出影响")
        store?.recordProblem(error, source: title, activityKey: "shutdown-impact", presentWindow: false, work: work)
        showError(error, title: title, request: request)
    }

    private func showWaiting(_ request: Request) {
        if request.phase != .waiting {
            request.phase = .waiting
            DockBadge.shared.quitPending = true
            replyToHelper(request)
        }
        finishAppKitReply(request, allow: false)
    }

    /// Waiting for protected operations has no loss to confirm, so tell the user what Velune waits for.
    private func showWaitingNotice(for impact: ShutdownImpact, request: Request) {
        guard !request.noticeShown, !request.system else { return }
        request.noticeShown = true
        let notice = TerminationConfirmation(waitingFor: impact)
        let handle: Choose = { [weak self, weak request] action in
            guard let self, let request, self.request === request, request.phase == .waiting,
                  action == .cancelQuit else { return }
            terminationLogger.notice("event=quit_choice action=cancelQuit")
            self.cancel(request)
        }
        // Presenting may run a modal loop, so let this evaluation finish first.
        afterAppKitReturns { [weak self, weak request] in
            guard let self, let request, self.request === request, request.phase == .waiting,
                  request.noticeShown else { return }
            if let presenter = self.presenter {
                presenter(notice, handle)
            } else {
                self.alert.present(notice, in: request.app, choose: handle)
            }
        }
    }

    private func dismissNotice(_ request: Request) {
        guard request.noticeShown else { return }
        request.noticeShown = false
        if let dismisser { dismisser() } else { alert.dismiss() }
    }

    private func confirm(_ prompt: TerminationConfirmation, impact: Impact, request: Request) {
        terminationLogger.notice("event=quit_confirmation kind=work")
        show(prompt, request: request) { action in
            let intent: Intent = action == .wait ? .wait : .stop(impact, resume: action == .restart)
            self.assess(request, intent: intent)
        }
    }

    private func showError(_ error: Error, title: String, request: Request) {
        let diagnostic = (error as? TransportError)?.terminationDiagnostic
        let detail = diagnostic.map { TerminationConfirmation.diagnostic($0.detail) } ?? error.localizedDescription
        terminationLogger.error("event=quit_finished outcome=failed detail=\(detail, privacy: .private)")
        let prompt = TerminationConfirmation(title: title, detail: detail, actions: [.retry, .cancel])
        show(prompt, request: request) { _ in self.assess(request) }
    }

    private func show(_ prompt: TerminationConfirmation, request: Request, choose: @escaping Choose) {
        leaveWaiting(request, for: .confirming)
        replyToHelper(request, prompt: prompt)
        let handle: Choose = { [weak self, weak request] action in
            guard let self, let request, self.request === request, request.phase == .confirming,
                  prompt.actions.contains(action) else { return }
            terminationLogger.notice("event=quit_choice action=\(String(describing: action), privacy: .public)")
            if action == .cancel {
                self.cancel(request)
            } else {
                request.phase = .assessing
                choose(action)
            }
        }
        if let presenter {
            presenter(prompt, handle)
        } else {
            alert.present(prompt, in: request.app, choose: handle)
        }
    }

    private func leaveWaiting(_ request: Request, for phase: Request.Phase) {
        if request.phase == .waiting { DockBadge.shared.quitPending = false }
        dismissNotice(request)
        request.sheetEndObserver = nil
        request.phase = phase
    }

    private func replyToHelper(_ request: Request, prompt: TerminationConfirmation? = nil) {
        guard let reply = request.helperReply else { return }
        request.helperReply = nil
        reply(([status(for: request)] + (prompt.map { [$0.title, $0.detail] } ?? [])).joined(separator: "\n"))
    }

    private func status(for request: Request) -> String {
        switch request.phase {
        case .assessing, .closing: L10n.text("Velune 正在处理退出请求。")
        case .confirming: L10n.text("Velune 正在等待你确认退出，请查看应用中的确认窗口。")
        case .waiting:
            if request.sheetEndObserver != nil {
                L10n.text("Velune 将在当前对话框关闭后退出，可在应用中取消。")
            } else {
                L10n.text("Velune 正在等待工作完成后退出，可在应用中取消。")
            }
        }
    }

    private func closeInteractively(_ request: Request, mode: ShutdownMode, intent: Intent?) {
        if request.appKitReply {
            close(request, mode: mode, intent: intent)
        } else {
            // Waiting must leave termination's modal run loop so the app and its menu stay usable.
            // Request a fresh native termination and recheck the impact before closing the core.
            request.resume = { [weak self, weak request] in
                guard let self, let request else { return }
                self.assess(request, intent: intent)
            }
            RunLoop.main.perform {
                MainActor.assumeIsolated {
                    guard self.request === request, request.resume != nil else { return }
                    request.app.terminate(nil)
                    guard self.request === request, request.resume != nil else { return }
                    request.resume = nil
                    guard let key = request.app.keyWindow,
                          let parent = key.sheetParent ?? (key.attachedSheet == nil ? nil : key) else {
                        self.cancel(request)
                        return
                    }
                    // AppKit ignores terminate while a document-modal sheet owns the key window.
                    request.sheetEndObserver = NotificationCenter.default
                        .publisher(for: NSWindow.didEndSheetNotification, object: parent)
                        .sink { [weak self, weak request] _ in
                            guard let self, let request, self.request === request else { return }
                            self.leaveWaiting(request, for: .assessing)
                            self.afterAppKitReturns { self.assess(request, intent: intent) }
                        }
                    self.showWaiting(request)
                }
            }
        }
    }

    private func close(_ request: Request, mode: ShutdownMode, intent: Intent?) {
        leaveWaiting(request, for: .closing)
        guard let store else { allow(request); return }
        terminationLogger.notice("event=quit_closing mode=\(String(describing: mode), privacy: .public)")
        store.rememberedToolLayout.flush()
        for window in ConversationWindowModel.liveWindows { window.persistWorkspace() }
        store.shutdown(mode: mode) { result in
            guard self.request === request else { return }
            switch result {
            case .success:
                self.allow(request)
            case .failure(let error):
                if request.system {
                    self.cancel(request)
                } else if (error as? TransportError)?.terminationDiagnostic?.isRefusal == true {
                    self.assess(request, intent: intent, closeRefusal: error)
                } else {
                    self.showError(error, title: L10n.text("Velune 无法退出"), request: request)
                }
            }
        }
    }

    private func cancel(_ request: Request) {
        request.stopWaiting()
        terminationLogger.notice("event=quit_finished outcome=cancelled")
        leaveWaiting(request, for: .assessing)
        self.request = nil
        finishAppKitReply(request, allow: false)
    }

    private func allow(_ request: Request) {
        terminationLogger.notice("event=quit_finished outcome=allowed")
        finishAppKitReply(request, allow: true)
    }

    private func finishAppKitReply(_ request: Request, allow: Bool) {
        guard request.appKitReply else { return }
        request.appKitReply = false
        request.app.reply(toApplicationShouldTerminate: allow)
    }
}
