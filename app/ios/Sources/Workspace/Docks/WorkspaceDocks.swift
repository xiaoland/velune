import UIKit

/// The panes already coalesce layout, focus and title changes. Apply their
/// final selection here, after a tab move has released its previous owner.
@MainActor
final class WorkspaceDocks {
    private weak var host: WorkspaceViewController?
    private let controller: WorkspaceController
    private let detail: DetailViewController
    private let sidebar: SidebarViewController
    private let list: UINavigationController
    let left: DockAreaViewController
    let right: DockAreaViewController
    let shared = SharedComposerViewController()
    private var applied: ToolWindowLayout?
    private var areas: [DockAreaViewController] { [left, right, detail.bottom] }

    init(host: WorkspaceViewController, sidebar: SidebarViewController, detail: DetailViewController) {
        self.host = host
        controller = host.controller
        self.detail = detail
        self.sidebar = sidebar
        list = UINavigationController(rootViewController: sidebar)
        left = DockAreaViewController(.left, controller: controller)
        right = DockAreaViewController(.right, controller: controller)
    }

    func render(_ conversation: ConversationViewController?, focus: Bool) {
        let layout = controller.usesDocks ? controller.windowStore.layout.tools : ToolWindowLayout()
        let wasEditing = shared.bar?.hasTextFocus == true
        let side = layout[.list].place.side
        let sideList = controller.usesDocks && (side == .left || side == .right)
        let restoreSearch = (applied?[.list].place != layout[.list].place || sidebar.usesDockHeader != sideList) && sidebar.searchFocused
        if sidebar.usesDockHeader != sideList {
            sidebar.setDockHeader(sideList)
            list.setNavigationBarHidden(sideList, animated: false)
            for area in [left, right] { area.viewIfLoaded?.setNeedsLayout() }
        }
        if applied != layout {
            let previous = applied
            applied = layout
            for area in areas { area.removeTools(except: layout.tools(in: area.side)) }
            for area in areas { area.apply(layout.tools(in: area.side), layout: layout, make: makeTool) }
            detail.setBottom(height: layout.isOpen(.bottom) ? layout.bottomHeight : nil)
            if previous?.isOpen(.right) != layout.isOpen(.right) || previous?.rightWidth != layout.rightWidth {
                detail.setInspector(layout.isOpen(.right) ? right : nil, width: layout.width(in: .right), animated: previous != nil)
            }
            host?.preferredPrimaryColumnWidth = layout.width(in: .left)
            if controller.usesDocks, previous?.isOpen(.left) != layout.isOpen(.left) {
                let open = layout.isOpen(.left)
                host?.preferredDisplayMode = open ? .oneBesideSecondary : .secondaryOnly
                if previous != nil, let host, !host.isCollapsed, (host.displayMode != .secondaryOnly) != open {
                    if open { host.show(.primary) } else { host.hide(.primary) }
                }
            }
        }
        let visible = layout.isOpen(.composer)
        shared.display(visible ? conversation?.composer : nil)
        if visible, focus || (wasEditing && shared.bar?.hasTextFocus != true) {
            reveal(.composer)
            shared.bar?.requestFocus()
        } else if restoreSearch, layout.isOpen(.list) {
            reveal(.list)
            sidebar.focusSearch()
        }
    }

    func reveal(_ kind: ToolWindowKind) {
        areas.first { $0.content(kind) != nil }?.reveal(kind)
    }

    private func makeTool(_ kind: ToolWindowKind) -> UIViewController {
        switch kind {
        case .list: return list
        case .composer: return shared
        case .outline, .agents, .backgroundTasks:
            let panel = ConversationInspectorViewController(controller: controller, panel: kind.panel)
            // Keep the task detail stack, with tool chrome supplied by the dock.
            let navigation = UINavigationController(rootViewController: panel)
            navigation.isNavigationBarHidden = true
            return navigation
        }
    }

    #if DEBUG
    var inspector: ConversationInspectorViewController? {
        for area in [right, detail.bottom, left] {
            for panel in ConversationPanel.allCases {
                if let nav = area.content(panel.tool) as? UINavigationController, nav.viewIfLoaded?.window != nil {
                    return nav.viewControllers.first as? ConversationInspectorViewController
                }
            }
        }
        return nil
    }
    #endif
}

/// Mount the focused conversation's existing editor, including its native
/// input methods, attachment delegates and execution menu. No draft handoff.
@MainActor
final class SharedComposerViewController: UIViewController {
    private let empty = UILabel()
    private(set) weak var bar: ComposerBarView?

    override func viewDidLoad() {
        super.viewDidLoad()
        view.backgroundColor = .systemBackground
        empty.text = L10n.text("选择会话以输入")
        empty.textColor = .secondaryLabel
        empty.textAlignment = .center
        empty.translatesAutoresizingMaskIntoConstraints = false
        empty.isHidden = bar != nil
        view.addSubview(empty)
        NSLayoutConstraint.activate([
            empty.centerXAnchor.constraint(equalTo: view.safeAreaLayoutGuide.centerXAnchor),
            empty.centerYAnchor.constraint(equalTo: view.safeAreaLayoutGuide.centerYAnchor),
        ])
    }

    func display(_ next: ComposerBarView?) {
        loadViewIfNeeded()
        guard bar !== next else { return }
        if bar?.superview === view { bar?.removeFromSuperview() }
        bar = next
        empty.isHidden = next != nil
        guard let next else { return }
        view.addSubview(next)
        let area = view.safeAreaLayoutGuide
        NSLayoutConstraint.activate([
            next.leadingAnchor.constraint(equalTo: area.leadingAnchor),
            next.trailingAnchor.constraint(equalTo: area.trailingAnchor),
            next.topAnchor.constraint(equalTo: area.topAnchor),
            next.bottomAnchor.constraint(equalTo: area.bottomAnchor),
        ])
    }
}

#if DEBUG
extension WorkspaceDocks {
    func report(leftVisible: Bool) -> [String: Any] {
        let layout = controller.windowStore.layout.tools
        let height = detail.bottom.view.bounds.height
        let visible: [DockSide: Bool] = [
            .left: leftVisible,
            .right: right.viewIfLoaded?.window != nil,
            .bottom: detail.bottom.view.window != nil && height > 0,
        ]
        var tools: [String: Any] = [:]
        for kind in ToolWindowKind.allCases {
            let state = layout[kind]
            let area = areas.first { $0.content(kind) != nil }
            let mounted = area.flatMap { visible[$0.side] } == true
            var tool: [String: Any] = ["placement": state.place.rawValue, "shown": state.shown,
                                       "weight": state.weight, "mounted": mounted]
            if mounted, let header = area?.visibleHeader(kind) {
                tool["header"] = ["height": header.bounds.height, "width": header.bounds.width,
                                  "id": header.accessibilityIdentifier ?? ""]
            }
            if kind == .list, mounted {
                tool["nativeNavigationBar"] = !list.isNavigationBarHidden
            }
            tools[kind.rawValue] = tool
        }
        var result: [String: Any] = [
            "active": controller.usesDocks, "editorOnly": layout.editorOnly != nil,
            "collapsed": layout.collapsed.map(\.rawValue).sorted(), "drawer": detail.acceptanceDrawer,
            "areas": Dictionary(uniqueKeysWithValues: visible.map { ($0.key.rawValue, $0.value) }),
            "tools": tools, "bottomHeight": height, "savedBottomHeight": layout.bottomHeight,
        ]
        if let bar = shared.bar, bar.window != nil, let side = layout[.composer].place.side, visible[side] == true {
            let target = bar.model.currentTarget
            var input = bar.acceptanceReport
            input["peer"] = target.peer
            input["conversation"] = target.conversation ?? "new-conversation"
            input["title"] = target.title
            result["sharedComposer"] = input
        }
        return result
    }
}
#endif
