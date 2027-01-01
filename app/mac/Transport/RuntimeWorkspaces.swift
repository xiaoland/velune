import Foundation
import VeluneBindings

extension Transport {
    func listRuntimeWorkspaces(runtimeId: String) throws -> RuntimeWorkspaceCatalog {
        try withApplication("listRuntimeWorkspaces", .reads, .configurationRead) {
            try $0.listRuntimeWorkspaces(runtimeId: runtimeId)
        }
    }

    func listWorkspaces() async throws -> WorkspaceCatalog {
        try await workspaceOperation("listWorkspaces", .reads, .configurationRead) {
            try $0.listWorkspaces()
        }
    }

    func upsertWorkspace(workspace: LogicalWorkspaceInput) async throws -> LogicalWorkspace {
        try await workspaceOperation("upsertWorkspace", .writes, .configurationWrite) {
            try $0.upsertWorkspace(workspace: workspace)
        }
    }

    func deleteWorkspace(workspaceID: String) async throws {
        try await workspaceOperation("deleteWorkspace", .writes, .configurationWrite) {
            try $0.deleteWorkspace(workspaceId: workspaceID)
        }
    }

    func attachWorkspaceProjection(_ attachment: WorkspaceAttachment) async throws -> WorkspaceProjectionOutcome {
        try await workspaceOperation("attachWorkspaceProjection", .writes, .configurationWrite) {
            try $0.attachWorkspaceProjection(attachment: attachment)
        }
    }

    func detachWorkspaceProjection(workspaceID: String, projectionID: String, action: WorkspaceDetachmentAction)
        async throws -> WorkspaceDetachmentReceipt {
        try await workspaceOperation("detachWorkspaceProjection", .writes, .configurationWrite) {
            try $0.detachWorkspaceProjection(workspaceId: workspaceID, projectionId: projectionID, action: action)
        }
    }

    func runRuntimeCommand(request: WorkspaceCommandRequest) async throws -> WorkspaceCommandResult {
        try await workspaceOperation("runRuntimeCommand", .writes, .write) {
            try $0.runRuntimeCommand(request: request)
        }
    }

    private func workspaceOperation<T: Sendable>(_ name: String, _ effect: OperationEffect, _ category: NativeOperation,
                                                _ operation: @escaping @Sendable (VeluneApplication) throws -> T) async throws -> T {
        try await Task.detached {
            try self.withApplication(name, effect, category, operation)
        }.value
    }

    func provisionRuntimeWorkspace(runtimeId: String, request: WorkspaceProvisionRequest) throws -> WorkspaceProvisionOutcome {
        try withApplication("provisionRuntimeWorkspace", .writes, .configurationWrite) {
            try $0.provisionRuntimeWorkspace(runtimeId: runtimeId, request: request)
        }
    }

    func removeRuntimeWorkspace(runtimeId: String, workspaceId: String) throws {
        try withApplication("removeRuntimeWorkspace", .writes, .configurationWrite) {
            try $0.removeRuntimeWorkspace(runtimeId: runtimeId, workspaceId: workspaceId)
        }
    }

    func refreshRuntimeWorkspace(runtimeId: String, workspaceId: String) throws {
        try withApplication("refreshRuntimeWorkspace", .writes, .configurationWrite) {
            try $0.refreshRuntimeWorkspace(runtimeId: runtimeId, workspaceId: workspaceId)
        }
    }

    func probeAgentRuntimeDraft(_ runtime: AgentRuntime) throws -> RuntimeProbeReport {
        try withApplication("probeAgentRuntimeDraft", .reads, .configurationWrite) {
            try $0.probeAgentRuntimeDraft(runtime: runtime)
        }
    }

    func probeAgentRuntimeDraftWithCredential(runtime: AgentRuntime, authToken: String?) async throws -> RuntimeHealth {
        try await Task.detached {
            try self.withApplication("probeAgentRuntimeDraftWithCredential", .reads, .configurationRead) { app in
                try app.probeAgentRuntimeDraftWithCredential(runtime: runtime, authToken: authToken)
            }
        }.value
    }

    func inspectCloudflareDeployEnvironment() async throws -> CloudflareDeployEnvironment {
        try await Task.detached {
            try self.withApplication("inspectCloudflareDeployEnvironment", .reads, .configurationRead) {
                try $0.inspectCloudflareDeployEnvironment()
            }
        }.value
    }

    func listCloudflareSandboxes(endpointURL: String, authToken: String?, runtimeID: String?) async throws -> [CloudflareSandboxListItem] {
        try await Task.detached {
            try self.withApplication("listCloudflareSandboxes", .reads, .configurationRead) {
                try $0.listCloudflareSandboxes(endpointUrl: endpointURL, authToken: authToken, runtimeId: runtimeID)
            }
        }.value
    }

    func deployCloudflareSandbox(request: CloudflareDeployRequest) async throws -> CloudflareDeployResult {
        try await Task.detached {
            try self.withApplication("deployCloudflareSandbox", .changesConfiguration, .configurationWrite) { app in
                #if VELUNE_DEV_CHECKS
                if let deploy = self.deployCloudflareForCheck { return try deploy(app, request) }
                #endif
                return try app.deployCloudflareSandbox(request: request)
            }
        }.value
    }
}
