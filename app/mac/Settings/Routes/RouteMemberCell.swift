import AppKit
import VeluneBindings

/// AppKit gives a table's field editor its own background, even for a borderless value.
@MainActor private final class RouteWeightCell: NSTextFieldCell {
    var beganEditing: (() -> Void)?

    override func select(withFrame rect: NSRect, in controlView: NSView, editor: NSText, delegate: Any?,
                         start: Int, length: Int) {
        super.select(withFrame: rect, in: controlView, editor: editor, delegate: delegate, start: start, length: length)
        editor.drawsBackground = false
        beganEditing?()
    }

    override func edit(withFrame rect: NSRect, in controlView: NSView, editor: NSText, delegate: Any?,
                       event: NSEvent?) {
        super.edit(withFrame: rect, in: controlView, editor: editor, delegate: delegate, event: event)
        editor.drawsBackground = false
        beganEditing?()
    }
}

@MainActor final class RouteMemberCell: SettingsOrderCell {
    private var providerLabel: NSTextField?
    private let share = ToolUI.label("", secondary: true)
    private let field = ToolField("")

    override var backgroundStyle: NSView.BackgroundStyle {
        didSet {
            // The inspector's secondary ink loses contrast on a selected table row.
            let color: NSColor = backgroundStyle == .emphasized ? .alternateSelectedControlTextColor : SettingsInspector.secondaryText
            providerLabel?.textColor = color
            share.textColor = color
            reflectWeight(field.stringValue)
        }
    }

    static func valueColumns(weight: NSTextField, share: NSTextField) -> NSStackView {
        // Keep headings and values aligned without resizing the field while typing.
        let digits = SettingsControls.font(digits: true)
        let widest = NSAttributedString(string: String(UInt32.max), attributes: [.font: digits])
        weight.widthAnchor.constraint(equalToConstant: ceil(widest.size().width) + 6).isActive = true
        share.widthAnchor.constraint(equalToConstant: 52).isActive = true
        weight.alignment = .right
        share.alignment = .right
        let columns = ToolUI.row(weight, share, spacing: 12)
        columns.distribution = .fill
        return columns
    }

    init(row: Int, key: String, member: RouteMember?, child: ModelRoute?, standby: Bool, weight: String?, enabled: Bool, reorderable: Bool,
         beganEditing: @escaping () -> Void, changed: @escaping (String) -> Void) {
        super.init(frame: .zero)
        let title = child?.name ?? member?.title ?? L10n.text("已删除的模型")
        configureHandle(title: title, id: "model-route-handle-" + key, enabled: enabled, reorderable: reorderable)
        let name = ToolUI.label(member?.model.displayName ?? title)
        name.toolTip = title
        textField = name
        name.font = SettingsControls.font()
        name.lineBreakMode = .byTruncatingMiddle
        let identity = ToolUI.column([name], spacing: 1)
        ToolUI.width(name, in: identity)
        if let subtitle = member?.provider.name ?? child.map({ L10n.text("子路由（{value}）", $0.policyLabel) }) {
            let provider = ProviderSettingsLayout.caption(standby ? L10n.text("后备（{value}）", subtitle) : subtitle)
            providerLabel = provider
            provider.font = SettingsInspector.caption()
            provider.textColor = SettingsInspector.secondaryText
            provider.lineBreakMode = .byTruncatingMiddle
            identity.addArrangedSubview(provider)
            ToolUI.width(provider, in: identity)
        }
        let content = ToolUI.row(handle, identity, spacing: 6)
        content.distribution = .fill
        if let weight {
            share.setAccessibilityIdentifier("model-route-weight-share-\(row)")
            share.font = SettingsControls.font(digits: true)
            share.textColor = SettingsInspector.secondaryText
            let weightLabel = L10n.text("{value}的权重", title)
            let weightCell = RouteWeightCell(textCell: "")
            weightCell.beganEditing = beganEditing
            field.cell = weightCell
            field.isEditable = true
            field.setAccessibilityLabel(weightLabel)
            field.setAccessibilityIdentifier("model-route-weight-\(row)")
            SettingsControls.inlineField(field)
            field.font = SettingsControls.font(digits: true)
            field.toolTip = weightLabel
            field.placeholderString = "—"
            field.cell?.usesSingleLineMode = true
            field.stringValue = weight
            field.isEnabled = enabled
            field.changed = { [weak self] text in
                self?.reflectWeight(text)
                changed(text)
            }
            reflectWeight(weight)
            content.addArrangedSubview(Self.valueColumns(weight: field, share: share))
        }
        ToolUI.pin(content, in: self)
    }

    @available(*, unavailable)
    required init?(coder: NSCoder) { fatalError() }

    private func reflectWeight(_ text: String) {
        let invalid = (UInt32(text) ?? 0) == 0
        field.textColor = invalid && backgroundStyle != .emphasized ? .systemRed : .controlTextColor
        field.setAccessibilityHelp(invalid ? L10n.text("权重必须是正整数。") : nil)
    }

    func updateShare(weight: UInt32?, total: Double?) {
        if let weight, let total, total > 0 {
            share.stringValue = RouteMember.share(weight, total: total)
        } else {
            share.stringValue = "—"
        }
    }
}
