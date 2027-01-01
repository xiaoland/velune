import Combine
import Foundation
import AppKit
import VeluneBindings

extension DeviceStore {
    func catalogOperation<T: Sendable>(_ access: CatalogAccess, source: String,
                                       operation: @escaping @Sendable (VeluneApplication) throws -> T,
                                       completion: @escaping (Result<T, Error>) -> Void) {
        // The directory and agent editor read configuration in the background.
        // Only mutations need to lock the other editors on this node.
        runRequest({
            try $0.catalogOperation(access, source: source, operation: operation)
        }, tracking: access == .write ? .catalog : nil, completion: completion)
    }

    func probeAgentRuntimeDraft(_ runtime: AgentRuntime, completion: @escaping (Result<RuntimeProbeReport, Error>) -> Void) {
        request(.probeRuntime, failures: .caller, { try $0.probeAgentRuntimeDraft(runtime) }, completion: completion)
    }

    func probeAgentRuntimeDraftWithCredential(runtime: AgentRuntime, authToken: String?) async throws -> RuntimeHealth {
        try await activeTransport().probeAgentRuntimeDraftWithCredential(runtime: runtime, authToken: authToken)
    }

    func inspectCloudflareDeployEnvironment() async throws -> CloudflareDeployEnvironment {
        try await activeTransport().inspectCloudflareDeployEnvironment()
    }

    func listCloudflareSandboxes(endpointURL: String, authToken: String? = nil, runtimeID: String? = nil) async throws -> [CloudflareSandboxListItem] {
        try await activeTransport().listCloudflareSandboxes(endpointURL: endpointURL, authToken: authToken, runtimeID: runtimeID)
    }

    func deployCloudflareSandbox(request: CloudflareDeployRequest) async throws -> CloudflareDeployResult {
        let transport = try activeTransport()
        let deployed = try await transport.deployCloudflareSandbox(request: request)
        await refreshAgentRuntimeCatalog(transport)
        return deployed
    }

    func saveCloudflareRuntime(_ runtime: AgentRuntime, authToken: String?) async throws -> AgentRuntime {
        let transport = try activeTransport()
        let saved: AgentRuntime = try await withCheckedThrowingContinuation { continuation in
            catalogOperation(.write, source: "upsertAgentRuntime", operation: { app in
                _ = try app.upsertAgentRuntime(runtime: runtime)
                if let authToken {
                    do { try app.setAgentRuntimeCredential(runtimeId: runtime.id, token: authToken) }
                    catch {
                        let cause = (error as? BindingError).map(Transport.transportError)
                        let prefix = L10n.text("运行环境已保存，凭据写入失败。请重试保存。")
                        if case .diagnostic(let failureClass, let detail, let code, let phase, let id, let userFacing)? = cause {
                            throw TransportError.diagnostic(failureClass: failureClass, detail: prefix + "\n" + L10n.diagnostic(detail), code: code, phase: phase, operationID: id, userFacing: userFacing)
                        }
                        throw TransportError.rejected(prefix + "\n" + (cause?.localizedDescription ?? error.localizedDescription))
                    }
                }
                return runtime
            }) { result in
                if case .failure = result { self.refreshConfiguration() }
                continuation.resume(with: result)
            }
        }
        await refreshAgentRuntimeCatalog(transport)
        return saved
    }

    private func refreshAgentRuntimeCatalog(_ transport: Transport) async {
        await withCheckedContinuation { (continuation: CheckedContinuation<Void, Never>) in
            performOnQueue {
                let result = Result { try transport.executionCatalog() }
                DispatchQueue.main.async { [weak self] in
                    defer { continuation.resume() }
                    guard let self, !self.isShuttingDown else { return }
                    self.applyCatalogRead(result)
                    if case .failure = result { self.refreshConfiguration() }
                }
            }
        }
    }
}

enum DisabledManagedObject {
    case provider(ProviderSummary)
    case route(ModelRoute)

    var title: String {
        switch self {
        case .provider(let provider): provider.name
        case .route(let route): route.name
        }
    }

    var enableTitle: String {
        switch self {
        case .provider(let provider): L10n.text("启用提供商「{value}」", provider.name)
        case .route(let route): L10n.text("启用模型路由「{value}」", route.name)
        }
    }

    @MainActor func enable(on store: DeviceStore) {
        switch self {
        case .provider(let provider): store.setProviderEnabled(provider, true)
        case .route(let route): store.setModelRouteEnabled(route, true)
        }
    }
}

extension DeviceStore {
    func setAgentRuntimeEnabled(_ runtime: AgentRuntimeSummary, _ enabled: Bool) {
        let id = runtime.id
        catalogOperation(.write, source: enabled ? "启用运行环境" : "停用运行环境", operation: {
            var updated = try $0.readAgentRuntime(runtimeId: id).runtime
            updated.enabled = enabled
            return try $0.upsertAgentRuntime(runtime: updated)
        }) { [weak self] result in
            guard let self else { return }
            switch result {
            case .success(let update):
                applyRuntimeUpdate(update)
                refreshExecutionCatalog()
            case .failure(let error):
                recordProblem(error, source: enabled ? L10n.text("启用运行环境") : L10n.text("停用运行环境"))
            }
        }
    }

    func disabledEnvironment(for agentID: String?) -> AgentRuntimeSummary? {
        guard let agentID, let instance = runtimeInstances.first(where: { $0.id == agentID }) else { return nil }
        let availability = availability(of: instance)
        guard !availability.executionEnabled, !availability.environmentEnabled,
              let summary = agentSummaries.first(where: { $0.id == agentID }),
              case .bound(let environmentID, _) = summary.runtimeBinding else { return nil }
        return executionEnvironments.first { $0.id == environmentID }
    }

    func disabledManagedObject(for selection: ModelSelection?, reason: ManagedModelUnavailableReason?) -> DisabledManagedObject? {
        guard case .managed(let key)? = selection else { return nil }
        switch reason {
        case .providerDisabled:
            return gateway.providers.first(where: { provider in
                !provider.enabled && provider.models.contains { $0.recordKey == key }
            }).map(DisabledManagedObject.provider)
        case .routeDisabled:
            return gateway.routes.first(where: { $0.recordKey == key && !$0.enabled }).map(DisabledManagedObject.route)
        case .noAvailableMembers:
            guard let route = gateway.routes.first(where: { $0.recordKey == key }) else { return nil }
            var visiting = Set<String>()
            return disabledMember(in: route, visiting: &visiting)
        case .missing, nil:
            return nil
        }
    }

    private func disabledMember(in route: ModelRoute, visiting: inout Set<String>) -> DisabledManagedObject? {
        guard visiting.insert(route.recordKey).inserted else { return nil }
        defer { visiting.remove(route.recordKey) }
        for member in route.members {
            if let provider = gateway.providers.first(where: { provider in
                provider.models.contains { $0.recordKey == member }
            }) {
                if !provider.enabled { return .provider(provider) }
            } else if let child = gateway.routes.first(where: { $0.recordKey == member }) {
                if !child.enabled { return .route(child) }
                if let nested = disabledMember(in: child, visiting: &visiting) { return nested }
            }
        }
        return nil
    }
}
