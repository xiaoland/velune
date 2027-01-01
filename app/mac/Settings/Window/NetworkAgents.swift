import AppKit
import VeluneBindings

/// Agent and connection IDs live inside a single node. Keep both parts even
/// when only one node is currently online.
struct NetworkAgentID: Hashable {
    let peer: String?
    let id: String
    var rowID: String { "\(peer ?? ""):\(id)" }
}

struct NetworkNode: Equatable {
    let store: DeviceStore
    let name: String
    let id: String?
    static func == (lhs: Self, rhs: Self) -> Bool {
        lhs.store === rhs.store && lhs.name == rhs.name && lhs.id == rhs.id
    }
}

struct NetworkAgent: Equatable {
    let key: NetworkAgentID
    let instance: RuntimeInstance
    let path: EnvironmentPath.Key?
    let location: String
    let route: String

    var title: String { L10n.text("{0}，{1}", instance.name, route) }
    var searchText: String { [instance.name, instance.typeId.description, location, route].joined(separator: " ") }
}

extension AgentRuntimeSummary {
    /// A direct connection on another node is local to that node. Only the
    /// node hosting this window should be called “本机” in an agent picker.
    @MainActor func agentLocation(on store: DeviceStore, nodeName: String? = nil) -> String {
        guard kind == .local, let peer = store.peerID else { return localizedName }
        return nodeName ?? DeviceHub.shared?.name(of: peer) ?? L10n.text("远程设备")
    }
}

extension NetworkEnvironments {
    func store(for peer: String?) -> DeviceStore? {
        nodes.first { $0.store.peerID == peer }?.store
    }

    func node(for peer: String?) -> NetworkNode? { nodes.first { $0.store.peerID == peer } }

    func agent(_ key: NetworkAgentID) -> NetworkAgent? { agents.first { $0.key == key } }

    func agents(in group: NetworkEnvironment) -> [NetworkAgent] {
        agents.filter { agent in agent.path.map(group.contains) == true }
    }

    func collectAgents() -> [NetworkAgent] {
        nodes.flatMap { node in
            let store = node.store
            let instances = store.isPreview ? store.runtimeInstances : store.agentSummaries.map(\.instance)
            return instances.map { instance in
                let key = NetworkAgentID(peer: store.peerID, id: instance.id)
                guard let connection = store.executionCatalog?.environment(for: AgentID(instance.id)) else {
                    return NetworkAgent(key: key, instance: instance, path: nil, location: node.name, route: node.name)
                }
                let pathKey = EnvironmentPath.Key(peer: store.peerID, runtime: connection.id)
                let group = group(for: pathKey)
                let path = group?.paths.first { $0.key == pathKey }
                let target = group?.name ?? connection.localizedName
                let via = path.map { group?.pathTitle($0) ?? $0.title } ?? node.name
                let route = connection.kind == .local ? via : L10n.text("{0}（经由 {1}）", target, via)
                let location: String
                if connection.kind == .local {
                    location = connection.agentLocation(on: store, nodeName: node.name)
                } else if store.peerID == nil || node.name == connection.localizedName {
                    location = connection.localizedName
                } else {
                    location = L10n.text("{0}（经由 {1}）", connection.localizedName, node.name)
                }
                return NetworkAgent(key: key, instance: instance, path: pathKey, location: location, route: route)
            }
        }
    }

    /// Choose the node only for an operation that will create data there.
    /// Browsing and filtering a directory never changes the write destination.
    func chooseNode(from sender: NSView, action: @escaping (NetworkNode) -> Void) {
        if nodes.count == 1, let node = nodes.first { action(node); return }
        let menu = NSMenu.workspace()
        for node in nodes {
            let enabled = node.store.isPreview || (node.store.hasExecutionCatalog && node.store.runtimeCatalogError == nil)
            menu.command(node.name, enabled: enabled, help: node.store.runtimeCatalogError) { action(node) }
        }
        menu.popUp(positioning: nil, at: NSPoint(x: 0, y: sender.bounds.maxY + 4), in: sender)
    }
}
