import UIKit

@MainActor
struct SidebarOrder {
    let owner: ObjectIdentifier
    let id: SidebarRowID
    let section: Int
    let row: DeviceRow
    let entries: [ConversationOrderRow]
    let itemIndices: [Int]
    let source: UInt32
    let plan: ConversationOrderPlan
    let siblings: [UInt32]

    init?(id: SidebarRowID, path: IndexPath, presentation: SidebarSnapshot, owner: UICollectionView) {
        guard conversationGroupAllowsReorder(group: id.group),
              let current = presentation.rows[id]?.row,
              current.browser.isAvailable(), !current.browser.isPreview,
              !current.browser.isManaging(id.conversation),
              let group = presentation.sections.first(where: { $0.rows.contains { $0.id == id } }),
              let source = group.rows.firstIndex(where: { $0.id == id }) else { return nil }
        let items = presentation.snapshot.itemIdentifiers(inSection: group.id)
        let indices = items.indices.filter { i in
            guard case .row(let id) = items[i] else { return false }
            return presentation.rows[id] != nil
        }
        guard group.rows.count == indices.count, indices[source] == path.item else { return nil }
        let entries = group.rows.map { entry in
            let session = entry.row.listed.conversation
            return ConversationOrderRow(
                session: ProjectSessionAddress(hostId: entry.row.peer, runtimeId: session.runtimeId,
                                               conversationId: session.id),
                forkParentId: (entry.fork?.depth ?? 0) > 0 ? session.forkParentId : nil,
                positions: entry.row.listed.positions)
        }
        let plan = ConversationOrderPlan(group: group.key, rows: entries)
        let siblings = plan.siblings(source: UInt32(source))
        guard siblings.count > 1 || plan.restore() != nil else { return nil }
        self.owner = ObjectIdentifier(owner)
        self.id = id
        section = path.section
        row = current
        self.entries = entries
        itemIndices = indices
        self.source = UInt32(source)
        self.plan = plan
        self.siblings = siblings
    }

    func destination(at path: IndexPath?) -> UInt32? {
        guard let path, path.section == section, let last = itemIndices.last,
              path.item > 0, path.item <= last + 1 else { return nil }
        return siblings.first { sibling in
            guard sibling != source else { return false }
            let end = Int(plan.endIndex(row: sibling))
            let limit = end < itemIndices.count ? itemIndices[end] : last + 2
            return itemIndices[Int(sibling)] <= path.item && path.item < limit
        }
    }

    func menu(perform: @escaping (UInt32?) -> Void) -> UIMenu {
        var children: [UIMenuElement] = []
        if let index = siblings.firstIndex(of: source) {
            func action(_ title: String, _ position: Int) {
                guard siblings.indices.contains(position), index != position else { return }
                let destination = siblings[position]
                children.append(UIAction(title: title) { _ in perform(destination) })
            }
            action(L10n.text("上移"), index - 1)
            action(L10n.text("下移"), index + 1)
            if index > 1 { action(L10n.text("移到最前"), 0) }
            if index + 2 < siblings.count { action(L10n.text("移到最后"), siblings.count - 1) }
        }
        if plan.restore() != nil {
            children.append(UIAction(title: L10n.text("恢复自动排序")) { _ in perform(nil) })
        }
        return UIMenu(title: L10n.text("调整顺序"), image: UIImage(systemName: "line.3.horizontal"), children: children)
    }
}

@MainActor
struct SidebarGroupOrder {
    let owner: ObjectIdentifier
    let id: String
    let browser: ConversationBrowserModel
    let shown: [ConversationGroupKey]
    let index: Int

    func menu(perform: @escaping (Int) -> Void) -> UIMenu {
        var items: [UIMenuElement] = []
        if index > 0 {
            items.append(UIAction(title: L10n.text("上移分组")) { _ in perform(index - 1) })
        }
        if index + 1 < shown.count {
            items.append(UIAction(title: L10n.text("下移分组")) { _ in perform(index + 1) })
        }
        return UIMenu(title: L10n.text("调整顺序"), image: UIImage(systemName: "line.3.horizontal"), children: items)
    }
}

extension SidebarViewController: UICollectionViewDropDelegate {
    @discardableResult
    func commit(_ move: SidebarOrder, to destination: UInt32?) -> Bool {
        guard let current = order(for: move.id), current.section == move.section,
              current.entries == move.entries, current.source == move.source else { return false }
        let operation: ProjectLibraryOperation?
        if let destination { operation = current.plan.moveTo(source: current.source, destination: destination) }
        else { operation = current.plan.restore() }
        guard let operation else { return false }
        current.row.browser.applyOrder(operation, moving: current.row.listed)
        return true
    }

    func collectionView(_ collectionView: UICollectionView, canHandle session: UIDropSession) -> Bool {
        guard session.items.count == 1, let context = session.localDragSession?.localContext else { return false }
        if let group = context as? SidebarGroupOrder { return group.owner == ObjectIdentifier(collectionView) }
        guard let order = context as? SidebarOrder else { return false }
        return order.owner == ObjectIdentifier(collectionView) && order.siblings.count > 1
    }

    func collectionView(_ collectionView: UICollectionView, dropSessionDidUpdate session: UIDropSession,
                        withDestinationIndexPath destinationIndexPath: IndexPath?) -> UICollectionViewDropProposal {
        if let group = session.localDragSession?.localContext as? SidebarGroupOrder {
            let target = groupDestination(for: group, at: destinationIndexPath)
            return UICollectionViewDropProposal(operation: target == nil ? .cancel : .move)
        }
        guard let order = session.localDragSession?.localContext as? SidebarOrder,
              order.destination(at: destinationIndexPath) != nil else {
            return UICollectionViewDropProposal(operation: .cancel)
        }
        return UICollectionViewDropProposal(operation: .move, intent: .insertAtDestinationIndexPath)
    }

    func collectionView(_ collectionView: UICollectionView, performDropWith coordinator: UICollectionViewDropCoordinator) {
        if let group = coordinator.session.localDragSession?.localContext as? SidebarGroupOrder {
            guard let item = coordinator.items.first, let path = coordinator.destinationIndexPath,
                  let target = groupDestination(for: group, at: path), moveGroup(group, to: target.index) else { return }
            coordinator.drop(item.dragItem, toItemAt: IndexPath(item: 0, section: path.section))
            return
        }
        guard let item = coordinator.items.first,
              let order = coordinator.session.localDragSession?.localContext as? SidebarOrder,
              let destination = order.destination(at: coordinator.destinationIndexPath),
              commit(order, to: destination) else { return }
        let path = IndexPath(item: order.itemIndices[Int(destination)], section: order.section)
        coordinator.drop(item.dragItem, toItemAt: path)
    }
}
