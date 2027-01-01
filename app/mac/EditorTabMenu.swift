import AppKit
import VeluneBindings

@MainActor enum EditorTabMenu {
    static func populate(_ menu: NSMenu, window: ConversationWindowModel, tabID: UUID) {
        let inSheet = window.artifactSheet?.id == tabID
        let siblings = window.pane(holding: tabID)?.tabs.count ?? 0
        menu.command(L10n.text("关闭标签页")) { if inSheet { window.closeArtifactSheet() } else { window.closeTab(tabID) } }
        if inSheet {
            menu.command(L10n.text("移到标签页")) { window.moveArtifactSheetToTab() }
            menu.command(L10n.text("移到新窗口")) { window.moveArtifactSheetToWindow() }
        } else {
            if siblings > 1 { menu.command(L10n.text("关闭其他标签页")) { window.closeOtherTabs(tabID) } }
            menu.divider()
            if siblings > 1 {
                menu.command(L10n.text("移到右侧拆分")) { window.splitTab(tabID, edge: .trailing) }
                menu.command(L10n.text("移到下方拆分")) { window.splitTab(tabID, edge: .bottom) }
            } else {
                menu.command(L10n.text("向右拆分")) {
                    if let pane = window.pane(holding: tabID) { window.focus(pane.id) }
                    window.split(.horizontal)
                }
                menu.command(L10n.text("向下拆分")) {
                    if let pane = window.pane(holding: tabID) { window.focus(pane.id) }
                    window.split(.vertical)
                }
            }
            if window.canMoveTabToNewWindow { menu.command(L10n.text("移到新窗口")) { window.moveToNewWindow(tabID) } }
        }
        moveWindows(menu, accepts: { window.canMoveTab(tabID, to: $0) }, move: { window.moveTab(tabID, to: $0) })
        menu.divider()
        menu.group(L10n.text("布局")) { layout in
            for kind in ToolWindowKind.allCases { layout.addItem(window.placeMenuItem(for: kind)) }
            layout.divider()
            layout.command(!window.tools.isOpen(.bottom) ? L10n.text("显示底部区域") : L10n.text("隐藏底部区域")) { window.tools.toggleArea(.bottom) }
            layout.command(window.tools.isEditorOnly ? L10n.text("恢复停靠区域") : L10n.text("只显示编辑区")) { window.tools.toggleEditorOnly() }
            layout.command(L10n.text("保持在最前面")) { window.pinned.toggle() }.state = window.pinned ? .on : .off
        }
    }

    static func conversationItems(window: ConversationWindowModel, tabID: UUID) -> [ConversationMenu.Item] {
        guard let pane = window.pane(holding: tabID) else { return [] }
        let paneID = pane.id
        let others = pane.tabs.map(\.id).filter { $0 != tabID }
        let stillHere = { window.pane(holding: tabID)?.id == paneID }
        let splits = { (edge: PaneEdge, axis: PaneSplit.Axis) in
            guard stillHere(), let pane = window.pane(holding: tabID) else { return }
            if pane.tabs.count > 1 { window.splitTab(tabID, edge: edge) }
            else { window.focus(paneID); window.split(axis) }
        }
        var items: [ConversationMenu.Item] = [
            .init(.closeTab, L10n.text("关闭标签页")) { if stillHere() { window.closeTab(tabID) } },
            .init(.moveRight, others.isEmpty ? L10n.text("向右拆分") : L10n.text("移到右侧拆分")) { splits(.trailing, .horizontal) },
            .init(.moveBelow, others.isEmpty ? L10n.text("向下拆分") : L10n.text("移到下方拆分")) { splits(.bottom, .vertical) }
        ]
        if !others.isEmpty {
            items.append(.init(.closeOtherTabs, L10n.text("关闭其他标签页…")) {
                guard stillHere(), conversationMenuConfirmation(action: .closeOtherTabs, selectionCount: 1) != nil else { return }
                let title = L10n.text("关闭此窗格中的其他 {value} 个标签页。", others.count)
                let names = pane.tabs.filter { $0.id != tabID }.prefix(8).map(\.title)
                ToolUI.confirm(in: window.window, title: L10n.text("关闭其他标签页？"),
                               detail: ([title] + names).joined(separator: "\n"),
                               action: L10n.text("关闭其他标签页")) {
                    guard stillHere(), window.pane(holding: tabID)?.tabs.map(\.id).filter({ $0 != tabID }) == others else { return }
                    window.closeOtherTabs(tabID)
                }
            })
        }
        if window.canMoveTabToNewWindow {
            items.append(.init(.moveNewWindow, L10n.text("移到新窗口")) {
                if stillHere(), window.canMoveTabToNewWindow { window.moveToNewWindow(tabID) }
            })
        }
        if let choice = windowChoice(window: window, accepts: { window.canMoveTab(tabID, to: $0) },
                                     move: { stillHere() && window.moveTab(tabID, to: $0) }) {
            items.append(.init(.moveExistingWindow, choice.title, perform: choice.perform))
        }
        return items
    }

    static func windowChoice(window: ConversationWindowModel, accepts: @escaping (ConversationWindowModel) -> Bool,
                             move: @escaping (ConversationWindowModel) -> Bool, title: String = L10n.text("移到窗口…"))
        -> (title: String, perform: () -> Void)? {
        guard WorkspaceWindows.shared.controllers.contains(where: { $0.window != nil && accepts($0.model) }) else { return nil }
        return (title, {
            let targets = WorkspaceWindows.shared.controllers.filter { $0.window != nil && accepts($0.model) }
            let labels = targets.enumerated().map { index, target in
                L10n.text("{0}（窗口 {1}）", target.window?.title ?? "", index + 1)
            }
            ConversationMenu.choose(in: window.window, title: title, labels: labels) { index in
                let target = targets[index]
                guard let window = target.window, accepts(target.model), move(target.model),
                      NSApp.activationPolicy() != .prohibited else { return }
                if window.isMiniaturized { window.deminiaturize(nil) }
                window.makeKeyAndOrderFront(nil)
            }
        })
    }

    static func moveWindows(_ menu: NSMenu, accepts: (ConversationWindowModel) -> Bool,
                            move: @escaping (ConversationWindowModel) -> Bool) {
        let targets = WorkspaceWindows.shared.controllers.filter { $0.window != nil && accepts($0.model) }
        guard !targets.isEmpty else { return }
        let titles = Dictionary(grouping: targets, by: { $0.window?.title ?? "" })
        menu.group(L10n.text("移动到窗口")) { submenu in
            for (index, target) in targets.enumerated() {
                guard let window = target.window else { continue }
                let title = window.title
                submenu.command(titles[title, default: []].count > 1 ? L10n.text("{0}（窗口 {1}）", title, index + 1) : title) {
                    guard move(target.model), NSApp.activationPolicy() != .prohibited else { return }
                    if window.isMiniaturized { window.deminiaturize(nil) }
                    window.makeKeyAndOrderFront(nil)
                }
            }
        }
    }
}
