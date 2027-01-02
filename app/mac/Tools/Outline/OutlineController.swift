import AppKit
import VeluneTranscriptModel

@MainActor final class OutlineController: NSViewController {
    private let workspace: ConversationWindowModel
    private let tab: ConversationTab
    private let inPopover: Bool
    private let list: OutlineListView
    private var table: ToolTable { list.table }
    private let onDismiss: (() -> Void)?
    private lazy var footer = ToolUI.row(status, NSView(), go)
    private lazy var status = ToolUI.label(secondary: true)
    private var observation: ToolObservation?
    private var messages: [TranscriptRow] = []
    private var conversation: String?
    private lazy var go = ToolButton(L10n.text("前往")) { [weak self] in
        if let self, let id = table.selection.first { navigate(id) }
    }

    init(window: ConversationWindowModel, tab: ConversationTab, inPopover: Bool, sidebar: Bool, onDismiss: (() -> Void)? = nil) {
        workspace = window
        self.tab = tab
        self.inPopover = inPopover
        self.onDismiss = onDismiss
        list = OutlineListView(sidebar: sidebar)
        super.init(nibName: nil, bundle: nil)
    }

    @available(*, unavailable)
    required init?(coder: NSCoder) { fatalError("init(coder:) has not been implemented") }

    override func loadView() {
        if inPopover {
            view = list
        } else {
            view = NSView()
            footer.edgeInsets = NSEdgeInsets(top: 0, left: 14, bottom: 0, right: 10)
            let stack = ToolUI.column([list, footer])
            stack.edgeInsets = NSEdgeInsets(top: 0, left: 0, bottom: 8, right: 0)
            ToolUI.pin(stack, in: view)
            ToolUI.width(list, in: stack)
            ToolUI.width(footer, in: stack)
            table.selectionChanged = { [weak self] in self?.updateButton() }
        }
        table.singleClickActivates = inPopover
        list.loadOlder = { [weak tab] in tab?.store.loadOlderHistory() }
        table.activate = { [weak self] in self?.navigate($0) }
        table.contextMenu = { [weak self] in self?.menu(for: $0) }
        let changes = ToolObservation { [weak self] in self?.refresh() }
        changes.watch(tab.store)
        changes.watch(tab.store.transcript)
        observation = changes
        refresh()
    }

    override func viewDidAppear() {
        super.viewDidAppear()
        list.allowsAutomaticLoading = true
        refresh()
    }

    override func viewWillDisappear() {
        super.viewWillDisappear()
        stopAutomaticLoading()
    }

    func stopAutomaticLoading() { list.allowsAutomaticLoading = false }

    private func refresh() {
        let store = tab.store
        let opening = store.pendingConversationID != nil
        let new = opening ? [] : store.transcript.userRows
        let changedConversation = conversation != store.loadedConversationID
        conversation = store.loadedConversationID
        messages = new
        list.apply(new.map { OutlineListView.row($0) }, earlier: opening ? nil : store.olderHistory,
                   opening: opening, reset: changedConversation,
                   readingID: tab.reading.table.outlineReadingID)
        guard !inPopover else { return }
        footer.isHidden = new.isEmpty
        status.isHidden = opening || store.olderHistory != nil
        status.stringValue = status.isHidden ? "" : L10n.text("{value} 条用户消息", new.count)
        updateButton()
    }

    private func updateButton() {
        ToolUI.availability(go, blocked: table.selection.isEmpty ? L10n.text("请先选择一条用户消息。") : nil)
    }

    private func dismissPopover() {
        guard inPopover else { return }
        stopAutomaticLoading()
        if let onDismiss { onDismiss() }
        else { workspace.outlinePopover = false }
    }

    private func navigate(_ id: String) {
        let store = tab.store
        guard store.pendingConversationID == nil, messages.contains(where: { $0.id == id }) else { return }
        dismissPopover()
        tab.navigate(to: id)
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
