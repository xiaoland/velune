import AppKit

extension SessionListViewController {
    func numberOfRows(in tableView: NSTableView) -> Int { snapshot.items.count }
    func tableView(_ tableView: NSTableView, heightOfRow row: Int) -> CGFloat {
        let base = item(at: row)?.height ?? 29
        return max(base, ceil((base - 8) * rowScale) + 8)
    }
    func tableView(_ tableView: NSTableView, shouldSelectRow row: Int) -> Bool { item(at: row)?.id.selection != nil }

    func tableView(_ tableView: NSTableView, rowViewForRow row: Int) -> NSTableRowView? {
        let id = NSUserInterfaceItemIdentifier("session-list-row-background")
        if let reused = tableView.makeView(withIdentifier: id, owner: nil) as? SessionListRowView {
            #if VELUNE_DEV_CHECKS
            reusedRows += 1
            #endif
            return reused
        }
        let view = SessionListRowView()
        view.identifier = id
        return view
    }

    func tableView(_ tableView: NSTableView, viewFor tableColumn: NSTableColumn?, row: Int) -> NSView? {
        guard let item = item(at: row) else { return nil }
        let id: NSUserInterfaceItemIdentifier
        switch item.content {
        case .row, .sideChat: id = SessionListRowCell.reuseID
        case .header: id = SessionListGroupHeaderCell.reuseID
        default: id = SessionListAuxiliaryCell.reuseID
        }
        let cell: NSView
        if let reused = tableView.makeView(withIdentifier: id, owner: nil) {
            cell = reused
            #if VELUNE_DEV_CHECKS
            reusedCells += 1
            #endif
        } else {
            switch item.content {
            case .row, .sideChat: cell = SessionListRowCell()
            case .header: cell = SessionListGroupHeaderCell()
            default: cell = SessionListAuxiliaryCell()
            }
        }
        configure(cell, item: item)
        return cell
    }

    func applyRowScale(_ scale: CGFloat) {
        let clip = scrollView.contentView
        let viewport = tableView.visibleRect
        let first = tableView.rows(in: viewport).location
        let anchor = snapshot.items.indices.contains(first) ? tableView.rect(ofRow: first) : nil
        rowScale = scale
        header.updateFonts()
        NSAnimationContext.runAnimationGroup { context in
            context.duration = 0
            tableView.noteHeightOfRows(withIndexesChanged: IndexSet(integersIn: snapshot.items.indices))
        }
        if let anchor, anchor.height > 0, !viewport.isEmpty {
            let fraction = (viewport.minY - anchor.minY) / anchor.height
            let row = tableView.rect(ofRow: first)
            let delta = row.minY + fraction * row.height - tableView.visibleRect.minY
            let proposed = clip.bounds.offsetBy(dx: 0, dy: delta.rounded())
            clip.scroll(to: clip.constrainBoundsRect(proposed).origin)
            scrollView.reflectScrolledClipView(clip)
        }
        refreshVisibleCells()
    }

    func refreshVisibleCells() {
        tableView.enumerateAvailableRowViews { [weak self] _, index in
            guard let self, let item = item(at: index),
                  let cell = tableView.view(atColumn: 0, row: index, makeIfNecessary: false) else { return }
            configure(cell, item: item)
        }
    }

}
