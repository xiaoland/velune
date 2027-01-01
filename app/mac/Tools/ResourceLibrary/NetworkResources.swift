import AppKit
import Combine
import VeluneBindings

struct LibraryResourceKey: Hashable {
    let peer: String?
    let id: String
}

@MainActor struct LibraryNode {
    let node: NetworkNode
    let library: ResourceLibraryModel
    var peer: String? { node.store.peerID }
    var name: String { node.name }
    var store: DeviceStore { node.store }
    var catalog: ResourceCatalog { library.catalog }
    var issue: String? { store.runtimeCatalogError ?? library.readFailure }
}

@MainActor struct NetworkResource {
    let owner: LibraryNode
    let item: ResourceTemplateSummary
    var key: LibraryResourceKey { LibraryResourceKey(peer: owner.peer, id: item.id) }
    var origin: ResourceOrigin? {
        item.origin ?? owner.node.id.map { ResourceOrigin(deviceId: $0, templateId: item.id) }
    }
    var sourceName: String {
        if item.isVeluneMCP { return L10n.text("内置") }
        if item.origin != nil { return L10n.text("来源不可用（副本位于 {value}）", owner.name) }
        return owner.name
    }

    /// A user resource is joined only by an explicit distribution receipt.
    /// Each built-in uses the helper (or reverse connection) of the target node.
    func copy(on target: LibraryNode) -> ResourceTemplateSummary? {
        if item.isVeluneMCP { return target.catalog.summaries.first(where: \.isVeluneMCP) }
        if target.peer == owner.peer { return item }
        guard let origin else { return nil }
        return target.catalog.summaries.first { $0.origin == origin }
    }
}

@MainActor struct NetworkBinding {
    let resource: NetworkResource
    let target: LibraryNode
    let agent: NetworkAgent
    let copy: ResourceTemplateSummary?
    var status: ResourceSyncState {
        guard let copy else {
            if resource.item.isVeluneMCP { return .unsupported(reason: L10n.text("此节点未提供 Velune MCP")) }
            return .notEnabled
        }
        let status = target.catalog.state(copy.id, agent.key.id)
        if status == .synced && needsUpdate { return .pending }
        return status
    }
    var needsUpdate: Bool {
        guard let copy, copy.origin != nil, resource.item.origin == nil else { return false }
        return copy.version != resource.item.version
    }
    var canTakeNative: Bool { copy?.origin == nil && !resource.item.isVeluneMCP }
    var blocked: String? {
        if let problem = target.issue { return problem }
        if !target.library.hasStatuses { return L10n.text("正在读取资源库…") }
        if case .unsupported(let reason) = status { return reason }
        if target.library.isWorking { return L10n.text("正在处理资源。") }
        if !status.isEnabled && !resource.item.isVeluneMCP {
            if let issue = resource.owner.issue { return issue }
            if resource.item.origin != nil { return L10n.text("请先连接资源的来源节点。") }
            if target.peer != resource.owner.peer && resource.owner.node.id == nil { return L10n.text("正在读取设备配置…") }
        }
        return nil
    }
}

/// Both entry points use the same model for each node. This object only
/// assembles their view and routes explicit operations to the owning transport.
@MainActor final class NetworkResources: ObservableObject {
    let directory: NetworkEnvironments
    private var includeNative: Bool
    private let localLibrary: ResourceLibraryModel?
    @Published private(set) var nodes: [LibraryNode] = []
    private var directoryWatch: ToolObservation?
    private var libraryWatch: ToolObservation?
    private var follows: [Task<Void, Never>] = []

    init(directory: NetworkEnvironments, includeNative: Bool, localLibrary: ResourceLibraryModel? = nil) {
        self.directory = directory
        self.includeNative = includeNative
        self.localLibrary = localLibrary
        directoryWatch = ToolObservation { [weak self] in self?.connect() }
        directoryWatch?.watch(directory)
        connect()
    }

    deinit { for task in follows { task.cancel() } }

    private func connect() {
        if nodes.map(\.node) != directory.nodes {
            follows.forEach { $0.cancel() }
            follows.removeAll()
            let observation = ToolObservation { [weak self] in self?.objectWillChange.send() }
            nodes = directory.nodes.map { node in
                let custom = directory.nodes.first?.store === node.store ? localLibrary : nil
                let model = custom ?? ResourceLibraryModel.shared(for: node.store)
                observation.watch(model)
                if !node.store.isPreview {
                    let changes = node.store.dataChanges([.resourceLibrary])
                    follows.append(Task { [weak self, weak model] in
                        for await _ in changes {
                            guard let self, let model, !Task.isCancelled else { return }
                            model.reload(statusesOnly: !includeNative)
                        }
                    })
                    if !model.isRefreshing { model.reload(statusesOnly: !includeNative) }
                }
                return LibraryNode(node: node, library: model)
            }
            libraryWatch = observation
        } else {
            objectWillChange.send()
        }
    }

    func includeNativeInventory() {
        guard !includeNative else { return }
        includeNative = true
        for source in nodes where !source.store.isPreview && !source.library.isLoaded {
            source.library.reload()
        }
    }

    func refresh(manual: Bool = false) {
        if manual { directory.refresh(reidentify: false) }
        for source in nodes where !source.store.isPreview {
            // The current read may predate a write. Let the library coalesce follow-up reads.
            source.library.reload(manual: manual, statusesOnly: !includeNative)
        }
    }

    func node(_ peer: String?) -> LibraryNode? { nodes.first { $0.peer == peer } }

    var resources: [NetworkResource] {
        let items = nodes.flatMap { node in node.catalog.summaries.map { NetworkResource(owner: node, item: $0) } }
        var includedMCP = false
        var originals = Set<ResourceOrigin>()
        var groups: [NetworkResource] = []
        for resource in items where resource.item.origin == nil {
            if resource.item.isVeluneMCP {
                guard !includedMCP else { continue }
                includedMCP = true
            } else if let origin = resource.origin { originals.insert(origin) }
            groups.append(resource)
        }
        // A disconnected source must not hide existing bindings on a reachable node.
        for resource in items {
            if let origin = resource.item.origin, originals.insert(origin).inserted { groups.append(resource) }
        }
        return groups.sorted {
            if $0.item.isVeluneMCP != $1.item.isVeluneMCP { return $0.item.isVeluneMCP }
            let order = $0.item.displayName.localizedStandardCompare($1.item.displayName)
            if order != .orderedSame { return order == .orderedAscending }
            return $0.owner.name.localizedStandardCompare($1.owner.name) == .orderedAscending
        }
    }

    func binding(_ resource: NetworkResource, to agent: NetworkAgent) -> NetworkBinding? {
        guard let target = node(agent.key.peer) else { return nil }
        return NetworkBinding(resource: resource, target: target, agent: agent, copy: resource.copy(on: target))
    }

    func bindings(_ resource: NetworkResource) -> [NetworkBinding] {
        directory.agents.compactMap { binding(resource, to: $0) }
    }

    func linkedNodes(for key: LibraryResourceKey) -> [(LibraryNode, ResourceTemplateSummary)] {
        guard let id = node(key.peer)?.node.id else { return [] }
        let origin = ResourceOrigin(deviceId: id, templateId: key.id)
        return nodes.compactMap { node in
            guard let copy = node.catalog.summaries.first(where: { $0.origin == origin }) else { return nil }
            return (node, copy)
        }
    }
}
