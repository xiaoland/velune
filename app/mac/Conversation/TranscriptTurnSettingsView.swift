import AppKit

@MainActor final class TranscriptTurnSettingsView: NSView {
    private let button = NSButton()
    private let summary = NSTextField(labelWithString: "")
    private var settings: TurnSettingsSummary?
    private var titleWidth: CGFloat = 0
    private var popover: NSPopover?
    override var isFlipped: Bool { true }

    override init(frame: NSRect) {
        super.init(frame: frame)
        button.isBordered = false
        button.image = NSImage(systemSymbolName: "info.circle", accessibilityDescription: L10n.text("本轮配置"))?.withSymbolConfiguration(.init(pointSize: 11, weight: .regular))
        button.contentTintColor = .tertiaryLabelColor
        button.target = self; button.action = #selector(showSettings)
        summary.lineBreakMode = .byTruncatingMiddle
        summary.alignment = .right
        summary.alphaValue = 0
        summary.setAccessibilityElement(false)
        addSubview(summary); addSubview(button)
    }
    required init?(coder: NSCoder) { fatalError("init(coder:) is unavailable") }

    func show(_ value: TurnSettingsSummary, brief: NSAttributedString, titleWidth: CGFloat) {
        settings = value
        self.titleWidth = titleWidth
        summary.attributedStringValue = brief
        button.toolTip = value.brief
        button.setAccessibilityLabel(L10n.text("本轮配置"))
        button.setAccessibilityValue(value.brief)
        needsLayout = true
    }

    override func layout() {
        super.layout()
        let icon: CGFloat = 22
        button.frame = NSRect(x: bounds.width - icon, y: 0, width: icon, height: bounds.height)
        let width = min(ceil(summary.fittingSize.width), max(0, button.frame.minX - titleWidth - 12))
        summary.frame = NSRect(x: button.frame.minX - 6 - width, y: (bounds.height - summary.fittingSize.height) / 2, width: width, height: summary.fittingSize.height)
    }

    override func hitTest(_ point: NSPoint) -> NSView? {
        guard let hit = super.hitTest(point), hit.isDescendant(of: button) else { return nil }
        return hit
    }

    private var hoverTrackingArea: NSTrackingArea?
    override func updateTrackingAreas() {
        super.updateTrackingAreas()
        if let hoverTrackingArea { removeTrackingArea(hoverTrackingArea) }
        let area = NSTrackingArea(rect: .zero, options: [.mouseEnteredAndExited, .activeInActiveApp, .inVisibleRect], owner: self)
        hoverTrackingArea = area
        addTrackingArea(area)
    }
    override func mouseEntered(with event: NSEvent) { reveal(true) }
    override func mouseExited(with event: NSEvent) { reveal(false) }
    private func reveal(_ shown: Bool) {
        NSAnimationContext.runAnimationGroup { context in
            context.duration = NSWorkspace.shared.accessibilityDisplayShouldReduceMotion ? 0 : 0.15
            summary.animator().alphaValue = shown ? 1 : 0
        }
    }

    override func viewWillMove(toWindow newWindow: NSWindow?) {
        super.viewWillMove(toWindow: newWindow)
        if newWindow !== window { closeSettings() }
    }

    func hideSettings() {
        closeSettings()
        summary.alphaValue = 0
        isHidden = true
    }

    private func closeSettings() {
        popover?.close()
        popover = nil
    }

    @objc private func showSettings() {
        guard let settings, button.window != nil else { return }
        if popover?.isShown == true { closeSettings(); return }
        let popover = NSPopover()
        popover.behavior = .transient
        let controller = NSViewController()
        controller.view = TurnSettingsPopoverView(settings: settings)
        popover.contentViewController = controller
        popover.contentSize = controller.view.frame.size
        popover.show(relativeTo: button.bounds, of: button, preferredEdge: .maxY)
        self.popover = popover
    }
}

@MainActor private final class TurnSettingsPopoverView: NSView {
    override var isFlipped: Bool { true }

    init(settings: TurnSettingsSummary) {
        super.init(frame: .zero)
        let appearance = AppearancePreferences.shared.values
        let contentWidth = max(272, ceil(272 * appearance.uiScale))
        let padding: CGFloat = 14
        let columnSpacing: CGFloat = 12
        let valueFont = appearance.uiFont(size: 13, digits: true)
        let labelFont = appearance.uiFont(size: 13)
        let labelWidth = min(contentWidth * 0.43, ceil((settings.parts + settings.usage)
            .map { ($0.label as NSString).size(withAttributes: [.font: labelFont]).width }.max() ?? 0))
        let valueWidth = contentWidth - labelWidth - columnSpacing
        var y = padding

        let heading = NSTextField(labelWithString: L10n.text("本轮配置"))
        heading.font = appearance.uiFont(size: 13, weight: .semibold)
        y += place(heading, x: padding, y: y, width: contentWidth) + 10

        func addRows(_ parts: [TurnSettingsSummary.Part]) {
            for part in parts {
                let label = NSTextField(wrappingLabelWithString: part.label)
                label.font = labelFont
                label.textColor = .secondaryLabelColor
                label.alignment = .right
                let labelHeight = place(label, x: padding, y: y, width: labelWidth)

                let value = NSTextField(wrappingLabelWithString: part.value)
                value.font = valueFont
                value.isSelectable = part.exact == nil
                let valueX = padding + labelWidth + columnSpacing
                var availableWidth = valueWidth
                var copyHeight: CGFloat = 0
                if let exact = part.exact {
                    let copy = ToolButton(L10n.text("复制")) {
                        NSPasteboard.general.clearContents()
                        NSPasteboard.general.setString(exact, forType: .string)
                    }
                    let size = copy.fittingSize
                    availableWidth -= size.width + columnSpacing
                    copy.frame = NSRect(x: valueX + availableWidth + columnSpacing, y: y, width: size.width, height: size.height)
                    addSubview(copy)
                    copyHeight = size.height
                }
                let valueHeight = place(value, x: valueX, y: y, width: availableWidth)
                y += max(labelHeight, valueHeight, copyHeight) + 6
            }
        }

        addRows(settings.parts)
        if !settings.usage.isEmpty {
            let heading = NSTextField(labelWithString: L10n.text("Token 用量"))
            heading.font = appearance.uiFont(size: 12, weight: .semibold)
            y += 4
            y += place(heading, x: padding, y: y, width: contentWidth) + 6
            addRows(settings.usage)
        }

        let details = NSTextField(wrappingLabelWithString: L10n.text("取自代理的记录与 Velune 发送时的选择；没有记录的项不显示。"))
        details.font = appearance.uiFont(size: 11)
        details.textColor = .secondaryLabelColor
        y += place(details, x: padding, y: y + 4, width: contentWidth) + 4
        setFrameSize(NSSize(width: contentWidth + padding * 2, height: y + padding))
    }

    @available(*, unavailable)
    required init?(coder: NSCoder) { fatalError("init(coder:) is unavailable") }

    private func place(_ field: NSTextField, x: CGFloat, y: CGFloat, width: CGFloat) -> CGFloat {
        let measurement = NSRect(x: 0, y: 0, width: width, height: .greatestFiniteMagnitude)
        let height = ceil(field.cell?.cellSize(forBounds: measurement).height ?? field.fittingSize.height)
        field.frame = NSRect(x: x, y: y, width: width, height: height)
        addSubview(field)
        return height
    }
}
