import Foundation
import Combine
import VeluneBindings

struct ComposerInputSnapshot: Sendable {
    let state: ComposerInputState
    let drafts: [UUID: SavedComposerDraft]
    let ownerID: String
}

enum TargetWritePolicy {
    case followLocalEdits, capturedRevision
}

final class ComposerInputWorker: @unchecked Sendable {
    private let transport: Transport
    let queue = DispatchQueue(label: "local.velune.composer-inputs", qos: .userInitiated)
    private var state: ComposerInputState?
    private var executionOwnerID: String?
    private var prepared: [UUID: SavedComposerDraft] = [:]
    private var lastWrites: [String: UInt64] = [:]
    private var lastTargetWrites: [ComposerContextKey: UInt64] = [:]
    private var attachments: [String: ComposerAttachment] = [:]
    private var sourceVersions: [String: (Date?, Int?)] = [:]
    private var inFlight: Set<String> = []
    private var checks: Set<String>?
    init(transport: Transport) { self.transport = transport }

    func performProblemWork(_ work: @escaping @Sendable () -> Void) {
        queue.async { [transport] in ProblemWork.run(transport: transport, work) }
    }

    private func resolveOwner() throws -> String {
        if let executionOwnerID { return executionOwnerID }
        let ownerID = try transport.composerOwnerID()
        executionOwnerID = ownerID
        return ownerID
    }

    func cacheURL(_ attachment: ComposerAttachment) -> URL {
        transport.stateDirectory.appendingPathComponent("composer-cache", isDirectory: true)
            .appendingPathComponent(attachment.id, isDirectory: true).appendingPathComponent(attachment.name)
    }

    func content(_ draft: SavedComposerDraft) throws -> ComposerInputContent {
        var seen: Set<String> = []
        let files = try draft.attachments.map { url -> ComposerAttachment in
            if let reference = attachments[url.path], !FileManager.default.isReadableFile(atPath: url.path) { return reference }
            let version = try url.resourceValues(forKeys: [.contentModificationDateKey, .fileSizeKey])
            if let reference = attachments[url.path], let previous = sourceVersions[url.path], previous.0 == version.contentModificationDate, previous.1 == version.fileSize { return reference }
            let limit = composerAttachmentByteLimit()
            let fileSize = UInt64(version.fileSize ?? 0)
            let name = url.lastPathComponent
            let bytes = fileSize > limit ? nil : try Data(contentsOf: url, options: .mappedIfSafe)
            let size = bytes.map { UInt64($0.count) } ?? fileSize
            let reference: ComposerAttachment
            if let bytes, size <= limit {
                reference = try transport.uploadComposerAttachment(name: name, bytes: bytes)
            } else {
                reference = try transport.declareOversizedComposerAttachment(name: name, bytes: size)
            }
            attachments[url.path] = reference
            sourceVersions[url.path] = (version.contentModificationDate, version.fileSize)
            let cache = cacheURL(reference)
            attachments[cache.path] = reference
            guard reference.deliveryIssue == nil, let bytes else { return reference }
            try FileManager.default.createDirectory(at: cache.deletingLastPathComponent(), withIntermediateDirectories: true)
            try bytes.write(to: cache, options: .atomic)
            let cachedVersion = try cache.resourceValues(forKeys: [.contentModificationDateKey, .fileSizeKey])
            sourceVersions[cache.path] = (cachedVersion.contentModificationDate, cachedVersion.fileSize)
            return reference
        }.filter { seen.insert($0.id).inserted }
        return ComposerInputContent(text: draft.text, attachments: files)
    }

    func perform(_ operation: ComposerInputOperation, promotionChoices: ComposerTargetChoices? = nil) throws -> ComposerInputSnapshot {
        let ownerID = try resolveOwner()
        let update: ComposerInputUpdate
        let targetSeed: (ComposerContextKey, ComposerTargetChoices)?
        if case .promote(let input, let owner, let conversation, let runtime) = operation {
            let promotion = ComposerPromotion(inputId: input, ownerId: owner, conversationId: conversation, runtimeId: runtime, choices: promotionChoices)
            update = try transport.promoteComposerInput(promotion, sinceRevision: state?.revision)
            targetSeed = promotionChoices.map { (.conversation(ownerId: owner, conversationId: conversation), $0) }
        } else {
            update = try transport.composerInputs(operation)
            if case .ensureTarget(let context, let seed) = operation { targetSeed = (context, seed) } else { targetSeed = nil }
        }
        return try absorb(update, ownerID: ownerID, from: operation, targetSeed: targetSeed)
    }
    func adopt(_ update: ComposerInputUpdate) throws -> ComposerInputSnapshot {
        let ownerID = try resolveOwner()
        if let state, update.revision <= state.revision { return ComposerInputSnapshot(state: state, drafts: prepared, ownerID: ownerID) }
        return try absorb(update, ownerID: ownerID, from: nil, targetSeed: nil)
    }
    private func absorb(_ update: ComposerInputUpdate, ownerID: String, from operation: ComposerInputOperation?, targetSeed: (ComposerContextKey, ComposerTargetChoices)?) throws -> ComposerInputSnapshot {
        let previous = state
        if update.state == nil, let state { return ComposerInputSnapshot(state: state, drafts: prepared, ownerID: ownerID) }
        guard let result = update.state else { throw TransportError.rejected(L10n.text("共享输入返回了无效修订")) }
        state = result
        if case .ensure(_, let id, let seed)? = operation,
           let input = result.inputs.first(where: { $0.id.caseInsensitiveCompare(id) == .orderedSame }) {
            let old = previous?.inputs.first { $0.id.caseInsensitiveCompare(id) == .orderedSame }
            if old == nil && input.revision == 1 || old?.revision == 1 && old?.content == ComposerInputContent(text: "", attachments: []) && input.revision == 2 && input.content == seed { lastWrites[id] = input.revision }
        }
        var contents: [UUID: SavedComposerDraft] = [:]
        for input in result.inputs {
            guard let id = UUID(uuidString: input.id) else { throw TransportError.rejected(L10n.text("输入记录的身份无效")) }
            let urls = input.content.attachments.map { attachment -> URL in
                let url = cacheURL(attachment)
                attachments[url.path] = attachment
                if attachment.deliveryIssue == nil, !FileManager.default.fileExists(atPath: url.path) {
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
        return ComposerInputSnapshot(state: result, drafts: contents, ownerID: ownerID)
    }
    func poll(force: Bool) throws -> ComposerInputSnapshot {
        let previous = state?.revision
        var result = try perform(.read(sinceRevision: force ? nil : previous))
        if force || result.state.revision != previous {
            for id in try submissionChecks().subtracting(inFlight) {
                result = (try? querySubmission(id).0) ?? result
            }
        }
        return result
    }

    private func submissionChecksURL() throws -> URL {
        let owner = try resolveOwner().utf8.map { String(format: "%02x", $0) }.joined()
        return transport.stateDirectory.appendingPathComponent("composer-submission-checks-\(owner).json")
    }

    private func submissionChecks() throws -> Set<String> {
        if let checks { return checks }
        let url = try submissionChecksURL()
        guard FileManager.default.fileExists(atPath: url.path) else { return [] }
        let loaded = Set(try JSONDecoder().decode([String].self, from: Data(contentsOf: url)))
        checks = loaded
        return loaded
    }

    private func writeSubmissionChecks(_ pending: Set<String>) throws {
        try JSONEncoder().encode(pending.sorted()).write(to: submissionChecksURL(), options: .atomic)
        checks = pending
    }

    func beginSubmissionCheck(_ id: String) throws {
        var pending = try submissionChecks()
        pending.insert(id)
        try writeSubmissionChecks(pending)
        inFlight.insert(id)
    }

    func registerSubmission(_ id: String, input: UUID, in conversationID: String,
                            draft: SavedComposerDraft) throws -> ComposerInputSnapshot {
        let snapshot = try poll(force: false)
        let key = input.uuidString.lowercased()
        guard let context = composerContextKey(ownerId: snapshot.ownerID, conversationId: conversationID),
              let source = snapshot.state.inputs.first(where: { $0.id == key }) else {
            throw TransportError.rejected(L10n.text("输入尚未同步，可继续编辑"))
        }
        let registration = ComposerSubmissionRegistration(submissionId: id, context: context, inputId: key,
                                                             expectedRevision: source.revision, content: try content(draft))
        try beginSubmissionCheck(id)
        return try perform(.registerSubmission(registration: registration))
    }

    func querySubmission(_ id: String) throws -> (ComposerInputSnapshot, ComposerSubmissionReceipt?) {
        inFlight.remove(id)
        let update = try transport.composerInputs(.querySubmission(submissionId: id, original: nil))
        if let status = update.submission?.status, status != .registered, status != .dispatching,
           var pending = try? submissionChecks(), pending.remove(id) != nil {
            try? writeSubmissionChecks(pending)
        }
        return (try adopt(update), update.submission)
    }

    func acknowledgedRevision(of id: UUID) -> UInt64? {
        let key = id.uuidString.lowercased()
        let revision = state?.inputs.first { $0.id == key }?.revision
        return lastWrites[key] == revision ? revision : nil
    }
    func save(id: UUID, observed: UInt64?, draft: SavedComposerDraft) throws -> ComposerInputSnapshot {
        let key = id.uuidString.lowercased()
        let result = try perform(.save(inputId: key, expectedRevision: observed, content: content(draft)))
        lastWrites[key] = nil
        return result
    }
    func settleUnsent(_ id: String, input: UUID, draft: SavedComposerDraft, in conversationID: String) throws -> ComposerInputSnapshot {
        let snapshot = try poll(force: false)
        let key = input.uuidString.lowercased()
        guard let context = composerContextKey(ownerId: snapshot.ownerID, conversationId: conversationID) else {
            throw TransportError.rejected(L10n.text("输入尚未同步，可继续编辑"))
        }
        let revision = snapshot.state.inputs.first { $0.id == key }?.revision ?? 0
        let original = ComposerSubmissionRegistration(submissionId: id, context: context, inputId: key,
                                                         expectedRevision: revision, content: try content(draft))
        return try perform(.querySubmission(submissionId: id, original: original))
    }
    func saveTarget(context: ComposerContextKey, observed: UInt64?, choices: ComposerTargetChoices, policy: TargetWritePolicy) throws -> ComposerInputSnapshot {
        let current = state?.targets.first { $0.context == context }?.revision
        let expected = policy == .followLocalEdits && current != nil && lastTargetWrites[context] == current ? current : observed
        let result = try perform(.saveTarget(context: context, expectedRevision: expected, choices: choices))
        lastTargetWrites[context] = result.state.targets.first { $0.context == context }?.revision
        return result
    }

}
