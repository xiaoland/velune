import Combine
import Foundation
import AppKit
import VeluneBindings

extension ConversationStore {
    func changeSideChatChoice(_ change: TurnChoiceChange) {
        guard isSideChat, var nextTurn else { return }
        nextTurn.choice = temporaryChoices.choice(for: nextTurn.runtimeId)
        guard let update = VeluneBindings.changeNextTurn(next: nextTurn, runtimeChoices: device.runtimeChoiceForEditing(nextTurn.runtimeId), change: change) else { return }
        if let choices = update.runtimeChoices { device.setRuntimeComposerChoices(choices) }
        temporaryChoices.choices[nextTurn.runtimeId] = update.choice
        refreshNextTurn()
    }
    func selectSideChatRuntime(_ id: String) {
        guard isSideChat, !isShuttingDown, device.enabledRuntimeInstances.contains(where: { $0.id == id }), device.supportsSideChat(agentID: id) else { return }
        temporaryChoices.runtimeID = id
        if nextTurnAgentID == id { refreshNextTurn() } else { switchTargetAgent(to: id) }
    }
    func reloadModelCatalog(runtimeID explicitRuntimeID: String? = nil) {
        guard loadedParentConversationID == nil else { return }
        guard let runtimeID = explicitRuntimeID ?? nextTurnAgentID else { return }
        loadModelCatalog(runtimeID: runtimeID, force: true, manual: true)
    }
    func modelCatalogTarget(for runtimeID: String) -> ConversationModelCatalogs.Target? {
        guard let snapshot else { return nil }
        let kind = device.runtimeInstances.first(where: { $0.id == runtimeID })?.typeId
        if kind == .claudeCode {
            return claudeModelCatalogTarget.flatMap { $0.runtimeID == runtimeID ? $0.target : nil }
        }
        if isUnsentConversation {
            let project = snapshot.conversation.creationProject
            return ConversationModelCatalogs.Target(project: project?.runtimeID == runtimeID ? project?.key : nil)
        }
        return ConversationModelCatalogs.Target(conversationID: snapshot.contextRuntimeID == runtimeID ? snapshot.conversation.id : nil)
    }
    func catalogOwner(for runtimeID: String) -> ConversationModelCatalogs {
        device.runtimeInstances.first(where: { $0.id == runtimeID })?.typeId == .cohub ? device.cohubModelCatalogs : modelCatalogs
    }
    func modelCatalog(for runtimeID: String) -> RuntimeModelCatalog? {
        let target = modelCatalogTarget(for: runtimeID)
        return catalogOwner(for: runtimeID).catalog(for: runtimeID, target: target)
    }
    func effortPreparationIssue(for next: NextTurn?) -> String? {
        next?.chosenEffortUnavailable == true ? L10n.text("所选推理强度不可用，请重新选择。") : nil
    }
    var manualModelReloadPhase: ReloadFeedback.Phase {
        guard let runtimeID = nextTurnAgentID else { return .idle }
        return catalogOwner(for: runtimeID).manualPhase(for: runtimeID, target: modelCatalogTarget(for: runtimeID))
    }

    func loadModelCatalog(runtimeID explicitRuntimeID: String? = nil, force: Bool = false, manual: Bool = false) {
        guard !isOpeningConversation, snapshot != nil, let runtimeID = explicitRuntimeID ?? nextTurnAgentID,
              device.enabledRuntimeInstances.contains(where: { $0.id == runtimeID }), force || modelCatalog(for: runtimeID) == nil else { refreshNextTurn(); return }
        let target = modelCatalogTarget(for: runtimeID)
        let catalogs = catalogOwner(for: runtimeID)
        if isPreview {
            let managed = device.gateway.providers.flatMap { provider in provider.models.map { RuntimeModel(selection: .managed(modelRecordKey: $0.recordKey), name: L10n.text("{0}（{1}）", $0.displayName, provider.name), reasoningEfforts: $0.reasoningLevels ?? [], providerModelId: $0.providerModelId) } }
            let sample = RuntimeModel(selection: .native(providerId: "sample", modelId: "sample-native"), name: L10n.text("代理示例模型"),
                                      reasoningEfforts: ["low", "medium", "high"], isDefault: true)
            catalogs.acceptPreview([sample] + managed, runtimeID: runtimeID, target: target)
            refreshNextTurn(); return
        }
        guard let readCatalog = modelCatalogRead else { refreshNextTurn(); return }
        observeRuntimeModels()
        catalogs.load(runtimeID: runtimeID, target: target, manual: manual, read: readCatalog, enqueue: performOnQueue) { [weak self] in
            self?.refreshNextTurn()
        }
    }
    private var modelCatalogRead: ConversationModelCatalogs.Read? {
        guard let transport, !isShuttingDown else { return nil }
        let read: ConversationModelCatalogs.Read = { runtimeID, target, mode in
            try transport.runtimeModelSnapshot(runtimeID: runtimeID, conversationID: target?.conversationID, project: target?.project, modelID: target?.modelID, mode: mode)
        }
#if VELUNE_DEV_CHECKS
        return readModelCatalogForCheck ?? read
#else
        return read
#endif
    }
    /// One subscription per tab refreshes the input basis and any model list
    /// still waiting for a background observation.
    private func observeRuntimeModels() {
        guard runtimeModelObservation == nil, !isPreview else { return }
        let changes = device.dataChanges([.runtimeModels])
        runtimeModelObservation = Task { @MainActor [weak self] in
            for await _ in changes {
                guard let self, !Task.isCancelled, let read = self.modelCatalogRead else { return }
                self.requestComposerTarget(.refresh)
                for catalogs in [self.modelCatalogs, self.device.cohubModelCatalogs] {
                    catalogs.hostAnnounced(read: read, enqueue: self.performOnQueue) { [weak self] in
                        self?.refreshNextTurn()
                    }
                }
            }
        }
    }
    var composerTargetRequest: ComposerTargetRequest? {
        guard !isSideChat, !composerTargetClosed, !isShuttingDown, !historyReadPending,
              let snapshot,
              selectedConversationID == nil || selectedConversationID == snapshot.conversation.id else { return nil }
        let unsent = isDraft || Self.isDraftConversation(snapshot.conversation.id)
        return ComposerTargetRequest(runtimeId: unsent ? snapshot.contextRuntimeID : snapshot.conversation.runtimeID,
                                     conversationId: snapshot.conversation.id)
    }
    private var composerTargetID: String? { selectedConversationID ?? loadedConversationID }
    var composerTargetChoices: ComposerTargetChoices? {
        guard !isSideChat else { return nil }
        return composerTargetID.flatMap { device.composerInputs.targetChoices(for: $0) }
    }
    var composerNavigationChoices: ComposerTargetChoices? {
        guard let next = nextTurn, let owner = device.composerInputs.ownerID else { return composerTargetChoices }
        var choices = composerTargetChoices ?? ComposerTargetChoices(runtimeId: nil, runtimeOwnerId: nil, choices: [], choiceEdited: false)
        choices.runtimeId = next.runtimeId; choices.runtimeOwnerId = owner; choices.choiceEdited = true
        choices.choices.removeAll { $0.ownerId == owner && $0.runtimeId == next.runtimeId }
        var captured = submissionChoice(for: next.runtimeId)
        captured.model = next.model
        choices.choices.append(.init(ownerId: owner, runtimeId: next.runtimeId, choice: captured))
        return choices
    }
    var composerTargetIssue: String? {
        guard !isSideChat else { return nil }
        guard let request = composerTargetRequest else { return openingTargetIssue }
        if targetPreparation.requestID != nil { return L10n.text("正在刷新目标执行配置") }
        if let failure = composerTargetFailure { return failure }
        guard targetPreparation.prepared?.request == request, nextTurn != nil else { return L10n.text("正在准备目标执行配置") }
        return nil
    }
    func composerInputStateChanged() {
        if let pending = pendingComposerRuntime {
            if pending.target != composerTargetRequest { pendingComposerRuntime = nil }
            else if device.composerInputs.ownerID != nil {
                pendingComposerRuntime = nil
                selectComposerRuntime(pending.runtimeID)
            }
        }
        refreshNextTurn()
    }
    var explicitComposerAgentID: String? {
        if let pendingComposerRuntime, pendingComposerRuntime.target == composerTargetRequest { return pendingComposerRuntime.runtimeID }
        return composerTargetChoices?.runtimeId
    }
    func selectComposerRuntime(_ id: String) {
        guard loadedParentConversationID == nil, !isSideChat, let request = composerTargetRequest,
              device.enabledRuntimeInstances.contains(where: { $0.id == id }) else { return }
        guard let owner = device.composerInputs.ownerID, let targetID = composerTargetID else {
            pendingComposerRuntime = (request, id)
            device.composerInputs.poll(force: true)
            return
        }
        var choices = normalizeComposerTargetChoices(choices: composerTargetChoices ?? ComposerTargetChoices(runtimeId: nil, runtimeOwnerId: nil, choices: [], choiceEdited: false))
        choices.runtimeId = id; choices.runtimeOwnerId = owner; choices.choiceEdited = true
        device.composerInputs.saveTarget(targetID, choices: choices, userEdit: true)
        refreshNextTurn()
    }
    func changeComposerChoice(_ change: TurnChoiceChange) {
        guard loadedParentConversationID == nil else { return }
        if isSideChat { changeSideChatChoice(change); return }
        guard let nextTurn, let targetID = composerTargetID, let owner = device.composerInputs.ownerID,
              composerTargetRequest != nil else { return }
        var raw = composerTargetChoices
            ?? ComposerTargetChoices(runtimeId: nil, runtimeOwnerId: nil, choices: [], choiceEdited: false)
        guard raw.runtimeOwnerId == nil || raw.runtimeOwnerId == owner else { return }
        if isUnsentConversation {
            guard var execution = composerEffectiveExecution(next: nextTurn),
                  let changed = editComposerExecution(next: nextTurn, change: change) else { return }
            execution.lastChosen = changed
            pinExecutionEdit(execution)
            raw.choiceEdited = true
            raw.choices.removeAll { $0.ownerId == owner && $0.runtimeId == nextTurn.runtimeId }
            raw.choices.append(.init(ownerId: owner, runtimeId: nextTurn.runtimeId, choice: changed))
        } else {
            guard let update = changeComposerTarget(next: nextTurn, targetChoices: raw, ownerId: owner,
                                                   runtimeChoices: device.runtimeChoiceForEditing(nextTurn.runtimeId), change: change) else { return }
            raw = update.choices
            if let defaults = update.runtimeChoices { device.setRuntimeComposerChoices(defaults) }
        }
        device.composerInputs.saveTarget(targetID, choices: raw, userEdit: true)
        refreshNextTurn()
    }
    func captureComposerTarget(_ inputID: UUID) {
        guard isUnsentConversation else { return }
        let raw = normalizeComposerTargetChoices(choices: deliveryChoices ?? composerTargetChoices ?? ComposerTargetChoices(runtimeId: nil, runtimeOwnerId: nil, choices: [], choiceEdited: false))
        device.composerInputs.captureTarget(inputID, choices: raw)
    }
    func refreshNextTurn() {
        if isSideChat { refreshSideChatNextTurn(); return }
        if let value = snapshot, value.conversation.parentConversationID != nil {
            let runtimeID = value.contextRuntimeID
            let typeID = device.runtimeInstances.first { $0.id == runtimeID }?.typeId
            let settings = value.transcriptTurns.compactMap(\.settings)
            let observed = resolveNextTurn(input: NextTurnInput(runtimeId: runtimeID,
                runtimeType: device.runtimeTypes.first { $0.id == typeID }, providers: device.gateway.providers,
                catalog: nil, turnSettings: settings, conversationRuntimeId: runtimeID,
                modelRecordKey: value.modelRecordKey, kept: nil, runtimeChoices: nil,
                newConversation: .chosen(choice: TurnChoice()), routes: device.gateway.routes))
            publishNextTurn(observed)
            switchTargetAgent(to: runtimeID)
            return
        }
        guard let request = composerTargetRequest else {
            publishNextTurn(nil)
            return
        }
        let choices = composerTargetChoices
        guard let prepared = targetPreparation.preparedTarget(for: request, choices: choices) else {
            publishNextTurn(nil)
            requestComposerTarget()
            return
        }
        let inherited = windowExecutionChoice.flatMap { value in
            value.choice.map { ComposerRuntimeChoice(ownerId: prepared.ownerId, runtimeId: value.runtimeID, choice: $0) }
        }
        let runtimeID = prepared.basis.runtimeId
        let application = device.applicationExecutionChoice(runtimeID)
        let previousTarget = modelCatalogTarget(for: runtimeID)
        func currentPlan() -> ComposerPlan? {
            composerPlan(prepared: prepared, choices: choices,
                         catalog: modelCatalog(for: runtimeID)?.planningObservation,
                         window: inherited, application: application)
        }
        guard var plan = currentPlan() else {
            publishNextTurn(nil)
            requestComposerTarget()
            return
        }
        if device.runtimeInstances.first(where: { $0.id == runtimeID })?.typeId == .claudeCode {
            claudeModelCatalogTarget = plan.claudeCatalogModel.map { (runtimeID, .init(modelID: $0)) }
            if modelCatalogTarget(for: runtimeID) != previousTarget, let updated = currentPlan() {
                plan = updated
            }
        }
        let resolved = plan.next
        publishNextTurn(resolved, choices: plan.choices)
        switchTargetAgent(to: resolved.runtimeId)
        resolveExecutionEdit(resolved)
        if modelCatalog(for: resolved.runtimeId) == nil, device.enabledRuntimeInstances.contains(where: { $0.id == resolved.runtimeId }) {
            loadModelCatalog(runtimeID: resolved.runtimeId)
        }
    }
    private func composerPlan(prepared: PreparedComposerTarget, choices: ComposerTargetChoices?, catalog: VeluneBindings.RuntimeModelCatalog?,
                              window: ComposerRuntimeChoice?, application: RuntimeComposerChoices?) -> ComposerPlan? {
        if let telemetry = try? device.transport?.telemetryCoordinator() {
            return telemetry.binding.prepareWindowComposerPlan(prepared: prepared, choices: choices, catalog: catalog, window: window,
                                                               application: application, reusePreference: false)
        }
        return prepareWindowComposerPlan(prepared: prepared, choices: choices, catalog: catalog, window: window,
                                         application: application, reusePreference: false)
    }
    func requestComposerTarget(_ intent: ComposerTargetPreparation.Intent = .prepare) {
        if loadedParentConversationID != nil { refreshNextTurn(); return }
        guard !isSideChat, let request = composerTargetRequest else { return }
        if isPreview { preparePreviewComposerTarget(request); return }
        let client = device.composerInputs
        guard client.state != nil, client.ownerID != nil else { client.poll(); return }
        guard let transport, let targetID = composerTargetID else { return }
        observeRuntimeModels()
        let input = ComposerTargetPreparation.Input(request, choices: client.targetChoices(for: targetID))
        guard case let .started(requestID) = targetPreparation.request(input, intent: intent) else { return }
        let currentGeneration = generation
        let configurationRevision = device.configurationRevision
        let defaultsRevision = device.composerChoicesRevision
        let overlay = client.pendingTarget(for: targetID)?.choices
        objectWillChange.send()
        performOnQueue { [weak self] in
            let result = Result { try transport.prepareComposerTarget(request, overlayChoices: overlay) }
            DispatchQueue.main.async {
                guard let self else { return }
                let completion = self.targetPreparation.finish(requestID)
                guard completion != .stale else { return }
                guard self.generation == currentGeneration, self.composerTargetRequest == request,
                      self.device.configurationRevision == configurationRevision,
                      self.device.composerChoicesRevision == defaultsRevision,
                      input == ComposerTargetPreparation.Input(request, choices: client.targetChoices(for: targetID)) else {
                    self.requestComposerTarget(.refresh)
                    return
                }
                switch result {
                case .success(let prepared):
                    guard prepared.request == request, prepared.ownerId == client.ownerID,
                          prepared.context == client.context(targetID) else {
                        self.targetPreparation.fail(L10n.text("执行端身份已变化，请重新连接设备"))
                        self.objectWillChange.send()
                        return
                    }
                    self.targetPreparation.accept(prepared)
                    client.observePreparedTarget(prepared)
                    self.refreshNextTurn()
                case .failure(let error):
                    let problem = AppProblem.failure(error, source: L10n.text("准备输入目标"))
                    if self.applyComposerTargetFailure(problem) {
                        self.device.recordProblem(error, source: L10n.text("准备输入目标"), presentWindow: false)
                    }
                }
                self.objectWillChange.send()
                if completion == .refreshAgain, self.targetPreparation.requestID == nil { self.requestComposerTarget(.refresh) }
            }
        }
    }
    @discardableResult
    func applyComposerTargetFailure(_ problem: AppProblem, permissionOnly: Bool = false) -> Bool {
        let permissionUnavailable = problem.code == "cohub_runtime_offline" || problem.code?.hasPrefix("cohub_capabilities_") == true
        guard !permissionOnly || permissionUnavailable else { return false }
        if permissionUnavailable { publishNextTurn(nil) }
        return targetPreparation.fail(problem.localizedDetail, clearPrepared: permissionUnavailable)
    }
    func preparePreviewComposerTarget(_ request: ComposerTargetRequest) {
        guard let owner = device.composerInputs.ownerID, let targetID = composerTargetID,
              let context = device.composerInputs.context(targetID), let snapshot else { return }
        let raw = normalizeComposerTargetChoices(choices: composerTargetChoices ?? ComposerTargetChoices(runtimeId: nil, runtimeOwnerId: nil, choices: [], choiceEdited: false))
        guard raw.runtimeOwnerId == nil || raw.runtimeOwnerId == owner else {
            targetPreparation.rejectPreview(L10n.text("所选代理位于另一设备，输入已保留"))
            publishNextTurn(nil)
            return
        }
        let runtimeID = raw.runtimeId ?? snapshot.contextRuntimeID
        guard device.enabledRuntimeInstances.contains(where: { $0.id == runtimeID }) else {
            targetPreparation.rejectPreview(L10n.text("所选代理在此设备不可用"))
            publishNextTurn(nil)
            return
        }
        guard let policy = try? device.newConversationChoice(for: runtimeID) else { publishNextTurn(nil); return }
        let typeID = device.runtimeInstances.first { $0.id == runtimeID }?.typeId
        let basis = NextTurnInput(runtimeId: runtimeID, runtimeType: device.runtimeTypes.first { $0.id == typeID },
                                 providers: device.gateway.providers, catalog: nil,
                                 turnSettings: request.conversationId == nil ? [] : snapshot.transcriptTurns.compactMap(\.settings),
                                 conversationRuntimeId: isUnsentConversation ? nil : snapshot.conversation.runtimeID, modelRecordKey: snapshot.modelRecordKey,
                                 kept: nil, runtimeChoices: device.runtimeComposerChoices[runtimeID], newConversation: policy, routes: device.gateway.routes,
            agentPermission: device.defaultPermission(for: runtimeID))
        let target = device.composerInputs.targetRecord(for: targetID)
            ?? ComposerTarget(context: context, revision: 1, choices: ComposerTargetChoices(runtimeId: nil, runtimeOwnerId: nil, choices: [], choiceEdited: false))
        let prepared = PreparedComposerTarget(request: request, ownerId: owner, context: context, target: target,
                                              defaultRuntimeId: snapshot.contextRuntimeID, basis: basis)
        targetPreparation.acceptPreview(prepared)
        device.composerInputs.observePreparedTarget(prepared)
        refreshNextTurn()
    }
    func refreshSideChatNextTurn() {
        guard let runtimeID = nextTurnAgentID else { publishNextTurn(nil); return }
        guard let newConversation = try? device.newConversationChoice(for: runtimeID) else { publishNextTurn(nil); return }
        let typeID = device.runtimeInstances.first { $0.id == runtimeID }?.typeId
        let resolved = resolveObservedNextTurn(input: NextTurnInput(
            runtimeId: runtimeID, runtimeType: device.runtimeTypes.first { $0.id == typeID }, providers: device.gateway.providers,
            catalog: nil, turnSettings: snapshot?.transcriptTurns.compactMap(\.settings) ?? [],
            conversationRuntimeId: snapshot?.conversation.runtimeID, modelRecordKey: snapshot?.modelRecordKey,
            kept: temporaryChoices.choices[runtimeID], runtimeChoices: device.runtimeComposerChoices[runtimeID], newConversation: newConversation, routes: device.gateway.routes,
            agentPermission: device.defaultPermission(for: runtimeID)), observation: modelCatalog(for: runtimeID)?.planningObservation)
        publishNextTurn(resolved)
    }
    func resolve(kept: ConversationChoices, editingMessageID: String? = nil) -> NextTurn? {
        guard let runtimeID = kept.runtimeID ?? nextTurnAgentID,
              let policy = try? device.newConversationChoice(for: runtimeID) else { return nil }
        let typeID = device.runtimeInstances.first { $0.id == runtimeID }?.typeId
        let settings = isDraft ? [] : snapshot?.transcriptTurns.compactMap(\.settings) ?? []
        let id = editingMessageID.map { snapshot?.confirmedMessageID($0) ?? $0 }
        let original = snapshot?.transcriptTurns.first { $0.userMessageId == id }?.settings
        let input = NextTurnInput(
            runtimeId: runtimeID, runtimeType: device.runtimeTypes.first { $0.id == typeID }, providers: device.gateway.providers,
            catalog: nil, turnSettings: settings,
            conversationRuntimeId: snapshot?.conversation.runtimeID,
            modelRecordKey: snapshot?.modelRecordKey,
            kept: kept.choices[runtimeID], runtimeChoices: device.runtimeComposerChoices[runtimeID], newConversation: policy, routes: device.gateway.routes,
            agentPermission: device.defaultPermission(for: runtimeID))
        let observation = modelCatalog(for: runtimeID)?.planningObservation
        return editingMessageID == nil ? resolveObservedNextTurn(input: input, observation: observation) : resolveObservedHistoryTurn(input: input, original: original, observation: observation)
    }
    var keptComposerChoices: ConversationChoices {
        if isSideChat { return temporaryChoices }
        guard let raw = composerTargetChoices, let owner = device.composerInputs.ownerID else { return ConversationChoices() }
        return ConversationChoices(runtimeID: raw.runtimeId, choices: Dictionary(uniqueKeysWithValues: raw.choices.filter { $0.ownerId == owner }.map { ($0.runtimeId, $0.choice) }))
    }

    func submissionChoice(for runtimeID: String) -> TurnChoice {
        if nextTurn?.runtimeId == runtimeID, let deliveryChoices, let owner = device.composerInputs.ownerID {
            return deliveryChoices.choices.first { $0.runtimeId == runtimeID && $0.ownerId == owner }?.choice
                ?? TurnChoice(model: nil, effort: nil, permissionMode: nil)
        }
        return keptComposerChoices.choice(for: runtimeID)
    }

    func composedTurn(text: String, attachments: [String], runtimeID: String, choice: TurnChoice? = nil) -> ComposedTurn {
        let submitted = choice ?? submissionChoice(for: runtimeID)
        return ComposedTurn(text: text, effort: submitted.effort, permissionMode: submitted.permissionMode, attachments: attachments)
    }

    var sideChatTarget: SideChatTarget? { sideChatTarget(next: nextTurn) }
    func sideChatTarget(next: NextTurn?) -> SideChatTarget? {
        guard !isSideChat, !isPreview, !isDraft, let nextTurn = next, nextTurn.canStart, let snapshot, snapshot.conversation.parentConversationID == nil,
              snapshot.messages.contains(where: { $0.role == .user }),
              nextTurn.runtimeId == snapshot.contextRuntimeID, device.supportsSideChat(agentID: snapshot.contextRuntimeID) else { return nil }
        return SideChatTarget(source: device.address(of: snapshot.conversation.id),
                              title: selectedConversationTitle ?? L10n.text("会话"), opening: .create(nextTurn), choice: submissionChoice(for: nextTurn.runtimeId))
    }
}
