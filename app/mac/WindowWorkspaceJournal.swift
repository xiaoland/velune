import Foundation

final class WindowWorkspaceJournal: @unchecked Sendable {
    private let directory: URL?
    private let problemTransport: Transport?
    private let report: @Sendable (String) -> Void
    private let queue = DispatchQueue(label: "local.velune.workspace-journal", qos: .utility)
    private let lock = NSLock()
    private var pending: [String: SavedWindowLayout] = [:]
    private var scheduled = false
    private var writePermission: [String: Bool] = [:]

    init(directory: URL?, problemTransport: Transport? = nil, report: @escaping @Sendable (String) -> Void) {
        self.problemTransport = problemTransport
        self.directory = directory?.appendingPathComponent("mac-window-workspaces", isDirectory: true)
        self.report = report
    }
    func save(_ layout: SavedWindowLayout, id: String, named: Bool = false) {
        guard directory != nil, UUID(uuidString: id) != nil else { return }
        let key = named ? "named-" + id : id
        var layout = layout
        layout.schemaVersion = 1
        let start = lock.withLock {
            pending[key] = layout
            if scheduled { return false }
            scheduled = true
            return true
        }
        if start { queue.async { [self] in drain() } }
    }
    private func drain() {
        guard let directory else { return }
        while true {
            let batch = lock.withLock {
                let batch = pending
                pending.removeAll()
                if batch.isEmpty { scheduled = false }
                return batch
            }
            if batch.isEmpty { return }
            for (id, layout) in batch {
                ProblemWork.run(transport: problemTransport) {
                    write(layout, id: id, directory: directory)
                }
            }
        }
    }

    private func write(_ layout: SavedWindowLayout, id: String, directory: URL) {
        let target = directory.appendingPathComponent(id + ".json")
        do {
            try FileManager.default.createDirectory(at: directory, withIntermediateDirectories: true, attributes: [.posixPermissions: 0o700])
            guard prepareForWrite(at: target, id: id) else { return }
            try JSONEncoder().encode(layout).write(to: target, options: .atomic)
        } catch {
            report(L10n.text("无法保存恢复点 {0}：{1}", target.lastPathComponent, error.localizedDescription))
        }
    }
    func flush() { queue.sync {} }

    private func readOperation<T>(_ operation: () -> T) -> T {
        let attempt = ProblemWork.beforeSynchronousOperation(transport: problemTransport)
        return queue.sync { ProblemWork.$current.withValue(attempt, operation: operation) }
    }

    enum Lookup {
        case exact(String)
        case exactOrLatest(String)

        var id: String {
            switch self {
            case .exact(let id), .exactOrLatest(let id): id
            }
        }
    }

    func restore(_ lookup: Lookup, kind: ConversationWindowKind = .workspace, device: String? = nil,
                 aggregatingDevices: Bool = false) -> SavedWindowLayout? {
        self.lookup(lookup, kind: kind, device: device, aggregatingDevices: aggregatingDevices)?.layout
    }

    struct Recovery {
        let layout: SavedWindowLayout
        let layoutOnly: Bool
    }

    func lookup(_ lookup: Lookup, kind: ConversationWindowKind, device: String?, aggregatingDevices: Bool) -> Recovery? {
        guard let directory else { return nil }
        return readOperation {
            let id = lookup.id
            let scope = SavedWindowLayout.ExecutionDevice(device)
            let aggregate = aggregatingDevices && kind == .workspace && device == nil
            let exact = directory.appendingPathComponent(id + ".json")
            if UUID(uuidString: id) != nil, FileManager.default.fileExists(atPath: exact.path),
               let snapshot = readSnapshot(at: exact, aggregatingDevices: aggregate),
               snapshot.layout.windowDevice == nil || snapshot.layout.windowDevice == scope,
               snapshot.layout.windowKind == nil || snapshot.layout.windowKind == kind {
                return Recovery(layout: snapshot.layout, layoutOnly: false)
            }
            guard case .exactOrLatest = lookup, FileManager.default.fileExists(atPath: directory.path) else { return nil }
            do {
                let files = try FileManager.default.contentsOfDirectory(at: directory, includingPropertiesForKeys: [.contentModificationDateKey])
                let snapshots = files.compactMap { url -> (date: Date, layout: SavedWindowLayout)? in
                    let fileID = url.deletingPathExtension().lastPathComponent
                    guard url.pathExtension == "json", fileID != id, UUID(uuidString: fileID) != nil else { return nil }
                    return readSnapshot(at: url, aggregatingDevices: aggregate)
                }.sorted { $0.date < $1.date }
                return snapshots.last { $0.layout.namedWindow == nil
                    && $0.layout.windowDevice == scope && $0.layout.windowKind == kind }
                    .map { Recovery(layout: $0.layout, layoutOnly: true) }
            } catch { report(error.localizedDescription); return nil }
        }
    }

    func namedLayout(_ id: String) -> SavedWindowLayout? {
        guard let directory, UUID(uuidString: id) != nil else { return nil }
        return readOperation { readNamedLayout(at: directory.appendingPathComponent("named-" + id + ".json")) }
    }

    func namedWindows() -> [NamedWorkspaceWindow] {
        guard let directory else { return [] }
        return readOperation {
            let files = (try? FileManager.default.contentsOfDirectory(at: directory, includingPropertiesForKeys: nil)) ?? []
            return files.compactMap { readNamedLayout(at: $0)?.namedWindow }
                .sorted { ($0.name, $0.id) < ($1.name, $1.id) }
        }
    }

    func deleteNamedWindow(_ id: String) -> Bool {
        guard let directory, UUID(uuidString: id) != nil else { return false }
        let key = "named-" + id
        return readOperation {
            let target = directory.appendingPathComponent(key + ".json")
            guard readNamedLayout(at: target) != nil else { return false }
            return removeSnapshot(at: target, key: key)
        }
    }

    func discardWindow(_ id: String) {
        guard let directory, UUID(uuidString: id) != nil else { return }
        readOperation {
            let target = directory.appendingPathComponent(id + ".json")
            guard FileManager.default.fileExists(atPath: target.path), prepareForWrite(at: target, id: id),
                  FileManager.default.fileExists(atPath: target.path) else { return }
            _ = removeSnapshot(at: target, key: id)
        }
    }

    private func removeSnapshot(at target: URL, key: String) -> Bool {
        do {
            try FileManager.default.removeItem(at: target)
            writePermission[key] = nil
            return true
        } catch {
            report(error.localizedDescription)
            return false
        }
    }

    private func readNamedLayout(at url: URL) -> SavedWindowLayout? {
        let key = url.deletingPathExtension().lastPathComponent
        guard url.pathExtension == "json", key.hasPrefix("named-"),
              FileManager.default.fileExists(atPath: url.path),
              let layout = readSnapshot(at: url, aggregatingDevices: false)?.layout,
              layout.namedWindow?.id == String(key.dropFirst(6)) else { return nil }
        return layout
    }

    private func readSnapshot(at url: URL, aggregatingDevices: Bool) -> (date: Date, layout: SavedWindowLayout)? {
        let id = url.deletingPathExtension().lastPathComponent
        do {
            var layout = try readLayout(at: url, id: id)
            if aggregatingDevices, layout.windowKind != .single, case .remote(_)? = layout.windowDevice {
                try backupLegacy(Data(contentsOf: url), id: id, suffix: "before-aggregation")
                layout = layout.migratingToAggregatedWorkspace()
            }
            let date = try url.resourceValues(forKeys: [.contentModificationDateKey]).contentModificationDate ?? .distantPast
            if writePermission[id] == nil { writePermission[id] = true }
            return (date, layout)
        } catch {
            setAside(url, id: id, reason: error)
            return nil
        }
    }

    /// Saving under this id continues once the unreadable original is out of the way.
    private func setAside(_ url: URL, id: String, reason: Error) {
        do {
            let kept = try UnreadableStateFile.setAside(url)
            writePermission[id] = true
            report(L10n.text("无法读取窗口恢复点 {0}：{1}。原文件保留为 {2}。", url.lastPathComponent, reason.localizedDescription, kept))
        } catch {
            writePermission[id] = false
            report(L10n.text("无法读取 {0}，也无法另存原文件：{1}。更改不会保存。", url.lastPathComponent, error.localizedDescription))
        }
    }

    private func prepareForWrite(at target: URL, id: String) -> Bool {
        if let allowed = writePermission[id] { return allowed }
        do {
            if FileManager.default.fileExists(atPath: target.path) { _ = try readLayout(at: target, id: id) }
            writePermission[id] = true
        } catch {
            setAside(target, id: id, reason: error)
        }
        return writePermission[id] == true
    }

    private func readLayout(at url: URL, id: String) throws -> SavedWindowLayout {
        let bytes = try Data(contentsOf: url)
        var layout = try SavedWindowLayout.decodeSaved(bytes)
        try upgrade(&layout, from: bytes, at: url, id: id)
        return layout
    }

    private func upgrade(_ layout: inout SavedWindowLayout, from bytes: Data, at url: URL, id: String) throws {
        let unversioned = layout.schemaVersion == 0
        let floating = ToolWindowLayout.migratingFloatingTools(in: bytes) != nil
        guard unversioned || floating else { return }
        let date = try url.resourceValues(forKeys: [.contentModificationDateKey]).contentModificationDate
        if unversioned { try backupLegacy(bytes, id: id) }
        if floating { try backupLegacy(bytes, id: id, suffix: "before-floating-tools") }
        layout.schemaVersion = 1
        try JSONEncoder().encode(layout).write(to: url, options: .atomic)
        if let date { try FileManager.default.setAttributes([.modificationDate: date], ofItemAtPath: url.path) }
    }

    private func backupLegacy(_ bytes: Data, id: String, suffix: String = "before-beta") throws {
        guard let directory else { return }
        let backup = directory.appendingPathComponent(id + ".json.\(suffix).bak")
        if FileManager.default.fileExists(atPath: backup.path) {
            guard try Data(contentsOf: backup) == bytes else {
                throw NSError(domain: "VelunePersistence", code: 24, userInfo: [NSLocalizedDescriptionKey: L10n.text("恢复点备份与原文件不一致")])
            }
            return
        }
        try bytes.write(to: backup, options: .atomic)
        try FileManager.default.setAttributes([.posixPermissions: 0o600], ofItemAtPath: backup.path)
    }
}
