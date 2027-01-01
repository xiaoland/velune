import AppKit

/// Dragging a tool (its header title or toolbar button) onto an edge of the window runs the same
/// `choose(_:for:)` action as the "位置" menus. The drop overlay exists only while a drag is live
/// and draws above the layout, so it never moves anything; releasing elsewhere or pressing Esc changes nothing.
@MainActor enum ToolDrag {
    static let type = NSPasteboard.PasteboardType("app.velune.tool-window")
    private static let threshold: CGFloat = 4
    private static var live: ToolDragSource?

    /// Returns true when the press became a drag. Call from a mouse-dragged handler with the original press.
    static func beginIfMoved(kind: ToolWindowKind, model: ConversationWindowModel?, view: NSView,
                             pressed: NSEvent, current: NSEvent) -> Bool {
        guard live == nil, let model, let host = model.window?.contentView else { return false }
        let a = pressed.locationInWindow, b = current.locationInWindow
        guard hypot(b.x - a.x, b.y - a.y) >= threshold else { return false }
        let sides = ToolChoice.all(for: kind).compactMap { entry -> DockSide? in
            if case .place(.docked(let side)) = entry.choice { return side }
            return nil
        }
        let overlay = ToolDropOverlay(sides: sides) { [weak model] side in
            model?.choose(.place(.docked(side)), for: kind)
        }
        overlay.frame = host.bounds
        overlay.autoresizingMask = [.width, .height]
        host.addSubview(overlay)
        let source = ToolDragSource(overlay: overlay)
        live = source
        let item = NSDraggingItem(pasteboardWriter: { () -> NSPasteboardItem in
            let board = NSPasteboardItem()
            board.setString(kind.rawValue, forType: type)
            return board
        }())
        let local = view.convert(b, from: nil)
        item.setDraggingFrame(NSRect(x: local.x - 40, y: local.y - 10, width: 80, height: 20), contents: label(kind.title))
        let session = view.beginDraggingSession(with: [item], event: current, source: source)
        session.animatesToStartingPositionsOnCancelOrFail = false
        return true
    }

    fileprivate static func finish() { live?.overlay?.removeFromSuperview(); live = nil }

    private static func label(_ text: String) -> NSImage {
        let attributes: [NSAttributedString.Key: Any] = [.font: NSFont.systemFont(ofSize: 12, weight: .semibold), .foregroundColor: NSColor.labelColor]
        let size = (text as NSString).size(withAttributes: attributes)
        let image = NSImage(size: NSSize(width: size.width + 16, height: size.height + 8))
        image.lockFocus()
        NSColor.controlBackgroundColor.setFill()
        NSBezierPath(roundedRect: NSRect(origin: .zero, size: image.size), xRadius: 6, yRadius: 6).fill()
        (text as NSString).draw(at: NSPoint(x: 8, y: 4), withAttributes: attributes)
        image.unlockFocus()
        return image
    }
}

@MainActor private final class ToolDragSource: NSObject, NSDraggingSource {
    weak var overlay: ToolDropOverlay?
    init(overlay: ToolDropOverlay) { self.overlay = overlay }

    func draggingSession(_ session: NSDraggingSession, sourceOperationMaskFor context: NSDraggingContext) -> NSDragOperation {
        context == .withinApplication ? .move : []
    }

    func draggingSession(_ session: NSDraggingSession, endedAt screenPoint: NSPoint, operation: NSDragOperation) {
        ToolDrag.finish()
    }
}

@MainActor final class ToolDropOverlay: NSView {
    private let sides: [DockSide]
    private let drop: (DockSide) -> Void
    private(set) var zone: DockSide? { didSet { if zone != oldValue { needsDisplay = true } } }

    init(sides: [DockSide], drop: @escaping (DockSide) -> Void) {
        self.sides = sides
        self.drop = drop
        super.init(frame: .zero)
        identifier = .init("tool-drop-overlay")
        registerForDraggedTypes([ToolDrag.type])
    }

    @available(*, unavailable)
    required init?(coder: NSCoder) { fatalError("init(coder:) has not been implemented") }

    /// The edge the pointer is nearest to, if it is within a quarter of the window of that edge.
    static func side(at point: NSPoint, in bounds: NSRect, among sides: [DockSide]) -> DockSide? {
        let width = max(bounds.width, 1), height = max(bounds.height, 1)
        let distances: [(DockSide, CGFloat)] = sides.map { side in
            switch side {
            case .left: (side, (point.x - bounds.minX) / width)
            case .right: (side, (bounds.maxX - point.x) / width)
            case .bottom: (side, (point.y - bounds.minY) / height)
            }
        }
        guard let nearest = distances.min(by: { $0.1 < $1.1 }), nearest.1 < 0.25 else { return nil }
        return nearest.0
    }

    private func update(_ sender: NSDraggingInfo) -> NSDragOperation {
        zone = Self.side(at: convert(sender.draggingLocation, from: nil), in: bounds, among: sides)
        return zone == nil ? [] : .move
    }

    override func draggingEntered(_ sender: NSDraggingInfo) -> NSDragOperation { update(sender) }
    override func draggingUpdated(_ sender: NSDraggingInfo) -> NSDragOperation { update(sender) }
    override func draggingExited(_ sender: NSDraggingInfo?) { zone = nil }

    override func performDragOperation(_ sender: NSDraggingInfo) -> Bool {
        guard let side = Self.side(at: convert(sender.draggingLocation, from: nil), in: bounds, among: sides) else { return false }
        zone = nil
        DispatchQueue.main.async { [drop] in drop(side) }
        return true
    }

    override func draw(_ dirtyRect: NSRect) {
        guard let zone else { return }
        let width = bounds.width * 0.25, height = bounds.height * 0.25
        let edge = switch zone {
        case .left: NSRect(x: bounds.minX, y: bounds.minY, width: width, height: bounds.height)
        case .right: NSRect(x: bounds.maxX - width, y: bounds.minY, width: width, height: bounds.height)
        case .bottom: NSRect(x: bounds.minX, y: bounds.minY, width: bounds.width, height: height)
        }
        let rect = edge.insetBy(dx: 4, dy: 4)
        NSColor.controlAccentColor.withAlphaComponent(0.16).setFill()
        NSColor.controlAccentColor.withAlphaComponent(0.7).setStroke()
        let path = NSBezierPath(roundedRect: rect, xRadius: 8, yRadius: 8)
        path.fill()
        path.lineWidth = 2
        path.stroke()
    }
}
