import AppKit

/// The list stays alive while a single agent's form replaces it in the same sheet.
@MainActor final class ResourceScopePanel: NSPanel {
    private let list = NSViewController()
    private let dismiss: () -> Void
    private var listSize = NSSize(width: 490, height: 230)

    init(name: String, rows: NSView, dismiss: @escaping () -> Void) {
        self.dismiss = dismiss
        super.init(contentRect: NSRect(origin: .zero, size: listSize),
                   styleMask: [.titled, .fullSizeContentView], backing: .buffered, defer: false)
        titlebarAppearsTransparent = true
        titleVisibility = .hidden
        isReleasedWhenClosed = false
        title = L10n.text("「{value}」的启用范围", name)
        let heading = ToolUI.heading(title)
        heading.font = .systemFont(ofSize: 15, weight: .semibold)
        heading.toolTip = title
        heading.lineBreakMode = .byTruncatingMiddle
        let done = ToolButton(L10n.text("完成"), key: "\r", perform: dismiss)
        let footer = ToolUI.row(NSView(), done)
        rows.removeFromSuperview()
        let scroll = ToolUI.scroll(rows)
        scroll.autohidesScrollers = true
        list.view = NSView(frame: NSRect(origin: .zero, size: listSize))
        let stack = ToolUI.column([heading, scroll, footer], spacing: 12)
        ToolUI.pin(stack, in: list.view, inset: 18)
        for row in stack.arrangedSubviews { ToolUI.width(row, in: stack) }
        contentViewController = list
        list.view.layoutSubtreeIfNeeded()
        let chrome = list.view.bounds.height - scroll.bounds.height
        listSize.height = chrome + min(320, max(52, rows.frame.height))
        setContentSize(listSize)
    }

    @available(*, unavailable)
    required init?(coder: NSCoder) { fatalError("init(coder:) has not been implemented") }

    func show(_ page: NSViewController, size: NSSize) {
        contentViewController = page
        setContentSize(size)
    }

    func showList() {
        if contentViewController !== list { show(list, size: listSize) }
    }

    override func cancelOperation(_ sender: Any?) {
        if contentViewController === list { dismiss() }
        else { super.cancelOperation(sender) }
    }
}
