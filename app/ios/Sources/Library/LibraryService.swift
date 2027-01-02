import Combine
import Foundation

/// A library read or write that reached the host and came back with an answer worth showing.
struct LibraryDiff: Equatable, Sendable {
    let path: String
    let native: String?
    let library: String?
    let binary: Bool
}

struct LibraryImport: Sendable {
    let draft: LibraryDraft
    let notes: [String]
}

struct LibrarySaveOutcome: Sendable {
    let id: String
    let reports: [LibraryReport]
}

struct LibraryReceipt: Sendable {
    let savedTemplate: Bool
    let reports: [LibraryReport]
}

/// Every call goes to the selected host's application handle; the library belongs to that host.
@MainActor final class LibraryService: ObservableObject {
    let client: RemoteClient
    let directory: DeviceDirectory
    @Published private(set) var devices = LibraryDevices()
    @Published private(set) var edits = LibraryEdits()
    @Published var selectedPeer: String?
    /// Writes and reads in flight, per device. A device never blocks another.
    @Published private(set) var working: [String: Int] = [:]
    @Published var notice: String?

    init(client: RemoteClient, directory: DeviceDirectory) {
        self.client = client
        self.directory = directory
        #if DEBUG
        if isPreview {
            for contact in directory.peers {
                let peer = contact.peerId
                let generation = devices.beginRefresh(peer)
                let catalog = LibraryPreview.catalog(peer: peer)
                devices.finish(peer, generation: generation, result: .success(catalog))
                if !directory.isConnected(peer), let item = catalog.item("review") {
                    begin(.template(peer, item.id), LibrarySession(draft: LibraryPreview.draft(for: item)))
                }
            }
        }
        #endif
    }

    #if DEBUG
    var previewModels = LibraryPreview.ModelCatalog()
    var isPreview: Bool {
        directory.state?.deviceId == "preview-phone" && ProcessInfo.processInfo.arguments.contains("--preview-library")
    }
    #endif

    /// The host the library is shown for. One paired host needs no picking.
    var peer: String? {
        let peers = directory.peers
        if let selectedPeer, peers.contains(where: { $0.peerId == selectedPeer }) { return selectedPeer }
        return peers.first?.peerId
    }

    func isWorking(_ peer: String) -> Bool { (working[peer] ?? 0) > 0 }
    func catalog(_ peer: String) -> LibraryCatalog? { devices.catalog(peer) }

    let modelChanges = PassthroughSubject<String, Never>()
    private var feeds: [String: Task<Void, Never>] = [:]

    /// The host announces library writes, so another device's edit shows here without a manual refresh.
    /// The feed ends by itself once this service is gone.
    func watch(_ peer: String) {
        #if DEBUG
        if isPreview { return }
        #endif
        guard feeds[peer] == nil else { return }
        feeds[peer] = Task { [weak self, client] in
            var cursor: UInt64 = 0, models: UInt64 = 0, list: UInt64 = 0, composer: UInt64 = 0
            var baselined = false
            while !Task.isCancelled {
                do {
                    let (watched, modelCursor, listCursor, composerCursor) = (cursor, models, list, composer)
                    let notice = try await client.application(peer, operation: .configurationRead) {
                        try $0.awaitChangesWithData(list: listCursor, composer: composerCursor, conversations: [],
                                                    topics: [DataCursor(topic: .resourceLibrary, cursor: watched), DataCursor(topic: .runtimeModels, cursor: modelCursor)], waitMs: 2_500)
                    }
                    guard let self, !Task.isCancelled else { return }
                    list = notice.list
                    composer = notice.composer
                    if let changed = notice.topics.first(where: { $0.topic == .resourceLibrary }), changed.cursor != cursor {
                        cursor = changed.cursor
                        // The first answer only establishes where the host is; it is not a change.
                        if baselined { await refresh(peer) }
                    }
                    if let changed = notice.topics.first(where: { $0.topic == .runtimeModels }), changed.cursor != models {
                        models = changed.cursor
                        modelChanges.send(peer)
                    }
                    baselined = true
                } catch {
                    if Task.isCancelled || self == nil { return }
                    try? await Task.sleep(nanoseconds: 3_000_000_000)
                }
            }
        }
    }

    func refresh(_ peer: String) async {
        #if DEBUG
        if isPreview { return }
        #endif
        let generation = devices.beginRefresh(peer)
        let result: Result<LibraryCatalog, LibraryReadFailure>
        do {
            let snapshot = try await client.application(peer, operation: .configurationRead) { try $0.resourceCatalog() }
            result = .success(LibraryCatalog(snapshot))
        } catch is CancellationError {
            devices.finish(peer, generation: generation, result: .failure(LibraryReadFailure(message: L10n.text("读取已取消"))))
            return
        } catch { result = .failure(LibraryReadFailure(message: mobileError(error))) }
        devices.finish(peer, generation: generation, result: result)
    }

    /// A write runs, then the catalog is read again so the lists never show a guess.
    func mutate<T>(_ peer: String, _ body: @escaping (VeluneApplication) throws -> T) async throws -> T {
        #if DEBUG
        if isPreview { throw MobileError.unavailable }
        #endif
        working[peer, default: 0] += 1
        defer { working[peer, default: 1] -= 1 }
        do {
            let value = try await client.application(peer, operation: .configurationWrite, body)
            await refresh(peer)
            return value
        } catch {
            await refresh(peer)
            throw error
        }
    }

    func query<T>(_ peer: String, _ body: @escaping (VeluneApplication) throws -> T) async throws -> T {
        #if DEBUG
        if isPreview { throw MobileError.unavailable }
        #endif
        working[peer, default: 0] += 1
        defer { working[peer, default: 1] -= 1 }
        return try await client.application(peer, operation: .configurationRead, body)
    }

    // MARK: Edit sessions

    func session(_ key: LibraryEditKey) -> LibrarySession? { edits[key] }
    func update(_ key: LibraryEditKey, _ change: (inout LibrarySession) -> Void) {
        guard var session = edits[key] else { return }
        change(&session)
        guard session != edits[key] else { return }
        edits[key] = session
    }
    func begin(_ key: LibraryEditKey, _ session: LibrarySession) { if edits[key] == nil { edits[key] = session } }
    func discard(_ key: LibraryEditKey) { edits.remove(key) }
    func revert(_ key: LibraryEditKey) { update(key) { $0.draft = $0.saved; $0.invalidJSON = nil } }
    var hasUnsaved: Bool { edits.hasUnsaved }

    func openTemplate(_ peer: String, _ id: String) async throws -> LibrarySession {
        let key = LibraryEditKey.template(peer, id)
        if let existing = edits[key] { return existing }
        #if DEBUG
        if isPreview, let item = catalog(peer)?.items.first(where: { $0.id == id }) {
            let session = LibrarySession(draft: LibraryPreview.draft(for: item))
            begin(key, session)
            return session
        }
        #endif
        let template = try await query(peer) { try $0.readResourceTemplate(templateId: id) }
        let session = LibrarySession(draft: LibraryDraft(template))
        begin(key, session)
        return edits[key] ?? session
    }

    // MARK: Operations

    func save(_ key: LibraryEditKey) async throws -> LibrarySaveOutcome? {
        guard let session = edits[key], session.canSave else { return nil }
        let sent = session.draft
        let template = sent.template
        let result = try await mutate(key.peer) { try $0.saveResourceTemplate(template: template) }
        edits.saved(key, id: result.summary.id, sent: sent)
        return LibrarySaveOutcome(id: result.summary.id, reports: result.reports.map(LibraryReport.init))
    }

    func delete(_ peer: String, id: String) async throws {
        try await mutate(peer) { try $0.deleteResourceTemplate(templateId: id) }
        edits.remove(.template(peer, id))
    }

    func apply(_ peer: String, id: String, runtimes: [String], overwrite: Bool) async throws -> [LibraryReport] {
        let targets = runtimes.map { TemplateApplyTarget(runtimeId: $0, overwrite: overwrite) }
        return try await mutate(peer) { try $0.applyResourceTemplate(templateId: id, targets: targets) }.map(LibraryReport.init)
    }

    func resolve(_ peer: String, runtime: String, id: String, _ resolution: ResourceBindingResolution) async throws -> LibraryReceipt {
        let receipt = try await mutate(peer) {
            try $0.resolveResourceBinding(runtimeId: runtime, templateId: id, resolution: resolution)
        }
        return LibraryReceipt(savedTemplate: receipt.savedTemplate != nil,
                              reports: ([receipt.target] + receipt.synchronization).map(LibraryReport.init))
    }

    func drift(_ peer: String, runtime: String, id: String) async throws -> [LibraryDiff] {
        try await query(peer) { try $0.resourceDrift(runtimeId: runtime, templateId: id) }
            .map { LibraryDiff(path: $0.path, native: $0.native, library: $0.library, binary: $0.binary) }
    }

    func nativeImport(_ peer: String, runtime: String, id: String) async throws -> LibraryImport {
        let imported = try await query(peer) { try $0.resourceNativeImport(runtimeId: runtime, templateId: id) }
        return LibraryImport(draft: LibraryDraft(imported.template), notes: imported.notes)
    }

    func importCandidate(_ peer: String, _ entry: LibraryUnmanaged) async throws -> LibraryImport {
        let kind = entry.kind.wire
        let imported = try await query(peer) { try $0.importRuntimeResource(runtimeId: entry.runtimeID, kind: kind, path: entry.path) }
        return LibraryImport(draft: LibraryDraft(imported.template), notes: imported.notes)
    }

    func adopt(_ peer: String, _ entry: LibraryUnmanaged) async throws -> LibrarySaveOutcome {
        let kind = entry.kind.wire
        let result = try await mutate(peer) { try $0.adoptRuntimeResource(runtimeId: entry.runtimeID, kind: kind, path: entry.path) }
        return LibrarySaveOutcome(id: result.summary.id, reports: result.reports.map(LibraryReport.init))
    }
}
