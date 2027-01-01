import AppKit
import VeluneTranscriptModel

@MainActor final class OutlineController: NSViewController {
    private let workspace: ConversationWindowModel
    private let tab: ConversationTab
    private let inPopover: Bool
    private let table: ToolTable
    private lazy var footer = ToolUI.row(status, NSView(), go)
    private let status = ToolUI.label(secondary: true)
    private let empty = ToolUI.label(L10n.text("没有用户消息"), secondary: true)
    private var observation: ToolObservation?
    private var messages: [TranscriptRow] = []
    private var conversation: String?
    private lazy var go = ToolButton(L10n.text("前往"), key: inPopover ? "\r" : "") { [weak self] in
        if let self, let id = table.selection.first { navigate(id) }
    }

    init(window: ConversationWindowModel, tab: ConversationTab, inPopover: Bool, sidebar: Bool) {
        workspace = window
        self.tab = tab
        self.inPopover = inPopover
        table = ToolTable(label: L10n.text("会话大纲"), sidebar: sidebar)
        table.titleLines = 3
        table.usesAutomaticRowHeights = true
        table.rowHeight = 30
        super.init(nibName: nil, bundle: nil)
    }

    @available(*, unavailable)
    required init?(coder: NSCoder) { fatalError("init(coder:) has not been implemented") }

    override func loadView() {
        view = NSView()
        let body = NSView()
        body.fill(with: table.scrollHost())
        body.addSubview(empty)
        empty.translatesAutoresizingMaskIntoConstraints = false
        NSLayoutConstraint.activate([
            empty.centerXAnchor.constraint(equalTo: body.centerXAnchor),
            empty.centerYAnchor.constraint(equalTo: body.centerYAnchor),
        ])
        footer.edgeInsets = NSEdgeInsets(top: 0, left: 14, bottom: 0, right: 10)
        let stack = ToolUI.column([body, footer])
        stack.edgeInsets = NSEdgeInsets(top: 0, left: 0, bottom: 8, right: 0)
        ToolUI.pin(stack, in: view)
        ToolUI.width(body, in: stack)
        ToolUI.width(footer, in: stack)
        table.returnActivates = true
        table.activate = { [weak self] in self?.navigate($0) }
        table.selectionChanged = { [weak self] in self?.updateButton() }
        table.contextMenu = { [weak self] in self?.menu(for: $0) }
        let changes = ToolObservation { [weak self] in self?.refresh() }
        changes.watch(tab.store)
        changes.watch(tab.store.transcript)
        observation = changes
        refresh()
    }

    override func viewDidLayout() {
        super.viewDidLayout()
        if scrollAtLayout, table.numberOfRows > 0 {
            scrollAtLayout = false
            table.scrollRowToVisible(table.numberOfRows - 1)
        }
    }

    private var scrollAtLayout = false

    private func refresh() {
        let store = tab.store
        let new = store.pendingConversationID == nil ? store.transcript.userRows : []
        let changedConversation = conversation != store.loadedConversationID
        if changedConversation || messages.isEmpty {
            scrollAtLayout = true
        } else if messages.last?.id != new.last?.id, table.numberOfRows > 0 {
            scrollAtLayout = table.visibleRect.maxY >= table.rect(ofRow: table.numberOfRows - 1).maxY - 1
        }
        conversation = store.loadedConversationID
        messages = new
        table.apply(new.map {
            let text = $0.message.text.isEmpty ? L10n.text("用户消息") : $0.message.text
            return ToolTable.Row(id: $0.id, title: text, help: text)
        }, selection: changedConversation ? [] : nil)
        if scrollAtLayout, !table.visibleRect.isEmpty, table.numberOfRows > 0 {
            scrollAtLayout = false
            table.scrollRowToVisible(table.numberOfRows - 1)
        }
        footer.isHidden = new.isEmpty
        empty.isHidden = !new.isEmpty
        empty.stringValue = store.pendingConversationID == nil ? L10n.text("没有用户消息") : L10n.text("正在打开会话…")
        status.stringValue = L10n.text("{value} 条用户消息", new.count)
        updateButton()
    }

    private func updateButton() {
        ToolUI.availability(go, blocked: table.selection.isEmpty ? L10n.text("请先选择一条用户消息。") : nil)
    }

    private func dismissPopover() { if inPopover { workspace.outlinePopover = false } }

    private func navigate(_ id: String) {
        let store = tab.store
        guard store.pendingConversationID == nil, messages.contains(where: { $0.id == id }) else { return }
        dismissPopover()
        if id == messages.last?.id, store.loadedConversationID.map(store.device.isConversationRunning) == true {
            tab.scrollRequest &+= 1
        } else {
            tab.navigate(to: id)
        }
    }

    private func menu(for id: String?) -> NSMenu {
        let menu = NSMenu.workspace()
        let store = tab.store
        guard let id, let message = messages.first(where: { $0.id == id })?.message else {
            menu.addItem(workspace.placeMenuItem(for: .outline))
            return menu
        }
        menu.command(L10n.text("前往消息")) { [weak self] in self?.navigate(id) }
        if store.editability(of: message.id) != nil {
            menu.command(L10n.text("编辑消息…")) { [weak self] in
                self?.dismissPopover()
                self?.tab.edit(messageID: message.id)
            }
        }
        if store.canDeleteMessage(message.id) {
            menu.command(L10n.text("删除消息…")) { [weak self] in
                self?.dismissPopover()
                self?.tab.store.confirmDeleteMessage(message.id)
            }
        }
        return menu
    }
}
