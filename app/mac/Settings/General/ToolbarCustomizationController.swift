import AppKit

@MainActor final class ToolbarCustomizationController: SettingsFormController {
    private let model = ToolbarSettings.shared
    private lazy var table = ToolbarButtonTable(model: model)
    private lazy var reset: ToolButton = SettingsControls.button(L10n.text("恢复默认")) { [weak self] in
        guard let self else { return }
        model.reset()
        table.reloadData()
        reset.isEnabled = false
    }

    override func loadView() {
        super.loadView()
        preferredContentSize = NSSize(width: 410, height: 382)
        form.section(L10n.text("工具栏按钮"))
        table.changed = { [weak self] in
            guard let self else { return }
            reset.isEnabled = !model.isDefault
        }
        let scroll = NSScrollView()
        scroll.drawsBackground = false
        scroll.documentView = table
        scroll.heightAnchor.constraint(equalToConstant: table.rowHeight * CGFloat(model.order.count)).isActive = true
        form.add(scroll)
        reset.isEnabled = !model.isDefault
        form.add(ToolUI.row(reset, NSView(), ToolButton(L10n.text("完成"), key: "\r") { [weak self] in self?.dismiss?() }))
    }
}

@MainActor final class ToolbarButtonTable: SettingsOrderTable, NSTableViewDelegate {
    private let model: ToolbarSettings
    var changed: (() -> Void)?

    init(model: ToolbarSettings) {
        self.model = model
        super.init(frame: .zero)
        let column = NSTableColumn(identifier: .init("toolbar-button"))
        column.resizingMask = .autoresizingMask
        addTableColumn(column)
        headerView = nil
        style = .plain
        backgroundColor = .clear
        rowHeight = 32
        intercellSpacing = .zero
        columnAutoresizingStyle = .lastColumnOnlyAutoresizingStyle
        delegate = self
        setAccessibilityLabel(L10n.text("工具栏按钮"))
        setAccessibilityHelp(L10n.text("按 ⌥↑ 或 ⌥↓ 调整顺序，按空格键查看操作。"))
        configureOrder(keys: { model.order.map(\.rawValue) }, move: { [weak self] row, destination in
            guard let self else { return false }
            model.move(model.order[row], by: destination - row)
            reloadData()
            selectRowIndexes(IndexSet(integer: destination), byExtendingSelection: false)
            scrollRowToVisible(destination)
            changed?()
            return true
        })
    }

    @available(*, unavailable)
    required init?(coder: NSCoder) { fatalError() }

    func tableView(_ tableView: NSTableView, viewFor tableColumn: NSTableColumn?, row: Int) -> NSView? {
        let button = model.order[row]
        let cell = SettingsOrderCell()
        cell.configureHandle(title: button.title, id: "toolbar-order-" + button.rawValue)
        installOrderActions(cell, row: row)
        let toggle = SettingsControls.toggle(button.title, value: model.isShown(button)) { [weak self] checked in
            self?.model.setShown(button, checked)
            self?.changed?()
        }
        let controls = ToolUI.row(cell.handle, toggle, NSView())
        controls.translatesAutoresizingMaskIntoConstraints = false
        cell.addSubview(controls)
        NSLayoutConstraint.activate([
            controls.centerYAnchor.constraint(equalTo: cell.centerYAnchor),
            controls.leadingAnchor.constraint(equalTo: cell.leadingAnchor, constant: 2),
            controls.trailingAnchor.constraint(equalTo: cell.trailingAnchor, constant: -2)
        ])
        return cell
    }
}
