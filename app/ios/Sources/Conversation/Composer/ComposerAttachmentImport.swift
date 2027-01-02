import Foundation

/// Only the remote attachment is part of ComposerInputContent. Keep local
/// readers on the owning session, including between presentations of its bar.
struct ComposerAttachmentImport: Identifiable {
    enum Payload: Sendable {
        case content(String, Data)
        case oversized(String, UInt64)

        var name: String {
            switch self {
            case .content(let name, _), .oversized(let name, _): name
            }
        }

        func upload(to app: VeluneApplication) throws -> ComposerAttachment {
            switch self {
            case .content(let name, let data) where UInt64(data.count) <= composerAttachmentByteLimit():
                return try app.uploadComposerAttachment(name: name, bytes: data)
            case .content(let name, let data):
                return try app.declareOversizedComposerAttachment(name: name, bytes: UInt64(data.count))
            case .oversized(let name, let bytes):
                return try app.declareOversizedComposerAttachment(name: name, bytes: bytes)
            }
        }
    }

    enum Phase: Equatable {
        case reading, uploading
        case failed(String)

        var issue: String? {
            if case .failed(let detail) = self { return detail }
            return nil
        }
    }

    let id = UUID().uuidString
    var name: String
    var phase = Phase.reading
    var read: @MainActor () async throws -> Payload
}

/// Removing an item also invalidates later completions for it. The original
/// file provider can expire, so a failed upload retries from the payload.
struct AttachmentImports {
    private(set) var items: [ComposerAttachmentImport] = []

    mutating func enqueue(_ item: ComposerAttachmentImport) { items.append(item) }

    mutating func retry(_ id: String) -> ComposerAttachmentImport? {
        guard let index = items.firstIndex(where: { $0.id == id }), items[index].phase.issue != nil else { return nil }
        items[index].phase = .reading
        return items[index]
    }

    mutating func beginUpload(_ id: String, payload: ComposerAttachmentImport.Payload) -> Bool {
        guard let index = items.firstIndex(where: { $0.id == id }) else { return false }
        items[index].name = payload.name
        items[index].phase = .uploading
        items[index].read = { payload }
        return true
    }

    mutating func fail(_ id: String, issue: String) -> Bool {
        guard let index = items.firstIndex(where: { $0.id == id }) else { return false }
        items[index].phase = .failed(issue)
        return true
    }

    mutating func remove(_ id: String) -> Bool {
        guard let index = items.firstIndex(where: { $0.id == id }) else { return false }
        items.remove(at: index)
        return true
    }
}

extension ConversationComposerSession {
    struct FileTarget: Equatable {
        let runtime: String
        let conversation: String?
        let directory: String?
    }

    var fileTarget: FileTarget? {
        guard peer != "preview", !runtimeID.isEmpty, projectAvailable else { return nil }
        let conversation = snapshot?.conversation.id
        let directory: String?
        if runtimeID == snapshot?.contextRuntimeId {
            directory = nil
        } else if let project = destination.project {
            directory = projects?.project(project, for: runtimeID)?.directories.first
        } else if isNew {
            directory = cwd
        } else {
            // The old runtime's path may point at another host.
            directory = nil
        }
        guard directory != nil || conversation != nil && snapshot?.contextRuntimeId == runtimeID else { return nil }
        return .init(runtime: runtimeID, conversation: conversation, directory: directory)
    }

    func completeFiles(_ target: FileTarget) async throws -> [String] {
        try await client.application(peer, operation: .conversationRead) {
            try $0.completeAgentFiles(runtimeId: target.runtime, conversationId: target.conversation, directory: target.directory)
        }
    }

    func addAttachment(name: String, data: Data) {
        importAttachment(name: name) { .content(name, data) }
    }

    func addOversizedAttachment(name: String, bytes: UInt64) {
        importAttachment(name: name) { .oversized(name, bytes) }
    }

    func importAttachment(name: String, read: @escaping @MainActor () async throws -> ComposerAttachmentImport.Payload) {
        guard peer != "preview" else { return }
        let item = ComposerAttachmentImport(name: name, read: read)
        imports.enqueue(item)
        startImport(item)
    }

    func retryAttachment(_ id: String) {
        if let item = imports.retry(id) { startImport(item) }
    }

    private func startImport(_ item: ComposerAttachmentImport) {
        Task {
            let work = await ProblemStore.shared.begin()
            do {
                let payload = try await item.read()
                guard imports.beginUpload(item.id, payload: payload) else { return }
                let attachment = try await client.application(peer, operation: .conversationWrite) { try payload.upload(to: $0) }
                ProblemStore.shared.recover(key: "attachment-import:" + item.id, origin: .conversation(target), work: work)
                guard imports.remove(item.id) else { return }
                inputAttachments.append(attachment)
                composerChanged()
            } catch {
                guard imports.fail(item.id, issue: mobileError(error)) else { return }
                report(error, source: "添加附件", work: work, key: "attachment-import:" + item.id)
            }
        }
    }
}
