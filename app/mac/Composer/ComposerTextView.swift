import AppKit
import VeluneTranscriptRendering

@MainActor final class ComposerTextView: NSTextView {
    private static var font: NSFont { TranscriptTypography.current.body }
    private static var lineHeight: CGFloat { ceil(NSLayoutManager().defaultLineHeight(for: font)) }
    private static var paragraph: NSParagraphStyle {
        let style = NSMutableParagraphStyle()
        style.minimumLineHeight = lineHeight; style.maximumLineHeight = lineHeight
        return style
    }
    private static var typography: [NSAttributedString.Key: Any] { [.font: font, .foregroundColor: NSColor.labelColor, .paragraphStyle: paragraph] }
    static var minimumHeight: CGFloat { lineHeight + 2 * insets.height }
    static let maximumHeight: CGFloat = 240
    private static var insets: NSSize {
        let scale = AppearancePreferences.rendering.read().zoomScale
        return NSSize(width: 3 * scale, height: 5 * scale)
    }
    weak var coordinator: ComposerEditorController?
    var canGrow = false
    var placeholder = "" { didSet { needsDisplay = true } }

    override func viewDidMoveToWindow() {
        super.viewDidMoveToWindow()
        coordinator?.movedToWindow()
    }

    init() {
        let storage = NSTextStorage()
        let layoutManager = NSLayoutManager()
        storage.addLayoutManager(layoutManager)
        let container = NSTextContainer(size: NSSize(width: 100, height: CGFloat.greatestFiniteMagnitude))
        container.widthTracksTextView = true
        layoutManager.addTextContainer(container)
        super.init(frame: .zero, textContainer: container)
        NotificationCenter.default.addObserver(self, selector: #selector(appearanceChanged), name: .veluneAppearanceChanged, object: nil)
        font = Self.font
        textColor = .labelColor
        defaultParagraphStyle = Self.paragraph
        typingAttributes = Self.typography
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
        textContainerInset = Self.insets
        isVerticallyResizable = true
        isHorizontallyResizable = false
        minSize = .zero
        maxSize = NSSize(width: CGFloat.greatestFiniteMagnitude, height: CGFloat.greatestFiniteMagnitude)
        autoresizingMask = [.width]
        setAccessibilityLabel(L10n.text("消息内容"))
    }
    override init(frame frameRect: NSRect, textContainer container: NSTextContainer?) { super.init(frame: frameRect, textContainer: container) }
    required init?(coder: NSCoder) { fatalError("init(coder:) is unavailable") }

    func replace(_ value: String) {
        guard string != value else { return }
        string = value
        setSelectedRange(NSRange(location: (value as NSString).length, length: 0))
        needsDisplay = true
        fitHeight()
    }

    func fitHeight() {
        guard let layoutManager, let textContainer else { return }
        layoutManager.ensureLayout(for: textContainer)
        let content = layoutManager.usedRect(for: textContainer).height + 2 * textContainerInset.height
        coordinator?.heightChanged(min(max(ceil(content), Self.minimumHeight), Self.maximumHeight))
    }
    @objc private func appearanceChanged() {
        guard !hasMarkedText() else { return }
        let undo = undoManager
        undo?.disableUndoRegistration()
        font = Self.font; defaultParagraphStyle = Self.paragraph; typingAttributes = Self.typography
        textContainerInset = Self.insets
        textStorage?.addAttributes(Self.typography, range: NSRange(location: 0, length: (string as NSString).length))
        undo?.enableUndoRegistration()
        fitHeight()
    }

    override func setFrameSize(_ newSize: NSSize) {
        let widthChanged = newSize.width != frame.width
        super.setFrameSize(newSize)
        // 改宽可能来自外框本轮布局，等它结束后再按最终宽度测量。输入时直接测量。
        if widthChanged {
            DispatchQueue.main.async { [weak self] in self?.fitHeight() }
        }
    }

    override func scrollToVisible(_ rect: NSRect) -> Bool {
        // AppKit 在通知正文变化前就会按旧框高滚到插入点。能容纳新行时交给外框长高。
        if canGrow, frame.height <= Self.maximumHeight { return false }
        return super.scrollToVisible(rect)
    }

    override var readablePasteboardTypes: [NSPasteboard.PasteboardType] { [.fileURL, .png, .tiff] + super.readablePasteboardTypes }
    override var acceptableDragTypes: [NSPasteboard.PasteboardType] { super.acceptableDragTypes + [.fileURL] }
    var acceptsFileDrops: Bool {
        guard isEditable, let coordinator else { return false }
        return coordinator.allowsFileDrops?() ?? coordinator.model.allowsAttachments
    }

    override func draggingEntered(_ sender: NSDraggingInfo) -> NSDragOperation {
        guard isEditable else { return [] }
        guard sender.draggingPasteboard.types?.contains(.fileURL) == true else { return super.draggingEntered(sender) }
        return acceptsFileDrops ? .copy : []
    }
    override func draggingUpdated(_ sender: NSDraggingInfo) -> NSDragOperation {
        guard isEditable else { return [] }
        guard sender.draggingPasteboard.types?.contains(.fileURL) == true else { return super.draggingUpdated(sender) }
        return acceptsFileDrops ? .copy : []
    }
    override func performDragOperation(_ sender: NSDraggingInfo) -> Bool {
        guard isEditable else { return false }
        guard sender.draggingPasteboard.types?.contains(.fileURL) == true else { return super.performDragOperation(sender) }
        guard acceptsFileDrops, let coordinator else { return false }
        coordinator.bindTarget()
        return coordinator.model.addAttachments(Self.fileURLs(sender.draggingPasteboard))
    }
    override func menu(for event: NSEvent) -> NSMenu? {
        let menu = super.menu(for: event)
        if let menu, let places = coordinator?.placeMenu() {
            menu.addItem(.separator())
            menu.addItem(places)
        }
        return menu
    }

    override func readSelection(from board: NSPasteboard, type: NSPasteboard.PasteboardType) -> Bool {
        guard isEditable else { return false }
        if pasteAttachments(from: board) { return true }
        return super.readSelection(from: board, type: type)
    }

    func pasteAttachments(from board: NSPasteboard) -> Bool {
        coordinator?.bindTarget()
        guard let model = coordinator?.model, model.store != nil, model.allowsAttachments else { return false }
        let urls = Self.fileURLs(board)
        if !urls.isEmpty { model.addAttachments(urls); return true }
        if let data = Self.pngData(board) {
            model.attachPastedImage(data); return true
        }
        return false
    }
    static func fileURLs(_ board: NSPasteboard) -> [URL] {
        (board.readObjects(forClasses: [NSURL.self], options: [.urlReadingFileURLsOnly: true]) as? [URL]) ?? []
    }
    private static func pngData(_ board: NSPasteboard) -> Data? {
        if let png = board.data(forType: .png) { return png }
        guard let tiff = board.data(forType: .tiff) else { return nil }
        return NSBitmapImageRep(data: tiff)?.representation(using: .png, properties: [:])
    }

    override func keyDown(with event: NSEvent) {
        guard isEditable, !hasMarkedText(), let coordinator else { return super.keyDown(with: event) }
        coordinator.bindTarget()
        if coordinator.model.completionKey(event) { return }
        let modifiers = event.modifierFlags.intersection([.command, .shift, .option, .control])
        switch event.keyCode {
        case 36, 76:
            switch (coordinator.sendMode ?? KeyboardShortcutSettings.shared.sendMode, modifiers) {
            case (.returnSends, []), (.commandReturnSends, .command): return coordinator.submit()
            case (.returnSends, .command), (_, [.command, .option]): return coordinator.steer()
            default: break
            }
        case 126 where modifiers == .option:
            if coordinator.model.takeLastQueued() { return }
        default: break
        }
        super.keyDown(with: event)
    }

    override func becomeFirstResponder() -> Bool {
        let accepted = super.becomeFirstResponder()
        if accepted { coordinator?.model.attach(self); coordinator?.bindTarget(); coordinator?.focused() }
        if accepted { enclosingScrollView?.needsDisplay = true }
        return accepted
    }
    override func resignFirstResponder() -> Bool {
        let accepted = super.resignFirstResponder()
        if accepted {
            enclosingScrollView?.needsDisplay = true
            if coordinator?.model.textView === self { coordinator?.model.setCompletion(nil) }
        }
        return accepted
    }

    override func draw(_ dirtyRect: NSRect) {
        super.draw(dirtyRect)
        guard string.isEmpty, !placeholder.isEmpty, let textContainer else { return }
        let origin = textContainerOrigin
        let padding = textContainer.lineFragmentPadding
        let rect = NSRect(x: origin.x + padding, y: origin.y, width: bounds.width - origin.x * 2 - padding * 2, height: bounds.height - origin.y)
        var attributes = Self.typography
        attributes[.foregroundColor] = NSColor.placeholderTextColor
        NSAttributedString(string: placeholder, attributes: attributes).draw(in: rect)
    }
    override func didChangeText() {
        normalizeTypography()
        super.didChangeText()
        needsDisplay = true
    }

    override func setMarkedText(_ string: Any, selectedRange: NSRange, replacementRange: NSRange) {
        let marked = NSMutableAttributedString(attributedString: (string as? NSAttributedString) ?? NSAttributedString(string: string as? String ?? ""))
        let whole = NSRange(location: 0, length: marked.length)
        marked.addAttributes([.font: Self.font, .paragraphStyle: Self.paragraph], range: whole)
        super.setMarkedText(marked, selectedRange: selectedRange, replacementRange: replacementRange)
        fitHeight()
        coordinator?.compositionChanged()
    }

    override func unmarkText() {
        let wasComposing = hasMarkedText()
        super.unmarkText()
        if wasComposing { coordinator?.compositionChanged() }
    }

    override func insertText(_ value: Any, replacementRange: NSRange) {
        let wasComposing = hasMarkedText()
        super.insertText(value, replacementRange: replacementRange)
        if wasComposing { coordinator?.compositionChanged() }
    }

    private func normalizeTypography() {
        typingAttributes = Self.typography
        guard !hasMarkedText() else { return }
        let insets = Self.insets
        if textContainerInset != insets { textContainerInset = insets }
        guard let storage = textStorage, storage.length > 0 else { return }
        let whole = NSRange(location: 0, length: storage.length)
        var uniform = true
        storage.enumerateAttributes(in: whole) { attributes, _, stop in
            if (attributes[.font] as? NSFont) != Self.font || (attributes[.paragraphStyle] as? NSParagraphStyle) != Self.paragraph { uniform = false; stop.pointee = true }
        }
        guard !uniform else { return }
        storage.beginEditing()
        storage.addAttributes(Self.typography, range: whole)
        storage.endEditing()
    }
}

@MainActor final class ComposerFieldView: OverlayScrollView {
    static let cornerRadius: CGFloat = 6
    override init(frame frameRect: NSRect) {
        super.init(frame: frameRect)
        // 滚动条悬浮在正文上，不占折行宽度，也不留下空轨道。
        hasVerticalScroller = true
        borderType = .noBorder
        drawsBackground = false
        wantsLayer = true
        layer?.cornerRadius = Self.cornerRadius
        layer?.masksToBounds = true
    }
    @available(*, unavailable)
    required init?(coder: NSCoder) { fatalError("init(coder:) is unavailable") }
    override var wantsUpdateLayer: Bool { true }
    override func updateLayer() {
        layer?.backgroundColor = NSColor.textBackgroundColor.cgColor
        let focused = window?.isKeyWindow == true && window?.firstResponder === documentView && (documentView as? NSTextView)?.isEditable == true
        layer?.borderColor = (focused ? NSColor.keyboardFocusIndicatorColor : NSColor.separatorColor).cgColor
        layer?.borderWidth = focused ? 2 : 1
    }
}
