#if DEBUG
import UIKit

@MainActor
extension PreviewData {
    static func validateDockHeaders(in store: WindowStore) {
        let controller = WorkspaceController(windowStore: store)
        controller.usesDocks = true
        let sidebar = SidebarViewController(controller: controller)
        sidebar.setDockHeader(true)
        let list = UINavigationController(rootViewController: sidebar)
        list.isNavigationBarHidden = true
        // An offline or still-loading host must not trap the user in its list.
        let menus = sidebar.dockMenuItems().compactMap { $0 as? UIMenu }
        func checkAlignment(_ items: [UIMenuElement]) {
            let rows = items.filter { element in
                guard let menu = element as? UIMenu else { return true }
                return !menu.options.contains(.displayInline)
            }
            assert(Set(rows.map { $0.image != nil }).count <= 1, "Mixed menu images: \(rows.map(\.title))")
            for menu in items.compactMap({ $0 as? UIMenu }) { checkAlignment(menu.children) }
        }
        checkAlignment(sidebar.dockMenuItems())
        let filters = menus.filter { $0.options.contains(.displayInline) }.flatMap(\.children)
        let devices = filters.compactMap { $0 as? UIMenu }.filter { $0.title == L10n.text("设备") }
        assert(devices.count == 1 && devices.first?.subtitle == store.filterTitle)
        assert(devices.first?.children.contains { $0.title == L10n.text("管理设备…") } == true)
        func searchField(in view: UIView) -> UIView? {
            if view.accessibilityIdentifier == "dock-session-search" { return view }
            return view.subviews.lazy.compactMap { searchField(in: $0) }.first
        }
        func make(_ kind: ToolWindowKind) -> UIViewController {
            switch kind {
            case .list: list
            case .composer: SharedComposerViewController()
            case .outline, .agents, .backgroundTasks:
                UINavigationController(rootViewController: ConversationInspectorViewController(controller: controller, panel: kind.panel))
            }
        }
        for side in [DockSide.left, .right] {
            let area = DockAreaViewController(side, controller: controller)
            area.view.frame = CGRect(x: 0, y: 0, width: side == .left ? 260 : 520, height: 620)
            var layout = ToolWindowLayout()
            func render(_ kinds: [ToolWindowKind]) {
                for kind in kinds { layout.move(kind, to: .docked(side)) }
                area.removeTools(except: kinds)
                area.apply(kinds, layout: layout, make: make)
                area.view.layoutIfNeeded()
                for kind in kinds {
                    guard let header = area.visibleHeader(kind) else { preconditionFailure("Missing visible dock header for \(side) \(kind)") }
                    assert(header.bounds.height == ToolHeaderView.height(for: area.traitCollection))
                    assert(header.backgroundColor == UIColor.secondarySystemBackground)
                    if kind == .list {
                        guard let search = searchField(in: sidebar.view) else { preconditionFailure("Missing search in the list body") }
                        assert(sidebar.dockPrimaryAction.isDescendant(of: header) && list.isNavigationBarHidden)
                        assert(search.convert(search.bounds, to: area.view).minY >= header.convert(header.bounds, to: area.view).maxY)
                        let create = sidebar.dockPrimaryAction
                        let filter = sidebar.dockMenuButton
                        let first = create.convert(create.bounds, to: header)
                        let next = filter.convert(filter.bounds, to: header)
                        assert(first.size == next.size && first.width == first.height, "An action grew with the dock")
                        assert(abs(first.midX - next.midX) == first.width && first.midY == next.midY,
                               "New and Filter should have adjacent, nonoverlapping targets")
                    }
                }
            }
            for kind in ToolWindowKind.allCases { render([kind]) }
            render([.list, .outline])
            render([])
            assert(area.visibleHeader(.list) == nil)
        }
        let bottom = DockAreaViewController(.bottom, controller: controller)
        bottom.view.frame = CGRect(x: 0, y: 0, width: 400, height: 200)
        bottom.apply([.composer], layout: ToolWindowLayout(), make: make)
        bottom.view.layoutIfNeeded()
        assert(bottom.visibleHeader(.composer) == nil, "A standalone bottom composer keeps its existing presentation")
        print("PASS iPad dock headers, shared search placement and bottom counterexample")
    }
}
#endif
