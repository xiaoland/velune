import Combine
import Foundation
import VeluneBindings

/// A connection ID is scoped to the node that owns its configuration. Only a
/// marker read on the target may combine two connections in this directory.
struct EnvironmentPath: Equatable {
    struct Key: Hashable {
        let peer: String?
        let runtime: String?
        var rowID: String { "path:\(peer ?? ""):\(runtime ?? "")" }
    }

    let key: Key
    let node: String
    let runtime: AgentRuntimeSummary?
    var identity: String?
    var issue: String?
    var loadingCatalog = false
    var name: String { runtime?.kind == .local ? node : runtime?.localizedName ?? node }
    var title: String {
        guard let runtime else { return node }
        let kind = runtime.kind == .local ? L10n.text("直接运行") : runtime.kind.runtimeTitle
        return L10n.text("{0}（{1}）", node, kind)
    }
}

struct NetworkEnvironment: Equatable {
    var paths: [EnvironmentPath]
    var primary: EnvironmentPath { paths.first { $0.runtime?.kind == .local } ?? paths[0] }
    var id: String { primary.identity.map { "id:" + $0 } ?? primary.key.rowID }
    var name: String { primary.name }
    var subtitle: String {
        if paths.count > 1 { return L10n.text("{value} 条接入路径", paths.count) }
        guard let runtime = primary.runtime else {
            if let issue = primary.issue { return issue }
            return primary.loadingCatalog ? L10n.text("正在读取设备配置…") : L10n.text("暂无运行环境")
        }
        return runtime.kind == .local ? L10n.text("直接运行") : primary.title
    }

    func pathTitle(_ path: EnvironmentPath) -> String {
        guard paths.filter({ $0.title == path.title }).count > 1 else { return path.title }
        return L10n.text("{0}（{1}）", path.title, path.name)
    }

    /// A direct route needs only the node. Preserve SSH/Cage so a connection
    /// through this Mac cannot be mistaken for running directly on it.
    func routeLabel(_ path: EnvironmentPath) -> String {
        func node(_ item: EnvironmentPath) -> String {
            item.key.peer == nil ? L10n.text("本机") : item.node
        }
        let peers = paths.filter { node($0) == node(path) }
        guard let runtime = path.runtime else { return node(path) }
        if runtime.kind == .local && peers.count == 1 { return node(path) }
        let kind = runtime.kind == .local ? L10n.text("直接运行") : runtime.kind.runtimeTitle
        let label = L10n.text("{0}（{1}）", node(path), kind)
        guard peers.filter({ $0.runtime?.kind == runtime.kind }).count > 1 else { return label }
        return L10n.text("{0}（{1}）", label, path.name)
    }

    func contains(_ key: EnvironmentPath.Key) -> Bool { paths.contains { $0.key == key } }

    static func group(_ paths: [EnvironmentPath]) -> [Self] {
        var result: [Self] = []
        var indices: [String: Int] = [:]
        for path in paths {
            if let identity = path.identity, let index = indices[identity] {
                result[index].paths.append(path)
            } else {
                if let identity = path.identity { indices[identity] = result.count }
                result.append(Self(paths: [path]))
            }
        }
        return result
    }
}

@MainActor final class NetworkEnvironments: ObservableObject {
    // The settings and library windows share identity probes while either is open.
    private static weak var current: NetworkEnvironments?

    static func shared(local: DeviceStore, hub: DeviceHub?) -> NetworkEnvironments {
        if let current, current.local === local, current.hub === hub { return current }
        let directory = NetworkEnvironments(local: local, hub: hub)
        current = directory
        return directory
    }

    private weak var library: NetworkResources?

    func resources(includeNative: Bool) -> NetworkResources {
        if let library {
            if includeNative { library.includeNativeInventory() }
            return library
        }
        let resources = NetworkResources(directory: self, includeNative: includeNative)
        library = resources
        return resources
    }

    private struct Observation {
        let fingerprint: Fingerprint
        var id: String?
        var error: String?
        let request = UUID()
    }
    private struct Fingerprint: Equatable {
        let epoch: UInt64?
        let filesystem: String?
        let auth: EnvironmentAuth
        let lifecycle: RuntimeLifecycleState?
    }

    private let devices: DeviceWindowSelectionModel
    private let local: DeviceStore
    private let hub: DeviceHub?
    private var peers: AnyCancellable?
    private var subscriptions: [String?: AnyCancellable] = [:]
    private var observations: [EnvironmentPath.Key: Observation] = [:]
    @Published private(set) var nodes: [NetworkNode] = []
    @Published private(set) var agents: [NetworkAgent] = []
    @Published private(set) var groups: [NetworkEnvironment] = []
    var preferred: EnvironmentPath.Key?

    init(local: DeviceStore, hub: DeviceHub?) {
        self.local = local
        self.hub = hub
        devices = DeviceWindowSelectionModel(local: local, hub: hub)
        peers = devices.$peerDevices.sink { [weak self] in self?.connect($0) }
    }

    private func connect(_ peers: [(id: String, name: String)]) {
        let localName = devices.localDeviceName
        var next = [NetworkNode(store: local, name: localName, id: hub?.state?.deviceId)]
        if let hub {
            for peer in peers {
                let suffix = DeviceWindowSelectionModel.needsPeerIdentifier(peer.name, localName: localName, peerNames: peers.map(\.name))
                let name = suffix ? L10n.text("{0}（{1}）", peer.name, peer.id.prefix(8)) : peer.name
                next.append(NetworkNode(store: hub.store(for: peer.id), name: name, id: peer.id))
            }
        }
        guard next != nodes else { return }
        for old in nodes where !next.contains(where: { $0.store === old.store }) {
            subscriptions[old.store.peerID] = nil
            observations = observations.filter { $0.key.peer != old.store.peerID }
        }
        nodes = next
        let members = Set(nodes.map { $0.store.peerID })
        subscriptions = subscriptions.filter { members.contains($0.key) }
        for store in nodes.map(\.store) where subscriptions[store.peerID] == nil {
            subscriptions[store.peerID] = store.$executionCatalog.combineLatest(store.$runtimeCatalogError, store.$lastConnectedEpoch, store.$runtimeInstances)
                .receive(on: DispatchQueue.main).sink { [weak self] _ in self?.rebuild() }
            if !store.hasExecutionCatalog && store.runtimeCatalogError == nil { store.refreshExecutionCatalog() }
        }
        rebuild()
    }

    func refresh(reidentify: Bool = true) {
        for store in nodes.map(\.store) where store.runtimeCatalogError != nil {
            store.refreshExecutionCatalog(retryOpen: true)
        }
        rebuild(refreshing: reidentify)
    }

    private func rebuild(refreshing: Bool = false) {
        var paths: [EnvironmentPath] = []
        for node in nodes {
            let store = node.store, name = node.name
            if store.executionEnvironments.isEmpty {
                paths.append(EnvironmentPath(key: .init(peer: store.peerID, runtime: nil), node: name,
                                             runtime: nil, issue: store.runtimeCatalogError,
                                             loadingCatalog: !store.hasExecutionCatalog && !store.isPreview))
            }
            for runtime in store.executionEnvironments {
                let key = EnvironmentPath.Key(peer: store.peerID, runtime: runtime.id)
                var path = EnvironmentPath(key: key, node: name, runtime: runtime)
                if runtime.kind != .cohubRuntime && !store.isPreview {
                    let fingerprint = Fingerprint(epoch: store.lastConnectedEpoch, filesystem: runtime.filesystem,
                                                  auth: runtime.auth, lifecycle: runtime.health?.lifecycleState)
                    let unchanged = observations[key]?.fingerprint == fingerprint
                    if (!unchanged || refreshing) && store.runtimeCatalogError == nil {
                        let observation = Observation(fingerprint: fingerprint, id: unchanged ? observations[key]?.id : nil)
                        observations[key] = observation
                        store.identify(runtime.id) { [weak self] result in
                            guard let self, observations[key]?.request == observation.request else { return }
                            switch result {
                            case .success(let id): observations[key]?.id = id
                            case .failure(let error):
                                observations[key]?.id = nil
                                observations[key]?.error = error.localizedDescription
                            }
                            rebuild()
                        }
                    }
                    path.identity = observations[key]?.id
                    path.issue = store.runtimeCatalogError ?? observations[key]?.error
                }
                paths.append(path)
            }
        }
        let current = Set(paths.map(\.key))
        observations = observations.filter { current.contains($0.key) }
        let next = NetworkEnvironment.group(paths)
        if next != groups { groups = next }
        let currentAgents = collectAgents()
        if currentAgents != agents { agents = currentAgents }
    }

    func group(for key: EnvironmentPath.Key) -> NetworkEnvironment? { groups.first { $0.contains(key) } }

    func title(_ group: NetworkEnvironment) -> String {
        guard groups.filter({ $0.name == group.name }).count > 1 else { return group.name }
        let suffix = group.primary.identity.map { String($0.prefix(8)) } ?? group.primary.title
        return L10n.text("{0}（{1}）", group.name, suffix)
    }
}

extension DeviceStore {
    func identify(_ runtimeID: String, change: EnvironmentIdentityChange? = nil,
                  completion: @escaping (Result<String, Error>) -> Void) {
        catalogOperation(change == nil ? .read : .write, source: "identifyAgentRuntime", operation: {
            try $0.identifyAgentRuntime(runtimeId: runtimeID, change: change)
        }, completion: completion)
    }
}
