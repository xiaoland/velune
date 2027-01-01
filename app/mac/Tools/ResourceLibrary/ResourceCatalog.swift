import Foundation
import VeluneBindings

let veluneMCPResourceID = veluneMcpResourceId()

extension ResourceTemplateSummary {
    var isVeluneMCP: Bool { id == veluneMCPResourceID }
    var displayName: String { isVeluneMCP ? "Velune MCP" : name }
}

/// All three collections describe the same completed read. Failed reads keep the previous catalog.
struct ResourceCatalog: Sendable {
    let summaries: [ResourceTemplateSummary]
    let unmanaged: [RuntimeResourceKind: [UnmanagedRuntimeResource]]
    /// The agents the library can write to, with the kind that assembly rules match on.
    let runtimes: [ResourceRuntime]
    let rules: [AssemblyRule]
    private let states: [String: [String: ResourceSyncState]]

    init(summaries: [ResourceTemplateSummary] = [], statuses: [ResourceSyncStatus] = [],
         unmanaged: [RuntimeResourceKind: [UnmanagedRuntimeResource]] = [:], runtimes: [ResourceRuntime] = [], rules: [AssemblyRule] = []) {
        self.rules = rules
        self.runtimes = runtimes
        self.summaries = summaries.sorted {
            if $0.isVeluneMCP != $1.isVeluneMCP { return $0.isVeluneMCP }
            return $0.name.localizedStandardCompare($1.name) == .orderedAscending
        }
        self.unmanaged = unmanaged
        var states: [String: [String: ResourceSyncState]] = [:]
        for status in statuses { states[status.templateId, default: [:]][status.runtimeId] = status.state }
        self.states = states
    }

    static func read(from transport: Transport) throws -> Self {
        let snapshot = try transport.resourceCatalog()
        var unmanaged: [RuntimeResourceKind: [UnmanagedRuntimeResource]] = [:]
        for item in snapshot.unmanaged { unmanaged[item.kind, default: []].append(item) }
        return Self(summaries: snapshot.templates, statuses: snapshot.statuses, unmanaged: unmanaged, runtimes: snapshot.runtimes, rules: snapshot.rules)
    }

    func states(for resourceID: String) -> [String: ResourceSyncState] { states[resourceID] ?? [:] }
    func resources(_ kind: RuntimeResourceKind) -> [ResourceTemplateSummary] { summaries.filter { $0.kind == kind } }
    func state(_ resourceID: String, _ runtimeID: String) -> ResourceSyncState { states[resourceID]?[runtimeID] ?? .notEnabled }
    func attentionCount(_ kind: RuntimeResourceKind) -> Int {
        resources(kind).filter { item in states[item.id]?.values.contains { $0.needsAttention } ?? false }.count
    }
    func summary(named name: String, kind: RuntimeResourceKind) -> ResourceTemplateSummary? { summaries.first { $0.kind == kind && $0.name == name } }
}
