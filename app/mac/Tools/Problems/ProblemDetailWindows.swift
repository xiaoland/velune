import AppKit
import Combine

@MainActor
final class ProblemDetailWindows: NSObject, NSWindowDelegate {
    static let shared = ProblemDetailWindows()
    private var windows: [ProblemPanel] = []

    func present(_ entry: MergedProblem) {
        guard let app = NSApp else { return }
        let existing = windows.first { $0.entry.id == entry.id }
            ?? windows.first { $0.matchesUnresolved(entry) }
        let window: ProblemPanel
        if let existing {
            window = existing
            if window.entry.problem != entry.problem || window.entry.device != entry.device { window.update(entry) }
        } else {
            window = ProblemPanel(entry: entry)
            window.delegate = self
            window.center()
            if let screen = (app.keyWindow ?? app.mainWindow)?.screen ?? NSScreen.main {
                let visible = screen.visibleFrame
                let offset = CGFloat(windows.count) * 24
                let proposed = NSRect(x: visible.midX - window.frame.width / 2 + offset,
                                      y: visible.midY - window.frame.height / 2 - offset,
                                      width: window.frame.width, height: window.frame.height)
                window.setFrame(proposed.fitted(in: visible), display: false)
            }
            windows.append(window)
        }

        guard app.activationPolicy() != .prohibited else { return }
        if app.isActive {
            window.makeKeyAndOrderFront(nil)
        } else {
            window.orderFront(nil)
        }
    }

    func windowWillClose(_ notification: Notification) {
        windows.removeAll { $0 === notification.object as? NSWindow }
    }

    #if VELUNE_DEV_CHECKS
    var windowsForCheck: [NSWindow] { windows }
    func problemForCheck(in window: NSWindow) -> AppProblem? {
        windows.first { $0 === window }?.entry.problem
    }

    func renderForCheck(_ window: NSWindow, to url: URL) throws {
        precondition(NSApp.activationPolicy() == .prohibited && !NSApp.isActive && !window.isVisible && !window.isKeyWindow)
        guard windows.contains(where: { $0 === window }),
              let content = window.contentView else { preconditionFailure(L10n.text("缺少独立问题窗口")) }
        precondition(content.bounds.width >= 440 && content.bounds.height >= 300, L10n.text("独立问题窗口内容尺寸无效"))
        try EnvironmentCheckUI.captureContent(content, to: url)
    }
    #endif
}

@MainActor
private final class ProblemPanel: NSPanel {
    private(set) var entry: MergedProblem
    private var journalWatch: AnyCancellable?

    init(entry: MergedProblem) {
        self.entry = entry
        super.init(contentRect: NSRect(x: 0, y: 0, width: 560, height: 420),
                   styleMask: [.titled, .closable, .resizable], backing: .buffered, defer: false)
        identifier = NSUserInterfaceItemIdentifier("problem-detail")
        collectionBehavior = .workspaceAccessory
        isFloatingPanel = true
        hidesOnDeactivate = true
        worksWhenModal = true
        isReleasedWhenClosed = false
        isRestorable = false
        update(entry)
        if let detail = contentViewController as? ProblemDetailController {
            setContentSize(NSSize(width: detail.view.bounds.width, height: max(contentMinSize.height, detail.initialHeight())))
        }

        journalWatch = entry.store.problemLog.$problems.receive(on: RunLoop.main).sink { [weak self] _ in
            guard let self else { return }
            let shown = self.entry
            guard let latest = shown.store.problems.first(where: { $0.id == shown.id }) else {
                self.close()
                return
            }
            if latest != shown.problem {
                self.update(MergedProblem(store: shown.store, device: shown.device, problem: latest))
            }
        }
    }

    override var canBecomeKey: Bool { true }
    override func cancelOperation(_ sender: Any?) { close() }

    func update(_ entry: MergedProblem) {
        self.entry = entry
        title = L10n.text("{value} — 问题详情", entry.problem.title)
        let size = contentRect(forFrameRect: frame).size
        let detail = ProblemDetailController(entry: entry, onClose: { [weak self] in self?.close() })
        detail.view.frame = NSRect(origin: .zero, size: size)
        contentViewController = detail
        contentMinSize = NSSize(width: 440, height: 300)
        setContentSize(size)
    }

    func matchesUnresolved(_ other: MergedProblem) -> Bool {
        let a = entry.problem
        let b = other.problem
        return entry.store === other.store && a.resolvedAt == nil && b.resolvedAt == nil
            && a.activityKey == b.activityKey && a.source == b.source && a.failureClass == b.failureClass && a.userFacing == b.userFacing && a.code == b.code && a.phase == b.phase && a.detail == b.detail
    }
}
