import Combine
import SwiftUI

/// Input history is ordered newest first.
enum InputHistoryDirection: Int { case older = 1, newer = -1 }

struct LegacyComposerEntry: Identifiable {
    var id: String
    var content: ComposerInputContent
    var target: ComposerTargetChoices? = nil
    var title: String { String(content.text.split(whereSeparator: \.isNewline).first?.prefix(40) ?? L10n.text("本机输入").prefix(40)) }
}

@MainActor
final class ConversationComposerSession: ObservableObject {
    let client: RemoteClient
    let peer: String
    var associationRecovery: AssociationRecovery?
    private let target: ConversationTarget
    private(set) weak var conversation: ConversationModel?
    var snapshot: DeliveredSnapshot? { conversation?.snapshot }
    private var busy: Bool { conversation?.busy ?? true }
    private var loading: Bool { conversation?.loading ?? true }

    init(conversation: ConversationModel) {
        self.conversation = conversation
        client = conversation.client
        peer = conversation.peer
        target = conversation.target
        destination = .init(runtime: target.runtime, cwd: target.cwd)
        catalog = ComposerModelCatalog(conversation: conversation)
        catalogObservation = catalog.objectWillChange.sink { [weak self] _ in self?.objectWillChange.send() }
    }

    func changed() {
        guard let conversation else { return }
        conversation.onComposerChange?(conversation)
    }

    // These errors have their own recovery action in the composer. A second
    // conversation-wide failure would survive even after a successful retry.
    func report(_ error: Error, source: String, work: ProblemWork?, key: String? = nil) {
        ProblemStore.shared.record(error, source: source, context: L10n.text("{0}（{1}）", target.title, String(peer.prefix(8))),
                                   origin: .conversation(target), work: work, key: key)
    }

    var quotaSnapshot: ComposerQuotaSnapshot?
    let catalog: ComposerModelCatalog
    var applicationChoice: ((String) -> RuntimeComposerChoices?)?
    var recordExecution: ((ComposerExecutionEvent, DraftDestination, RuntimeComposerChoices) -> Void)?
    var executionConfirmations: ComposerExecutionConfirmations?
    private let executionEdits = ComposerExecutionEdits()
    var executionOrders: (window: ComposerExecutionOrder, application: ComposerExecutionOrder)?
    private var windowChoice: WindowExecutionChoice?
    private var catalogObservation: AnyCancellable?
    @Published private var execution = ComposerExecution()
    private(set) var modelSelectionRevision: UInt64 = 0
    var selection: ModelSelection? { nextTurn.map(\.choice.model) ?? execution.choices[runtimeID]?.model }
    @Published private(set) var destination: DraftDestination
    @Published private(set) var discardingDraft = false
    @Published private(set) var switchingInput = false
    @Published var draftDirectoryEntries: [ComposerDraftEntry] = []
    var retainedInputs: [ComposerDraftEntry] {
        guard let context = composerTargetContext else { return [] }
        return composerDraftsForContext(drafts: draftDirectoryEntries, context: context, activeInputId: inputSync.input?.id)
    }
    var isCodexDraft: Bool {
        !inputSync.pendingContent && draftDirectoryEntries.contains { $0.inputId == inputSync.input?.id && $0.source == .codex }
    }
    @Published var draft = "" {
        didSet {
            guard draft != oldValue else { return }
            if !recallingHistory { historyID = nil }
            composerChanged()
        }
    }
    private var historyID: String?
    private var recallingHistory = false

    func canBrowseHistory(_ direction: InputHistoryDirection) -> Bool {
        !hasAttachments && !continuedByParent && !switchingInput && !discardingDraft &&
            (historyID != nil || direction == .older && draft.isEmpty)
    }

    func browseHistory(_ history: [(id: String, text: String)], direction: InputHistoryDirection) -> Bool {
        guard !history.isEmpty else { return false }
        let index = historyID.flatMap { id in history.firstIndex { $0.id == id } } ?? -1
        let next = min(index + direction.rawValue, history.count - 1)
        recallingHistory = true
        defer { recallingHistory = false }
        let entry = next >= 0 ? history[next] : nil
        historyID = entry?.id
        draft = entry?.text ?? ""
        return true
    }
    @Published var inputAttachments: [ComposerAttachment] = []
    @Published var imports = AttachmentImports()
    var attachmentImports: [ComposerAttachmentImport] { imports.items }
    @Published private(set) var composerFailure: String?
    var inputSync = ComposerInputSync()
    var directory: ComposerDirectory { ComposerDirectory(client: client, peer: peer) }
    var composerOwner: String?
    private var composerLoaded = false
    private var carried: String?
    @Published private var composerPolling = false
    private var composerRefreshPending = false
    private var composerRecoveryPending = false
    @Published private(set) var legacyInput: ComposerInputContent?
    var legacyInputs: [LegacyComposerEntry] = []
    private var targetSync = ComposerTargetSync()
    #if DEBUG
    func installPreviewTarget(_ prepared: PreparedComposerTarget) {
        composerOwner = prepared.ownerId
        preparedComposerTarget = prepared
        resolveExecutionEdit()
    }
    #endif
    var preparedComposerTarget: PreparedComposerTarget?
    private var nextTurnMemo: (inputs: ComposerNextTurnInputs, value: ComposerPlan?)?
    var targetWriteFailed: Bool { !isNew && targetSync.writeFailed }
    private var legacyTarget: ComposerTargetChoices?
    @Published private var composerSaving = false
    private var composerSaveTask: Task<Void, Never>?
    var applyingComposer = false
    var pendingCreation: PendingComposerCreation?
    var pendingSubmission: PendingComposerSubmission?
    var pendingSubmissionChecks: [PendingComposerSubmission] = []
    var pendingEditSubmissionIDs: [String] = []
    var projects: ComposerProjects?
    var projectAvailable: Bool {
        guard isNew, destination.temporary != true else { return true }
        if let project = destination.project {
            return destination.awaitingProjectAgent != true && projects?.project(project, for: runtimeID) != nil
        }
        if let cwd = destination.cwd { return projects?.contains(cwd, for: runtimeID) != false }
        return true
    }
    @Published var outgoingMessages: [OutgoingMessage] = []
    var transcriptOutgoing: [OutgoingMessage] { outgoingMessages.previews }
    var pendingQueuedMessages: [QueuedMessage] { outgoingMessages.pendingQueuedMessages }
    /// Legacy preview surfaces only need to know whether a send owns the visible draft.
    var sending: String? { transcriptOutgoing.last?.content.text }
    @Published var submittingDraft = false
    var canEditTarget: Bool { peer == "preview" || composerLoaded && composerOwner != nil }
    var canEditExecution: Bool { snapshot?.followUp.externalController?.usesOwnerSettings != true && canEditTarget && !busy && !discardingDraft && !switchingInput && !continuedByParent }
    var canReadQuota: Bool { !runtimeID.isEmpty && peer != "preview" && snapshot?.conversation.parentConversationId == nil }
    private var canChangeInput: Bool {
        composerLoaded && inputSync.input != nil && !inputSync.pendingBinding && !busy && !submittingDraft && !discardingDraft &&
            !switchingInput && !continuedByParent && pendingCreation == nil && pendingSubmission == nil && attachmentImports.isEmpty
    }
    var canOfferRetainedInputs: Bool { canChangeInput || retainedInputs.contains { $0.source == .codex } }
    var canSwitchRetainedInput: Bool { canChangeInput && !composerSaving && !composerPolling }
    var canChooseAgent: Bool {
        guard canEditExecution, !loading, pendingCreation == nil else { return false }
        if isNew { return true }
        guard let snapshot else { return false }
        return snapshot.actions.canSwitch && snapshot.actions.inputAccess == .editable
            && snapshot.conversation.parentConversationId == nil
    }
    var explicitAgentID: String? { execution.owner == composerOwner ? execution.runtime : nil }
    var runtimeID: String { execution.runtime ?? snapshot?.contextRuntimeId ?? destination.runtime }
    var cwd: String? { snapshot.map { $0.conversation.cwd } ?? destination.cwd }
    var isNew: Bool { snapshot == nil && target.conversation == nil }
    func savedState(following: Bool, offset: CGFloat) -> ComposerState {
        var state = ComposerState(
            sharedTarget: targetSync.shared.map { .init(context: $0.context, revision: $0.revision, choices: composerTargetContent) },
            unboundTarget: targetSync.shared == nil ? composerTargetContent : nil,
            pickedModels: execution.pickedModels, targetPending: targetSync.pending, targetBaseline: targetSync.baseline, legacyTarget: legacyTarget,
            text: draft, selection: selection, following: following, offset: offset,
            destination: destination, choices: execution.choices, legacyInput: legacyInput,
            pendingCreation: pendingCreation)
        inputSync.save(into: &state, content: composerContent)
        state.windowChoice = windowChoice
        state.pendingSubmission = pendingSubmission
        state.pendingSubmissionChecks = pendingSubmissionChecks
        state.pendingEditSubmissionIDs = pendingEditSubmissionIDs
        return state
    }

    func restore(_ state: ComposerState) {
        applyingComposer = true
        defer { applyingComposer = false }
        targetSync.restore(state)
        windowChoice = state.windowChoice
        legacyTarget = state.legacyTarget
        inputSync = ComposerInputSync(restoring: state)
        pendingCreation = state.pendingCreation
        pendingSubmissionChecks = (state.pendingSubmissionChecks ?? []) + [state.pendingSubmission].compactMap { $0 }
        pendingEditSubmissionIDs = state.pendingEditSubmissionIDs ?? []
        legacyInput = state.legacyInput
        if state.composerSchema != 2, state.sharedInput != nil || !state.text.isEmpty || !(state.choices ?? [:]).isEmpty {
            legacyInput = state.sharedInput?.content ?? .init(text: state.text, attachments: [])
            legacyTarget = state.legacyChoices()
        }
        inputAttachments = inputSync.input?.content.attachments ?? []
        if let saved = state.destination { destination = saved }
        execution = ComposerExecution(restoring: state, defaultRuntime: snapshot?.contextRuntimeId ?? destination.runtime)
        draft = state.text
    }
    func chooseProject(_ cwd: String?, temporary: Bool = false) {
        guard isNew, !busy else { return }
        destination.project = nil; destination.projectName = nil; destination.cwd = cwd; destination.awaitingProjectAgent = nil
        destination.temporary = temporary ? true : nil
        targetChanged()
    }

    func seedExecution(_ value: WindowExecutionChoice, inheritsDestination: Bool = true) {
        guard isNew, !execution.edited, windowChoice == nil, value.peer == peer else { return }
        windowChoice = value
        if inheritsDestination { destination = value.destination }
        changed()
    }

    func noteExplicitExecution() {
        guard isNew, !runtimeID.isEmpty, destination.awaitingProjectAgent != true else { return }
        executionEdits.request(peerId: peer, runtimeId: runtimeID, window: executionOrders?.window, application: executionOrders?.application)
        resolveExecutionEdit()
    }

    private func resolveExecutionEdit() {
        guard isNew, let next = nextTurn, let update = executionEdits.resolve(next: next) else { return }
        windowChoice = WindowExecutionChoice(peer: peer, destination: executionDestination, choice: update.choice.lastChosen, kind: update.choice.runtimeType)
        recordExecution?(update.event, executionDestination, update.choice)
    }

    private var executionDestination: DraftDestination {
        var value = destination
        value.runtime = runtimeID
        if value.temporary == true || (value.cwd != nil && value.project == nil) {
            value.temporary = true
            value.cwd = nil
        }
        return value
    }

    func captureExecution(_ next: NextTurn?) -> (() -> Void)? {
        guard isNew, let next, let update = captureComposerExecution(peerId: peer, next: next), let record = recordExecution else { return nil }
        let destination = executionDestination
        return { record(update.event, destination, update.choice) }
    }
    func chooseProject(key: String, name: String, awaitingAgent: Bool, resolvedAgent: String? = nil) {
        guard isNew, !busy, !discardingDraft else { return }
        let previous = runtimeID
        destination = .init(runtime: resolvedAgent ?? destination.runtime, cwd: nil, project: key,
                            projectName: name, awaitingProjectAgent: awaitingAgent)
        if let resolvedAgent {
            execution.select(resolvedAgent, owner: composerOwner)
            if previous != resolvedAgent { catalog.clearModels() }
        }
        targetChanged()
    }
    func chooseRuntime(_ runtime: String, suggestedDirectories: [String], userInitiated: Bool = true) {
        guard canChooseAgent, runtime != runtimeID || targetWriteFailed || destination.awaitingProjectAgent == true
                || execution.owner != nil && execution.owner != composerOwner else { return }
        let changed = runtime != runtimeID
        if isNew {
            destination.runtime = runtime; destination.awaitingProjectAgent = nil
            if let cwd = destination.cwd, !suggestedDirectories.contains(cwd) { destination.cwd = nil }
            if changed { destination.temporary = nil }
        }
        execution.select(runtime, owner: composerOwner)
        targetChanged(userInitiated: userInitiated)
        if changed { catalog.clearModels() }
    }
    func loadModels(mode: RuntimeModelReadMode = .automatic) async {
        await catalog.loadForCurrentRuntime(mode: mode)
    }
    var needsAgentSelection: Bool {
        runtimeID.isEmpty || (composerOwner != nil && execution.owner != nil && execution.owner != composerOwner)
    }
    /// A sub-agent conversation is continued by its parent; its draft is not editable (as on Mac).
    var continuedByParent: Bool {
        snapshot?.actions.inputAccess == .readOnly && snapshot?.conversation.parentConversationId != nil
    }
    var inputLockMessage: String? {
        if continuedByParent { return L10n.text("子代理会话由父会话继续。") }
        if runtimeID.isEmpty { return L10n.text("请选择代理") }
        if needsAgentSelection { return L10n.text("所选代理位于另一设备，输入已保留。") }
        return switch snapshot?.actions.inputAccess {
        case .none, .editable, .externalQueue: nil
        case .checkingControl: L10n.text("正在检查会话控制权…")
        case .externalController: L10n.text("另一个客户端正在控制此会话。草稿可继续编辑，暂不能发送。")
        case .controlUnavailable: L10n.text("暂时无法确认会话控制权，正在重试。")
        case .externalExecution: L10n.text("此会话正在其他客户端执行。")
        case .readOnly: L10n.text("此会话只读，仍可编辑草稿。")
        }
    }
    var permissionUnavailable: Bool { nextTurn?.chosenPermissionUnavailable == true }
    var modelUnavailable: Bool { nextTurn?.chosenModelUnavailable == true }
    var hasAttachments: Bool { !inputAttachments.isEmpty || !attachmentImports.isEmpty }
    var hasInput: Bool { !draft.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty || hasAttachments }
    private func readyForInput(deferred: Bool = false) -> Bool {
        !loading && !submittingDraft && !discardingDraft && !switchingInput && pendingCreation == nil && pendingSubmission == nil && hasInput
            && conversation?.activeTakeover == nil
            && attachmentImports.isEmpty && !inputAttachments.contains { $0.deliveryIssue != nil }
            && (composerFailure == nil || (deferred && !targetWriteFailed)) && (composerLoaded || peer == "preview")
            && (snapshot?.actions.inputAccess == .externalQueue || !needsAgentSelection && projectAvailable)
    }
    var canSend: Bool {
        guard readyForInput(),
              target.conversation == nil || snapshot != nil, snapshot?.actions.canSend != false else { return false }
        guard peer != "preview" else { return true }
        return nextTurn?.canStart == true
    }
    func discardNewDraft() async throws {
        guard isNew, pendingCreation == nil, !busy, !submittingDraft, !discardingDraft, !switchingInput, !composerSaving, !composerPolling else {
            throw DraftDiscardError.inProgress
        }
        discardingDraft = true
        defer { discardingDraft = false }
        composerSaveTask?.cancel()
        guard let input = inputSync.input, !inputSync.pendingBinding else { return }
        guard let bindingRevision = inputSync.bindingRevision, input.revision != 0 else {
            throw DraftDiscardError.bindingUnavailable
        }
        _ = try await client.application(peer, operation: .conversationWrite) {
            try $0.manageComposerInputs(operation: .discardDraft(context: .newConversation, inputId: input.id,
                expectedBindingRevision: bindingRevision, expectedInputRevision: input.revision))
        }
    }

    private enum DraftDiscardError: LocalizedError {
        case inProgress, bindingUnavailable
        var errorDescription: String? {
            switch self {
            case .inProgress: L10n.text("草稿正在处理，请稍后再删除。")
            case .bindingUnavailable: L10n.text("草稿关联尚未恢复，请打开草稿同步后再删除。")
            }
        }
    }

    private var canSubmitFollowUp: Bool {
        peer != "preview" && readyForInput() && snapshot?.followUp.canQueue == true && (snapshot?.actions.inputAccess == .externalQueue || nextTurn?.canStart == true)
    }
    var canQueue: Bool { canSubmitFollowUp }
    var canSteer: Bool {
        recovery == nil && canSubmitFollowUp && snapshot?.followUp.canSteer == true
            && nextTurn?.runtimeId == snapshot?.contextRuntimeId
    }
    var recovery: AssociationRecovery? {
        guard let associationRecovery, associationRecovery.conversationID == snapshot?.conversation.id else { return nil }
        return associationRecovery
    }
    var primaryMode: TurnSubmission.Mode { recovery == nil && snapshot?.followUp.canQueue == true ? .queue : .send }
    var deferredMode: TurnSubmission.Mode? {
        guard !isNew, recovery == nil, let snapshot, readyForInput(deferred: true),
              (snapshot.actions.inputAccess == .externalQueue || nextTurn?.canStart == true) else { return nil }
        if snapshot.followUp.canQueue { return .queue }
        return snapshot.actions.canSend ? .send : nil
    }
    var primarySubmit: TurnSubmission.Mode? {
        if recovery != nil {
            return busy ? nil : .send
        }
        if primaryMode == .queue { return canQueue ? .queue : nil }
        return canSend ? .send : nil
    }

}

extension ConversationComposerSession {
    var composerContent: ComposerInputContent { .init(text: draft, attachments: inputAttachments) }
    var composerTargetContent: ComposerTargetChoices {
        execution.merging(with: isNew ? nil : targetSync.shared?.choices, localOwner: composerOwner)
    }
    private var composerTargetRequest: ComposerTargetRequest {
        .init(runtimeId: snapshot?.conversation.runtimeId ?? destination.runtime,
              conversationId: snapshot?.conversation.id ?? target.conversation)
    }
    var nextTurn: NextTurn? { executionPlan?.next }
    var executionPlan: ComposerPlan? {
        guard let preparedComposerTarget, preparedComposerTarget.request == composerTargetRequest,
              snapshot == nil || preparedComposerTarget.defaultRuntimeId == snapshot?.contextRuntimeId else { return nil }
        var key = ComposerNextTurnInputs(prepared: preparedComposerTarget, choices: composerTargetContent,
                                 catalog: nil,
                                 window: windowChoice.flatMap { value in value.choice.map {
                                     ComposerRuntimeChoice(ownerId: preparedComposerTarget.ownerId, runtimeId: value.destination.runtime, choice: $0)
                                 } },
                                 application: isNew ? applicationChoice?(preparedComposerTarget.basis.runtimeId) : nil,
                                 reuse: !targetSync.pending && !execution.pickedModels.contains(runtimeID))
        let scope = (isNew
            ? prepareWindowComposerPlan(prepared: key.prepared, choices: key.choices, catalog: nil,
                                        window: key.window, application: key.application, reusePreference: key.reuse)
            : prepareComposerPlan(prepared: key.prepared, choices: key.choices, catalog: nil, reusePreference: key.reuse))?.claudeCatalogModel
        var address = catalogAddress
        address.modelID = scope
        key.catalog = catalog.observation(for: address)
        if let nextTurnMemo, nextTurnMemo.inputs == key { return nextTurnMemo.value }
        let value = client.composerPlan(key, isNew: isNew)
        nextTurnMemo = (key, value)
        return value
    }
    var composerTargetContext: ComposerContextKey? {
        guard let owner = composerOwner else { return nil }
        return (snapshot?.conversation.id ?? target.conversation).map { .conversation(ownerId: owner, conversationId: $0) } ?? .newConversation
    }
    func composerError(_ error: Error) -> String {
        targetWriteFailed ? L10n.text("{value}；重新选择以采用当前配置", mobileError(error)) : mobileError(error)
    }
    func syncDraft() async -> Bool {
        let work = await ProblemStore.shared.begin()
        do {
            try await flushComposer()
            ProblemStore.shared.recover(key: "composer-save", origin: .conversation(target), work: work)
            return true
        }
        catch {
            composerFailure = composerError(error)
            report(error, source: "同步输入", work: work, key: "composer-save")
            return false
        }
    }
    func applyPermissionFailure(_ error: Error) {
        guard case .Diagnostic(_, let code, _, _, _, _, _)? = error as? BindingError else { return }
        guard code == "cohub_runtime_offline" || code.hasPrefix("cohub_capabilities_") else { return }
        preparedComposerTarget = nil
        composerFailure = composerError(error)
    }
    private func targetChanged(userInitiated: Bool = true) {
        if isNew {
            if userInitiated { noteExplicitExecution() }
            changed()
            return
        }
        targetSync.markEdited()
        changed()
        scheduleComposerSave(source: "同步目标执行配置")
    }
    private func adoptSharedExecution() {
        guard !isNew, let shared = targetSync.shared else { return }
        let previousRuntime = runtimeID
        execution = ComposerExecution(shared.choices, localOwner: composerOwner, previous: execution)
        if runtimeID != previousRuntime { catalog.clearModels() }
        changed()
    }
    func composerChanged() {
        guard !applyingComposer else { return }
        inputSync.edit(composerContent)
        changed()
        scheduleComposerSave(source: "同步输入")
    }
    private func scheduleComposerSave(source: String) {
        composerSaveTask?.cancel()
        composerSaveTask = Task { [weak self] in
            do { try await Task.sleep(for: .milliseconds(250)) } catch { return }
            guard let self else { return }
            let work = await ProblemStore.shared.begin()
            do {
                try await self.flushComposer()
                ProblemStore.shared.recover(key: "composer-save", origin: .conversation(self.target), work: work)
                if self.preparedComposerTarget?.basis.runtimeId != self.runtimeID { await self.pollComposer() }
            } catch is CancellationError { }
            catch { self.composerFailure = self.composerError(error); self.report(error, source: source, work: work, key: "composer-save") }
        }
    }
    func receiveComposer(_ input: ComposerInput, needsBinding: Bool = false) {
        // A different binding supersedes this input. An old reader or upload
        // must never append its result to the replacement.
        if let previous = inputSync.input, previous.id != input.id {
            imports = AttachmentImports()
            historyID = nil
        }
        applyingComposer = true
        inputSync.replace(with: input, needsBinding: needsBinding)
        draft = input.content.text; inputAttachments = input.content.attachments
        applyingComposer = false
        changed()
    }
    func waitForComposerWrite() async throws {
        composerSaveTask?.cancel()
        while composerSaving { try await Task.sleep(for: .milliseconds(30)) }
    }

    private func flushComposer() async throws {
        guard peer != "preview", composerLoaded, !discardingDraft else { return }
        while composerSaving { try await Task.sleep(for: .milliseconds(30)) }
        composerSaving = true
        defer { composerSaving = false }
        while pendingSubmission == nil, inputSync.pendingContent, let input = inputSync.input {
            let content = composerContent
            let saved = try await directory.save(content, inputID: input.id, baseline: inputSync.contentBaseline)
            inputSync.saved(saved, sent: content, current: composerContent)
            if !inputSync.pendingContent, saved.content != composerContent {
                applyingComposer = true
                draft = saved.content.text
                inputAttachments = saved.content.attachments
                applyingComposer = false
            }
            composerFailure = nil
            changed()
        }
        while !isNew, targetSync.pending, let context = composerTargetContext {
            let choices = composerTargetContent
            let saved: ComposerTarget
            do { saved = try await directory.save(choices, in: context, baseline: targetSync.baseline) }
            catch { targetSync.failed(); throw error }
            targetSync.saved(saved, sent: choices, current: composerTargetContent)
            composerFailure = nil
            changed()
        }
        if inputSync.pendingBinding, let input = inputSync.input, let context = composerTargetContext {
            let result = try await directory.bind(input.id, in: context, baseline: inputSync.bindingBaseline)
            inputSync.bound(result.binding)
            changed()
        }
    }

    func completeCreation(promoted: ComposerInputUpdate? = nil) async throws {
        guard let creation = pendingCreation else { return }
        guard creation.ownerID == composerOwner else { throw MobileError.unavailable }
        if snapshot == nil {
            guard let conversation else { throw CancellationError() }
            try await conversation.recoverCreation(.init(peer: peer, runtime: creation.runtimeID, id: creation.conversationID))
        }
        let promotion = ComposerPromotion(inputId: creation.inputID, ownerId: creation.ownerID, conversationId: creation.conversationID, runtimeId: creation.runtimeID, choices: creation.choices, sourceDraftId: nil, submissionId: creation.submissionID ?? pendingSubmission?.id)
        let revision = inputSync.directoryRevision
        let updated: ComposerInputUpdate
        if let promoted { updated = promoted }
        else { updated = try await client.application(peer, operation: .conversationWrite) { try $0.promoteComposerInput(promotion: promotion, sinceRevision: revision) } }
        if let choices = creation.choices {
            let context = ComposerContextKey.conversation(ownerId: creation.ownerID, conversationId: creation.conversationID)
            guard let actual = updated.state?.targets.first(where: { $0.context == context }) else { throw MobileError.unavailable }
            if targetSync.promote(actual, sent: choices) { adoptSharedExecution() }
        }
        preparedComposerTarget = nil
        pendingCreation = nil; changed()
    }
    private func observeTarget(_ target: ComposerTarget) {
        guard !isNew else { return }
        if targetSync.observe(target, current: composerTargetContent) { adoptSharedExecution() }
    }
    func pollComposer(recoverSubmission: Bool = false) async {
        if composerPolling {
            composerRefreshPending = true
            composerRecoveryPending = composerRecoveryPending || recoverSubmission
            return
        }
        guard peer != "preview", !busy, !composerSaving, !discardingDraft, !switchingInput, isNew || snapshot != nil else { return }
        composerPolling = true
        let startingRuntime = runtimeID
        defer {
            composerPolling = false
            let refreshAgain = composerRefreshPending || (runtimeID != startingRuntime && preparedComposerTarget?.basis.runtimeId != runtimeID)
            let recoverAgain = composerRecoveryPending
            composerRefreshPending = false
            composerRecoveryPending = false
            if !Task.isCancelled, refreshAgain {
                Task { await pollComposer(recoverSubmission: recoverAgain) }
            }
        }
        let work = await ProblemStore.shared.begin()
        do {
            if composerOwner == nil {
                composerOwner = try await client.application(peer, operation: .conversationRead) { try $0.composerOwnerId() }
                if !targetSync.pending { adoptSharedExecution() }
            }
            guard let owner = composerOwner else { return }
            if recoverSubmission {
                await recoverPendingSubmission()
                await conversation?.reconcileHistoryEdit()
            }
            try await completeCreation()
            guard let context = composerTargetContext else { return }
            let request = composerTargetRequest
            let since = inputSync.directoryRevision
            let state = try await directory.read(since: since)
            guard !Task.isCancelled, request == composerTargetRequest else { return }
            if let state {
                executionConfirmations?.recover(in: state)
                if isNew, let creation = inputSync.creation(in: state, owner: owner) {
                    composerLoaded = false
                    guard let conversation else { throw CancellationError() }
                    try await conversation.recoverCreation(.init(peer: peer, runtime: creation.runtimeId, id: creation.conversationId))
                    preparedComposerTarget = nil
                    return
                }
                let resolved = try await directory.ensuringBinding(in: state, for: context)
                guard !Task.isCancelled, request == composerTargetRequest else { return }
                if let input = inputSync.observe(resolved, in: context) {
                    receiveComposer(input)
                }
                draftDirectoryEntries = resolved.drafts
                if let target = resolved.targets.first(where: { $0.context == context }) { observeTarget(target) }
            }
            composerLoaded = true
            if let text = carried {
                carried = nil
                carry(text)
            }
            if isNew, !projectAvailable, let key = destination.project, let agent = projects?.defaultAgent(for: key) {
                chooseRuntime(agent, suggestedDirectories: [], userInitiated: false)
                if request != composerTargetRequest { return }
            }
            let overlay = isNew || targetSync.pending ? composerTargetContent : nil
            let preparationRuntime = runtimeID
            let prepared = try await client.application(peer, operation: .conversationWrite) {
                try $0.prepareComposerTarget(request: request, overlayChoices: overlay)
            }
            guard !Task.isCancelled, request == composerTargetRequest, preparationRuntime == runtimeID else { return }
            guard prepared.ownerId == owner else { throw MobileError.unavailable }
            preparedComposerTarget = prepared
            observeTarget(prepared.target)
            resolveExecutionEdit()
            try await flushComposer()
            ProblemStore.shared.recover(key: "composer-read", origin: .conversation(target), work: work)
            composerFailure = nil
        } catch is CancellationError { return }
        catch {
            applyPermissionFailure(error)
            composerFailure = composerError(error)
            report(error, source: "接续输入", work: work, key: "composer-read")
        }
    }
    func carry(_ text: String) {
        guard !text.isEmpty else { return }
        if !composerLoaded && peer != "preview" {
            carried = (carried.map { $0 + "\n\n" } ?? "") + text
        } else if draft != text {
            draft = draft.isEmpty ? text : draft + "\n\n" + text
        }
    }
    func importLegacyInput() { if let legacyInput { importLegacyInput(legacyInput) } }
    func importLegacyInput(_ content: ComposerInputContent, target importedTarget: ComposerTargetChoices? = nil) {
        guard let owner = composerOwner else { return }
        receiveComposer(.init(id: UUID().uuidString.lowercased(), revision: 0, content: content), needsBinding: true)
        if var target = importedTarget ?? legacyTarget {
            target.runtimeOwnerId = target.runtimeId == nil ? nil : owner
            target.choices = target.choices.map { .init(ownerId: owner, runtimeId: $0.runtimeId, choice: $0.choice) }
            let context = composerTargetContext ?? .newConversation
            targetSync.importing(target, into: context)
            adoptSharedExecution()
            targetChanged()
        }
        self.legacyInput = nil; legacyTarget = nil
        composerChanged()
        Task { await pollComposer() }
    }
    func removeInputAttachment(_ id: String) {
        if imports.remove(id) { return }
        if let index = inputAttachments.firstIndex(where: { $0.id == id }) {
            inputAttachments.remove(at: index)
            composerChanged()
        }
    }

    var catalogTarget: ComposerModelCatalog.Target {
        var address = catalogAddress
        address.modelID = executionPlan?.claudeCatalogModel
        return address
    }
    private var catalogAddress: ComposerModelCatalog.Target {
        let project = destination.project.flatMap { projects?.project($0, for: runtimeID) }
        return .init(runtime: runtimeID, conversation: snapshot?.conversation.id ?? target.conversation,
                     project: isNew && project?.canSelectProject == true ? project?.project : nil)
    }
    var hasFixedExecution: Bool { execution.edited }
    var canResetExecution: Bool { canEditExecution && (execution.runtime == nil || canChooseAgent) }

    func chooseModel(_ model: ModelSelection?) {
        changeChoice(.model(selection: model ?? nextTurn?.defaultModelOverride))
    }

    func resetExecution() {
        guard canResetExecution, hasFixedExecution else { return }
        modelSelectionRevision &+= 1
        let runtime = runtimeID
        execution = ComposerExecution()
        windowChoice = nil
        if isNew { destination.runtime = destination.project.flatMap { projects?.defaultAgent(for: $0) } ?? target.runtime }
        if runtime != runtimeID { catalog.clearModels() }
        targetChanged()
    }

    func chooseEffort(_ effort: String?) {
        changeChoice(.effort(level: effort))
    }
    func choosePermission(_ mode: String?) { changeChoice(.permissionMode(mode: mode)) }
    private func changeChoice(_ change: TurnChoiceChange) {
        guard canEditExecution, let next = nextTurn else { return }
        let choice: TurnChoice
        if isNew {
            guard let edited = editComposerExecution(next: next, change: change) else { return }
            choice = edited
            windowChoice = WindowExecutionChoice(peer: peer, destination: executionDestination, choice: choice, kind: next.runtimeType)
        } else {
            var current = next
            current.choice = next.deliveryChoice ?? TurnChoice()
            guard let update = changeNextTurn(next: current, runtimeChoices: nil, change: change) else { return }
            choice = update.choice
        }
        if case .model(let model) = change {
            if model == nil { execution.pickedModels.remove(runtimeID) } else { execution.pickedModels.insert(runtimeID) }
            modelSelectionRevision &+= 1
        }
        execution.change(runtimeID, owner: composerOwner) { $0 = choice }
        targetChanged()
    }

    func switchInput(to selected: String?) async -> Bool {
        guard canSwitchRetainedInput, inputSync.input != nil, let context = composerTargetContext else { return false }
        let next: String
        if let selected { next = selected }
        else {
            guard hasInput else { return false }
            next = UUID().uuidString.lowercased()
        }
        switchingInput = true
        defer { switchingInput = false }
        composerSaveTask?.cancel()
        let work = await ProblemStore.shared.begin()
        do {
            try await flushComposer()
            if selected == nil {
                _ = try await directory.save(.init(text: "", attachments: []), inputID: next, baseline: nil)
            }
            let state: ComposerInputState
            if selected != nil { state = try await directory.selectDraft(next, in: context) }
            else { state = try await directory.bind(next, in: context, baseline: inputSync.bindingRevision).state }
            guard let input = inputSync.observe(state, in: context) else { throw MobileError.unavailable }
            receiveComposer(input)
            draftDirectoryEntries = state.drafts
            ProblemStore.shared.recover(key: "switch-draft", origin: .conversation(target), work: work)
            return true
        } catch {
            report(error, source: "切换草稿", work: work, key: "switch-draft")
            switchingInput = false
            await pollComposer()
            return false
        }
    }
}
