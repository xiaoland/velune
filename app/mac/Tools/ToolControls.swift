import AppKit
import Combine

@MainActor class ToolButton: NSButton {
    override class var cellClass: AnyClass? {
        get { ActionFeedbackButtonCell.self }
        set { super.cellClass = newValue }
    }

    private let perform: () -> Void

    private var available = true
    private var feedbackSlot: ActionFeedbackSlot?

    private func actionFeedbackSlot() -> ActionFeedbackSlot {
        if let feedbackSlot { return feedbackSlot }
        let slot = ActionFeedbackSlot(button: self)
        feedbackSlot = slot
        return slot
    }

    override var isEnabled: Bool {
        get { super.isEnabled }
        set {
            available = newValue
            updateAvailability()
        }
    }

    private func updateAvailability() {
        super.isEnabled = available && feedbackSlot?.isWorking != true
    }

    func showFeedback(_ phase: ReloadFeedback.Phase) {
        actionFeedbackSlot().show(phase)
        updateAvailability()
    }

    func observeFeedback(_ feedback: ReloadFeedback) {
        actionFeedbackSlot().observe(feedback) { [weak self] in self?.showFeedback($0) }
    }

    init(_ title: String, key: String = "", perform: @escaping () -> Void) {
        self.perform = perform
        super.init(frame: .zero)
        self.title = title
        bezelStyle = .rounded
        keyEquivalent = key
        target = self
        action = #selector(invoke)
        setContentHuggingPriority(.required, for: .horizontal)
    }

    @available(*, unavailable)
    required init?(coder: NSCoder) { fatalError("init(coder:) has not been implemented") }

    @objc private func invoke() {
        if isEnabled { perform() }
    }

}

@MainActor final class ToolField: NSTextField, NSTextFieldDelegate {
    var changed: ((String) -> Void)?
    var committed: ((String) -> Void)?

    convenience init(_ text: String, placeholder: String = "", changed: ((String) -> Void)? = nil) {
        self.init(frame: .zero)
        stringValue = text
        placeholderString = placeholder
        self.changed = changed
        delegate = self
    }

    func controlTextDidChange(_ notification: Notification) { changed?(stringValue) }
    func controlTextDidEndEditing(_ notification: Notification) { committed?(stringValue) }
}

@MainActor class ToolPicker: NSPopUpButton {
    private let choose: (Int) -> Void

    init(_ titles: [String], selected: Int, choose: @escaping (Int) -> Void) {
        self.choose = choose
        super.init(frame: .zero, pullsDown: false)
        replace(titles, selected: selected)
        target = self
        action = #selector(change)
    }

    @available(*, unavailable)
    required init?(coder: NSCoder) { fatalError("init(coder:) has not been implemented") }

    func replace(_ titles: [String], selected: Int) {
        if itemTitles == titles {
            if indexOfSelectedItem != selected { selectItem(at: selected) }
            return
        }
        removeAllItems()
        for title in titles { menu?.addItem(NSMenuItem(title: title, action: nil, keyEquivalent: "")) }
        selectItem(at: selected)
    }

    @objc private func change() { if indexOfSelectedItem >= 0 { choose(indexOfSelectedItem) } }
}

/// The value and any accessories describe the whole item. Put all lines
/// of the item's identity in content before adding a value or a button.
@MainActor class ListValueRow: NSStackView {
    let value: NSTextField?

    init(_ content: NSView, value: NSTextField?, spacing: CGFloat = 8) {
        self.value = value
        super.init(frame: .zero)
        orientation = .horizontal
        alignment = .centerY
        distribution = .fill
        self.spacing = spacing
        addArrangedSubview(content)
        if let value {
            value.alignment = .right
            value.setContentHuggingPriority(.required, for: .horizontal)
            addArrangedSubview(value)
        }
    }

    @available(*, unavailable)
    required init(coder: NSCoder) { fatalError("init(coder:) has not been implemented") }
}

@MainActor enum ToolUI {
    static func label(_ text: String = "", secondary: Bool = false, lines: Int = 1) -> NSTextField {
        let label = NSTextField(wrappingLabelWithString: text)
        label.maximumNumberOfLines = lines
        label.lineBreakMode = lines == 1 ? .byTruncatingTail : .byWordWrapping
        if secondary { label.textColor = .secondaryLabelColor }
        label.setContentCompressionResistancePriority(.defaultLow, for: .horizontal)
        return label
    }

    static func heading(_ text: String) -> NSTextField {
        let view = label(text)
        view.font = .systemFont(ofSize: NSFont.systemFontSize, weight: .semibold)
        return view
    }

    static func row(_ views: NSView..., spacing: CGFloat = 8) -> NSStackView {
        let stack = NSStackView(views: views)
        stack.orientation = .horizontal
        stack.alignment = .centerY
        stack.spacing = spacing
        return stack
    }

    typealias StatusRow = (source: NSView, status: NSTextField, action: NSButton?)

    // Only reserve an action column when at least one row has a command.
    static func statusRows(_ entries: [StatusRow]) -> [NSStackView] {
        // Stack spacing uses alignment rects, excluding the shadow of a bordered button.
        let widths = entries.map { entry -> CGFloat in
            guard let button = entry.action else { return 0 }
            return button.alignmentRect(forFrame: NSRect(origin: .zero, size: button.fittingSize)).width
        }
        let width = widths.max() ?? 0
        return zip(entries, widths).map { entry, actionWidth in
            let line = ListValueRow(entry.source, value: entry.status)
            line.insertArrangedSubview(NSView(), at: 1)
            if let action = entry.action {
                line.addArrangedSubview(action)
                line.setCustomSpacing(line.spacing + width - actionWidth, after: entry.status)
            } else if width > 0 {
                line.edgeInsets = NSEdgeInsets(top: 0, left: 0, bottom: 0, right: width + line.spacing)
            }
            return line
        }
    }

    static func column(_ views: [NSView], spacing: CGFloat = 8) -> NSStackView {
        let stack = NSStackView(views: views)
        stack.orientation = .vertical
        stack.alignment = .leading
        stack.spacing = spacing
        return stack
    }

    static func pin(_ child: NSView, in parent: NSView, inset: CGFloat = 0) {
        child.translatesAutoresizingMaskIntoConstraints = false
        parent.addSubview(child)
        NSLayoutConstraint.activate([
            child.leadingAnchor.constraint(equalTo: parent.leadingAnchor, constant: inset),
            child.trailingAnchor.constraint(equalTo: parent.trailingAnchor, constant: -inset),
            child.topAnchor.constraint(equalTo: parent.topAnchor, constant: inset),
            child.bottomAnchor.constraint(equalTo: parent.bottomAnchor, constant: -inset),
        ])
    }

    static func center(_ child: NSView, in parent: NSView, inset: CGFloat = 8) {
        child.translatesAutoresizingMaskIntoConstraints = false
        parent.addSubview(child)
        NSLayoutConstraint.activate([
            child.centerXAnchor.constraint(equalTo: parent.centerXAnchor),
            child.centerYAnchor.constraint(equalTo: parent.centerYAnchor),
            child.leadingAnchor.constraint(greaterThanOrEqualTo: parent.leadingAnchor, constant: inset),
            child.trailingAnchor.constraint(lessThanOrEqualTo: parent.trailingAnchor, constant: -inset),
        ])
    }

    static func width(_ child: NSView, in stack: NSStackView) {
        child.widthAnchor.constraint(equalTo: stack.widthAnchor).isActive = true
    }

    static func replace(_ view: NSView, with content: NSView) {
        view.subviews.forEach { $0.removeFromSuperview() }
        view.fill(with: content)
    }

    static func scroll(_ content: NSView, inset: CGFloat = 0) -> NSScrollView {
        let scroll = NSScrollView()
        scroll.hasVerticalScroller = true
        scroll.drawsBackground = false
        let document = ToolFlippedView()
        document.translatesAutoresizingMaskIntoConstraints = false
        scroll.documentView = document
        ToolUI.pin(content, in: document, inset: inset)
        NSLayoutConstraint.activate([
            document.leadingAnchor.constraint(equalTo: scroll.contentView.leadingAnchor),
            document.topAnchor.constraint(equalTo: scroll.contentView.topAnchor),
            document.widthAnchor.constraint(equalTo: scroll.contentView.widthAnchor),
        ])
        return scroll
    }

    static func availability(_ control: NSControl, blocked reason: String?, help: String? = nil) {
        control.isEnabled = reason == nil
        control.toolTip = reason ?? help
        control.setAccessibilityHelp(reason ?? help)
    }

    static func form(_ entries: [(String, NSView)], labelFont: NSFont? = nil) -> NSGridView {
        for (title, view) in entries where !title.isEmpty && (view is NSPopUpButton || (view as? NSTextField)?.isEditable == true) {
            view.setAccessibilityLabel(title)
        }
        let labels = entries.map { label($0.0, secondary: true) }
        if let labelFont { for label in labels { label.font = labelFont } }
        let grid = NSGridView(views: zip(labels, entries).map { [$0.0, $0.1.1] })
        // A bordered field and a wrapping label have different alignment insets.
        // Match the text itself, leaving multiline editors and complex rows to the container.
        for (index, entry) in entries.enumerated() where entry.1 is ToolField || entry.1 is NSPopUpButton {
            grid.row(at: index).rowAlignment = .firstBaseline
        }
        grid.columnSpacing = 12
        grid.rowSpacing = 8
        grid.column(at: 0).width = labels.map { $0.intrinsicContentSize.width }.max() ?? 0
        grid.column(at: 0).xPlacement = .trailing
        grid.column(at: 1).xPlacement = .fill
        return grid
    }

    static func confirmationAlert(title: String, detail: String, action: String, destructive: Bool = false) -> NSAlert {
        let alert = NSAlert()
        alert.alertStyle = .warning
        alert.messageText = title
        alert.informativeText = detail
        alert.addButton(withTitle: L10n.text("取消")).keyEquivalent = "\u{1b}"
        let confirm = alert.addButton(withTitle: action)
        confirm.keyEquivalent = ""
        confirm.hasDestructiveAction = destructive
        return alert
    }

    static func confirm(in window: NSWindow?, title: String, detail: String, action: String,
                        destructive: Bool = false, perform: @escaping () -> Void) {
        guard let window, window.isVisible, NSApp.activationPolicy() != .prohibited else { return }
        let alert = confirmationAlert(title: title, detail: detail, action: action, destructive: destructive)
        alert.beginSheetModal(for: window) { result in if result == .alertSecondButtonReturn { perform() } }
    }

}

@MainActor private final class ToolFlippedView: NSView {
    override var isFlipped: Bool { true }
}

@MainActor final class ToolObservation {
    private var watches: [AnyCancellable] = []
    private var scheduled = false
    private let update: () -> Void

    init(update: @escaping () -> Void) { self.update = update }

    func watch<Model: ObservableObject>(_ model: Model) where Model.ObjectWillChangePublisher.Failure == Never {
        watches.append(model.objectWillChange.sink { [weak self] _ in self?.schedule() })
    }

    private func schedule() {
        guard !scheduled else { return }
        scheduled = true
        DispatchQueue.main.async { [weak self] in
            guard let self else { return }
            scheduled = false
            update()
        }
    }
}

extension ToolUI {
    static func split(left: NSView, right: NSView, leftWidth: CGFloat, leftMinimum: CGFloat = 165, rightMinimum: CGFloat = 250) -> NSSplitViewController {
        let controller = NSSplitViewController()
        controller.splitView.isVertical = true
        controller.splitView.dividerStyle = .thin
        let sidebar = NSViewController()
        sidebar.view = left
        let detail = NSViewController()
        detail.view = right
        let a = NSSplitViewItem(viewController: sidebar)
        a.minimumThickness = leftMinimum
        a.maximumThickness = leftWidth + 48
        a.preferredThicknessFraction = 0.32
        let b = NSSplitViewItem(viewController: detail)
        b.minimumThickness = rightMinimum
        controller.addSplitViewItem(a)
        controller.addSplitViewItem(b)
        return controller
    }

    static func text(_ value: String, editable: Bool = false, monospaced: Bool = false,
                     changed: ((String) -> Void)? = nil) -> ToolTextView {
        let text = ToolTextView()
        text.isRichText = false
        text.isEditable = editable
        text.isSelectable = true
        text.isVerticallyResizable = true
        text.autoresizingMask = [.width]
        text.textContainer?.widthTracksTextView = true
        text.textContainerInset = NSSize(width: 7, height: 6)
        text.font = monospaced ? .monospacedSystemFont(ofSize: 12, weight: .regular) : .systemFont(ofSize: 13)
        text.string = value
        text.changed = changed
        return text
    }
}

@MainActor final class ToolTextView: NSTextView {
    var changed: ((String) -> Void)?

    override func didChangeText() {
        super.didChangeText()
        if !hasMarkedText() { changed?(string) }
    }

    func scrollHost() -> NSScrollView {
        let scroll = NSScrollView()
        scroll.hasVerticalScroller = true
        scroll.autohidesScrollers = !isEditable
        scroll.borderType = .bezelBorder
        scroll.documentView = self
        return scroll
    }
}

@MainActor final class ToolToggle: NSButton {
    private let changed: (Bool) -> Void

    init(_ title: String, checked: Bool, changed: @escaping (Bool) -> Void) {
        self.changed = changed
        super.init(frame: .zero)
        setButtonType(.switch)
        self.title = title
        state = checked ? .on : .off
        target = self
        action = #selector(change)
    }

    @available(*, unavailable)
    required init?(coder: NSCoder) { fatalError("init(coder:) has not been implemented") }

    @objc private func change() { changed(state == .on) }
}

extension ToolUI {
    static func sheet(in parent: NSWindow?, size: NSSize, make: (@escaping () -> Void) -> NSViewController) {
        guard let parent, parent.attachedSheet == nil, NSApp.activationPolicy() != .prohibited else { return }
        let panel = NSPanel(contentRect: NSRect(origin: .zero, size: size), styleMask: [.titled], backing: .buffered, defer: true)
        panel.isReleasedWhenClosed = false
        panel.contentViewController = make { [weak panel, weak parent] in
            if let panel { parent?.endSheet(panel) }
        }
        panel.setContentSize(size)
        parent.beginSheet(panel)
    }
}
