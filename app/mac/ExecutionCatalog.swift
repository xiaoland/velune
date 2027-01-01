import VeluneBindings

/// In the bindings, a turn's runtimeId identifies an agent. A harness binding's
/// runtimeId identifies a connection on the node that supervises that agent.
struct AgentID: Hashable, Sendable {
    let rawValue: String
    init(_ value: String) { rawValue = value }
}

/// Never use this node-local configuration key to group paths across the network.
struct EnvironmentConnectionID: Hashable, Sendable {
    let rawValue: String
    init(_ value: String) { rawValue = value }
}

enum CatalogAccess { case read, write }

/// A coherent directory for one device. Multiple agents can run in the same
/// environment. "Local" file access is always relative to this Mac.
struct ExecutionCatalog: Sendable {
    private(set) var environments: [AgentRuntimeSummary]
    let agents: [AgentHarnessSummary]
    let agentTypes: [RuntimeTypeDescriptor]?
    private let isRemote: Bool
    private let bindings: [AgentID: EnvironmentConnectionID]
    private let indices: [EnvironmentConnectionID: Int]

    init(environments: [AgentRuntimeSummary], agents: [AgentHarnessSummary],
         agentTypes: [RuntimeTypeDescriptor]? = nil, isRemote: Bool) {
        self.environments = environments
        self.agents = agents
        self.agentTypes = agentTypes
        self.isRemote = isRemote
        indices = Dictionary(uniqueKeysWithValues: environments.indices.map { (EnvironmentConnectionID(environments[$0].id), $0) })
        var bindings = [AgentID: EnvironmentConnectionID]()
        for agent in agents {
            if case .bound(let id, _) = agent.runtimeBinding { bindings[AgentID(agent.id)] = EnvironmentConnectionID(id) }
        }
        self.bindings = bindings
    }

    func binding(for agent: AgentID) -> HarnessRuntimeBinding? {
        guard let summary = agents.first(where: { $0.id == agent.rawValue }),
              case .bound(let id, let home) = summary.runtimeBinding else { return nil }
        return .bound(runtimeId: id, home: home)
    }

    func connectionID(for agent: AgentID) -> EnvironmentConnectionID? { bindings[agent] }

    func environment(for agent: AgentID) -> AgentRuntimeSummary? {
        guard let id = bindings[agent], let index = indices[id] else { return nil }
        return environments[index]
    }

    func location(of agent: AgentID) -> HarnessLocation {
        guard let environment = environment(for: agent) else { return .unknown }
        return environment.kind == .local && !isRemote ? .local : .remote(environment.localizedName)
    }

    mutating func apply(_ report: RuntimeProbeReport) {
        guard let index = indices[EnvironmentConnectionID(report.runtimeId)] else { return }
        environments[index].health = report.health
        environments[index].capabilities = report.health.capabilities
    }
}

struct AgentEditorDetails: Sendable {
    let binding: AgentHarnessBindingSummary
    let managedHome: String?
    let launch: AcpLaunch?
}

struct AgentSaveReceipt {
    let agent: RuntimeInstance
    let catalogFailure: Error?
}

extension DeviceStore {
    var executionEnvironments: [AgentRuntimeSummary] { executionCatalog?.environments ?? [] }
    var agentSummaries: [AgentHarnessSummary] { executionCatalog?.agents ?? [] }
    var hasExecutionCatalog: Bool { executionCatalog != nil }

    func location(ofAgent id: String?) -> HarnessLocation {
        guard let id, let executionCatalog else { return isPreview ? .local : .unknown }
        return executionCatalog.location(of: AgentID(id))
    }

    func supportsSideChat(agentID: String) -> Bool {
        guard let agent = runtimeInstances.first(where: { $0.id == agentID }), agent.enabled else { return false }
        return runtimeTypes.first(where: { $0.id == agent.typeId })?.canSideChat == true
    }
}
