import UIKit
import Combine

/// The conversation list: groups of rows from every shown device, as the Mac
/// lists them. Values flow one way: the lists publish, this builds a snapshot
/// of what each row shows, and only rows whose values changed are redrawn.
@MainActor
final class SidebarViewController: UIViewController {
    private typealias Item = SidebarSnapshot.Item

    private let controller: WorkspaceController
    private let lists: DeviceLists
    private var collectionView: UICollectionView!
    private var dataSource: UICollectionViewDiffableDataSource<String, Item>!
    private var subscriptions = Set<AnyCancellable>()
    private var presentation = SidebarSnapshot()
    private var snapshotRevision = 0
    private var scheduled = false
    private var choosing = false
    private var chosen: [ConversationTarget: DeviceRow] = [:]
    private var lastSelectedRow: SidebarRowID?
    private var focusedItem: Item?
    private var keyboardMenu: UIMenu?
    private lazy var editMenu = UIEditMenuInteraction(delegate: self)
    private lazy var selectionItem = UIBarButtonItem(
        image: UIImage(systemName: "checkmark.circle"),
        primaryAction: UIAction { [weak self] _ in self?.toggleSelection() })
    private lazy var batchItem = UIBarButtonItem(
        image: UIImage(systemName: "ellipsis.circle"),
        menu: UIMenu(children: [UIDeferredMenuElement.uncached { [weak self] complete in
            guard let self else { return complete([]) }
            complete(self.rowMenu(self.selection).children)
        }]))

    private let placeholder = UILabel()
    private let searchController = UISearchController(searchResultsController: nil)
    private lazy var dockControls = SidebarDockControls(
        searchChanged: { [weak self] in self?.setQuery($0) }, performPrimary: { [weak self] in
            guard let self else { return }
            if choosing { toggleSelection() } else { controller.perform(.newConversation) }
        })
    private(set) var usesDockHeader = false
    /// One color for the list, its footer and the column around it. The
    /// sidebar list appearance only applies its own color to the list view.
    static let background = UIColor.secondarySystemBackground
    private lazy var options = UIBarButtonItem(image: UIImage(systemName: "line.3.horizontal.decrease"),
                                               menu: SidebarOptionsMenu.make(controller: controller))
    private lazy var create = UIBarButtonItem(image: UIImage(systemName: SidebarDockControls.createSymbol), primaryAction: UIAction { [weak controller] _ in
        controller?.perform(.newConversation)
    })

    init(controller: WorkspaceController) {
        self.controller = controller
        lists = controller.lists
        super.init(nibName: nil, bundle: nil)
    }
    required init?(coder: NSCoder) { fatalError() }

    override func viewDidLoad() {
        super.viewDidLoad()
        navigationItem.largeTitleDisplayMode = .never
        configureSearch()
        configureList()
        attachStatusBar()
        configureBars()
        lists.objectWillChange.sink { [weak self] _ in self?.scheduleReload() }.store(in: &subscriptions)
        controller.windowStore.objectWillChange.sink { [weak self] _ in self?.scheduleReload() }.store(in: &subscriptions)
        controller.$sidebarCommandRequest.receive(on: DispatchQueue.main).sink { [weak self] command in
            guard let self, let command, self.viewIfLoaded?.window != nil else { return }
            switch command {
            case .selectSidebarRows: self.toggleSelection()
            case .sidebarActions: self.showKeyboardMenu()
            default: break
            }
        }.store(in: &subscriptions)
        reload()
    }

    // MARK: Layout

    private func configureList() {
        var configuration = UICollectionLayoutListConfiguration(appearance: .sidebar)
        configuration.showsSeparators = false
        configuration.trailingSwipeActionsConfigurationProvider = { [weak self] path in self?.swipeActions(path) }
        let layout = UICollectionViewCompositionalLayout.list(using: configuration)
        let list = SidebarCommandList(frame: view.bounds, collectionViewLayout: layout)
        list.backgroundColor = Self.background
        list.selectionFollowsFocus = true
        list.currentSelection = { [weak self] in self?.selection ?? SidebarSelection([]) }
        list.deleteSelection = { [weak self] selection in self?.confirmDelete(selection) }
        collectionView = list
        collectionView.autoresizingMask = [.flexibleWidth, .flexibleHeight]
        collectionView.delegate = self
        collectionView.dragDelegate = self
        collectionView.dropDelegate = self
        collectionView.dragInteractionEnabled = true
        collectionView.addInteraction(editMenu)
        collectionView.allowsSelectionDuringEditing = true
        collectionView.allowsMultipleSelectionDuringEditing = true
        collectionView.allowsFocusDuringEditing = true
        collectionView.keyboardDismissMode = .onDrag

        // Header items keep stable identities through reordering and can be
        // reconfigured when a folded group's signals change without any rows.
        let headerRegistration = UICollectionView.CellRegistration<WorkspacePointerCell, String> { [weak self] cell, _, id in
            guard let display = self?.presentation.headers[id] else { return }
            SidebarCells.header(cell, display)
        }
        let rowRegistration = UICollectionView.CellRegistration<SidebarRowCell, SidebarRowID> { [weak self] cell, _, id in
            guard let display = self?.presentation.displays[id] else { return }
            let retry = self?.presentation.rows[id].flatMap { row in row.row.browser.retryManagement(id.conversation) }
            SidebarCells.row(cell, id: id, display: display, toggleFork: { [weak self] in self?.toggleFork(id) }, retryManagement: retry)
        }
        let noticeRegistration = UICollectionView.CellRegistration<WorkspacePointerCell, SidebarNotice.ID> { [weak self] cell, _, id in
            guard let notice = self?.presentation.notices[id] else { return }
            SidebarCells.notice(cell, notice)
        }
        dataSource = UICollectionViewDiffableDataSource(collectionView: collectionView) { view, path, item in
            switch item {
            case .header(let id): view.dequeueConfiguredReusableCell(using: headerRegistration, for: path, item: id)
            case .row(let id): view.dequeueConfiguredReusableCell(using: rowRegistration, for: path, item: id)
            case .notice(let id): view.dequeueConfiguredReusableCell(using: noticeRegistration, for: path, item: id)
            }
        }
        placeholder.font = .preferredFont(forTextStyle: .subheadline)
        placeholder.textColor = .secondaryLabel
        placeholder.textAlignment = .center
        placeholder.numberOfLines = 0
        collectionView.backgroundView = placeholder
    }

    private func attachStatusBar() {
        let bar = SidebarStatusBar(controller: controller)
        view.backgroundColor = Self.background
        bar.translatesAutoresizingMaskIntoConstraints = false
        view.addSubview(bar)
        dockControls.isHidden = !usesDockHeader
        let body = UIStackView(arrangedSubviews: [dockControls, collectionView])
        body.axis = .vertical
        body.translatesAutoresizingMaskIntoConstraints = false
        view.addSubview(body)
        NSLayoutConstraint.activate([
            bar.leadingAnchor.constraint(equalTo: view.leadingAnchor),
            bar.trailingAnchor.constraint(equalTo: view.trailingAnchor),
            bar.bottomAnchor.constraint(equalTo: view.keyboardLayoutGuide.topAnchor),
            body.leadingAnchor.constraint(equalTo: view.leadingAnchor),
            body.trailingAnchor.constraint(equalTo: view.trailingAnchor),
            body.topAnchor.constraint(equalTo: view.topAnchor),
            body.bottomAnchor.constraint(equalTo: bar.topAnchor),
        ])
    }

    private func configureSearch() {
        searchController.obscuresBackgroundDuringPresentation = false
        searchController.searchBar.placeholder = L10n.text("搜索会话")
        searchController.searchResultsUpdater = self
        navigationItem.searchController = usesDockHeader ? nil : searchController
        navigationItem.hidesSearchBarWhenScrolling = false
    }

    private var selection: SidebarSelection {
        if choosing { return SidebarSelection(Array(chosen.values)).latest ?? SidebarSelection([]) }
        let selected = collectionView.indexPathsForSelectedItems ?? []
        return SidebarSelection(selected.compactMap { path in
            guard case .row(let id) = dataSource.itemIdentifier(for: path) else { return nil }
            return presentation.rows[id]?.row
        })
    }

    private func toggleSelection() {
        choosing.toggle()
        chosen.removeAll()
        collectionView.isEditing = choosing
        collectionView.selectionFollowsFocus = !choosing
        collectionView.dragInteractionEnabled = !choosing
        collectionView.indexPathsForSelectedItems?.forEach { collectionView.deselectItem(at: $0, animated: false) }
        let items = choosing ? [batchItem, selectionItem] : [options, create]
        if UIDevice.current.userInterfaceIdiom == .pad {
            navigationItem.trailingItemGroups = [UIBarButtonItemGroup(barButtonItems: items, representativeItem: nil)]
        } else {
            navigationItem.rightBarButtonItems = Array(items.reversed())
        }
        selectionItem.image = UIImage(systemName: choosing ? "checkmark" : "checkmark.circle")
        selectionItem.accessibilityLabel = choosing ? L10n.text("完成") : WorkspaceCommand.selectSidebarRows.title
        updateDockControls()
        syncSelection()
    }

    private func configureBars() {
        selectionItem.accessibilityLabel = WorkspaceCommand.selectSidebarRows.title
        batchItem.accessibilityLabel = WorkspaceCommand.sidebarActions.title
        options.accessibilityLabel = L10n.text("会话列表选项")
        create.accessibilityLabel = L10n.text("新建会话")
        guard UIDevice.current.userInterfaceIdiom == .pad else {
            navigationItem.titleMenuProvider = { [weak controller] _ in
                controller.map { SidebarOptionsMenu.deviceMenu(controller: $0) }
            }
            navigationItem.rightBarButtonItems = [create, options]
            return
        }
        navigationItem.title = ToolWindowKind.list.title
        navigationItem.preferredSearchBarPlacement = .stacked
        navigationItem.style = .browser
        navigationItem.trailingItemGroups = [UIBarButtonItemGroup(barButtonItems: [options, create], representativeItem: nil)]
    }

    private var filterValue: String? {
        let store = controller.windowStore
        if UIDevice.current.userInterfaceIdiom == .pad, store.filter != nil { return store.filterTitle }
        return lists.hasFilters ? L10n.text("已筛选") : nil
    }

    // MARK: Data

    private func scheduleReload() {
        guard !scheduled else { return }
        scheduled = true
        DispatchQueue.main.async { [weak self] in
            self?.scheduled = false
            self?.reload()
        }
    }

    private var appliedGrouping: ConversationBrowserGrouping?

    private func reload() {
        let value = filterValue
        if options.accessibilityValue != value {
            options.image = SidebarDockControls.filterImage(active: value != nil)
            options.accessibilityValue = value
        }
        if UIDevice.current.userInterfaceIdiom != .pad, navigationItem.title != controller.windowStore.filterTitle {
            navigationItem.title = controller.windowStore.filterTitle
        }
        let canCreate = controller.canPerform(.newConversation)
        if create.isEnabled != canCreate { create.isEnabled = canCreate }
        updateDockControls()
        if choosing {
            let visiblePeers = Set(lists.visible.map(\.peer))
            chosen = chosen.filter { target, row in
                visiblePeers.contains(target.peer) && row.browser.listed(row.listed.conversation.id) != nil
            }
        }
        let grouping = lists.presentationPreference?.grouping
        let regrouping = grouping != appliedGrouping
        appliedGrouping = grouping
        let next = SidebarSnapshot(lists: lists)
        let changes = next.changes(from: presentation)
        presentation = next
        if let snapshot = changes {
            let anchor = regrouping ? nil : snapshotAnchor(for: next)
            snapshotRevision += 1
            let revision = snapshotRevision
            dataSource.apply(snapshot, animatingDifferences: view.window != nil && !regrouping && anchor == nil) { [weak self] in
                guard let self, self.snapshotRevision == revision else { return }
                if let anchor, let path = self.dataSource.indexPath(for: anchor.item) {
                    self.collectionView.layoutIfNeeded()
                    if let attributes = self.collectionView.layoutAttributesForItem(at: path) {
                        let offset = CGPoint(x: self.collectionView.contentOffset.x, y: attributes.frame.minY - anchor.offset)
                        if offset != self.collectionView.contentOffset { self.collectionView.setContentOffset(offset, animated: false) }
                    }
                }
                self.syncSelection()
            }
        } else {
            syncSelection()
        }
        updatePlaceholder(empty: presentation.snapshot.numberOfItems == 0)
        selectionItem.isEnabled = choosing || !presentation.rows.isEmpty
        updateKeyboardEligibility()
    }

    private func snapshotAnchor(for next: SidebarSnapshot) -> (item: Item, offset: CGFloat)? {
        guard collectionView.contentOffset.y > -collectionView.adjustedContentInset.top,
              !collectionView.isTracking, !collectionView.isDecelerating else { return nil }
        for path in collectionView.indexPathsForVisibleItems.sorted() {
            guard let item = dataSource.itemIdentifier(for: path), case .row(let id) = item,
                  next.rows[id] != nil, let attributes = collectionView.layoutAttributesForItem(at: path) else { continue }
            return (item, attributes.frame.minY - collectionView.contentOffset.y)
        }
        return nil
    }

    private func updatePlaceholder(empty: Bool) {
        guard empty else { placeholder.text = nil; return }
        if lists.searching {
            placeholder.text = L10n.text("没有匹配的会话")
        } else {
            placeholder.text = L10n.text("没有会话")
        }
    }

    private func syncSelection() {
        if choosing {
            // Keep selections by target while a group or fork is hidden.
            var restored = Set<ConversationTarget>()
            for item in dataSource.snapshot().itemIdentifiers {
                guard case .row(let id) = item, let row = presentation.rows[id]?.row, let path = dataSource.indexPath(for: item) else { continue }
                if chosen[row.target] != nil, restored.insert(row.target).inserted {
                    collectionView.selectItem(at: path, animated: false, scrollPosition: [])
                } else if collectionView.indexPathsForSelectedItems?.contains(path) == true {
                    collectionView.deselectItem(at: path, animated: false)
                }
            }
            updateBatchItem()
            updateKeyboardEligibility()
            return
        }
        let target = controller.windowStore.selected
        let preferred = lastSelectedRow.flatMap { id in presentation.rows[id]?.row.target == target ? Item.row(id) : nil }
        let item = preferred ?? dataSource.snapshot().itemIdentifiers.first { item in
            guard case .row(let id) = item else { return false }
            return presentation.rows[id]?.row.target == target
        }
        let path = item.flatMap(dataSource.indexPath(for:))
        for selected in collectionView.indexPathsForSelectedItems ?? [] where selected != path {
            collectionView.deselectItem(at: selected, animated: false)
        }
        if let path, collectionView.indexPathsForSelectedItems?.contains(path) != true {
            collectionView.selectItem(at: path, animated: false, scrollPosition: [])
        }
        updateKeyboardEligibility()
    }

    private func updateBatchItem() {
        let count = selection.rows.count
        batchItem.isEnabled = count > 0
        batchItem.accessibilityValue = L10n.text("{value} 个会话", count)
        batchItem.title = count > 0 ? L10n.text("{value} 个会话", count) : WorkspaceCommand.sidebarActions.title
    }

    private func openSideChat(_ id: SidebarRowID) {
        guard let (row, side) = presentation.sideChat(id),
              let host = controller.presenter, host.presentedViewController == nil else { return }
        controller.presentSideChat(side, row: row, from: host)
    }


    // MARK: Actions

    private func swipeActions(_ path: IndexPath) -> UISwipeActionsConfiguration? {
        guard !choosing, case .row(let id) = dataSource.itemIdentifier(for: path), let row = presentation.rows[id]?.row else { return nil }
        let selection = SidebarSelection([row])
        let actions = selection.organization.map { action in
            let item = UIContextualAction(style: .normal, title: action.title) { _, _, done in done(selection.perform(action)) }
            item.backgroundColor = action == .archive || action == .unarchive ? .systemIndigo : .systemBlue
            item.image = UIImage(systemName: action.symbol)
            return item
        }
        guard !actions.isEmpty else { return nil }
        let configuration = UISwipeActionsConfiguration(actions: actions)
        configuration.performsFirstActionWithFullSwipe = false
        return configuration
    }

    private func toggleFork(_ id: SidebarRowID) {
        guard let fork = presentation.rows[id]?.fork, fork.hasChildren, !fork.autoExpanded else { return }
        lists.setForkCollapsed(fork.collapseKey, fork.expanded)
    }

    private func groupMenu(_ id: String) -> UIMenu? {
        guard let section = presentation.sections.first(where: { $0.id == id }) else { return nil }
        var items: [UIMenuElement] = []
        let sources = section.sources
        if let source = sources.first, sources.count == 1, section.key.isOrderable,
           source.browser.isAvailable() {
            let harnesses = source.browser.enabledHarnesses
            let matchingHarnesses = if case .runtime(let id) = section.key { harnesses.filter { $0.id == id } } else { harnesses }
            if source.browser.canCreate, !matchingHarnesses.isEmpty {
                items.append(UIAction(title: L10n.text("在此分组新建会话"), image: UIImage(systemName: SidebarDockControls.createSymbol)) { [weak self] _ in
                    self?.controller.newConversation(in: section.key, on: source.browser.peer)
                })
            }
            if let group = groupOrder(for: id) {
                items.append(group.menu { [weak self] position in
                    self?.moveGroup(group, to: position)
                })
            }
        }
        let unread = SidebarSelection(sources.flatMap(lists.rows).filter { $0.listed.status == .unread })
        if unread.available(.markRead) {
            items.append(UIAction(title: L10n.text("将已载入的 {value} 个会话标为已读", unread.rows.count), image: UIImage(systemName: "envelope.open")) { _ in
                unread.perform(.markRead)
            })
        }
        if !lists.searching {
            items.append(UIAction(title: section.collapsed ? L10n.text("展开分组") : L10n.text("折叠分组"),
                                  image: UIImage(systemName: section.collapsed ? "chevron.down" : "chevron.right")) { [weak self] _ in
                self?.lists.setCollapsed(section, !section.collapsed)
            })
        }
        return items.isEmpty ? nil : UIMenu(children: items)
    }

    func groupOrder(for id: String) -> SidebarGroupOrder? {
        guard !choosing, !lists.showsArchived, !lists.searching,
              let section = presentation.sections.first(where: { $0.id == id }),
              section.sources.count == 1, section.key.isOrderable else { return nil }
        let browser = section.browser
        guard browser.preferences != nil, browser.isAvailable(), !browser.isPreview else { return nil }
        let shown = lists.orderableGroups(on: browser)
        guard shown.count > 1, let index = shown.firstIndex(of: section.key) else { return nil }
        return SidebarGroupOrder(owner: ObjectIdentifier(collectionView), id: id, browser: browser,
                                 shown: shown, index: index)
    }

    func groupDestination(for move: SidebarGroupOrder, at path: IndexPath?) -> SidebarGroupOrder? {
        guard let path, let id = dataSource.sectionIdentifier(for: path.section),
              let target = groupOrder(for: id), target.browser === move.browser, target.shown == move.shown,
              target.index != move.index else { return nil }
        return target
    }

    @discardableResult
    func moveGroup(_ move: SidebarGroupOrder, to index: Int) -> Bool {
        guard let current = groupOrder(for: move.id), current.browser === move.browser,
              current.shown == move.shown, current.index == move.index,
              move.shown.indices.contains(index), index != move.index else { return false }
        let before = move.shown.dropFirst(index < move.index ? index : index + 1).first
        move.browser.moveGroup(move.shown[move.index], before: before, shown: move.shown)
        lists.update { $0.groupSort = .manual }
        return true
    }

    func order(for id: SidebarRowID) -> SidebarOrder? {
        guard !choosing, !lists.showsArchived, !lists.searching,
              let path = dataSource.indexPath(for: .row(id)) else { return nil }
        return SidebarOrder(id: id, path: path, presentation: presentation, owner: collectionView)
    }

    private func rowMenu(_ selection: SidebarSelection, id: SidebarRowID? = nil) -> UIMenu {
        let surface: ConversationMenuSurface = selection.rows.allSatisfy(\.listed.archived) ? .archivedRow : .row
        let host = controller.presenter ?? self
        let menu = ConversationMenu.make(selection, actions: controller.sidebarActions, surface: surface,
                                     companion: { available in
            guard let row = selection.single else { return [:] }
            return controller.sessionCompanionItems(for: row, available: available, from: host)
        }, host: host, deviceName: lists.deviceName) { [weak self] in
            self?.confirmDelete(selection)
        }
        guard let id, selection.single != nil, let order = order(for: id) else { return menu }
        let actions = order.menu { [weak self] destination in
            self?.commit(order, to: destination)
        }
        return menu.replacingChildren(menu.children + [actions])
    }

    private func sideMenu(_ id: SidebarRowID) -> UIMenu? {
        guard !choosing, let (row, side) = presentation.sideChat(id) else { return nil }
        var items: ConversationMenu.Items = [
            .sideChat: UIAction(title: L10n.text("打开侧聊"), image: SideChatIcon.image) { [weak self] _ in self?.openSideChat(id) },
        ]
        if row.browser.isAvailable() {
            items[.endSideChat] = controller.endSideChatAction(side, row: row, from: controller.presenter ?? self)
        }
        return ConversationMenu.render(.sideChatRow, count: 1, items: items)
    }

    private func confirmDelete(_ selection: SidebarSelection) {
        ManagementDialogs.confirmDelete(selection, from: controller.presenter ?? self, deviceName: controller.windowStore.directory.deviceName,
                                        deleted: controller.sidebarActions.deleted)
    }

    private func updateKeyboardEligibility() {
        let available: Bool
        switch focusedItem {
        case .header(let id) where !choosing: available = groupMenu(id) != nil
        case .row where !choosing: available = true
        default: available = !selection.rows.isEmpty
        }
        if available != controller.sidebarHasActions { controller.sidebarHasActions = available }
    }

    private func isMenuTarget(_ item: Item) -> Bool {
        switch item {
        case .header, .row: true
        case .notice: false
        }
    }

    private func showKeyboardMenu() {
        let selected = selection
        let item: Item?
        if choosing {
            item = collectionView.indexPathsForSelectedItems?.first.flatMap(dataSource.itemIdentifier(for:))
            if item == nil {
                // The chosen rows can all be under folded groups.
                keyboardMenu = rowMenu(selected)
                editMenu.presentEditMenu(with: UIEditMenuConfiguration(identifier: nil,
                    sourcePoint: CGPoint(x: collectionView.bounds.midX, y: collectionView.bounds.minY + collectionView.adjustedContentInset.top)))
                return
            }
        } else if let focusedItem, isMenuTarget(focusedItem), dataSource.indexPath(for: focusedItem) != nil {
            item = focusedItem
        } else {
            item = collectionView.indexPathsForSelectedItems?.first.flatMap(dataSource.itemIdentifier(for:))
        }
        guard let item, let path = dataSource.indexPath(for: item) else { return }
        switch item {
        case .header(let id): keyboardMenu = groupMenu(id)
        case .row(let id) where presentation.displays[id]?.isSideChat == true:
            keyboardMenu = sideMenu(id)
        case .row(let id):
            guard let row = presentation.rows[id]?.row else { return }
            keyboardMenu = rowMenu(choosing ? selected : SidebarSelection([row]), id: id)
        case .notice: return
        }
        guard let keyboardMenu, !keyboardMenu.children.isEmpty else { return }
        collectionView.scrollToItem(at: path, at: .centeredVertically, animated: false)
        collectionView.layoutIfNeeded()
        guard let cell = collectionView.cellForItem(at: path) else { return }
        editMenu.presentEditMenu(with: UIEditMenuConfiguration(identifier: nil, sourcePoint: cell.center))
    }
}

extension SidebarViewController: @MainActor UIEditMenuInteractionDelegate {
    func editMenuInteraction(_ interaction: UIEditMenuInteraction, menuFor configuration: UIEditMenuConfiguration,
                             suggestedActions: [UIMenuElement]) -> UIMenu? { keyboardMenu }
}

extension SidebarViewController: UICollectionViewDelegate {
    func collectionView(_ collectionView: UICollectionView, selectionFollowsFocusForItemAt indexPath: IndexPath) -> Bool {
        if case .row(let id) = dataSource.itemIdentifier(for: indexPath) { return !choosing && presentation.rows[id] != nil }
        return false
    }

    func collectionView(_ collectionView: UICollectionView, didUpdateFocusIn context: UICollectionViewFocusUpdateContext,
                        with coordinator: UIFocusAnimationCoordinator) {
        focusedItem = context.nextFocusedIndexPath.flatMap(dataSource.itemIdentifier(for:))
        updateKeyboardEligibility()
    }

    func collectionView(_ collectionView: UICollectionView, didSelectItemAt path: IndexPath) {
        switch dataSource.itemIdentifier(for: path) {
        case .header(let id):
            collectionView.deselectItem(at: path, animated: false)
            if !lists.searching, let section = presentation.sections.first(where: { $0.id == id }) {
                lists.setCollapsed(section, !section.collapsed)
            }
            syncSelection()
        case .row(let id) where presentation.displays[id]?.isSideChat == true:
            collectionView.deselectItem(at: path, animated: false)
            syncSelection()
            if !choosing { openSideChat(id) }
        case .row(let id):
            if let row = presentation.rows[id] {
                if choosing {
                    chosen[row.row.target] = row.row
                    syncSelection()
                    return
                }
                lastSelectedRow = id
                controller.open(row.row, .current)
                updateKeyboardEligibility()
            }
        case .notice(let id):
            if let action = presentation.notices[id]?.action { lists.perform(action) }
            collectionView.deselectItem(at: path, animated: true)
            syncSelection()
        case nil: break
        }
    }

    func collectionView(_ collectionView: UICollectionView, didDeselectItemAt path: IndexPath) {
        guard choosing, case .row(let id) = dataSource.itemIdentifier(for: path), let row = presentation.rows[id]?.row else { return }
        chosen.removeValue(forKey: row.target)
        updateBatchItem()
        updateKeyboardEligibility()
    }

    func collectionView(_ collectionView: UICollectionView, shouldSelectItemAt path: IndexPath) -> Bool {
        switch dataSource.itemIdentifier(for: path) {
        case .header: !lists.searching
        case .notice(let id): !choosing && presentation.notices[id]?.action != nil
        case .row(let id): !choosing || presentation.rows[id] != nil
        case nil: false
        }
    }

    func collectionView(_ collectionView: UICollectionView, contextMenuConfigurationForItemsAt paths: [IndexPath], point: CGPoint) -> UIContextMenuConfiguration? {
        guard let path = paths.first, let item = dataSource.itemIdentifier(for: path) else { return nil }
        switch item {
        case .header(let id):
            guard let menu = groupMenu(id) else { return nil }
            return UIContextMenuConfiguration(identifier: nil, previewProvider: nil) { _ in menu }
        case .notice: return nil
        case .row(let id) where presentation.displays[id]?.isSideChat == true:
            guard let menu = sideMenu(id) else { return nil }
            return UIContextMenuConfiguration(identifier: nil, previewProvider: nil) { _ in menu }
        case .row(let id):
            guard let row = presentation.rows[id]?.row else { return nil }
            let selected = selection
            let target = choosing && selected.rows.contains(where: { $0.target == row.target }) ? selected : SidebarSelection([row])
            let title = row.listed.conversation.title.localizedText
            let detail = [lists.showsMultipleDevices ? controller.windowStore.directory.deviceName(row.peer) : nil,
                          row.listed.conversation.cwd.map { ($0 as NSString).lastPathComponent }].compactMap { $0 }
            return UIContextMenuConfiguration(identifier: nil, previewProvider: target.single == nil ? nil : {
                TitlePreviewController(title: title, detail: detail)
            }, actionProvider: { [weak self] _ in
                self?.rowMenu(target, id: id)
            })
        }
    }
}

extension SidebarViewController: UISearchResultsUpdating {
    func updateSearchResults(for searchController: UISearchController) {
        if !usesDockHeader { setQuery(searchController.searchBar.text ?? "") }
    }

    private func setQuery(_ text: String) {
        if lists.query != text { lists.query = text }
    }

    func setDockHeader(_ enabled: Bool) {
        guard usesDockHeader != enabled else { return }
        usesDockHeader = enabled
        guard isViewLoaded else { return }
        dockControls.isHidden = !enabled
        if enabled {
            searchController.isActive = false
            navigationItem.searchController = nil
            dockControls.search.text = lists.query
        } else {
            searchController.searchBar.text = lists.query
            navigationItem.searchController = searchController
        }
        updateDockControls()
    }

    private func updateDockControls() {
        guard usesDockHeader else { return }
        if !dockControls.search.isFirstResponder, dockControls.search.text != lists.query { dockControls.search.text = lists.query }
        dockControls.update(canCreate: create.isEnabled, selecting: choosing, filterValue: filterValue)
    }

    var dockPrimaryAction: UIButton { dockControls.primary }
    var dockMenuButton: UIButton { dockControls.options }
    var searchFocused: Bool { (usesDockHeader ? dockControls.search : searchController.searchBar.searchTextField).isFirstResponder }

    func focusSearch() {
        if usesDockHeader { dockControls.search.becomeFirstResponder() }
        else {
            searchController.isActive = true
            searchController.searchBar.searchTextField.becomeFirstResponder()
        }
    }

    func dockMenuItems() -> [UIMenuElement] {
        if choosing { return rowMenu(selection).children }
        return SidebarOptionsMenu.filterItems(controller: controller)
    }
}

extension SidebarViewController: UICollectionViewDragDelegate {
    /// A row dragged onto a pane's edge opens beside it; onto its tabs, among them.
    func collectionView(_ collectionView: UICollectionView, itemsForBeginning session: UIDragSession, at indexPath: IndexPath) -> [UIDragItem] {
        if case .header(let id) = dataSource.itemIdentifier(for: indexPath), let group = groupOrder(for: id) {
            // A group is only meaningful in its source sidebar, never as a pane payload.
            session.localContext = group
            let item = UIDragItem(itemProvider: NSItemProvider())
            item.localObject = group
            return [item]
        }
        guard case .row(let id) = dataSource.itemIdentifier(for: indexPath), let row = presentation.rows[id]?.row else { return [] }
        // Keep the conversation payload intact for drops into tabs and panes.
        // Only this sidebar can use the private source order.
        session.localContext = order(for: id)
        let payload = controller.dragPayload(row: row)
        let item = UIDragItem(itemProvider: NSItemProvider(object: payload as NSString))
        item.localObject = ConversationDrag(payload: payload)
        return [item]
    }

    func collectionView(_ collectionView: UICollectionView, dragSessionDidEnd session: UIDragSession) {
        controller.draggingTab = nil
    }
}

#if DEBUG
extension SidebarViewController {
    func acceptanceRow(titled title: String, peer: String) -> DeviceRow? {
        guard let dataSource else { return nil }
        for case .row(let id) in dataSource.snapshot().itemIdentifiers where id.peer == peer {
            if presentation.displays[id]?.title.contains(title) == true { return presentation.rows[id]?.row }
        }
        return nil
    }

    /// Taps the first sidebar notice matching `text`.
    func acceptanceTapNotice(containing text: String) -> Bool {
        guard let dataSource else { return false }
        for item in dataSource.snapshot().itemIdentifiers {
            let matches = switch item {
            case .notice(let id): presentation.notices[id]?.title.contains(text) == true || presentation.notices[id]?.detail?.contains(text) == true
            default: false
            }
            guard matches, let path = dataSource.indexPath(for: item) else { continue }
            collectionView(collectionView, didSelectItemAt: path)
            return true
        }
        return false
    }

    var acceptanceProblems: [[String: String]] {
        guard let snapshot = dataSource?.snapshot() else { return [] }
        return snapshot.sectionIdentifiers.flatMap { section in
            snapshot.itemIdentifiers(inSection: section).compactMap { item in
                guard case .notice(let id) = item, let notice = presentation.notices[id], notice.failed else { return nil }
                return ["id": String(reflecting: id), "title": notice.title, "group": section]
            }
        }
    }

    var acceptanceReport: [[String: Any]] {
        guard let snapshot = dataSource?.snapshot() else { return [] }
        let selected = Set((collectionView.indexPathsForSelectedItems ?? []).compactMap(dataSource.itemIdentifier(for:)))
        return SidebarAcceptance.report(snapshot, presentation: presentation, selected: selected, searching: lists.searching)
    }
}
#endif
