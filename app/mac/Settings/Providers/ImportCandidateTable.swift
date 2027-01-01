import AppKit
import VeluneBindings

/// A provider checkbox applies to the eligible children in the current filter.
@MainActor final class ImportCandidateTable: NSObject, NSTableViewDataSource, NSTableViewDelegate {
    struct Row {
        let provider: ImportProviderCandidate
        let model: ImportModelCandidate?
        let keys: [String]
        let state: NSControl.StateValue
        let status: String
        let blocked: String?
        var expanded = true

        var name: String {
            guard let model else { return provider.name }
            return model.name.isEmpty ? model.providerModelId : model.name
        }
    }

    let scroll = NSScrollView()
    private let table = NSTableView()
    private var toggledDisclosure: (id: String, expanded: Bool, focused: Bool)?
    var rows: [Row] = [] { didSet { table.reloadData() } }
    var toggle: ((Row) -> Void)?
    var disclosure: ((Row) -> Void)?
    var inspect: ((Row, NSView) -> Void)?
    var busy = false {
        didSet { if oldValue != busy { table.reloadData() } }
    }

    override init() {
        super.init()
        table.dataSource = self
        table.delegate = self
        table.style = .plain
        table.intercellSpacing = .zero
        table.columnAutoresizingStyle = .lastColumnOnlyAutoresizingStyle
        table.rowHeight = 34
        table.headerView = nil
        table.setAccessibilityLabel(L10n.text("候选模型"))
        let column = NSTableColumn(identifier: .init("candidate"))
        column.resizingMask = .autoresizingMask
        table.addTableColumn(column)
        scroll.documentView = table
        scroll.hasVerticalScroller = true
        scroll.autohidesScrollers = true
        scroll.borderType = .bezelBorder
    }

    func numberOfRows(in tableView: NSTableView) -> Int { rows.count }
    func tableView(_ tableView: NSTableView, isGroupRow row: Int) -> Bool { rows[row].model == nil }
    func tableView(_ tableView: NSTableView, shouldSelectRow row: Int) -> Bool { false }

    func tableView(_ tableView: NSTableView, viewFor tableColumn: NSTableColumn?, row: Int) -> NSView? {
        let item = rows[row]
        let group = item.model == nil
        let line = ToolUI.row()
        line.edgeInsets = NSEdgeInsets(top: 0, left: group ? 8 : 8 + DisclosureGlyph.indent, bottom: 0, right: 10)
        if group {
            let expand = DisclosureRow(item.name) { [weak self] in
                guard let self else { return }
                let focused = (table.window?.firstResponder as? DisclosureRow).map { self.table.row(for: $0) == row } ?? false
                toggledDisclosure = (item.provider.id, item.expanded, focused)
                disclosure?(item)
            }
            expand.setExpanded(item.expanded)
            if let transition = toggledDisclosure, transition.id == item.provider.id, transition.expanded != item.expanded {
                toggledDisclosure = nil
                expand.restoreTransition(from: transition.expanded, expanded: item.expanded, focused: transition.focused)
            }
            expand.setContentHuggingPriority(.defaultLow, for: .horizontal)
            line.addArrangedSubview(expand)
        }
        let check = ToolToggle(item.name, checked: item.state == .on) { [weak self] _ in self?.toggle?(item) }
        check.allowsMixedState = item.state == .mixed
        check.state = item.state
        check.lineBreakMode = .byTruncatingTail
        check.setContentCompressionResistancePriority(.defaultLow, for: .horizontal)
        if group { check.font = .systemFont(ofSize: NSFont.systemFontSize, weight: .semibold) }
        check.setAccessibilityLabel(group ? L10n.text("选择 {value} 的筛选结果", item.name) : L10n.text("导入 {value}", item.name))
        let help = group ? item.name + "\n" + L10n.text("选择或清除此组中符合筛选条件的可导入模型。") : item.name
        ToolUI.availability(check, blocked: busy ? L10n.text("正在处理配置。") : item.blocked, help: help)
        if group {
            check.title = ""
            check.setContentHuggingPriority(.required, for: .horizontal)
        }
        line.addArrangedSubview(check)
        if let model = item.model, model.providerModelId != item.name {
            let id = ProviderSettingsLayout.caption(model.providerModelId)
            id.lineBreakMode = .byTruncatingMiddle
            line.addArrangedSubview(id)
            id.widthAnchor.constraint(lessThanOrEqualTo: line.widthAnchor, multiplier: 0.42).isActive = true
        }
        if !group { line.addArrangedSubview(NSView()) }
        if !item.status.isEmpty {
            let status = ProviderSettingsLayout.caption(item.status)
            status.setContentCompressionResistancePriority(.required, for: .horizontal)
            line.addArrangedSubview(status)
        }
        let info = NSButton(title: "", target: self, action: #selector(inspectRow(_:)))
        info.image = NSImage(systemSymbolName: "info.circle", accessibilityDescription: nil)
        info.imagePosition = .imageOnly
        info.isBordered = false
        info.toolTip = L10n.text("查看{value}的详情", item.name)
        info.setAccessibilityLabel(info.toolTip)
        line.addArrangedSubview(info)
        return line
    }

    @objc private func inspectRow(_ sender: NSButton) {
        let index = table.row(for: sender)
        if rows.indices.contains(index) { inspect?(rows[index], sender) }
    }
}
