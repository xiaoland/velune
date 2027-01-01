import Foundation
import VeluneBindings

extension WorkspaceProvisionMode {
    var workspaceTitle: String {
        switch self {
        case .hostMount: L10n.text("映射本机目录")
        case .createDirectory: L10n.text("创建目录")
        case .gitClone: L10n.text("克隆 Git 仓库")
        }
    }
}

extension WorkspaceExchangeMode {
    var workspaceTitle: String {
        switch self {
        case .hostDirect: L10n.text("本机直访")
        case .hostMount: L10n.text("宿主机挂载")
        case .remoteDirectory: L10n.text("远端目录")
        case .gitClone: L10n.text("Git 克隆")
        case .copyAndSyncBack: L10n.text("复制并回传")
        case .overlayFork: L10n.text("写时复制")
        case .cloudManaged: L10n.text("云端托管")
        }
    }
}

struct RuntimeWorkspaceRemoval {
    let workspaceID: String
    let effect: WorkspaceRemoveEffect
    let title: String
    let action: String
    let message: String

    init?(workspace: RuntimeWorkspace, capabilities: RuntimeWorkspaceCapabilities) {
        guard workspace.canRemove, capabilities.canRemove else { return nil }
        switch workspace.removeEffect {
        case .unbindKeepHostFiles:
            title = L10n.text("解除「{value}」的绑定？", workspace.name)
            action = L10n.text("解除绑定")
            message = L10n.text("仅解除运行环境中的目录绑定／共享，不会删除宿主机文件或历史会话。")
        case .deleteRuntimeFiles:
            title = L10n.text("删除「{value}」？", workspace.name)
            action = L10n.text("删除")
            message = L10n.text("此操作会删除工作区在运行环境中的文件。")
        case .unsupported:
            return nil
        }
        workspaceID = workspace.id
        effect = workspace.removeEffect
    }
}

extension RuntimeWorkspaceCatalogState {
    func settingsProvisionModes(for spec: RuntimeEnvironmentSpec?) -> [WorkspaceProvisionMode] {
        if let catalog { return catalog.capabilities.provisionModes }
        guard case .failed = self, let spec else { return [] }
        // The inventory can fail before returning capabilities. Use the
        // connection's default creation modes and let the driver validate them.
        switch spec {
        case .local, .cohubRuntime: return []
        case .claudeCageLocal: return [.hostMount]
        case let .claudeCage(_, _, _, _, _, cageBinary, profile, _) where cageBinary != nil && profile == nil:
            return [.hostMount]
        case .ssh, .claudeCage, .cloudflareSandbox: return [.createDirectory, .gitClone]
        }
    }
}

struct WorkspaceProvisionDraft: Equatable {
    var mode: WorkspaceProvisionMode
    var name = ""
    var hostPaths: [String] = []
    var runtimePath = ""
    var repoURL = ""
    var gitRef = ""
    var existingWorkspaceID: String?

    init(mode: WorkspaceProvisionMode, editing: RuntimeWorkspace? = nil) {
        self.mode = mode
        if let editing {
            name = editing.name
            hostPaths = editing.roots.compactMap(\.hostPath)
            existingWorkspaceID = editing.id
        }
    }

    var request: WorkspaceProvisionRequest? {
        let name = cleaned(name)
        switch mode {
        case .hostMount:
            guard !hostPaths.isEmpty else { return nil }
            return .hostMount(name: name, hostPaths: hostPaths, existingWorkspaceId: existingWorkspaceID)
        case .createDirectory:
            guard let path = cleaned(runtimePath) else { return nil }
            return .createDirectory(name: name, runtimePath: path)
        case .gitClone:
            guard let url = cleaned(repoURL), let path = cleaned(runtimePath) else { return nil }
            return .gitClone(name: name, repoUrl: url, targetPath: path, gitRef: cleaned(gitRef))
        }
    }

    private func cleaned(_ value: String) -> String? {
        let trimmed = value.trimmingCharacters(in: .whitespacesAndNewlines)
        return trimmed.isEmpty ? nil : trimmed
    }
}

struct WorkspaceProvisionPresentation: Identifiable {
    enum Issue: Equatable {
        case approval(String)
        case failure(String)

        var message: String {
            switch self {
            case .approval(let message), .failure(let message): L10n.diagnostic(message)
            }
        }

        static func pending(_ failure: Failure) -> Self {
            let detail = L10n.diagnostic(failure.message)
            return .failure(failure.phase == "runtime_workspace_inventory"
                ? L10n.text("运行环境已保存工作区，清单待确认：{value}", detail)
                : L10n.text("工作区已创建，保存待完成：{value}", detail))
        }
    }

    let id = UUID()
    let runtime: AgentRuntimeSummary
    let modes: [WorkspaceProvisionMode]
    var draft: WorkspaceProvisionDraft
    var issue: Issue?
    var recovery: WorkspaceRecovery?

    init(runtime: AgentRuntimeSummary, modes: [WorkspaceProvisionMode], initialMode: WorkspaceProvisionMode) {
        self.runtime = runtime
        self.modes = modes
        draft = WorkspaceProvisionDraft(mode: initialMode)
    }

    init(runtime: AgentRuntimeSummary, editing: RuntimeWorkspace) {
        self.init(runtime: runtime, modes: [.hostMount], initialMode: .hostMount)
        draft = WorkspaceProvisionDraft(mode: .hostMount, editing: editing)
    }
}
