import AppKit
import QuartzCore

/// The same fixed glyph slot is used by settings, tables and transcript rows.
@MainActor final class DisclosureGlyph: NSImageView {
    nonisolated static let slot: CGFloat = 16
    nonisolated static let gap: CGFloat = 6
    nonisolated static var indent: CGFloat { slot + gap }
    private static let collapsed = picture(expanded: false)
    private static let expanded = picture(expanded: true)
    private var state: Bool?

    init() {
        super.init(frame: .zero)
        imageScaling = .scaleNone
        contentTintColor = .secondaryLabelColor
        setAccessibilityElement(false)
    }

    @available(*, unavailable)
    required init?(coder: NSCoder) { fatalError("init(coder:) is unavailable") }

    static func image(expanded: Bool) -> NSImage { expanded ? self.expanded : collapsed }

    private static func picture(expanded: Bool) -> NSImage {
        let result = NSImage(size: NSSize(width: slot, height: slot), flipped: false) { _ in
            let shape = NSBezierPath()
            shape.move(to: expanded ? NSPoint(x: 4.5, y: 9.75) : NSPoint(x: 6.25, y: 11.5))
            shape.line(to: expanded ? NSPoint(x: 8, y: 6.25) : NSPoint(x: 9.75, y: 8))
            shape.line(to: expanded ? NSPoint(x: 11.5, y: 9.75) : NSPoint(x: 6.25, y: 4.5))
            shape.lineWidth = 1.5
            shape.lineCapStyle = .round
            shape.lineJoinStyle = .round
            NSColor.black.setStroke()
            shape.stroke()
            return true
        }
        result.isTemplate = true
        return result
    }

    func setExpanded(_ expanded: Bool, animated: Bool = false) {
        guard state != expanded else { return }
        let changed = state != nil
        state = expanded
        image = Self.image(expanded: expanded)
        guard changed, animated, window?.isVisible == true, !NSWorkspace.shared.accessibilityDisplayShouldReduceMotion else { return }
        wantsLayer = true
        guard let layer else { return }
        let angle = expanded ? CGFloat.pi / 2 : -CGFloat.pi / 2
        let rotation = CAKeyframeAnimation(keyPath: "transform")
        rotation.values = Self.turn(from: isFlipped ? -angle : angle, bounds: layer.bounds, anchor: layer.anchorPoint)
            .map(NSValue.init(caTransform3D:))
        rotation.duration = 0.15
        rotation.timingFunction = CAMediaTimingFunction(name: .easeInEaseOut)
        layer.add(rotation, forKey: "disclosure")
    }

    /// AppKit keeps a view layer's anchor at its corner, so each step turns about the glyph's center instead.
    static func turn(from angle: CGFloat, bounds: CGRect, anchor: CGPoint) -> [CATransform3D] {
        let x = bounds.width * (0.5 - anchor.x), y = bounds.height * (0.5 - anchor.y)
        let steps = 12
        return (0...steps).map { step in
            let remaining = angle * (1 - CGFloat(step) / CGFloat(steps))
            let turned = CATransform3DRotate(CATransform3DMakeTranslation(x, y, 0), remaining, 0, 0, 1)
            return CATransform3DTranslate(turned, -x, -y, 0)
        }
    }
}

/// A native button with row-sized hit testing and one keyboard focus target.
@MainActor class FullRowButton: NSButton {
    private var hovering = false { didSet { needsDisplay = true } }
    weak var card: NSView?
    private var tracking: NSTrackingArea?
    var drawsRowState = true

    override init(frame: NSRect) {
        super.init(frame: frame)
        isBordered = false
        focusRingType = .none
    }

    @available(*, unavailable)
    required init?(coder: NSCoder) { fatalError("init(coder:) is unavailable") }

    override var acceptsFirstResponder: Bool { isEnabled }
    override func becomeFirstResponder() -> Bool {
        needsDisplay = true
        return super.becomeFirstResponder()
    }

    override func resignFirstResponder() -> Bool {
        needsDisplay = true
        return super.resignFirstResponder()
    }

    override func hitTest(_ point: NSPoint) -> NSView? { super.hitTest(point) == nil ? nil : self }

    override func updateTrackingAreas() {
        super.updateTrackingAreas()
        if let tracking { removeTrackingArea(tracking) }
        let area = NSTrackingArea(rect: .zero, options: [.mouseEnteredAndExited, .activeInKeyWindow, .inVisibleRect], owner: self)
        tracking = area
        addTrackingArea(area)
    }

    override func mouseEntered(with event: NSEvent) { hovering = true }
    override func mouseExited(with event: NSEvent) { hovering = false }

    override func draw(_ dirtyRect: NSRect) {
        guard drawsRowState, isEnabled else { return }
        if hovering || isHighlighted {
            NSGraphicsContext.saveGraphicsState()
            if let card {
                let rect = convert(card.bounds, from: card).insetBy(dx: 0.5, dy: 0.5)
                NSBezierPath(roundedRect: rect, xRadius: 9, yRadius: 9).addClip()
            }
            let enhanced = SettingsControls.enhancedContrast(effectiveAppearance)
            let opacity: CGFloat = isHighlighted ? (enhanced ? 0.24 : 0.14) : (enhanced ? 0.14 : 0.075)
            NSColor.labelColor.withAlphaComponent(opacity).setFill()
            bounds.fill()
            NSGraphicsContext.restoreGraphicsState()
        }
        if window?.firstResponder === self {
            let ring = NSBezierPath(roundedRect: bounds.insetBy(dx: 2, dy: 2), xRadius: 5, yRadius: 5)
            ring.lineWidth = 2
            NSColor.keyboardFocusIndicatorColor.setStroke()
            ring.stroke()
        }
    }

    #if VELUNE_DEV_CHECKS
    func setHoveredForCheck(_ value: Bool) { hovering = value }
    #endif
}

@MainActor final class DisclosureRow: SettingsLink {
    private let glyph: DisclosureGlyph
    private let label: NSTextField

    init(_ title: String, summary: NSTextField? = nil, lineBreakMode: NSLineBreakMode = .byTruncatingTail,
         horizontalInset: CGFloat = 0, action: @escaping () -> Void) {
        let glyph = DisclosureGlyph()
        let label = SettingsControls.label(title)
        label.lineBreakMode = lineBreakMode
        label.maximumNumberOfLines = 1
        self.glyph = glyph
        self.label = label
        let row = ListValueRow(label, value: summary, spacing: DisclosureGlyph.gap)
        row.insertArrangedSubview(glyph, at: 0)
        row.edgeInsets = NSEdgeInsets(top: 0, left: horizontalInset, bottom: 0, right: horizontalInset)
        glyph.widthAnchor.constraint(equalToConstant: DisclosureGlyph.slot).isActive = true
        glyph.heightAnchor.constraint(equalToConstant: DisclosureGlyph.slot).isActive = true
        row.heightAnchor.constraint(greaterThanOrEqualToConstant: SettingsLink.lineHeight).isActive = true
        if summary != nil { label.setContentCompressionResistancePriority(.defaultHigh, for: .horizontal) }
        super.init(title, note: summary?.stringValue ?? "", row: row, action: action)
    }

    @available(*, unavailable)
    required init?(coder: NSCoder) { fatalError("init(coder:) is unavailable") }

    func setTitle(_ title: String) {
        self.title = title
        label.stringValue = title
        setAccessibilityLabel(title)
    }

    func setExpanded(_ expanded: Bool, animated: Bool = false) {
        glyph.setExpanded(expanded, animated: animated)
        setAccessibilityExpanded(expanded)
    }

    /// A table may recreate the header when it inserts or removes its child rows.
    func restoreTransition(from previous: Bool, expanded: Bool, focused: Bool) {
        DispatchQueue.main.async { [weak self] in
            guard let self, let window = self.window else { return }
            if window.isVisible {
                glyph.setExpanded(previous)
                glyph.setExpanded(expanded, animated: true)
            }
            let responder = window.firstResponder
            if focused && (responder == nil || responder === window || responder is NSTableView) {
                window.makeFirstResponder(self)
            }
        }
    }
}
