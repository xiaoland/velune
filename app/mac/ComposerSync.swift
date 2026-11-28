import Foundation
import Combine
import VeluneBindings

struct SavedComposerBinding: Codable, Equatable { var inputID: UUID; var revision: UInt64? }

struct SavedComposerPromotion: Codable, Equatable { var inputID: UUID; var runtimeID: String; var choices: ComposerTargetChoices? = nil }
struct SavedComposerTarget: Codable, Equatable { var choices: ComposerTargetChoices; var revision: UInt64? }


// A normal local edit may follow its own preceding write. An accepted edit
// keeps its captured revision, while a fork seeds a new continuing target.
private enum TargetWritePolicy {
    case followLocalEdits, capturedRevision, initializeFork
}

/// Serial I/O for a shared directory. A window never becomes its storage owner.
private final class ComposerInputWorker: @unchecked Sendable {
    let transport: Transport
    let queue = DispatchQueue(label: "local.velune.composer-inputs", qos: .userInitiated)
    private var state: ComposerInputState?
    private var executionOwnerID: String?
    private var prepared: [UUID: SavedComposerDraft] = [:]
    private var lastWrites: [String: UInt64] = [:]
    private var lastTargetWrites: [ComposerContextKey: UInt64] = [:]
    private var attachments: [String: ComposerAttachment] = [:]
    private var sourceVersions: [String: (Date?, Int?)] = [:]
    init(transport: Transport) { self.transport = transport }

    private func cacheURL(_ attachment: ComposerAttachment) -> URL {
        transport.stateDirectory.appendingPathComponent("composer-cache", isDirectory: true)
            .appendingPathComponent(attachment.id, isDirectory: true).appendingPathComponent(attachment.name)
    }

    func content(_ draft: SavedComposerDraft) throws -> ComposerInputContent {
        var seen: Set<String> = []
        let files = try draft.attachments.map { url -> ComposerAttachment in
            if let reference = attachments[url.path], !FileManager.default.isReadableFile(atPath: url.path) { return reference }
            let version = try url.resourceValues(forKeys: [.contentModificationDateKey, .fileSizeKey])
            if let reference = attachments[url.path], let previous = sourceVersions[url.path], previous.0 == version.contentModificationDate, previous.1 == version.fileSize { return reference }
            let bytes = try Data(contentsOf: url)
            let reference = try transport.uploadComposerAttachment(name: url.lastPathComponent, bytes: bytes)
            attachments[url.path] = reference
            sourceVersions[url.path] = (version.contentModificationDate, version.fileSize)
            let cache = cacheURL(reference)
            try FileManager.default.createDirectory(at: cache.deletingLastPathComponent(), withIntermediateDirectories: true)
            try bytes.write(to: cache, options: .atomic)
            attachments[cache.path] = reference
            let cachedVersion = try cache.resourceValues(forKeys: [.contentModificationDateKey, .fileSizeKey])
            sourceVersions[cache.path] = (cachedVersion.contentModificationDate, cachedVersion.fileSize)
            return reference
        }.filter { seen.insert($0.id).inserted }
        return ComposerInputContent(text: draft.text, attachments: files)
    }

    func perform(_ operation: ComposerInputOperation, promotionChoices: ComposerTargetChoices? = nil) throws -> (ComposerInputState, [UUID: SavedComposerDraft], String) {
        if executionOwnerID == nil { executionOwnerID = try transport.composerOwnerID() }
        let previous = state
        let update: ComposerInputUpdate
        let targetSeed: (ComposerContextKey, ComposerTargetChoices)?
        if case .promote(let input, let owner, let conversation, let runtime) = operation {
            let promotion = ComposerPromotion(inputId: input, ownerId: owner, conversationId: conversation, runtimeId: runtime, choices: promotionChoices)
            update = try transport.promoteComposerInput(promotion, sinceRevision: previous?.revision)
            targetSeed = promotionChoices.map { (.conversation(ownerId: owner, conversationId: conversation), $0) }
        } else {
            update = try transport.composerInputs(operation)
            if case .ensureTarget(let context, let seed) = operation { targetSeed = (context, seed) } else { targetSeed = nil }
        }
        if update.state == nil, let state { return (state, prepared, executionOwnerID!) }
        guard let result = update.state else { throw TransportError.rejected("共享输入返回了无效修订") }
        state = result
        if case .ensure(_, let id, let seed) = operation,
           let input = result.inputs.first(where: { $0.id.caseInsensitiveCompare(id) == .orderedSame }) {
            let old = previous?.inputs.first { $0.id.caseInsensitiveCompare(id) == .orderedSame }
            if old == nil && input.revision == 1 || old?.revision == 1 && old?.content == ComposerInputContent(text: "", attachments: []) && input.revision == 2 && input.content == seed { lastWrites[id] = input.revision }
        }
        var contents: [UUID: SavedComposerDraft] = [:]
        for input in result.inputs {
            guard let id = UUID(uuidString: input.id) else { throw TransportError.rejected("输入记录的身份无效") }
            let urls = input.content.attachments.map { attachment -> URL in
                let url = cacheURL(attachment)
                attachments[url.path] = attachment
                if !FileManager.default.fileExists(atPath: url.path) {
                    // A missing blob must not prevent recovering the text and choices.
                    // Keep the reference visible so it can be retried or removed.
                    _ = try? { () throws -> Void in
                        let bytes = try transport.readComposerAttachment(attachment.id)
                        try FileManager.default.createDirectory(at: url.deletingLastPathComponent(), withIntermediateDirectories: true)
                        try bytes.write(to: url, options: .atomic)
                    }()
                }
                if let version = try? url.resourceValues(forKeys: [.contentModificationDateKey, .fileSizeKey]) {
                    sourceVersions[url.path] = (version.contentModificationDate, version.fileSize)
                }
                return url
            }
            contents[id] = SavedComposerDraft(text: input.content.text, attachments: urls)
        }
        if let (context, seed) = targetSeed,
           let target = result.targets.first(where: { $0.context == context }), target.choices == seed,
           previous?.targets.first(where: { $0.context == context }) == nil || previous?.targets.first(where: { $0.context == context })?.choices == ComposerTargetChoices(runtimeId: nil, runtimeOwnerId: nil, choices: [], choiceEdited: false) {
            lastTargetWrites[context] = target.revision
        }
        prepared = contents
        return (result, contents, executionOwnerID!)
    }
    func poll(force: Bool) throws -> (ComposerInputState, [UUID: SavedComposerDraft], String) { try perform(.read(sinceRevision: force ? nil : state?.revision)) }

    func acknowledgedRevision(of id: UUID) -> UInt64? {
        let key = id.uuidString.lowercased()
        let revision = state?.inputs.first { $0.id == key }?.revision
        return lastWrites[key] == revision ? revision : nil
    }
    func save(id: UUID, observed: UInt64?, draft: SavedComposerDraft) throws -> (ComposerInputState, [UUID: SavedComposerDraft], String) {
        let key = id.uuidString.lowercased()
        let current = state?.inputs.first { $0.id.caseInsensitiveCompare(key) == .orderedSame }?.revision
        // Consecutive local keystrokes may have been queued before the prior acknowledgement.
        let expected = current != nil && lastWrites[key] == current ? current : observed
        let result = try perform(.save(inputId: key, expectedRevision: expected, content: content(draft)))
        lastWrites[key] = result.0.inputs.first { $0.id.caseInsensitiveCompare(key) == .orderedSame }?.revision
        return result
    }
    func saveTarget(context: ComposerContextKey, observed: UInt64?, choices: ComposerTargetChoices, policy: TargetWritePolicy) throws -> (ComposerInputState, [UUID: SavedComposerDraft], String) {
        if policy == .initializeFork {
            // Showing the new fork can have already prepared its revision-one
            // default. Core seeds that default and preserves any real choice.
            let seeded = try perform(.ensureTarget(context: context, seed: choices))
            if seeded.0.targets.first(where: { $0.context == context })?.choices == choices { return seeded }
            // A competing choice still goes through the original missing-record
            // CAS; it must remain a visible conflict and retain the local edit.
        }
        let current = state?.targets.first { $0.context == context }?.revision
        let expected = policy == .followLocalEdits && current != nil && lastTargetWrites[context] == current ? current : observed
        let result = try perform(.saveTarget(context: context, expectedRevision: expected, choices: choices))
        lastTargetWrites[context] = result.0.targets.first { $0.context == context }?.revision
        return result
    }

}

/// Content and context bindings synchronize; each window keeps its own navigation cursor.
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
    private var baselines: [UUID: UInt64] = [:]
    private var saveFailures: Set<UUID> = []
    private var available = false
    private var scheduled: [UUID: DispatchWorkItem] = [:]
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
        // `tab:` names a window tab with nothing loaded; it never reaches the core.
        guard !conversationID.hasPrefix("tab:") else { return nil }
        return composerContextKey(ownerId: ownerID, conversationId: conversationID)
    }
    /// Upgrade a restored old blank tab without deleting its global source.
    /// Wait for the authority before deciding whether there is a target to keep.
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
    /// Preparation reports authority facts; it never acknowledges a different
    /// local edit or changes the CAS baseline captured when that edit began.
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
        // The facade observes this target, not a replacement directory. Keep
        // the observed directory revision so the next poll still reads it.
        if state != directory {
            state = directory
            changes.send()
        }
    }
    func targetIssue(for conversationID: String) -> String? {
        guard worker != nil else { return nil }
        guard let context = context(conversationID), state != nil else { return "正在恢复目标执行配置" }
        guard available else { return "目标执行配置尚未同步" }
        if targetFailures.contains(context) { return "执行配置未同步；重新选择运行时或模型以采用当前配置" }
        guard targetChoices(for: conversationID) != nil else { return "正在恢复目标执行配置" }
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
        // Only a new explicit choice can accept the latest observed target.
        // Reconnect, restoration and queued retries keep their original CAS.
        let baseline: UInt64?
        if userEdit { baseline = latest }
        else if let pending = targetDirty[context] { baseline = pending.revision }
        else { baseline = latest }
        saveTarget(context: context, choices: choices, baseline: baseline, policy: userEdit ? .followLocalEdits : .capturedRevision, worker: worker)
    }
    /// Editing has already sent its turn. Preserve the pre-send CAS baseline:
    /// a concurrent choice must remain a visible configuration conflict, never
    /// turn a successful message into an apparent failed send.
    func saveEditedTarget(_ conversationID: String, choices: ComposerTargetChoices, expectedRevision: UInt64?, placement: EditPlacement = .inPlace) {
        guard let context = context(conversationID) else { return }
        let choices = normalizeComposerTargetChoices(choices: choices)
        guard let worker else { previewTargets[context] = choices; changes.send(); return }
        saveTarget(context: context, choices: choices, baseline: placement == .fork ? nil : expectedRevision,
                   policy: placement == .fork ? .initializeFork : .capturedRevision, worker: worker)
    }
    private func saveTarget(context: ComposerContextKey, choices: ComposerTargetChoices, baseline: UInt64?, policy: TargetWritePolicy, worker: ComposerInputWorker) {
        targetDirty[context] = .init(choices: choices, revision: baseline)
        changes.send()
        worker.queue.async { [weak self] in
            let result = Result { try worker.saveTarget(context: context, observed: baseline, choices: choices, policy: policy) }
            DispatchQueue.main.async {
                guard let self else { return }
                switch result {
                case .success(let value):
                    self.targetFailures.remove(context)
                    if self.targetDirty[context]?.choices == choices { self.targetDirty[context] = nil }
                    self.apply(value); self.changes.send()
                case .failure(let error): self.targetFailures.insert(context); self.changes.send(); self.device?.recordProblem(error, source: "同步目标执行配置")
                }
            }
        }
    }
    func captureTarget(_ id: UUID, choices: ComposerTargetChoices) { submittedTargets[id] = choices }
    func inputID(for conversationID: String) -> UUID? {
        guard let context = context(conversationID) else { return nil }
        if worker == nil { return previewBindings[context] }
        if let pending = optimisticBindings[context] { return pending.inputID }
        guard let key = state?.bindings.first(where: { $0.context == context })?.inputId else { return nil }
        return UUID(uuidString: key)
    }
    /// Same-context views share content; distinct contexts keep independent drafts.
    /// Include pending bindings so navigation cannot join them again before I/O finishes.
    func isBoundElsewhere(_ inputID: UUID, than conversationID: String) -> Bool {
        guard let context = context(conversationID) else { return false }
        guard worker != nil else { return previewBindings.contains { $0.key != context && $0.value == inputID } }
        // One pass over each: a pending binding stands for its context in place of the saved one.
        // Menus and every composer ask this as the window changes, over hundreds of saved bindings.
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
    func draft(_ id: UUID) -> SavedComposerDraft? { dirty[id] ?? contents[id] }
    func isDirty(_ id: UUID) -> Bool { dirty[id] != nil }
    func pendingBinding(_ conversationID: String) -> SavedComposerBinding? { context(conversationID).flatMap { optimisticBindings[$0] } }
    var pendingPromotions: [String: SavedComposerPromotion] { promotions }
    func restoreBinding(_ conversationID: String, value: SavedComposerBinding) {
        guard let context = context(conversationID) else { return }
        optimisticBindings[context] = value
    }
    func restorePromotion(_ conversationID: String, value: SavedComposerPromotion) { promotions[conversationID] = value }
    func revision(_ id: UUID) -> UInt64? { isDirty(id) ? baselines[id] : state?.inputs.first { UUID(uuidString: $0.id) == id }?.revision }
    func issue(for id: UUID) -> String? {
        guard worker != nil else { return nil }
        guard state != nil else { return "正在恢复输入" }
        guard available else { return "输入尚未同步，可继续编辑" }
        guard !failedBindings.contains(where: { optimisticBindings[$0]?.inputID == id }) else { return "输入关联已更新，当前输入已保留" }
        guard !saveFailures.contains(id) else { return "输入同步失败，未发送内容已保留" }
        guard state?.inputs.contains(where: { UUID(uuidString: $0.id) == id }) == true else { return "正在同步输入" }
        return nil
    }
    func restorePending(_ id: UUID, draft: SavedComposerDraft, revision: UInt64?) {
        guard dirty[id] == nil else { return }
        dirty[id] = draft; baselines[id] = revision
        saveNow(id, draft: draft)
    }

    /// A reconnected device is read at once instead of after its failure backoff.
    func resumePolling() { pollBackoff.succeeded() }

    func poll(force: Bool = false) {
        guard let worker, force || (pollBackoff.ready && Date().timeIntervalSince(lastPoll) > 0.6) else { return }
        if pollPending {
            if force { forcePollPending = true }
            return
        }
        pollPending = true; lastPoll = Date()
        worker.queue.async { [weak self] in
            let result = Result { try worker.poll(force: force) }
            DispatchQueue.main.async {
                guard let self else { return }
                self.pollPending = false
                let refresh = self.forcePollPending
                self.forcePollPending = false
                switch result {
                case .success(let result): self.pollBackoff.succeeded(); self.apply(result); if force { self.changes.send() }
                case .failure(let error):
                    self.pollBackoff.failed()
                    self.available = false; self.changes.send()
                    if force { self.device?.recordProblem(error, source: "读取共享输入") }
                }
                if refresh { self.poll(force: true) }
            }
        }
    }

    private func apply(_ result: (ComposerInputState, [UUID: SavedComposerDraft], String)) {
        let previous = state
        let wasAvailable = available
        available = true
        state = result.0; contents = result.1
        if ownerID == nil { ownerID = result.2 }
        // Bind restored copies before publishing the first authoritative state;
        // otherwise synchronization can adopt the old aliases over those copies.
        if !deferred.isEmpty { let waiting = deferred; deferred.removeAll(); waiting.forEach { $0() } }
        if previous != state || !wasAvailable { changes.send() }
        // Reconnect can acknowledge a write whose response was lost, or retry
        // the same baseline. A newer, different revision is never overwritten.
        for id in Array(saveFailures) {
            guard let draft = dirty[id] else { continue }
            if result.1[id] == draft {
                dirty[id] = nil; baselines[id] = nil; saveFailures.remove(id); changes.send()
            } else if result.0.inputs.first(where: { UUID(uuidString: $0.id) == id })?.revision == baselines[id] {
                saveFailures.remove(id); saveNow(id, draft: draft)
            }
        }
        for context in Array(targetFailures) {
            guard let pending = targetDirty[context], let received = result.0.targets.first(where: { $0.context == context }) else { continue }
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
        worker.queue.async { [weak self] in
            let result = Result {
                let updated = try worker.perform(.ensure(context: context, inputId: id.uuidString.lowercased(), seed: worker.content(seed)))
                return (updated, worker.acknowledgedRevision(of: id))
            }
            DispatchQueue.main.async {
                guard let self else { return }
                switch result {
                case .success(let acknowledged):
                    let result = acknowledged.0
                    if result.0.bindings.contains(where: { $0.context == context && $0.inputId == id.uuidString.lowercased() }), self.dirty[id] != nil, self.baselines[id] == nil { self.baselines[id] = acknowledged.1 }
                    self.apply(result)
                    if let key = result.0.bindings.first(where: { $0.context == context })?.inputId, let resolved = UUID(uuidString: key) { completion(resolved) }
                case .failure(let error): self.device?.recordProblem(error, source: "恢复共享输入")
                }
            }
        }
    }

    func save(_ id: UUID, draft: SavedComposerDraft) {
        guard worker != nil else { contents[id] = draft; changes.send(); return }
        if dirty[id] == nil { baselines[id] = state?.inputs.first { UUID(uuidString: $0.id) == id }?.revision }
        dirty[id] = draft
        scheduled[id]?.cancel()
        let work = DispatchWorkItem { [weak self] in self?.saveNow(id, draft: draft) }
        scheduled[id] = work
        DispatchQueue.main.asyncAfter(deadline: .now() + 0.25, execute: work)
    }
    private func saveNow(_ id: UUID, draft: SavedComposerDraft) {
        scheduled.removeValue(forKey: id)?.cancel()
        guard let worker else { contents[id] = draft; return }
        if dirty[id] == nil { baselines[id] = state?.inputs.first { UUID(uuidString: $0.id) == id }?.revision }
        dirty[id] = draft
        let observed = baselines[id]
        worker.queue.async { [weak self] in
            let result = Result { try worker.save(id: id, observed: observed, draft: draft) }
            DispatchQueue.main.async {
                guard let self else { return }
                switch result {
                case .success(let result):
                    self.saveFailures.remove(id)
                    if self.dirty[id] == draft { self.dirty[id] = nil; self.baselines[id] = nil }
                    self.apply(result)
                    self.changes.send()
                case .failure(let error): self.saveFailures.insert(id); self.available = false; self.changes.send(); self.device?.recordProblem(error, source: "同步输入")
                }
            }
        }
    }

    func beginNavigation(_ conversationID: String) {
        guard let context = context(conversationID), failedBindings.remove(context) != nil else { return }
        optimisticBindings[context] = nil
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
        failedBindings.remove(context)
        optimisticBindings[context] = .init(inputID: input.id, revision: state?.bindings.first(where: { $0.context == context })?.revision)
        saveNow(input.id, draft: input.savedDraft)
    }
    /// A sent first message consumes the global new-conversation input: the
    /// entry immediately takes the next empty input (choices kept), so a
    /// draft tab met while the creation is in flight resolves the fresh one
    /// and cannot follow the sent input's conversation when creation lands.
    /// Nothing happens when the entry does not point at `sent` (a borrowed
    /// input leaves the global new entry alone).
    func consumeNewConversationInput(_ sent: ComposerModel) {
        let draftID = ConversationStore.legacyNewConversationID
        guard inputID(for: draftID) == sent.id else { return }
        let fresh = ComposerModel()
        bind(draftID, input: fresh)
    }
    /// A failed first send hands the consumed input back to the global new
    /// entry — only while the entry's fresh input is still untouched; with
    /// newer content in it, the consumed input stays kept (保留的输入)
    /// rather than replacing that work.
    func restoreConsumedNewConversationInput(_ consumed: ComposerModel, whileCreating store: ConversationStore, createdConversationID: String? = nil) {
        // A closed/navigated Store may still look unsent. The operation's
        // created receipt, not that view, owns first-send failure recovery.
        guard createdConversationID == nil, store.isUnsentConversation else { return }
        let draftID = ConversationStore.legacyNewConversationID
        guard let current = inputID(for: draftID), current != consumed.id else { return }
        if let currentDraft = draft(current), !currentDraft.text.isEmpty || !currentDraft.attachments.isEmpty { return }
        bind(draftID, input: consumed)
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
        for (context, pending) in optimisticBindings where dirty[pending.inputID] == nil && !saveFailures.contains(pending.inputID) {
            let binding = state?.bindings.first { $0.context == context }
            if binding?.inputId == pending.inputID.uuidString.lowercased() {
                optimisticBindings[context] = nil; failedBindings.remove(context); changedBindingStatus = true
            } else if binding?.revision == pending.revision, state?.inputs.contains(where: { UUID(uuidString: $0.id) == pending.inputID }) == true {
                run(worker, .bind(context: context, inputId: pending.inputID.uuidString.lowercased(), expectedRevision: pending.revision))
            } else { if failedBindings.insert(context).inserted { changedBindingStatus = true } }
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
        worker.queue.async { [weak self] in
            let result = Result { try worker.perform(operation, promotionChoices: promotionSeed) }
            DispatchQueue.main.async {
                guard let self else { return }
                if case .bind(let context, _, _) = operation { self.runningBindings.remove(context) }
                if case .promote(_, _, let conversation, _) = operation { self.runningPromotions.remove(conversation) }
                switch result {
                case .success(let result):
                    if case .bind(let context, let id, let expected) = operation {
                        if self.optimisticBindings[context]?.inputID.uuidString.lowercased() == id { self.optimisticBindings[context] = nil; self.failedBindings.remove(context) }
                        else if self.optimisticBindings[context]?.revision == expected { self.optimisticBindings[context]?.revision = result.0.bindings.first { $0.context == context }?.revision }
                    }
                    if case .promote(let id, _, let conversation, _) = operation, self.promotions[conversation]?.inputID.uuidString.lowercased() == id { self.promotions[conversation] = nil }
                    self.apply(result)
                    self.changes.send()
                case .failure(let error):
                    if case .bind(let context, _, _) = operation { self.failedBindings.insert(context) }
                    self.available = false; self.changes.send(); self.device?.recordProblem(error, source: "更新输入关联")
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
        worker.queue.async { [weak self] in
            DispatchQueue.main.async {
                guard let self else { completion(); return }
                self.retryAssociations()
                if passes > 0 && (!self.runningBindings.isEmpty || !self.runningPromotions.isEmpty) {
                    self.drain(worker, passes: passes - 1, completion: completion)
                } else { completion() }
            }
        }
    }
}
