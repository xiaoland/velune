import AppKit
import Combine

@MainActor final class ComposerCompletionPanel {
    private final class Panel: NSPanel {
        override var canBecomeKey: Bool { false }
        override var canBecomeMain: Bool { false }
    }

    nonisolated(unsafe) private var panel: Panel?
    private var list: ComposerCompletionList?
    private weak var anchor: NSView?
    private var placement: AnyCancellable?

    deinit {
        if let panel {
            DispatchQueue.main.async {
                panel.parent?.removeChildWindow(panel)
                panel.orderOut(nil)
            }
        }
    }

    func show(_ completion: ComposerCompletion?, anchor: NSView?, choose: @escaping (Int) -> Void) {
        guard let completion, let anchor, let window = anchor.window, window.isVisible,
              NSApp.activationPolicy() != .prohibited, !anchor.isHiddenOrHasHiddenAncestor else { return hide() }

        if panel == nil {
            let list = ComposerCompletionList()
            let panel = Panel(contentRect: .zero, styleMask: [.borderless, .nonactivatingPanel], backing: .buffered, defer: true)
            panel.backgroundColor = .clear
            panel.isOpaque = false
            panel.hasShadow = true
            panel.isReleasedWhenClosed = false
            panel.contentView = list
            self.list = list
            self.panel = panel
        }
        guard let panel, let list else { return }
        list.update(completion, choose: choose)
        self.anchor = anchor
        if panel.parent !== window {
            panel.parent?.removeChildWindow(panel)
            place()
            window.addChildWindow(panel, ordered: .above)
            placement = Publishers.MergeMany([NSWindow.didResizeNotification, NSWindow.didMoveNotification,
                                              NSWindow.didChangeScreenNotification].map {
                NotificationCenter.default.publisher(for: $0, object: window)
            }).sink { [weak self] _ in self?.place() }
        }
        place()
    }

    func hide() {
        if let panel {
            panel.parent?.removeChildWindow(panel)
            panel.orderOut(nil)
        }
        placement = nil
        anchor = nil
    }

    func place() {
        guard let panel, let list, let anchor, let window = anchor.window else { return }
        guard window.isVisible, !anchor.isHiddenOrHasHiddenAncestor else { return hide() }
        let field = window.convertToScreen(anchor.convert(anchor.bounds, to: nil))
        guard let screen = NSScreen.screens.first(where: { $0.frame.contains(NSPoint(x: field.midX, y: field.midY)) })
                ?? window.screen else { return }
        let frame = Self.frame(for: field, preferredHeight: list.preferredHeight, in: screen.visibleFrame)
        if panel.frame != frame {
            panel.setFrame(frame, display: true)
            list.revealSelection()
        }
    }

    static func frame(for field: NSRect, preferredHeight: CGFloat, in screen: NSRect) -> NSRect {
        let above = screen.maxY - field.maxY - 4
        let below = field.minY - screen.minY - 4
        let useTop = above >= preferredHeight || above >= below
        let height = min(preferredHeight, max(0, useTop ? above : below))
        let y = useTop ? field.maxY + 4 : field.minY - 4 - height
        return NSRect(x: field.minX, y: y, width: field.width, height: height).fitted(in: screen)
    }
}

@MainActor final class ComposerCompletionList: NSScrollView, NSTableViewDataSource, NSTableViewDelegate {
    private final class Table: NSTableView {
        override var acceptsFirstResponder: Bool { false }
        override func acceptsFirstMouse(for event: NSEvent?) -> Bool { true }
    }

    private let table = Table()
    private var items: [ComposerCompletion.Item] = []
    private var choose: (Int) -> Void = { _ in }
    var preferredHeight: CGFloat { CGFloat(min(items.count, 6)) * table.rowHeight + 4 }

    init() {
        super.init(frame: .zero)
        drawsBackground = false
        hasVerticalScroller = true
        autohidesScrollers = true
        wantsLayer = true
        layer?.cornerRadius = ComposerFieldView.cornerRadius
        layer?.masksToBounds = true
        contentInsets = NSEdgeInsets(top: 2, left: 0, bottom: 2, right: 0)
        table.headerView = nil
        table.rowHeight = 24
        table.intercellSpacing = .zero
        table.style = .plain
        table.selectionHighlightStyle = .regular
        table.allowsEmptySelection = true
        table.allowsMultipleSelection = false
        table.autoresizingMask = [.width]
        table.columnAutoresizingStyle = .lastColumnOnlyAutoresizingStyle
        let column = NSTableColumn(identifier: NSUserInterfaceItemIdentifier("suggestion"))
        column.resizingMask = .autoresizingMask
        table.addTableColumn(column)
        table.dataSource = self
        table.delegate = self
        table.target = self
        table.action = #selector(chooseClickedRow)
        documentView = table
    }
    required init?(coder: NSCoder) { fatalError("init(coder:) is unavailable") }
    override var wantsUpdateLayer: Bool { true }
    override func updateLayer() { layer?.backgroundColor = NSColor.textBackgroundColor.cgColor }

    func update(_ completion: ComposerCompletion, choose: @escaping (Int) -> Void) {
        self.choose = choose
        table.setAccessibilityLabel(completion.kind == .command ? L10n.text("命令") : L10n.text("引用"))
        if items != completion.items {
            items = completion.items
            table.reloadData()
        }
        let row = completion.selected
        if items.indices.contains(row) {
            table.selectRowIndexes(IndexSet(integer: row), byExtendingSelection: false)
            revealSelection()
        }
    }

    func revealSelection() {
        if table.selectedRow >= 0 { table.scrollRowToVisible(table.selectedRow) }
    }

    @objc private func chooseClickedRow() {
        if items.indices.contains(table.clickedRow) { choose(table.clickedRow) }
    }

    func numberOfRows(in tableView: NSTableView) -> Int { items.count }

    func tableView(_ tableView: NSTableView, rowViewForRow row: Int) -> NSTableRowView? {
        let view = NSTableRowView()
        view.isEmphasized = true
        return view
    }

    func tableView(_ tableView: NSTableView, viewFor tableColumn: NSTableColumn?, row: Int) -> NSView? {
        let item = items[row]
        let cell = NSTableCellView()
        cell.toolTip = [item.title, item.detail].compactMap { $0 }.filter { !$0.isEmpty }.joined(separator: "\n")
        cell.setAccessibilityEnabled(item.enabled)
        var components: [NSView] = []
        if let symbol = item.symbol, let image = NSImage(systemSymbolName: symbol, accessibilityDescription: nil) {
            let icon = NSImageView(image: image)
            icon.widthAnchor.constraint(equalToConstant: 14).isActive = true
            components.append(icon)
        }
        let label = NSTextField(labelWithString: item.title)
        label.lineBreakMode = .byTruncatingMiddle
        label.textColor = item.enabled ? .labelColor : .tertiaryLabelColor
        label.setContentCompressionResistancePriority(.defaultHigh, for: .horizontal)
        components.append(label)
        if let detail = item.detail, !detail.isEmpty {
            let text = NSTextField(labelWithString: detail)
            text.lineBreakMode = .byTruncatingHead
            text.textColor = .secondaryLabelColor
            text.setContentCompressionResistancePriority(.defaultLow, for: .horizontal)
            components.append(text)
        }
        let spacer = NSView()
        spacer.setContentHuggingPriority(.defaultLow, for: .horizontal)
        components.append(spacer)
        if let shortcut = item.shortcut {
            let hint = NSTextField(labelWithString: shortcut)
            hint.textColor = .secondaryLabelColor
            components.append(hint)
        }
        let stack = NSStackView(views: components)
        stack.orientation = .horizontal
        stack.alignment = .centerY
        stack.spacing = 8
        stack.translatesAutoresizingMaskIntoConstraints = false
        cell.addSubview(stack)
        cell.textField = label
        NSLayoutConstraint.activate([
            stack.leadingAnchor.constraint(equalTo: cell.leadingAnchor, constant: 8),
            stack.trailingAnchor.constraint(equalTo: cell.trailingAnchor, constant: -8),
            stack.centerYAnchor.constraint(equalTo: cell.centerYAnchor)
        ])
        return cell
    }
}
