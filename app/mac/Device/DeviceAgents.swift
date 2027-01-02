import Combine
import Foundation
import AppKit
import VeluneBindings

extension DeviceStore {
    // MARK: - Agent configuration

    func discoverAgentHarnesses(in environment: EnvironmentConnectionID,
                                completion: @escaping (Result<[HarnessDiscoveryCandidate], Error>) -> Void) {
        catalogOperation(.read, source: L10n.text("发现代理"), operation: {
            try $0.discoverAgentHarnesses(runtimeId: environment.rawValue)
        }, completion: completion)
    }

    func redetectExecutable(_ runtime: RuntimeInstance, field: ExecutableField,
                            completion: @escaping (Result<[ExecutableCandidate], Error>) -> Void) {
        catalogOperation(.read, source: L10n.text("重新检测"), operation: {
            try $0.redetectRuntimeExecutable(runtime: runtime, field: field)
        }, completion: completion)
    }

    struct HarnessImportReceipt {
        let importedIDs: Set<String>
        let failures: [AppProblem]
    }

    func importHarnesses(_ harnesses: [AgentHarnessInput], completion: @escaping (Result<HarnessImportReceipt, Error>) -> Void) {
        let gatewayID = gateway.id
        request(.importHarnesses, { transport in
            var imported: Set<String> = []
            var failures: [AppProblem] = []
            for var harness in harnesses {
                harness.gatewayId = gatewayID
                do {
                    try transport.catalogOperation(.write, source: L10n.text("导入代理")) { _ = try $0.upsertAgentHarness(harness: harness) }
                    imported.insert(harness.id)
                } catch {
                    failures.append(AppProblem.failure(error, source: L10n.text("导入代理「{value}」", harness.name)))
                }
            }
            return HarnessImportReceipt(importedIDs: imported, failures: failures)
        }) { [self] result in
            if case .success(let receipt) = result {
                if !receipt.importedIDs.isEmpty { refreshExecutionCatalog() }
                appendProblems(receipt.failures)
            }
            completion(result)
        }
    }

    /// Success confirms persistence. A failed catalog read only needs a refresh.
    func saveAgent(_ instance: RuntimeInstance, binding: HarnessRuntimeBinding? = nil, launch: AcpLaunch? = nil,
                   newConversation: NewConversationChoice? = nil,
                   completion: ((Result<AgentSaveReceipt, Error>) -> Void)? = nil) {
        let failed: (Error) -> Void = { [weak self] error in
            self?.recordProblem(error, source: L10n.text("保存代理"), presentWindow: completion == nil)
            completion?(.failure(error))
        }
        let saved: RuntimeInstance
        do { saved = try newConversation.map { try runtimeWithNewConversationChoice(runtime: instance, choice: $0) } ?? instance }
        catch { return failed(error) }
        if isPreview {
            replacePreviewAgent(saved)
            completion?(.success(AgentSaveReceipt(agent: saved, catalogFailure: nil)))
            return
        }
        let existing = executionCatalog?.binding(for: AgentID(saved.id))
        guard case .bound(let id, let home)? = binding ?? existing else {
            return failed(TransportError.rejected(L10n.text("请先选择运行环境，修复代理绑定。")))
        }
        request(.saveRuntime, failures: .caller, { transport in
            let update = try transport.upsertHarness(saved, environment: EnvironmentConnectionID(id), home: home, launch: launch)
            return (update, Result { try transport.executionCatalog() })
        }) { [self] result in
            let (update, catalog): (RuntimeUpdate, Result<ExecutionCatalog, Error>)
            do { (update, catalog) = try result.get() }
            catch { return failed(error) }
            applyRuntimeUpdate(update)
            applyCatalogRead(catalog)
            guard let agent = update.runtimeInstances.first(where: { $0.id == saved.id }) else {
                return failed(TransportError.rejected(L10n.text("核心未返回保存后的代理。")))
            }
            let warning: Error?
            switch catalog {
            case .success: warning = nil
            case .failure(let error):
                warning = error
                let binding = AgentHarnessBindingSummary.bound(runtimeId: id, home: home)
                applyConfirmedAgent(AgentHarnessSummary(id: agent.id, name: agent.name, enabled: agent.enabled,
                    typeId: agent.typeId, gatewayId: agent.gatewayId, runtimeBinding: binding, settings: agent.settings))
            }
            completion?(.success(AgentSaveReceipt(agent: agent, catalogFailure: warning)))
        }
    }

    func saveRuntimeModelAutoCompaction(runtimeID: String, model: ModelSelection, setting: AutoCompactionSetting?,
                                        completion: @escaping (Result<Void, Error>) -> Void) {
        request(.autoCompaction, {
            try $0.setRuntimeModelAutoCompaction(runtimeID: runtimeID, model: model, setting: setting)
        }) { [self] result in
            completion(result.map { data in
                applyRuntimeUpdate(data, includingHealth: false)
                if data.executionInvalidated { refreshAfterConfigurationChange() }
            })
        }
    }

    func loadAgentEditorDetails(for agent: AgentID, completion: @escaping (Result<AgentEditorDetails, Error>) -> Void) {
        guard let catalog = executionCatalog, let summary = catalog.agents.first(where: { $0.id == agent.rawValue }) else {
            return completion(.failure(TransportError.rejected(L10n.text("无法读取此代理的运行环境，请检查执行设备后重试。"))))
        }
        let binding = summary.runtimeBinding
        let needsHome: Bool
        if case .bound(_, .managed) = binding { needsHome = catalog.location(of: agent) == .local }
        else { needsHome = false }
        let needsLaunch = runtimeTypes.first { $0.id == summary.typeId }?.launchOptions == true
        guard needsLaunch || needsHome else {
            return completion(.success(AgentEditorDetails(binding: binding, managedHome: nil, launch: nil)))
        }
        catalogOperation(.read, source: "harnessEditorDetails", operation: { app in
            try AgentEditorDetails(binding: binding,
                                   managedHome: needsHome ? app.runtimeHomeDirectory(runtimeId: agent.rawValue) : nil,
                                   launch: needsLaunch ? app.acpLaunch(runtimeId: agent.rawValue) : nil)
        }, completion: completion)
    }

    func agentInfo(runtimeID: String, completion: @escaping (Result<AcpRuntimeInfo, Error>) -> Void) {
        runRequest({ try $0.agentInfo(runtimeID: runtimeID) }, completion: completion)
    }

    func deleteRuntimeInstance(id: String) {
        if isPreview { removePreviewAgent(id); return }
        enqueue(.deleteRuntime, { transport in
            return try transport.catalogOperation(.write, source: "deleteAgentHarness") {
                try $0.deleteAgentHarness(harnessId: id)
            }
        }) { [weak self] data in
            self?.applyRuntimeUpdate(data, includingHealth: false)
            if data.executionInvalidated { self?.refreshAfterConfigurationChange() }
        }
    }
    func readModelCatalog(runtimeID: String, conversationID: String? = nil, mode: RuntimeModelReadMode = .automatic, previous: RuntimeModelCatalog? = nil, done: @escaping (RuntimeModelCatalog) -> Void) {
        guard !isPreview else { done(.preview([])); return }
        guard let transport else { done(.init(previous?.observation, transportFailure: L10n.text("本地核心未配置"))); return }
        performOnQueue {
            let result = Result { try transport.runtimeModelSnapshot(runtimeID: runtimeID, conversationID: conversationID, mode: mode) }
            DispatchQueue.main.async {
                switch result {
                case .success(let models): done(.init(models))
                case .failure(let error): done(.init(previous?.observation, transportFailure: AppProblem.failure(error, source: L10n.text("模型目录")).localizedDetail))
                }
            }
        }
    }
}
