import AppKit

extension ConversationWindowModel {
    func listGroupCollapseDisabledReason(_ collapsed: Bool) -> String? {
        if !aggregated.searchText.isEmpty { return L10n.text("搜索时自动展开匹配的组") }
        let groups = aggregated.sections.filter(aggregated.showsHeader)
        if groups.isEmpty { return L10n.text("当前列表没有可折叠的组") }
        if groups.contains(where: { aggregated.isExpanded($0, browser: listBrowser) == collapsed }) { return nil }
        return collapsed ? L10n.text("所有组均已折叠") : L10n.text("所有组均已展开")
    }

    func setListGroupsCollapsed(_ collapsed: Bool, sections: [AggregatedListModel.Section]? = nil) {
        guard aggregated.searchText.isEmpty else { return }
        let groups = (sections ?? aggregated.sections).filter(aggregated.showsHeader)
        var browser = listBrowser
        var aggregatedGroups: [AggregatedListModel.Section] = []
        for group in groups {
            if aggregated.ownsCollapse(group) { aggregatedGroups.append(group) }
            else { browser.setCollapsed(group.key, collapsed) }
        }
        aggregated.setCollapsed(aggregatedGroups, collapsed)
        if browser.collapsed != listBrowser.collapsed {
            let device = aggregated.filteredDevice.store
            if collapsed {
                let folded = Set(browser.collapsed).subtracting(listBrowser.collapsed)
                for tab in conversationTabs where tab.store.device === device {
                    guard let id = tab.store.selectedConversationID,
                          let row = device.conversations.first(where: { $0.id == id }),
                          let group = row.group, folded.contains(group) else { continue }
                    tab.store.rememberOffListConversation(row)
                }
            }
            listBrowser = browser
        }
    }

    func clearListFilters() {
        var browser = listBrowser
        browser.runtimeID = nil
        browser.project = .all
        browser.initiator = .human
        listBrowser = browser
    }
}
