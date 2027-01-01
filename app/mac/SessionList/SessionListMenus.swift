import AppKit
import VeluneBindings

@MainActor final class SessionListMenus: NSObject, NSMenuDelegate {
    private weak var controller: SessionListViewController?
    private var built = false

    init(controller: SessionListViewController) { self.controller = controller }

    func showFilter() {
        guard let controller else { return }
        let menu = NSMenu.workspace(L10n.text("会话列表选项"))
        built = false
        menu.delegate = self
        let button = controller.header.filter
        menu.popUp(positioning: nil, at: NSPoint(x: 0, y: button.bounds.maxY), in: button)
    }

    func menuNeedsUpdate(_ menu: NSMenu) {
        guard !built else { return }
        built = true
        populateFilter(menu)
    }

    func populateFilter(_ menu: NSMenu) {
        guard let controller else { return }
        let model = controller.model
        let list = controller.list
        let device = list.filteredDevice.store
        let browser = model.listBrowser
        choices(menu, L10n.text("设备"), list.filterChoices, current: list.filter, title: list.name(for:), set: list.setFilter)
        choices(menu, L10n.text("发起者"), ConversationBrowser.InitiatorFilter.allCases, current: browser.initiator, title: \.title) {
            model.listBrowser.initiator = $0
        }
        menu.group(L10n.text("代理")) { submenu in
            submenu.command(L10n.text("所有代理")) { model.listBrowser.runtimeID = nil }.state = browser.runtimeID == nil ? .on : .off
            for runtime in device.enabledRuntimeInstances {
                submenu.command(runtime.name) { model.listBrowser.runtimeID = runtime.id }.state = browser.runtimeID == runtime.id ? .on : .off
            }
            if let id = browser.runtimeID, !device.enabledRuntimeInstances.contains(where: { $0.id == id }) {
                submenu.command(L10n.text("当前筛选的代理不可用"), enabled: false) {}.state = .on
            }
        }
        var projects: [ConversationBrowser.ProjectFilter] = [.all, .unspecified] + device.directory.projects.map { .path($0.path) }
        if !projects.contains(browser.project) { projects.append(browser.project) }
        let projectMenu = choices(menu, L10n.text("项目"), projects, current: browser.project, title: { project in
            switch project {
            case .all: L10n.text("所有项目")
            case .unspecified: L10n.text("未归属")
            case .path(let id): ConversationBrowser.projectName(id, projects: device.directory.projects)
            }
        }) { model.listBrowser.project = $0 }
        projectMenu.divider()
        projectMenu.command(L10n.text("管理项目…")) { AuxiliaryWindows.shared.manageProjects() }
        if browser.hasFilters {
            menu.command(L10n.text("清除筛选")) { model.clearListFilters() }
        }
        menu.divider()
        let grouping = choices(menu, L10n.text("分组"), ConversationBrowser.Grouping.allCases, current: browser.grouping, title: \.title) {
            model.listBrowser.grouping = $0
        }
        grouping.divider()
        for (title, collapsed, identifier) in [
            (L10n.text("折叠全部组"), true, "conversation-list-collapse-all-groups"),
            (L10n.text("全部展开"), false, "conversation-list-expand-all-groups"),
        ] {
            let reason = model.listGroupCollapseDisabledReason(collapsed)
            let help = reason ?? (collapsed ? L10n.text("折叠当前列表中的所有组") : L10n.text("展开当前列表中的所有组"))
            let item = grouping.command(title, enabled: reason == nil, help: help) { model.setListGroupsCollapsed(collapsed) }
            item.identifier = .init(identifier)
        }
        if browser.grouping == .project || browser.grouping == .runtime {
            choices(menu, L10n.text("组排序"), ConversationBrowser.GroupSort.allCases, current: browser.groupSort, title: \.title) {
                model.listBrowser.setGroupSort($0, shown: list.sections.map(\.key))
            }
        }
        menu.divider()
        menu.command(L10n.text("显示已归档会话")) { model.aggregated.setArchived(!list.archived) }.state = list.archived ? .on : .off
        menu.command(L10n.text("管理已归档会话…")) { AuxiliaryWindows.shared.show(.archivedConversations) }
        if !controller.header.actionsInDock {
            menu.divider()
            menu.addItem(model.placeMenuItem(for: .list))
        }
    }

    @discardableResult private func choices<T: Equatable>(_ menu: NSMenu, _ name: String, _ choices: [T],
                                      current: T, title: (T) -> String, set: @escaping (T) -> Void) -> NSMenu {
        menu.group(name) { submenu in
            for choice in choices {
                submenu.command(title(choice)) { set(choice) }.state = current == choice ? .on : .off
            }
        }
    }

    func context(for item: SessionListSnapshot.Item) -> NSMenu? {
        guard let controller else { return nil }
        switch item.content {
        case .header(let group): return groupMenu(group, controller: controller)
        case .sideChat(let device, let side, _):
            guard let id = item.id.selection else { return nil }
            let menu = NSMenu.workspace()
            var items: [ConversationMenu.Item] = [
                .init(.sideChat, L10n.text("打开侧聊")) { [weak controller] in controller?.open(id, beside: false) },
                .init(.endSideChat, L10n.text("结束并删除侧聊…")) { [weak controller] in
                    controller?.model.confirmEndSideChat(side, on: device)
                }
            ]
            if controller.tableView.selectedRowIndexes.count <= 1 {
                items.append(ConversationMenu.previewItem { [weak controller] in controller?.preview(id) })
            }
            ConversationMenu.render(menu, surface: .sideChatRow, count: 1, items: items)
            return menu
        case .row(let row, _):
            let selected = controller.selectedRows
            let ids = (selected.contains(row.id) ? selected : [row.id]).sorted { lhs, rhs in
                (controller.snapshot.rowIndex[.row(lhs)] ?? Int.max) < (controller.snapshot.rowIndex[.row(rhs)] ?? Int.max)
            }
            let refresh: () -> [ConversationMenu.Target] = { [weak controller] in
                guard let controller else { return [] }
                return ids.compactMap { id in
                    guard let index = controller.snapshot.rowIndex[.row(id)],
                          case .row(let captured, _) = controller.snapshot.items[index].content else { return nil }
                    return (controller.list.listStore(for: captured.device), captured.conversation)
                }
            }
            let menu = NSMenu.workspace()
            let preview: (() -> Void)? = ids.count == 1
                ? { [weak controller] in controller?.preview(row.id) }
                : nil
            ConversationMenu.populate(menu, window: controller.model, targets: refresh(), preview: preview, refresh: refresh)
            if ids.count == 1 { controller.addOrderMenu(for: row.id, to: menu) }
            return menu.items.isEmpty ? nil : menu
        default: return nil
        }
    }

    private func createProjectItem(in menu: NSMenu, seed: ProjectLocationSeed?, preferred: DeviceStore) {
        menu.command(L10n.text("用此文件夹创建项目…"), enabled: seed != nil) {
            AuxiliaryWindows.shared.createProject(seed: seed, preferred: preferred)
        }
    }

    private func groupMenu(_ group: SessionListSnapshot.Group, controller: SessionListViewController) -> NSMenu {
        let model = controller.model
        let section = group.section
        let data = group.presentation
        let device = section.device.store
        let menu = NSMenu.workspace()
        if section.statusRows == nil {
            let reason = model.focused.store.isSideChat ? L10n.text("请先返回主会话") :
                model.focused.store.historyReadPending ? L10n.text("请等待当前会话载入") : L10n.text("此分组没有可用的代理")
            menu.command(L10n.text("新建会话"), enabled: data.canCreate, help: data.canCreate ? nil : reason) { [weak controller] in
                controller?.create(in: section)
            }
        }
        if data.review {
            menu.command(L10n.text("全部已读"), enabled: data.canMarkRead, help: data.canMarkRead ? nil : L10n.text("请等待设备连接或会话整理结束")) {
                [weak controller] in controller?.markAllReviewRead(group)
            }
        }
        if section.key == .project(path: nil) {
            let seeds = section.conversations.compactMap { ProjectLocationSeed($0, on: device) }
            var paths: [String?: Set<String>] = [:]
            let locations = seeds.filter { paths[$0.environmentID, default: []].insert($0.value).inserted }
            if locations.count < 2 {
                createProjectItem(in: menu, seed: locations.first, preferred: device)
            } else {
                menu.group(L10n.text("用此文件夹创建项目…")) { folders in
                    for location in locations {
                        let environment = device.executionEnvironments.first { $0.id == location.environmentID }?.localizedName
                        let path = location.name ?? (location.value as NSString).abbreviatingWithTildeInPath
                        let label = environment.map { L10n.text("{0}：{1}", $0, path) } ?? path
                        folders.command(label) {
                            AuxiliaryWindows.shared.createProject(seed: location, preferred: device)
                        }
                    }
                }
            }
        }
        if case .project(let projectID?) = section.key {
            menu.command(L10n.text("编辑项目…")) { [weak controller] in controller?.editProject(section) }
            if let folder = controller.list.local.enabledRuntimeInstances.lazy
                .filter({ controller.list.local.location(ofAgent: $0.id) == .local })
                .compactMap({ controller.list.local.projectChoice(projectID, for: $0.id)?.directories.first }).first {
                menu.command(L10n.text("在 Finder 中显示")) {
                    NSWorkspace.shared.activateFileViewerSelecting([URL(fileURLWithPath: folder)])
                }
            }
        }
        if data.allowsCollapse {
            menu.command(data.expanded ? L10n.text("折叠") : L10n.text("展开")) { model.setListGroupsCollapsed(data.expanded, sections: [section]) }
        }
        let ordered = controller.snapshot.orderable
        if ordered.count > 1, let index = ordered.firstIndex(of: section.id) {
            menu.divider()
            menu.command(L10n.text("上移"), enabled: index > 0) { [weak controller] in controller?.moveGroup(section, before: ordered[index - 1]) }
            menu.command(L10n.text("下移"), enabled: index < ordered.count - 1) { [weak controller] in
                controller?.moveGroup(section, before: ordered.dropFirst(index + 2).first)
            }
            menu.command(L10n.text("移到最前"), enabled: index > 0) { [weak controller] in controller?.moveGroup(section, before: ordered.first) }
            menu.command(L10n.text("移到最后"), enabled: index < ordered.count - 1) { [weak controller] in controller?.moveGroup(section, before: nil) }
        }
        return menu
    }
}

extension SessionListViewController {
    func contextMenu(row: Int) -> NSMenu? {
        guard tableView.isEnabled, let item = item(at: row) else { return nil }
        return menus.context(for: item)
    }
}
