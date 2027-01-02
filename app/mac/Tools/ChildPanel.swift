import AppKit
import Combine

/// A transient panel anchored to another window. The parent owns its stacking and Space.
@MainActor final class ChildPanel: NSPanel {
    private let acceptsKeyboard: Bool
    private var placement: AnyCancellable?

    init(acceptsKeyboard: Bool) {
        self.acceptsKeyboard = acceptsKeyboard
        super.init(contentRect: .zero, styleMask: acceptsKeyboard ? [.borderless] : [.borderless, .nonactivatingPanel],
                   backing: .buffered, defer: false)
        backgroundColor = .clear
        isOpaque = false
        hasShadow = true
        isReleasedWhenClosed = false
        isRestorable = false
        isExcludedFromWindowsMenu = true
    }

    override var canBecomeKey: Bool { acceptsKeyboard }

    func attach(to window: NSWindow, place: @escaping () -> Void) {
        if parent !== window {
            parent?.removeChildWindow(self)
            appearanceSource = window
            place()
            window.addChildWindow(self, ordered: .above)
            placement = Publishers.MergeMany([NSWindow.didResizeNotification, NSWindow.didMoveNotification,
                                              NSWindow.didChangeScreenNotification, NSWindow.didEnterFullScreenNotification,
                                              NSWindow.didExitFullScreenNotification].map {
                NotificationCenter.default.publisher(for: $0, object: window)
            }).sink { _ in place() }
        }
        place()
    }

    func detach() {
        placement = nil
        parent?.removeChildWindow(self)
        orderOut(nil)
    }

    static func commandWindow(for window: NSWindow?) -> NSWindow? {
        guard let panel = window as? ChildPanel, panel.canBecomeKey else { return window }
        return panel.parent
    }
}
