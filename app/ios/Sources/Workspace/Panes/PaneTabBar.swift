import UIKit

/// The UIKit drag session carries the tab and its owning window together.
/// A list row dragged from the sidebar: what the drop opens, named by its
/// device and conversation. In-app drags carry it directly rather than
/// through an asynchronous item-provider load.
struct ConversationDrag {
    let payload: String
}

@MainActor
struct PaneDrag {
    let tab: UUID
    let workspace: ObjectIdentifier

    static func accepts(_ session: UIDropSession, in controller: WorkspaceController) -> Bool {
        guard session.localDragSession != nil, let item = session.items.first else { return false }
        if let drag = item.localObject as? Self { return drag.workspace == ObjectIdentifier(controller) }
        if item.localObject is ConversationDrag { return true }
        return item.itemProvider.canLoadObject(ofClass: NSString.self)
    }

    static func dropRow(_ item: UIDragItem, in controller: WorkspaceController, on group: UUID, zone: PaneDropZone) {
        if let drag = item.localObject as? ConversationDrag {
            if let row = controller.draggedRow(drag.payload) { controller.drop(row, on: group, zone: zone) }
            return
        }
        _ = item.itemProvider.loadObject(ofClass: NSString.self) { [weak controller] text, _ in
            guard let text = text as? String else { return }
            DispatchQueue.main.async {
                guard let controller, let row = controller.draggedRow(text) else { return }
                controller.drop(row, on: group, zone: zone)
            }
        }
    }
}

@MainActor
final class PaneTabBarView: UIView, UICollectionViewDelegate, UICollectionViewDragDelegate, UICollectionViewDropDelegate {
    // Match the inline iPad navigation row above the sidebar search field.
    static let barHeight: CGFloat = UIDevice.current.userInterfaceIdiom == .pad ? 50 : 44

    /// One set per window. Move the controls only when a different pane
    /// occupies a top corner, leaving open menus alone on focus changes.
    @MainActor
    struct WindowButtons {
        private let sidebar = button("sidebar.leading", label: L10n.text("显示侧栏"))
        private let divide = button("rectangle.split.2x1", label: L10n.text("拆分"))
        private let actions: UIStackView

        init(inspector: UIMenu, split: UIMenu, showSidebar: @escaping () -> Void) {
            sidebar.addAction(UIAction { _ in showSidebar() }, for: .touchUpInside)
            let inspect = button("sidebar.trailing", label: L10n.text("检查器"))
            inspect.menu = inspector
            inspect.showsMenuAsPrimaryAction = true
            divide.menu = split
            divide.showsMenuAsPrimaryAction = true
            actions = UIStackView(arrangedSubviews: [inspect, divide])
            actions.spacing = 2
        }

        func showSplit(_ visible: Bool) {
            divide.isHidden = !visible
        }

        func place(leading: PaneTabBarView?, trailing: PaneTabBarView?, sidebarVisible: Bool) {
            if let leading, sidebar.superview !== leading.stack {
                leading.stack.insertArrangedSubview(sidebar, at: 0)
            }
            if sidebar.isHidden != sidebarVisible { sidebar.isHidden = sidebarVisible }
            if let trailing, actions.superview !== trailing.stack {
                trailing.stack.addArrangedSubview(actions)
            }
        }
    }

    private struct TabDisplay: Equatable {
        let title: String
        let selected: Bool
        let focused: Bool
        let status: Status?
        var unreadBesideActivity = false
        var failedUnread = false

        enum Status: String {
            case waiting = "等待答复"
            case running = "运行中"
            case backgroundTasks = "后台任务正在运行"
            case subagents = "子代理正在运行"
            case background = "后台仍在运行"
            case draft = "新会话"
            case unread = "未读"
            case failed = "失败"
        }
    }

    private let controller: WorkspaceController
    private let groupID: UUID
    private let collection: UICollectionView
    private let add = button("plus", label: L10n.text("新建标签页"))
    private let overflow = button("chevron.down", label: L10n.text("组内标签页"))
    private let closePane = button("xmark", label: L10n.text("关闭分屏"))
    private lazy var stack = UIStackView(arrangedSubviews: [collection, overflow, closePane, add])
    private lazy var tabRoom = collection.widthAnchor.constraint(greaterThanOrEqualToConstant: 0)
    private let focusLine = UIView()
    private var dataSource: UICollectionViewDiffableDataSource<Int, UUID>!
    private var displays: [UUID: TabDisplay] = [:]
    private var shown: UUID?
    private var needsInitialReveal = true

    init(controller: WorkspaceController, groupID: UUID) {
        self.controller = controller
        self.groupID = groupID
        let tabHeight: CGFloat = 34
        let inset = (Self.barHeight - tabHeight) / 2
        let size = NSCollectionLayoutSize(widthDimension: .estimated(160), heightDimension: .absolute(tabHeight))
        let item = NSCollectionLayoutItem(layoutSize: size)
        let layoutGroup = NSCollectionLayoutGroup.horizontal(layoutSize: size, subitems: [item])
        let section = NSCollectionLayoutSection(group: layoutGroup)
        section.interGroupSpacing = 4
        section.contentInsets = .init(top: inset, leading: 8, bottom: inset, trailing: 4)
        let layout = UICollectionViewCompositionalLayoutConfiguration()
        layout.scrollDirection = .horizontal
        collection = UICollectionView(frame: .zero, collectionViewLayout: UICollectionViewCompositionalLayout(section: section, configuration: layout))
        super.init(frame: .zero)
        configure()
    }
    required init?(coder: NSCoder) { fatalError() }

    private func configure() {
        accessibilityIdentifier = "pane-tab-bar"
        collection.backgroundColor = .clear
        collection.scrollsToTop = false
        collection.showsHorizontalScrollIndicator = false
        collection.delegate = self
        collection.dragDelegate = self
        collection.dropDelegate = self
        collection.dragInteractionEnabled = true
        let middleClick = UITapGestureRecognizer(target: self, action: #selector(closeWithMiddleClick(_:)))
        middleClick.allowedTouchTypes = [NSNumber(value: UITouch.TouchType.indirectPointer.rawValue)]
        middleClick.buttonMaskRequired = .button(3)
        collection.addGestureRecognizer(middleClick)

        let registration = UICollectionView.CellRegistration<TabCell, UUID> { [weak self] cell, _, id in
            guard let self, let display = self.displays[id] else { return }
            cell.configure(display, select: { [weak self] in self?.controller.windowStore.select(tab: id) },
                           close: { [weak self] in self?.controller.windowStore.close(tab: id) })
        }
        dataSource = UICollectionViewDiffableDataSource(collectionView: collection) { collection, path, id in
            collection.dequeueConfiguredReusableCell(using: registration, for: path, item: id)
        }

        overflow.isHidden = true
        overflow.menu = Self.deferred { [weak self] in self?.tabPicker() ?? [] }
        overflow.showsMenuAsPrimaryAction = true
        add.addAction(UIAction { [weak self] _ in self?.newTab() }, for: .touchUpInside)
        add.menu = Self.deferred { [weak self] in self?.paneActions() ?? [] }
        closePane.addAction(UIAction { [weak self] _ in
            guard let self else { return }
            self.controller.windowStore.closeGroup(self.groupID)
        }, for: .touchUpInside)
        stack.spacing = 2
        stack.setCustomSpacing(10, after: add)
        // Normally only tabs scroll. If a restored split is narrower than
        // the controls themselves, let the entire row scroll to reach them.
        let strip = UIScrollView()
        strip.scrollsToTop = false
        strip.contentInsetAdjustmentBehavior = .never
        strip.translatesAutoresizingMaskIntoConstraints = false
        addSubview(strip)
        stack.translatesAutoresizingMaskIntoConstraints = false
        strip.addSubview(stack)
        focusLine.translatesAutoresizingMaskIntoConstraints = false
        focusLine.isUserInteractionEnabled = false
        addSubview(focusLine)
        let guide: UILayoutGuide
        if #available(iOS 26, *) { guide = layoutGuide(for: .safeArea(cornerAdaptation: .horizontal)) }
        else { guide = safeAreaLayoutGuide }
        let content = strip.contentLayoutGuide
        let fit = content.widthAnchor.constraint(equalTo: strip.frameLayoutGuide.widthAnchor)
        fit.priority = .defaultHigh + 1
        NSLayoutConstraint.activate([
            strip.leadingAnchor.constraint(equalTo: guide.leadingAnchor),
            strip.trailingAnchor.constraint(equalTo: guide.trailingAnchor),
            strip.topAnchor.constraint(equalTo: topAnchor),
            strip.bottomAnchor.constraint(equalTo: bottomAnchor),
            content.heightAnchor.constraint(equalTo: strip.frameLayoutGuide.heightAnchor),
            fit, tabRoom,
            stack.leadingAnchor.constraint(equalTo: content.leadingAnchor),
            stack.trailingAnchor.constraint(equalTo: content.trailingAnchor, constant: -4),
            stack.topAnchor.constraint(equalTo: content.topAnchor),
            stack.bottomAnchor.constraint(equalTo: content.bottomAnchor),
            focusLine.leadingAnchor.constraint(equalTo: leadingAnchor),
            focusLine.trailingAnchor.constraint(equalTo: trailingAnchor),
            focusLine.bottomAnchor.constraint(equalTo: bottomAnchor),
            focusLine.heightAnchor.constraint(equalToConstant: 1),
        ])
    }

    private static func button(_ image: String, label: String) -> UIButton {
        let button = UIButton(type: .system)
        var config = UIButton.Configuration.plain()
        config.image = UIImage(systemName: image)
        config.contentInsets = .zero
        button.configuration = config
        button.useWorkspaceIconHover()
        button.accessibilityLabel = label
        button.toolTip = label
        let width = button.widthAnchor.constraint(equalToConstant: 38)
        width.priority = .defaultHigh
        let minimum = button.widthAnchor.constraint(greaterThanOrEqualToConstant: 30)
        minimum.priority = UILayoutPriority(999)
        NSLayoutConstraint.activate([minimum, width])
        return button
    }

    private func newTab() {
        controller.windowStore.focus(group: groupID)
        controller.perform(.newTab)
    }

    func render(_ group: PaneGroup, focused: Bool, split: Bool, canCreate: Bool) {
        let underline = focused && split ? tintColor : UIColor.separator
        if focusLine.backgroundColor != underline { focusLine.backgroundColor = underline }
        if add.isEnabled != canCreate { add.isEnabled = canCreate }
        let hidesClose = !split || !group.tabs.isEmpty
        if closePane.isHidden != hidesClose { closePane.isHidden = hidesClose }

        let ids = group.tabs.map(\.id)
        let selected = group.shown?.id
        let next = Dictionary(uniqueKeysWithValues: group.tabs.map { tab in
            (tab.id, display(tab, in: group, selected: selected == tab.id, focused: focused))
        })
        var snapshot = dataSource.snapshot()
        let previousIDs = snapshot.itemIdentifiers
        let changed = previousIDs.filter { next[$0] != nil && next[$0] != displays[$0] }
        guard ids != previousIDs || !changed.isEmpty else { return }
        if ids.isEmpty != previousIDs.isEmpty { tabRoom.constant = ids.isEmpty ? 0 : 56 }
        let selectionChanged = selected != shown
        shown = selected
        displays = next
        if ids != previousIDs {
            snapshot = NSDiffableDataSourceSnapshot<Int, UUID>()
            snapshot.appendSections([0])
            snapshot.appendItems(ids)
        }
        snapshot.reconfigureItems(changed)
        dataSource.apply(snapshot, animatingDifferences: collection.window != nil && !previousIDs.isEmpty) { [weak self] in
            self?.setNeedsLayout()
            if selectionChanged, self?.shown == selected { self?.revealSelected(animated: true) }
        }
    }

    override func layoutSubviews() {
        super.layoutSubviews()
        collection.layoutIfNeeded()
        let width = collection.bounds.width
        let reserved = overflow.isHidden ? 0 : overflow.bounds.width + stack.spacing
        let overflows = displays.count > 1 && width > 0 && collection.contentSize.width > width + reserved + 1
        if overflow.isHidden == overflows { overflow.isHidden = !overflows }
        if needsInitialReveal, width > 0 {
            needsInitialReveal = false
            revealSelected(animated: false)
        }
    }

    private func revealSelected(animated: Bool) {
        guard collection.bounds.width > 0, let shown, let path = dataSource.indexPath(for: shown) else { return }
        collection.layoutIfNeeded()
        if let attributes = collection.layoutAttributesForItem(at: path), !collection.bounds.contains(attributes.frame) {
            collection.scrollToItem(at: path, at: .centeredHorizontally, animated: animated)
        }
    }

    private func display(_ tab: WorkspaceTab, in group: PaneGroup, selected: Bool, focused: Bool) -> TabDisplay {
        let status: TabDisplay.Status?
        var unreadBesideActivity = false
        var failedUnread = false
        if let id = tab.target.conversation {
            let browser = controller.lists.browser(tab.target.peer)
            let listed = browser?.listed(id)
            let activity = browser?.activity(id, status: listed?.status ?? .read)
            switch activity?.indicator ?? .none {
            case .waiting: status = .waiting
            case .running: status = .running
            case .backgroundTasks: status = .backgroundTasks
            case .subagents: status = .subagents
            case .background: status = .background
            case .none:
                if activity?.unread == true { status = listed?.failed == true ? .failed : .unread }
                else if controller.windowStore.existingModel(tab.target)?.openFailure != nil { status = .failed }
                else { status = nil }
            }
            unreadBesideActivity = activity?.unread == true && status != .unread && status != .failed
            failedUnread = unreadBesideActivity && listed?.failed == true
        } else {
            status = .draft
        }
        return TabDisplay(title: controller.windowStore.tabTitle(tab, in: group), selected: selected, focused: focused, status: status, unreadBesideActivity: unreadBesideActivity, failedUnread: failedUnread)
    }

    func collectionView(_ collectionView: UICollectionView, didSelectItemAt path: IndexPath) {
        collectionView.deselectItem(at: path, animated: false)
        if let tab = dataSource.itemIdentifier(for: path) { controller.windowStore.select(tab: tab) }
    }

    @objc private func closeWithMiddleClick(_ gesture: UITapGestureRecognizer) {
        if let path = collection.indexPathForItem(at: gesture.location(in: collection)),
           let tab = dataSource.itemIdentifier(for: path) { controller.windowStore.close(tab: tab) }
    }

    // MARK: Menus

    func collectionView(_ collectionView: UICollectionView, contextMenuConfigurationForItemsAt paths: [IndexPath],
                        point: CGPoint) -> UIContextMenuConfiguration? {
        if let path = paths.first, let id = dataSource.itemIdentifier(for: path),
           let tab = group?.tabs.first(where: { $0.id == id }) {
            let title = controller.windowStore.title(of: tab.target)
            let directory = tab.target.cwd.map { ($0 as NSString).lastPathComponent }
            return UIContextMenuConfiguration(identifier: id.uuidString as NSString, previewProvider: {
                TitlePreviewController(title: title, detail: [directory].compactMap { $0 })
            }, actionProvider: { [weak self] _ in
                Self.deferred { [weak self] in self?.tabActions(id) ?? [] }
            })
        }
        return UIContextMenuConfiguration(identifier: nil, previewProvider: nil, actionProvider: { [weak self] _ in
            Self.deferred { [weak self] in self?.paneActions() ?? [] }
        })
    }

    private var group: PaneGroup? { controller.windowStore.layout.groups.first { $0.id == groupID } }

    private static func deferred(_ actions: @escaping @MainActor () -> [UIMenuElement]) -> UIMenu {
        UIMenu(children: [UIDeferredMenuElement.uncached { completion in
            MainActor.assumeIsolated { completion(actions()) }
        }])
    }

    private static func action(_ title: String, _ image: String, enabled: Bool = true, perform: @escaping () -> Void) -> UIAction {
        UIAction(title: title, image: UIImage(systemName: image), attributes: enabled ? [] : .disabled) { _ in perform() }
    }

    private func tabPicker() -> [UIMenuElement] {
        guard let group else { return [] }
        return group.tabs.compactMap { tab in
            guard let display = displays[tab.id] else { return nil }
            let item = UIAction(title: display.title, state: display.selected ? .on : .off) { [weak controller] _ in
                controller?.windowStore.select(tab: tab.id)
            }
            if let status = display.status { item.subtitle = L10n.text(status.rawValue) }
            return item
        }
    }

    private func paneActions() -> [UIMenuElement] {
        [Self.action(L10n.text("新建标签页"), "plus", enabled: controller.canPerform(.newTab)) { [weak self] in self?.newTab() }]
            + Self.splitActions(controller: controller, group: groupID)
    }

    static func splitMenu(controller: WorkspaceController) -> UIMenu {
        deferred { splitActions(controller: controller, group: controller.windowStore.focusedGroup.id) }
    }

    private static func splitActions(controller: WorkspaceController, group: UUID) -> [UIMenuElement] {
        let windowStore = controller.windowStore
        let canSplit = controller.canPerform(.splitRight)
        var items: [UIMenuElement] = [
            action(L10n.text("向右拆分"), "rectangle.split.2x1", enabled: canSplit) {
                windowStore.focus(group: group); windowStore.split(.horizontal)
            },
            action(L10n.text("向下拆分"), "rectangle.split.1x2", enabled: canSplit) {
                windowStore.focus(group: group); windowStore.split(.vertical)
            },
        ]
        if windowStore.layout.isSplit {
            items.append(action(L10n.text("关闭分屏"), "xmark.rectangle") { windowStore.closeGroup(group) })
        }
        return items
    }

    private func tabActions(_ id: UUID) -> [UIMenuElement] {
        guard let group, let tab = group.tabs.first(where: { $0.id == id }) else { return [] }
        let windowStore = controller.windowStore
        let target = tab.target
        let title = windowStore.title(of: target)
        let movesTab = group.tabs.count > 1
        let canSplit = movesTab ? windowStore.canSplit(tab: id, beside: groupID) : controller.canPerform(.splitRight)
        let right = movesTab ? L10n.text("移到右侧分屏") : WorkspaceCommand.splitRight.title
        let down = movesTab ? L10n.text("移到下方分屏") : WorkspaceCommand.splitDown.title
        let stillHere = { [weak self] in self?.group?.tabs.contains(where: { $0.id == id && $0.target == target }) == true }
        let split: (SplitAxis) -> Void = { [weak self] axis in
            guard stillHere(), let current = self?.group else { return }
            if current.tabs.count > 1 {
                guard windowStore.canSplit(tab: id, beside: group.id) else { return }
                windowStore.moveToSplit(id, axis: axis)
            } else {
                windowStore.focus(group: group.id)
                windowStore.split(axis)
            }
        }
        let host = controller.presenter
        let tabIDs = group.tabs.map(\.id)
        var items: ConversationMenu.Items = [
            .moveRight: Self.action(right, "rectangle.split.2x1", enabled: canSplit) { split(.horizontal) },
            .moveBelow: Self.action(down, "rectangle.split.1x2", enabled: canSplit) { split(.vertical) },
            .closeTab: Self.action(L10n.text("关闭标签页"), "xmark") { if stillHere() { windowStore.close(tab: id) } },
            .copyTitle: Self.action(L10n.text("拷贝标题"), "doc.on.doc") { UIPasteboard.general.string = title },
        ]
        if tabIDs.count > 1 {
            let others = group.tabs.filter { $0.id != id }.map { windowStore.title(of: $0.target) }.joined(separator: "\n")
            items[.closeOtherTabs] = Self.action(L10n.text("关闭其他标签页…"), "xmark.square") { [weak self, weak host] in
                ConversationMenu.presentConfirmation(from: host, title: L10n.text("关闭其他标签页？"),
                                                    message: others, action: L10n.text("关闭其他标签页")) {
                    guard let current = self?.group, Set(current.tabs.map(\.id)) == Set(tabIDs) else { return }
                    windowStore.closeOtherTabs(id)
                }
            }
        }
        if controller.supportsMultipleWindows, controller.openWindow != nil, target.conversation != nil {
            items[.moveNewWindow] = Self.action(L10n.text("移到新窗口"), "macwindow.badge.plus") { [weak controller] in
                if stillHere() { controller?.moveTabToNewWindow(id) }
            }
        }
        guard target.conversation != nil, let browser = controller.lists.browser(target.peer), let host else {
            return ConversationMenu.render(.tab, count: 0, items: items).children
        }
        let placement = items
        let menu: (WorkspaceController, UIViewController, ListedConversation) -> UIMenu = { controller, host, listed in
            let row = DeviceRow(browser: browser, listed: listed)
            let selection = SidebarSelection([row])
            let base = ConversationMenu.make(selection, actions: controller.sidebarActions, surface: .tab,
                                         additional: placement, companion: { available in
                controller.sessionCompanionItems(for: row, available: available, from: host)
            }, host: host, deviceName: windowStore.directory.deviceName) {
                ManagementDialogs.confirmDelete(selection, from: host, deviceName: windowStore.directory.deviceName,
                                                deleted: controller.sidebarActions.deleted)
            }
            guard let action = windowStore.existingModel(target)?.conversationControlAction(from: host) else { return base }
            return UIMenu(children: [UIMenu(options: .displayInline, children: [action])] + base.children)
        }
        if let id = target.conversation, let listed = browser.listed(id), ConversationTarget(listed, peer: browser.peer) == target {
            return menu(controller, host, listed).children
        }
        return [UIDeferredMenuElement.uncached { [weak controller, weak host] complete in
            guard let controller, let host else { return complete([]) }
            Task {
                guard let listed = await browser.menuRow(for: target) else {
                    return complete(ConversationMenu.render(.tab, count: 0, items: placement).children)
                }
                complete(menu(controller, host, listed).children)
            }
        }]
    }

    // MARK: Drag and drop

    func collectionView(_ collectionView: UICollectionView, itemsForBeginning session: UIDragSession, at path: IndexPath) -> [UIDragItem] {
        guard let tab = dataSource.itemIdentifier(for: path) else { return [] }
        let item = UIDragItem(itemProvider: NSItemProvider(object: controller.dragPayload(tab: tab) as NSString))
        item.localObject = PaneDrag(tab: tab, workspace: ObjectIdentifier(controller))
        return [item]
    }

    func collectionView(_ collectionView: UICollectionView, dragSessionDidEnd session: UIDragSession) {
        controller.draggingTab = nil
    }

    func collectionView(_ collectionView: UICollectionView, canHandle session: UIDropSession) -> Bool {
        PaneDrag.accepts(session, in: controller)
    }

    func collectionView(_ collectionView: UICollectionView, dropSessionDidUpdate session: UIDropSession,
                        withDestinationIndexPath destinationIndexPath: IndexPath?) -> UICollectionViewDropProposal {
        // A tab moves; a list row is opened, so it is only copied.
        let moves = session.items.first?.localObject is PaneDrag
        return UICollectionViewDropProposal(operation: moves ? .move : .copy, intent: .insertAtDestinationIndexPath)
    }

    func collectionView(_ collectionView: UICollectionView, performDropWith coordinator: UICollectionViewDropCoordinator) {
        guard let item = coordinator.items.first?.dragItem else { return }
        if let drag = item.localObject as? PaneDrag {
            // The model takes the insertion index in the pre-drop order.
            let x = coordinator.session.location(in: collection).x
            let insertion = collection.indexPathsForVisibleItems.compactMap { path -> Int? in
                guard let attributes = collection.layoutAttributesForItem(at: path), x < attributes.center.x else { return nil }
                return path.item
            }.min() ?? ((collection.indexPathsForVisibleItems.map(\.item).max() ?? -1) + 1)
            controller.windowStore.drop(tab: drag.tab, on: groupID, zone: .center, at: insertion)
            if let group {
                let layout = controller.windowStore.layout
                render(group, focused: layout.focusedGroup.id == groupID, split: layout.isSplit,
                       canCreate: controller.canPerform(.newTab))
            }
            if let path = dataSource.indexPath(for: drag.tab) { coordinator.drop(item, toItemAt: path) }
        } else {
            PaneDrag.dropRow(item, in: controller, on: groupID, zone: .center)
        }
    }

    private final class TabCell: UICollectionViewCell, UIPointerInteractionDelegate {
        private let title = UILabel()
        private let symbol = UIImageView()
        private let unread = UIImageView()
        private let spinner = UIActivityIndicatorView(style: .medium)
        private let close = UIButton(type: .system)
        private var selectAction: (() -> Void)?
        private var closeAction: (() -> Void)?

        override init(frame: CGRect) {
            super.init(frame: frame)
            addInteraction(UIPointerInteraction(delegate: self))
            title.setContentCompressionResistancePriority(.defaultLow, for: .horizontal)
            title.adjustsFontForContentSizeCategory = true
            title.lineBreakMode = .byTruncatingMiddle
            symbol.contentMode = .scaleAspectFit
            unread.contentMode = .scaleAspectFit
            unread.image = UIImage(systemName: "circle.fill", withConfiguration: UIImage.SymbolConfiguration(pointSize: 7))
            spinner.hidesWhenStopped = true
            spinner.transform = CGAffineTransform(scaleX: 0.7, y: 0.7)
            var config = UIButton.Configuration.plain()
            config.image = UIImage(systemName: "xmark", withConfiguration: UIImage.SymbolConfiguration(scale: .small))
            config.baseForegroundColor = .secondaryLabel
            config.contentInsets = .zero
            close.configuration = config
            close.useWorkspaceIconHover()
            close.accessibilityLabel = L10n.text("关闭标签页")
            close.addAction(UIAction { [weak self] _ in self?.closeAction?() }, for: .touchUpInside)
            let stack = UIStackView(arrangedSubviews: [symbol, spinner, unread, title, close])
            stack.alignment = .center
            stack.spacing = 5
            stack.translatesAutoresizingMaskIntoConstraints = false
            contentView.addSubview(stack)
            let limits = [contentView.widthAnchor.constraint(greaterThanOrEqualToConstant: 120),
                          contentView.widthAnchor.constraint(lessThanOrEqualToConstant: 220)]
            for limit in limits { limit.priority = .defaultHigh }
            NSLayoutConstraint.activate(limits + [
                stack.leadingAnchor.constraint(equalTo: contentView.leadingAnchor, constant: 10),
                stack.trailingAnchor.constraint(equalTo: contentView.trailingAnchor, constant: -4),
                stack.topAnchor.constraint(equalTo: contentView.topAnchor),
                stack.bottomAnchor.constraint(equalTo: contentView.bottomAnchor),
                close.widthAnchor.constraint(equalToConstant: 28),
                close.heightAnchor.constraint(equalToConstant: 28),
            ])
            isAccessibilityElement = true
            accessibilityCustomActions = [UIAccessibilityCustomAction(name: L10n.text("关闭标签页")) { [weak self] _ in
                self?.closeAction?()
                return self != nil
            }]
        }
        required init?(coder: NSCoder) { fatalError() }

        func pointerInteraction(_ interaction: UIPointerInteraction, styleFor region: UIPointerRegion) -> UIPointerStyle? {
            UIPointerStyle(effect: workspaceHover(in: bounds, radius: backgroundConfiguration?.cornerRadius ?? 0))
        }

        override func accessibilityActivate() -> Bool {
            selectAction?()
            return selectAction != nil
        }

        func configure(_ display: TabDisplay, select: @escaping () -> Void, close: @escaping () -> Void) {
            selectAction = select
            closeAction = close
            title.text = display.title
            title.textColor = display.selected ? .label : .secondaryLabel
            title.font = .systemFont(ofSize: UIFont.preferredFont(forTextStyle: .subheadline).pointSize,
                                     weight: display.selected && display.focused ? .semibold : .regular)
            var background = UIBackgroundConfiguration.clear()
            background.cornerRadius = 12
            background.backgroundColor = display.selected ? .tertiarySystemFill : .clear
            backgroundConfiguration = background
            let image: String?
            let color: UIColor
            switch display.status {
            case .waiting: image = "hand.raised.fill"; color = .systemOrange
            case .draft: image = "square.and.pencil"; color = .secondaryLabel
            case .backgroundTasks, .subagents, .background: image = "terminal"; color = .secondaryLabel
            case .unread: image = "circle.fill"; color = tintColor
            case .failed: image = "exclamationmark.circle.fill"; color = .systemRed
            case .running, nil: image = nil; color = .clear
            }
            symbol.image = image.flatMap { UIImage(systemName: $0, withConfiguration: UIImage.SymbolConfiguration(scale: .small)) }
            symbol.tintColor = color
            symbol.isHidden = image == nil
            if display.status == .running { spinner.startAnimating() } else { spinner.stopAnimating() }
            accessibilityLabel = display.title
            unread.tintColor = display.failedUnread ? .systemRed : tintColor
            unread.isHidden = !display.unreadBesideActivity
            accessibilityValue = [display.status.map { L10n.text($0.rawValue) },
                                  display.unreadBesideActivity ? (display.failedUnread ? L10n.text("未读，上一轮失败") : L10n.text("未读")) : nil].compactMap { $0 }.joined(separator: L10n.text("，"))
            accessibilityTraits = display.selected ? [.button, .selected] : .button
        }
    }
}

#if DEBUG
extension PaneTabBarView {
    var acceptanceTabs: [(id: UUID, title: String, selected: Bool)] {
        dataSource.snapshot().itemIdentifiers.compactMap { id in
            displays[id].map { (id, $0.title, $0.selected) }
        }
    }
}
#endif
