import AppKit
import Combine
import VeluneBindings

@MainActor final class PaletteController: NSViewController {
    let input: PaletteTextField
    private let windowModel: ConversationWindowModel
    private let mode: PaletteMode
    private let table: ToolTable
    private let empty = ToolUI.label(secondary: true, lines: 2)
    private let appearance = AppearancePreferences.shared
    private var observation: ToolObservation?
    private var commandObservation: ToolObservation?
    private var commandTabID: UUID?
    private var items: [PaletteItem] = []
    private var query = ""
    private var searchTask: Task<Void, Never>?
    private weak var indexDevice: DeviceStore?
    private var indexQuery: String?
    private var indexResult: Result<ConversationSearch, Error>?
    private var link: PaletteConversationLink?
    private var linked: [PaletteItem]?
    private var resultsHeight: NSLayoutConstraint?
    private var viewportObservation: AnyCancellable?
    private weak var stack: NSStackView?
    var sizeChanged: (() -> Void)?

    init(window: ConversationWindowModel, mode: PaletteMode) {
        windowModel = window
        self.mode = mode
        input = PaletteTextField(prompt: mode.prompt)
        table = ToolTable(label: mode.prompt)
        super.init(nibName: nil, bundle: nil)
    }

    @available(*, unavailable)
    required init?(coder: NSCoder) { fatalError("init(coder:) has not been implemented") }

    deinit { searchTask?.cancel() }

    override func loadView() {
        let container = NSBox()
        container.boxType = .custom
        container.cornerRadius = 10
        container.borderColor = .separatorColor
        container.fillColor = .windowBackgroundColor
        container.contentViewMargins = .zero
        view = container

        let scroll = table.scrollHost()
        scroll.drawsBackground = false
        // A legacy scroller paints its own opaque track, which shows as a white strip on the panel.
        scroll.scrollerStyle = .overlay
        scroll.contentView.postsFrameChangedNotifications = true
        viewportObservation = NotificationCenter.default.publisher(for: NSView.frameDidChangeNotification, object: scroll.contentView)
            .sink { [weak self] _ in self?.revealSelection() }
        table.backgroundColor = .clear
        table.inlineDetail = true
        let search = ToolUI.row(input)
        search.edgeInsets = NSEdgeInsets(top: 0, left: 14, bottom: 0, right: 14)
        let stack = ToolUI.column([search, scroll, empty], spacing: 5)
        stack.edgeInsets = NSEdgeInsets(top: 10, left: 0, bottom: 10, right: 0)
        self.stack = stack
        ToolUI.pin(stack, in: container.contentView!)
        for child in [search, scroll, empty] { ToolUI.width(child, in: stack) }
        resultsHeight = scroll.heightAnchor.constraint(equalToConstant: 34)
        resultsHeight?.priority = .defaultLow
        resultsHeight?.isActive = true
        empty.alignment = .center
        input.changed = { [weak self] in self?.setQuery($0) }
        input.move = { [weak self] in self?.move($0) }
        input.run = { [weak self] in self?.run(newTab: $0) }
        input.cancel = { [weak windowModel] in windowModel?.closePalette() }
        if mode == .conversations {
            input.focusResults = { [weak table] in
                guard let table, let window = table.window, table.selectedRow >= 0,
                      window.makeFirstResponder(table) else { return false }
                return window.firstResponder === table
            }
            table.tabFocus = { [weak input] in
                guard let input else { return false }
                return input.window?.makeFirstResponder(input) == true
            }
            table.preview = { [weak self] id in
                guard let self, let preview = items.first(where: { $0.id == id })?.preview,
                      let host = ChildPanel.commandWindow(for: table.window) else { return }
                if host !== table.window {
                    windowModel.closePalette()
                    if let origin = host.focusedControl ?? host.contentView { preview(origin) }
                } else {
                    preview(table)
                }
            }
            table.returnActivates = true
            table.activate = { [weak self] _ in self?.run(newTab: false) }
        }
        table.action = #selector(clicked)
        table.target = self
        table.doubleAction = nil

        let changes = ToolObservation { [weak self] in self?.refresh() }
        changes.watch(windowModel)
        changes.watch(appearance)
        changes.watch(KeyboardShortcutSettings.shared)
        observation = changes
        refresh(initial: true)
    }

    private func setQuery(_ text: String) {
        guard text != query else { return }
        query = text
        refresh(resetSelection: true)
    }

    private func refresh(initial: Bool = false, resetSelection: Bool = false) {
        let tab = windowModel.commandTab
        if commandTabID != tab.id {
            commandTabID = tab.id
            let changes = ToolObservation { [weak self] in self?.refresh() }
            changes.watch(tab.store)
            changes.watch(tab.store.device)
            changes.watch(windowModel.composer(for: tab))
            changes.watch(windowModel.aggregated)
            commandObservation = changes
        }

        updateIndexedSearch()
        let selected = table.selection.first
        let all = windowModel.paletteItems(mode)
        if query.isEmpty {
            items = all
        } else if let link {
            items = linked ?? windowModel.linkedPaletteItems(link)
        } else {
            var found: [PaletteItem] = []
            if case .success(let matches) = indexResult {
                found = windowModel.conversationPaletteItems(matches.conversations.filter { $0.group != nil }.map(BindingMapping.listed))
            }
            let known = Set(all.map(\.id)), indexed = Set(found.map(\.id))
            items = (all + found.filter { !known.contains($0.id) }).enumerated().compactMap { index, item -> (Int, Int, PaletteItem)? in
                let fields = [item.title] + item.aliases + (item.detail.map { [$0] } ?? [])
                let score = FuzzyMatch.score(query, fields) ?? item.path.flatMap { FuzzyMatch.contiguous(query, $0) }
                // The index also reads message text, so its hits stay even when nothing shown here matches.
                return (score ?? (indexed.contains(item.id) ? Int.min : nil)).map { ($0, index, item) }
            }.sorted { lhs, rhs in
                lhs.0 == rhs.0 ? lhs.1 < rhs.1 : lhs.0 > rhs.0
            }.map(\.2)
        }

        let choice = initial ? items.first(where: \.checked)?.id : resetSelection ? nil : selected
        let id = choice.flatMap { selected in items.first { $0.id == selected }?.id } ?? items.first?.id
        let size = appearance.values.uiScale
        input.configure(text: query, fontSize: 18 * size)
        table.reservesCheckmark = all.contains(where: \.checked)
        table.rowHeight = 32 * size
        table.apply(items.map { item in
            ToolTable.Row(id: item.id, title: item.title, detail: item.detail, trailing: item.shortcut,
                          symbol: item.checked ? "checkmark" : nil, muted: !item.enabled, help: item.help)
        }, selection: id.map { [$0] } ?? [])
        if !items.isEmpty {
            resultsHeight?.constant = table.rect(ofRow: min(12, items.count) - 1).maxY
        }
        table.enclosingScrollView?.isHidden = items.isEmpty
        if case .success(let matches) = indexResult, matches.coverage.isPartial {
            empty.isHidden = false
            empty.stringValue = L10n.text("搜索结果不完整")
        } else {
            empty.isHidden = !items.isEmpty
            empty.stringValue = emptyMessage
        }
        if initial || resetSelection || selected != id { revealSelection() }
        sizeChanged?()
    }

    func preferredHeight(width: CGFloat) -> CGFloat {
        guard let stack, let box = view as? NSBox else { return view.fittingSize.height }
        empty.preferredMaxLayoutWidth = max(1, width - 2 * box.borderWidth)
        let visible = stack.arrangedSubviews.filter { !$0.isHidden }
        let heights = visible.map { child in
            child === table.enclosingScrollView ? (resultsHeight?.constant ?? 0) : child.fittingSize.height
        }
        return heights.reduce(0, +) + CGFloat(max(0, visible.count - 1)) * stack.spacing
            + stack.edgeInsets.top + stack.edgeInsets.bottom + 2 * box.borderWidth
    }

    private var emptyMessage: String {
        switch mode {
        case .commands: return L10n.text("没有匹配的命令")
        case .conversations:
            if let indexQuery {
                if case .failure(let error) = indexResult { return AppProblem.failure(error, source: L10n.text("搜索会话")).localizedDetail }
                if indexResult == nil, linked == nil, indexDevice?.transport != nil, !indexQuery.isEmpty { return L10n.text("正在搜索会话…") }
            }
            return L10n.text("没有匹配的会话")
        default: return L10n.text("没有可选的项")
        }
    }

    private func updateIndexedSearch() {
        let device = windowModel.list.device
        let text = query.trimmingCharacters(in: .whitespacesAndNewlines)
        let requested = mode == .conversations && !text.isEmpty ? text : nil
        guard requested != indexQuery || device !== indexDevice else { return }
        searchTask?.cancel()
        indexDevice = device
        indexQuery = requested
        indexResult = nil
        linked = nil
        link = requested.flatMap(PaletteConversationLink.init)
        if let link {
            guard windowModel.linkedPaletteItems(link).isEmpty else { return }
            searchTask = Task { [weak self] in
                let found = await self?.windowModel.findLinkedConversation(link) ?? []
                guard !Task.isCancelled, let self, self.link == link else { return }
                linked = found
                refresh()
            }
            return
        }
        guard let requested, let transport = device.transport else { return }
        searchTask = Task { [weak self] in
            do { try await Task.sleep(for: .milliseconds(250)) } catch { return }
            for _ in 0..<2 {
                let result = await transport.searchConversationsAsync(requested)
                guard !Task.isCancelled, let self, indexQuery == requested, indexDevice === device else { return }
                indexResult = result
                refresh()
                guard case .success(let found) = result, found.coverage.hasPendingHistory else { return }
            }
        }
    }

    private func move(_ step: Int) {
        guard !items.isEmpty else { return }
        let current = max(table.selectedRow, 0)
        let next = (current + step + items.count) % items.count
        table.selectRowIndexes(IndexSet(integer: next), byExtendingSelection: false)
        revealSelection()
    }

    private func revealSelection() {
        if table.selectedRow >= 0 { table.scrollRowToVisible(table.selectedRow) }
    }

    private func run(newTab: Bool, row: Int? = nil) {
        let index = row ?? table.selectedRow
        guard items.indices.contains(index) else { return }
        let item = items[index]
        guard item.enabled else { NSSound.beep(); return }
        guard windowModel.preparePaletteExecution() else { return }
        item.run(newTab)
        setQuery("")
    }

    @objc private func clicked() {
        guard table.clickedRow >= 0 else { return }
        run(newTab: NSEvent.modifierFlags.contains(.command), row: table.clickedRow)
        if windowModel.palette == mode { view.window?.makeFirstResponder(input) }
    }
}
