import AppKit
import VeluneBindings

@MainActor final class ScheduledHistoryController: NSViewController {
    private let store: DeviceStore
    private let zone: String
    private var runs: [ScheduledRun] = []
    private let table = ToolTable(label: L10n.text("最近运行"))
    private let detail = ToolUI.label(secondary: true, lines: 0)
    private lazy var open = ToolButton(L10n.text("打开结果")) { [weak self] in
        if let self, let id = selected?.conversationId { store.showConversation(id) }
    }
    private var selected: ScheduledRun? { runs.first { $0.id == table.selection.first } }

    init(store: DeviceStore, zone: String) {
        self.store = store
        self.zone = zone
        super.init(nibName: nil, bundle: nil)
    }

    @available(*, unavailable)
    required init?(coder: NSCoder) { fatalError("init(coder:) has not been implemented") }

    override func loadView() {
        let scroll = table.scrollHost()
        scroll.heightAnchor.constraint(equalToConstant: 135).isActive = true
        let footer = ToolUI.row(detail, NSView(), open)
        let stack = ToolUI.column([scroll, footer])
        view = stack
        ToolUI.width(scroll, in: stack)
        ToolUI.width(footer, in: stack)
        table.selectionChanged = { [weak self] in self?.refreshDetail() }
        table.preview = { [weak self] id in
            guard let self, let result = runs.first(where: { $0.id == id })?.conversationId else { return }
            AuxiliaryWindowController.previewConversation(store.address(of: result), from: table)
        }
        table.activate = { [weak self] id in
            guard let self, let result = runs.first(where: { $0.id == id })?.conversationId else { return }
            store.showConversation(result)
        }
        render()
    }

    func apply(_ values: [ScheduledRun]) {
        runs = values
        if isViewLoaded { render() }
    }

    private func render() {
        table.apply(runs.map { .init(id: $0.id, title: scheduleDate($0.dueAtUnixMs, zone: zone),
                                     detail: $0.cwd, trailing: $0.phase.title, help: $0.detail.map(L10n.diagnostic)) })
        refreshDetail()
    }

    private func refreshDetail() {
        detail.stringValue = selected?.detail.map(L10n.diagnostic) ?? (runs.isEmpty ? L10n.text("尚未运行") : L10n.text("显示本设备最近 200 次运行中的记录。"))
        detail.isSelectable = true
        open.title = selected?.phase == .outcomeUnknown ? L10n.text("查看会话核查") : L10n.text("打开结果")
        open.isEnabled = selected?.conversationId != nil
    }
}
