import Foundation

/// Inline feedback stays in the snapshot alongside the rows that did load.
struct SidebarNotice: Equatable {
    enum ID: Hashable { case device(String), page(String), clearFilters }
    enum Action: Equatable {
        case load([SidebarSectionID])
        case retrySearch(String, String)
        case refresh(String)
        case clearFilters
    }

    let id: ID
    let title: String
    var detail: String?
    var loading = false
    var failed = false
    var action: Action?
}

@MainActor extension DeviceLists {
    func notices(hasResults: Bool) -> [SidebarNotice] {
        var result: [SidebarNotice] = []
        for browser in visible {
            let peer = browser.peer
            let name = deviceName(peer)
            if searching {
                let detail = hasResults ? L10n.text("{value} 的部分结果", name) : name
                switch browser.search {
                case .pending:
                    result.append(.init(id: .device(peer), title: L10n.text("正在搜索会话…"), detail: detail, loading: true))
                case .failed:
                    result.append(.init(id: .device(peer), title: L10n.text("无法搜索会话，点按重试"), detail: detail,
                                        action: .retrySearch(peer, query)))
                case .results:
                    if let notice = browser.searchNotice {
                        result.append(.init(id: .device(peer), title: notice, detail: detail,
                                            action: .retrySearch(peer, query)))
                    }
                }
            } else if let issue = browser.listFailures.first(where: { $0.group == nil }) {
                let detail = L10n.text("{0}：{1}", name, L10n.diagnostic(issue.diagnostic.failure.message))
                result.append(.init(id: .device(peer), title: L10n.text("重试更新会话列表"), detail: detail,
                                    failed: true, action: .refresh(peer)))
            } else if browser.failed {
                result.append(.init(id: .device(peer), title: L10n.text("重试更新会话列表"), detail: name, failed: true, action: .refresh(peer)))
            } else if !browser.loaded {
                result.append(.init(id: .device(peer), title: L10n.text("正在读取会话…"), detail: name, loading: true))
            }
        }
        if result.isEmpty, !hasResults, hasFilters {
            result.append(.init(id: .clearFilters, title: L10n.text("筛选范围内没有会话"), detail: clearFiltersTitle,
                                action: .clearFilters))
        }
        return result
    }

    func pageNotice(_ section: ListSection) -> SidebarNotice? {
        let remaining = section.unloaded
        guard !remaining.isEmpty else { return nil }
        let id = SidebarNotice.ID.page(section.id)
        let showSource = section.deviceLabel == nil && showsMultipleDevices
        if searching {
            let summaries = remaining.map { source in
                let limit = source.group.loaded == 0
                    ? L10n.text("已达搜索上限，另有 {value} 个匹配未显示", source.group.total)
                    : L10n.text("只显示前 {value} 个匹配", source.group.loaded)
                return showSource ? L10n.text("{0}：{1}", deviceName(source.browser.peer), limit) : limit
            }
            return SidebarNotice(id: id, title: summaries.joined(separator: "\n"))
        }

        let loading = remaining.contains { $0.browser.loadingGroups.contains($0.group.key) }
        let failed = remaining.filter { $0.browser.pageError($0.group.key) != nil }
        let title: String
        if loading { title = L10n.text("正在加载会话") }
        else if !failed.isEmpty { title = showSource ? L10n.text("仅重试加载失败的设备") : L10n.text("重试") }
        else { title = L10n.text("显示其余 {value} 个会话", section.total - section.loaded) }

        // One tap starts the batch. During it, show each device's own progress,
        // including completed reads. A retry must never page those again.
        let details = section.sources.map { source in
            let key = source.group.key
            var parts = showSource ? [deviceName(source.browser.peer)] : []
            if showSource, source.browser.loadingGroups.contains(key) { parts.append(L10n.text("正在加载…")) }
            else if source.group.loaded < source.group.total, let error = source.browser.pageError(key) { parts.append(error) }
            if source.group.loaded < source.group.total {
                parts.append(L10n.text("剩余 {value}", source.group.total - source.group.loaded))
            } else {
                parts.append(L10n.text("已加载 {value} 个会话", source.group.loaded))
            }
            return parts.joined(separator: L10n.text("，"))
        }
        let targets = (failed.isEmpty ? remaining : failed).map(\.id)
        return SidebarNotice(id: id, title: title, detail: showSource || loading || !failed.isEmpty ? details.joined(separator: "\n") : nil,
                             loading: loading, failed: !failed.isEmpty, action: loading ? nil : .load(targets))
    }

    func perform(_ action: SidebarNotice.Action) {
        switch action {
        case .load(let sources):
            for source in sources { browser(source.peer)?.loadMore(source.group) }
        case .retrySearch(let peer, let text):
            guard let browser = browser(peer), browser.query == text, browser.searchNotice != nil else { return }
            Task { await browser.runSearch() }
        case .refresh(let peer): browser(peer)?.requestRefresh()
        case .clearFilters: clearFilters()
        }
    }
}
