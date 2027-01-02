import SwiftUI
import Combine


func createdDescending(_ lhs: ConversationSummary, _ rhs: ConversationSummary, tie: (String, String)? = nil) -> Bool {
    switch (lhs.createdAtUnixMs, rhs.createdAtUnixMs) {
    case let (left?, right?) where left != right: return left > right
    case (.some, .none): return true
    case (.none, .some): return false
    default:
        if lhs.id != rhs.id { return lhs.id < rhs.id }
        if let tie, tie.0 != tie.1 { return tie.0 < tie.1 }
        return false
    }
}

struct DeviceRow {
    let browser: ConversationBrowserModel
    let listed: ListedConversation
    var peer: String { browser.peer }
    var target: ConversationTarget { ConversationTarget(listed, peer: peer) }
}

struct DeviceSection: Identifiable {
    let browser: ConversationBrowserModel
    let group: ConversationGroup
    var projectedRows: [ListedConversation] = []
    var signalsLoadedOnly: UInt32? = nil
    var id: SidebarSectionID { .init(peer: browser.peer, group: group.key) }
    var listID: String { browser.peer + "‖" + group.key.sidebarID }
}
struct SidebarSectionID: Hashable { let peer: String; let group: ConversationGroupKey }

@MainActor
final class DeviceLists: ObservableObject {
    let windowStore: WindowStore
    @Published private(set) var browsers: [ConversationBrowserModel] = []
    @Published var query = "" {
        didSet { if query != oldValue { syncQuery(immediate: false) } }
    }
    private var watches: [String: AnyCancellable] = [:]
    private var subscription: AnyCancellable?

    init(windowStore: WindowStore, preview: ConversationBrowserModel? = nil) {
        self.windowStore = windowStore
        if let preview {
            browsers = [preview]
            watches[preview.peer] = preview.objectWillChange.sink { [weak self] _ in self?.objectWillChange.send() }
        } else {
            sync()
            subscription = windowStore.objectWillChange.sink { [weak self] _ in DispatchQueue.main.async { self?.sync() } }
        }
    }

    private func sync() {
        defer {
            syncPresentation()
            syncQuery(immediate: true)
        }
        let peers = windowStore.directory.peers
        guard peers.map(\.peerId) != browsers.map(\.peer) else { return }
        let existing = Dictionary(uniqueKeysWithValues: browsers.map { ($0.peer, $0) })
        browsers = peers.map { contact in
            if let browser = existing[contact.peerId] { return browser }
            let browser = ConversationBrowserModel(client: windowStore.client, peer: contact.peerId)
            browser.context = { [weak windowStore] in windowStore?.directory.deviceName(contact.peerId) ?? "" }
            browser.isAvailable = { [weak windowStore] in windowStore?.directory.isConnected(contact.peerId) == true }
            browser.restoreIntent(windowStore.listIntent.peers[contact.peerId])
            browser.onIntentChange = { [weak windowStore] previous, next in
                windowStore?.setBrowserIntent(from: previous, to: next, peer: contact.peerId)
            }
            watches[contact.peerId] = browser.objectWillChange.sink { [weak self] _ in
                self?.objectWillChange.send()
                DispatchQueue.main.async { self?.syncPresentation() }
            }
            return browser
        }
        watches = watches.filter { peer, _ in peers.contains { $0.peerId == peer } }
        if let filter = windowStore.filter, !browsers.contains(where: { $0.peer == filter }) { windowStore.filter = nil }
    }

    // Typing is debounced by the workspace. A newly shown device needs a
    // request even when the search field itself didn't change.
    private func syncQuery(immediate: Bool) {
        for browser in browsers {
            let next = query
            guard browser.query != next else { continue }
            browser.query = next
            if immediate, browser.searching { Task { await browser.runSearch() } }
        }
    }

    var isPreview: Bool { browsers.first?.isPreview == true }
    func browser(_ peer: String) -> ConversationBrowserModel? { browsers.first { $0.peer == peer } }
    func deviceName(_ peer: String) -> String { windowStore.directory.deviceName(peer) }

    var visible: [ConversationBrowserModel] {
        guard let filter = windowStore.filter else { return browsers }
        return browsers.filter { $0.peer == filter }
    }
    var showsMultipleDevices: Bool { visible.count > 1 }
    var searching: Bool { !query.trimmingCharacters(in: .whitespaces).isEmpty }
    var showsArchived: Bool { visible.first?.showsArchived == true }

    var presentationPreference: ConversationBrowserPreferences? {
        guard var preferences = visible.compactMap(\.preferences).first else { return nil }
        if windowStore.filter == nil { windowStore.listIntent.allDevicePresentation?.apply(to: &preferences) }
        return preferences
    }

    private func syncPresentation() {
        let presentation = windowStore.filter == nil ? presentationPreference.map(ListPresentation.init) : nil
        for browser in browsers { browser.applyPresentation(presentation) }
    }

    var sections: [DeviceSection] {
        let included = Set(visible.map(\.peer))
        let archived = showsArchived
        let presentation = presentationPreference
        return browsers.flatMap { browser in
            browser.projectedSections(presentation: presentation, inScope: included.contains(browser.peer),
                                      archived: archived, searching: searching, query: query)
        }
    }
    func rows(_ section: DeviceSection) -> [DeviceRow] {
        section.projectedRows.map { DeviceRow(browser: section.browser, listed: $0) }
    }
    func orderableGroups(on browser: ConversationBrowserModel) -> [ConversationGroupKey] {
        sections.filter { $0.browser === browser }.map(\.group.key).filter(\.isOrderable)
    }
    var allRows: [DeviceRow] {
        visible.flatMap { browser in browser.allRows.map { DeviceRow(browser: browser, listed: $0) } }
            .sorted { createdDescending($0.listed.conversation, $1.listed.conversation, tie: ($0.peer, $1.peer)) }
    }
    func row(_ peer: String, _ id: String) -> DeviceRow? {
        browser(peer).flatMap { browser in browser.listed(id).map { DeviceRow(browser: browser, listed: $0) } }
    }

    /// Folded forks, by device and conversation; the window's own choice, kept across launches.
    var collapsedForks: Set<String> { windowStore.listIntent.collapsedForks }
    func setForkCollapsed(_ key: String, _ collapsed: Bool) {
        objectWillChange.send()
        windowStore.setForkCollapsed(key, collapsed)
    }

    /// The groups as the sidebar shows them.
    var listSections: [ListSection] {
        let sources = sections
        let byStatus = presentationPreference?.grouping == .status && !showsArchived
        guard byStatus else {
            let multiple = showsMultipleDevices
            let projects = sources.filter { $0.group.key.projectPath != nil }
            let byName = Dictionary(grouping: projects) { $0.browser.groupTitle($0.group) }
            return sources.map { section in
                let browser = section.browser
                let title = browser.groupTitle(section.group)
                var detail = multiple ? [deviceName(browser.peer)] : []
                if let path = section.group.key.projectPath, (byName[title]?.count ?? 0) > 1 {
                    detail.append(browser.projects.first { $0.path == path }?.primaryFolder ?? path)
                }
                let ordered = forkOrder(rows(section), group: section.group.key, collapsed: collapsedForks, searching: searching) {
                    let activity = browser.activity($0.listed.conversation.id)
                    return activity.waiting || activity.running || $0.listed.unread
                }
                return ListSection(id: section.listID, key: section.group.key, sources: [section],
                                   rows: ordered,
                                   title: title, deviceLabel: detail.isEmpty ? nil : detail.joined(separator: L10n.text("，")),
                                   collapsed: !searching && section.group.collapsed)
            }
        }
        var order: [ConversationGroupKey] = []
        var grouped: [ConversationGroupKey: [DeviceSection]] = [:]
        for section in sources {
            if grouped[section.group.key] == nil { order.append(section.group.key) }
            grouped[section.group.key, default: []].append(section)
        }
        let rank: [ConversationGroupKey] = [.pinned, .status(status: .attention), .status(status: .running), .status(status: .review), .status(status: .idle)]
        order.sort { (rank.firstIndex(of: $0) ?? rank.count) < (rank.firstIndex(of: $1) ?? rank.count) }
        return order.map { key in
            let parts = grouped[key] ?? []
            var items = parts.flatMap { section in rows(section).map { row in
                // Status groups interleave devices and otherwise keep their flat order.
                var item = ListRow(row: row, id: rowID(row, key))
                if row.browser.sideChats[row.listed.conversation.id] != nil {
                    item = forkOrder([row], group: key, collapsed: collapsedForks, searching: searching) { _ in false }[0]
                }
                item.subtitle = statusContext(row)
                return item
            } }
            // One device's rows keep its core's order; several devices interleave by creation time.
            if parts.count > 1 { items.sort { statusOrder($0.row, $1.row, key: key) } }
            return ListSection(id: "status‖" + key.sidebarID, key: key, sources: parts, rows: items,
                               title: parts[0].browser.groupTitle(parts[0].group), deviceLabel: nil,
                               collapsed: !searching && parts.allSatisfy(\.group.collapsed))
        }
    }

    private func rowID(_ row: DeviceRow, _ key: ConversationGroupKey) -> SidebarRowID {
        SidebarRowID(peer: row.peer, group: key, conversation: row.listed.conversation.id)
    }
    private func statusContext(_ row: DeviceRow) -> String {
        let context = row.listed.project.map(row.browser.projectName) ?? row.browser.runtimeName(row.listed.conversation.runtimeId)
        return showsMultipleDevices ? context + " — " + deviceName(row.peer) : context
    }
    private func statusOrder(_ lhs: DeviceRow, _ rhs: DeviceRow, key: ConversationGroupKey) -> Bool {
        if key == .pinned && !searching {
            let left = lhs.listed.positions?.pinned ?? .max
            let right = rhs.listed.positions?.pinned ?? .max
            if left != right { return left < right }
        }
        return createdDescending(lhs.listed.conversation, rhs.listed.conversation, tie: (lhs.peer, rhs.peer))
    }

    func setCollapsed(_ section: ListSection, _ collapsed: Bool) {
        for source in section.sources { source.browser.setCollapsed(source.group.key, collapsed) }
    }
    /// Every unread conversation the group lists, on each device it belongs to.
    func markAllRead(_ section: ListSection) {
        for source in section.sources {
            let unread = section.rows.filter { $0.row.browser === source.browser && $0.row.listed.status == .unread }.map(\.row.listed)
            source.browser.organize(unread, .markRead)
        }
    }

    var loaded: Bool { visible.contains(where: \.loaded) }
    var hasFilters: Bool { visible.contains(where: \.hasFilters) }
    var clearFiltersTitle: String {
        let filtered = visible.filter(\.hasFilters)
        if filtered.count == 1 { return L10n.text("清除“{value}”的筛选", deviceName(filtered[0].peer)) }
        return L10n.text("清除当前列表中 {value} 台设备的筛选", filtered.count)
    }

    func refresh() async {
        let reads = visible.map { browser in Task { await browser.refresh() } }
        for read in reads { await read.value }
    }
    func runSearch() async {
        let reads = browsers.map { browser in Task { await browser.runSearch() } }
        for read in reads { await read.value }
    }
    func setShowsArchived(_ archived: Bool) { for browser in visible { browser.setShowsArchived(archived) } }
    func update(_ change: (inout ConversationBrowserPreferences) -> Void) {
        if windowStore.filter == nil, let before = presentationPreference {
            var after = before
            change(&after)
            if ListPresentation(before) != ListPresentation(after) {
                windowStore.setAllDevicePresentation(ListPresentation(after))
                syncPresentation()
                return
            }
        }
        for browser in visible { browser.update(change) }
    }
    func clearFilters() { for browser in visible where browser.hasFilters { browser.clearFilters() } }
}

@MainActor extension ConversationBrowserModel {
    func clearFilters() { update { $0.runtimeId = nil; $0.project = .all; $0.initiator = nil } }
}
