import AppKit
import Combine
import Foundation
import VeluneBindings

@MainActor final class AggregatedListModel: ObservableObject {
    enum DeviceFilter: Hashable {
        case all, local, peer(String)
        var peerID: String? { if case .peer(let id) = self { id } else { nil } }
        func includes(_ peer: String?) -> Bool {
            self == .all || peer == peerID
        }

        init(persisted: String) {
            if persisted.hasPrefix("peer:") { self = .peer(String(persisted.dropFirst(5))) }
            else { self = persisted == "local" ? .local : .all }
        }

        var persisted: String {
            switch self {
            case .all: "all"
            case .local: "local"
            case .peer(let id): "peer:" + id
            }
        }
    }

    struct Device: Equatable, Identifiable {
        let peerID: String?
        let store: DeviceStore
        let name: String
        var id: String { peerID.map { "peer:\($0)" } ?? "local" }
        static func == (lhs: Self, rhs: Self) -> Bool { lhs.id == rhs.id }

        @MainActor func needsConnectionStatus(_ status: ControllerStatus?) -> Bool {
            guard peerID != nil else { return false }
            let hasList = !store.conversations.isEmpty || store.listRevision > 0
            return !hasList || status?.phase != .connected
        }
    }

    @Published private(set) var composerProjectCatalog = ComposerProjectCatalog()
    private var projectWatches: [String: AnyCancellable] = [:]
    let local: DeviceStore
    let hub: DeviceHub?
    private let persistence: AggregatedListPersistence
    private var persistedIntent: WindowListIntent
    private var browsers: [String: ConversationBrowserPreferences]
    var browserPreferences: ConversationBrowserPreferences? { browsers[filter.persisted] }
    private(set) var archived = false
    var onIntentChanged: (() -> Void)?
    private var storeWatches: [String: AnyCancellable] = [:]
    private var managementWatches: [String: AnyCancellable] = [:]
    let managedConversations = PassthroughSubject<(deviceID: String, conversations: Set<String>), Never>()
    struct Management: Identifiable {
        let device: Device
        let request: DeviceDirectory.ConversationManagement
        var id: UUID { request.id }
    }
    var conversationManagement: [Management] {
        devices.flatMap { device in device.store.directory.management.map { Management(device: device, request: $0) } }
    }
    var searchWatches: [String: AnyCancellable] = [:]
    var searches: [String: SidebarConversationSearch] = [:]
    var loadedProjections: [String: LoadedListInput] = [:]
    var listStores: [String: ConversationStore] = [:]

    @Published private(set) var devices: [Device] = []
    @Published var filter: DeviceFilter
    private var pairedPeers: Set<String>?
    @Published private(set) var statusIdleExpanded: Bool
    @Published private(set) var collapsed: [String]
    @Published private(set) var collapsedForks: Set<String>
    @Published private(set) var groupOrder: [String]
    @Published private(set) var searchText = ""

    struct SearchFailure: Identifiable {
        let device: Device
        let detail: String
        let retrying: Bool
        let partial: Bool
        var id: String { device.id }
    }
    var searchFailures: [SearchFailure] {
        guard usesFullListSearch else { return [] }
        return visibleDevices.compactMap { device in
            guard let read = searches[device.id]?.searchRead else { return nil }
            if let detail = read.failure {
                return SearchFailure(device: device, detail: detail, retrying: read.isLoading, partial: false)
            }
            if case .partial(_, let failures, _)? = read.coverage {
                let detail = failures.first.map { L10n.diagnostic($0.failure.message) } ?? ""
                return SearchFailure(device: device, detail: detail, retrying: read.isLoading, partial: true)
            }
            return nil
        }
    }
    var searchLoading: Bool {
        usesFullListSearch && visibleDevices.contains { searches[$0.id]?.searchRead.isLoading == true }
    }

    init(local: DeviceStore, hub: DeviceHub?, persistence: AggregatedListPersistence? = nil) {
        self.local = local
        self.hub = hub
        self.persistence = persistence ?? local.rememberedList
        let initial = self.persistence.intent
        persistedIntent = initial
        filter = DeviceFilter(persisted: initial.filter)
        statusIdleExpanded = initial.statusIdleExpanded ?? false
        collapsed = initial.collapsed
        collapsedForks = Set(initial.collapsedForks ?? [])
        groupOrder = initial.groupOrder
        browsers = initial.browsers ?? initial.browser.map { [initial.filter: $0] } ?? [:]
        archived = initial.archived ?? false
        persistedIntent = listIntent
        rebuildDevices()
        hub?.$state.receive(on: RunLoop.main).sink { [weak self] _ in self?.rebuildDevices() }.store(in: &cancellables)
        rebuildSections()
    }

    private var cancellables = Set<AnyCancellable>()

    var filterChoices: [DeviceFilter] {
        [.all, .local] + devices.filter { $0.peerID != nil }.map { .peer($0.peerID!) }
    }

    func name(for filter: DeviceFilter) -> String {
        switch filter {
        case .all: L10n.text("全部设备")
        case .local: localDeviceName
        case .peer(let id): devices.first { $0.peerID == id }?.name ?? hub?.name(of: id) ?? L10n.text("设备")
        }
    }

    var localDeviceName: String { DeviceHub.deviceName }

    private func rebuildDevices() {
        let localName = DeviceHub.deviceName
        let state = hub?.state
        let resolvedPeers = DeviceWindowSelectionModel.resolvePeers(
            from: state?.contacts ?? [],
            localDeviceID: state?.deviceId
        )
        let localDisplay = resolvedPeers.isEmpty ? localName : L10n.text("{value}（本机）", localName)
        let peerNames = resolvedPeers.map(\.name)
        var next: [Device] = [Device(peerID: nil, store: local, name: localDisplay)]
        for peer in resolvedPeers {
            guard let store = hub?.store(for: peer.id) else { continue }
            let name = DeviceWindowSelectionModel.needsPeerIdentifier(peer.name, localName: localName, peerNames: peerNames)
                ? L10n.text("{0}（{1}）", peer.name, peer.id.prefix(8)) : peer.name
            next.append(Device(peerID: peer.id, store: store, name: name))
        }
        let paired = state.map { snapshot in
            Set(snapshot.contacts.compactMap { contact -> String? in
                if case .confirmed = contact.confirmation { return contact.peerId }
                return nil
            })
        }
        updateDevices(next, pairedPeers: paired)
    }

    func updateDevices(_ next: [Device]) {
        updateDevices(next, pairedPeers: Set(next.compactMap(\.peerID)))
    }

    func updateDevices(_ next: [Device], pairedPeers: Set<String>?) {
        let previous = devices
        let old = Set(previous.map(\.id))
        devices = next
        if let pairedPeers {
            self.pairedPeers = pairedPeers
            persistence.normalizeFilter(pairedPeers: pairedPeers)
            let normalized = normalizedFilter(filter)
            if normalized != filter {
                filter = normalized
                persistedIntent.filter = filter.persisted
                onIntentChanged?()
            }
        }
        for device in next where !old.contains(device.id) {
            storeWatches[device.id] = device.store.objectWillChange.sink { [weak self] _ in self?.scheduleSectionsRebuild() }
            managementWatches[device.id] = device.store.directory.managedConversations.sink { [weak self] ids in
                self?.managedConversations.send((device.id, ids))
            }
        }
        storeWatches = storeWatches.filter { id, _ in next.contains(where: { $0.id == id }) }
        managementWatches = managementWatches.filter { id, _ in next.contains(where: { $0.id == id }) }
        for id in Array(listStores.keys) where !next.contains(where: { $0.id == id }) {
            listStores.removeValue(forKey: id)
        }
        for id in Array(searches.keys) where !next.contains(where: { $0.id == id }) {
            searches.removeValue(forKey: id)?.close()
            searchWatches[id] = nil
        }
        loadedProjections = loadedProjections.filter { id, _ in next.contains(where: { $0.id == id }) }
        if previous != next || previous.map({ ObjectIdentifier($0.store) }) != next.map({ ObjectIdentifier($0.store) }) {
            projectWatches = Dictionary(uniqueKeysWithValues: next.map { device in
                let id = device.id
                let directory = device.store.directory
                return (id, directory.$projects.combineLatest(directory.$workingDirectoryProjects)
                    .dropFirst().sink { [weak self] projects, locations in
                        self?.rebuildComposerProjects(changed: (id, projects, locations))
                    })
            })
            rebuildComposerProjects()
        }
        rebuildSections()
    }

    private func rebuildComposerProjects(
        changed: (id: String, projects: [ConversationProject], locations: [String: [WorkingDirectoryProject]])? = nil
    ) {
        struct Source {
            var devices: [Device] = []
            var project: ConversationProject?
            var name: String?
        }
        var sources: [String: Source] = [:]
        var keys = Set<String>()
        for device in devices {
            let update = changed.flatMap { $0.id == device.id ? $0 : nil }
            let directory = device.store.directory
            let projects = update?.projects ?? directory.projects
            let locations = update?.locations ?? directory.workingDirectoryProjects
            let metadata = Dictionary(projects.map { ($0.path, $0) }, uniquingKeysWith: { first, _ in first })
            let choices = locations.keys.sorted().flatMap { locations[$0] ?? [] }
            let unique = Dictionary(choices.map { ($0.project, $0) }, uniquingKeysWith: { first, _ in first })
            for key in Set(unique.keys).union(metadata.keys) {
                keys.insert(key)
                var source = sources[key] ?? Source()
                source.devices.append(device)
                if source.project == nil { source.project = metadata[key] }
                if source.name == nil {
                    source.name = metadata[key].map { directory.projectNames[$0.path] } ?? unique[key]?.name
                }
                sources[key] = source
            }
        }
        let items = keys.map { key -> ComposerProject in
            let source = sources[key] ?? Source()
            let shared = source.devices.count > 1
            let canonicalPeer: String? = shared ? nil : source.devices.first?.peerID ?? nil
            let aliases = source.devices.map { ComposerProjectID.device(peerID: $0.peerID, key: key) }
            let owner = source.devices.first { $0.peerID == nil }?.store ?? source.devices.first?.store ?? local
            return ComposerProject(
                selection: .init(id: .device(peerID: canonicalPeer, key: key), name: source.name ?? key),
                owner: owner, project: source.project,
                aliases: shared ? [.device(peerID: nil, key: key)] + aliases : aliases
            )
        }
        composerProjectCatalog = ComposerProjectCatalog(items)
    }

    var visibleDevices: [Device] {
        devices.filter { filter.includes($0.peerID) }
    }

    var showsMultipleDevices: Bool { filter == .all && visibleDevices.count > 1 }

    var filteredDevice: Device { devices.first { $0.peerID == filter.peerID } ?? devices[0] }

    var groupsByStatus: Bool {
        (browserPreferences ?? filteredDevice.store.directory.preferences)?.grouping == .status && !archived
    }

    func target(for id: AggregatedRowID) -> (device: Device, conversation: Conversation)? {
        for section in sections {
            if let rows = section.contentRows {
                if let row = rows.first(where: { $0.id == id }) { return (row.device, row.conversation) }
            } else if section.id == id.section, let conversation = section.conversations.first(where: { $0.id == id.conversation }) {
                return (section.device, conversation)
            }
        }
        return nil
    }

    func rowID(device: Device, conversationID: String) -> AggregatedRowID? {
        for section in sections {
            if let rows = section.contentRows {
                if let row = rows.first(where: { $0.device.id == device.id && $0.conversation.id == conversationID }) { return row.id }
            } else if section.device.id == device.id, section.conversations.contains(where: { $0.id == conversationID }) {
                return .init(section: section.id, conversation: conversationID)
            }
        }
        return nil
    }

    @Published private(set) var sections: [Section] = []
    private var sectionsRebuildScheduled = false

    func scheduleSectionsRebuild() {
        guard !sectionsRebuildScheduled else { return }
        sectionsRebuildScheduled = true
        DispatchQueue.main.async { [weak self] in
            guard let self else { return }
            self.sectionsRebuildScheduled = false
            self.rebuildSections()
        }
    }

    func rebuildSections() {
        let visible = visibleDevices
        guard let primary = visible.first else { sections = []; return }
        var browser = ConversationBrowser()
        if let preferences = browserPreferences ?? primary.store.directory.preferences { browser.restore(preferences) }
        refreshReads(usesFullListSearch && !archived ? devices : visible)
        let merged = (archived ? visible : devices).flatMap { device in
            projectedSections(on: device, inScope: filter.includes(device.peerID))
        }
        sections = groupsByStatus ? statusSections(merged, browser: browser, primary: primary)
            : reorder(mergedProjectSections(merged, browser: browser))
    }

    func rows(in section: Section) -> [Row] {
        if let rows = section.contentRows {
            // Merged groups are flat and can interleave peers. Attach only each row's own temporary leaf.
            return rows.flatMap { row -> [Row] in
                let sides = row.device.store.sideChats
                guard sides[row.id.conversation] != nil else { return [row] }
                let tree = ConversationForkTree(conversations: [row.conversation], deviceID: row.device.id,
                                                collapsed: collapsedForks, searchActive: usesFullListSearch,
                                                sideChats: sides) { _ in row.activity }
                return tree.nodes.map { node in
                    Row(id: .init(section: row.id.section, conversation: node.id), device: row.device,
                        conversation: row.conversation, activity: node.activity, subtitle: row.subtitle, fork: node)
                }
            }
        }
        let device = section.device
        let sectionID = section.id
        let conversations = section.conversations
        func locationSubtitle(_ conversation: Conversation) -> String? {
            guard section.key == .project(path: nil) else { return nil }
            if let project = conversation.creationProject, CohubSpaceReference.spaceID(fromProjectKey: project.key) != nil {
                return project.name
            }
            return conversation.cwd.map { ($0 as NSString).abbreviatingWithTildeInPath }
        }
        if device.store.sideChats.isEmpty && conversations.allSatisfy({ $0.forkParentID == nil }) {
            return conversations.map { conversation in
                Row(id: .init(section: sectionID, conversation: conversation.id), device: device,
                    conversation: conversation, activity: ConversationListActivity.read(conversation.id, on: device.store),
                    subtitle: locationSubtitle(conversation))
            }
        }
        return forkTree(for: section).nodes.map {
            Row(id: .init(section: sectionID, conversation: $0.id), device: section.device,
                conversation: $0.conversation, activity: $0.activity, subtitle: locationSubtitle($0.conversation), fork: $0)
        }
    }

    func pages(in section: Section) -> [PageSource] {
        section.pages
    }

    func showsHeader(_ section: Section) -> Bool {
        !(section.key == .all && sections.count == 1)
    }

    func ownsCollapse(_ section: Section) -> Bool {
        section.statusRows != nil || filter == .all
    }

    func isExpanded(_ section: Section, browser: ConversationBrowser) -> Bool {
        if usesFullListSearch || !showsHeader(section) { return true }
        return ownsCollapse(section) ? !isCollapsed(section) : !browser.isCollapsed(section.key)
    }

    func setFilter(_ value: DeviceFilter) {
        guard value != filter else { return }
        filter = value
        rebuildSections()
        persist()
    }

    func isCollapsed(_ section: Section) -> Bool {
        if isStatusIdle(section) { return !statusIdleExpanded }
        return isCollapsed(section.id)
    }
    func isCollapsed(_ id: String) -> Bool { collapsed.contains(id) }
    func setCollapsed(_ section: Section, _ value: Bool) {
        setCollapsed([section], value)
    }
    func setCollapsed(_ sections: [Section], _ value: Bool) {
        let idleChanged = sections.contains(where: isStatusIdle) && statusIdleExpanded == value
        var next = collapsed
        for section in sections where !isStatusIdle(section) {
            if value {
                if !next.contains(section.id) { next.append(section.id) }
            } else {
                next.removeAll { $0 == section.id }
            }
        }
        guard idleChanged || next != collapsed else { return }
        if next != collapsed { collapsed = next }
        if idleChanged { statusIdleExpanded = !value }
        persist()
    }

    private func isStatusIdle(_ section: Section) -> Bool {
        section.statusRows != nil && section.key == .status(status: .idle)
    }
    func isExpanded(_ section: Section) -> Bool { usesFullListSearch || !isCollapsed(section) }
    func setCollapsed(_ id: String, _ value: Bool) {
        if value { if !collapsed.contains(id) { collapsed.append(id) } }
        else { collapsed.removeAll { $0 == id } }
        persist()
    }

    func forkTree(for section: Section) -> ConversationForkTree {
        ConversationForkTree(conversations: section.conversations, deviceID: section.device.id,
                             collapsed: collapsedForks, searchActive: usesFullListSearch,
                             sideChats: section.device.store.sideChats) {
            .read($0, on: section.device.store)
        }
    }

    func setForkCollapsed(_ key: String, _ value: Bool) {
        if value {
            guard collapsedForks.insert(key).inserted else { return }
        } else {
            guard collapsedForks.remove(key) != nil else { return }
        }
        persist()
    }

    func move(_ section: Section, before target: Section?) {
        guard filter == .all, section.id != target?.id else { return }
        let shown = sections.filter { ConversationBrowser.orderable($0.key) }
        guard shown.contains(where: { $0.id == section.id }) else { return }
        var moved = shown.filter { $0.id != section.id }
        moved.insert(section, at: target.flatMap { target in moved.firstIndex { $0.id == target.id } } ?? moved.count)
        guard moved.map(\.id) != shown.map(\.id) else { return }
        let shownIDs = Set(shown.map(\.id))
        let order = groupOrder + shown.map(\.id).filter { !groupOrder.contains($0) }
        var next = moved.map(\.id).makeIterator()
        groupOrder = order.map { shownIDs.contains($0) ? next.next()! : $0 }
        persist()
        rebuildSections()
    }

    var listIntent: WindowListIntent {
        WindowListIntent(filter: filter.persisted, collapsed: collapsed, groupOrder: groupOrder,
                         statusIdleExpanded: statusIdleExpanded, collapsedForks: collapsedForks.sorted(),
                         browsers: browsers.isEmpty ? nil : browsers, archived: archived)
    }

    func restoreIntent(_ value: WindowListIntent) {
        filter = normalizedFilter(DeviceFilter(persisted: value.filter))
        collapsed = value.collapsed
        collapsedForks = Set(value.collapsedForks ?? [])
        groupOrder = value.groupOrder
        statusIdleExpanded = value.statusIdleExpanded ?? false
        browsers = value.browsers ?? value.browser.map { [value.filter: $0] } ?? [:]
        archived = value.archived ?? false
        persistedIntent = listIntent
        rebuildSections()
    }

    func setBrowserPreferences(_ value: ConversationBrowserPreferences) {
        let before = browserPreferences ?? filteredDevice.store.directory.preferences ?? ConversationBrowser().preferences
        guard before != value else { return }
        browsers[filter.persisted] = value
        persistence.saveBrowserChange(from: before, to: value, filter: filter.persisted)
        rebuildSections()
        persist()
    }

    private func normalizedFilter(_ value: DeviceFilter) -> DeviceFilter {
        guard let peer = value.peerID, let pairedPeers, !pairedPeers.contains(peer) else { return value }
        return .all
    }

    func setArchived(_ value: Bool) {
        guard archived != value else { return }
        archived = value
        rebuildSections()
        persist()
    }

    private func persist() {
        let current = listIntent
        persistence.saveChanges(from: persistedIntent, to: current)
        persistedIntent = current
        onIntentChanged?()
    }

    var usesFullListSearch: Bool { !searchText.isEmpty }

    func setSearchText(_ text: String) {
        let query = text.trimmingCharacters(in: .whitespacesAndNewlines)
        guard query != searchText else { return }
        searchText = query
        rebuildSections()
    }

    func retrySearch(on device: Device) { searches[device.id]?.retrySearch() }

}
