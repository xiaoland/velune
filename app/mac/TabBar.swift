import AppKit
import Combine

@MainActor final class TabBarView: NSView {
    weak var model: ConversationWindowModel?
    let pane: Pane
    private let scrollView = TabScrollView()
    let strip = TabStripView()
    private let newTab = NewTabButtonView()
    private let overflow = WorkspaceActionButton(symbol: "chevron.down", label: L10n.text("显示所有标签页"))
    private let leadingFade = TabEdgeFadeView(edge: .leading)
    private let trailingFade = TabEdgeFadeView(edge: .trailing)
    private let insertionMark = NSView()
    private var items: [UUID: TabItemView] = [:]
    private var order: [UUID] = []
    private var shownSelection: UUID?
    private var lastLayoutWidth: CGFloat = 0
    private weak var observedWindow: NSWindow?
    private var sliding: (item: TabItemView, distance: CGFloat)?
    private var insertion: Int? { didSet { if insertion != oldValue { needsLayout = true } } }
    static let minimumTabWidth: CGFloat = 96
    static let maximumTabWidth: CGFloat = 240
    static let leaveDistance: CGFloat = 12
    private static let fadeWidth: CGFloat = 12

    init(window: ConversationWindowModel, pane: Pane) {
        model = window
        self.pane = pane
        super.init(frame: .zero)
        scrollView.drawsBackground = false
        scrollView.hasHorizontalScroller = false
        scrollView.hasVerticalScroller = false
        scrollView.verticalScrollElasticity = .none
        scrollView.horizontalScrollElasticity = .allowed
        scrollView.contentView.postsBoundsChangedNotifications = true
        scrollView.documentView = strip
        addSubview(scrollView)
        addSubview(leadingFade)
        addSubview(trailingFade)
        NotificationCenter.default.addObserver(self, selector: #selector(clipBoundsChanged),
                                               name: NSView.boundsDidChangeNotification, object: scrollView.contentView)
        newTab.action = { [weak self] in
            guard let self, let model = self.model else { return }
            model.focus(self.pane.id)
            model.openInNewTab()
        }
        addSubview(newTab)
        overflow.identifier = .init("tab-bar-overflow")
        overflow.isHidden = true
        overflow.perform = { [weak self] in
            guard let self else { return }
            overflowMenu().popUp(positioning: nil, at: NSPoint(x: 0, y: overflow.bounds.maxY), in: overflow)
        }
        addSubview(overflow)
        insertionMark.wantsLayer = true
        insertionMark.layer?.backgroundColor = NSColor.controlAccentColor.cgColor
        insertionMark.isHidden = true
        strip.addSubview(insertionMark)
        registerForDraggedTypes(TabDrop.types)
        setAccessibilityElement(true)
        setAccessibilityRole(.tabGroup)
        updateEdgeFades()
    }

    @available(*, unavailable)
    required init?(coder: NSCoder) { fatalError("init(coder:) has not been implemented") }

    deinit {
        NotificationCenter.default.removeObserver(self)
    }

    private var reduceMotion: Bool { NSWorkspace.shared.accessibilityDisplayShouldReduceMotion }

    override func viewDidMoveToWindow() {
        super.viewDidMoveToWindow()
        if let observedWindow {
            NotificationCenter.default.removeObserver(self, name: NSWindow.didBecomeKeyNotification, object: observedWindow)
            NotificationCenter.default.removeObserver(self, name: NSWindow.didResignKeyNotification, object: observedWindow)
        }
        observedWindow = window
        if let window {
            NotificationCenter.default.addObserver(self, selector: #selector(windowKeyChanged), name: NSWindow.didBecomeKeyNotification, object: window)
            NotificationCenter.default.addObserver(self, selector: #selector(windowKeyChanged), name: NSWindow.didResignKeyNotification, object: window)
        }
    }

    @objc private func clipBoundsChanged(_ notification: Notification) {
        updateEdgeFades()
    }

    @objc private func windowKeyChanged(_ notification: Notification) {
        for item in items.values { item.refresh() }
    }

    func update() {
        #if VELUNE_DEV_CHECKS
        ShellMotionUpdates.note(.tabs)
        #endif
        guard let model else { return }
        newTab.refreshAppearance()
        let tabs = pane.tabs
        let ids = tabs.map(\.id)
        for (id, item) in items where !ids.contains(id) {
            item.removeFromSuperview()
            items[id] = nil
        }
        let active = !model.isSplit || model.focusedPaneID == pane.id
        for tab in tabs {
            let item = items[tab.id] ?? {
                let item = TabItemView(tab: tab, bar: self, model: model)
                items[tab.id] = item
                strip.addSubview(item, positioned: .below, relativeTo: insertionMark)
                item.alphaValue = tab.id == pane.selectedID || order.isEmpty || reduceMotion ? 1 : 0
                return item
            }()
            item.selected = tab.id == pane.selectedID
            item.active = active
            item.refresh()
        }
        let reordered = ids != order
        order = ids
        setAccessibilityLabel(model.focusedPaneID == pane.id ? L10n.text("聚焦面板的标签页") : L10n.text("标签页"))
        layoutTabs(animated: reordered && !reduceMotion)
        if shownSelection != pane.selectedID, let item = items[pane.selectedID] {
            shownSelection = pane.selectedID
            DispatchQueue.main.async { [weak self, weak item] in
                guard let self, let item, self.sliding == nil, self.pane.selectedID == item.tab.id,
                      self.items[item.tab.id] === item else { return }
                item.scrollToVisible(item.bounds)
                self.updateEdgeFades()
            }
        }
    }

    override func layout() {
        super.layout()
        layoutTabs(animated: false)
        if abs(bounds.width - lastLayoutWidth) > 0.5 {
            lastLayoutWidth = bounds.width
            if sliding == nil { scrollSelectedIntoView() }
        }
    }

    private func layoutViewport(contentWidth: CGFloat) {
        let height = bounds.height
        let room = max(0, bounds.width - height)
        let extra = contentWidth > room + 0.5 ? min(height, 28) : 0
        overflow.isHidden = extra == 0
        overflow.frame = NSRect(x: room - extra, y: 0, width: extra, height: height)
        newTab.frame = NSRect(x: room, y: 0, width: height, height: height)
        scrollView.frame = NSRect(x: 0, y: 0, width: max(0, room - extra), height: height)
        let fadeWidth = min(Self.fadeWidth, scrollView.frame.width / 2)
        leadingFade.frame = NSRect(x: 0, y: 0, width: fadeWidth, height: height)
        trailingFade.frame = NSRect(x: scrollView.frame.maxX - fadeWidth, y: 0, width: fadeWidth, height: height)
    }

    func overflowMenu() -> NSMenu {
        let menu = NSMenu.workspace(L10n.text("标签页"))
        for tab in pane.tabs {
            menu.command(tab.title) { [weak model] in model?.selectTab(tab.id) }.state = tab.id == pane.selectedID ? .on : .off
        }
        return menu
    }

    func layoutTabs(animated: Bool) {
        let widths = order.map { items[$0].map { $0.preferredWidth } ?? Self.minimumTabWidth }
        layoutViewport(contentWidth: widths.reduce(0, +))
        let height = scrollView.contentSize.height > 0 ? scrollView.contentSize.height : scrollView.frame.height
        var x: CGFloat = 0
        var frames: [CGRect] = []
        for width in widths {
            frames.append(CGRect(x: x, y: 0, width: width, height: height))
            x += width
        }
        strip.frame = NSRect(x: 0, y: 0, width: max(x, scrollView.contentSize.width), height: height)
        if let sliding, let from = order.firstIndex(of: sliding.item.tab.id) {
            let target = slideTarget(from: from, distance: sliding.distance, frames: frames)
            for (index, id) in order.enumerated() {
                guard let item = items[id], item !== sliding.item else { continue }
                var frame = frames[index]
                if from < target, index > from, index <= target { frame.origin.x -= frames[from].width }
                if target < from, index >= target, index < from { frame.origin.x += frames[from].width }
                place(item, frame, animated: !reduceMotion)
            }
            var frame = frames[from]
            frame.origin.x = min(max(frame.minX + sliding.distance, 0), max(0, x - frame.width))
            sliding.item.frame = frame
        } else {
            for (index, id) in order.enumerated() {
                guard let item = items[id] else { continue }
                place(item, frames[index], animated: animated)
            }
        }
        if let insertion {
            let edge = insertion < frames.count ? frames[insertion].minX : x
            insertionMark.frame = NSRect(x: max(0, edge - 1), y: 0, width: 2, height: height)
            insertionMark.isHidden = false
        } else {
            insertionMark.isHidden = true
        }
        updateEdgeFades()
    }

    private func updateEdgeFades() {
        let clip = scrollView.contentView.bounds
        let contentWidth = strip.frame.width
        let overflows = contentWidth > clip.width + 0.5
        leadingFade.isHidden = !overflows || clip.minX <= 0.5
        trailingFade.isHidden = !overflows || clip.maxX >= contentWidth - 0.5
    }

    private func scrollSelectedIntoView() {
        guard let item = items[pane.selectedID] else { return }
        item.scrollToVisible(item.bounds)
        updateEdgeFades()
    }

    private func place(_ item: TabItemView, _ frame: CGRect, animated: Bool) {
        guard item.frame != frame || item.alphaValue != 1 else { return }
        let appearing = item.alphaValue == 0
        if appearing || item.frame.isEmpty { item.frame = frame }
        guard animated || appearing, !reduceMotion else {
            item.frame = frame
            item.alphaValue = 1
            return
        }
        NSAnimationContext.runAnimationGroup { context in
            context.duration = 0.18
            context.timingFunction = CAMediaTimingFunction(name: .easeOut)
            item.animator().frame = frame
            item.animator().alphaValue = 1
        }
    }

    private func slideTarget(from: Int, distance: CGFloat, frames: [CGRect]) -> Int {
        let middle = frames[from].midX + distance
        if let index = frames.firstIndex(where: { middle < $0.maxX }) { return index }
        return frames.count - 1
    }


    var slidingArea: NSRect {
        scrollView.convert(scrollView.bounds, to: nil).insetBy(dx: -Self.leaveDistance, dy: -Self.leaveDistance)
    }

    func slide(_ item: TabItemView, by distance: CGFloat) {
        sliding = (item, distance)
        layoutTabs(animated: false)
    }

    func endSlide(_ item: TabItemView, dropped: Bool) {
        guard let sliding, sliding.item === item, let from = order.firstIndex(of: item.tab.id) else { self.sliding = nil; return }
        let widths = order.map { items[$0]?.preferredWidth ?? Self.minimumTabWidth }
        var x: CGFloat = 0
        let frames = widths.map { width -> CGRect in defer { x += width }; return CGRect(x: x, y: 0, width: width, height: 1) }
        let target = slideTarget(from: from, distance: sliding.distance, frames: frames)
        self.sliding = nil
        if dropped, target != from, let model {
            model.moveTab(item.tab.id, toPlace: target)
        } else {
            layoutTabs(animated: true)
        }
    }


    private func insertionIndex(for info: NSDraggingInfo) -> Int {
        let x = strip.convert(info.draggingLocation, from: nil).x
        for (index, id) in order.enumerated() {
            guard let frame = items[id]?.frame else { continue }
            if x < frame.midX { return index }
        }
        return order.count
    }

    override func draggingEntered(_ sender: NSDraggingInfo) -> NSDragOperation { draggingUpdated(sender) }

    override func draggingUpdated(_ sender: NSDraggingInfo) -> NSDragOperation {
        guard let model, let url = TabDrop.url(from: sender.draggingPasteboard),
              model.acceptsDrop(url, from: ListDragSource.shared.dragged, on: pane.id) else { insertion = nil; return [] }
        if let event = NSApp.currentEvent { strip.autoscroll(with: event) }
        insertion = insertionIndex(for: sender)
        return .move
    }

    override func draggingExited(_ sender: NSDraggingInfo?) { insertion = nil }

    override func draggingEnded(_ sender: NSDraggingInfo) { insertion = nil }

    override func performDragOperation(_ sender: NSDraggingInfo) -> Bool {
        let at = insertionIndex(for: sender)
        insertion = nil
        guard let model, let url = TabDrop.url(from: sender.draggingPasteboard) else { return false }
        let source = ListDragSource.shared.dragged
        guard model.acceptsDrop(url, from: source, on: pane.id) else { return false }
        model.drop(url, on: pane.id, zone: .center, at: at, from: source)
        return true
    }
}
