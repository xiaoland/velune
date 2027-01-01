import AppKit

@MainActor final class TranscriptTextView: NSTextView {
    var passesClicks = false

    init() {
        let storage = NSTextStorage()
        let layoutManager = NSLayoutManager()
        storage.addLayoutManager(layoutManager)
        let container = NSTextContainer(size: NSSize(width: 100, height: CGFloat.greatestFiniteMagnitude))
        container.lineFragmentPadding = 0
        container.widthTracksTextView = false
        container.heightTracksTextView = false
        layoutManager.addTextContainer(container)
        super.init(frame: .zero, textContainer: container)
        isEditable = false
        isSelectable = true
        drawsBackground = false
        textContainerInset = .zero
        isVerticallyResizable = false
        isHorizontallyResizable = false
        isAutomaticLinkDetectionEnabled = false
        usesFindBar = false
        wantsLayer = true
    }
    override init(frame frameRect: NSRect, textContainer container: NSTextContainer?) { super.init(frame: frameRect, textContainer: container) }
    required init?(coder: NSCoder) { fatalError("init(coder:) is unavailable") }

    private var shown: NSAttributedString?

    func show(_ text: NSAttributedString, frame: NSRect) {
        isHidden = false
        if self.frame != frame {
            self.frame = frame
            textContainer?.size = NSSize(width: frame.width, height: CGFloat.greatestFiniteMagnitude)
        }
        guard shown !== text else { return }
        shown = text
        setSelectedRange(NSRange(location: 0, length: 0))
        textStorage?.setAttributedString(text)
    }

    func highlight(_ query: String) {
        let whole = NSRange(location: 0, length: (string as NSString).length)
        layoutManager?.removeTemporaryAttribute(.backgroundColor, forCharacterRange: whole)
        for range in TranscriptSearch.ranges(in: string, query: query) {
            layoutManager?.addTemporaryAttribute(.backgroundColor, value: NSColor.findHighlightColor, forCharacterRange: range)
        }
    }

    func clear() {
        guard shown != nil else { return }
        shown = nil
        textStorage?.setAttributedString(NSAttributedString())
    }

    override func hitTest(_ point: NSPoint) -> NSView? { passesClicks ? nil : super.hitTest(point) }
}

@MainActor final class TranscriptBubbleView: NSView {
    override func draw(_ dirtyRect: NSRect) {
        NSColor.quaternaryLabelColor.setFill()
        NSBezierPath(roundedRect: bounds, xRadius: 12, yRadius: 12).fill()
    }
}

@MainActor final class TranscriptDisclosureView: NSView {
    private let triangle = DisclosureGlyph()
    private let label = FullRowButton(frame: .zero)
    private let text = NSTextField(labelWithString: "")
    private let spinner = NSProgressIndicator()
    private let stillIndicator = NSImageView()
    private let icon = NSImageView()
    private let shimmer = ShimmerBand()
    private var live = false
    var contentWidth: CGFloat { DisclosureGlyph.indent + ceil(text.fittingSize.width) }
    private var action: (() -> Void)?
    private var standaloneAction = false
    override var isFlipped: Bool { true }

    override init(frame: NSRect) {
        super.init(frame: frame)
        label.target = self
        label.action = #selector(clicked)
        text.lineBreakMode = .byTruncatingTail
        text.setAccessibilityElement(false)
        text.wantsLayer = true
        spinner.style = .spinning
        spinner.controlSize = .small
        spinner.isDisplayedWhenStopped = false
        label.addSubview(triangle)
        spinner.setAccessibilityElement(false)
        stillIndicator.setAccessibilityElement(false)
        stillIndicator.image = NSImage(systemSymbolName: "circle.dotted", accessibilityDescription: nil)?
            .withSymbolConfiguration(.init(pointSize: 11, weight: .regular))
        stillIndicator.contentTintColor = .secondaryLabelColor
        label.addSubview(spinner)
        label.addSubview(stillIndicator)
        label.addSubview(text)
        label.addSubview(icon)
        addSubview(label)
    }
    required init?(coder: NSCoder) { fatalError("init(coder:) is unavailable") }

    func configure(title: NSAttributedString, symbol: String?, expanded: Bool?, animate: Bool,
                   standaloneAction: Bool = false, live: Bool = false, action: @escaping () -> Void) {
        self.standaloneAction = standaloneAction
        self.live = live
        // In progress: the leading icon becomes a loading indicator and the title shimmers.
        let animateWork = live && !ShimmerBand.reduceMotion
        if animateWork { spinner.startAnimation(nil) } else { spinner.stopAnimation(nil) }
        spinner.isHidden = !animateWork
        stillIndicator.isHidden = !live || animateWork
        self.action = expanded != nil || standaloneAction ? action : nil
        triangle.isHidden = expanded == nil || live
        if let expanded { triangle.setExpanded(expanded, animated: animate) }
        label.setAccessibilityExpanded(expanded == true)
        label.setAccessibilityLabel(title.string)
        label.setAccessibilityValue(live ? L10n.text("进行中") : nil)
        label.setAccessibilityRole(self.action == nil ? .staticText : .button)
        label.drawsRowState = self.action != nil
        label.isEnabled = self.action != nil
        label.toolTip = title.string
        label.attributedTitle = title
        text.attributedStringValue = title
        icon.image = live ? nil : symbol.flatMap {
            NSImage(systemSymbolName: $0, accessibilityDescription: nil)?.withSymbolConfiguration(.init(pointSize: 11, weight: .regular))
        }
        icon.isHidden = icon.image == nil
        icon.contentTintColor = .secondaryLabelColor
        needsLayout = true
    }

    func highlight(_ query: String) {
        let title = NSMutableAttributedString(attributedString: label.attributedTitle)
        title.removeAttribute(.backgroundColor, range: NSRange(location: 0, length: title.length))
        for range in TranscriptSearch.ranges(in: title.string, query: query) {
            title.addAttribute(.backgroundColor, value: NSColor.findHighlightColor, range: range)
        }
        label.attributedTitle = title
        text.attributedStringValue = title
    }

    override func layout() {
        super.layout()
        label.frame = bounds
        let size = DisclosureGlyph.slot
        triangle.frame = NSRect(x: 0, y: (bounds.height - size) / 2, width: size, height: size)
        let spinnerSide = min(size, bounds.height)
        spinner.frame = NSRect(x: (size - spinnerSide) / 2, y: (bounds.height - spinnerSide) / 2,
                               width: spinnerSide, height: spinnerSide)
        stillIndicator.frame = triangle.frame
        let leading = standaloneAction ? 0 : DisclosureGlyph.indent
        let statusWidth = icon.isHidden ? 0 : DisclosureGlyph.indent
        let statusAfterTitle = !icon.isHidden && action != nil && !standaloneAction
        let textLeading = leading + (statusAfterTitle ? 0 : statusWidth)
        let textWidth = max(0, bounds.width - leading - statusWidth)
        let height = min(bounds.height, ceil(text.fittingSize.height))
        let statusX = statusAfterTitle
            ? textLeading + min(textWidth, ceil(text.fittingSize.width)) + DisclosureGlyph.gap
            : leading
        icon.frame = NSRect(x: statusX, y: (bounds.height - size) / 2, width: size, height: size)
        text.frame = NSRect(x: textLeading, y: (bounds.height - height) / 2,
                            width: textWidth, height: height)
        shimmer.update(on: text.layer, width: text.frame.width, height: text.frame.height, active: live && !ShimmerBand.reduceMotion)
    }

    @objc private func clicked(_ sender: NSButton) {
        action?()
    }
}
