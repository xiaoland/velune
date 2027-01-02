import AppKit

/// Tracks whether the pointer is over a view. Keep one tracking area for the view's lifetime:
/// replacing it while content scrolls loses the exit event and leaves the hover state stuck.
@MainActor final class HoverTracking: NSObject {
    private weak var view: NSView?
    private let changed: (Bool) -> Void
    private let moved: ((NSEvent) -> Void)?
    private let options: NSTrackingArea.Options
    private var installed = false
    private var inside = false
    #if VELUNE_DEV_CHECKS
    var pointerForCheck: NSPoint?
    #endif

    init(_ view: NSView, active: NSTrackingArea.Options = .activeInActiveApp,
         moved: ((NSEvent) -> Void)? = nil, changed: @escaping (Bool) -> Void) {
        self.view = view
        self.changed = changed
        self.moved = moved
        var options: NSTrackingArea.Options = [.mouseEnteredAndExited, .inVisibleRect, active]
        if moved != nil { options.insert(.mouseMoved) }
        self.options = options
    }

    /// Call from the view's `updateTrackingAreas()`.
    func update() {
        if !installed, let view {
            installed = true
            view.addTrackingArea(NSTrackingArea(rect: .zero, options: options, owner: self))
        }
        leaveIfPointerMovedAway()
    }

    @objc(mouseEntered:) func mouseEntered(with event: NSEvent) {
        set(true)
        moved?(event)
    }

    @objc(mouseMoved:) func mouseMoved(with event: NSEvent) { moved?(event) }

    @objc(mouseExited:) func mouseExited(with event: NSEvent) { set(false) }

    private func set(_ value: Bool) {
        if value != inside {
            inside = value
            // Content can scroll away while the pointer stays still, which sends no mouse event.
            if value {
                var ancestor = view?.superview
                while let current = ancestor {
                    (current as? NSClipView)?.postsBoundsChangedNotifications = true
                    ancestor = current.superview
                }
                NotificationCenter.default.addObserver(self, selector: #selector(scrolled), name: NSView.boundsDidChangeNotification, object: nil)
            } else {
                NotificationCenter.default.removeObserver(self, name: NSView.boundsDidChangeNotification, object: nil)
            }
        }
        changed(value)
    }

    @objc private func scrolled(_ notification: Notification) {
        guard let clip = notification.object as? NSClipView, view?.isDescendant(of: clip) == true else { return }
        leaveIfPointerMovedAway()
    }

    private func leaveIfPointerMovedAway() {
        guard inside else { return }
        if let view, let window = view.window, !view.isHiddenOrHasHiddenAncestor {
            var pointer = window.mouseLocationOutsideOfEventStream
            #if VELUNE_DEV_CHECKS
            pointer = pointerForCheck ?? pointer
            #endif
            let local = view.convert(pointer, from: nil)
            // Views do not clip by default, so `visibleRect` alone can extend past the view.
            if view.bounds.contains(local), view.visibleRect.contains(local) { return }
        }
        set(false)
    }
}
