import AppKit

extension NSEvent {
    /// The view under the pointer when the click belongs to the window's content. Content extends beneath the title bar,
    /// so the test starts at the window frame: a click on a toolbar button is not a click on the pane it covers.
    @MainActor var hitContentView: NSView? {
        guard let root = window?.contentView, let frame = root.superview,
              let hit = frame.hitTest(frame.superview?.convert(locationInWindow, from: nil) ?? locationInWindow),
              hit.isDescendant(of: root) else { return nil }
        return hit
    }
}

@MainActor
final class WorkspacePointerRouting {
    private weak var model: ConversationWindowModel?
    private var mouseMonitor: Any?

    init(model: ConversationWindowModel) { self.model = model }

    func install() {
        guard mouseMonitor == nil else { return }
        mouseMonitor = NSEvent.addLocalMonitorForEvents(matching: [.leftMouseDown, .rightMouseDown, .otherMouseDown]) { [weak self] event in
            guard let self else { return event }
            return self.handleMouseDown(event)
        }
    }

    func uninstall() {
        if let mouseMonitor {
            NSEvent.removeMonitor(mouseMonitor)
            self.mouseMonitor = nil
        }
    }

    /// NSToolbar claims right-clicks on its items before they reach the item view's `menu(for:)`, so the
    /// button's own menu is shown from here, where the click is still addressed to the window.
    private func showsToolbarMenu(for event: NSEvent) -> Bool {
        guard let toolbar = event.window?.toolbar else { return false }
        for case let button as ToolbarButtonView in toolbar.items.compactMap(\.view) where !button.isHiddenOrHasHiddenAncestor {
            guard button.window === event.window, button.bounds.contains(button.convert(event.locationInWindow, from: nil)),
                  let menu = button.menu(for: event) else { continue }
            NSMenu.popUpContextMenu(menu, with: event, for: button)
            return true
        }
        return false
    }

    func handleMouseDown(_ event: NSEvent) -> NSEvent? {
        guard let model, let window = model.window, let host = event.window, host === window || host.sheetParent === window else { return event }
        model.closePalette(restoreFocus: false)
        if event.type == .rightMouseDown || (event.type == .leftMouseDown && event.modifierFlags.contains(.control)) {
            return showsToolbarMenu(for: event) ? nil : event
        }
        guard event.type == .leftMouseDown, let hit = event.hitContentView else { return event }
        if let detail = hit.enclosingController(ConversationDetailViewController.self), detail.model === model {
            model.focusConversation(detail.tab)
        } else if model.isSplit, let pane = hit.enclosingController(PaneViewController.self) {
            model.focus(pane.pane.id)
        }
        return event
    }
}
