import Foundation

/// Assembly rules decide which resources a session loads; the host evaluates them, so this only reads and writes them.
extension LibraryService {
    func rules(_ peer: String) async throws -> [AssemblyRule] {
        #if DEBUG
        if isPreview { return peer == "preview-mac" ? [LibraryPreview.rule] : [] }
        #endif
        return try await query(peer) { try $0.assemblyRules() }
    }

    /// What the host's running session should load against what its agent reported.
    func loaded(_ peer: String) async throws -> [LoadedResource] {
        #if DEBUG
        if isPreview { return [] }
        #endif
        return try await query(peer) { try $0.loadedResources() }
    }

    /// Switches one resource for the host's open session; nil drops the manual setting. The host keeps it with the session.
    func setOverride(_ peer: String, templateId: String, enabled: Bool?) async throws {
        try await mutate(peer) { try $0.setAssemblyOverride(templateId: templateId, enabled: enabled) }
    }

    /// The same model catalog the composer offers, for one agent.
    func models(_ peer: String, runtime: String, mode: RuntimeModelReadMode = .automatic) async throws -> RuntimeModelCatalog {
        #if DEBUG
        if isPreview { return .init(lastGood: .init(models: try previewModels.models(runtime), observedAtMs: 0, fresh: true)) }
        #endif
        return try await query(peer) { try $0.runtimeModelObservation(runtimeId: runtime, conversationId: nil, project: nil, modelId: nil, mode: mode) }
    }

    func saveRule(_ peer: String, _ rule: AssemblyRule) async throws { try await mutate(peer) { try $0.saveAssemblyRule(rule: rule) } }
    func deleteRule(_ peer: String, id: String) async throws { try await mutate(peer) { try $0.deleteAssemblyRule(ruleId: id) } }
}

extension AssemblyEffect {
    var title: String { self == .enable ? L10n.text("启用") : L10n.text("停用") }
}

extension AssemblyCondition {
    func summary(kindName: (String) -> String) -> String {
        let parts = [
            runtimeId.map { L10n.text("代理：{value}", $0) } ?? agentKind.map { L10n.text("代理：{value}", kindName($0)) },
            model.map { L10n.text("模型：{value}", $0) },
            provider.map { L10n.text("提供商：{value}", $0) },
            project.map { L10n.text("项目：{value}", $0) },
            device.map { L10n.text("设备：{value}", $0) },
        ].compactMap { $0 }
        return parts.isEmpty ? L10n.text("所有会话") : parts.joined(separator: L10n.text("；"))
    }
}

extension RuntimeModel {
    /// The id a rule's model condition is compared with: the one the agent itself uses.
    var option: (id: String, name: String)? { conditionID.map { ($0, name) } }

    var conditionID: String? {
        if let providerModelId { return providerModelId }
        if case .native(_, let id) = selection { return id }
        return nil
    }
}

extension LoadedResource {
    var stateText: String {
        let should = intended ? L10n.text("应加载") : L10n.text("应停用")
        let did: String
        switch actual {
        case nil: did = L10n.text("代理未上报")
        case true?: did = L10n.text("实际已加载")
        case false?: did = L10n.text("实际未加载")
        }
        return L10n.text("{0}；{1}", should, did)
    }

    var mismatchText: String? {
        switch mismatch {
        case .none: nil
        case .expectedButAbsent: L10n.text("应加载，但代理没有加载")
        case .presentButDisabled: L10n.text("应停用，但代理仍在加载")
        }
    }

    func sourceText(rules: [AssemblyRule]) -> String {
        switch source {
        case .rule(let id): L10n.text("来自规则「{value}」", rules.first { $0.id == id }?.name ?? id)
        case .manual: L10n.text("会话中手动设置")
        }
    }
}
