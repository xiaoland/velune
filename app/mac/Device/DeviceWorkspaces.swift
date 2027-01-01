import Combine
import Foundation
import AppKit
import VeluneBindings

extension DeviceStore {
    func readAgentRuntimeConfiguration(id: String) async throws -> AgentRuntimeView {
        let transport = try activeTransport()
        return try await withCheckedThrowingContinuation { continuation in
            performOnQueue {
                continuation.resume(with: Result {
                    try transport.catalogOperation(.read, source: "readAgentRuntime") {
                        try $0.readAgentRuntime(runtimeId: id)
                    }
                })
            }
        }
    }

    func listWorkspaces() async throws -> WorkspaceCatalog {
        try await activeTransport().listWorkspaces()
    }

    func upsertWorkspace(workspace: LogicalWorkspaceInput) async throws -> LogicalWorkspace {
        try await activeTransport().upsertWorkspace(workspace: workspace)
    }

    func deleteWorkspace(workspaceID: String) async throws {
        try await activeTransport().deleteWorkspace(workspaceID: workspaceID)
    }

    func attachWorkspaceProjection(_ attachment: WorkspaceAttachment) async throws -> WorkspaceProjectionOutcome {
        let epoch = lastConnectedEpoch
        let outcome = try await activeTransport().attachWorkspaceProjection(attachment)
        if epoch == lastConnectedEpoch, case .provision = attachment.source {
            switch outcome {
            case .attached, .provisionedPending: runtimeWorkspaces.reloadAfterMutation(runtimeId: attachment.runtimeId)
            case .approvalRequired: break
            }
        }
        return outcome
    }

    func detachWorkspaceProjection(workspaceID: String, projection: WorkspaceProjection, action: WorkspaceDetachmentAction)
        async throws -> WorkspaceDetachmentReceipt {
        let epoch = lastConnectedEpoch
        let receipt = try await activeTransport().detachWorkspaceProjection(
            workspaceID: workspaceID, projectionID: projection.projectionId, action: action
        )
        if epoch == lastConnectedEpoch {
            switch action {
            case .unlinkOnly: break
            case .removeRuntimeWorkspace, .resumeRemoval: runtimeWorkspaces.reloadAfterMutation(runtimeId: projection.runtimeId)
            }
        }
        return receipt
    }

    func runRuntimeCommand(request: WorkspaceCommandRequest) async throws -> WorkspaceCommandResult {
        try await activeTransport().runRuntimeCommand(request: request)
    }
}
