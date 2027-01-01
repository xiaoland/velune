import AppKit

@MainActor final class TranscriptFindBar: NSVisualEffectView, NSSearchFieldDelegate {
    private let search = NSSearchField()
    private let result = NSTextField(labelWithString: "")
    private let previous = WorkspaceActionButton(symbol: "chevron.up", label: L10n.text("上一个"))
    private let next = WorkspaceActionButton(symbol: "chevron.down", label: L10n.text("下一个"))
    private let done = NSButton(title: L10n.text("完成"), target: nil, action: nil)
    private weak var previousResponder: NSView?

    var queryChanged: ((String) -> Void)?
    var navigate: ((Int) -> Void)?
    var close: (() -> Void)?

    override init(frame: NSRect) {
        super.init(frame: frame)
        setAccessibilityIdentifier("transcript-find")
        material = .popover
        blendingMode = .withinWindow
        wantsLayer = true
        layer?.cornerRadius = 8
        clipsToBounds = true

        search.setAccessibilityIdentifier("transcript-find-query")
        search.delegate = self
        search.sendsSearchStringImmediately = true
        search.target = self
        search.action = #selector(searchChanged)
        search.setContentCompressionResistancePriority(.defaultLow, for: .horizontal)

        result.textColor = .secondaryLabelColor
        result.lineBreakMode = .byTruncatingTail
        result.setAccessibilityIdentifier("transcript-find-result")
        previous.perform = { [weak self] in self?.navigate?(-1) }
        next.perform = { [weak self] in self?.navigate?(1) }
        done.bezelStyle = .accessoryBarAction
        done.isBordered = false
        done.target = self
        done.action = #selector(closeFind)

        let controls = NSStackView(views: [search, result, previous, next, done])
        controls.alignment = .centerY
        controls.spacing = 6
        controls.translatesAutoresizingMaskIntoConstraints = false
        addSubview(controls)
        let preferredFieldWidth = search.widthAnchor.constraint(equalToConstant: 200)
        preferredFieldWidth.priority = .defaultHigh
        NSLayoutConstraint.activate([
            controls.leadingAnchor.constraint(equalTo: leadingAnchor, constant: 8),
            controls.trailingAnchor.constraint(equalTo: trailingAnchor, constant: -8),
            controls.topAnchor.constraint(equalTo: topAnchor, constant: 5),
            controls.bottomAnchor.constraint(equalTo: bottomAnchor, constant: -5),
            preferredFieldWidth,
        ])
    }

    @available(*, unavailable)
    required init?(coder: NSCoder) { fatalError("init(coder:) is unavailable") }

    override func resetCursorRects() {
        super.resetCursorRects()
        addCursorRect(bounds, cursor: .arrow)
    }

    func apply(query: String, count: Int, index: Int, hasEarlierMessages: Bool) {
        let prompt = hasEarlierMessages ? L10n.text("在已加载消息中查找") : L10n.text("在会话中查找")
        if search.placeholderString != prompt {
            search.placeholderString = prompt
            search.setAccessibilityLabel(prompt)
        }
        if search.stringValue != query, (search.currentEditor() as? NSTextView)?.hasMarkedText() != true {
            search.stringValue = query
        }
        let status: String
        if query.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty { status = "" }
        else if count == 0 { status = L10n.text("无结果") }
        else { status = "\(min(index, count - 1) + 1)/\(count)" }
        if result.stringValue != status { result.stringValue = status }
        previous.isEnabled = count > 0
        next.isEnabled = count > 0
    }

    func apply(appearance: AppearanceValues) {
        search.font = appearance.uiFont(size: 13)
        result.font = appearance.uiFont(size: 12, digits: true)
        done.font = appearance.uiFont(size: 13)
    }

    @discardableResult func focusSearch() -> Bool {
        guard !isHidden, let window else { return false }
        if window.focusedControl === search { return true }
        previousResponder = window.focusedControl
        return window.makeFirstResponder(search)
    }

    func relinquishFocus() {
        defer { previousResponder = nil }
        guard let window, window.focusedControl === search else { return }
        window.restoreFocus(to: previousResponder)
        if window.focusedControl === search { window.makeFirstResponder(nil) }
    }

    func controlTextDidChange(_ notification: Notification) { searchChanged() }

    func control(_ control: NSControl, textView: NSTextView, doCommandBy selector: Selector) -> Bool {
        guard !textView.hasMarkedText() else { return false }
        if selector == #selector(NSResponder.cancelOperation(_:)) {
            closeFind()
            return true
        }
        if selector == #selector(NSResponder.insertNewline(_:)) ||
            selector == #selector(NSResponder.insertNewlineIgnoringFieldEditor(_:)) ||
            selector == #selector(NSResponder.insertLineBreak(_:)) {
            searchChanged()
            navigate?(NSApp.currentEvent?.modifierFlags.contains(.shift) == true ? -1 : 1)
            return true
        }
        return false
    }

    @objc private func searchChanged() {
        guard !isHidden else { return }
        let editor = search.currentEditor() as? NSTextView
        guard editor?.hasMarkedText() != true else { return }
        queryChanged?(editor?.string ?? search.stringValue)
    }

    @objc private func closeFind() { close?() }
}
