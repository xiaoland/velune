import Foundation
import Combine
import VeluneBindings

struct SavedComposerBinding: Codable, Equatable { var inputID: UUID; var revision: UInt64? }

struct SavedComposerPromotion: Codable, Equatable { var inputID: UUID; var runtimeID: String; var choices: ComposerTargetChoices? = nil }
struct SavedComposerTarget: Codable, Equatable { var choices: ComposerTargetChoices; var revision: UInt64? }

@MainActor final class ComposerInputClient {
    private let worker: ComposerInputWorker?
    private weak var device: DeviceStore?
    private(set) var ownerID: String?
    private(set) var state: ComposerInputState?
    private var contents: [UUID: SavedComposerDraft] = [:]
    private var dirty: [UUID: SavedComposerDraft] = [:]
    private var targetDirty: [ComposerContextKey: SavedComposerTarget] = [:]
    private var targetFailures: Set<ComposerContextKey> = []
    private var previewTargets: [ComposerContextKey: ComposerTargetChoices] = [:]
    private var submittedTargets: [UUID: ComposerTargetChoices] = [:]
    private struct ExecutionConfirmation {
        let ticket: ComposerExecutionSubmission
        let complete: () -> Void
    }
    private var executionConfirmations: [String: ExecutionConfirmation] = [:]
    private var baselines: [UUID: UInt64] = [:]
    private var saveFailures: Set<UUID> = []
    private var available = false
    private var scheduled: [UUID: DispatchWorkItem] = [:]
    private var submissionReads: [String: (ComposerSubmissionReceipt) -> Void] = [:]
    private var staged: [UUID: StagedInput] = [:]
    /// The input of a started submission until the core takes it over.
    private struct StagedInput { let submissionID: String; let conversationID: String; let draft: SavedComposerDraft; var typed = false }
    private var optimisticBindings: [ComposerContextKey: SavedComposerBinding] = [:]
    private var promotions: [String: SavedComposerPromotion] = [:]
    private var failedBindings: Set<ComposerContextKey> = []
    private var runningBindings: Set<ComposerContextKey> = []
    private var runningPromotions: Set<String> = []
    private var previewBindings: [ComposerContextKey: UUID] = [:]
    private var deferred: [() -> Void] = []
    private var legacyBlankContexts: Set<String> = []
    private var pollPending = false
    private var forcePollPending = false
    private var lastPoll = Date.distantPast
    private var pollBackoff = PollBackoff()
    let changes = PassthroughSubject<Void, Never>()

    init(device: DeviceStore, transport: Transport?) {
        self.device = device
        worker = transport.map(ComposerInputWorker.init)
        if transport == nil { ownerID = "preview" }
    }

    func context(_ conversationID: String) -> ComposerContextKey? {
        guard !conversationID.hasPrefix("tab:") else { return nil }
        return composerContextKey(ownerId: ownerID, conversationId: conversationID)
    }
    func restoreLegacyTarget(to conversationID: String) {
        legacyBlankContexts.insert(conversationID)
        guard worker == nil || (state != nil && ownerID != nil) else {
            deferred.append { [weak self] in self?.restoreLegacyTarget(to: conversationID) }
            poll(force: true)
            return
        }
        guard targetChoices(for: conversationID)?.choiceEdited != true,
              let choices = targetChoices(for: ConversationStore.legacyNewConversationID) else { return }
        saveTarget(conversationID, choices: choices)
    }
    func targetChoices(for conversationID: String) -> ComposerTargetChoices? {
        guard let context = context(conversationID) else { return nil }
        return targetDirty[context]?.choices ?? state?.targets.first { $0.context == context }?.choices ?? previewTargets[context]
    }
    func pendingTarget(for conversationID: String) -> SavedComposerTarget? {
        context(conversationID).flatMap { targetDirty[$0] }
    }
    func targetRecord(for conversationID: String) -> ComposerTarget? {
        guard let context = context(conversationID) else { return nil }
        if let record = state?.targets.first(where: { $0.context == context }) { return record }
        return previewTargets[context].map { ComposerTarget(context: context, revision: 1, choices: $0) }
    }
    func observePreparedTarget(_ prepared: PreparedComposerTarget) {
        guard ownerID == prepared.ownerId else { return }
        guard worker != nil else {
            if previewTargets[prepared.context] == nil { previewTargets[prepared.context] = prepared.target.choices }
            return
        }
        guard var directory = state else { return }
        if let index = directory.targets.firstIndex(where: { $0.context == prepared.context }) {
            guard directory.targets[index].revision <= prepared.target.revision else { return }
            directory.targets[index] = prepared.target
        } else { directory.targets.append(prepared.target) }
        if state != directory {
            state = directory
            changes.send()
        }
    }
    func targetIssue(for conversationID: String, allowOffline: Bool = false) -> String? {
        guard worker != nil else { return nil }
        guard let context = context(conversationID), state != nil else { return L10n.text("正在恢复目标执行配置") }
        guard available || allowOffline else { return L10n.text("目标执行配置尚未同步") }
        if targetFailures.contains(context) { return L10n.text("执行配置未同步；重新选择代理或模型以采用当前配置") }
        guard targetChoices(for: conversationID) != nil else { return L10n.text("正在恢复目标执行配置") }
        return nil
    }
    var pendingTargets: [String: SavedComposerTarget] {
        targetDirty.reduce(into: [:]) { values, item in
            switch item.key {
            case .newConversation: values[ConversationStore.legacyNewConversationID] = item.value
            case .conversation(let owner, let id): if owner == ownerID { values[id] = item.value }
            }
        }
    }
    func restoreTarget(_ conversationID: String, value: SavedComposerTarget) {
        guard let context = context(conversationID) else {
            if ownerID == nil { deferred.append { [weak self] in self?.restoreTarget(conversationID, value: value) } }
            return
        }
        guard targetDirty[context] == nil else { return }
        let choices = normalizeComposerTargetChoices(choices: value.choices)
        targetDirty[context] = SavedComposerTarget(choices: choices, revision: value.revision)
        saveTarget(conversationID, choices: choices)
    }
    func saveTarget(_ conversationID: String, choices: ComposerTargetChoices, userEdit: Bool = false) {
        guard let context = context(conversationID) else { return }
        let choices = normalizeComposerTargetChoices(choices: choices)
        guard let worker else { previewTargets[context] = choices; changes.send(); return }
        let latest = state?.targets.first { $0.context == context }?.revision
        let baseline: UInt64?
        if userEdit { baseline = latest }
        else if let pending = targetDirty[context] { baseline = pending.revision }
        else { baseline = latest }
        saveTarget(context: context, choices: choices, baseline: baseline, policy: userEdit ? .followLocalEdits : .capturedRevision, worker: worker)
    }
    func acceptEditedTarget(_ sync: EditedTargetSync, choices: ComposerTargetChoices, expectedRevision: UInt64?) {
        guard let context = context(sync.conversationId) else { return }
        let choices = normalizeComposerTargetChoices(choices: choices)
        guard let worker else { previewTargets[context] = choices; changes.send(); return }
        switch sync.outcome {
        case .saved(let update):
            worker.performProblemWork { [weak self] in
                let result = Result { try worker.adopt(update) }
                ProblemWork.complete {
                    guard let self else { return }
                    self.targetFailures.remove(context)
                    if let dirty = self.targetDirty[context], dirty.choices == choices || dirty.revision == expectedRevision { self.targetDirty[context] = nil }
                    switch result {
                    case .success(let value): self.apply(value)
                    case .failure(let error): self.device?.recordProblem(error, source: L10n.text("同步目标执行配置"), presentWindow: false)
                    }
                    self.changes.send()
                }
            }
        case .pending(let detail):
            targetDirty[context] = .init(choices: choices, revision: expectedRevision)
            targetFailures.insert(context)
            changes.send()
            device?.recordProblem(TransportError.rejected(detail), source: L10n.text("同步目标执行配置"), presentWindow: false)
        }
    }
    private func targetProblemKey(_ context: ComposerContextKey) -> String {
        switch context {
        case .newConversation: return "composer-target:new"
        case .conversation(let owner, let id): return "composer-target:\(owner.utf8.count):\(owner):\(id)"
        }
    }

    private func saveTarget(context: ComposerContextKey, choices: ComposerTargetChoices, baseline: UInt64?, policy: TargetWritePolicy, worker: ComposerInputWorker) {
        targetDirty[context] = .init(choices: choices, revision: baseline)
        changes.send()
        worker.performProblemWork { [weak self] in
            let result = Result { try worker.saveTarget(context: context, observed: baseline, choices: choices, policy: policy) }
            ProblemWork.complete {
                guard let self else { return }
                switch result {
                case .success(let value):
                    self.device?.clearActivityProblem(self.targetProblemKey(context))
                    self.targetFailures.remove(context)
                    if self.targetDirty[context]?.choices == choices { self.targetDirty[context] = nil }
                    self.apply(value); self.changes.send()
                case .failure(let error): self.targetFailures.insert(context); self.changes.send(); self.device?.recordProblem(error, source: L10n.text("同步目标执行配置"), activityKey: self.targetProblemKey(context), presentWindow: false)
                }
            }
        }
    }
    func captureTarget(_ id: UUID, choices: ComposerTargetChoices) { submittedTargets[id] = choices }

    func prepareSubmission(_ id: String, model: ComposerModel, in conversationID: String) -> (@Sendable () throws -> Void)? {
        guard let worker else { return nil }
        let input = model.id
        let draft = model.savedDraft
        flushScheduledSave(for: input)
        return { [weak self] in
            let registered = try worker.queue.sync {
                try worker.registerSubmission(id, input: input, in: conversationID, draft: draft)
            }
            ProblemWork.complete { self?.finishStaging(input, submissionID: id, registered: registered) }
        }
    }

    /// Clears a started submission's input at once. Text typed before the core takes over is held
    /// back: saving it first would change the original and make the core refuse the submission.
    func stageSubmission(_ id: String, model: ComposerModel, in conversationID: String) {
        guard worker != nil else { return }
        staged[model.id] = .init(submissionID: id, conversationID: conversationID, draft: model.savedDraft)
        model.receiveDraft(.init(text: "", attachments: []))
    }

    private func finishStaging(_ input: UUID, submissionID: String, registered: ComposerInputSnapshot? = nil) {
        guard let original = staged[input], original.submissionID == submissionID else {
            if let registered { apply(registered) }
            return
        }
        staged[input] = nil
        if let registered {
            if !original.typed { dirty[input] = nil; baselines[input] = nil }
            apply(registered)
        }
        if original.typed, let draft = dirty[input] {
            baselines[input] = state?.inputs.first { UUID(uuidString: $0.id) == input }?.revision
            saveNow(input, draft: draft)
            if registered == nil { settleUnsent(submissionID, input: input, draft: original.draft, in: original.conversationID) }
        }
        changes.send()
    }

    /// `pending` runs once when the first read cannot settle the submission yet.
    func observeSubmission(_ id: String, pending: (() -> Void)? = nil,
                           completion: @escaping (ComposerSubmissionReceipt) -> Void) {
        // A delivery that ended before registration leaves the original with this client.
        if let input = staged.first(where: { $0.value.submissionID == id })?.key { finishStaging(input, submissionID: id) }
        submissionReads[id] = completion
        readSubmission(id, pending: pending)
    }

    func prepareSubmissionCheck(_ id: String) -> (@Sendable () throws -> Void)? {
        guard let worker else { return nil }
        return { try worker.queue.sync { try worker.beginSubmissionCheck(id) } }
    }

    func settleUnsent(_ id: String, input: UUID, draft: SavedComposerDraft, in conversationID: String) {
        guard let worker else { return }
        worker.performProblemWork { [weak self] in
            let result = Result { try worker.settleUnsent(id, input: input, draft: draft, in: conversationID) }
            ProblemWork.complete {
                switch result {
                case .success(let directory): self?.apply(directory)
                case .failure(let error): self?.device?.recordProblem(error, source: L10n.text("同步输入"))
                }
            }
        }
    }

    private func readSubmission(_ id: String, pending: (() -> Void)? = nil) {
        guard let worker else { pending?(); return }
        worker.performProblemWork { [weak self] in
            let reply = try? worker.querySubmission(id)
            ProblemWork.complete {
                guard let self else { return }
                guard let (directory, receipt) = reply else { pending?(); return }
                if let receipt, receipt.status != .registered, receipt.status != .dispatching {
                    let completion = self.submissionReads.removeValue(forKey: id)
                    self.apply(directory)
                    completion?(receipt)
                } else {
                    self.apply(directory)
                    pending?()
                }
            }
        }
    }

    func prepareFirstTurn(_ input: ComposerModel, sourceDraftID: String) -> @Sendable () throws -> FirstTurnComposer {
        let id = input.id
        let key = id.uuidString.lowercased()
        let draft = input.savedDraft
        let choices = submittedTargets[id]
        let committedOwner = state?.inputs.contains(where: { $0.id == key }) == true ? ownerID : nil
        let worker = worker
        return {
            let owner: String
            if let committedOwner { owner = committedOwner }
            else {
                guard let worker else { throw TransportError.rejected(L10n.text("输入尚未同步，可继续编辑")) }
                owner = try worker.queue.sync {
                    let snapshot = try worker.poll(force: false)
                    if !snapshot.state.inputs.contains(where: { $0.id == key }) {
                        _ = try worker.save(id: id, observed: nil, draft: draft)
                    }
                    return snapshot.ownerID
                }
            }
            return FirstTurnComposer(inputId: key, ownerId: owner, choices: choices, sourceDraftId: sourceDraftID)
        }
    }

    func didCommitFirstTurn(_ id: UUID) {
        submittedTargets.removeValue(forKey: id)
        poll(force: true)
    }

    func trackExecutionCreation(_ submission: String, input: UUID?, runtime: String,
                                complete: @escaping () -> Void) -> (ConversationSummary) -> Void {
        let ticket = ComposerExecutionSubmission(submissionId: submission,
            inputId: input?.uuidString.lowercased() ?? "", ownerId: ownerID ?? "", runtimeId: runtime)
        if input != nil { executionConfirmations[submission] = ExecutionConfirmation(ticket: ticket, complete: complete) }
        return { [weak self] identity in
            guard ticket.confirm(conversationId: identity.id, runtimeId: identity.runtimeId) else { return }
            self?.executionConfirmations[submission] = nil
            complete()
        }
    }

    func recoverExecutionCreation(_ creation: ComposerCreation) {
        guard let submission = creation.submissionId, let confirmation = executionConfirmations[submission],
              confirmation.ticket.recover(creation: creation) else { return }
        executionConfirmations[submission] = nil
        confirmation.complete()
    }

    func cancelExecutionCreation(_ submission: String) { executionConfirmations[submission] = nil }

    func inputID(for conversationID: String) -> UUID? {
        guard let context = context(conversationID) else { return nil }
        if worker == nil { return previewBindings[context] }
        if let pending = optimisticBindings[context] { return pending.inputID }
        guard let key = state?.bindings.first(where: { $0.context == context })?.inputId else { return nil }
        return UUID(uuidString: key)
    }
    func isBoundElsewhere(_ inputID: UUID, than conversationID: String) -> Bool {
        guard let context = context(conversationID) else { return false }
        guard worker != nil else { return previewBindings.contains { $0.key != context && $0.value == inputID } }
        func elsewhere(_ other: ComposerContextKey) -> Bool { other != context && !isCreationTransfer(inputID, between: context, and: other) }
        if optimisticBindings.contains(where: { $0.value.inputID == inputID && elsewhere($0.key) }) { return true }
        return state?.bindings.contains { binding in
            UUID(uuidString: binding.inputId) == inputID && optimisticBindings[binding.context] == nil && elsewhere(binding.context)
        } == true
    }
    func isCreationTransfer(_ inputID: UUID, between first: String, and second: String) -> Bool {
        guard let first = context(first), let second = context(second) else { return false }
        return isCreationTransfer(inputID, between: first, and: second)
    }
    private func isCreationTransfer(_ inputID: UUID, between first: ComposerContextKey, and second: ComposerContextKey) -> Bool {
        func isDraft(_ context: ComposerContextKey) -> Bool {
            switch context {
            case .newConversation: true
            case .conversation(_, let id): ConversationStore.isDraftConversation(id)
            }
        }
        func isCreated(_ context: ComposerContextKey) -> Bool {
            guard case .conversation(let owner, let id) = context else { return false }
            return owner == ownerID && promotions[id]?.inputID == inputID
                || state?.creations.contains { $0.ownerId == owner && $0.conversationId == id && UUID(uuidString: $0.inputId) == inputID } == true
        }
        return isDraft(first) && isCreated(second) || isDraft(second) && isCreated(first)
    }
    func isCodexDraft(_ id: UUID) -> Bool {
        !isDirty(id) && state?.drafts.contains { UUID(uuidString: $0.inputId) == id && $0.source == .codex } == true
    }
    func draft(_ id: UUID) -> SavedComposerDraft? {
        if let original = staged[id], !original.typed { return .init(text: "", attachments: []) }
        return dirty[id] ?? contents[id]
    }
    var attachmentProblems: [ComposerAttachmentProblem] { state.map { composerAttachmentProblems(state: $0) } ?? [] }
    func attachmentDeliveryIssue(for id: UUID, urls: [URL]) -> String? {
        guard let worker, let input = state?.inputs.first(where: { UUID(uuidString: $0.id) == id }) else { return nil }
        for file in input.content.attachments {
            if let issue = file.deliveryIssue, urls.contains(worker.cacheURL(file)) { return L10n.text("{0}：{1}", file.name, L10n.diagnostic(issue)) }
        }
        return nil
    }
    func isDirty(_ id: UUID) -> Bool { dirty[id] != nil }
    func pendingBinding(_ conversationID: String) -> SavedComposerBinding? { context(conversationID).flatMap { optimisticBindings[$0] } }
    var pendingPromotions: [String: SavedComposerPromotion] { promotions }
    func restoreBinding(_ conversationID: String, value: SavedComposerBinding) {
        guard let context = context(conversationID) else { return }
        optimisticBindings[context] = value
    }
    func restorePromotion(_ conversationID: String, value: SavedComposerPromotion) { promotions[conversationID] = value }
    func revision(_ id: UUID) -> UInt64? { isDirty(id) ? baselines[id] : state?.inputs.first { UUID(uuidString: $0.id) == id }?.revision }
    func issue(for id: UUID, in conversationID: String?, allowOffline: Bool = false) -> String? {
        guard worker != nil else { return nil }
        guard state != nil else { return L10n.text("正在恢复输入") }
        guard available || allowOffline else { return L10n.text("输入尚未同步，可继续编辑") }
        if let context = conversationID.flatMap({ self.context($0) }),
           failedBindings.contains(context), optimisticBindings[context]?.inputID == id {
            return L10n.text("输入关联已更新，当前输入已保留")
        }
        guard state?.inputs.contains(where: { UUID(uuidString: $0.id) == id }) == true else { return L10n.text("正在同步输入") }
        return nil
    }
    func restorePending(_ id: UUID, draft: SavedComposerDraft, revision: UInt64?) {
        guard dirty[id] == nil else { return }
        dirty[id] = draft; baselines[id] = revision
        saveNow(id, draft: draft)
    }

    func resumePolling() { pollBackoff.succeeded() }

    func poll(force: Bool = false) {
        guard let worker, force || (pollBackoff.ready && Date().timeIntervalSince(lastPoll) > 0.6) else { return }
        if pollPending {
            if force { forcePollPending = true }
            return
        }
        pollPending = true; lastPoll = Date()
        worker.performProblemWork { [weak self] in
            let result = Result { try worker.poll(force: force) }
            ProblemWork.complete {
                guard let self else { return }
                self.pollPending = false
                let refresh = self.forcePollPending
                self.forcePollPending = false
                switch result {
                case .success(let result):
                    self.device?.clearActivityProblem("composer-poll")
                    self.pollBackoff.succeeded()
                    let changed = self.state?.revision != result.state.revision || !self.available
                    self.apply(result)
                    if force || changed { Array(self.submissionReads.keys).forEach { self.readSubmission($0) } }
                    if force { self.changes.send() }
                case .failure(let error):
                    self.pollBackoff.failed()
                    self.available = false; self.changes.send()
                    if force { self.device?.recordProblem(error, source: L10n.text("读取共享输入"), activityKey: "composer-poll", presentWindow: false) }
                }
                if refresh { self.poll(force: true) }
            }
        }
    }

    private func apply(_ result: ComposerInputSnapshot) {
        if let state, result.state.revision < state.revision { return }
        let previous = state
        let wasAvailable = available
        available = true
        state = result.state; contents = result.drafts
        if ownerID == nil { ownerID = result.ownerID }
        if !executionConfirmations.isEmpty {
            for creation in result.state.creations { recoverExecutionCreation(creation) }
        }
        if !deferred.isEmpty { let waiting = deferred; deferred.removeAll(); waiting.forEach { $0() } }
        if previous != state || !wasAvailable { changes.send() }
        for id in Array(saveFailures) {
            guard staged[id] == nil, let draft = dirty[id] else { continue }
            if result.drafts[id] == draft {
                dirty[id] = nil; baselines[id] = nil; saveFailures.remove(id); changes.send()
            } else {
                saveFailures.remove(id); saveNow(id, draft: draft)
            }
        }
        for context in Array(targetFailures) {
            guard let pending = targetDirty[context], let received = result.state.targets.first(where: { $0.context == context }) else { continue }
            if normalizeComposerTargetChoices(choices: received.choices) == normalizeComposerTargetChoices(choices: pending.choices) { targetDirty[context] = nil; targetFailures.remove(context); changes.send() }
            else if received.revision == pending.revision {
                targetFailures.remove(context)
                saveTarget(composerContextConversationId(context: context), choices: pending.choices)
            }
        }
        retryAssociations()
    }

    func ensure(_ conversationID: String, model: ComposerModel, completion: @escaping (UUID) -> Void) {
        guard let worker else {
            guard let context = context(conversationID) else { completion(model.id); return }
            let id = previewBindings[context] ?? model.id
            previewBindings[context] = id
            if contents[id] == nil { contents[id] = model.savedDraft }
            completion(id); return
        }
        guard let context = context(conversationID) else {
            if ownerID == nil {
                deferred.append { [weak self, weak model] in if let self, let model { self.ensure(conversationID, model: model, completion: completion) } }
                poll(force: true)
            }
            return
        }
        if legacyBlankContexts.remove(conversationID) != nil, model.savedDraft.text.isEmpty, model.attachments.isEmpty,
           let previous = inputID(for: ConversationStore.legacyNewConversationID),
           let saved = draft(previous) {
            model.restoreSavedDraft(saved)
        }
        let seed = model.savedDraft
        let id = model.id
        worker.performProblemWork { [weak self] in
            let result = Result {
                let updated = try worker.perform(.ensure(context: context, inputId: id.uuidString.lowercased(), seed: worker.content(seed)))
                return (snapshot: updated, baseline: worker.acknowledgedRevision(of: id))
            }
            ProblemWork.complete {
                guard let self else { return }
                switch result {
                case .success(let acknowledged):
                    let result = acknowledged.snapshot
                    if result.state.bindings.contains(where: { $0.context == context && $0.inputId == id.uuidString.lowercased() }), self.dirty[id] != nil, self.baselines[id] == nil { self.baselines[id] = acknowledged.baseline }
                    self.apply(result)
                    if let key = result.state.bindings.first(where: { $0.context == context })?.inputId, let resolved = UUID(uuidString: key) { completion(resolved) }
                case .failure(let error): self.device?.recordProblem(error, source: L10n.text("恢复共享输入"), presentWindow: false)
                }
            }
        }
    }

    func save(_ id: UUID, draft: SavedComposerDraft) {
        guard worker != nil else { contents[id] = draft; changes.send(); return }
        if dirty[id] == nil { baselines[id] = state?.inputs.first { UUID(uuidString: $0.id) == id }?.revision }
        dirty[id] = draft
        if staged[id] != nil { staged[id]?.typed = true; return }
        scheduled[id]?.cancel()
        let work = DispatchWorkItem { [weak self] in self?.saveNow(id, draft: draft) }
        scheduled[id] = work
        DispatchQueue.main.asyncAfter(deadline: .now() + 0.25, execute: work)
    }
    func flushScheduledSave(for id: UUID) {
        guard scheduled[id] != nil, let draft = dirty[id] else { return }
        saveNow(id, draft: draft)
    }
    private func saveNow(_ id: UUID, draft: SavedComposerDraft) {
        scheduled.removeValue(forKey: id)?.cancel()
        guard let worker else { contents[id] = draft; return }
        if dirty[id] == nil { baselines[id] = state?.inputs.first { UUID(uuidString: $0.id) == id }?.revision }
        dirty[id] = draft
        let observed = baselines[id]
        worker.performProblemWork { [weak self] in
            let result = Result { try worker.save(id: id, observed: observed, draft: draft) }
            ProblemWork.complete {
                guard let self else { return }
                switch result {
                case .success(let result):
                    self.device?.clearActivityProblem("composer-save:\(id.uuidString)")
                    self.saveFailures.remove(id)
                    if self.dirty[id] == draft { self.dirty[id] = nil; self.baselines[id] = nil }
                    self.apply(result)
                    self.changes.send()
                case .failure(let error): self.saveFailures.insert(id); self.available = false; self.changes.send(); self.device?.recordProblem(error, source: L10n.text("同步输入"), activityKey: "composer-save:\(id.uuidString)", presentWindow: false)
                }
            }
        }
    }

    func beginNavigation(_ conversationID: String) {
        guard let context = context(conversationID), failedBindings.remove(context) != nil else { return }
        optimisticBindings[context] = nil
    }
    func selectDraft(_ inputID: String, in conversationID: String) {
        guard let worker, let context = context(conversationID) else { return }
        run(worker, .selectDraft(context: context, inputId: inputID))
    }
    func bind(_ conversationID: String, input: ComposerModel) {
        guard let context = context(conversationID) else {
            if ownerID == nil {
                deferred.append { [weak self, weak input] in if let self, let input { self.bind(conversationID, input: input) } }
                poll(force: true)
            }
            return
        }
        guard worker != nil else {
            previewBindings[context] = input.id; contents[input.id] = input.savedDraft; changes.send(); return
        }
        let binding = state?.bindings.first { $0.context == context }
        if optimisticBindings[context] == nil, binding?.inputId == input.id.uuidString.lowercased() {
            if draft(input.id) != input.savedDraft { saveNow(input.id, draft: input.savedDraft) }
            else { flushScheduledSave(for: input.id) }
            return
        }
        failedBindings.remove(context)
        optimisticBindings[context] = .init(inputID: input.id, revision: binding?.revision)
        saveNow(input.id, draft: input.savedDraft)
    }
    func promote(_ model: ComposerModel, to conversationID: String, runtimeID: String) {
        guard worker != nil, ownerID != nil else { return }
        promotions[conversationID] = .init(inputID: model.id, runtimeID: runtimeID, choices: submittedTargets.removeValue(forKey: model.id))
        saveNow(model.id, draft: model.savedDraft)
        retryAssociations()
    }
    private func retryAssociations() {
        guard available, let worker, let ownerID else { return }
        var changedBindingStatus = false
        for (context, pending) in optimisticBindings where !runningBindings.contains(context) {
            let binding = state?.bindings.first { $0.context == context }
            let inputID = pending.inputID.uuidString.lowercased()
            if binding?.inputId == inputID {
                optimisticBindings[context] = nil
                failedBindings.remove(context)
                changedBindingStatus = true
                continue
            }
            guard dirty[pending.inputID] == nil, !saveFailures.contains(pending.inputID) else { continue }
            if binding?.revision == pending.revision,
               state?.inputs.contains(where: { UUID(uuidString: $0.id) == pending.inputID }) == true {
                run(worker, .bind(context: context, inputId: inputID, expectedRevision: pending.revision))
            } else if failedBindings.insert(context).inserted {
                changedBindingStatus = true
            }
        }
        if changedBindingStatus { changes.send() }
        for (conversation, promotion) in promotions where dirty[promotion.inputID] == nil {
            if state?.inputs.contains(where: { UUID(uuidString: $0.id) == promotion.inputID }) == true { run(worker, .promote(inputId: promotion.inputID.uuidString.lowercased(), ownerId: ownerID, conversationId: conversation, runtimeId: promotion.runtimeID)) }
        }
    }
    private func run(_ worker: ComposerInputWorker, _ operation: ComposerInputOperation) {
        if case .bind(let context, _, _) = operation { guard runningBindings.insert(context).inserted else { return } }
        if case .promote(_, _, let conversation, _) = operation { guard runningPromotions.insert(conversation).inserted else { return } }
        let promotionSeed: ComposerTargetChoices?
        if case .promote(_, _, let conversation, _) = operation { promotionSeed = promotions[conversation]?.choices } else { promotionSeed = nil }
        worker.performProblemWork { [weak self] in
            let result = Result { try worker.perform(operation, promotionChoices: promotionSeed) }
            ProblemWork.complete {
                guard let self else { return }
                if case .bind(let context, _, _) = operation { self.runningBindings.remove(context) }
                if case .promote(_, _, let conversation, _) = operation { self.runningPromotions.remove(conversation) }
                switch result {
                case .success(let result):
                    if case .bind(let context, let id, let expected) = operation {
                        if self.optimisticBindings[context]?.inputID.uuidString.lowercased() == id { self.optimisticBindings[context] = nil; self.failedBindings.remove(context) }
                        else if self.optimisticBindings[context]?.revision == expected { self.optimisticBindings[context]?.revision = result.state.bindings.first { $0.context == context }?.revision }
                    }
                    if case .promote(let id, _, let conversation, _) = operation, self.promotions[conversation]?.inputID.uuidString.lowercased() == id { self.promotions[conversation] = nil }
                    self.apply(result)
                    self.changes.send()
                case .failure(let error):
                    if case .bind(let context, _, _) = operation { self.failedBindings.insert(context) }
                    self.available = false; self.changes.send(); self.device?.recordProblem(error, source: L10n.text("更新输入关联"), presentWindow: false)
                }
            }
        }
    }
    func flush(_ completion: @escaping () -> Void) {
        guard let worker else { completion(); return }
        for (id, draft) in dirty { saveNow(id, draft: draft) }
        drain(worker, passes: 3, completion: completion)
    }
    private func drain(_ worker: ComposerInputWorker, passes: Int, completion: @escaping () -> Void) {
        worker.performProblemWork { [weak self] in
            ProblemWork.complete {
                guard let self else { completion(); return }
                self.retryAssociations()
                if passes > 0 && (!self.runningBindings.isEmpty || !self.runningPromotions.isEmpty) {
                    self.drain(worker, passes: passes - 1, completion: completion)
                } else { completion() }
            }
        }
    }
}
