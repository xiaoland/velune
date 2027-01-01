import AppKit

@MainActor enum SettingsControls {
    static func font(size: CGFloat = NSFont.systemFontSize, weight: NSFont.Weight = .regular, digits: Bool = false) -> NSFont {
        AppearancePreferences.shared.values.uiFont(size: size, weight: weight, digits: digits)
    }

    static var enhancedContrastAppearances: [NSAppearance.Name] {
        [.accessibilityHighContrastAqua, .accessibilityHighContrastDarkAqua]
    }

    static func enhancedContrast(_ appearance: NSAppearance) -> Bool {
        NSWorkspace.shared.accessibilityDisplayShouldIncreaseContrast ||
            appearance.bestMatch(from: enhancedContrastAppearances + [.aqua, .darkAqua])
                .map { enhancedContrastAppearances.contains($0) } == true
    }

    static func label(_ text: String, secondary: Bool = false) -> NSTextField {
        let label = ToolUI.label(text, secondary: secondary, lines: 0)
        label.font = font()
        label.allowsDefaultTighteningForTruncation = false
        return label
    }

    static func button(_ title: String, action: @escaping () -> Void) -> ToolButton {
        let button = SettingsButton(title, perform: action)
        button.font = font()
        return button
    }

    static func identifier(_ text: String) -> NSTextField {
        let label = ToolUI.label(text, lines: 0)
        label.font = font()
        label.lineBreakMode = .byCharWrapping
        label.isSelectable = true
        return label
    }

    static let menuWidth: CGFloat = 24

    static func actionMenu(_ label: String, symbol: String = "ellipsis.circle") -> NSPopUpButton {
        let button = NSPopUpButton(frame: .zero, pullsDown: true)
        button.isBordered = false
        button.addItem(withTitle: "")
        button.item(at: 0)?.image = NSImage(systemSymbolName: symbol, accessibilityDescription: nil)
        button.imagePosition = .imageOnly
        (button.cell as? NSPopUpButtonCell)?.arrowPosition = .noArrow
        button.menu?.autoenablesItems = false
        button.setAccessibilityLabel(label)
        button.toolTip = label
        button.widthAnchor.constraint(equalToConstant: menuWidth).isActive = true
        button.heightAnchor.constraint(equalToConstant: 24).isActive = true
        return button
    }

    static func listActions(add: NSButton, remove: NSButton) -> NSStackView {
        for (button, symbol) in [(add, "plus"), (remove, "minus")] {
            button.image = NSImage(systemSymbolName: symbol, accessibilityDescription: nil)
            button.imagePosition = .imageOnly
            button.widthAnchor.constraint(equalToConstant: 28).isActive = true
        }
        return ToolUI.row(add, remove, spacing: 6)
    }

    static func sidebar(_ list: ToolTable, add: NSButton, remove: NSButton, trailing: NSButton? = nil) -> SettingsCatalogSidebar {
        list.useSettingsTypography()
        let scroll = list.scrollHost()
        scroll.drawsBackground = false
        let actions = ToolUI.row(listActions(add: add, remove: remove), NSView(), spacing: 6)
        if let trailing { actions.addArrangedSubview(trailing) }
        actions.setAccessibilityIdentifier("settings-list-actions")
        actions.edgeInsets = NSEdgeInsets(top: 8, left: 12, bottom: 8, right: 12)
        actions.setContentHuggingPriority(.required, for: .vertical)
        actions.setContentCompressionResistancePriority(.required, for: .vertical)
        let separator = NSBox()
        separator.boxType = .separator
        return SettingsCatalogSidebar(contents: [scroll, separator, actions])
    }

    static func field(_ title: String, value: String, prompt: String? = nil, secure: Bool = false,
                      change: @escaping (String) -> Void) -> NSTextField {
        let text: NSTextField
        if secure {
            text = SettingsSecureField(value: value, change: change)
        } else {
            text = ToolField(value, changed: change)
        }
        text.font = font()
        text.placeholderString = prompt
        text.setAccessibilityLabel(title)
        text.cell?.usesSingleLineMode = true
        text.setContentCompressionResistancePriority(.defaultLow, for: .horizontal)
        return text
    }

    /// Editable values share the row background and keep the native field editor.
    static func inlineField(_ field: NSTextField) {
        field.isBezeled = false
        field.isBordered = false
        field.drawsBackground = false
        field.focusRingType = .exterior
        field.alignment = .right
        field.lineBreakMode = .byTruncatingMiddle
        field.setContentCompressionResistancePriority(.defaultLow, for: .horizontal)
    }

    static func pickerWidth(_ picker: NSPopUpButton) {
        let width = picker.widthAnchor.constraint(equalToConstant: 210)
        width.priority = .defaultHigh
        width.isActive = true
        picker.toolTip = picker.titleOfSelectedItem
    }

    static func toggle(_ title: String, value: Bool, change: @escaping (Bool) -> Void) -> NSButton {
        let toggle = ToolToggle(title, checked: value, changed: change)
        toggle.font = font()
        return toggle
    }

    static func popup(_ title: String, options: [String], selected: Int,
                      change: @escaping (Int) -> Void) -> NSPopUpButton {
        let picker = SettingsPicker(options, selected: selected, choose: change)
        picker.font = font()
        picker.setAccessibilityLabel(title)
        picker.setContentCompressionResistancePriority(.defaultLow, for: .horizontal)
        return picker
    }

    static func scroll(_ content: NSView, inset: CGFloat = 0) -> NSScrollView {
        let scroll = ToolUI.scroll(content, inset: inset)
        scroll.autohidesScrollers = true
        return scroll
    }

    static func sheet(_ presenter: NSViewController, _ content: NSViewController, title: String) {
        guard let window = presenter.view.window, window.attachedSheet == nil,
              NSApp.activationPolicy() != .prohibited else { return }
        content.title = title
        let preferred = content.preferredContentSize == .zero ? NSSize(width: 600, height: 500) : content.preferredContentSize
        let size = sheetSize(preferred, in: window)
        content.preferredContentSize = size
        content.view.setFrameSize(size)
        if let form = content as? SettingsFormController {
            form.dismiss = { [weak presenter, weak content] in
                if let content { presenter?.dismiss(content) }
            }
        }
        presenter.presentAsSheet(content)
    }

    static func sheet(in parent: NSWindow?, size: NSSize, make: (@escaping () -> Void) -> NSViewController) {
        guard let parent else { return }
        let size = sheetSize(size, in: parent)
        ToolUI.sheet(in: parent, size: size) { dismiss in
            let content = make(dismiss)
            content.preferredContentSize = size
            return content
        }
    }

    static func sheetSize(_ preferred: NSSize, in parent: NSWindow) -> NSSize {
        var owner = parent
        while let sheetParent = owner.sheetParent { owner = sheetParent }
        let availableWidth = owner.contentLayoutRect.width - 12
        let availableHeight = parent.contentLayoutRect.height - 12
        return NSSize(width: min(preferred.width, availableWidth), height: min(preferred.height, availableHeight))
    }
}

@MainActor private final class SettingsSecureField: NSSecureTextField, NSTextFieldDelegate {
    private let change: (String) -> Void

    init(value: String, change: @escaping (String) -> Void) {
        self.change = change
        super.init(frame: .zero)
        stringValue = value
        isBezeled = true
        isBordered = true
        isEditable = true
        isSelectable = true
        drawsBackground = true
        delegate = self
    }

    @available(*, unavailable)
    required init?(coder: NSCoder) { fatalError("init(coder:) has not been implemented") }

    func controlTextDidChange(_ notification: Notification) { change(stringValue) }
}

@MainActor class SettingsFormController: NSViewController {
    let form: SettingsFormView
    var dismiss: (() -> Void)?

    init(grouped: Bool = false) {
        form = SettingsFormView(grouped: grouped)
        super.init(nibName: nil, bundle: nil)
    }

    @available(*, unavailable)
    required init?(coder: NSCoder) { fatalError("init(coder:) has not been implemented") }

    override func loadView() {
        view = SettingsControls.scroll(form, inset: 24)
    }
}

@MainActor final class SettingsSlider: NSSlider {
    private let change: (Double) -> Void

    init(value: Double, range: ClosedRange<Double>, change: @escaping (Double) -> Void) {
        self.change = change
        super.init(frame: .zero)
        minValue = range.lowerBound
        maxValue = range.upperBound
        doubleValue = value
        isContinuous = true
        target = self
        action = #selector(update)
    }

    @available(*, unavailable)
    required init?(coder: NSCoder) { fatalError("init(coder:) has not been implemented") }

    @objc private func update() { change(doubleValue) }
}

@MainActor final class SettingsSegments: NSSegmentedControl {
    private let choose: (Int) -> Void

    override class var cellClass: AnyClass? {
        get { SettingsSegmentTitleCell.self }
        set { super.cellClass = newValue }
    }

    init(_ title: String, options: [String], selected: Int, choose: @escaping (Int) -> Void) {
        self.choose = choose
        super.init(frame: .zero)
        font = SettingsControls.font()
        segmentCount = options.count
        trackingMode = .selectOne
        segmentDistribution = .fillEqually
        for (index, option) in options.enumerated() { setLabel(option, forSegment: index) }
        selectedSegment = selected
        setAccessibilityLabel(title)
        target = self
        action = #selector(change)
    }

    @available(*, unavailable)
    required init?(coder: NSCoder) { fatalError("init(coder:) has not been implemented") }

    @objc private func change() {
        if selectedSegment >= 0 { choose(selectedSegment) }
    }
}

@MainActor final class SettingsCatalogLayout: NSView {
    let sidebar: SettingsCatalogSidebar
    private let notice = NSView()
    private lazy var emptyNotice = notice.heightAnchor.constraint(equalToConstant: 0)

    init(sidebar: SettingsCatalogSidebar, detail: NSView) {
        self.sidebar = sidebar
        super.init(frame: .zero)

        let separator = NSBox()
        separator.boxType = .separator
        notice.isHidden = true
        for child in [sidebar, separator, notice, detail] as [NSView] {
            child.translatesAutoresizingMaskIntoConstraints = false
            addSubview(child)
        }
        NSLayoutConstraint.activate([
            sidebar.leadingAnchor.constraint(equalTo: leadingAnchor),
            sidebar.widthAnchor.constraint(equalToConstant: 232),
            sidebar.topAnchor.constraint(equalTo: topAnchor),
            sidebar.bottomAnchor.constraint(equalTo: bottomAnchor),
            separator.leadingAnchor.constraint(equalTo: sidebar.trailingAnchor),
            separator.widthAnchor.constraint(equalToConstant: 1),
            separator.topAnchor.constraint(equalTo: topAnchor),
            separator.bottomAnchor.constraint(equalTo: bottomAnchor),
            notice.topAnchor.constraint(equalTo: topAnchor),
            notice.leadingAnchor.constraint(equalTo: separator.trailingAnchor),
            notice.trailingAnchor.constraint(equalTo: trailingAnchor),
            emptyNotice,
            detail.topAnchor.constraint(equalTo: notice.bottomAnchor),
            detail.bottomAnchor.constraint(equalTo: bottomAnchor),
            detail.leadingAnchor.constraint(equalTo: notice.leadingAnchor),
            detail.trailingAnchor.constraint(equalTo: notice.trailingAnchor),
        ])
    }

    @available(*, unavailable)
    required init?(coder: NSCoder) { fatalError("init(coder:) is unavailable") }

    override func draw(_ dirtyRect: NSRect) {
        NSColor.windowBackgroundColor.setFill()
        dirtyRect.fill()
    }

    func setNotice(_ message: NSView?) {
        notice.subviews.forEach { $0.removeFromSuperview() }
        notice.isHidden = message == nil
        emptyNotice.isActive = message == nil
        if let message { ToolUI.pin(message, in: notice, inset: 8) }
    }
}

@MainActor final class SettingsCatalogSidebar: NSVisualEffectView {
    private let column: NSStackView

    init(contents: [NSView]) {
        column = ToolUI.column(contents, spacing: 0)
        super.init(frame: .zero)
        material = .sidebar
        blendingMode = .withinWindow
        for child in contents { ToolUI.width(child, in: column) }
        ToolUI.pin(column, in: self)
    }

    @available(*, unavailable)
    required init?(coder: NSCoder) { fatalError("init(coder:) is unavailable") }

    func addCatalogSelector(_ selector: NSView) {
        selector.removeFromSuperview()
        column.insertArrangedSubview(selector, at: 0)
        ToolUI.width(selector, in: column)
    }
}
