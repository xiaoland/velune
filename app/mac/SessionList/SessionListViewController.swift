import AppKit
import Combine
import VeluneBindings

@MainActor final class SessionListViewController: NSViewController, NSTableViewDataSource, NSTableViewDelegate {
    let model: ConversationWindowModel
    let place: ToolPlace
    let header: SessionListHeaderView
    let scrollView = OverlayScrollView()
    let tableView = SessionListTableView()
    var list: AggregatedListModel { model.aggregated }
    private(set) var snapshot = SessionListSnapshot()
    private(set) var selection: Set<AggregatedRowID> = []
    private struct ListPresentation: Equatable {
        let preferences: ConversationBrowserPreferences
        let device: AggregatedListModel.DeviceFilter
        let archived: Bool
        let query: String
    }
    private var presentedIntent: ListPresentation?
    private var applyingSelection = false
    var rowScale = AppearancePreferences.shared.values.uiScale
    var selectedRows: [AggregatedRowID] {
        tableView.selectedRowIndexes.compactMap { item(at: $0)?.id.selection }
    }
    private var subscribed = Set<AnyCancellable>()
    private var storeWatches = Set<AnyCancellable>()
    private var windowWatches = Set<AnyCancellable>()
    private weak var followed: ConversationStore?
    private var refreshScheduled = false
    private struct EditorPosition: Equatable {
        let tab: UUID
        let address: ConversationAddress?
    }
    private var presentedEditor: EditorPosition?
    private var awaitsEditorRow = false
    private var searchTask: Task<Void, Never>?
    var revealWork: DispatchWorkItem?
    var needsReveal = false
    var visible: Bool { model.tools.showsList(at: place) }
    var draggedGroup: String?
    var draggedConversation: SessionListOrder?
    var pendingGroupMoves: [(key: String, before: String?)] = []
    lazy var menus = SessionListMenus(controller: self)
    lazy var groupDragSource = SessionListGroupDragSource(controller: self)
    #if VELUNE_DEV_CHECKS
    private(set) var structuralUpdates = 0
    var reusedCells = 0
    var reusedRows = 0
    #endif

    init(window: ConversationWindowModel, place: ToolPlace = .docked(.left), actionsInDock: Bool = false) {
        model = window
        self.place = place
        header = SessionListHeaderView(actionsInDock: actionsInDock)
        super.init(nibName: nil, bundle: nil)
    }

    @available(*, unavailable)
    required init?(coder: NSCoder) { fatalError("init(coder:) has not been implemented") }

    override func loadView() {
        let root = NSView()
        root.identifier = .init("conversation-session-list")
        tableView.controller = self
        tableView.identifier = .init("conversation-list-table")
        tableView.setAccessibilityLabel(L10n.text("边栏"))
        tableView.headerView = nil
        tableView.style = .sourceList
        tableView.backgroundColor = .clear
        tableView.usesAlternatingRowBackgroundColors = false
        tableView.intercellSpacing = .zero
        tableView.allowsMultipleSelection = true
        tableView.allowsEmptySelection = true
        tableView.columnAutoresizingStyle = .uniformColumnAutoresizingStyle
        let column = NSTableColumn(identifier: .init("conversation"))
        column.resizingMask = .autoresizingMask
        tableView.addTableColumn(column)
        tableView.dataSource = self
        tableView.delegate = self
        tableView.target = tableView
        tableView.action = #selector(SessionListTableView.click(_:))
        tableView.doubleAction = #selector(SessionListTableView.click(_:))
        tableView.setDraggingSourceOperationMask([.move, .copy], forLocal: true)
        tableView.setDraggingSourceOperationMask([], forLocal: false)
        tableView.registerForDraggedTypes([Self.groupType, Self.conversationType])
        scrollView.documentView = tableView
        scrollView.hasVerticalScroller = true
        scrollView.drawsBackground = false
        scrollView.autohidesScrollers = true
        scrollView.contentView.postsFrameChangedNotifications = true
        header.translatesAutoresizingMaskIntoConstraints = false
        scrollView.translatesAutoresizingMaskIntoConstraints = false
        root.addSubview(header)
        root.addSubview(scrollView)
        NSLayoutConstraint.activate([
            header.topAnchor.constraint(equalTo: root.topAnchor), header.leadingAnchor.constraint(equalTo: root.leadingAnchor),
            header.trailingAnchor.constraint(equalTo: root.trailingAnchor),
            scrollView.topAnchor.constraint(equalTo: header.bottomAnchor), scrollView.bottomAnchor.constraint(equalTo: root.bottomAnchor),
            scrollView.leadingAnchor.constraint(equalTo: root.leadingAnchor), scrollView.trailingAnchor.constraint(equalTo: root.trailingAnchor),
        ])
        header.searchChanged = { [weak self] text in self?.model.listSearch = text }
        header.filter.perform = { [weak self] in self?.menus.showFilter() }
        header.newConversation.perform = { [weak self] in self?.model.createConversation() }
        view = root
        bind()
    }

    override func viewDidLayout() {
        super.viewDidLayout()
        scheduleReveal()
    }

    private func bind() {
        NotificationCenter.default.publisher(for: NSView.frameDidChangeNotification, object: scrollView.contentView)
            .sink { [weak self] _ in self?.scheduleReveal() }.store(in: &subscribed)
        NotificationCenter.default.publisher(for: NSScrollView.willStartLiveScrollNotification, object: scrollView)
            .sink { [weak self] _ in self?.cancelReveal() }.store(in: &subscribed)
        list.objectWillChange.sink { [weak self] in self?.scheduleRefresh() }.store(in: &subscribed)
        list.$sections.dropFirst().sink { [weak self] sections in
            guard let self else { return }
            pendingGroupMoves.removeAll { move in
                guard let index = sections.firstIndex(where: { $0.id == move.key }) else { return true }
                let next = sections.dropFirst(index + 1).first { ConversationBrowser.orderable($0.key) }
                return next?.id == move.before
            }
        }.store(in: &subscribed)
        list.$filter.removeDuplicates().dropFirst().sink { [weak self] _ in
            self?.pendingGroupMoves = []
            self?.scheduleRefresh()
        }.store(in: &subscribed)
        list.managedConversations.sink { [weak self] result in
            guard let self else { return }
            self.setSelection(self.selection.filter { row in
                guard let device = self.list.target(for: row)?.device else {
                    return !row.belongs(to: result.deviceID, conversations: result.conversations)
                }
                return device.id != result.deviceID || !result.conversations.contains(row.conversation)
            })
        }.store(in: &subscribed)
        KeyboardShortcutSettings.shared.$changed.dropFirst().sink { [weak self] _ in self?.scheduleRefresh() }.store(in: &subscribed)
        model.$listSearch.removeDuplicates().sink { [weak self] text in self?.scheduleSearch(text) }.store(in: &subscribed)
        model.$workspace.dropFirst().sink { [weak self] _ in self?.scheduleRefresh() }.store(in: &subscribed)
        model.$tabsRevision.dropFirst().sink { [weak self] _ in self?.scheduleRefresh() }.store(in: &subscribed)
        model.toolLayouts.map { [place] in $0.showsList(at: place) }
            .removeDuplicates().sink { [weak self] open in
                self?.visibilityChanged(open)
            }.store(in: &subscribed)
        AppearancePreferences.shared.$values.map(\.uiScale).removeDuplicates().dropFirst().receive(on: RunLoop.main).sink { [weak self] scale in
            self?.applyRowScale(scale)
        }.store(in: &subscribed)
        refresh()
    }

    private func scheduleSearch(_ text: String) {
        searchTask?.cancel()
        searchTask = Task { @MainActor [weak self] in
            if !text.isEmpty {
                do { try await Task.sleep(for: .milliseconds(250)) } catch { return }
            }
            guard let self, !Task.isCancelled, model.listSearch == text else { return }
            list.setSearchText(text)
            scheduleRefresh()
        }
    }

    func scheduleRefresh() {
        guard !refreshScheduled else { return }
        refreshScheduled = true
        DispatchQueue.main.async { [weak self] in
            guard let self else { return }
            refreshScheduled = false
            refresh()
        }
    }

    private func bindDevices() {
        let current = model.focused.store
        if followed !== current {
            followed = current
            storeWatches.removeAll()
            current.selectedConversationChanges.removeDuplicates().dropFirst().sink { [weak self] _ in
                self?.scheduleRefresh()
            }.store(in: &storeWatches)
            current.objectWillChange.sink { [weak self] _ in
                self?.scheduleRefresh()
            }.store(in: &storeWatches)
        }
    }

    func refresh() {
        bindDevices()
        let blocked = list.filteredDevice.store.authenticationRunning || model.list.isShuttingDown
        tableView.isEnabled = !blocked
        #if VELUNE_DEV_CHECKS
        let started = ListIntentEvalTiming.collect ? ProcessInfo.processInfo.systemUptime : nil
        #endif
        let next = SessionListSnapshot(window: model, sections: orderedSections, key: tableView.window?.isKeyWindow == true)
        #if VELUNE_DEV_CHECKS
        let built = started.map { _ in ProcessInfo.processInfo.systemUptime }
        #endif
        header.update(text: model.listSearch, filtered: model.listBrowser.hasFilters,
            canFilter: list.filteredDevice.store.directory.preferences != nil,
            canCreate: !model.application.enabledRuntimeInstances.isEmpty)
        let intent = ListPresentation(preferences: model.listBrowser.preferences, device: list.filter,
                                      archived: list.archived, query: list.searchText)
        let replaced = presentedIntent != intent
        presentedIntent = intent
        apply(next, replacingIntent: replaced)
        #if VELUNE_DEV_CHECKS
        if let started, let built {
            ListIntentEvalTiming.refresh = ((built - started) * 1000, (ProcessInfo.processInfo.systemUptime - built) * 1000)
        }
        #endif
        let editor = EditorPosition(tab: model.focusedEditor.id,
                                    address: model.hasConversationFocus ? model.focused.store.selectedAddress : nil)
        if editor != presentedEditor {
            presentedEditor = editor
            awaitsEditorRow = editor.address != nil
        }
        if awaitsEditorRow, let row = focusedRow {
            awaitsEditorRow = false
            setSelection([row])
        }
        scheduleReveal()
    }

    var orderedSections: [AggregatedListModel.Section] {
        pendingGroupMoves.reduce(list.sections) { sections, move in
            guard let from = sections.firstIndex(where: { $0.id == move.key }) else { return sections }
            var moved = sections
            let section = moved.remove(at: from)
            moved.insert(section, at: move.before.flatMap { before in moved.firstIndex { $0.id == before } } ?? moved.count)
            return moved
        }
    }

    private func apply(_ next: SessionListSnapshot, replacingIntent: Bool) {
        let old = snapshot
        let difference = replacingIntent ? nil : next.difference(from: old)
        let structural = replacingIntent || difference?.isEmpty == false
        let viewport = tableView.visibleRect
        let visible = tableView.rows(in: viewport)
        var anchor: (index: Int, offset: CGFloat)?
        if structural, visible.location != NSNotFound {
            for index in visible.location..<min(NSMaxRange(visible), old.items.count) {
                guard case .row(let row, _) = old.items[index].content,
                      let newIndex = next.rowIndex[.row(row.id)] else { continue }
                anchor = (newIndex, tableView.rect(ofRow: index).minY - viewport.minY)
                break
            }
        }
        snapshot = next
        applyingSelection = true
        if structural {
            #if VELUNE_DEV_CHECKS
            structuralUpdates += 1
            ShellMotionUpdates.note(.list)
            #endif
            // Regrouping changes section IDs even when the selected conversations are unchanged.
            let moved = selection.map { id -> AggregatedRowID in
                guard next.rowIndex[.row(id)] == nil, let index = old.rowIndex[.row(id)],
                      case .row(let row, _) = old.items[index].content else { return id }
                return list.rowID(device: row.device, conversationID: id.conversation) ?? id
            }
            setSelection(Set(moved), updateTable: false)
            if let difference {
                let removals = difference.removals.compactMap { change in
                    if case .remove(let index, _, _) = change { return index }
                    return nil
                }
                let insertions = difference.insertions.compactMap { change in
                    if case .insert(let index, _, _) = change { return index }
                    return nil
                }
                NSAnimationContext.runAnimationGroup { context in
                    context.duration = 0
                    tableView.beginUpdates()
                    tableView.removeRows(at: IndexSet(removals), withAnimation: [])
                    tableView.insertRows(at: IndexSet(insertions), withAnimation: [])
                    tableView.endUpdates()
                }
            } else {
                tableView.reloadData()
            }
        }
        var changedHeights = IndexSet()
        let visibleRows = tableView.rows(in: tableView.visibleRect)
        for (index, item) in next.items.enumerated() where !replacingIntent {
            guard let oldIndex = old.rowIndex[item.id] else { continue }
            let previous = old.items[oldIndex]
            if item.height != previous.height { changedHeights.insert(index) }
            guard NSLocationInRange(index, visibleRows),
                  let cell = tableView.view(atColumn: 0, row: index, makeIfNecessary: false) else { continue }
            if case .row = item.content {
                // Recheck visible actions when live menu facts change without altering the row.
                configure(cell, item: item, updatingVisibleRow: true)
            } else if !item.samePresentation(as: previous) {
                configure(cell, item: item)
            }
        }
        if !changedHeights.isEmpty { tableView.noteHeightOfRows(withIndexesChanged: changedHeights) }
        if let anchor {
            let clip = scrollView.contentView
            var target = clip.bounds
            target.origin.y += tableView.rect(ofRow: anchor.index).minY - tableView.visibleRect.minY - anchor.offset
            let origin = clip.constrainBoundsRect(target).origin
            if origin != clip.bounds.origin {
                clip.scroll(to: origin)
                scrollView.reflectScrolledClipView(clip)
            }
        }
        applyingSelection = false
        updateTableSelection()
    }

    func item(at row: Int) -> SessionListSnapshot.Item? {
        snapshot.items.indices.contains(row) ? snapshot.items[row] : nil
    }

    func tableViewSelectionDidChange(_ notification: Notification) {
        guard !applyingSelection else { return }
        let ids = Set(tableView.selectedRowIndexes.compactMap { item(at: $0)?.id.selection })
        guard selection != ids else { return }
        awaitsEditorRow = false
        cancelReveal()
        setSelection(ids, updateTable: false)
    }

    func setSelection(_ ids: Set<AggregatedRowID>, updateTable: Bool = true) {
        if selection != ids {
            selection = ids
            let grouped = Dictionary(grouping: ids.compactMap { row in list.target(for: row).map { ($0.device.id, row.conversation) } }, by: { $0.0 })
            for device in list.devices {
                list.listStore(for: device).setListSelection(Set(grouped[device.id, default: []].map { $0.1 }))
            }
        }
        if updateTable { updateTableSelection() }
    }

    private func updateTableSelection() {
        let indices = IndexSet(selection.compactMap { snapshot.rowIndex[.row($0)] })
        guard indices != tableView.selectedRowIndexes else { return }
        applyingSelection = true
        tableView.selectRowIndexes(indices, byExtendingSelection: false)
        applyingSelection = false
    }

    func tableMoved() {
        windowWatches.removeAll()
        guard let window = tableView.window else {
            revealWork?.cancel()
            revealWork = nil
            return
        }
        for name in [NSWindow.didBecomeKeyNotification, NSWindow.didResignKeyNotification] {
            NotificationCenter.default.publisher(for: name, object: window).sink { [weak self] _ in
                self?.scheduleRefresh()
            }.store(in: &windowWatches)
        }
        NotificationCenter.default.publisher(for: .workspaceDockMotionEnded, object: window).sink { [weak self] _ in
            self?.scheduleReveal()
        }.store(in: &windowWatches)
        scheduleReveal()
    }
}
