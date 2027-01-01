import UIKit

extension SidebarOptionsMenu {
    static func deviceMenu(controller: WorkspaceController) -> UIMenu {
        let windowStore = controller.windowStore
        func choose(_ peer: String?) -> UIAction {
            UIAction(title: peer.map(windowStore.directory.deviceName) ?? L10n.text("全部设备"), subtitle: peer.map(windowStore.directory.status),
                     state: windowStore.filter == peer ? .on : .off) { [weak windowStore] _ in windowStore?.filter = peer }
        }
        let choices = [choose(nil)] + windowStore.directory.peers.compactMap { $0.peerId == "preview" ? nil : choose($0.peerId) }
        let manage = UIAction(title: L10n.text("管理设备…"), image: UIImage(systemName: "desktopcomputer")) { [weak controller] _ in
            controller?.perform(.devices)
        }
        return UIMenu(title: L10n.text("设备"), subtitle: windowStore.filterTitle, image: UIImage(systemName: "desktopcomputer"),
                      children: [UIMenu(options: [.displayInline, .singleSelection], children: choices), manage])
    }

    static func filterItems(_ lists: DeviceLists) -> [UIMenuElement] {
        let browsers = lists.visible
        var items: [UIMenuElement] = [initiator(browsers)]
        for browser in browsers {
            let name = lists.deviceName(browser.peer)
            guard let preferences = browser.preferences else {
                items.append(UIAction(title: name, subtitle: lists.windowStore.directory.status(browser.peer), image: UIImage(systemName: "desktopcomputer"), attributes: .disabled) { _ in })
                continue
            }
            let agent = agentFilter(browser, preferences.runtimeId)
            let project = projectFilter(browser, preferences.project)
            if browsers.count == 1 {
                items += [agent, project]
            } else {
                let author = initiator([browser])
                var children: [UIMenuElement] = [author, agent, project]
                if browser.hasFilters {
                    children.append(UIAction(title: L10n.text("清除“{value}”的筛选", name), image: UIImage(systemName: "xmark.circle")) { _ in browser.clearFilters() })
                }
                let active = [(preferences.initiator ?? .human) != .human ? author.subtitle : nil,
                              preferences.runtimeId != nil ? agent.subtitle : nil,
                              preferences.project != .all ? project.subtitle : nil].compactMap { $0 }
                items.append(UIMenu(title: name, subtitle: active.isEmpty ? nil : active.joined(separator: L10n.text("，")),
                                    image: UIImage(systemName: browser.hasFilters ? "line.3.horizontal.decrease.circle.fill" : "desktopcomputer"),
                                    children: children))
            }
        }
        if lists.hasFilters {
            let filtered = browsers.filter(\.hasFilters)
            items.append(UIAction(title: lists.clearFiltersTitle, image: UIImage(systemName: "xmark.circle")) { _ in
                for browser in filtered { browser.clearFilters() }
            })
        }
        return items
    }

    private static func initiator(_ browsers: [ConversationBrowserModel]) -> UIMenu {
        let values = browsers.compactMap(\.preferences).map { $0.initiator ?? .human }
        return picker(L10n.text("发起者"), symbol: "person", current: values,
                      [(L10n.text("我发起的"), .human), (L10n.text("全部"), .all),
                       (L10n.text("代理发起的"), .agent), (L10n.text("自动化"), .automation)]) { choice in
            for browser in browsers { browser.update { $0.initiator = choice == .human ? nil : choice } }
        }
    }

    private static func agentFilter(_ browser: ConversationBrowserModel, _ selected: String?) -> UIMenu {
        func choice(_ name: String, _ id: String?) -> UIAction {
            UIAction(title: name, state: id == selected ? .on : .off) { _ in browser.update { $0.runtimeId = id } }
        }
        let available = browser.runtimes.filter(\.enabled)
        var items = [choice(L10n.text("所有代理"), nil)]
        items += available.map { choice(browser.runtimeName($0.id), $0.id) }
        if let selected, !available.contains(where: { $0.id == selected }) {
            items.append(unavailable(browser.runtimeName(selected)))
        }
        return UIMenu(title: L10n.text("代理"), subtitle: items.first { $0.state == .on }?.title, image: UIImage(systemName: "cpu"), children: items)
    }

    private static func projectFilter(_ browser: ConversationBrowserModel, _ selected: ConversationBrowserProject) -> UIMenu {
        func choice(_ name: String, _ project: ConversationBrowserProject, path: String? = nil) -> UIAction {
            UIAction(title: name, subtitle: path, state: project == selected ? .on : .off) { _ in
                browser.update { $0.project = project }
            }
        }
        var items = [choice(L10n.text("所有项目"), .all), choice(L10n.text("无项目"), .unspecified)]
        for project in browser.projects {
            items.append(choice(browser.projectName(project.path), .path(path: project.path), path: project.primaryFolder ?? project.path))
        }
        if case .path(let path) = selected, !browser.projects.contains(where: { $0.path == path }) {
            items.append(unavailable(path))
        }
        return UIMenu(title: L10n.text("项目"), subtitle: items.first { $0.state == .on }?.title, image: UIImage(systemName: "folder"), children: items)
    }

    private static func unavailable(_ value: String) -> UIAction {
        UIAction(title: L10n.text("{value}（当前不可用）", value), attributes: .disabled, state: .on) { _ in }
    }
}
