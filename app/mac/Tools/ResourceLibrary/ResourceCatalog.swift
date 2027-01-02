import Foundation
import VeluneBindings

let veluneMCPResourceID = veluneMcpResourceId()

extension ResourceTemplateSummary {
    var isVeluneMCP: Bool { id == veluneMCPResourceID }
    var displayName: String { isVeluneMCP ? "Velune MCP" : name }
}

/// A single completed read from the host, including independent source failures.
struct ResourceCatalog: Sendable {
    let summaries: [ResourceTemplateSummary]
    let sources: [ResourceSourceObservation]
    let runtimes: [ResourceRuntime]
    let rules: [AssemblyRule]
    private let observations: [String: [String: ResourceSyncObservation]]

    init(summaries: [ResourceTemplateSummary] = [], sources: [ResourceSourceObservation] = [],
         syncObservations: [ResourceSyncObservation] = [], runtimes: [ResourceRuntime] = [], rules: [AssemblyRule] = []) {
        self.rules = rules
        self.runtimes = runtimes
        self.summaries = summaries.sorted {
            if $0.isVeluneMCP != $1.isVeluneMCP { return $0.isVeluneMCP }
            return $0.name.localizedStandardCompare($1.name) == .orderedAscending
        }
        self.sources = sources
        var observations: [String: [String: ResourceSyncObservation]] = [:]
        for observation in syncObservations { observations[observation.templateId, default: [:]][observation.runtimeId] = observation }
        self.observations = observations
    }

    static func read(from transport: Transport) throws -> Self {
        let snapshot = try transport.resourceCatalog()
        return Self(summaries: snapshot.templates, sources: snapshot.sources, syncObservations: snapshot.syncObservations,
                    runtimes: snapshot.runtimes, rules: snapshot.rules)
    }

    var hasFailures: Bool {
        sources.contains { $0.failure != nil } || observations.values.contains { $0.values.contains { $0.failure != nil } }
    }
    func observation(_ resourceID: String, _ runtimeID: String) -> ResourceSyncObservation? { observations[resourceID]?[runtimeID] }
    func resources(_ kind: RuntimeResourceKind) -> [ResourceTemplateSummary] { summaries.filter { $0.kind == kind } }
    func state(_ resourceID: String, _ runtimeID: String) -> ResourceSyncState? { observation(resourceID, runtimeID)?.lastGood?.state }
    func attentionCount(_ kind: RuntimeResourceKind) -> Int {
        resources(kind).filter { item in observations[item.id]?.values.contains { $0.failure != nil || $0.lastGood?.state.needsAttention == true } ?? false }.count
    }
    func summary(named name: String, kind: RuntimeResourceKind) -> ResourceTemplateSummary? { summaries.first { $0.kind == kind && $0.name == name } }
    func runtimeName(_ id: String) -> String { runtimes.first { $0.runtimeId == id }?.name ?? id }
}

extension ResourceReadFailure {
    func message(lastSuccess: Int64?) -> String {
        let reason = L10n.text("读取失败：{value}", L10n.diagnostic(cause.message))
        guard let previous = Self.lastSuccessCaption(lastSuccess) else { return reason }
        return L10n.text("{0}，{1}", reason, previous)
    }

    static func lastSuccessCaption(_ lastSuccess: Int64?) -> String? {
        guard let lastSuccess else { return nil }
        let time = Date(timeIntervalSince1970: Double(lastSuccess) / 1000).formatted(date: .abbreviated, time: .shortened)
        return L10n.text("上次成功（{value}）", time)
    }
}

extension ResourceSourceObservation {
    var items: [UnmanagedRuntimeResource] {
        guard case .supported(let items)? = lastGood?.contents else { return [] }
        return items
    }
    /// Failure or lack of support. Having nothing to import is said once per agent, not per kind.
    var caption: String? {
        if let failure { return failure.message(lastSuccess: lastGood?.observedAtMs) }
        guard case .unsupported(let reason)? = lastGood?.contents else { return nil }
        return L10n.text("不支持：{value}", L10n.diagnostic(reason))
    }
}

extension ResourceSyncObservation {
    var issue: String? { failure?.message(lastSuccess: lastGood?.observedAtMs) }
}
