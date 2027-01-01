import AppKit

extension ToolField {
    static func resource(_ value: String, placeholder: String = "", changed: @escaping (String) -> Void) -> ToolField {
        let input = ToolField(value, placeholder: placeholder, changed: changed)
        input.bezelStyle = .roundedBezel
        input.setContentCompressionResistancePriority(.defaultLow, for: .horizontal)
        return input
    }
}

@MainActor final class PlainTextView: NSTextView {
    var changed: ((String) -> Void)?
    var placeholder = "" { didSet { needsDisplay = true } }
    init() {
        let storage = NSTextStorage()
        let layoutManager = NSLayoutManager()
        storage.addLayoutManager(layoutManager)
        let container = NSTextContainer(size: NSSize(width: 100, height: CGFloat.greatestFiniteMagnitude))
        container.widthTracksTextView = true
        layoutManager.addTextContainer(container)
        super.init(frame: .zero, textContainer: container)
        let font = NSFont.monospacedSystemFont(ofSize: NSFont.systemFontSize, weight: .regular)
        self.font = font
        textColor = .labelColor
        typingAttributes = [.font: font, .foregroundColor: NSColor.labelColor]
        drawsBackground = false
        isRichText = false
        importsGraphics = false
        allowsUndo = true
        isAutomaticQuoteSubstitutionEnabled = false
        isAutomaticDashSubstitutionEnabled = false
        isAutomaticTextReplacementEnabled = false
        isAutomaticSpellingCorrectionEnabled = false
        isAutomaticLinkDetectionEnabled = false
        isAutomaticDataDetectionEnabled = false
        smartInsertDeleteEnabled = false
        textContainerInset = NSSize(width: 4, height: 6)
        isVerticallyResizable = true
        isHorizontallyResizable = false
        minSize = .zero
        maxSize = NSSize(width: CGFloat.greatestFiniteMagnitude, height: CGFloat.greatestFiniteMagnitude)
        autoresizingMask = [.width]
    }
    override init(frame frameRect: NSRect, textContainer container: NSTextContainer?) { super.init(frame: frameRect, textContainer: container) }
    required init?(coder: NSCoder) { fatalError("init(coder:) is unavailable") }

    func fill(_ height: CGFloat) {
        guard minSize.height != height else { return }
        let previous = minSize.height
        minSize = NSSize(width: 0, height: height)
        if frame.height < height || frame.height == previous {
            setFrameSize(NSSize(width: frame.width, height: height))
        }
    }

    override func draw(_ dirtyRect: NSRect) {
        super.draw(dirtyRect)
        guard string.isEmpty, !placeholder.isEmpty, let textContainer else { return }
        let origin = textContainerOrigin
        let padding = textContainer.lineFragmentPadding
        let rect = NSRect(x: origin.x + padding, y: origin.y, width: bounds.width - origin.x * 2 - padding * 2, height: bounds.height - origin.y)
        NSAttributedString(string: placeholder, attributes: [.font: font ?? .systemFont(ofSize: NSFont.systemFontSize), .foregroundColor: NSColor.placeholderTextColor]).draw(in: rect)
    }
    override func didChangeText() {
        super.didChangeText()
        needsDisplay = true
        if !hasMarkedText() { changed?(string) }
    }
}

@MainActor final class ResourceTextEditor: NSScrollView {
    let text = PlainTextView()

    init(_ value: String, editable: Bool, changed: ((String) -> Void)? = nil) {
        super.init(frame: .zero)
        borderType = editable ? .bezelBorder : .noBorder
        drawsBackground = true
        backgroundColor = .textBackgroundColor
        hasVerticalScroller = true
        // With always-visible system scrollers, keep the wrapping width stable across edits.
        autohidesScrollers = !editable
        documentView = text
        text.string = value
        text.isEditable = editable
        text.changed = changed
    }

    @available(*, unavailable)
    required init?(coder: NSCoder) { fatalError("init(coder:) has not been implemented") }

    override func tile() {
        super.tile()
        text.fill(contentSize.height)
    }
}
