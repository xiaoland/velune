import AppKit

/// Sidebar commands and navigation rows share one symbol column. The label
/// owns the baseline, including when a table row wraps onto another line.
@MainActor enum ToolSidebar {
    enum ActionIcon: String {
        case repository = "folder"
        case configuration = "gearshape"
    }

    static func section(_ title: String, matching table: NSTableView, actions: [NSButton] = []) -> NSStackView {
        let label = ToolUI.label(title, secondary: true)
        label.font = .systemFont(ofSize: NSFont.smallSystemFontSize, weight: .semibold)
        // Match the leading inset of an AppKit inset table cell.
        let inset = NSEdgeInsets(top: 10, left: 16, bottom: 0, right: 8)
        let section = ToolUI.column([label] + actions, spacing: 0)
        section.edgeInsets = inset
        if !actions.isEmpty { section.setCustomSpacing(4, after: label) }
        for action in actions {
            action.heightAnchor.constraint(equalToConstant: table.rowHeight).isActive = true
            action.widthAnchor.constraint(equalTo: section.widthAnchor, constant: -inset.left - inset.right).isActive = true
        }
        return section
    }

    static func addSymbol(_ name: String, beside title: NSTextField, in row: NSView, help: String? = nil) {
        guard let image = NSImage(systemSymbolName: name, accessibilityDescription: help) else { return }
        let icon = NSImageView(image: image.withSymbolConfiguration(.init(paletteColors: [.systemGray])) ?? image)
        icon.translatesAutoresizingMaskIntoConstraints = false
        row.addSubview(icon)
        NSLayoutConstraint.activate([
            icon.centerXAnchor.constraint(equalTo: row.leadingAnchor, constant: DisclosureGlyph.slot / 2),
            icon.widthAnchor.constraint(equalToConstant: DisclosureGlyph.slot),
            icon.firstBaselineAnchor.constraint(equalTo: title.firstBaselineAnchor),
        ])
    }

    /// A command retains full-row keyboard and pointer activation without
    /// taking selection away from the current navigation item.
    static func action(_ title: String, icon: ActionIcon, help: String, id: String,
                       perform: @escaping () -> Void) -> NSButton {
        let label = ToolUI.label(title)
        let row = ListValueRow(label, value: nil)
        row.edgeInsets = NSEdgeInsets(top: 0, left: DisclosureGlyph.indent, bottom: 0, right: 0)
        let button = SettingsLink(title, note: "", row: row, action: perform)
        addSymbol(icon.rawValue, beside: label, in: button)
        button.toolTip = help
        button.setAccessibilityHelp(help)
        button.setAccessibilityIdentifier(id)
        return button
    }
}
