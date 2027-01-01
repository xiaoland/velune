import AppKit

@MainActor final class WorkspaceOperationsView: NSStackView {
    private weak var aggregated: AggregatedListModel?
    private let progress = NSProgressIndicator()
    private let button = NSButton()
    private let popover = NSPopover()

    init(aggregated: AggregatedListModel) {
        self.aggregated = aggregated
        super.init(frame: .zero)
        orientation = .horizontal
        alignment = .centerY
        spacing = 4
        progress.style = .spinning
        progress.controlSize = .small
        progress.isDisplayedWhenStopped = false
        progress.setAccessibilityElement(false)
        addArrangedSubview(progress)
        NSLayoutConstraint.activate([
            progress.widthAnchor.constraint(equalToConstant: 14),
            progress.heightAnchor.constraint(equalToConstant: 14),
        ])
        button.bezelStyle = .accessoryBarAction
        button.isBordered = false
        button.cell?.lineBreakMode = .byTruncatingMiddle
        button.target = self
        button.action = #selector(toggleDetails)
        button.setAccessibilityIdentifier("conversation-toolbar-operations")
        addArrangedSubview(button)
        button.widthAnchor.constraint(lessThanOrEqualToConstant: 205).isActive = true
        popover.behavior = .transient
    }

    @available(*, unavailable)
    required init?(coder: NSCoder) { fatalError("init(coder:) has not been implemented") }

    func update() {
        let operations = aggregated?.conversationManagement ?? []
        guard let first = operations.first?.request else {
            button.title = ""
            progress.stopAnimation(nil)
            popover.performClose(nil)
            return
        }
        let state = first.running ? L10n.text("正在{value}", first.source) : L10n.text("已排队：{value}", first.source)
        let count = operations.count
        let title = count > 1 ? L10n.text("{0}（+{1}）", state, count - 1) : state
        if button.title != title {
            button.title = title
            progress.startAnimation(nil)
        }
        button.toolTip = count > 1 ? L10n.text("{0}（共 {1} 项操作）", state, count) : state
        button.setAccessibilityLabel(button.toolTip)
        toolTip = button.toolTip
        if popover.isShown { updateDetails() }
    }

    @objc private func toggleDetails() {
        if popover.isShown {
            popover.performClose(nil)
        } else {
            updateDetails()
            popover.show(relativeTo: bounds, of: self, preferredEdge: .minY)
        }
    }

    private func updateDetails() {
        let content = makeDetails()
        let controller = popover.contentViewController ?? NSViewController()
        controller.view = content
        popover.contentViewController = controller
        popover.contentSize = content.fittingSize
    }

    override func mouseDown(with event: NSEvent) { toggleDetails() }

    func makeDetails() -> NSStackView {
        let operations = aggregated?.conversationManagement ?? []
        let entries = operations.map { operation -> ToolUI.StatusRow in
            let request = operation.request
            let title = NSTextField(labelWithString: request.source)
            let source: NSView
            if let aggregated, aggregated.devices.count > 1 {
                let device = NSTextField(labelWithString: operation.device.name)
                device.font = .systemFont(ofSize: NSFont.smallSystemFontSize)
                device.textColor = .secondaryLabelColor
                source = ToolUI.column([title, device], spacing: 2)
            } else {
                source = title
            }
            if request.running {
                let reason = L10n.text("操作已开始，不能取消。结果会在完成后更新。")
                let running = NSTextField(labelWithString: L10n.text("执行中"))
                running.textColor = .secondaryLabelColor
                running.toolTip = reason
                running.setAccessibilityHelp(reason)
                return (source, running, nil)
            } else {
                let cancel = ToolButton(L10n.text("取消")) { operation.device.store.cancelConversationManagement(request.id) }
                cancel.controlSize = .small
                cancel.setAccessibilityLabel(L10n.text("取消{value}", request.source))
                cancel.setAccessibilityIdentifier("cancel-management-\(request.id)")
                cancel.toolTip = L10n.text("取消排队中的{value}", request.source)
                let queued = NSTextField(labelWithString: L10n.text("已排队"))
                queued.textColor = .secondaryLabelColor
                return (source, queued, cancel)
            }
        }
        let rows = ToolUI.column([])
        rows.edgeInsets = NSEdgeInsets(top: 12, left: 14, bottom: 12, right: 14)
        for row in ToolUI.statusRows(entries) {
            rows.addArrangedSubview(row)
            row.widthAnchor.constraint(equalTo: rows.widthAnchor, constant: -28).isActive = true
        }
        return rows
    }
}
