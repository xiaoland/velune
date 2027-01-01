import Foundation
import VeluneBindings

struct ComposerProject: Identifiable {
    let selection: ComposerProjectSelection
    let owner: DeviceStore
    let project: ConversationProject?
    let aliases: [ComposerProjectID]
    var id: ComposerProjectID { selection.id }

    init(selection: ComposerProjectSelection, owner: DeviceStore, project: ConversationProject?,
         aliases: [ComposerProjectID]? = nil) {
        self.selection = selection
        self.owner = owner
        self.project = project
        self.aliases = aliases ?? [selection.id]
    }

    struct Workspace {
        var cwd: String? = nil
        var native: NewConversationProject? = nil
    }

    @MainActor func workspace(on device: DeviceStore, agent: RuntimeInstance) -> Workspace? {
        guard case .device(_, let key) = id,
              let option = device.projectChoice(key, for: agent.id) else { return nil }
        if option.canSelectProject {
            return Workspace(native: NewConversationProject(key: option.project, name: option.name,
                                                             runtimeID: agent.id, directories: option.directories))
        }
        guard agent.typeId != .cohub, let directory = option.directories.first else { return nil }
        return Workspace(cwd: directory)
    }
}

struct ComposerProjectCatalog {
    let ordered: [ComposerProject]
    let byID: [ComposerProjectID: ComposerProject]

    init(_ items: [ComposerProject] = []) {
        ordered = items.sorted { $0.selection.name.localizedStandardCompare($1.selection.name) == .orderedAscending }
        var indexed: [ComposerProjectID: ComposerProject] = [:]
        for item in ordered {
            for id in item.aliases where indexed[id] == nil { indexed[id] = item }
            if indexed[item.id] == nil { indexed[item.id] = item }
        }
        byID = indexed
    }

    subscript(id: ComposerProjectID) -> ComposerProject? { byID[id] }
}

extension ConversationWindowModel {
    func composerProject(for input: ComposerContext) -> ComposerProject? {
        guard let selected = input.draftProject else { return nil }
        return aggregated.composerProjectCatalog[selected.id]
    }

    func createComposerProject(for input: ComposerContext) {
        let tab = input.tab
        let original = input.store
        let draftID = original.selectedConversationID
        AuxiliaryWindows.shared.createProject(preferred: original.device) { [weak self, weak tab, weak original] device, id, name in
            guard let self, let tab, let original, tab.store === original,
                  original.selectedConversationID == draftID,
                  conversationTabs.contains(where: { $0 === tab }) else { return }
            let context = composerContext(for: tab)
            guard context.canChangeProject else { return }
            let key = ComposerProjectID.device(peerID: nil, key: id)
            let project = aggregated.composerProjectCatalog[key]
                ?? ComposerProject(selection: .init(id: key, name: name), owner: device, project: nil)
            selectComposerProject(project, for: context)
        }
    }

    func selectComposerProject(_ project: ComposerProject?, for input: ComposerContext) {
        guard input.canChangeProject else { return }
        guard let project else {
            input.store.setUnsentProjectSelection(nil, cwd: nil, native: nil)
            input.store.noteExecutionEdit()
            return
        }
        if input.draftProject?.id == project.id,
           input.store.unsentConversation?.explicitWorkingDirectory == true { return }
        let targets = composerProjectTargets(for: project, input: input).filter { !$0.isOffline }
        let previous = lastComposerTarget(for: project.id)
        let target = targets.first { $0.device.store === input.store.device && $0.agent.id == input.store.explicitComposerAgentID }
            ?? targets.first { previous?.matches(device: $0.device.store, agentID: $0.agent.id) == true }
            ?? targets.first { $0.device.store === input.store.device && $0.agent.id == input.nextTurnAgentID }
            ?? (targets.count == 1 ? targets.first : nil)
        if let target {
            applyComposerTarget(target, project: project, for: input)
        } else {
            input.store.setUnsentProjectSelection(project.selection, cwd: nil, native: nil)
            input.store.noteExecutionEdit()
        }
    }

    private func composerTargetPreferenceKey(_ projectID: ComposerProjectID) -> String? {
        guard MacNativePersistenceGate.isEnabled, !application.isPreview else { return nil }
        let encoder = JSONEncoder()
        encoder.outputFormatting = .sortedKeys
        return (try? encoder.encode(projectID)).map { "composer.project.target." + $0.base64EncodedString() }
    }

    private func lastComposerTarget(for projectID: ComposerProjectID) -> ProjectExecutionTarget? {
        if let target = executionHistory.projects[projectID] { return target }
        guard let key = composerTargetPreferenceKey(projectID), let data = UserDefaults.standard.data(forKey: key) else { return nil }
        return try? JSONDecoder().decode(ProjectExecutionTarget.self, from: data)
    }

    func rememberApplicationProjectTarget(for projectID: ComposerProjectID, device: DeviceStore, agentID: String) {
        guard let key = composerTargetPreferenceKey(projectID),
              let data = try? JSONEncoder().encode(ProjectExecutionTarget(peerID: device.peerID, agentID: agentID)) else { return }
        UserDefaults.standard.set(data, forKey: key)
    }

    func chooseComposerAgent(_ agent: RuntimeInstance, for input: ComposerContext) {
        guard input.canChangeProject else {
            input.selectNextTurnAgent(agent.id)
            return
        }
        guard let selection = input.draftProject else {
            if let previous = input.nextTurnAgentID, previous != agent.id,
               !input.store.device.sharesComposerEnvironment(previous, agent.id) {
                input.store.setUnsentProjectSelection(nil, cwd: nil, native: nil)
            }
            input.selectNextTurnAgent(agent.id)
            return
        }
        let retainsDirectory = input.store.unsentConversation?.explicitWorkingDirectory == true
            && input.nextTurnAgentID.map { input.store.device.sharesComposerEnvironment($0, agent.id) } == true
        if !retainsDirectory {
            let workspace = composerProject(for: input)?.workspace(on: input.store.device, agent: agent)
            input.store.setUnsentProjectSelection(selection, cwd: workspace?.cwd, native: workspace?.native)
        }
        input.selectNextTurnAgent(agent.id)
    }

    func chooseComposerDevice(_ device: DeviceStore, for input: ComposerContext) {
        guard input.canChangeProject, input.store.device !== device else { return }
        guard input.draftProject == nil, let agent = device.enabledRuntimeInstances.first else { return }
        changeComposerDevice(to: device, agent: agent.id, for: input, project: nil, workspace: nil)
    }
}

extension DeviceStore {
    func projectChoice(_ key: String, for runtimeID: String) -> WorkingDirectoryProject? {
        directory.workingDirectoryProjects[runtimeID]?.first { $0.project == key }
    }

    private func composerConnectionID(for agentID: String) -> EnvironmentConnectionID? {
        executionCatalog?.connectionID(for: AgentID(agentID))
    }

    // A peer's own filesystem is remote to this Mac, but local to the peer's agents.
    func runsOnDevice(_ agentID: String) -> Bool {
        if let id = composerConnectionID(for: agentID) {
            return executionEnvironments.first { $0.id == id.rawValue }?.kind == .local
        }
        return location(ofAgent: agentID) == .local
    }

    func sharesComposerEnvironment(_ first: String, _ second: String) -> Bool {
        if first == second { return true }
        if let environment = composerConnectionID(for: first) {
            return environment == composerConnectionID(for: second)
        }
        return composerConnectionID(for: second) == nil && location(ofAgent: first) == .local && location(ofAgent: second) == .local
    }

    func composerEnvironmentName(for agentID: String?) -> String {
        if runtimeInstances.first(where: { $0.id == agentID })?.typeId == .cohub { return L10n.text("Cohub 云端") }
        if let harness = agentSummaries.first(where: { $0.id == agentID }) {
            switch harness.runtimeBinding {
            case .legacyUnresolved: return L10n.text("需要选择运行环境")
            case .bound(let id, _): return executionEnvironments.first { $0.id == id }?.localizedName ?? L10n.text("运行环境不可用")
            }
        }
        return location(ofAgent: agentID).host ?? L10n.text("本地环境")
    }
}

@MainActor struct ComposerProjectTarget {
    let device: AggregatedListModel.Device
    let agent: RuntimeInstance
    let workspace: ComposerProject.Workspace
    private var directory: String? { workspace.native?.directories.first ?? workspace.cwd }

    var environmentName: String { device.store.composerEnvironmentName(for: agent.id) }

    var folderName: String? { directory ?? workspace.native?.name }

    var isOffline: Bool {
        guard let peer = device.peerID, let hub = DeviceHub.shared else { return false }
        return hub.controller(peer)?.phase != .connected
    }

    func title(among targets: [Self]) -> String {
        let duplicate = targets.contains { $0.device.id != device.id && $0.environmentName == environmentName }
        let title = duplicate || isOffline ? L10n.text("{0}（{1}）", environmentName, device.name) : environmentName
        return isOffline ? title + L10n.text("（暂时连不上）") : title
    }

    func sharesLocation(with other: Self) -> Bool {
        guard device.store === other.device.store, device.store.sharesComposerEnvironment(agent.id, other.agent.id) else { return false }
        if agent.typeId == .cohub || other.agent.typeId == .cohub {
            return agent.typeId == other.agent.typeId && workspace.native?.key == other.workspace.native?.key
        }
        // Native projects can include extra roots. Only the initial working directory locates this turn.
        return directory == other.directory
    }
}

extension ConversationWindowModel {
    func composerProjectTargets(for project: ComposerProject, input: ComposerContext) -> [ComposerProjectTarget] {
        let previous = lastComposerTarget(for: project.id)
        var targets: [ComposerProjectTarget] = []
        for device in aggregated.devices {
            var choices = device.store.enabledRuntimeInstances.compactMap { agent -> ComposerProjectTarget? in
                guard let workspace = project.workspace(on: device.store, agent: agent) else { return nil }
                return ComposerProjectTarget(device: device, agent: agent, workspace: workspace)
            }
            // Pick the agent used to open each location without adding a location per agent.
            let preferred = choices.firstIndex { device.store === input.store.device && $0.agent.id == input.nextTurnAgentID }
                ?? choices.firstIndex { previous?.matches(device: device.store, agentID: $0.agent.id) == true }
                ?? choices.firstIndex { $0.agent.id == device.store.selectedAgentID }
            if let preferred { choices.insert(choices.remove(at: preferred), at: 0) }
            for target in choices {
                if !targets.contains(where: { target.sharesLocation(with: $0) }) { targets.append(target) }
            }
        }
        return targets
    }

    func chooseComposerLocation(_ location: ComposerProjectTarget, projectID: ComposerProjectID, for input: ComposerContext) {
        guard input.canChangeProject, input.draftProject?.id == projectID, let project = composerProject(for: input),
              let target = composerProjectTargets(for: project, input: input).first(where: { !$0.isOffline && $0.sharesLocation(with: location) }) else { return }
        applyComposerTarget(target, project: project, for: input)
    }

    private func applyComposerTarget(_ target: ComposerProjectTarget, project: ComposerProject, for input: ComposerContext) {
        if target.device.store === input.store.device {
            input.store.setUnsentProjectSelection(project.selection, cwd: target.workspace.cwd, native: target.workspace.native)
            input.selectNextTurnAgent(target.agent.id)
        } else {
            changeComposerDevice(to: target.device.store, agent: target.agent.id, for: input,
                                 project: project.selection, workspace: target.workspace)
        }
    }
}
