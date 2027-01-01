struct HarnessChoice: Sendable {
    let id: String
    let name: String
    let enabled: Bool
    let agentEnabled: Bool
    let environment: String
    let environmentID: String?

    init(id: String, name: String, enabled: Bool, environment: String, environmentID: String? = nil, agentEnabled: Bool? = nil) {
        self.id = id
        self.name = name
        self.enabled = enabled
        self.agentEnabled = agentEnabled ?? enabled
        self.environment = environment
        self.environmentID = environmentID
    }

    var environmentDetail: String { L10n.text("运行环境：{value}", environment) }
    var displayName: String { enabled ? name : L10n.text("{value}（已停用）", name) }
    var availabilityMessage: String? {
        guard !enabled else { return nil }
        if !agentEnabled { return L10n.text("所选代理已停用。请启用代理，或重新选择。") }
        return L10n.text("运行环境「{value}」已停用。请启用运行环境，或重新选择代理。", environment)
    }

    static func catalog(_ app: VeluneApplication) throws -> [Self] {
        let environments = try app.listAgentRuntimes()
        let harnesses = try app.listAgentHarnesses().harnesses
        let environmentNames = Dictionary(uniqueKeysWithValues: environments.map {
            ($0.id, name(of: $0))
        })
        return harnesses.map { harness in
            let environment: String
            let environmentID: String?
            switch harness.runtimeBinding {
            case .bound(let runtimeId, _):
                environment = environmentNames[runtimeId] ?? L10n.text("运行环境不可用")
                environmentID = runtimeId
            case .legacyUnresolved:
                environment = L10n.text("需在被控设备选择运行环境")
                environmentID = nil
            }
            return Self(id: harness.id, name: harness.name, enabled: harness.executionEnabled,
                        environment: environment, environmentID: environmentID, agentEnabled: harness.enabled)
        }
    }

    private static func name(of environment: AgentRuntimeSummary) -> String {
        let name = environment.kind == .local && environment.builtIn ? L10n.text("被控设备本机") : environment.name
        if case .unavailable(let cause) = environment.auth {
            return L10n.text("{0}：{1}", name, L10n.diagnostic(cause.message))
        }
        return name
    }
}
