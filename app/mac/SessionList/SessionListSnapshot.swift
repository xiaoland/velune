import AppKit
import VeluneBindings

struct AggregatedRowID: Hashable {
    let section: String
    let conversation: String
    func belongs(to deviceID: String, conversations: Set<String>) -> Bool {
        section.hasPrefix(deviceID + "‖") && conversations.contains(conversation)
    }
}

enum ConversationListLayout {
    static let edgeInset: CGFloat = 10
    static let actionWidth: CGFloat = 20
    static let textLeading = actionWidth + 1
    static func branchStep(for width: CGFloat) -> CGFloat { width < 170 ? 12 : 14 }
}

struct ConversationListActivity: Equatable {
    var waiting = false
    var ownTurn = false
    var subAgentRunning = false
    var running = false
    var runningLabel: String { ownTurn ? L10n.text("正在运行") : L10n.text("子代理正在运行") }

    @MainActor static func read(_ id: String, on device: DeviceStore) -> Self {
        let fact = device.activityFacts[id]
        return Self(waiting: fact?.needsAttention == true, ownTurn: fact?.ownRunning == true,
                    subAgentRunning: fact?.backgroundRunning == true, running: fact?.running == true)
    }
}

enum ConversationListGroupStatus: CaseIterable, Hashable {
    case waiting, running, failed, unread, listProblem

    static func present(_ signals: ConversationGroupSignals) -> Set<Self> {
        Set([signals.waiting > 0 ? .waiting : nil, signals.running > 0 ? .running : nil,
             signals.failed > 0 ? .failed : nil, signals.unread > 0 ? .unread : nil].compactMap { $0 })
    }

    var label: String {
        switch self {
        case .listProblem: L10n.text("无法读取会话历史")
        case .waiting: L10n.text("有会话等待你处理")
        case .running: L10n.text("有会话正在运行")
        case .failed: L10n.text("有未读的失败会话")
        case .unread: L10n.text("有未读会话")
        }
    }

}
enum ConversationListItemID: Hashable {
    enum Notice: Hashable { case archivedBanner, searching, noMatches, clearFilters, emptyArchive }
    case notice(Notice), searchFailure(String), error(String), pending(String)
    case header(String), row(AggregatedRowID), truncation(String), page(String, String)

    var selection: AggregatedRowID? {
        if case .row(let row) = self { return row }
        return nil
    }
}


struct SessionListSnapshot {
    struct Item {
        enum Content {
            case archivedBanner, searching, noMatches, clearFilters, emptyArchive
            indirect case searchFailure(AggregatedListModel.SearchFailure)
            case deviceError(AggregatedListModel.Device, String, retrying: Bool)
            case pending(AggregatedListModel.Device)
            indirect case header(Group)
            case row(AggregatedListModel.Row, RowState)
            indirect case sideChat(DeviceStore, SideChatActivity, RowPresentation)
            case truncation(UInt32)
            indirect case page(AggregatedListModel.PageSource, loading: Bool, error: String?, sourceName: String?)
        }
        let id: ConversationListItemID
        let content: Content
        var sectionID: String? = nil
    }

    struct Group {
        let section: AggregatedListModel.Section
        let presentation: GroupPresentation
    }

    struct GroupPresentation: Equatable {
        let title: String
        let help: String
        let count: Int
        let statuses: Set<ConversationListGroupStatus>
        let expanded: Bool
        let allowsCollapse: Bool
        let canCreate: Bool
        let review: Bool
        let canMarkRead: Bool
    }

    struct RowState {
        let isCurrent: Bool
        let hasSubtitle: Bool
        let unread: Bool
        let request: String?
        let requestRunning: Bool
        let searchActive: Bool

        func presentation(for row: AggregatedListModel.Row, canMarkRead: Bool, canArchive: Bool) -> RowPresentation {
            let conversation = row.conversation
            return .init(title: conversation.title, subtitle: row.subtitle, sourceName: nil,
                         unread: unread, failed: conversation.failed, activity: row.activity, request: request,
                         requestRunning: requestRunning, fork: row.fork, searchActive: searchActive,
                         canMarkRead: canMarkRead, canArchive: canArchive, isCurrent: isCurrent)
        }
    }

    struct RowPresentation: Equatable {
        let title: String
        let subtitle: String?
        let sourceName: String?
        let unread: Bool
        let failed: Bool
        let activity: ConversationListActivity
        let request: String?
        let requestRunning: Bool
        let fork: ConversationForkTree.Node?
        let searchActive: Bool
        let canMarkRead: Bool
        let canArchive: Bool
        var isCurrent = false
    }

    let items: [Item]
    let rowIndex: [ConversationListItemID: Int]
    let sections: [AggregatedListModel.Section]
    let orderable: [String]

    init() { items = []; rowIndex = [:]; sections = []; orderable = [] }

    @MainActor init(window: ConversationWindowModel, sections: [AggregatedListModel.Section], key: Bool) {
        self.sections = sections
        var items: [Item] = []
        items.reserveCapacity(sections.reduce(0) { $0 + ($1.contentRows?.count ?? $1.conversations.count) + 1 })
        let list = window.aggregated
        let browser = window.listBrowser
        let focused = window.focused.store
        let archived = list.archived
        let searching = !list.searchText.isEmpty
        let failures = list.searchFailures
        let pending = list.pendingDevices().filter { device in !failures.contains { $0.device.id == device.id } }
        if archived { items.append(.init(id: .notice(.archivedBanner), content: .archivedBanner)) }
        items += failures.map { .init(id: .searchFailure($0.id), content: .searchFailure($0)) }
        if !searching {
            for device in list.visibleDevices {
                if let detail = list.listError(for: device) {
                    let retrying = list.searches[device.id]?.scopedList.isLoading == true
                    items.append(.init(id: .error(device.id), content: .deviceError(device, detail, retrying: retrying)))
                }
            }
        }
        if sections.isEmpty && pending.isEmpty && !list.filteredDevice.store.isConversationListLoading && !focused.historyReadPending {
            if searching && list.searchLoading && failures.isEmpty {
                items.append(.init(id: .notice(.searching), content: .searching))
            } else if (searching && failures.isEmpty) || (!searching && browser.hasFilters && !list.filteredDevice.store.conversations.isEmpty) {
                items.append(.init(id: .notice(.noMatches), content: .noMatches))
                if browser.hasFilters { items.append(.init(id: .notice(.clearFilters), content: .clearFilters)) }
            } else if !searching && archived {
                items.append(.init(id: .notice(.emptyArchive), content: .emptyArchive))
            }
        }
        if list.showsMultipleDevices || list.filter != .all {
            items += pending.map { .init(id: .pending($0.id), content: .pending($0)) }
        }

        for section in sections {
            let sectionID = section.id
            let expanded = list.isExpanded(section, browser: browser)
            if list.showsHeader(section) {
                let group = Self.group(section, list: list, focused: focused, expanded: expanded, searching: searching, hasProblem: list.pages(in: section).contains { list.pageError($0) != nil })
                items.append(.init(id: .header(section.id), content: .header(group), sectionID: sectionID))
            }
            guard expanded else { continue }
            for row in list.rows(in: section) {
                if let side = row.fork?.sideChat {
                    let presentation = RowPresentation(
                        title: side.firstQuestion.isEmpty ? L10n.text("侧聊") : side.firstQuestion,
                        subtitle: nil, sourceName: nil, unread: side.unread, failed: false, activity: .init(),
                        request: nil, requestRunning: false, fork: row.fork, searchActive: searching, canMarkRead: false, canArchive: false,
                        isCurrent: window.hasConversationFocus && focused.isSideChat && focused.device === row.device.store
                            && focused.selectedConversationID == side.sideChatId)
                    items.append(.init(id: .row(row.id), content: .sideChat(row.device.store, side, presentation), sectionID: sectionID))
                    continue
                }
                let displayed = key && row.device.store === focused.device && row.conversation.id == focused.loadedConversationID
                let isCurrent = window.hasConversationFocus && row.device.store === focused.device
                    && row.conversation.id == focused.selectedConversationID
                let state = Self.rowState(row, isCurrent: isCurrent, displayed: displayed, searching: searching)
                items.append(.init(id: .row(row.id), content: .row(row, state), sectionID: sectionID))
            }
            if searching {
                if section.hasMore {
                    items.append(.init(id: .truncation(sectionID), content: .truncation(section.group.loaded), sectionID: sectionID))
                }
            } else {
                for page in list.pages(in: section) {
                    let showsSource = section.contentRows != nil && list.showsMultipleDevices
                    items.append(.init(id: .page(sectionID, page.id), content: .page(page, loading: list.isLoading(page),
                        error: list.pageError(page), sourceName: showsSource ? page.device.name : nil), sectionID: sectionID))
                }
            }
        }
        self.items = items
        var indices = Dictionary<ConversationListItemID, Int>(minimumCapacity: items.count)
        for (index, item) in items.enumerated() where indices[item.id] == nil { indices[item.id] = index }
        rowIndex = indices
        orderable = searching ? [] : sections.filter { ConversationBrowser.orderable($0.key) }.map(\.id)
    }

    @MainActor static func project(_ section: AggregatedListModel.Section, list: AggregatedListModel) -> ConversationProject? {
        guard case .project(let path?) = section.key else { return nil }
        return list.composerProjectCatalog[.device(peerID: nil, key: path)]?.project
            ?? list.composerProjectCatalog[.device(peerID: section.device.peerID, key: path)]?.project
    }

    @MainActor static func canMarkRead(_ row: AggregatedListModel.Row, list: AggregatedListModel) -> Bool {
        ConversationMenu.enabled(.markRead, targets: [(list.listStore(for: row.device), row.conversation)]) != nil
    }

    @MainActor private static func group(_ section: AggregatedListModel.Section, list: AggregatedListModel,
                                         focused: ConversationStore, expanded: Bool, searching: Bool,
                                         hasProblem: Bool) -> Group {
        let title = section.displayTitle(multipleDevices: list.showsMultipleDevices)
        let project = project(section, list: list)
        let device = section.device.store
        let runtimeID: String? = if case .runtime(let id) = section.key { id } else { project?.nativeRuntimeId }
        let count = Int(section.group.total)
        var help = title
        if case .project(let path?) = section.key {
            let folders = project?.primaryFolder.map { [$0] + (project?.folders ?? []) } ?? []
            help = folders.isEmpty ? path : folders.map { ($0 as NSString).abbreviatingWithTildeInPath }.joined(separator: "\n")
        }
        var statuses: Set<ConversationListGroupStatus>
        if expanded || section.statusRows != nil { statuses = [] }
        else { statuses = section.group.signals.map(ConversationListGroupStatus.present) ?? groupStatuses([section]) }
        if hasProblem && !expanded { statuses.insert(.listProblem) }
        let review = section.key == .status(status: .review)
        let canCreate = section.statusRows == nil && !focused.isSideChat && !focused.historyReadPending
            && !focused.submissionInProgress && !focused.isShuttingDown
            && device.enabledRuntimeInstances.contains { runtimeID == nil || $0.id == runtimeID }
        return Group(section: section, presentation: .init(title: title, help: help, count: count, statuses: statuses,
            expanded: expanded, allowsCollapse: !searching, canCreate: canCreate, review: review,
            canMarkRead: expanded && section.statusRows?.contains(where: { canMarkRead($0, list: list) }) == true))
    }

    @MainActor private static func groupStatuses(_ sections: [AggregatedListModel.Section]) -> Set<ConversationListGroupStatus> {
        var statuses: Set<ConversationListGroupStatus> = []
        for section in sections {
            if let rows = section.contentRows {
                for row in rows {
                    if row.activity.waiting { statuses.insert(.waiting) }
                    else if row.activity.running { statuses.insert(.running) }
                    else if row.conversation.status == .unread { statuses.insert(row.conversation.failed ? .failed : .unread) }
                }
            } else {
                for conversation in section.conversations {
                    let activity = ConversationListActivity.read(conversation.id, on: section.device.store)
                    if activity.waiting { statuses.insert(.waiting) }
                    else if activity.running { statuses.insert(.running) }
                    else if conversation.status == .unread { statuses.insert(conversation.failed ? .failed : .unread) }
                }
            }
        }
        return statuses
    }

    @MainActor private static func rowState(_ row: AggregatedListModel.Row, isCurrent: Bool, displayed: Bool,
                                            searching: Bool) -> RowState {
        let conversation = row.conversation
        let device = row.device.store
        let request = device.directory.management.first { $0.conversations.contains(conversation.id) }
        let stoppingBackground = device.stoppingSubAgentIDs.contains(conversation.id)
        return .init(isCurrent: isCurrent, hasSubtitle: row.subtitle != nil,
                     unread: conversation.status == .unread && !displayed,
                     request: stoppingBackground ? L10n.text("停止全部后台工作") : request?.source,
                     requestRunning: stoppingBackground || request?.running == true,
                     searchActive: searching)
    }

    func difference(from old: Self) -> CollectionDifference<ConversationListItemID> {
        items.map(\.id).difference(from: old.items.map(\.id)).inferringMoves()
    }
}

extension SessionListSnapshot.Item {
    func samePresentation(as previous: Self) -> Bool {
        switch (content, previous.content) {
        case (.sideChat(_, _, let a), .sideChat(_, _, let b)): a == b
        case (.header(let a), .header(let b)): a.presentation == b.presentation
        case (.page(let a, let loading, let error, let name), .page(let b, let oldLoading, let oldError, let oldName)):
            a.group.loaded == b.group.loaded && a.group.total == b.group.total && loading == oldLoading && error == oldError && name == oldName
        case (.truncation(let a), .truncation(let b)): a == b
        case (.searchFailure(let a), .searchFailure(let b)): a.detail == b.detail && a.retrying == b.retrying && a.partial == b.partial && a.device.name == b.device.name
        case (.deviceError(let a, let detail, let retrying), .deviceError(let b, let old, let wasRetrying)): a.name == b.name && detail == old && retrying == wasRetrying
        case (.pending, .pending): false
        default: id == previous.id
        }
    }

    var height: CGFloat {
        switch content {
        case .row(_, let state): state.hasSubtitle ? 42 : 29
        case .header: 31
        case .deviceError, .searchFailure: 52
        case .page(_, _, let error, _): error == nil ? 29 : 49
        default: 29
        }
    }
}
