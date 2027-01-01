import AppKit

@MainActor final class SessionListGroupHeaderCell: NSTableCellView {
    static let reuseID = NSUserInterfaceItemIdentifier("session-list-group-header")
    private let title = NSTextField(labelWithString: "")
    private let count = NSTextField(labelWithString: "")
    private let disclosure = WorkspaceActionButton(symbol: "chevron.right", label: L10n.text("展开"))
    private let create = WorkspaceActionButton(symbol: "plus", label: L10n.text("新建会话"))
    private let markRead = WorkspaceActionButton(symbol: "envelope.open", label: L10n.text("全部已读"))
    private let readSlot = NSView()
    private let actionSlot = NSView()
    private var actionWidth: NSLayoutConstraint!
    private var tracking: NSTrackingArea?
    private var hovering = false
    private var presentation: SessionListSnapshot.GroupPresentation?
    private let badges = NSStackView()
    private let running = NSProgressIndicator()
    private var icons: [ConversationListGroupStatus: NSImageView] = [:]

    override init(frame: NSRect) {
        super.init(frame: frame)
        identifier = Self.reuseID
        title.textColor = .secondaryLabelColor
        title.lineBreakMode = .byTruncatingMiddle
        title.setContentCompressionResistancePriority(.defaultLow, for: .horizontal)
        title.setContentHuggingPriority(NSLayoutConstraint.Priority(rawValue: 249), for: .horizontal)
        count.textColor = .tertiaryLabelColor
        actionWidth = actionSlot.widthAnchor.constraint(equalToConstant: 20)
        actionWidth.isActive = true
        actionSlot.heightAnchor.constraint(equalToConstant: 20).isActive = true
        for control in [count, create] as [NSView] {
            control.translatesAutoresizingMaskIntoConstraints = false
            actionSlot.addSubview(control)
            control.centerYAnchor.constraint(equalTo: actionSlot.centerYAnchor).isActive = true
        }
        count.alignment = .right
        count.trailingAnchor.constraint(equalTo: actionSlot.trailingAnchor).isActive = true
        create.centerXAnchor.constraint(equalTo: actionSlot.centerXAnchor).isActive = true
        badges.spacing = 4
        let symbols: [(ConversationListGroupStatus, String, NSColor)] = [
            (.listProblem, "exclamationmark.triangle.fill", .systemOrange),
            (.waiting, "hand.raised.fill", .systemOrange),
            (.failed, "exclamationmark.circle.fill", .systemRed), (.unread, "circle.fill", .controlAccentColor),
        ]
        for (signal, symbol, color) in symbols {
            let image = NSImageView()
            image.image = NSImage(systemSymbolName: symbol, accessibilityDescription: signal.label)
            image.contentTintColor = color
            image.toolTip = signal.label
            image.widthAnchor.constraint(equalToConstant: 12).isActive = true
            image.heightAnchor.constraint(equalToConstant: 14).isActive = true
            badges.addArrangedSubview(image)
            icons[signal] = image
        }
        running.style = .spinning
        running.controlSize = .small
        running.widthAnchor.constraint(equalToConstant: 13).isActive = true
        running.heightAnchor.constraint(equalToConstant: 13).isActive = true
        running.toolTip = ConversationListGroupStatus.running.label
        running.setAccessibilityLabel(ConversationListGroupStatus.running.label)
        badges.insertArrangedSubview(running, at: 1)
        disclosure.translatesAutoresizingMaskIntoConstraints = false
        addSubview(disclosure)
        readSlot.fill(with: markRead)
        let line = NSStackView(views: [title, badges, readSlot, actionSlot])
        line.spacing = 5
        line.alignment = .centerY
        line.translatesAutoresizingMaskIntoConstraints = false
        addSubview(line)
        NSLayoutConstraint.activate([
            disclosure.centerXAnchor.constraint(equalTo: leadingAnchor, constant: ConversationListLayout.actionWidth / 2),
            disclosure.centerYAnchor.constraint(equalTo: centerYAnchor),
            readSlot.widthAnchor.constraint(equalToConstant: 20),
            readSlot.heightAnchor.constraint(equalToConstant: 20),
            line.leadingAnchor.constraint(equalTo: leadingAnchor, constant: ConversationListLayout.textLeading),
            line.trailingAnchor.constraint(equalTo: trailingAnchor),
            line.centerYAnchor.constraint(equalTo: centerYAnchor),
        ])
        setAccessibilityElement(true)
        setAccessibilityRole(.group)
    }

    @available(*, unavailable)
    required init?(coder: NSCoder) { fatalError("init(coder:) has not been implemented") }

    func configure(_ data: SessionListSnapshot.GroupPresentation, toggle: @escaping () -> Void,
                   create: @escaping () -> Void, markRead: @escaping () -> Void) {
        if presentation?.title != data.title { hovering = false }
        presentation = data
        title.stringValue = data.title
        title.font = AppearancePreferences.shared.values.uiFont(size: 12, weight: .semibold)
        title.toolTip = data.help
        count.stringValue = data.count.formatted()
        count.font = AppearancePreferences.shared.values.uiFont(size: 11, digits: true)
        let countLabel = L10n.text("{value} 个会话", data.count)
        count.toolTip = countLabel
        count.setAccessibilityLabel(countLabel)
        disclosure.setDisclosureGlyph(expanded: data.expanded,
                             label: (data.expanded ? L10n.text("收起") : L10n.text("展开")) + data.title)
        disclosure.isHidden = !data.allowsCollapse
        disclosure.perform = toggle
        self.create.setSymbol("plus", label: L10n.text("在{value}中新建会话", data.title))
        self.create.toolTip = L10n.text("在「{value}」中新建会话", data.title)
        self.create.perform = create
        self.markRead.perform = markRead
        self.markRead.isEnabled = data.canMarkRead
        self.markRead.toolTip = data.canMarkRead ? L10n.text("将待验收会话标为已读") : L10n.text("请等待设备连接或会话整理结束")
        self.markRead.setAccessibilityHelp(self.markRead.toolTip)
        readSlot.isHidden = !data.review
        actionSlot.isHidden = !data.canCreate && data.count == 0
        actionWidth.constant = max(count.intrinsicContentSize.width, ConversationListLayout.actionWidth)
        badges.isHidden = data.statuses.isEmpty
        for (signal, icon) in icons { icon.isHidden = !data.statuses.contains(signal) }
        let isRunning = data.statuses.contains(.running)
        running.isHidden = !isRunning
        if isRunning { running.startAnimation(nil) } else { running.stopAnimation(nil) }
        setAccessibilityLabel(data.title)
        updateQuickActions()
    }

    override func updateTrackingAreas() {
        super.updateTrackingAreas()
        if let tracking { removeTrackingArea(tracking) }
        let area = NSTrackingArea(rect: .zero, options: [.mouseEnteredAndExited, .activeInKeyWindow, .inVisibleRect],
                                  owner: self, userInfo: nil)
        addTrackingArea(area)
        tracking = area
    }

    override func mouseEntered(with event: NSEvent) { setHovered(true) }
    override func mouseExited(with event: NSEvent) { setHovered(false) }

    func setHovered(_ value: Bool) {
        hovering = value
        updateQuickActions()
    }

    private func updateQuickActions() {
        let showsCreate = hovering && presentation?.canCreate == true
        create.isHidden = !showsCreate
        count.isHidden = showsCreate || presentation?.count == 0
        markRead.isHidden = !hovering || presentation?.review != true
    }
}
