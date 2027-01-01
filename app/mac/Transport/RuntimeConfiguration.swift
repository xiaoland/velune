import Foundation
import VeluneBindings

extension Transport {
    func upsertRuntime(_ runtime: VeluneBindings.RuntimeInstance) throws -> RuntimeUpdate {
        try withApplication("upsertRuntime", .changesConfiguration, .configurationWrite) {
            try $0.upsertRuntime(runtime: runtime)
        }
    }

    func upsertRuntime(_ runtime: VeluneBindings.RuntimeInstance, execution: RuntimeExecution) throws -> RuntimeUpdate {
        try withApplication("upsertRuntime", .changesConfiguration, .configurationWrite) {
            try $0.upsertRuntimeWithExecution(runtime: runtime, execution: execution)
        }
    }

    func runtimeExecution(id: String) throws -> (execution: RuntimeExecution, home: String?) {
        try withApplication("runtimeExecution", .reads, .configurationRead) {
            (try $0.runtimeExecution(runtimeId: id), try $0.runtimeHomeDirectory(runtimeId: id))
        }
    }

    func upsertRuntime(_ runtime: VeluneBindings.RuntimeInstance, execution: RuntimeExecution,
                       launch: AcpLaunch) throws -> RuntimeUpdate {
        try withApplication("upsertRuntime", .changesConfiguration, .configurationWrite) {
            try $0.upsertAcpRuntime(runtime: runtime, execution: execution, launch: launch)
        }
    }

    func setRuntimeModelAutoCompaction(runtimeID: String, model: ModelSelection, setting: AutoCompactionSetting?) throws -> RuntimeUpdate {
        try withApplication("setRuntimeModelAutoCompaction", .changesConfiguration, .configurationWrite) {
            try $0.setRuntimeModelAutoCompaction(runtimeId: runtimeID, model: model, setting: setting)
        }
    }

    func agentInfo(runtimeID: String) throws -> AcpRuntimeInfo {
        try withApplication("agentInfo", .reads, .configurationRead) {
            try $0.acpRuntimeInfo(runtimeId: runtimeID)
        }
    }

    func sessionOptions(runtimeID: String, conversationID: String) throws -> [AcpConfigOption] {
        try withApplication("sessionOptions", .reads, .configurationRead) {
            try $0.acpSessionConfig(runtimeId: runtimeID, conversationId: conversationID)
        }
    }

    func setSessionOption(runtimeID: String, conversationID: String, optionID: String,
                          value: AcpConfigValue) throws -> [AcpConfigOption] {
        try withApplication("setSessionOption", .writes, .configurationWrite) {
            try $0.setAcpSessionConfig(runtimeId: runtimeID, conversationId: conversationID, configId: optionID,
                                       value: value)
        }
    }

    func upsertHarness(_ instance: RuntimeInstance, environment: EnvironmentConnectionID, home: HarnessHomePolicy, launch: AcpLaunch?) throws -> RuntimeUpdate {
        let harness = AgentHarnessInput(id: instance.id, name: instance.name, enabled: instance.enabled, typeId: instance.typeId,
                                       gatewayId: instance.gatewayId, runtimeId: environment.rawValue, home: home, settings: instance.settings, launch: launch)
        return try withApplication("upsertAgentHarness", .changesConfiguration, .configurationWrite) { try $0.upsertAgentHarness(harness: harness) }
    }

    func catalogOperation<T>(_ access: CatalogAccess, source: String, operation: (VeluneApplication) throws -> T) throws -> T {
        switch access {
        case .read: return try withApplication(source, .reads, .configurationRead, operation)
        case .write: return try withApplication(source, .changesConfiguration, .configurationWrite, operation)
        }
    }

    func executionCatalog() throws -> ExecutionCatalog {
        try withApplication("runtimeCatalog", .reads, .configurationRead) { app in
            #if VELUNE_DEV_CHECKS
            if let failure = self.catalogFailureForCheck { throw failure }
            #endif
            let environments = try app.listAgentRuntimes()
            let catalog = try app.listAgentHarnesses()
            return ExecutionCatalog(environments: environments, agents: catalog.harnesses,
                                    agentTypes: catalog.harnessTypes, isRemote: isRemote)
        }
    }

    func deleteRuntime(id: String) throws -> RuntimeUpdate {
        try withApplication("deleteRuntime", .changesConfiguration, .configurationWrite) {
            try $0.deleteRuntime(id: id)
        }
    }

    func selectRuntime(id: String) throws -> ConfigurationSnapshot {
        try withApplication("selectRuntime", .writes, .configurationWrite) { try $0.selectRuntime(id: id) }
    }

    func runtimeAuthenticationInspect(runtimeID: String) throws -> RuntimeAuthenticationStatus {
        try withApplication("runtimeAuthenticationInspect", .reads, .read) {
            try $0.inspectRuntimeAuthentication(runtimeId: runtimeID)
        }
    }

    func runtimeAuthenticationStart(runtimeID: String) throws -> RuntimeAuthenticationProgress {
        try withApplication("runtimeAuthenticationStart", .writes, .write) {
            try $0.startRuntimeAuthentication(runtimeId: runtimeID)
        }
    }

    func runtimeAuthenticationPoll(runtimeID: String) throws -> RuntimeAuthenticationProgress {
        try withApplication("runtimeAuthenticationPoll", .reads, .read) {
            try $0.pollRuntimeAuthentication(runtimeId: runtimeID)
        }
    }

    func runtimeAuthenticationCancel(runtimeID: String) throws {
        try withApplication("runtimeAuthenticationCancel", .writes, .write) {
            try $0.cancelRuntimeAuthentication(runtimeId: runtimeID)
        }
    }

    func runtimeAuthenticationLogout(runtimeID: String) throws -> RuntimeAuthenticationStatus {
        try withApplication("runtimeAuthenticationLogout", .changesConfiguration, .configurationWrite) {
            try $0.logoutRuntimeAuthentication(runtimeId: runtimeID)
        }
    }
}
