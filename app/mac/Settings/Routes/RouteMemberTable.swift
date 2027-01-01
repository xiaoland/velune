import AppKit
import VeluneBindings

/// Keep the draft by model key so selecting, moving or scrolling a row never commits or discards an edit.
@MainActor final class RouteMemberTable: SettingsOrderTable, NSTableViewDelegate {
    private let store: DeviceStore
    private(set) var members: [String]
    private(set) var standby: Set<String>
    private var weightText: [String: String]
    private var listHeight: NSLayoutConstraint?
    private var minimumListHeight: NSLayoutConstraint?
    private let empty = ToolUI.label(L10n.text("尚未添加模型"), secondary: true)
    private let columnHeadings = RouteMemberCell.valueColumns(
        weight: ProviderSettingsLayout.caption(L10n.text("权重值")),
        share: ProviderSettingsLayout.caption(L10n.text("占比")))
    private lazy var removeButton = ToolButton("") { [weak self] in
        guard let self, let key = selectedKey else { return }
        remove(key)
    }
    let reorderHint = ToolUI.label(L10n.text("⌥↑↓ 调整顺序"), secondary: true)
    var membersChanged: (() -> Void)?
    var weightChanged: (() -> Void)?
    var weighted: Bool {
        didSet {
            guard oldValue != weighted else { return }
            columnHeadings.isHidden = !weighted || members.isEmpty
            reloadData()
        }
    }

    init(store: DeviceStore, route: ModelRoute) {
        self.store = store
        members = route.members
        standby = Set(route.standby)
        weightText = route.weights.mapValues { String($0) }
        weighted = route.strategy == .weight
        super.init(frame: .zero)
        let column = NSTableColumn(identifier: .init("member"))
        column.resizingMask = .autoresizingMask
        addTableColumn(column)
        headerView = nil
        style = .plain
        backgroundColor = .clear
        let textHeight = [SettingsControls.font(), SettingsInspector.caption()].reduce(CGFloat.zero) {
            $0 + ceil($1.ascender - $1.descender + $1.leading)
        }
        rowHeight = max(44, textHeight + 8)
        intercellSpacing = .zero
        columnAutoresizingStyle = .lastColumnOnlyAutoresizingStyle
        delegate = self
        setAccessibilityLabel(L10n.text("路由模型"))
        setAccessibilityIdentifier("model-route-members")
        reorderHint.isHidden = true
        reorderHint.font = SettingsInspector.caption()
        reorderHint.textColor = SettingsInspector.secondaryText
        configureOrder(keys: { [weak self] in self?.members ?? [] },
                       move: { [weak self] in self?.move($0, to: $1) ?? false },
                       remove: { [weak self] in self?.remove($0) })
    }

    @available(*, unavailable)
    required init?(coder: NSCoder) { fatalError() }

    var weights: [String: UInt32]? {
        guard weighted else { return [:] }
        var values: [String: UInt32] = [:]
        for key in members {
            guard let value = UInt32(weightText[key] ?? "1"), value > 0 else { return nil }
            values[key] = value
        }
        return values
    }

    func appendEditor(to form: SettingsFormView, add: NSButton) {
        let margin = NSView()
        let headings = ToolUI.row(columnHeadings, margin, spacing: 0)
        headings.distribution = .fill
        form.section(L10n.text("成员"), trailing: headings)
        let scroll = NSScrollView()
        scroll.documentView = self
        scroll.hasVerticalScroller = true
        scroll.autohidesScrollers = true
        scroll.borderType = .noBorder
        scroll.drawsBackground = false
        listHeight = scroll.heightAnchor.constraint(equalToConstant: 0)
        listHeight?.priority = .init(500)
        listHeight?.isActive = true
        minimumListHeight = scroll.heightAnchor.constraint(greaterThanOrEqualToConstant: 0)
        minimumListHeight?.isActive = true
        let host = NSView()
        ToolUI.pin(scroll, in: host)
        ToolUI.center(empty, in: host)
        form.add(host)
        // The clip view excludes both the group padding and any non-overlay scrollbar.
        margin.leadingAnchor.constraint(equalTo: scroll.contentView.trailingAnchor).isActive = true
        add.setAccessibilityLabel(L10n.text("添加模型"))
        add.setAccessibilityIdentifier("model-route-add")
        removeButton.setAccessibilityIdentifier("model-route-remove")
        removeButton.setAccessibilityLabel(L10n.text("移除所选模型"))
        for button in [add, removeButton] { button.isBordered = false }
        let actions = SettingsControls.listActions(add: add, remove: removeButton)
        form.add(ToolUI.row(actions, NSView(), reorderHint))
        updateMembership()
    }

    func appendMembers(_ keys: [String]) {
        let first = members.count
        members.append(contentsOf: keys)
        reload(selecting: first)
    }

    func setEditingEnabled(_ enabled: Bool) {
        isEnabled = enabled
        updateActions()
        reloadData()
    }

    private func updateMembership() {
        let rows = max(1, members.count)
        minimumListHeight?.constant = rowHeight * CGFloat(min(2, rows))
        listHeight?.constant = rowHeight * CGFloat(min(3, rows))
        empty.isHidden = !members.isEmpty
        columnHeadings.isHidden = !weighted || members.isEmpty
        setAccessibilityHelp(members.count > 1 ? L10n.text("按 ⌥↑ 或 ⌥↓ 调整顺序，按空格键查看操作。") : nil)
        updateActions()
    }

    private func reload(selecting index: Int) {
        reloadData()
        if members.indices.contains(index) {
            selectRowIndexes(IndexSet(integer: index), byExtendingSelection: false)
            scrollRowToVisible(index)
        }
        updateMembership()
        membersChanged?()
    }

    private func remove(_ key: String) {
        guard isEnabled, let row = members.firstIndex(of: key), window?.makeFirstResponder(self) != false else { return }
        standby.remove(key)
        members.remove(at: row)
        reload(selecting: min(row, members.count - 1))
    }

    override func appendMemberActions(to menu: NSMenu, key: String) {
        let item = menu.command(L10n.text("仅作后备")) { [weak self] in
            guard let self, let index = members.firstIndex(of: key) else { return }
            if !standby.insert(key).inserted { standby.remove(key) }
            reload(selecting: index)
        }
        item.state = standby.contains(key) ? .on : .off
    }

    private func move(_ row: Int, to destination: Int) -> Bool {
        guard window?.makeFirstResponder(self) != false else { return false }
        let key = members.remove(at: row)
        members.insert(key, at: destination)
        reload(selecting: destination)
        return true
    }

    private func updateActions() {
        ToolUI.availability(removeButton, blocked: !isEnabled || selectedKey == nil ? L10n.text("请选择要移除的模型。") : nil,
                            help: L10n.text("移除所选模型（Delete）"))
        reorderHint.isHidden = window?.firstResponder !== self || selectedKey == nil || members.count < 2 || !isEnabled
    }

    override func becomeFirstResponder() -> Bool {
        let accepted = super.becomeFirstResponder()
        if accepted { updateActions() }
        return accepted
    }

    override func resignFirstResponder() -> Bool {
        let accepted = super.resignFirstResponder()
        if accepted { reorderHint.isHidden = true }
        return accepted
    }

    func tableViewSelectionDidChange(_ notification: Notification) { updateActions() }

    override func validateProposedFirstResponder(_ responder: NSResponder, for event: NSEvent?) -> Bool {
        // The first click on a weight edits it, even when its row isn't selected.
        if let field = responder as? ToolField, field.isEditable, field.isEnabled, field.isDescendant(of: self) {
            return true
        }
        return super.validateProposedFirstResponder(responder, for: event)
    }

    private func total(_ values: [String: UInt32]?, for key: String) -> Double? {
        values?.filter { standby.contains($0.key) == standby.contains(key) }.values.reduce(0.0) { $0 + Double($1) }
    }

    func tableView(_ tableView: NSTableView, viewFor tableColumn: NSTableColumn?, row: Int) -> NSView? {
        let key = members[row]
        let cell = RouteMemberCell(row: row, key: key, member: store.routeMember(key), child: store.childRoute(key), standby: standby.contains(key), weight: weighted ? weightText[key] ?? "1" : nil,
                                   enabled: isEnabled, reorderable: members.count > 1, beganEditing: { [weak self] in
            // The list's minus button should never act on a previously selected model.
            guard let self, let index = members.firstIndex(of: key), selectedRow != index else { return }
            selectRowIndexes(IndexSet(integer: index), byExtendingSelection: false)
        }) { [weak self] text in
            guard let self else { return }
            weightText[key] = text
            let values = weights
            // Updating just the labels keeps the field editor, caret and undo history intact.
            for index in members.indices {
                let cell = view(atColumn: 0, row: index, makeIfNecessary: false) as? RouteMemberCell
                cell?.updateShare(weight: values?[members[index]], total: total(values, for: members[index]))
            }
            weightChanged?()
        }
        if weighted {
            let values = weights
            cell.updateShare(weight: values?[key], total: total(values, for: key))
        }
        installOrderActions(cell, row: row)
        return cell
    }
}
