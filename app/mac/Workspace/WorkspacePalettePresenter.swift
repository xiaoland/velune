import AppKit
import Combine

/// A keyboard-capable child window that follows the entire workspace.
@MainActor final class WorkspacePalettePresenter {
    private weak var window: NSWindow?
    private weak var model: ConversationWindowModel?
    private weak var previousControl: NSView?
    private var panel: ChildPanel?
    private var dismissal: AnyCancellable?
    private var mouseMonitor: Any?
    private var escapeHandler: UUID?

    init(window: NSWindow, model: ConversationWindowModel) {
        self.window = window
        self.model = model
        model.palettePresenter = self
    }

    func show(_ mode: PaletteMode, model: ConversationWindowModel) {
        guard let window else { return }
        if panel == nil {
            previousControl = window.focusedControl
            panel = ChildPanel(acceptsKeyboard: true)
        }
        guard let panel else { return }
        let content = PaletteController(window: model, mode: mode)
        panel.title = mode.prompt
        panel.contentViewController = content
        content.sizeChanged = { [weak self] in self?.place() }
        panel.attach(to: window) { [weak self] in self?.place() }
        panel.makeFirstResponder(content.input)
        if dismissal == nil {
            observeDismissal(panel, parent: window)
            if window.isVisible && NSApp.activationPolicy() != .prohibited {
                panel.makeKeyAndOrderFront(nil)
            }
        }
    }

    private func place() {
        guard let window, let root = window.contentView, let panel,
              let content = panel.contentViewController as? PaletteController else { return }
        let bounds = window.convertToScreen(root.convert(root.bounds, to: nil))
        let width = max(1, min(580, bounds.width - 16))
        let height = max(1, min(content.preferredHeight(width: width), bounds.height - 56))
        let frame = NSRect(x: bounds.midX - width / 2, y: bounds.maxY - 48 - height,
                           width: width, height: height)
        if panel.frame != frame {
            let resized = panel.frame.size != frame.size
            panel.setFrame(frame, display: true)
            if resized { panel.invalidateShadow() }
        }
    }

    private func observeDismissal(_ panel: ChildPanel, parent: NSWindow) {
        let center = NotificationCenter.default
        dismissal = Publishers.MergeMany([
            center.publisher(for: NSWindow.didResignKeyNotification, object: panel),
            center.publisher(for: NSWindow.willCloseNotification, object: parent),
            center.publisher(for: NSWindow.didMiniaturizeNotification, object: parent),
            center.publisher(for: NSApplication.didResignActiveNotification, object: NSApp),
        ]).sink { [weak self] _ in self?.model?.closePalette(restoreFocus: false) }
        mouseMonitor = NSEvent.addLocalMonitorForEvents(matching: [.leftMouseDown, .rightMouseDown, .otherMouseDown]) { [weak self] event in
            if let self, let clicked = event.window, clicked !== self.panel {
                self.model?.closePalette(restoreFocus: false)
            }
            return event
        }
        escapeHandler = KeyRouter.addEscapeHandler { [weak self] window in
            guard let self, window === self.panel else { return false }
            self.model?.closePalette()
            return true
        }
    }

    func close(restoreFocus: Bool) {
        guard let panel else { return }
        self.panel = nil
        dismissal = nil
        if let mouseMonitor { NSEvent.removeMonitor(mouseMonitor) }
        mouseMonitor = nil
        if let escapeHandler { KeyRouter.removeEscapeHandler(escapeHandler) }
        escapeHandler = nil
        let wasKey = panel.isKeyWindow
        panel.detach()
        panel.close()
        panel.contentViewController = nil
        defer { previousControl = nil }
        guard restoreFocus, let window else { return }
        if wasKey && NSApp.isActive { window.makeKey() }
        let detail = previousControl?.enclosingController(ConversationDetailViewController.self)
        if (window.focusedControl == nil || window.focusedControl === previousControl),
           detail == nil || detail?.tab === model?.commandTab {
            window.restoreFocus(to: previousControl)
        }
    }
}
