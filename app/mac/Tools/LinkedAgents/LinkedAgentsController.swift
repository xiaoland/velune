import AppKit
import VeluneBindings

@MainActor final class LinkedAgentsController: NSViewController {
    private let store: ConversationStore
    private let table: ToolTable
    private let model: AgentRowsModel
    private let open: (String, LinkedConversationOpening?) -> Void
    private let preview: ((String, NSView) -> Void)?
    private let places: (() -> NSMenuItem)?
    private let inPopover: Bool
    /// Where the dock header shows the totals; without one the panel has its own line.
    private let dockSummary: ((String) -> Void)?
    private let summary = ToolUI.label(secondary: true)
    private let empty = ToolUI.label(secondary: true)
    private var loadedID: String?
    private var expanded = false
    private var observation: ToolObservation?
    private var clock: Timer?
    private var header: NSStackView?

    init(store: ConversationStore, inPopover: Bool = false, sidebar: Bool = false,
         places: (() -> NSMenuItem)? = nil, dockSummary: ((String) -> Void)? = nil,
         preview: ((String, NSView) -> Void)? = nil,
         open: @escaping (String, LinkedConversationOpening?) -> Void) {
        self.store = store
        self.open = open
        self.places = places
        self.preview = preview
        self.inPopover = inPopover
        self.dockSummary = dockSummary
        model = AgentRowsModel(store: store)
        table = ToolTable(label: L10n.text("协作 Agent"), sidebar: sidebar)
        super.init(nibName: nil, bundle: nil)
    }

    @available(*, unavailable)
    required init?(coder: NSCoder) { fatalError("init(coder:) has not been implemented") }

    /// Shows rows as the host answered them.
    func show(_ rows: AgentRows) { model.show(rows) }

    override func loadView() {
        view = NSView()
        let content = NSView()
        content.fill(with: table.scrollHost())
        empty.translatesAutoresizingMaskIntoConstraints = false
        content.addSubview(empty)
        NSLayoutConstraint.activate([
            empty.centerXAnchor.constraint(equalTo: content.centerXAnchor),
            empty.centerYAnchor.constraint(equalTo: content.centerYAnchor),
        ])
        summary.font = .monospacedDigitSystemFont(ofSize: NSFont.smallSystemFontSize, weight: .regular)
        summary.alignment = .right
        var parts: [NSView] = []
        if dockSummary == nil {
            let title: NSView = inPopover ? ToolUI.heading(L10n.text("协作 Agent")) : NSView()
            let line = ToolUI.row(title, NSView(), summary)
            line.edgeInsets = NSEdgeInsets(top: 8, left: 14, bottom: 0, right: 14)
            header = line
            parts.append(line)
        }
        let stack = ToolUI.column(parts + [content], spacing: 4)
        ToolUI.pin(stack, in: view)
        for part in parts + [content] { ToolUI.width(part, in: stack) }
        table.rowHeight = 44
        table.returnActivates = true
        table.activate = { [weak self] in self?.activate($0) }
        table.toggleDisclosure = { [weak self] in self?.activate($0) }
        table.preview = { [weak self] in self?.peek($0) }
        table.contextMenu = { [weak self] in self?.menu(for: $0) }
        table.customCell = { [weak self] row in
            guard let agent = self?.agent(row.id) else { return nil }
            let cell = AgentRowCell()
            cell.show(agent)
            return cell
        }
        table.updateCell = { [weak self] view, row in
            guard let self else { return }
            if let cell = view as? AgentRowCell, let agent = agent(row.id) { cell.show(agent) }
            else if let cell = view as? NSTableCellView { cell.textField?.stringValue = row.title }
        }
        model.changed = { [weak self] in self?.refresh() }
        let changes = ToolObservation { [weak self] in self?.refresh() }
        changes.watch(store)
        changes.watch(store.device)
        observation = changes
        model.follow()
        refresh()
    }

    override func viewDidAppear() {
        super.viewDidAppear()
        if inPopover { view.window?.makeFirstResponder(table) }
        let timer = Timer(timeInterval: 1, repeats: true) { [weak self] _ in
            MainActor.assumeIsolated { self?.tick() }
        }
        RunLoop.main.add(timer, forMode: .common)
        clock = timer
    }

    override func viewDidDisappear() {
        super.viewDidDisappear()
        clock?.invalidate()
        clock = nil
    }

    private func tick() {
        table.enumerateAvailableRowViews { row, _ in (row.view(atColumn: 0) as? AgentRowCell)?.tick() }
    }

    private let finishedID = "section:finished"

    private func agent(_ id: String) -> AgentRow? {
        model.rows?.rows.first { $0.conversationId == id }
    }

    private func refresh() {
        let changed = loadedID != store.loadedConversationID
        if changed { expanded = false; loadedID = store.loadedConversationID }
        model.observe()
        let agents = model.rows?.conversationId == store.loadedConversationID ? model.rows?.rows ?? [] : []
        var rows: [ToolTable.Row] = []
        if let parent = LinkedAgent.all(of: store).first(where: { $0.relation == .parent }) {
            rows.append(.init(id: parent.id, title: parent.title, detail: L10n.text("父会话"), symbol: "arrow.turn.left.up"))
        }
        let visible = agents.filter { $0.status == .waiting || $0.status == .running || $0.status == .unknown }
        let finished = agents.filter { $0.status == .completed || $0.status == .failed || $0.status == .cancelled }
        rows += visible.map(row)
        if !finished.isEmpty {
            rows.append(.init(id: finishedID, title: L10n.text("已结束 {value}", finished.count), disclosed: expanded))
            if expanded { rows += finished.map(row) }
        }
        table.apply(rows, selection: changed ? [] : nil)
        empty.isHidden = !rows.isEmpty
        empty.stringValue = store.pendingConversationID == nil ? L10n.text("没有协作 Agent") : L10n.text("正在打开会话…")
        if store.pendingConversationID == nil, model.rows == nil, !LinkedAgent.all(of: store).isEmpty { empty.stringValue = "" }
        let totals = model.rows?.conversationId == store.loadedConversationID ? model.rows?.summary ?? "" : ""
        summary.stringValue = totals
        header?.isHidden = !inPopover && totals.isEmpty
        dockSummary?(totals)
    }

    private func row(_ agent: AgentRow) -> ToolTable.Row {
        .init(id: agent.conversationId, title: agent.name, detail: agent.detail,
              tint: agent.status == .waiting ? NSColor.systemOrange.withAlphaComponent(0.12) : nil)
    }

    private func activate(_ id: String) {
        if id == finishedID { expanded.toggle(); refresh() }
        else { open(id, nil) }
    }

    private func peek(_ id: String) {
        if id != finishedID { preview?(id, table) }
    }

    private func menu(for id: String?) -> NSMenu? {
        let menu = NSMenu.workspace()
        guard let id, id != finishedID, table.rows.contains(where: { $0.id == id }) else {
            guard let places else { return nil }
            menu.addItem(places())
            return menu
        }
        func command(_ title: String, _ opening: LinkedConversationOpening) {
            menu.command(title) { [weak self] in self?.open(id, opening) }
        }
        command(L10n.text("在当前标签页中打开"), .currentTab)
        command(L10n.text("在新标签页中打开"), .newTab)
        menu.command(L10n.text("在弹窗中打开")) { [weak self] in self?.peek(id) }.badge = NSMenuItemBadge(string: "␣")
        command(L10n.text("在新窗口中打开"), .newWindow)
        return menu
    }
}
