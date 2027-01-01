import AppKit

/// The agent and environment inspectors share a single reading surface. Use
/// system colors so inactive windows, dark mode and increased contrast follow AppKit.
@MainActor enum SettingsInspector {
    // On the white inspector surface the default secondary label is too
    // faint for small text. Preserve the system's dark appearance.
    static let secondaryText = NSColor(name: nil) { appearance in
        switch appearance.bestMatch(from: [.accessibilityHighContrastAqua, .accessibilityHighContrastDarkAqua, .aqua, .darkAqua]) {
        case .accessibilityHighContrastAqua: .black.withAlphaComponent(0.72)
        case .aqua: .black.withAlphaComponent(0.58)
        default: .secondaryLabelColor
        }
    }

    static func caption(weight: NSFont.Weight = .regular) -> NSFont {
        SettingsControls.font(size: NSFont.smallSystemFontSize + 1, weight: weight)
    }

    static func scroll(_ form: SettingsFormView) -> NSScrollView {
        let scroll = SettingsControls.scroll(form, inset: 18)
        scroll.drawsBackground = true
        scroll.backgroundColor = .controlBackgroundColor
        return scroll
    }

    static func sidebar(_ list: ToolTable, add: NSButton, remove: NSButton, trailing: NSButton? = nil) -> SettingsCatalogSidebar {
        for button in [add, remove] { removeBezel(button) }
        if let trailing { action(trailing) }
        return SettingsControls.sidebar(list, add: add, remove: remove, trailing: trailing)
    }

    static func action(_ button: NSButton) {
        guard button.imagePosition != .imageOnly else { return }
        removeBezel(button)
        button.font = caption()
        button.contentTintColor = .linkColor
        button.setContentCompressionResistancePriority(.required, for: .horizontal)
    }

    static func warning(_ label: NSTextField, action recovery: NSButton?) -> NSView {
        label.font = caption()
        let mark = NSImageView(image: NSImage(systemSymbolName: "exclamationmark.triangle.fill",
                                              accessibilityDescription: L10n.text("需要处理")) ?? NSImage())
        mark.contentTintColor = .systemOrange
        mark.setContentHuggingPriority(.required, for: .horizontal)
        let row = ToolUI.row(mark, label, spacing: 6)
        row.distribution = .fill
        if let recovery {
            action(recovery)
            row.addArrangedSubview(recovery)
        }
        return row
    }

    static func picker(_ button: NSPopUpButton, alignment: NSTextAlignment = .right) {
        removeBezel(button)
        button.alignment = alignment
        if alignment == .right { button.font = caption() }
        button.lineBreakMode = .byTruncatingMiddle
        button.toolTip = button.titleOfSelectedItem
    }

    // Borderless AppKit controls can shrink to the text bounds (15 pt).
    // Keep the original click target, including on controls reused across redraws.
    private static func removeBezel(_ button: NSButton) {
        guard button.isBordered else { return }
        button.isBordered = false
        button.heightAnchor.constraint(greaterThanOrEqualToConstant: 22).isActive = true
    }
}
