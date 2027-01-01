import AppKit

extension NSImageView {
    /// For manually laid out, flipped rows. Align the image's native alignment
    /// rect to the first line, keeping any overhang outside the text body.
    func placeBeforeTitle(_ title: NSTextField, spacing: CGFloat) {
        guard let image, let font = title.font else { return }
        let text = title.alignmentRect(forFrame: title.frame)
        let baseline = text.minY + title.firstBaselineOffsetFromTop
        let size = image.alignmentRect.size
        let rect = NSRect(x: text.minX - spacing - size.width, y: baseline - (font.capHeight + size.height) / 2,
                          width: size.width, height: size.height)
        var aligned = frame(forAlignmentRect: rect)
        aligned.origin.y.round()
        frame = aligned
    }
}

@MainActor final class WorkspaceActionButton: NSButton {
    var perform: (() -> Void)?
    private var isDisclosure = false

    init(symbol: String, label: String) {
        super.init(frame: .zero)
        bezelStyle = .accessoryBarAction
        isBordered = false
        imagePosition = .imageOnly
        imageScaling = .scaleProportionallyDown
        target = self
        action = #selector(invoke)
        setSymbol(symbol, label: label)
        setContentHuggingPriority(.required, for: .horizontal)
        widthAnchor.constraint(greaterThanOrEqualToConstant: 20).isActive = true
        heightAnchor.constraint(greaterThanOrEqualToConstant: 20).isActive = true
    }

    @available(*, unavailable)
    required init?(coder: NSCoder) { fatalError("init(coder:) has not been implemented") }

    private var currentSymbol: String?
    private var currentLabel: String?

    func setSymbol(_ symbol: String, label: String) {
        guard symbol != currentSymbol || label != currentLabel else { return }
        currentSymbol = symbol
        currentLabel = label
        // Match the visible strokes in the same button slot, including after reuse.
        let size: CGFloat = switch symbol {
        case "envelope.open": 11
        case "archivebox": 13
        default: 12
        }
        let symbolImage = NSImage(systemSymbolName: symbol, accessibilityDescription: label)?
            .withSymbolConfiguration(.init(pointSize: size, weight: .medium))
        if let feedbackSlot { feedbackSlot.setIdleImage(symbolImage) }
        else { image = symbolImage }
        toolTip = label
        setAccessibilityLabel(label)
    }

    /// Replaces the symbol with a spinner while the action this button started is still running.
    var isWorking = false {
        didSet { workingSlot.setWorking(isWorking, in: self) }
    }
    private let workingSlot = WorkingSpinnerSlot()
    var spinner: NSProgressIndicator? { workingSlot.spinner }

    private var feedbackSlot: ActionFeedbackSlot?
    private var available = true

    override var isEnabled: Bool {
        get { super.isEnabled }
        set {
            available = newValue
            super.isEnabled = available && feedbackSlot?.isWorking != true
        }
    }

    private func actionFeedbackSlot() -> ActionFeedbackSlot {
        if let feedbackSlot { return feedbackSlot }
        let slot = ActionFeedbackSlot(button: self)
        feedbackSlot = slot
        return slot
    }

    func showFeedback(_ phase: ReloadFeedback.Phase) {
        actionFeedbackSlot().show(phase)
        isEnabled = available
    }

    func observeFeedback(_ feedback: ReloadFeedback) {
        actionFeedbackSlot().observe(feedback) { [weak self] in self?.showFeedback($0) }
    }

    func setDisclosureGlyph(expanded: Bool, label: String) {
        isDisclosure = true
        currentSymbol = nil
        currentLabel = nil
        focusRingType = .none
        image = DisclosureGlyph.image(expanded: expanded)
        toolTip = label
        setAccessibilityLabel(label)
        setAccessibilityExpanded(expanded)
    }

    override var acceptsFirstResponder: Bool {
        isDisclosure ? isEnabled && !isHiddenOrHasHiddenAncestor : super.acceptsFirstResponder
    }

    override func becomeFirstResponder() -> Bool {
        if isDisclosure { needsDisplay = true }
        return super.becomeFirstResponder()
    }

    override func resignFirstResponder() -> Bool {
        if isDisclosure { needsDisplay = true }
        return super.resignFirstResponder()
    }

    override func draw(_ dirtyRect: NSRect) {
        super.draw(dirtyRect)
        guard isDisclosure, isEnabled, window?.firstResponder === self else { return }
        let ring = NSBezierPath(roundedRect: bounds.insetBy(dx: 1.5, dy: 1.5), xRadius: 4, yRadius: 4)
        ring.lineWidth = 2
        NSColor.keyboardFocusIndicatorColor.setStroke()
        ring.stroke()
    }

    @objc private func invoke() { if isEnabled { perform?() } }
}

@MainActor final class WorkspaceMenuItem: NSMenuItem {
    private let perform: () -> Void

    init(_ title: String, enabled: Bool, help: String?, perform: @escaping () -> Void) {
        self.perform = perform
        super.init(title: title, action: nil, keyEquivalent: "")
        target = self
        action = #selector(invoke)
        isEnabled = enabled
        toolTip = help
        setAccessibilityHelp(help)
    }

    @available(*, unavailable)
    required init(coder: NSCoder) { fatalError("init(coder:) has not been implemented") }

    @objc private func invoke() { if isEnabled { perform() } }
}

extension NSMenu {
    @MainActor static func workspace(_ title: String = "") -> NSMenu {
        let menu = NSMenu(title: title)
        menu.autoenablesItems = false
        menu.allowsContextMenuPlugIns = false
        return menu
    }

    @MainActor @discardableResult func command(_ title: String, enabled: Bool = true, help: String? = nil,
                                               _ perform: @escaping () -> Void) -> NSMenuItem {
        let item = WorkspaceMenuItem(title, enabled: enabled, help: help, perform: perform)
        addItem(item)
        return item
    }

    @MainActor @discardableResult func group(_ title: String, _ build: (NSMenu) -> Void) -> NSMenu {
        let submenu = NSMenu.workspace(title)
        build(submenu)
        let item = NSMenuItem(title: title, action: nil, keyEquivalent: "")
        item.submenu = submenu
        addItem(item)
        return submenu
    }

    @MainActor func divider() { addItem(.separator()) }
}

extension NSView {
    @MainActor func fill(with child: NSView) {
        child.frame = bounds
        child.autoresizingMask = [.width, .height]
        addSubview(child)
    }
}
