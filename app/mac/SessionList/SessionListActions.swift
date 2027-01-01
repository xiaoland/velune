import AppKit
import VeluneBindings

extension SessionListViewController {
    func activate(row index: Int, flags: NSEvent.ModifierFlags, count: Int) {
        guard tableView.isEnabled, flags.intersection([.command, .shift, .control]).isEmpty,
              let item = item(at: index) else { return }
        switch item.content {
        case .sideChat where count == 1:
            guard let id = item.id.selection else { return }
            setSelection([id])
            open(id, beside: false)
        case .row(let row, _):
            if count == 2 { rename(row.id) }
            else if count == 1 {
                setSelection([row.id])
                open(row.id, beside: flags.contains(.option))
            }
        case .header(let group) where count == 2: editProject(group.section)
        default: break
        }
    }

    func open(_ row: AggregatedRowID, beside: Bool) {
        guard model.renameTarget == nil else { return }
        if let index = snapshot.rowIndex[.row(row)], case .sideChat(let device, let side, _) = snapshot.items[index].content {
            guard device.sideChats[side.parentConversationId]?.sideChatId == side.sideChatId else { return }
            model.openSideChat(on: device.address(of: side.parentConversationId))
            return
        }
        guard let target = list.target(for: row) else { return }
        let device = target.device.store
        let focused = model.focused.store
        guard !device.isShuttingDown, !device.authenticationRunning,
              beside || focused.device !== device || row.conversation != focused.selectedConversationID else { return }
        model.open(device.address(of: row.conversation), resolved: target.conversation, inNewTab: beside)
    }

    func preview(_ id: AggregatedRowID) {
        guard tableView.isEnabled, model.renameTarget == nil,
              let index = snapshot.rowIndex[.row(id)], let row = item(at: index) else { return }
        switch row.content {
        case .sideChat(let device, let side, _):
            model.previewSideChat(side, on: device, from: tableView)
        case .row(let target, _):
            model.previewConversation(target.device.store.address(of: id.conversation),
                                      resolved: target.conversation, from: tableView)
        default: break
        }
    }

    func handleOpenShortcut(_ event: NSEvent) -> Bool {
        let flags = event.modifierFlags.intersection([.command, .shift, .option, .control])
        guard tableView.isEnabled, event.keyCode == 125, flags == .command || flags == [.command, .option] else { return false }
        if !event.isARepeat, let row = selectedRows.only {
            open(row, beside: flags.contains(.option))
        }
        return true
    }

    func rename(_ id: AggregatedRowID) {
        guard let target = list.target(for: id) else { return }
        let targets: [ConversationMenu.Target] = [(list.listStore(for: target.device), target.conversation)]
        guard let operation = ConversationMenu.enabled(.rename, targets: targets) else { return }
        ConversationMenu.perform(operation, in: model)
    }

    func handleKey(_ event: NSEvent) -> Bool {
        guard tableView.isEnabled else { return false }
        if handleOpenShortcut(event) { return true }
        let flags = event.modifierFlags.intersection([.command, .shift, .option, .control])
        if flags == .option, [125, 126].contains(event.keyCode), let id = selectedRows.only,
           let order = conversationOrder(for: id), order.siblings.count > 1 {
            if !event.isARepeat, let destination = order.neighbour(event.keyCode == 126 ? -1 : 1) {
                commitOrder(order, to: destination)
            }
            return true
        }
        if flags.isEmpty {
            switch event.keyCode {
            case 49:
                if !event.isARepeat, let row = selectedRows.only { preview(row) }
                return true
            case 115, 116, 119, 121:
                movePageSelection(event.keyCode)
                return true
            default: break
            }
        }
        if [36, 76].contains(event.keyCode), flags.isEmpty, tableView.selectedRowIndexes.count == 1, let id = selectedRows.first {
            rename(id)
            return true
        }
        if event.keyCode == 51, flags == .command {
            let rows = selectedRows
            guard !rows.isEmpty else { return false }
            let targets: [ConversationMenu.Target] = rows.compactMap { row in
                guard let target = list.target(for: row) else { return nil }
                return (list.listStore(for: target.device), target.conversation)
            }
            let uniqueTargets = ConversationMenu.uniqueTargets(targets)
            guard targets.count == rows.count, let operation = ConversationMenu.enabled(.delete, targets: uniqueTargets) else {
                NSSound.beep()
                return true
            }
            ConversationMenu.perform(operation, in: model)
            return true
        }
        guard flags.isSubset(of: .shift), let text = event.characters, text.count == 1,
              let scalar = text.unicodeScalars.first,
              !CharacterSet.whitespacesAndNewlines.union(.controlCharacters).contains(scalar),
              !(0xF700...0xF8FF).contains(scalar.value) else { return false }
        guard let editor = header.focusSearch() else { return false }
        editor.keyDown(with: event)
        return true
    }

    private func movePageSelection(_ keyCode: UInt16) {
        let rows = snapshot.items.indices.filter { snapshot.items[$0].id.selection != nil }
        guard let first = rows.first, let last = rows.last else { return }
        let current = tableView.selectedRow
        let next: Int
        switch keyCode {
        case 115: next = first
        case 119: next = last
        case 116, 121:
            let down = keyCode == 121
            if current < 0 { next = down ? first : last }
            else {
                let edge = tableView.rect(ofRow: current).midY
                    + (down ? 1 : -1) * tableView.visibleRect.height
                next = down
                    ? rows.first { $0 > current && tableView.rect(ofRow: $0).midY >= edge } ?? last
                    : rows.last { $0 < current && tableView.rect(ofRow: $0).midY <= edge } ?? first
            }
        default: return
        }
        tableView.selectRowIndexes(IndexSet(integer: next), byExtendingSelection: false)
        tableView.scrollRowToVisible(next)
    }

    func editProject(_ section: AggregatedListModel.Section) {
        guard case .project(let id?) = section.key else { return }
        AuxiliaryWindows.shared.manageProjects(projectID: id, on: section.device.store)
    }

    func create(in section: AggregatedListModel.Section) {
        model.createConversation(in: section.key, device: section.device.store)
    }

    func markAllReviewRead(_ group: SessionListSnapshot.Group) {
        guard group.presentation.canMarkRead, let rows = group.section.statusRows else { return }
        let byDevice = Dictionary(grouping: rows.filter { SessionListSnapshot.canMarkRead($0, list: list) }, by: \.device.id)
        for device in list.visibleDevices {
            guard let rows = byDevice[device.id] else { continue }
            list.listStore(for: device).organize(rows.map(\.conversation), .markRead)
        }
    }

    func configure(_ view: NSView, item: SessionListSnapshot.Item, updatingVisibleRow: Bool = false) {
        if case .row(let row, let state) = item.content, let cell = view as? SessionListRowCell {
            let store = list.listStore(for: row.device)
            let actions = ConversationMenu.operations([(store, row.conversation)]).filter { $0.blocked == nil }.map(\.action)
            let data = state.presentation(for: row, canMarkRead: actions.contains(.markRead), canArchive: actions.contains(.archive))
            cell.configure(data, id: row.id, skipUnchanged: updatingVisibleRow, toggle: { [weak self] in
                guard let self, let index = snapshot.rowIndex[.row(row.id)],
                      case .row(let current, _) = snapshot.items[index].content,
                      let fork = current.fork, fork.allowsCollapse else { return }
                list.setForkCollapsed(fork.collapseKey, fork.isExpanded)
            }, read: { [weak self] in
                guard let self, let target = list.target(for: row.id),
                      target.conversation.runtimeID == row.conversation.runtimeID else { return }
                let store = list.listStore(for: target.device)
                guard ConversationMenu.enabled(.markRead, targets: [(store, target.conversation)]) != nil else { return }
                store.organize([row.conversation], .markRead)
            }, archive: { [weak self] in
                guard let self, let target = list.target(for: row.id),
                      target.conversation.runtimeID == row.conversation.runtimeID else { return }
                let targets: [ConversationMenu.Target] = [(list.listStore(for: target.device), target.conversation)]
                guard let operation = ConversationMenu.enabled(.archive, targets: targets) else { return }
                ConversationMenu.perform(operation, in: model)
            })
        } else if case .sideChat(_, _, let data) = item.content, let id = item.id.selection, let cell = view as? SessionListRowCell {
            cell.configure(data, id: id, toggle: {}, read: {}, archive: {})
        } else if case .header(let group) = item.content, let cell = view as? SessionListGroupHeaderCell {
            cell.configure(group.presentation, toggle: { [weak self] in
                guard let self else { return }
                model.setListGroupsCollapsed(list.isExpanded(group.section, browser: model.listBrowser), sections: [group.section])
            }, create: { [weak self] in self?.create(in: group.section) },
               markRead: { [weak self] in self?.markAllReviewRead(group) })
        } else if let cell = view as? SessionListAuxiliaryCell {
            configureAuxiliary(cell, item: item)
        }
    }

    private func configureAuxiliary(_ cell: SessionListAuxiliaryCell, item: SessionListSnapshot.Item) {
        switch item.content {
        case .archivedBanner:
            cell.configure(title: L10n.text("已归档的会话"), button: L10n.text("返回")) { [weak self] in self?.model.aggregated.setArchived(false) }
        case .searchFailure(let failure):
            let title = failure.partial
                ? (list.showsMultipleDevices ? L10n.text("{0}：{1}", failure.device.name, L10n.text("搜索结果不完整")) : L10n.text("搜索结果不完整"))
                : (list.showsMultipleDevices ? L10n.text("无法搜索{value}", failure.device.name) : L10n.text("无法搜索会话"))
            cell.configure(title: title,
                           detail: failure.detail, button: L10n.text("重试"), buttonLabel: L10n.text("重试搜索{value}", failure.device.name),
                           loading: failure.retrying, enabled: !failure.retrying) { [weak self] in self?.list.retrySearch(on: failure.device) }
        case .deviceError(let device, let detail, let retrying):
            cell.configure(title: list.showsMultipleDevices ? L10n.text("无法更新{value}的会话", device.name) : L10n.text("无法更新会话列表"),
                           detail: detail, button: L10n.text("重试"), loading: retrying, enabled: !retrying) { [weak self] in self?.list.retryList(on: device) }
        case .pending(let device):
            let status = DeviceHub.shared?.statusText(for: device.peerID ?? "") ?? L10n.text("未连接")
            let retrying = device.store.connectionRetryFeedback.phase == .reading
            cell.configure(title: L10n.text("{0}（{1}）", device.name, status), button: L10n.text("重试"),
                           loading: retrying, enabled: !retrying) { [weak self] in self?.list.retry(device) }
        case .searching: cell.configure(title: L10n.text("正在搜索会话…"), loading: true)
        case .noMatches: cell.configure(title: L10n.text("没有匹配的会话"))
        case .clearFilters: cell.configure(button: L10n.text("清除筛选")) { [weak self] in self?.model.clearListFilters() }
        case .emptyArchive: cell.configure(title: L10n.text("没有已归档的会话"))
        case .truncation(let count): cell.configure(title: L10n.text("只显示前 {value} 个匹配", count))
        case .page(let source, let loading, let error, let name):
            cell.page(loaded: source.group.loaded, total: source.group.total, loading: loading, error: error,
                      source: name) { [weak self] in self?.list.load(source) }
        case .row, .sideChat, .header: break
        }
    }
}
