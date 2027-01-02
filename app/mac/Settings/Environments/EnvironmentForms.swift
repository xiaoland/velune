import AppKit
import Combine

@MainActor
func environmentButton(_ title: String, id: String? = nil, enabled: Bool = true,
                       key: String = "", action: @escaping () -> Void) -> ToolButton {
    let button = SettingsControls.button(title, action: action)
    if let id { button.setAccessibilityIdentifier(id) }
    button.isEnabled = enabled
    button.keyEquivalent = key
    button.keyEquivalentModifierMask = []
    return button
}

@MainActor
func environmentActions(_ controls: [NSView]) -> NSStackView {
    let stack = NSStackView(views: controls)
    stack.orientation = .horizontal
    stack.alignment = .centerY
    stack.spacing = 8
    return stack
}

extension SettingsFormView {
    @discardableResult
    func input(_ title: String, _ value: String, prompt: String? = nil, id: String? = nil,
               secure: Bool = false, change: @escaping (String) -> Void) -> NSTextField {
        let field = SettingsControls.field(title, value: value, prompt: prompt, secure: secure, change: change)
        if let id { field.setAccessibilityIdentifier(id) }
        row(title, field)
        return field
    }

    @discardableResult
    func choice(_ title: String, _ options: [String], selected: Int, id: String? = nil,
                change: @escaping (Int) -> Void) -> NSPopUpButton {
        let popup = SettingsControls.popup(title, options: options, selected: selected, change: change)
        if let id { popup.setAccessibilityIdentifier(id) }
        row(title, popup)
        return popup
    }

    func value(_ title: String, _ value: String, displayValue: String? = nil, actions: [NSButton] = []) {
        let name = SettingsControls.label(title)
        name.setContentCompressionResistancePriority(.defaultHigh, for: .horizontal)
        let label = SettingsControls.label(value)
        label.textColor = style.secondaryText
        if isInspector { label.font = SettingsInspector.caption() }
        if let displayValue, displayValue != value {
            label.formatter = SettingsValueFormatter { _ in displayValue }
            label.objectValue = value
            label.toolTip = value
            label.setAccessibilityHelp(value)
        }
        label.alignment = .right
        label.isSelectable = true
        for button in actions {
            if isInspector { SettingsInspector.action(button) }
            else { button.controlSize = .small }
        }
        let fields = environmentActions([name, NSView(), label] + actions)
        name.widthAnchor.constraint(lessThanOrEqualTo: fields.widthAnchor, multiplier: 0.45).isActive = true
        add(fields)
    }

    @discardableResult
    func warning(_ message: String, id: String? = nil, action: NSButton? = nil) -> NSTextField {
        let label = SettingsControls.label(L10n.diagnostic(message))
        if let id { label.setAccessibilityIdentifier(id) }
        if isInspector || action != nil {
            add(SettingsInspector.warning(label, action: action))
        } else {
            label.textColor = .systemOrange
            add(label)
        }
        return label
    }

    func multiline(_ title: String, _ value: String, id: String? = nil,
                   height: CGFloat = 74, editable: Bool = true,
                   change: ((String) -> Void)? = nil) {
        let scroll = NSTextView.scrollableTextView()
        let text = scroll.documentView as! NSTextView
        text.string = value
        text.isEditable = editable
        text.isRichText = false
        text.font = .monospacedSystemFont(ofSize: NSFont.smallSystemFontSize, weight: .regular)
        text.setAccessibilityLabel(title)
        if let id { text.setAccessibilityIdentifier(id) }
        scroll.borderType = .bezelBorder
        scroll.heightAnchor.constraint(equalToConstant: height).isActive = true
        if let change {
            let edited = EnvironmentTextObserver(change: change)
            text.delegate = edited
            (text as NSObject).setEnvironmentObserver(edited)
        }
        row(title, scroll)
    }

    func problem(_ problem: AppProblem, store: DeviceStore) {
        warning(problem.localizedDetail)
        if let id = problem.operationID { note(L10n.text("操作编号：{value}", id)).isSelectable = true }
        let open = environmentButton(L10n.text("查看问题详情"), id: "agent-runtime-problem-detail") {
            store.presentProblem(store.problems.first(where: problem.references) ?? problem)
        }
        let observation = store.problemLog.$problems
            .map { records in problem.attempt == nil || records.contains(where: problem.references) }
            .removeDuplicates()
            .sink { [weak open] exists in
                if let open { ToolUI.availability(open, blocked: exists ? nil : L10n.text("这条问题记录已清除。")) }
            }
        open.setEnvironmentObserver(observation)
        add(open)
    }
}

@MainActor private final class EnvironmentTextObserver: NSObject, NSTextViewDelegate {
    let change: (String) -> Void
    init(change: @escaping (String) -> Void) { self.change = change }
    func textDidChange(_ notification: Notification) {
        if let text = notification.object as? NSTextView { change(text.string) }
    }
}

extension NSObject {
    @MainActor fileprivate func setEnvironmentObserver(_ observer: AnyObject) {
        objc_setAssociatedObject(self, &EnvironmentObserverKey.value, observer, .OBJC_ASSOCIATION_RETAIN_NONATOMIC)
    }
}

@MainActor private enum EnvironmentObserverKey { static var value: UInt8 = 0 }

@MainActor
class EnvironmentSheetController: NSViewController {
    var onDismiss: (() -> Void)?
    #if VELUNE_DEV_CHECKS
    var presentForCheck: ((NSViewController, String) -> Void)?
    #endif
    private let header = ToolUI.heading("")
    private let headingRow = NSStackView()
    private let scrollHost = NSView()
    private let footer = NSStackView()
    private var childContent: NSViewController?
    private var sheetView: NSView?

    init(size: NSSize) {
        super.init(nibName: nil, bundle: nil)
        preferredContentSize = size
    }

    required init?(coder: NSCoder) { nil }

    override func loadView() {
        let root = EnvironmentSurface(frame: NSRect(origin: .zero, size: preferredContentSize))
        header.setAccessibilityRole(.init(rawValue: "AXHeading"))
        headingRow.orientation = .horizontal
        headingRow.alignment = .centerY
        headingRow.addArrangedSubview(header)
        headingRow.addArrangedSubview(NSView())
        footer.orientation = .horizontal
        footer.alignment = .centerY
        footer.spacing = 8
        footer.setContentHuggingPriority(.required, for: .vertical)
        footer.setContentCompressionResistancePriority(.required, for: .vertical)
        let separator = NSBox()
        separator.boxType = .separator
        let stack = NSStackView(views: [headingRow, scrollHost, separator, footer])
        stack.orientation = .vertical
        stack.alignment = .leading
        stack.spacing = 12
        stack.edgeInsets = NSEdgeInsets(top: 14, left: 16, bottom: 14, right: 16)
        stack.translatesAutoresizingMaskIntoConstraints = false
        root.addSubview(stack)
        for region in stack.arrangedSubviews {
            region.trailingAnchor.constraint(equalTo: stack.trailingAnchor, constant: -stack.edgeInsets.right).isActive = true
        }
        NSLayoutConstraint.activate([
            stack.topAnchor.constraint(equalTo: root.topAnchor),
            stack.leadingAnchor.constraint(equalTo: root.leadingAnchor),
            stack.trailingAnchor.constraint(equalTo: root.trailingAnchor),
            stack.bottomAnchor.constraint(equalTo: root.bottomAnchor),
            separator.heightAnchor.constraint(equalToConstant: 1),
        ])
        sheetView = stack
        view = root
    }

    func render(title: String, form: SettingsFormView, accessory: NSView? = nil, leading: NSView? = nil, footer buttons: [NSView]) {
        _ = view
        header.stringValue = title
        header.toolTip = title
        headingRow.arrangedSubviews.dropFirst(2).forEach { $0.removeFromSuperview() }
        if let accessory { headingRow.addArrangedSubview(accessory) }
        ToolUI.replace(scrollHost, with: SettingsControls.scroll(form))
        footer.arrangedSubviews.forEach { $0.removeFromSuperview() }
        if let leading { footer.addArrangedSubview(leading) }
        footer.addArrangedSubview(NSView())
        buttons.forEach(footer.addArrangedSubview)
        if let window = view.window {
            view.layoutSubtreeIfNeeded()
            window.recalculateKeyViewLoop()
        }
    }

    func showChild(_ child: NSViewController) {
        #if VELUNE_DEV_CHECKS
        if let presentForCheck { presentForCheck(child, child.title ?? ""); return }
        #endif
        sheetView?.isHidden = true
        childContent = child
        addChild(child)
        child.view.translatesAutoresizingMaskIntoConstraints = false
        view.addSubview(child.view)
        NSLayoutConstraint.activate([
            child.view.leadingAnchor.constraint(equalTo: view.leadingAnchor),
            child.view.trailingAnchor.constraint(equalTo: view.trailingAnchor),
            child.view.topAnchor.constraint(equalTo: view.topAnchor),
            child.view.bottomAnchor.constraint(equalTo: view.bottomAnchor)
        ])
    }

    func returnToForm() {
        childContent?.view.removeFromSuperview()
        childContent?.removeFromParent()
        childContent = nil
        sheetView?.isHidden = false
    }

    func dismissSheet() {
        if let onDismiss { onDismiss() }
        else { dismiss(nil) }
    }

    func cancel(_ title: String = L10n.text("取消"), enabled: Bool = true) -> NSButton {
        environmentButton(title, enabled: enabled, key: "\u{1b}") { [weak self] in self?.dismissSheet() }
    }
}

@MainActor final class EnvironmentSurface: NSView {
    override func draw(_ dirtyRect: NSRect) {
        NSColor.windowBackgroundColor.setFill()
        dirtyRect.fill()
    }
}
