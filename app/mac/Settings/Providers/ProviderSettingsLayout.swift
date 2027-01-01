import AppKit
import VeluneBindings

@MainActor enum ProviderSettingsLayout {
    static func page(_ body: NSView, header: NSView? = nil, footer: NSView? = nil, padding: CGFloat = 16) -> NSView {
        let stack = ToolUI.column([header, body, footer].compactMap { $0 }, spacing: 12)
        for item in stack.arrangedSubviews { ToolUI.width(item, in: stack) }
        body.setContentHuggingPriority(.defaultLow, for: .vertical)
        header?.setContentHuggingPriority(.required, for: .vertical)
        footer?.setContentHuggingPriority(.required, for: .vertical)
        let view = NSView()
        ToolUI.pin(stack, in: view, inset: padding)
        return view
    }

    static func editor(_ body: NSView, title: String, actions: NSStackView) -> NSView {
        let header = ToolUI.row(ToolUI.heading(title), NSView())
        for bar in [header, actions] {
            bar.edgeInsets = NSEdgeInsets(top: 12, left: 16, bottom: 12, right: 16)
            bar.setContentHuggingPriority(.required, for: .vertical)
            bar.setContentCompressionResistancePriority(.required, for: .vertical)
        }
        func separator() -> NSView {
            let line = NSBox()
            line.boxType = .separator
            line.heightAnchor.constraint(equalToConstant: 1).isActive = true
            return line
        }
        let stack = ToolUI.column([header, separator(), body, separator(), actions], spacing: 0)
        for item in stack.arrangedSubviews { ToolUI.width(item, in: stack) }
        return stack
    }

    static func actions(_ primary: NSButton, cancel: @escaping () -> Void) -> NSStackView {
        primary.keyEquivalent = "\r"
        return ToolUI.row(NSView(), ToolButton(L10n.text("取消"), key: "\u{1b}", perform: cancel), primary)
    }

    static func field(_ title: String, _ value: String, prompt: String = "", change: @escaping (String) -> Void) -> ToolField {
        let control = ToolField(value, placeholder: prompt, changed: change)
        control.setAccessibilityLabel(title)
        control.cell?.usesSingleLineMode = true
        control.setContentCompressionResistancePriority(.defaultLow, for: .horizontal)
        return control
    }

    static func disabled(_ control: NSControl, when reason: String?) {
        ToolUI.availability(control, blocked: reason)
    }

    static func caption(_ text: String) -> NSTextField {
        let label = ToolUI.label(text, secondary: true)
        label.font = .systemFont(ofSize: NSFont.smallSystemFontSize)
        label.toolTip = text
        return label
    }

    static func modelLink(_ title: String, subtitle: String?, metric: String?, action: String, extra: String? = nil,
                          leading: NSView? = nil, perform: @escaping () -> Void) -> SettingsLink {
        let column = ToolUI.column([ToolUI.label(title)], spacing: 2)
        if let subtitle, !subtitle.isEmpty { column.addArrangedSubview(caption(subtitle)) }
        for item in column.arrangedSubviews { ToolUI.width(item, in: column) }
        let value = metric.map(caption)
        value?.font = .monospacedDigitSystemFont(ofSize: NSFont.smallSystemFontSize, weight: .regular)
        value?.setContentCompressionResistancePriority(.defaultHigh, for: .horizontal)
        let note = [subtitle, metric].compactMap { $0 }.joined(separator: L10n.text("，"))
        let link = SettingsLink(title, note: note, content: column, value: value, leading: leading, action: perform)
        link.setAccessibilityHelp([action, extra].compactMap { $0 }.joined(separator: "\n"))
        link.toolTip = [action, action.contains(title) ? nil : title, subtitle, extra].compactMap { $0 }.joined(separator: "\n")
        return link
    }

    static func disclosure(_ value: SubscriptionDisclosure, in form: SettingsFormView) {
        form.add(ToolUI.heading(L10n.text(value.title)))
        form.note(L10n.text(value.detail))
    }

    static func replace(_ container: NSView, with form: SettingsFormView, preservingScroll: Bool = false) {
        let position = preservingScroll ? (container.subviews.first as? NSScrollView)?.contentView.bounds.origin : nil
        container.subviews.forEach { $0.removeFromSuperview() }
        let scroll = SettingsControls.scroll(form, inset: 12)
        ToolUI.pin(scroll, in: container)
        if let position {
            container.layoutSubtreeIfNeeded()
            let clip = scroll.contentView
            clip.setBoundsOrigin(clip.constrainBoundsRect(NSRect(origin: position, size: clip.bounds.size)).origin)
            scroll.reflectScrolledClipView(clip)
        }
    }
}
