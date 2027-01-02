import AppKit
import Combine

@MainActor final class WindowPinning: ObservableObject {
    static let shared = WindowPinning()
    @Published private(set) var keyWindowPinned = false
    @Published private(set) var canPin = false
    private var observers: [NSObjectProtocol] = []

    private init() {
        observers = [NSWindow.didBecomeKeyNotification, NSWindow.didResignKeyNotification].map { name in
            NotificationCenter.default.addObserver(forName: name, object: nil, queue: .main) { _ in
                MainActor.assumeIsolated { WindowPinning.shared.refresh() }
            }
        }
    }

    private static func pinnable(_ window: NSWindow?) -> NSWindow? {
        guard let window, !(window is NSPanel), window.sheetParent == nil, window.styleMask.contains(.titled) else { return nil }
        return window
    }

    func refresh() {
        let window = Self.pinnable(ChildPanel.commandWindow(for: NSApp.keyWindow))
        let pinned = window?.level == .floating
        if canPin != (window != nil) { canPin = window != nil }
        if keyWindowPinned != pinned { keyWindowPinned = pinned }
    }

    func toggle(window: NSWindow?) {
        guard let window = Self.pinnable(window) else { return }
        if let model = ConversationWindowModel.owning(window: window) { model.pinned.toggle() }
        else if let tool = window as? ToolWindow, let model = tool.model { model.tools[tool.kind].pinned.toggle() }
        else { Self.apply(window.level != .floating, to: window) }
    }

    static func apply(_ pinned: Bool, to window: NSWindow) {
        let level: NSWindow.Level = pinned ? .floating : .normal
        if window.level != level { window.level = level }
        shared.refresh()
    }
}
