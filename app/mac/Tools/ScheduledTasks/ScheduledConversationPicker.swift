import AppKit
import VeluneBindings

@MainActor final class ScheduledConversationPicker: NSViewController, NSSearchFieldDelegate {
    private let store: DeviceStore
    private let selected: (Conversation) -> Void
    private let dismiss: () -> Void
    private let search = NSSearchField()
    private let table = ToolTable(label: L10n.text("已有会话"))
    private let notice = ToolUI.label(secondary: true)
    private lazy var confirm = ToolButton(L10n.text("选择"), key: "\r") { [weak self] in
        if let self, let id = table.selection.first { choose(id) }
    }
    private var matches: [Conversation] = []
    private var task: Task<Void, Never>?

    init(store: DeviceStore, dismiss: @escaping () -> Void, selected: @escaping (Conversation) -> Void) {
        self.store = store
        self.dismiss = dismiss
        self.selected = selected
        super.init(nibName: nil, bundle: nil)
    }

    @available(*, unavailable)
    required init?(coder: NSCoder) { fatalError("init(coder:) has not been implemented") }
    deinit { task?.cancel() }

    override func loadView() {
        view = NSView()
        search.placeholderString = L10n.text("搜索标题或目录")
        search.delegate = self
        search.setAccessibilityLabel(L10n.text("搜索会话标题或目录"))
        let scroll = table.scrollHost()
        let footer = ToolUI.row(notice, NSView(), ToolButton(L10n.text("取消"), key: "\u{1b}", perform: dismiss), confirm)
        let stack = ToolUI.column([ToolUI.heading(L10n.text("选择已有会话")), search, scroll, footer])
        ToolUI.pin(stack, in: view, inset: 15)
        for child in [search, scroll, footer] { ToolUI.width(child, in: stack) }
        table.activate = { [weak self] in self?.choose($0) }
        table.selectionChanged = { [weak self] in self?.updateSelection() }
        display(store.conversations)
    }

    func controlTextDidChange(_ notification: Notification) {
        task?.cancel()
        let query = search.stringValue.trimmingCharacters(in: .whitespacesAndNewlines)
        if query.isEmpty { display(store.conversations); return }
        display([])
        guard (search.currentEditor() as? NSTextView)?.hasMarkedText() != true else {
            notice.stringValue = ""
            return
        }
        guard let transport = store.transport else { notice.stringValue = L10n.text("暂时无法连接设备。"); return }
        notice.stringValue = L10n.text("正在搜索…")
        task = Task { [weak self] in
            do { try await Task.sleep(for: .milliseconds(250)) } catch { return }
            for _ in 0..<2 {
                let result = await transport.searchConversationsAsync(query)
                guard let self, !Task.isCancelled else { return }
                switch result {
                case .success(let value):
                    display(value.conversations.map(BindingMapping.listed), partial: value.coverage.isPartial)
                    guard value.coverage.hasPendingHistory else { return }
                case .failure(let error):
                    notice.stringValue = AppProblem.failure(error, source: L10n.text("定时任务")).localizedDetail
                    notice.toolTip = notice.stringValue
                    return
                }
            }
        }
    }

    private func display(_ values: [Conversation], partial: Bool = false) {
        notice.toolTip = nil
        matches = values.filter { $0.parentConversationID == nil }
        notice.stringValue = partial ? L10n.text("搜索结果不完整") : matches.isEmpty ? L10n.text("没有匹配的会话") : ""
        table.apply(matches.map { conversation in
            .init(id: conversation.id, title: conversation.title, detail: conversation.cwd,
                  trailing: store.runtimeInstances.first { $0.id == conversation.runtimeID }?.name)
        })
        updateSelection()
    }

    private func updateSelection() {
        ToolUI.availability(confirm, blocked: table.selection.isEmpty ? L10n.text("请先选择一个会话。") : nil)
    }

    private func choose(_ id: String) {
        guard let value = matches.first(where: { $0.id == id }) else { return }
        dismiss()
        selected(value)
    }
}
