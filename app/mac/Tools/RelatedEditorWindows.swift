import AppKit
import Combine

struct RelatedEditorID: Hashable {
    enum Kind: Hashable {
        case route(gateway: String)
        case rule
    }
    let kind: Kind
    let peer: String?
    let id: String

    // Each review contains a single gateway, or rules from several nodes.
    var rowID: String { "\(peer ?? ""):\(id)" }
}

@MainActor protocol RelatedEditor: NSViewController {
    var isSaving: Bool { get }
    func revealAffectedMember(in keys: Set<String>)
}

/// A saved object can be reached from more than one review. Keep the editor
/// alive independently of the sheet that first opened it.
@MainActor final class RelatedEditorWindows: NSObject, NSWindowDelegate, ObservableObject {
    static let shared = RelatedEditorWindows()
    @Published private var panels: [RelatedEditorID: RelatedPanel] = [:]

    func window(for id: RelatedEditorID) -> NSPanel? { panels[id] }

    func showIfOpen(_ id: RelatedEditorID, from review: NSWindow? = nil) -> Bool {
        guard let panel = panels[id] else { return false }
        panel.reveal(from: review)
        return true
    }

    func open(_ impact: RemovalImpact, title: String, size: NSSize, from review: NSWindow,
              make: (@escaping () -> Void) -> (any RelatedEditor)?) {
        let id = impact.key
        guard !showIfOpen(id, from: review) else { return }
        let panel = RelatedPanel(id: id, title: title, size: size)
        guard let editor = make({ [weak panel] in panel?.close() }) else { return }
        panel.appearance = review.appearance
        panel.contentViewController = editor
        panel.setContentSize(size)
        panel.delegate = self
        panel.place(beside: review, avoiding: panels.values.map(\.frame))
        editor.view.layoutSubtreeIfNeeded()
        editor.revealAffectedMember(in: impact.removed)
        panels[id] = panel
        panel.reveal(from: review)
    }

    func windowShouldClose(_ sender: NSWindow) -> Bool {
        (sender.contentViewController as? any RelatedEditor)?.isSaving != true
    }

    func windowWillClose(_ notification: Notification) {
        guard let panel = notification.object as? RelatedPanel else { return }
        panels[panel.id] = nil
        if panel.isKeyWindow, NSApp.isActive, let review = panel.review, review.isVisible {
            review.makeKey()
        }
    }
}

@MainActor private final class RelatedPanel: NSPanel {
    let id: RelatedEditorID
    weak var review: NSWindow?

    init(id: RelatedEditorID, title: String, size: NSSize) {
        self.id = id
        super.init(contentRect: NSRect(origin: .zero, size: size),
                   styleMask: [.titled, .closable, .resizable, .utilityWindow], backing: .buffered, defer: false)
        self.title = title
        isFloatingPanel = true
        worksWhenModal = true
        becomesKeyOnlyIfNeeded = false
        hidesOnDeactivate = true
        isReleasedWhenClosed = false
        isRestorable = false
        collectionBehavior = [.fullScreenAuxiliary]
        contentMinSize = size
    }

    override var canBecomeKey: Bool { true }

    func reveal(from review: NSWindow?) {
        self.review = review
        guard NSApp.activationPolicy() != .prohibited else { return }
        if NSApp.isActive { makeKeyAndOrderFront(nil) }
        else { orderFront(nil) }
    }

    func place(beside source: NSWindow, avoiding frames: [NSRect]) {
        guard let screen = source.screen ?? NSScreen.main else { center(); return }
        let visible = screen.visibleFrame
        let left = source.frame.minX - frame.width - 12, right = source.frame.maxX + 12
        let sides = visible.maxX - source.frame.maxX > source.frame.minX - visible.minX ? [right, left] : [left, right]
        let top = min(visible.maxY, max(source.frame.maxY, visible.midY + frame.height / 2))
        // Use both sides of the review before stacking title bars.
        for step in 0...6 {
            for x in sides {
                let origin = NSPoint(x: x, y: top - frame.height - CGFloat(step) * 28)
                let proposed = NSRect(origin: origin, size: frame.size).fitted(in: visible)
                if step < 6 && frames.contains(where: { abs($0.minX - proposed.minX) < 20 && abs($0.maxY - proposed.maxY) < 20 }) { continue }
                setFrame(proposed, display: false)
                return
            }
        }
    }
}
