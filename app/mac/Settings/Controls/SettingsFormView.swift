import AppKit

/// Inspectors group rows by whitespace and section rules. Other grouped forms
/// use panels, and inline fields in disclosures have neither treatment.
@MainActor final class SettingsFormView: NSStackView {
    var stack: NSStackView { self }
    enum Style {
        case plain, grouped, inspector

        var verticalInset: CGFloat { self == .inspector ? 5 : 7 }
        /// Every single-line row in a group has this height, whatever control it holds.
        var rowHeight: CGFloat { SettingsLink.lineHeight + verticalInset * 2 }
        @MainActor var secondaryText: NSColor { self == .inspector ? SettingsInspector.secondaryText : .secondaryLabelColor }
    }

    let style: Style
    private weak var current: SettingsGroup?
    var isInspector: Bool { style == .inspector }

    convenience init(grouped: Bool = false) {
        self.init(style: grouped ? .grouped : .plain)
    }

    init(style: Style) {
        self.style = style
        super.init(frame: .zero)
        orientation = .vertical
        alignment = .leading
        spacing = switch style {
        case .plain: 10
        case .grouped: 8
        case .inspector: 4
        }
    }

    @available(*, unavailable)
    required init(coder: NSCoder) { fatalError("init(coder:) has not been implemented") }

    func clear() {
        current = nil
        for child in arrangedSubviews {
            removeArrangedSubview(child)
            child.removeFromSuperview()
        }
    }

    private func append(_ child: NSView, to parent: NSStackView) {
        child.translatesAutoresizingMaskIntoConstraints = false
        parent.addArrangedSubview(child)
        let trailing = -parent.edgeInsets.right
        if child is NSControl && !(child is NSTextField || child is SettingsLink) {
            child.trailingAnchor.constraint(lessThanOrEqualTo: parent.trailingAnchor, constant: trailing).isActive = true
        } else {
            child.trailingAnchor.constraint(equalTo: parent.trailingAnchor, constant: trailing).isActive = true
        }
    }

    func add(_ child: NSView) {
        guard style != .plain else { return append(child, to: self) }
        if current == nil {
            let group = SettingsGroup()
            group.drawsPanel = !isInspector
            append(group, to: self)
            current = group
        }
        guard let current else { return }
        if let link = child as? SettingsLink {
            link.fillGroupRow(in: current, style: style)
            append(link, to: current)
        } else if let disclosure = child as? DisclosureSectionView {
            disclosure.fillGroupRow(in: current, style: style)
            append(disclosure, to: current)
        } else {
            let row = SettingsPaddedRow(child, style: style)
            child.trailingAnchor.constraint(lessThanOrEqualTo: row.trailingAnchor, constant: -12).isActive = true
            if !(child is NSButton || child is NSPopUpButton) {
                child.trailingAnchor.constraint(equalTo: row.trailingAnchor, constant: -12).isActive = true
            }
            append(row, to: current)
        }
    }

    func header(_ child: NSView) {
        group()
        appendHeader(child)
    }

    private func appendHeader(_ child: NSView) {
        guard isInspector else { return append(child, to: self) }
        let block = ToolUI.column([], spacing: 12)
        block.edgeInsets = NSEdgeInsets(top: 0, left: 12, bottom: 0, right: 12)
        if !arrangedSubviews.isEmpty {
            let rule = NSBox()
            rule.boxType = .separator
            append(rule, to: block)
        }
        append(child, to: block)
        append(block, to: self)
    }

    /// A section that refreshes independently owns its rows and group background.
    func addSection(_ section: SettingsFormView) {
        group()
        append(section, to: self)
    }

    func group() {
        if let previous = arrangedSubviews.last { setCustomSpacing(isInspector ? 10 : 16, after: previous) }
        current = nil
    }

    @discardableResult
    func section(_ title: String, trailing: NSView? = nil, description: String? = nil) -> NSTextField {
        group()
        let heading = ToolUI.heading(title)
        heading.font = isInspector ? SettingsInspector.caption(weight: .semibold) : SettingsControls.font(weight: .semibold)
        if isInspector, let action = trailing as? NSButton { SettingsInspector.action(action) }
        heading.setAccessibilityRole(NSAccessibility.Role(rawValue: "AXHeading"))
        let header: NSView = if let trailing { ToolUI.row(heading, NSView(), trailing) } else { heading }
        if let description {
            appendHeader(described(header, by: descriptionLabel(description)))
        } else {
            appendHeader(header)
        }
        return heading
    }

    func row(_ title: String, _ control: NSView, trailing: Bool = false) {
        if isInspector, let picker = control as? NSPopUpButton { SettingsInspector.picker(picker) }
        add(SettingFieldRow(title: title, control: control, trailing: trailing))
    }

    @discardableResult
    func row(_ title: String, _ control: NSView, description: String) -> NSTextField {
        control.setAccessibilityHelp(description)
        let help = descriptionLabel(description)
        add(described(SettingFieldRow(title: title, control: control), by: help))
        return help
    }

    func add(_ control: NSControl, description: String) {
        control.setAccessibilityHelp(description)
        add(described(control, by: descriptionLabel(description)))
    }

    private func described(_ content: NSView, by help: NSTextField) -> NSStackView {
        let row = ToolUI.column([content, help], spacing: 3)
        if !(content is NSControl) { ToolUI.width(content, in: row) }
        ToolUI.width(help, in: row)
        return row
    }

    private func descriptionLabel(_ text: String) -> NSTextField {
        let label = SettingsControls.label(text)
        label.textColor = style.secondaryText
        label.font = SettingsControls.font(size: NSFont.smallSystemFontSize)
        return label
    }

    @discardableResult
    func disclosure(_ title: String, content: NSView, expanded: Bool = false, summary: String? = nil,
                    trailing: NSView? = nil) -> DisclosureSectionView {
        let section = DisclosureSectionView(title: title, content: content, expanded: expanded, summary: summary, trailing: trailing)
        add(section)
        return section
    }

    @discardableResult
    func note(_ text: String) -> NSTextField {
        let note = descriptionLabel(text)
        add(note)
        return note
    }
}

@MainActor private final class SettingsPaddedRow: NSView {
    private var visibility: NSKeyValueObservation?

    init(_ content: NSView, style: SettingsFormView.Style) {
        super.init(frame: .zero)
        content.translatesAutoresizingMaskIntoConstraints = false
        addSubview(content)
        let fitted = content.topAnchor.constraint(equalTo: topAnchor, constant: style.verticalInset)
        fitted.priority = .defaultLow
        NSLayoutConstraint.activate([
            content.leadingAnchor.constraint(equalTo: leadingAnchor, constant: 12),
            content.centerYAnchor.constraint(equalTo: centerYAnchor),
            content.topAnchor.constraint(greaterThanOrEqualTo: topAnchor, constant: style.verticalInset),
            heightAnchor.constraint(greaterThanOrEqualToConstant: style.rowHeight),
            fitted,
        ])
        isHidden = content.isHidden
        visibility = content.observe(\.isHidden, options: [.new]) { [weak self] _, change in
            MainActor.assumeIsolated { self?.isHidden = change.newValue == true }
        }
    }

    @available(*, unavailable)
    required init?(coder: NSCoder) { fatalError("init(coder:) has not been implemented") }
}

/// Draw rules at the boundaries of visible rows.
@MainActor private final class SettingsGroup: NSStackView {
    var drawsPanel = true

    init() {
        super.init(frame: .zero)
        orientation = .vertical
        alignment = .leading
        spacing = 0
    }

    @available(*, unavailable)
    required init(coder: NSCoder) { fatalError("init(coder:) has not been implemented") }

    override func layout() {
        super.layout()
        needsDisplay = true
    }

    override func draw(_ dirtyRect: NSRect) {
        super.draw(dirtyRect)
        guard drawsPanel else { return }
        let outline = NSBezierPath(roundedRect: bounds.insetBy(dx: 0.5, dy: 0.5), xRadius: 9, yRadius: 9)
        let enhanced = SettingsControls.enhancedContrast(effectiveAppearance)
        let dark = effectiveAppearance.bestMatch(from: [.aqua, .darkAqua]) == .darkAqua
        if dark {
            NSColor.labelColor.withAlphaComponent(enhanced ? 0.10 : 0.055).setFill()
        } else {
            NSColor.controlBackgroundColor.setFill()
        }
        outline.fill()
        NSColor.labelColor.withAlphaComponent(enhanced ? 0.38 : 0.13).setStroke()
        outline.stroke()
        NSColor.separatorColor.setFill()
        let rows = arrangedSubviews.filter { !$0.isHidden && $0.frame.height > 0 }
        for row in rows.dropLast() {
            let edge = isFlipped ? row.frame.maxY : row.frame.minY
            NSRect(x: 12, y: floor(edge), width: max(0, bounds.width - 24), height: 1).fill()
        }

    }
}

@MainActor final class SettingFieldRow: NSStackView {
    init(title: String, control: NSView, trailing: Bool = false) {
        let label = SettingsControls.label(title)
        super.init(frame: .zero)
        orientation = .horizontal
        alignment = .centerY
        spacing = 12
        addArrangedSubview(label)
        if trailing || control is NSButton || control is NSPopUpButton || control is NSSegmentedControl || control is NSSlider {
            addArrangedSubview(NSView())
            control.setContentHuggingPriority(.defaultHigh, for: .horizontal)
            label.setContentCompressionResistancePriority(.defaultHigh, for: .horizontal)
        } else {
            let preferred = label.widthAnchor.constraint(equalToConstant: 132)
            preferred.priority = .init(500)
            preferred.isActive = true
        }
        label.widthAnchor.constraint(lessThanOrEqualTo: widthAnchor, multiplier: 0.36).isActive = true
        addArrangedSubview(control)
        control.setAccessibilityLabel(title)
    }

    @available(*, unavailable)
    required init(coder: NSCoder) { fatalError("init(coder:) has not been implemented") }
}

@MainActor final class DisclosureSectionView: NSStackView {
    static func itemCount(_ count: Int) -> String {
        count == 1 ? L10n.text("1 项") : L10n.text("{value} 项", count)
    }

    private let title: String
    private let content: NSView
    private let inset = NSStackView()
    private var contentTrailing: NSLayoutConstraint?
    private let detail = ToolUI.label("", secondary: true)
    private lazy var header = DisclosureRow(title, summary: detail) { [weak self] in self?.toggle() }
    var onChange: ((Bool) -> Void)?
    var summary: String? { didSet { updateSummary() } }
    var summaryLineBreakMode: NSLineBreakMode {
        get { detail.lineBreakMode }
        set { detail.lineBreakMode = newValue }
    }
    var isExpanded: Bool {
        didSet {
            guard oldValue != isExpanded else { return }
            update(animated: true)
            onChange?(isExpanded)
        }
    }

    init(title: String, content: NSView, expanded: Bool = false, summary: String? = nil, trailing: NSView? = nil) {
        self.title = title
        self.content = content
        self.isExpanded = expanded
        self.summary = summary
        super.init(frame: .zero)
        orientation = .vertical
        alignment = .leading
        spacing = 4
        detail.font = SettingsControls.font(size: NSFont.smallSystemFontSize)
        let bar: NSView
        if let trailing { bar = ToolUI.row(header, trailing) }
        else { bar = header }
        addArrangedSubview(bar)
        ToolUI.width(bar, in: self)
        inset.orientation = .vertical
        inset.alignment = .leading
        inset.edgeInsets = NSEdgeInsets(top: 0, left: DisclosureGlyph.indent, bottom: 6, right: 0)
        inset.addArrangedSubview(content)
        let trailing = content.trailingAnchor.constraint(equalTo: inset.trailingAnchor)
        trailing.isActive = true
        contentTrailing = trailing
        addArrangedSubview(inset)
        ToolUI.width(inset, in: self)
        update()
    }

    @available(*, unavailable)
    required init(coder: NSCoder) { fatalError("init(coder:) has not been implemented") }

    private func toggle() {
        isExpanded.toggle()
        guard isExpanded else { return }
        // Wait for the stack to reattach its content before measuring the expanded region.
        DispatchQueue.main.async { [weak self] in
            guard let self, isExpanded, let scroll = enclosingScrollView, let document = scroll.documentView else { return }
            scroll.layoutSubtreeIfNeeded()
            var target = document.convert(bounds, from: self).insetBy(dx: 0, dy: -8)
            target.size.height = min(target.height, scroll.documentVisibleRect.height)
            document.scrollToVisible(target)
        }
    }

    private func updateSummary() {
        detail.stringValue = summary ?? ""
        detail.toolTip = summary
        detail.isHidden = isExpanded || detail.stringValue.isEmpty
        header.setAccessibilityValue(isExpanded ? nil : summary)
        header.toolTip = isExpanded ? nil : summary
    }

    func identify(_ identifier: String) {
        header.setAccessibilityIdentifier(identifier)
    }

    func fillGroupRow(in card: NSView, style: SettingsFormView.Style) {
        header.fillGroupRow(in: card, style: style)
        detail.textColor = style.secondaryText
        inset.edgeInsets = NSEdgeInsets(top: 0, left: 12 + DisclosureGlyph.indent, bottom: 10, right: 12)
        contentTrailing?.constant = -12
    }

    private func update(animated: Bool = false) {
        header.setExpanded(isExpanded, animated: animated)
        inset.isHidden = !isExpanded
        updateSummary()
    }
}

@MainActor extension SettingsFormView {
    func readOnlyValue(_ title: String, _ text: String) {
        let name = SettingsControls.label(title)
        name.setContentCompressionResistancePriority(.required, for: .horizontal)
        let value = SettingsControls.identifier(text)
        value.setAccessibilityLabel(title)
        value.alignment = .right
        value.textColor = style.secondaryText
        if isInspector { value.font = SettingsInspector.caption() }
        add(ToolUI.row(name, NSView(), value))
    }
}

#if VELUNE_DEV_CHECKS
extension SettingsFormView {
    var groupRowsForCheck: [NSView] { arrangedSubviews.compactMap { $0 as? SettingsGroup }.flatMap(\.arrangedSubviews) }
}
#endif
