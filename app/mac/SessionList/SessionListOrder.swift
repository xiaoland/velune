import AppKit
import VeluneBindings

/// Capture one visible group at drag start. A refresh may insert a row while
/// AppKit tracks the pointer. Never submit a move against a different snapshot.
@MainActor struct SessionListOrder {
    let id: AggregatedRowID
    let section: String
    let source: UInt32
    let entries: [ConversationOrderRow]
    let tableRows: [Int]
    let plan: ConversationOrderPlan
    let siblings: [UInt32]
    let store: DeviceStore

    init?(id: AggregatedRowID, snapshot: SessionListSnapshot) {
        guard let index = snapshot.rowIndex[.row(id)],
              let section = snapshot.items[index].sectionID,
              let group = snapshot.sections.first(where: { $0.id == section }),
              conversationGroupAllowsReorder(group: group.key),
              case .row(let current, _) = snapshot.items[index].content else { return nil }
        var entries: [ConversationOrderRow] = []
        var indices: [Int] = []
        let localHost = DeviceHub.shared?.state?.deviceId ?? "local"
        for (i, item) in snapshot.items.enumerated() where item.sectionID == section {
            guard case .row(let row, _) = item.content else { continue }
            let value = row.conversation
            let session = ProjectSessionAddress(hostId: row.device.peerID ?? localHost,
                runtimeId: value.runtimeID, conversationId: value.id)
            entries.append(ConversationOrderRow(session: session,
                forkParentId: group.contentRows == nil ? value.forkParentID : nil, positions: value.positions))
            indices.append(i)
        }
        guard let start = indices.firstIndex(of: index) else { return nil }
        let plan = ConversationOrderPlan(group: group.key, rows: entries)
        let siblings = plan.siblings(source: UInt32(start))
        guard siblings.count > 1 || plan.restore() != nil else { return nil }
        self.id = id
        self.section = section
        source = UInt32(start)
        self.entries = entries
        self.tableRows = indices
        self.plan = plan
        self.siblings = siblings
        store = current.device.store
    }

    func neighbour(_ offset: Int) -> UInt32? {
        guard let index = siblings.firstIndex(of: source), siblings.indices.contains(index + offset) else { return nil }
        return siblings[index + offset]
    }

    func drop(at row: Int, operation: NSTableView.DropOperation) -> (destination: UInt32, gap: Int)? {
        // Use only boundaries between sibling subtrees. Do not split off a
        // side chat (a temporary leaf with no independent order).
        for sibling in siblings where sibling != source {
            let start = tableRows[Int(sibling)]
            let end = Int(plan.endIndex(row: sibling))
            let after = end < tableRows.count ? tableRows[end] : tableRows[end - 1] + 1
            let gap = sibling < source ? start : after
            if operation == .on ? (start..<after).contains(row) : row == gap {
                return (sibling, gap)
            }
        }
        return nil
    }
}

extension SessionListViewController {
    func conversationOrder(for id: AggregatedRowID) -> SessionListOrder? {
        guard !list.archived, !list.usesFullListSearch else { return nil }
        return SessionListOrder(id: id, snapshot: snapshot)
    }

    @discardableResult
    func commitOrder(_ order: SessionListOrder, to destination: UInt32?) -> Bool {
        guard let current = conversationOrder(for: order.id), current.section == order.section,
              current.entries == order.entries, current.source == order.source else { return false }
        let operation: ProjectLibraryOperation?
        if let destination {
            operation = order.plan.moveTo(source: order.source, destination: destination)
        } else {
            operation = order.plan.restore()
        }
        guard let operation else { return false }
        let store = order.store
        store.manageConversationsAsync(source: L10n.text("调整会话顺序"), ids: [order.id.conversation], operation: {
            try await store.saveConversationOrder(operation)
            return true
        }) { _ in }
        return true
    }

    func addOrderMenu(for id: AggregatedRowID, to menu: NSMenu) {
        guard let order = conversationOrder(for: id) else { return }
        menu.group(L10n.text("调整顺序")) { submenu in
            if order.siblings.count > 1 {
                for offset in [-1, 1] {
                    let destination = order.neighbour(offset)
                    let item = submenu.command(offset < 0 ? L10n.text("上移") : L10n.text("下移"),
                                               enabled: destination != nil) { [weak self] in
                        if let destination { self?.commitOrder(order, to: destination) }
                    }
                    item.keyEquivalent = String(UnicodeScalar(offset < 0 ? NSUpArrowFunctionKey : NSDownArrowFunctionKey)!)
                    item.keyEquivalentModifierMask = .option
                }
                submenu.command(L10n.text("移到最前"), enabled: order.source != order.siblings.first) { [weak self] in
                    self?.commitOrder(order, to: order.siblings.first)
                }
                submenu.command(L10n.text("移到最后"), enabled: order.source != order.siblings.last) { [weak self] in
                    self?.commitOrder(order, to: order.siblings.last)
                }
            }
            if order.plan.restore() != nil {
                if !submenu.items.isEmpty { submenu.divider() }
                submenu.command(L10n.text("恢复自动排序")) { [weak self] in self?.commitOrder(order, to: nil) }
            }
        }
    }
}
