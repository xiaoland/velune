import AppKit

/// Shorten a value for browsing only. Selection, editing and saving use the original string.
final class SettingsValueFormatter: Formatter {
    private let summary: (String) -> String

    init(_ summary: @escaping (String) -> String) {
        self.summary = summary
        super.init()
    }

    @available(*, unavailable)
    required init?(coder: NSCoder) { fatalError("init(coder:) has not been implemented") }

    override func string(for obj: Any?) -> String? {
        (obj as? String).map(summary)
    }

    override func editingString(for obj: Any) -> String? { obj as? String }

    override func getObjectValue(_ obj: AutoreleasingUnsafeMutablePointer<AnyObject?>?, for string: String,
                                 errorDescription error: AutoreleasingUnsafeMutablePointer<NSString?>?) -> Bool {
        obj?.pointee = string as NSString
        return true
    }
}

@MainActor final class SettingsSwitch: NSSwitch {
    private let change: (Bool) -> Void

    init(_ label: String, value: Bool, change: @escaping (Bool) -> Void) {
        self.change = change
        super.init(frame: .zero)
        controlSize = .small
        state = value ? .on : .off
        setAccessibilityLabel(label)
        toolTip = label
        target = self
        action = #selector(changed)
        setContentHuggingPriority(.required, for: .horizontal)
        setContentCompressionResistancePriority(.required, for: .horizontal)
    }

    @available(*, unavailable)
    required init?(coder: NSCoder) { fatalError("init(coder:) has not been implemented") }

    @objc private func changed() { change(state == .on) }
}

/// One keyboard and accessibility target for the entire row, including the current value.
@MainActor class SettingsLink: FullRowButton {
    /// Tall enough for the tallest standard single-line control, the stepper.
    nonisolated static let lineHeight: CGFloat = 25

    private let perform: () -> Void

    private let row: ListValueRow
    private var rowEdges: [NSLayoutConstraint] = []

    override var isEnabled: Bool {
        didSet {
            row.alphaValue = isEnabled ? 1 : 0.45
            needsDisplay = true
        }
    }

    convenience init(_ title: String, value: String = "", displayValue: String? = nil,
                     symbol: String = "chevron.forward", action: @escaping () -> Void) {
        let label = SettingsControls.label(title)
        label.maximumNumberOfLines = 1
        label.setContentCompressionResistancePriority(.defaultHigh, for: .horizontal)
        let detail = SettingsControls.label(displayValue ?? value, secondary: true)
        detail.maximumNumberOfLines = 1
        detail.lineBreakMode = .byTruncatingMiddle
        self.init(title, note: value, content: label, value: detail, symbol: symbol, action: action)
        if !value.isEmpty { toolTip = value }
    }

    convenience init(_ title: String, note: String, content: NSView, value: NSTextField?,
                     leading: NSView? = nil, symbol: String = "chevron.forward", action: @escaping () -> Void) {
        let row = ListValueRow(content, value: value)
        if let leading { row.insertArrangedSubview(leading, at: 0) }
        row.addArrangedSubview(Self.navigationMark(symbol))
        row.heightAnchor.constraint(greaterThanOrEqualToConstant: Self.lineHeight).isActive = true
        self.init(title, note: note, row: row, action: action)
    }

    private static func navigationMark(_ symbol: String) -> NSImageView {
        let icon = NSImageView()
        icon.image = NSImage(systemSymbolName: symbol, accessibilityDescription: nil)
        icon.contentTintColor = .secondaryLabelColor
        icon.identifier = NSUserInterfaceItemIdentifier("navigation-mark")
        icon.widthAnchor.constraint(equalToConstant: 14).isActive = true
        return icon
    }

    func updateValue(_ value: String) {
        row.value?.stringValue = value
        setAccessibilityValue(value)
        toolTip = value
    }

    init(_ title: String, note: String, row: ListValueRow, action: @escaping () -> Void) {
        self.perform = action
        self.row = row
        super.init(frame: .zero)
        self.title = title
        target = self
        self.action = #selector(activate)
        isBordered = false
        setAccessibilityLabel(title)
        setAccessibilityValue(note)
        row.setAccessibilityElement(false)
        row.translatesAutoresizingMaskIntoConstraints = false
        addSubview(row)
        rowEdges = [row.leadingAnchor.constraint(equalTo: leadingAnchor),
                    trailingAnchor.constraint(equalTo: row.trailingAnchor),
                    row.topAnchor.constraint(equalTo: topAnchor),
                    bottomAnchor.constraint(equalTo: row.bottomAnchor)]
        NSLayoutConstraint.activate(rowEdges)
    }

    @available(*, unavailable)
    required init?(coder: NSCoder) { fatalError("init(coder:) has not been implemented") }

    override var intrinsicContentSize: NSSize { NSSize(width: NSView.noIntrinsicMetric, height: NSView.noIntrinsicMetric) }

    func fillGroupRow(in card: NSView, style: SettingsFormView.Style) {
        self.card = card
        row.value?.textColor = style.secondaryText
        if style == .inspector { row.value?.font = SettingsInspector.caption() }
        for (edge, inset) in zip(rowEdges, [12, 12, style.verticalInset, style.verticalInset]) { edge.constant = inset }
    }

    @objc private func activate() { perform() }
}
