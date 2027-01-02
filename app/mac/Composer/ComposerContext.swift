import Foundation
import VeluneBindings

struct ComposerRetainedAttachment: Identifiable {
    let id: UInt32
    let name: String
}

struct ComposerEditingTarget {
    let nextTurn: NextTurn?
    let issue: String?
    let enabled: Bool
    let submitTitle: String
    let chooseRuntime: (String) -> Void
    let chooseModel: (ModelSelection?) -> Void
    let chooseEffort: (String?) -> Void
    let choosePermissionMode: (String?) -> Void
    var presentedNotice: String? = nil
    var editable = true
    var cancel: (() -> Void)? = nil
    var canCancel = true
    var retryAttachment: ((URL) -> Void)? = nil
    var recordedModelName: String? = nil
    var allowsExecutionChanges = true
    var allowsUnavailableModel = false
    var retainedAttachments: [ComposerRetainedAttachment] = []
    var removeRetainedAttachment: ((UInt32) -> Void)? = nil
}

@MainActor struct ComposerContext {
    let tab: ConversationTab
    let model: ComposerModel
    let editingTarget: ComposerEditingTarget?
    var store: ConversationStore { tab.store }
    let nextTurn: NextTurn?
    private var targetID: String? { store.selectedConversationID ?? store.loadedConversationID }
    var draftAlternatives: [ComposerDraftEntry] {
        let inputs = store.device.composerInputs
        guard let state = inputs.state, let context = inputs.context(targetID ?? ConversationStore.legacyNewConversationID) else { return [] }
        return composerDraftsForContext(drafts: state.drafts, context: context, activeInputId: model.id.uuidString.lowercased())
    }
    private var targetChoices: ComposerTargetChoices? { store.composerTargetChoices }
    private var targetReady: Bool { store.loadedConversationID != nil && (store.selectedConversationID == nil || store.selectedConversationID == store.loadedConversationID) && !store.historyReadPending }
    init(tab: ConversationTab, model: ComposerModel, editingTarget: ComposerEditingTarget? = nil) {
        self.tab = tab; self.model = model; self.editingTarget = editingTarget
        if let editingTarget { nextTurn = editingTarget.nextTurn }
        else { nextTurn = tab.store.nextTurn }
    }
    var nextTurnAgentID: String? { nextTurn?.runtimeId }
    var nextTurnModel: ModelSelection? { nextTurn?.model }
    var chosenModel: ModelSelection? { nextTurn?.choice.model }
    var usesOwnerSettings: Bool { editingTarget == nil && store.followUp.externalController?.usesOwnerSettings == true }
    var chosenModelUnavailable: Bool { !usesOwnerSettings && nextTurn?.chosenModelUnavailable == true }
    enum AttachmentCheck { case cached, verify }

    var inputIssue: String? { inputIssue(attachments: .verify) }
    func inputIssue(attachments check: AttachmentCheck) -> String? {
        if let editingTarget { return editingTarget.issue ?? attachmentIssue(check) }
        if store.loadedParentConversationID != nil { return nil }
        if usesOwnerSettings { return attachmentIssue(check) }
        if let issue = executionTargetIssue { return issue }
        if let issue = store.effortPreparationIssue(for: nextTurn) { return issue }
        if !store.isSideChat, let issue = store.device.composerInputs.issue(for: model.id, in: targetID, allowOffline: store.deferredPeer != nil) { return issue }
        return attachmentIssue(check)
    }
    private var executionTargetIssue: String? {
        if !targetReady { return store.openingTargetIssue }
        if nextTurn?.chosenPermissionUnavailable == true { return L10n.text("所选权限模式不可用，请重新选择") }
        if let environment = store.device.disabledEnvironment(for: nextTurnAgentID) {
            return L10n.text("运行环境「{value}」已停用，不能用于新轮次", environment.localizedName)
        }
        if let source = targetChoices?.runtimeOwnerId, source != store.device.composerInputs.ownerID { return L10n.text("所选代理位于另一设备，输入已保留") }
        if let runtime = targetChoices?.runtimeId, !store.device.enabledRuntimeInstances.contains(where: { $0.id == runtime }) {
            return store.composerTargetIssue ?? L10n.text("所选代理在此设备不可用")
        }
        if let project = selectedWorkingProject, project.runtimeID != nextTurnAgentID { return L10n.text("所选项目属于另一代理，请选择该项目的代理") }
        if let project = selectedWorkingProject, store.device.projectChoice(project.key, for: project.runtimeID)?.canSelectProject != true { return L10n.text("所选项目已不可用，请刷新或重新选择工作区") }
        if let selected = store.unsentConversation?.selectedProject,
           store.unsentConversation?.explicitWorkingDirectory != true,
           store.unsentConversation?.temporaryWorkingDirectory != true {
            if selectedWorkingProject == nil, store.loadedConversationWorkingDirectory == nil {
                return L10n.text("请在执行设置中选择执行位置，或打开「管理项目」配置目录")
            }
            if let window = ConversationWindowModel.owning(tab: tab.id), let agent = store.device.enabledRuntimeInstances.first(where: { $0.id == nextTurnAgentID }) {
                let project = window.composerProject(for: self)
                let target = project?.workspace(on: store.device, agent: agent)
                if target == nil || (target?.native == nil && target?.cwd != store.loadedConversationWorkingDirectory) {
                    return L10n.text("「{value}」的项目目录已变更，请重新选择项目或打开「管理项目」", project?.selection.name ?? selected.name)
                }
            }
        }
        if let issue = store.composerTargetIssue { return issue }
        if !store.isSideChat, let key = targetID,
           let issue = store.device.composerInputs.targetIssue(for: key, allowOffline: store.deferredPeer != nil) { return issue }
        return nil
    }
    var attachmentDeliveryIssue: String? {
        model.localAttachmentDeliveryIssue ?? store.device.composerInputs.attachmentDeliveryIssue(for: model.id, urls: model.attachments)
    }
    func attachmentIssue(_ check: AttachmentCheck) -> String? {
        if let issue = attachmentDeliveryIssue { return issue }
        if check == .cached || model.attachmentCheckPending { return model.menuAttachmentIssue }
        return model.attachments.contains(where: { !FileManager.default.isReadableFile(atPath: $0.path) }) ? L10n.text("附件不可用，点击附件重试或移除") : nil
    }
    var inputEditable: Bool { editingTarget.map { $0.editable && !store.isShuttingDown } ?? store.draftEditable }
    var allowsAttachments: Bool { !store.isSideChat && inputEditable }
    var sessionOptions: [AcpConfigOption] { editingTarget == nil ? store.editableSessionOptions : [] }
    func bindInput() { model.attach(store, policy: editingTarget == nil ? .draft : .messageEdit) }
    var retainedQueueModelName: String? {
        editingTarget?.allowsUnavailableModel == true ? editingTarget?.recordedModelName : nil
    }
    var selectedModelName: String? { modelDisplay.name }
    var modelDisplay: (name: String?, usesDefault: Bool) {
        guard let nextTurn else { return (nil, false) }
        if store.loadedParentConversationID != nil { return (store.recordedChildModelName ?? L10n.text("模型未记录"), false) }
        if nextTurn.chosenModelUnavailable && retainedQueueModelName == nil {
            let name = nextTurn.modelName ?? L10n.text("所选模型")
            switch nextTurn.modelUnavailableReason {
            case .providerDisabled, .routeDisabled:
                return (L10n.text("{value}（已停用）", name), false)
            case .noAvailableMembers:
                return (L10n.text("{value}（无可用成员）", name), false)
            case .missing, nil:
                return (L10n.text("所选模型不可用"), false)
            }
        }
        if let recorded = editingTarget?.recordedModelName { return (recorded, false) }
        return nextTurn.model == nil ? (L10n.text("代理默认"), true) : (nextTurn.modelName, false)
    }

    var disabledModelObject: DisabledManagedObject? {
        store.device.disabledManagedObject(for: nextTurn?.modelUnavailable, reason: nextTurn?.modelUnavailableReason)
    }
    var promptsForUnavailableModel: Bool {
        guard chosenModelUnavailable else { return false }
        return switch nextTurn?.modelUnavailableReason {
        case .providerDisabled, .routeDisabled, .noAvailableMembers: true
        case .missing, nil: false
        }
    }
    var availabilityIssue: String? {
        if usesOwnerSettings { return nil }
        if let environment = store.device.disabledEnvironment(for: nextTurnAgentID) {
            return L10n.text("运行环境「{value}」已停用，不能用于新轮次", environment.localizedName)
        }
        guard promptsForUnavailableModel else { return nil }
        let model = nextTurn?.modelName ?? L10n.text("所选模型")
        switch nextTurn?.modelUnavailableReason {
        case .providerDisabled:
            let provider = disabledModelObject?.title ?? L10n.text("提供商")
            return L10n.text("提供商「{0}」已停用，模型「{1}」不能用于新轮次", provider, model)
        case .routeDisabled:
            let route = disabledModelObject?.title ?? model
            return L10n.text("模型路由「{value}」已停用，不能用于新轮次", route)
        case .noAvailableMembers:
            return L10n.text("模型路由「{value}」没有可用成员", model)
        case .missing, nil:
            return nil
        }
    }
    var nextTurnEffort: String? { nextTurn?.effectiveEffort }
    var displayedEffort: String? { store.loadedParentConversationID == nil ? nextTurnEffort : store.recordedChildEffort }
    var reasoningEffortOptions: [String] { nextTurn?.efforts ?? [] }
    var permissionModeOptions: [PermissionMode] { nextTurn?.permissionModes ?? [] }
    var effectivePermissionMode: PermissionMode? { nextTurn?.permissionMode }
    var modelChoices: [RuntimeModel] { nextTurn?.models ?? [] }
    var modelCatalog: RuntimeModelCatalog? { nextTurnAgentID.flatMap { store.modelCatalog(for: $0) } }
    var executionChoicesEditable: Bool {
        !usesOwnerSettings && !store.isShuttingDown && editingTarget?.editable != false
            && editingTarget?.allowsExecutionChanges != false
            && (editingTarget != nil || store.loadedParentConversationID == nil)
    }
    var canSwitchModel: Bool { nextTurn != nil && executionChoicesEditable }
    var modelAutoCompactionRuntime: RuntimeInstance? {
        guard editingTarget == nil, executionChoicesEditable, targetReady, store.device.hasModelAutoCompactionWriter,
              let runtimeID = nextTurnAgentID else { return nil }
        return store.device.enabledRuntimeInstances.first { $0.id == runtimeID }
    }
    var nativeModelAutoCompactionTargets: (selected: ModelAutoCompactionTarget?, retained: [ModelAutoCompactionTarget]) {
        guard let runtime = modelAutoCompactionRuntime else { return (nil, []) }
        let current = chosenModel ?? nextTurnModel
        let saved = (try? runtimeModelAutoCompactions(runtime: runtime).map(\.model)) ?? []
        if runtime.typeId.usesACPClient {
            let live = store.acpAutoCompactionModel(runtimeID: runtime.id, selectedModel: current)
            return (nil, saved.filter { $0 != live }.compactMap { ModelAutoCompactionTarget.native($0, title: nil, runtime: runtime) })
        }
        let selected: ModelAutoCompactionTarget?
        if let current, !chosenModelUnavailable || saved.contains(where: { identifyRuntimeModel(selection: $0, models: modelChoices) == current }) {
            selected = ModelAutoCompactionTarget.native(current, title: runtimeModelEntry(selection: current, models: modelChoices)?.name, runtime: runtime)
        } else {
            selected = nil
        }
        let listed = Set(modelChoices.map(\.selection))
        let retained = saved.filter { value in
            let identified = identifyRuntimeModel(selection: value, models: modelChoices) ?? value
            return identified != selected?.model && !listed.contains(identified)
        }
            .compactMap { ModelAutoCompactionTarget.native($0, title: nil, runtime: runtime) }
        return (selected, retained)
    }
    var nextTurnSettled: Bool { nextTurn != nil && modelCatalog?.isLoading != true }
    var canCompact: Bool { editingTarget == nil && executionTargetIssue == nil && !chosenModelUnavailable && store.canCompact(next: nextTurn) }
    func chooseAttachments() {
        guard allowsAttachments else { return }
        bindInput()
        model.chooseAttachments()
    }
    var sideChatTarget: SideChatTarget? { store.sideChatTarget(next: nextTurn) }

    func selectNextTurnAgent(_ id: String) {
        guard executionChoicesEditable else { return }
        if let editingTarget { editingTarget.chooseRuntime(id); return }
        if store.isSideChat { store.selectSideChatRuntime(id) }
        else {
            store.noteExecutionEdit(runtimeID: id, waitForPlan: true)
            store.selectComposerRuntime(id)
        }
    }
    func selectModel(_ selection: ModelSelection?) {
        guard executionChoicesEditable else { return }
        let selected = selection ?? nextTurn?.defaultModelOverride
        if let editingTarget { editingTarget.chooseModel(selected) }
        else { store.changeComposerChoice(.model(selection: selected)) }
    }
    func selectEffort(_ effort: String?) {
        guard executionChoicesEditable else { return }
        if let editingTarget { editingTarget.chooseEffort(effort) }
        else { store.changeComposerChoice(.effort(level: effort)) }
    }
    func selectPermissionMode(_ mode: String?) {
        guard executionChoicesEditable else { return }
        if let editingTarget { editingTarget.choosePermissionMode(mode) }
        else { store.changeComposerChoice(.permissionMode(mode: mode)) }
    }
    func takeLastQueued() -> Bool {
        guard editingTarget == nil else { return false }
        bindInput()
        return model.takeLastQueued()
    }
    func reloadModelCatalog() { if let runtime = nextTurnAgentID { store.reloadModelCatalog(runtimeID: runtime) } }
    var showsAccountQuota: Bool { editingTarget == nil && store.loadedParentConversationID == nil }
    var composerQuotaRequest: ComposerQuotaRequest { store.quotaRequest(next: nextTurn) }
    var composerAccountQuotas: [ComposerQuotaEntry] { store.quotaEntries(for: composerQuotaRequest) }
    var composerQuotaError: String? { store.quotaError(for: composerQuotaRequest) }
    func observeComposerQuota(_ request: ComposerQuotaRequest) async { await store.observeComposerQuota(request) }
    var usesCohubSpaces: Bool {
        store.device.runtimeInstances.first(where: { $0.id == nextTurnAgentID })?.typeId == .cohub
    }
    var defaultWorkspaceTitle: String {
        guard usesCohubSpaces else { return L10n.text("无工作区") }
        let runtimeAgent = store.device.runtimeInstances.first { $0.id == nextTurnAgentID }?.isCohubRuntimeAgent == true
        return runtimeAgent ? L10n.text("运行时的 Space") : L10n.text("默认工作区")
    }
    var workingDirectoryProjects: [WorkingDirectoryProject] {
        let projects = nextTurnAgentID.flatMap { store.device.directory.workingDirectoryProjects[$0] } ?? []
        return usesCohubSpaces ? projects.filter(\.canSelectProject) : projects
    }
    var workspaceRuntime: AgentRuntimeSummary? {
        guard canChangeWorkingDirectory, !usesCohubSpaces,
              let id = nextTurnAgentID, let environment = store.device.executionCatalog?.environment(for: AgentID(id)),
              environment.kind != .local, environment.kind != .cohubRuntime else { return nil }
        return environment
    }

    var workspaceProvisionModes: [WorkspaceProvisionMode] {
        guard let runtime = workspaceRuntime else { return [] }
        return store.device.runtimeWorkspaces.catalogs[runtime.id]?.catalog?.capabilities.provisionModes ?? []
    }

    func loadRuntimeWorkspaces(force: Bool = false, manual: Bool = false) {
        guard let runtime = workspaceRuntime else { return }
        store.device.runtimeWorkspaces.list(runtimeId: runtime.id, force: force, manual: manual)
    }

    var draftProject: ComposerProjectSelection? {
        if let selected = store.unsentConversation?.selectedProject { return selected }
        return selectedWorkingProject.map { ComposerProjectSelection(id: .device(peerID: store.device.peerID, key: $0.key), name: $0.name) }
    }
    var canChangeProject: Bool {
        editingTarget == nil && store.isUnsentConversation && !store.isOpeningConversation && !store.isShuttingDown && !store.submissionInProgress
    }
    var selectedWorkingProject: NewConversationProject? { store.loadedConversationProject }
    var canChangeWorkingDirectory: Bool {
        canChangeProject && nextTurnAgentID != nil
    }
    func selectWorkingDirectory(_ path: String?) {
        guard canChangeWorkingDirectory, path == nil || !usesCohubSpaces else { return }
        store.setUnsentWorkingDirectory(path)
        store.noteExecutionEdit()
    }
    func selectWorkingProject(_ project: WorkingDirectoryProject) {
        guard canChangeWorkingDirectory, project.canSelectProject, let runtimeID = nextTurnAgentID else { return }
        store.setUnsentProject(NewConversationProject(key: project.project, name: project.name, runtimeID: runtimeID, directories: project.directories))
        store.noteExecutionEdit()
    }
    func compactContext() { if editingTarget == nil { store.compactContext(next: nextTurn) } }
}

extension ConversationWindowModel {
    func composerContext(for tab: ConversationTab? = nil) -> ComposerContext {
        let target = tab ?? commandTab
        return ComposerContext(tab: target, model: composer(for: target))
    }
    func send() { guard canTargetConversation else { return }; composerContext().send() }
    func resume() { guard canTargetConversation else { return }; composerContext().resume() }
}
