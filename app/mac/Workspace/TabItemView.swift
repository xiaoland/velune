import AppKit
import Combine
import VeluneBindings

@MainActor final class TabItemView: NSView, NSDraggingSource, NSTextFieldDelegate {
    let tab: EditorTab
    weak var bar: TabBarView?
    weak var model: ConversationWindowModel?
    var selected = false
    var active = true
    let label = NSTextField(labelWithString: "")
    let icon = NSImageView()
    let spinner = NSProgressIndicator()
    let dot = NSView()
    var editor: (field: NSTextField, conversationID: String)?
    var hovering = false { didSet { if hovering != oldValue { refresh() } } }
    enum ClosePointer { case outside, over, pressed }
    var closePointer: ClosePointer = .outside { didSet { if closePointer != oldValue { needsDisplay = true } } }
    var pressed: NSEvent?
    var pressedStripX: CGFloat = 0
    var pressedClose = false
    var sliding = false
    private var slideEscape: UUID?
    private var middlePress: NSPoint?
    private var showingProgress = false
    private var unreadBesideActivity = false
    var watching: Set<AnyCancellable> = []
    var refreshScheduled = false
    static let closeInset: CGFloat = 6
    static let closeSize: CGFloat = 16

    init(tab: EditorTab, bar: TabBarView?, model: ConversationWindowModel?) {
        self.tab = tab
        self.bar = bar
        self.model = model
        super.init(frame: .zero)
        clipsToBounds = true
        label.alignment = .center
        label.maximumNumberOfLines = 1
        addSubview(label)
        icon.symbolConfiguration = .init(pointSize: 9, weight: .semibold)
        addSubview(icon)
        spinner.style = .spinning
        spinner.controlSize = .mini
        spinner.isDisplayedWhenStopped = false
        addSubview(spinner)
        dot.wantsLayer = true
        dot.layer?.cornerRadius = 3.5
        addSubview(dot)
        setAccessibilityElement(true)
        setAccessibilityRole(.radioButton)
        tab.objectWillChange.sink { [weak self] _ in self?.scheduleRefresh() }.store(in: &watching)
        if let conversation = tab as? ConversationTab {
            conversation.store.objectWillChange.sink { [weak self] _ in self?.scheduleRefresh() }.store(in: &watching)
        }
        AppearancePreferences.shared.objectWillChange.sink { [weak self] _ in self?.scheduleRefresh() }.store(in: &watching)
    }

    @available(*, unavailable)
    required init?(coder: NSCoder) { fatalError("init(coder:) has not been implemented") }

    var store: ConversationStore? { (tab as? ConversationTab)?.store }
    var conversation: Conversation? {
        guard let store, !store.isOpeningConversation, !store.isUnsentConversation, let id = store.loadedConversationID else { return nil }
        return store.conversation(id: id)
    }
    var scale: CGFloat { AppearancePreferences.shared.values.uiScale }
    var font: NSFont { .systemFont(ofSize: 11 * scale) }

    func scheduleRefresh() {
        guard !refreshScheduled else { return }
        refreshScheduled = true
        DispatchQueue.main.async { [weak self] in
            guard let self else { return }
            refreshScheduled = false
            let width = preferredWidth
            refresh()
            if preferredWidth != width { bar?.needsLayout = true }
        }
    }

    var preferredWidth: CGFloat {
        let font = font
        if let measured, measured.title == label.stringValue, measured.size == font.pointSize { return measured.width }
        let width = Self.width(of: label.stringValue, font: font)
        measured = (label.stringValue, font.pointSize, width)
        return width
    }
    var measured: (title: String, size: CGFloat, width: CGFloat)?

    static func width(of text: String, font: NSFont) -> CGFloat {
        let title = (text as NSString).size(withAttributes: [.font: font]).width
        return min(max((title + 2 * Self.titleInset + 8).rounded(.up), TabBarView.minimumTabWidth), TabBarView.maximumTabWidth)
    }

    static var titleInset: CGFloat { closeInset + closeSize + 4 }

    func refresh() {
        let title = tab.title
        let keepSuffix = store != nil && Conversation.hasNumberedTitleSuffix(title)
        label.lineBreakMode = keepSuffix ? .byTruncatingMiddle : .byTruncatingTail
        label.cell?.truncatesLastVisibleLine = !keepSuffix
        label.stringValue = title
        label.font = font
        label.textColor = selected && (active || tab is ArtifactTab) ? .labelColor : .secondaryLabelColor
        toolTip = title
        setAccessibilityLabel(title)
        setAccessibilityValue(selected)
        icon.isHidden = true
        dot.isHidden = true
        let showsClose = editor == nil && hovering
        let listed = conversation
        let projection = store?.tabListIndicator(status: listed?.status ?? .read)
        let indicator = projection?.activity ?? .none
        let waiting = indicator == .waiting
        let running = indicator == .running
        let background = indicator.staticSymbol == "terminal"
        unreadBesideActivity = indicator != .none || showsClose
        let unread = projection?.unread == true
        let failed = unread && listed?.failed == true
        let readLabel = failed ? L10n.text("未读，上一轮失败") : unread ? L10n.text("未读") : nil
        let status = indicator.label
        setAccessibilityHelp([status, readLabel].compactMap { $0 }.joined(separator: L10n.text("，")))
        let showProgress = running && !showsClose
        if showingProgress != showProgress {
            showingProgress = showProgress
            if showingProgress { spinner.startAnimation(nil) } else { spinner.stopAnimation(nil) }
        }
        if showsClose {
            show(icon: "xmark", tint: .secondaryLabelColor, label: L10n.text("关闭标签页"))
        } else if tab is ArtifactTab {
            show(icon: "flowchart", tint: .secondaryLabelColor, label: nil)
        } else if waiting {
            show(icon: "hand.raised.fill", tint: .systemOrange, label: status)
        } else if background {
            show(icon: "terminal", tint: .secondaryLabelColor, label: status)
        } else if unread && failed && !running {
            show(icon: "exclamationmark.circle.fill", tint: .systemRed, label: readLabel)
        }
        if unread && (unreadBesideActivity || !failed) {
            dot.layer?.backgroundColor = (failed ? NSColor.systemRed : .controlAccentColor).cgColor
            dot.isHidden = false
            dot.toolTip = readLabel
        }
        needsLayout = true
        needsDisplay = true
    }

    func show(icon name: String, tint: NSColor, label: String?) {
        icon.image = NSImage(systemSymbolName: name, accessibilityDescription: label)
        icon.contentTintColor = tint
        icon.symbolConfiguration = .init(pointSize: name == "xmark" ? 9 : 11, weight: name == "xmark" ? .semibold : .regular)
        icon.isHidden = false
    }

    override func viewDidMoveToWindow() {
        super.viewDidMoveToWindow()
        if window == nil {
            pressed = nil
            middlePress = nil
            pressedClose = false
            hovering = false
            closePointer = .outside
            finishSlide(dropped: false)
        }
        refresh()
    }

    override func layout() {
        super.layout()
        let inset = Self.titleInset
        let height = label.intrinsicContentSize.height
        label.frame = NSRect(x: inset, y: (bounds.height - height) / 2, width: max(0, bounds.width - 2 * inset), height: height)
        editor?.field.frame = label.frame.insetBy(dx: 0, dy: -1)
        icon.frame = closeRect
        spinner.frame = closeRect.insetBy(dx: 2, dy: 2)
        let dotX = unreadBesideActivity ? bounds.maxX - closeRect.midX : closeRect.midX
        dot.frame = NSRect(x: dotX - 3.5, y: closeRect.midY - 3.5, width: 7, height: 7)
    }

    var closeRect: NSRect {
        NSRect(x: Self.closeInset, y: (bounds.height - Self.closeSize) / 2, width: Self.closeSize, height: Self.closeSize)
    }

    override func draw(_ dirtyRect: NSRect) {
        if selected { TabPaint.selected(in: bounds) }
        else { TabPaint.unselected(in: bounds, hover: hovering ? 0.04 : 0, flipped: isFlipped) }
        TabPaint.line.setFill()
        NSRect(x: bounds.maxX - 1, y: 0, width: 1, height: bounds.height).fill()
        if hovering, editor == nil, closePointer != .outside {
            NSColor.labelColor.withAlphaComponent(closePointer == .pressed ? 0.18 : 0.09).setFill()
            NSBezierPath(roundedRect: closeRect, xRadius: 3, yRadius: 3).fill()
        }
    }


    override func acceptsFirstMouse(for event: NSEvent?) -> Bool { true }

    private lazy var hover = HoverTracking(self, moved: { [weak self] in self?.trackClose($0) }, changed: { [weak self] inside in
        self?.hovering = inside
        if !inside { self?.closePointer = .outside }
    })

    override func updateTrackingAreas() {
        super.updateTrackingAreas()
        hover.update()
    }

    func overClose(_ event: NSEvent) -> Bool {
        hovering && editor == nil && closeRect.insetBy(dx: -3, dy: -3).contains(convert(event.locationInWindow, from: nil))
    }

    func trackClose(_ event: NSEvent) {
        guard !sliding else { return }
        closePointer = overClose(event) ? (pressedClose ? .pressed : .over) : .outside
    }

    override func mouseDown(with event: NSEvent) {
        if event.modifierFlags.contains(.control) {
            if let menu = menu(for: event) { NSMenu.popUpContextMenu(menu, with: event, for: self) }
            return
        }
        if overClose(event) {
            pressedClose = true
            closePointer = .pressed
            return
        }
        pressed = event
        pressedStripX = bar?.strip.convert(event.locationInWindow, from: nil).x ?? 0
        model?.selectTab(tab.id)
        if event.clickCount == 2 { beginRename() }
    }

    override func mouseDragged(with event: NSEvent) {
        if pressedClose {
            hovering = bounds.intersection(visibleRect).contains(convert(event.locationInWindow, from: nil))
            trackClose(event)
            return
        }
        guard let start = pressed else { return }
        let from = start.locationInWindow, to = event.locationInWindow
        guard sliding || hypot(to.x - from.x, to.y - from.y) > 4 else { return }
        if let bar, bar.slidingArea.contains(to) {
            if !sliding {
                sliding = true
                closePointer = .outside
                slideEscape = KeyRouter.addEscapeHandler { [weak self] window in
                    guard let self, self.window === window else { return false }
                    self.cancelSlide()
                    return true
                }
            }
            let currentStripX = bar.strip.convert(to, from: nil).x
            bar.slide(self, by: currentStripX - pressedStripX)
            autoscroll(with: event)
            return
        }
        finishSlide(dropped: false)
        carry(at: event)
    }

    func cancelSlide() {
        pressed = nil
        finishSlide(dropped: false)
    }

    private func finishSlide(dropped: Bool) {
        guard sliding else { return }
        sliding = false
        if let slideEscape { KeyRouter.removeEscapeHandler(slideEscape) }
        slideEscape = nil
        bar?.endSlide(self, dropped: dropped)
    }

    override func mouseUp(with event: NSEvent) {
        pressed = nil
        if sliding {
            finishSlide(dropped: true)
            return
        }
        guard pressedClose else { return }
        pressedClose = false
        hovering = bounds.intersection(visibleRect).contains(convert(event.locationInWindow, from: nil))
        let inside = overClose(event)
        closePointer = inside ? .over : .outside
        if inside { close() }
    }

    override func otherMouseDown(with event: NSEvent) {
        guard event.buttonNumber == 2 else { super.otherMouseDown(with: event); return }
        middlePress = event.locationInWindow
    }

    override func otherMouseUp(with event: NSEvent) {
        guard event.buttonNumber == 2 else { super.otherMouseUp(with: event); return }
        defer { middlePress = nil }
        guard let middlePress, bounds.intersection(visibleRect).contains(convert(event.locationInWindow, from: nil)),
              hypot(middlePress.x - event.locationInWindow.x, middlePress.y - event.locationInWindow.y) <= 4 else { return }
        close()
    }

    override func accessibilityPerformPress() -> Bool { model?.selectTab(tab.id); return true }

    func close() {
        guard let model else { return }
        if tab is ArtifactTab, model.artifactSheet?.id == tab.id { model.closeArtifactSheet() } else { model.closeTab(tab.id) }
    }

    override func menu(for event: NSEvent) -> NSMenu? {
        guard let model else { return nil }
        let menu = NSMenu.workspace()
        if let store {
            let targets: [ConversationMenu.Target] = conversation.map { [(store, $0)] } ?? []
            let preview: (() -> Void)? = if let target = conversation, !selected {
                { [weak self] in
                    guard let self, let model = self.model, !self.selected, self.conversation?.id == target.id else { return }
                    model.previewConversation(store.device.address(of: target.id), resolved: target, from: self)
                }
            } else { nil }
            ConversationMenu.populate(menu, window: model, targets: targets, tabID: tab.id, preview: preview) { [weak self] in
                self?.conversation.map { [(store, $0)] } ?? []
            }
        } else {
            EditorTabMenu.populate(menu, window: model, tabID: tab.id)
        }
        return menu
    }

}
