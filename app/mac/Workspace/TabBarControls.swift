import AppKit
import Combine

enum TabDrop {
    static let linkType = NSPasteboard.PasteboardType(ConversationLink.dragType.identifier)
    static var types: [NSPasteboard.PasteboardType] { [linkType, .URL] }

    // Keep the previous destination within a few points of a split boundary, including corners.
    static func zone(at point: NSPoint, in bounds: NSRect, previous: PaneDropZone?) -> PaneDropZone {
        let width = max(bounds.width, 1), height = max(bounds.height, 1)
        let x = (point.x - bounds.minX) / width, y = (point.y - bounds.minY) / height
        let edges: [(PaneEdge, CGFloat)] = [(.leading, x), (.trailing, 1 - x), (.top, 1 - y), (.bottom, y)]
        let nearest = edges.min { $0.1 < $1.1 }!
        let margin = min(0.04, 5 / max(width, height))
        if case .edge(let edge) = previous, let distance = edges.first(where: { $0.0 == edge })?.1,
           distance < 0.25 + margin, distance <= nearest.1 + margin { return .edge(edge) }
        let threshold = previous == .center ? 0.25 - margin : 0.25
        return nearest.1 < threshold ? .edge(nearest.0) : .center
    }

    @MainActor static func releasedOutsideWindow(at point: NSPoint) -> Bool {
        // An unhandled drop and an aborted drag both report an empty operation.
        guard NSEvent.pressedMouseButtons & 1 == 0 else { return false }
        if let event = NSApp.currentEvent, event.type == .keyDown, event.keyCode == 53 { return false }
        return !NSApp.windows.contains { $0.isVisible && $0.isOnActiveSpace && $0.styleMask.contains(.titled) && $0.frame.contains(point) }
    }

    static func hasLink(_ board: NSPasteboard) -> Bool { board.availableType(from: [linkType]) != nil }

    static func url(from board: NSPasteboard) -> URL? {
        if let data = board.data(forType: linkType), let url = URL(dataRepresentation: data, relativeTo: nil) { return url }
        return (board.readObjects(forClasses: [NSURL.self]) as? [URL])?.first
    }
}

final class TabScrollView: NSScrollView {
    override func scrollWheel(with event: NSEvent) {
        // 触控板横向手势交给 AppKit 处理惯性。单次滚轮事件直接移动标签带。
        let vertical = abs(event.scrollingDeltaY) > abs(event.scrollingDeltaX)
        if !vertical && (!event.phase.isEmpty || !event.momentumPhase.isEmpty) {
            super.scrollWheel(with: event)
            return
        }
        let raw = vertical ? event.scrollingDeltaY : event.scrollingDeltaX
        guard raw != 0 else { return }
        let delta = event.hasPreciseScrollingDeltas ? raw : raw * 16
        scrollHorizontally(by: -delta)
    }

    @discardableResult
    func scrollHorizontally(by deltaX: CGFloat) -> Bool {
        let clip = contentView
        let proposed = clip.bounds.offsetBy(dx: deltaX, dy: 0)
        let origin = clip.constrainBoundsRect(proposed).origin
        guard origin != clip.bounds.origin else { return false }
        clip.scroll(to: origin)
        reflectScrolledClipView(clip)
        return true
    }
}

@MainActor final class TabEdgeFadeView: NSView {
    enum Edge { case leading, trailing }
    private let edge: Edge

    init(edge: Edge) {
        self.edge = edge
        super.init(frame: .zero)
        setAccessibilityElement(false)
        identifier = NSUserInterfaceItemIdentifier(edge == .leading ? "tab-bar-leading-fade" : "tab-bar-trailing-fade")
    }

    @available(*, unavailable)
    required init?(coder: NSCoder) { fatalError("init(coder:) has not been implemented") }

    override func hitTest(_ point: NSPoint) -> NSView? { nil }

    override func draw(_ dirtyRect: NSRect) {
        let strength: CGFloat = TabPaint.isDark ? 0.32 : 0.14
        let gradient = NSGradient(starting: NSColor.black.withAlphaComponent(strength), ending: .clear)
        gradient?.draw(in: bounds, angle: edge == .leading ? 0 : 180)
    }
}

final class TabStripView: NSView {
    override var isFlipped: Bool { true }
}

@MainActor final class NewTabButtonView: NSView {
    var action: (() -> Void)?
    private var hovering = false { didSet { needsDisplay = true } }
    private var pressed = false { didSet { needsDisplay = true } }
    private var trackingPress = false
    private let image = NSImageView()
    private var appliedPointSize: CGFloat = 0
    private var shortcutWatch: AnyCancellable?

    init() {
        super.init(frame: .zero)
        clipsToBounds = true
        image.image = NSImage(systemSymbolName: "plus", accessibilityDescription: nil)
        image.contentTintColor = .secondaryLabelColor
        refreshAppearance()
        addSubview(image)
        refreshShortcut()
        shortcutWatch = KeyboardShortcutSettings.shared.$changed.dropFirst().receive(on: RunLoop.main).sink { [weak self] _ in
            self?.refreshShortcut()
        }
        setAccessibilityElement(true)
        setAccessibilityRole(.button)
        setAccessibilityLabel(L10n.text("新建标签页"))
    }

    private func refreshShortcut() {
        toolTip = KeyboardShortcutSettings.shared.help(L10n.text("新建标签页"), .newTab)
        setAccessibilityHelp(toolTip)
    }

    func refreshAppearance() {
        let size = 11 * AppearancePreferences.shared.values.uiScale
        guard abs(size - appliedPointSize) > 0.01 else { return }
        appliedPointSize = size
        image.symbolConfiguration = .init(pointSize: size, weight: .medium)
    }

    @available(*, unavailable)
    required init?(coder: NSCoder) { fatalError("init(coder:) has not been implemented") }

    override func layout() {
        super.layout()
        image.frame = bounds
    }

    private var hoverArea: NSTrackingArea?

    override func updateTrackingAreas() {
        super.updateTrackingAreas()
        if let hoverArea { removeTrackingArea(hoverArea) }
        let area = NSTrackingArea(rect: .zero, options: [.mouseEnteredAndExited, .activeInActiveApp, .inVisibleRect], owner: self)
        hoverArea = area
        addTrackingArea(area)
    }

    override func mouseEntered(with event: NSEvent) { hovering = true }
    override func mouseExited(with event: NSEvent) { hovering = false }
    override func acceptsFirstMouse(for event: NSEvent?) -> Bool { true }
    private func containsPointer(_ event: NSEvent) -> Bool {
        bounds.intersection(visibleRect).contains(convert(event.locationInWindow, from: nil))
    }

    override func mouseDown(with event: NSEvent) {
        trackingPress = containsPointer(event)
        pressed = trackingPress
    }

    override func mouseDragged(with event: NSEvent) {
        guard trackingPress else { return }
        hovering = containsPointer(event)
        pressed = hovering
    }

    override func mouseUp(with event: NSEvent) {
        guard trackingPress else { return }
        trackingPress = false
        pressed = false
        hovering = containsPointer(event)
        if hovering { action?() }
    }
    override func accessibilityPerformPress() -> Bool { action?(); return true }

    override func draw(_ dirtyRect: NSRect) {
        if hovering || pressed {
            let hoverColor = TabPaint.isDark ? NSColor.white : NSColor.black
            hoverColor.withAlphaComponent(pressed ? 0.08 : 0.04).setFill()
            bounds.fill(using: .sourceOver)
        }
        TabPaint.line.setFill()
        NSRect(x: 0, y: 0, width: 1, height: bounds.height).fill()
    }
}

@MainActor enum TabPaint {
    static var line: NSColor { .separatorColor }
    static var isDark: Bool { NSAppearance.currentDrawing().bestMatch(from: [.darkAqua, .aqua]) == .darkAqua }

    static func selected(in rect: NSRect) {
        NSColor.windowBackgroundColor.setFill()
        rect.fill()
    }

    static func unselected(in rect: NSRect, hover: CGFloat, flipped: Bool) {
        NSColor.windowBackgroundColor.setFill()
        rect.fill()
        if isDark {
            NSColor.black.withAlphaComponent(0.24).setFill()
            rect.fill(using: .sourceOver)
            if hover > 0 {
                NSColor.white.withAlphaComponent(hover).setFill()
                rect.fill(using: .sourceOver)
            }
        } else {
            NSColor.black.withAlphaComponent(0.065 + hover).setFill()
            rect.fill(using: .sourceOver)
        }
        let shadow = NSGradient(starting: NSColor.black.withAlphaComponent(isDark ? 0.32 : 0.12), ending: .clear)
        let top = flipped ? NSRect(x: rect.minX, y: rect.minY, width: rect.width, height: 3) : NSRect(x: rect.minX, y: rect.maxY - 3, width: rect.width, height: 3)
        shadow?.draw(in: top, angle: flipped ? 90 : 270)
    }
}
