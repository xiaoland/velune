import AppKit

@MainActor final class SessionListHeaderView: NSView, NSSearchFieldDelegate {
    let actionsInDock: Bool
    let search = NSSearchField()
    let filter = WorkspaceActionButton(symbol: "line.3.horizontal.decrease", label: L10n.text("会话列表选项"))
    let newConversation = WorkspaceActionButton(symbol: "square.and.pencil", label: L10n.text("新建会话"))
    var searchChanged: ((String) -> Void)?

    init(actionsInDock: Bool = false) {
        self.actionsInDock = actionsInDock
        super.init(frame: .zero)
        identifier = .init("conversation-list-header")
        search.identifier = .init("conversation-list-search")
        search.placeholderString = L10n.text("搜索")
        search.setAccessibilityLabel(L10n.text("搜索会话"))
        search.sendsSearchStringImmediately = true
        search.delegate = self
        updateFonts()
        search.setContentCompressionResistancePriority(.defaultLow, for: .horizontal)
        filter.identifier = .init("conversation-list-filter")
        newConversation.identifier = .init("conversation-list-new")
        newConversation.setAccessibilityIdentifier("conversation-new-conversation")
        var items: [NSView] = [search]
        if !actionsInDock { items += [filter, newConversation] }
        let controls = NSStackView(views: items)
        controls.alignment = .centerY
        controls.spacing = 6
        controls.translatesAutoresizingMaskIntoConstraints = false
        addSubview(controls)
        NSLayoutConstraint.activate([
            controls.leadingAnchor.constraint(equalTo: leadingAnchor, constant: ConversationListLayout.edgeInset),
            controls.trailingAnchor.constraint(equalTo: trailingAnchor, constant: -ConversationListLayout.edgeInset),
            controls.topAnchor.constraint(equalTo: topAnchor, constant: 6),
            controls.bottomAnchor.constraint(equalTo: bottomAnchor, constant: -4),
        ])
    }

    @available(*, unavailable)
    required init?(coder: NSCoder) { fatalError("init(coder:) has not been implemented") }

    func update(text: String, filtered: Bool, canFilter: Bool, canCreate: Bool) {
        if search.stringValue != text && search.currentEditor() == nil { search.stringValue = text }
        let placeholder = filtered ? L10n.text("搜索筛选结果") : L10n.text("搜索")
        if search.placeholderString != placeholder { search.placeholderString = placeholder }
        filter.setSymbol(filtered ? "line.3.horizontal.decrease.circle.fill" : "line.3.horizontal.decrease", label: L10n.text("会话列表选项"))
        filter.toolTip = canFilter ? L10n.text("会话分组、筛选、排序与已归档会话") : L10n.text("设备的会话列表设置尚未载入")
        filter.setAccessibilityHelp(filter.toolTip)
        filter.isEnabled = canFilter
        newConversation.isEnabled = canCreate
        newConversation.toolTip = canCreate ? KeyboardShortcutSettings.shared.help(L10n.text("新建会话"), .newConversation) : L10n.text("请先启用一个代理")
        newConversation.setAccessibilityHelp(newConversation.toolTip)
    }

    func updateFonts() {
        let appearance = AppearancePreferences.shared.values
        let font = appearance.uiFont(size: 11)
        let size: NSControl.ControlSize = font.pointSize > NSFont.systemFontSize(for: .regular) ? .large :
            (font.pointSize > NSFont.systemFontSize(for: .small) ? .regular : .small)
        if search.controlSize != size { search.controlSize = size }
        search.font = font
    }

    @discardableResult func focusSearch() -> NSTextView? {
        guard let window else { return nil }
        if window.focusedControl !== search, !window.makeFirstResponder(search) { return nil }
        return search.currentEditor() as? NSTextView
    }

    func controlTextDidChange(_ notification: Notification) {
        let editor = search.currentEditor() as? NSTextView
        guard editor?.hasMarkedText() != true else { return }
        searchChanged?(editor?.string ?? search.stringValue)
    }
}
