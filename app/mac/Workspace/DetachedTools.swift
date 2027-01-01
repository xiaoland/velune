import AppKit
import Combine

@MainActor final class DetachedTools: NSObject, NSWindowDelegate {
    private unowned let model: ConversationWindowModel
    private var controllers: [ToolWindowKind: NSWindowController] = [:]
    private var hosts: [ToolWindowKind: ToolWindow] { controllers.compactMapValues { $0.window as? ToolWindow } }
    private var focusWatch: AnyCancellable?
    private var titleWatch: AnyCancellable?
    private weak var followed: ConversationStore?
    private weak var main: NSWindow?
    private var observer: NSObjectProtocol?
    private var placing = false

    init(model: ConversationWindowModel) {
        self.model = model
    }

    func sync() {
        guard let window = model.window else { return }
        if main !== window { attach(to: window) }
        followFocus()
        for kind in ToolWindowKind.allCases {
            let wanted = model.tools.isOpen(kind) && model.tools[kind].place == .window
            if !wanted { close(kind) }
            else if hosts[kind] == nil { open(kind, beside: window) }
            if let host = hosts[kind] { WindowPinning.apply(model.tools[kind].pinned, to: host) }
        }
    }

    func closeAll() {
        for kind in Array(controllers.keys) { close(kind) }
        observer.map(NotificationCenter.default.removeObserver)
        observer = nil
        focusWatch = nil
        titleWatch = nil
        followed = nil
        main = nil
    }

    func isHost(_ window: NSWindow) -> Bool { hosts.values.contains { $0 === window } }

    func hasVisibleComposerWindow(for store: ConversationStore) -> Bool {
        guard model.tools.isOpen(.composer), model.focused.store === store, let host = hosts[.composer] else { return false }
        return host.isVisible && host.isOnActiveSpace && !host.isMiniaturized
    }

    func showRestoredWindows() {
        guard NSApp.activationPolicy() != .prohibited else { return }
        for host in hosts.values where !host.isVisible && !host.isMiniaturized { host.orderFront(nil) }
    }

    func bringForward(_ kind: ToolWindowKind) {
        if NSApp.activationPolicy() != .prohibited { hosts[kind]?.makeKeyAndOrderFront(nil) }
    }

    func setSubtitle(_ title: String, for kind: ToolWindowKind) {
        if let window = hosts[kind], window.subtitle != title { window.subtitle = title }
    }

    private func attach(to window: NSWindow) {
        observer.map(NotificationCenter.default.removeObserver)
        main = window
        focusWatch = model.$workspace.dropFirst().sink { [weak self] _ in
            DispatchQueue.main.async { self?.followFocus() }
        }
        observer = NotificationCenter.default.addObserver(forName: NSWindow.willCloseNotification, object: window, queue: .main) { [weak self] _ in
            MainActor.assumeIsolated { self?.closeAll() }
        }
    }

    private func followFocus() {
        let store = model.focused.store
        guard followed !== store else { return }
        followed = store
        titleWatch = store.objectWillChange.sink { [weak self, weak store] in
            DispatchQueue.main.async {
                guard let self, let store, self.followed === store else { return }
                let title = store.selectedConversationTitle ?? L10n.text("新会话")
                for kind in self.controllers.keys { self.setSubtitle(title, for: kind) }
            }
        }
        for kind in controllers.keys { setSubtitle(store.selectedConversationTitle ?? L10n.text("新会话"), for: kind) }
    }

    private func open(_ kind: ToolWindowKind, beside window: NSWindow) {
        let host = ToolWindow(kind: kind, model: model)
        host.contentViewController = ToolContentFactory.make(kind, window: model, presentation: .detached,
            height: kind == .composer ? { [weak self] in self?.fitComposer(contentHeight: $0) } : nil)
        host.delegate = self
        host.addTitlebarAccessoryViewController(placeAccessory(for: kind))
        controllers[kind] = NSWindowController(window: host)
        host.subtitle = model.focused.store.selectedConversationTitle ?? L10n.text("新会话")
        let screen = window.screen?.visibleFrame ?? window.frame
        let saved = model.tools[kind].windowFrame ?? .initialWindow(kind, beside: window.frame, screen: screen)
        placing = true
        let frame = saved.frame(beside: window.frame)
        let onScreen = NSScreen.screens.contains { $0.visibleFrame.intersects(frame) }
        host.setFrame(onScreen ? frame : frame.fitted(in: screen), display: false)
        placing = false
        if saved.attachment != nil || model.tools[kind].windowFrame == nil { record(host) }
        if window.isVisible, NSApp.activationPolicy() != .prohibited { host.orderFront(nil) }
    }

    private func placeAccessory(for kind: ToolWindowKind) -> NSTitlebarAccessoryViewController {
        let image = NSImage(systemSymbolName: "pip.enter", accessibilityDescription: L10n.text("位置"))?
            .withSymbolConfiguration(NSImage.SymbolConfiguration(pointSize: 11, weight: .regular))
        let button = NSButton(image: image ?? NSImage(), target: self, action: #selector(placePressed(_:)))
        button.isBordered = false
        button.imagePosition = .imageOnly
        button.tag = ToolWindowKind.allCases.firstIndex(of: kind)!
        button.toolTip = L10n.text("停靠到窗口或移回原位")
        button.setAccessibilityLabel(L10n.text("位置"))
        let box = NSView(frame: NSRect(x: 0, y: 0, width: 32, height: 19))
        button.frame = NSRect(x: 4, y: 0, width: 20, height: 19)
        button.autoresizingMask = [.minYMargin, .maxYMargin]
        box.addSubview(button)
        let accessory = NSTitlebarAccessoryViewController()
        accessory.view = box
        accessory.layoutAttribute = .trailing
        return accessory
    }

    @objc private func placePressed(_ sender: NSButton) {
        let kind = ToolWindowKind.allCases[sender.tag]
        let menu = model.placeMenu(for: kind, includingCurrent: false)
        menu.popUp(positioning: nil, at: NSPoint(x: 0, y: sender.bounds.maxY + 4), in: sender)
    }

    func fitComposer(contentHeight: CGFloat) {
        guard let host = hosts[.composer], contentHeight > 0 else { return }
        let chrome = host.frame.height - host.contentLayoutRect.height
        let height = (contentHeight + chrome).rounded()
        guard abs(host.frame.height - height) >= 1 else { return }
        var frame = host.frame
        frame.size.height = height
        placing = true
        host.setFrame(frame, display: true)
        placing = false
        record(host)
    }

    func windowWillResize(_ sender: NSWindow, to size: NSSize) -> NSSize {
        guard (sender as? ToolWindow)?.kind == .composer else { return size }
        return NSSize(width: size.width, height: sender.frame.height)
    }

    private func close(_ kind: ToolWindowKind) {
        guard let host = controllers.removeValue(forKey: kind)?.window as? ToolWindow else { return }
        host.delegate = nil
        host.orderOut(nil)
        host.close()
    }

    func windowShouldClose(_ sender: NSWindow) -> Bool {
        guard let host = sender as? ToolWindow else { return true }
        model.tools.hide(host.kind)
        return false
    }

    func windowDidEndLiveResize(_ notification: Notification) {
        guard let host = notification.object as? ToolWindow else { return }
        record(host)
    }

    func windowDidMove(_ notification: Notification) {
        guard !placing, let host = notification.object as? ToolWindow else { return }
        record(host)
    }

    private func record(_ host: ToolWindow) {
        let frame = ToolFrame(host.frame, attachedTo: nil)
        if model.tools[host.kind].windowFrame != frame { model.tools[host.kind].windowFrame = frame }
    }
}


final class ToolWindow: NSWindow {
    let kind: ToolWindowKind
    weak var model: ConversationWindowModel?

    init(kind: ToolWindowKind, model: ConversationWindowModel) {
        self.kind = kind
        self.model = model
        super.init(contentRect: NSRect(x: 0, y: 0, width: 320, height: 600),
                   styleMask: [.titled, .closable, .miniaturizable, .resizable], backing: .buffered, defer: false)
        title = kind.title
        isReleasedWhenClosed = false
        isRestorable = false
        collectionBehavior = [.fullScreenPrimary, .managed]
        minSize = kind == .composer ? NSSize(width: 360, height: 60) : NSSize(width: 220, height: 240)
    }
}
