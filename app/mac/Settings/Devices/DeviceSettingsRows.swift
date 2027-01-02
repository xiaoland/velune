import AppKit

@MainActor enum DeviceRows {
    static func details(_ title: String, _ note: String) -> NSStackView {
        let subtitle = SettingsControls.label(note, secondary: true)
        subtitle.font = .systemFont(ofSize: NSFont.smallSystemFontSize)
        let stack = ToolUI.column([SettingsControls.label(title), subtitle], spacing: 2)
        // The text takes the spare width, so accessories stay at the trailing edge.
        for label in stack.arrangedSubviews {
            ToolUI.width(label, in: stack)
            label.setContentHuggingPriority(.init(1), for: .horizontal)
        }
        stack.setHuggingPriority(.init(1), for: .horizontal)
        return stack
    }

    static func symbol(_ name: String) -> NSImageView {
        let icon = NSImageView()
        icon.image = NSImage(systemSymbolName: name, accessibilityDescription: nil)?.withSymbolConfiguration(.init(pointSize: 14, weight: .regular))
        icon.contentTintColor = .secondaryLabelColor
        icon.widthAnchor.constraint(equalToConstant: 20).isActive = true
        icon.setAccessibilityElement(false)
        return icon
    }

    static func add(_ title: String, action: @escaping () -> Void) -> NSButton {
        let button = SettingsControls.button(title, action: action)
        button.image = NSImage(systemSymbolName: "plus", accessibilityDescription: nil)
        button.imagePosition = .imageLeading
        return button
    }
}

@MainActor final class DeviceLink: SettingsLink {
    init(_ title: String, note: String, symbol: String? = nil, action: @escaping () -> Void) {
        let row = ListValueRow(DeviceRows.details(title, note), value: nil)
        if let symbol {
            row.edgeInsets = NSEdgeInsets(top: 2, left: 0, bottom: 2, right: 0)
            row.insertArrangedSubview(DeviceRows.symbol(symbol), at: 0)
            let arrow = DeviceRows.symbol("chevron.right")
            arrow.contentTintColor = .tertiaryLabelColor
            row.addArrangedSubview(arrow)
        }
        super.init(title, note: note, row: row, action: action)
    }

    @available(*, unavailable)
    required init?(coder: NSCoder) { fatalError("init(coder:) has not been implemented") }
}
