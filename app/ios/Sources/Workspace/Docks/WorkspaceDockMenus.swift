import UIKit

@MainActor
extension WorkspaceController {
    func moveTool(_ kind: ToolWindowKind, to place: ToolPlace) {
        if inspectorVisible, inspectorPanel.tool == kind { inspectorVisible = false }
        windowStore.mutate { $0.tools.move(kind, to: place) }
    }

    func positionMenu(for kind: ToolWindowKind, symbol: String? = nil) -> UIMenu {
        let current = windowStore.layout.tools[kind].place
        return UIMenu(title: L10n.text("{value}位置", kind.title), image: symbol.flatMap { UIImage(systemName: $0) }, children: ToolChoice.all(for: kind).map { choice in
            UIAction(title: choice.title, state: current == choice.place ? .on : .off) { [weak self] _ in
                self?.moveTool(kind, to: choice.place)
            }
        })
    }

    func dockMenuItems() -> [UIMenuElement] {
        guard usesDocks else { return [] }
        let layout = windowStore.layout.tools
        let kinds = ToolWindowKind.allCases.filter { $0 != .list }
        var entries: [UIMenuElement] = kinds.map { positionMenu(for: $0) }
        var visibility: [UIMenuElement] = DockSide.allCases.map { side in
            UIAction(title: layout.isOpen(side) ? L10n.text("隐藏{value}区域", side.title) : L10n.text("显示{value}区域", side.title)) { [weak self] _ in
                if side == .bottom { self?.perform(.bottomArea) }
                else { self?.windowStore.mutate { $0.tools.toggleArea(side) } }
            }
        }
        visibility.append(UIAction(title: WorkspaceCommand.editorOnly.title, state: layout.editorOnly == nil ? .off : .on) { [weak self] _ in
            self?.perform(.editorOnly)
        })
        entries.append(UIMenu(options: .displayInline, children: visibility))
        for (side, widths): (DockSide, [Double]) in [(.left, [230, 270, 310]), (.right, [310, 350, 390])] where layout.isOpen(side) {
            let choices = zip(widths, [L10n.text("窄"), L10n.text("标准"), L10n.text("宽")]).map { width, title in
                UIAction(title: title, state: layout.width(in: side) == width ? .on : .off) { [weak self] _ in
                    self?.windowStore.mutate {
                        if side == .left { $0.tools.leftWidth = width }
                        else { $0.tools.rightWidth = width }
                    }
                }
            }
            entries.append(UIMenu(title: L10n.text("{value}区域宽度", side.title), children: choices))
        }
        return entries
    }

    func panelMenuItems() -> [UIMenuElement] {
        let layout = windowStore.layout.tools
        return ConversationPanel.allCases.map { panel in
            let open = (usesDocks && layout.isOpen(panel.tool)) || (inspectorVisible && inspectorPanel == panel)
            return UIAction(title: panel.title, image: UIImage(systemName: panel.symbol), attributes: model == nil && !open ? .disabled : [],
                            state: open ? .on : .off) { [weak self] _ in self?.togglePanel(panel) }
        }
    }
}
