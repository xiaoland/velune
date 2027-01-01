import AppKit
import VeluneBindings

@MainActor final class SessionListRowView: NSTableRowView {
    override var isEmphasized: Bool {
        get { window?.isKeyWindow == true }
        set { super.isEmphasized = newValue }
    }
}

@MainActor final class SessionListRowCell: NSTableCellView {
    static let reuseID = NSUserInterfaceItemIdentifier("session-list-row")
    private let status = NSImageView()
    private let title = NSTextField(labelWithString: "")
    private let subtitle = NSTextField(labelWithString: "")
    private let badge = NSTextField(labelWithString: "")
    private let sideIcon = NSImageView()
    private let forkButton = WorkspaceActionButton(symbol: "chevron.right", label: L10n.text("展开分支"))
    private let readButton = WorkspaceActionButton(symbol: "envelope.open", label: L10n.text("标为已读"))
    private let archiveButton = WorkspaceActionButton(symbol: "archivebox", label: L10n.text("归档"))
    private let activity = NSImageView()
    private let progress = NSProgressIndicator()
    private let moreButton = WorkspaceActionButton(symbol: "ellipsis", label: L10n.text("更多…"))
    private var tracking: NSTrackingArea?
    private var hovering = false
    private var presentation: SessionListSnapshot.RowPresentation?
    private(set) var rowID: AggregatedRowID?

    override var isFlipped: Bool { true }

    override var backgroundStyle: NSView.BackgroundStyle {
        didSet {
            updateStatusColor()
            needsDisplay = true
        }
    }

    private func updateStatusColor() {
        sideIcon.contentTintColor = backgroundStyle == .emphasized ? .selectedMenuItemTextColor : .secondaryLabelColor
        if backgroundStyle == .emphasized {
            status.contentTintColor = .selectedMenuItemTextColor
        } else {
            status.contentTintColor = presentation?.failed == true ? .systemRed : .controlAccentColor
        }
    }

    override init(frame: NSRect) {
        super.init(frame: frame)
        identifier = Self.reuseID
        title.cell?.usesSingleLineMode = true
        subtitle.cell?.usesSingleLineMode = true
        subtitle.textColor = .secondaryLabelColor
        subtitle.lineBreakMode = .byTruncatingMiddle
        badge.textColor = .secondaryLabelColor
        progress.style = .spinning
        progress.controlSize = .small
        for view in [status, title, subtitle, badge, forkButton, sideIcon, readButton, archiveButton, moreButton, activity, progress] {
            addSubview(view)
        }
        status.identifier = .init("conversation-list-status")
        sideIcon.identifier = .init("conversation-list-side-chat")
        sideIcon.image = SideChatIcon.image
        sideIcon.toolTip = L10n.text("临时侧聊")
        sideIcon.setAccessibilityElement(false)
        forkButton.identifier = .init("conversation-list-branch")
        moreButton.identifier = .init("conversation-list-more")
        moreButton.perform = { [weak self] in self?.showQuickActions() }
        setAccessibilityElement(true)
        setAccessibilityRole(.group)
    }

    @available(*, unavailable)
    required init?(coder: NSCoder) { fatalError("init(coder:) has not been implemented") }

    func configure(_ data: SessionListSnapshot.RowPresentation, id: AggregatedRowID, skipUnchanged: Bool = false,
                   toggle: @escaping () -> Void, read: @escaping () -> Void, archive: @escaping () -> Void) {
        forkButton.perform = toggle
        readButton.perform = read
        archiveButton.perform = archive
        if skipUnchanged && rowID == id && presentation == data { return }
        if rowID != id { hovering = false }
        rowID = id
        presentation = data
        title.stringValue = data.title
        title.font = AppearancePreferences.shared.values.uiFont(size: 13, weight: data.unread ? .semibold : .regular)
        title.lineBreakMode = Conversation.hasNumberedTitleSuffix(data.title) ? .byTruncatingMiddle : .byTruncatingTail
        subtitle.stringValue = data.subtitle ?? ""
        subtitle.font = AppearancePreferences.shared.values.uiFont(size: 11)
        subtitle.isHidden = data.subtitle == nil
        toolTip = [data.title, data.subtitle ?? data.sourceName.map { L10n.text("执行设备：{value}", $0) }].compactMap { $0 }.joined(separator: "\n")
        status.image = data.unread ? NSImage(systemSymbolName: data.failed ? "exclamationmark.circle.fill" : "circle.fill", accessibilityDescription: nil) : nil
        if !data.failed {
            status.image = status.image?.withSymbolConfiguration(.init(pointSize: 8, weight: .regular))
        }
        updateStatusColor()
        status.toolTip = data.unread ? (data.failed ? L10n.text("上一轮失败") : L10n.text("未读")) : nil
        let node = data.fork
        badge.font = AppearancePreferences.shared.values.uiFont(size: 11, digits: true)
        badge.stringValue = "+\(node?.hiddenDescendantCount ?? 0)"
        badge.setAccessibilityLabel(L10n.text("已折叠 {value} 个分支会话", node?.hiddenDescendantCount ?? 0))
        let label = node?.isExpanded == true ? L10n.text("折叠分支") : L10n.text("展开分支")
        forkButton.setDisclosureGlyph(expanded: node?.isExpanded == true, label: label)
        forkButton.toolTip = node?.isAutoExpanded == true
            ? (data.searchActive ? L10n.text("搜索时展开分支") : L10n.text("分支中有等待处理、运行中或未读的会话")) : label
        if let count = node?.hiddenDescendantCount, count > 0 {
            forkButton.toolTip = label + "\n" + L10n.text("已折叠 {value} 个分支会话", count)
        }
        forkButton.setAccessibilityHelp(forkButton.toolTip)
        forkButton.isHidden = node?.hasChildren != true
        forkButton.isEnabled = node?.allowsCollapse == true
        sideIcon.isHidden = node?.sideChat == nil
        readButton.identifier = .init("conversation-list-mark-read")
        archiveButton.identifier = .init("conversation-list-archive")
        needsLayout = true
        needsDisplay = true
        let symbol: String? = if data.request != nil { data.requestRunning ? "arrow.triangle.2.circlepath" : "clock" }
            else if data.activity.waiting { "hand.raised.fill" } else { nil }
        activity.image = symbol.flatMap { NSImage(systemSymbolName: $0, accessibilityDescription: nil) }
        activity.contentTintColor = data.request == nil ? .systemOrange : .secondaryLabelColor
        activity.toolTip = data.request.map { data.requestRunning ? L10n.text("正在{value}", $0) : L10n.text("已排队：{value}", $0) } ?? (data.activity.waiting ? L10n.text("等待你处理") : nil)
        activity.isHidden = symbol == nil
        let running = data.request == nil && !data.activity.waiting && data.activity.running
        progress.isHidden = !running
        progress.toolTip = data.activity.runningLabel
        if running { progress.startAnimation(nil) } else { progress.stopAnimation(nil) }
        setAccessibilityLabel(data.title)
        let location = data.subtitle ?? data.sourceName.map { L10n.text("执行设备：{value}", $0) }
        setAccessibilityValue([data.isCurrent ? L10n.text("当前会话") : nil, sideIcon.isHidden ? nil : sideIcon.toolTip, location, status.toolTip, activity.toolTip, running ? progress.toolTip : nil].compactMap { $0 }.joined(separator: L10n.text("，")))
    }

    override func updateTrackingAreas() {
        super.updateTrackingAreas()
        if let tracking { removeTrackingArea(tracking) }
        let next = NSTrackingArea(rect: .zero, options: [.mouseEnteredAndExited, .activeInKeyWindow, .inVisibleRect],
                                  owner: self, userInfo: nil)
        addTrackingArea(next)
        tracking = next
    }

    override func mouseEntered(with event: NSEvent) { setHovered(true) }
    override func mouseExited(with event: NSEvent) { setHovered(false) }

    func setHovered(_ value: Bool) {
        guard hovering != value else { return }
        hovering = value
        needsLayout = true
    }

    private func showQuickActions() {
        let menu = NSMenu.workspace()
        if presentation?.canMarkRead == true, let read = readButton.perform {
            menu.command(L10n.text("标为已读"), read)
        }
        if presentation?.canArchive == true, let archive = archiveButton.perform {
            menu.command(L10n.text("归档"), archive)
        }
        menu.popUp(positioning: nil, at: NSPoint(x: moreButton.frame.minX, y: moreButton.frame.maxY), in: self)
    }

    override func layout() {
        super.layout()
        guard let data = presentation else { return }
        let depth = min(data.fork?.depth ?? 0, ConversationForkTree.maxVisualDepth)
        var leading = ConversationListLayout.textLeading + CGFloat(depth) * ConversationListLayout.branchStep(for: bounds.width)
        let titleHeight = ceil(title.intrinsicContentSize.height)
        let subtitleHeight = subtitle.isHidden ? 0 : ceil(subtitle.intrinsicContentSize.height)
        let top = floor((bounds.height - titleHeight - subtitleHeight - (subtitle.isHidden ? 0 : 1)) / 2)
        let center = top + titleHeight / 2
        let actionWidth = ConversationListLayout.actionWidth
        status.frame = NSRect(x: (actionWidth - 12) / 2, y: floor(center - 7), width: 12, height: 14)

        // Keep the branch toggle under the pointer when hover actions appear.
        var right = bounds.maxX
        let slot = actionWidth + 2
        func place(_ view: NSView, width: CGFloat = ConversationListLayout.actionWidth, height: CGFloat = 20) {
            guard !view.isHidden else { return }
            let x = right - (actionWidth + width) / 2
            view.frame = NSRect(x: floor(x), y: floor(center - height / 2), width: width, height: height)
            right -= slot
        }
        place(forkButton)
        let iconSpacing: CGFloat = 5
        if !sideIcon.isHidden { leading += sideIcon.intrinsicContentSize.width + iconSpacing }
        let read = hovering && data.canMarkRead
        let archive = hovering && data.canArchive
        let activityWidth: CGFloat = activity.isHidden && progress.isHidden ? 0 : slot
        let minimumTitleWidth = ceil(title.font!.pointSize * 3)
        let spare = right - leading - activityWidth - minimumTitleWidth
        let compact = read && archive && spare < 2 * slot
        let actionsWidth = read && archive && !compact ? 2 * slot : (read || archive ? slot : 0)
        let badgeWidth = ceil(badge.intrinsicContentSize.width)
        badge.isHidden = (data.fork?.hiddenDescendantCount ?? 0) == 0 || (actionsWidth > 0 && spare < actionsWidth + badgeWidth)
        if !badge.isHidden {
            let height = ceil(badge.intrinsicContentSize.height)
            badge.frame = NSRect(x: right - badgeWidth, y: floor(center - height / 2), width: badgeWidth, height: height)
            right -= badgeWidth + 2
        }
        moreButton.isHidden = !compact
        readButton.isHidden = !read || compact
        archiveButton.isHidden = !archive || compact
        place(moreButton)
        place(archiveButton)
        place(readButton)
        place(activity, width: 12, height: 14)
        place(progress, width: 13, height: 13)
        // Use the same text alignment edge as the Auto Layout group header.
        let x = leading - title.alignmentRectInsets.left
        let width = max(0, right - x)
        title.frame = NSRect(x: x, y: top, width: width, height: titleHeight)
        if !sideIcon.isHidden { sideIcon.placeBeforeTitle(title, spacing: iconSpacing) }
        subtitle.frame = NSRect(x: x, y: title.frame.maxY + 1, width: width, height: subtitleHeight)
    }

    override func draw(_ dirtyRect: NSRect) {
        super.draw(dirtyRect)
        guard let node = presentation?.fork else { return }
        let bottom = subtitle.isHidden ? title.frame.maxY : subtitle.frame.maxY
        SessionListBranch.draw(node, in: bounds, midline: title.frame.midY, textBottom: bottom,
                               emphasized: backgroundStyle == .emphasized)
    }
}
