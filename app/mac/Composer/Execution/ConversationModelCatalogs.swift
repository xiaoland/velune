import Combine
import Foundation
import VeluneBindings

@MainActor
final class ConversationModelCatalogs: ObservableObject {
    struct Target: Hashable, Sendable {
        var conversationID: String? = nil
        var project: String? = nil
        var modelID: String? = nil
    }

    typealias Read = @Sendable (String, Target?) throws -> VeluneBindings.RuntimeModelCatalog

    private enum Scope: Hashable {
        case space(String)
        case home
        case target(Target?)
    }

    private struct Key: Hashable {
        let runtimeID: String
        let scope: Scope
    }

    private struct Entry {
        var catalog: RuntimeModelCatalog
        var request: UUID?
        var loadedAt: ContinuousClock.Instant? = nil
        var target: Target? = nil
    }

    private static let lifetime = Duration.seconds(120)
    private let sharedCohub: Bool
    @Published private var entries: [Key: Entry] = [:]
    /// Counts the host's announcements that a refresh ended, so a read that was answered
    /// "still refreshing" notices an announcement that came while it was on its way.
    private var announced = 0
    private var manualFeedback: [Key: ReloadFeedback] = [:]
    private var manualSubscriptions: [Key: AnyCancellable] = [:]

    private struct Reading {
        let read: Read
        let enqueue: (@escaping @Sendable () -> Void) -> Void
        let changed: @MainActor () -> Void
    }
    private var reading: Reading?

    init(sharedCohub: Bool = false) {
        self.sharedCohub = sharedCohub
    }

    private func key(for runtimeID: String, target: Target?) -> Key {
        let scope: Scope
        if sharedCohub, let target {
            if let project = target.project {
                scope = .space(CohubSpaceReference.spaceID(fromProjectKey: project) ?? project)
            } else if let conversation = target.conversationID {
                let prefix = runtimeID + ":"
                let parts = conversation.dropFirst(prefix.count).split(separator: "/", omittingEmptySubsequences: false)
                if conversation.hasPrefix(prefix), parts.count == 2, !parts[0].isEmpty, !parts[1].isEmpty {
                    scope = .space(String(parts[0]))
                } else {
                    scope = .target(target)
                }
            } else {
                scope = .home
            }
        } else {
            scope = .target(target)
        }
        return Key(runtimeID: runtimeID, scope: scope)
    }

    func catalog(for runtimeID: String, target: Target?) -> RuntimeModelCatalog? {
        guard let entry = entries[key(for: runtimeID, target: target)] else { return nil }
        if let loadedAt = entry.loadedAt, loadedAt.duration(to: .now) >= Self.lifetime { return nil }
        return entry.catalog
    }

    func invalidateAll() {
        manualSubscriptions.removeAll()
        manualFeedback.removeAll()
        entries.removeAll()
    }

    func acceptPreview(_ models: [RuntimeModel], runtimeID: String, target: Target?) {
        entries[key(for: runtimeID, target: target)] = Entry(catalog: .ready(models))
    }

    func manualPhase(for runtimeID: String, target: Target?) -> ReloadFeedback.Phase {
        manualFeedback[key(for: runtimeID, target: target)]?.phase ?? .idle
    }

    private func startManualFeedback(_ key: Key) {
        let feedback = ReloadFeedback()
        manualFeedback[key] = feedback
        manualSubscriptions[key] = feedback.$phase.dropFirst().sink { [weak self] phase in
            guard let self else { return }
            if phase == .idle {
                self.manualFeedback[key] = nil
                self.manualSubscriptions[key] = nil
            }
            // Re-render after the published phase has been committed.
            DispatchQueue.main.async { [weak self] in self?.objectWillChange.send() }
        }
        feedback.begin()
    }

    private func settleManualFeedback(_ key: Key) {
        guard let catalog = entries[key]?.catalog, !catalog.isLoading else { return }
        manualFeedback[key]?.finish(succeeded: catalog.failure == nil && catalog.staleNote == nil)
    }

    func load(runtimeID: String, target: Target?, manual: Bool = false, read: @escaping Read,
              enqueue: @escaping (@escaping @Sendable () -> Void) -> Void,
              changed: @escaping @MainActor () -> Void) {
        let key = key(for: runtimeID, target: target)
        reading = Reading(read: read, enqueue: enqueue, changed: changed)
        guard entries[key]?.request == nil else { return }
        if manual {
            guard entries[key]?.catalog.isLoading != true, manualFeedback[key]?.phase != .reading else { return }
            startManualFeedback(key)
        }
        let previous = entries[key]?.catalog.models
        let request = UUID()
        if sharedCohub, entries[key] == nil, entries.count >= 64,
           let oldest = entries.compactMap({ candidate, entry in
               entry.request == nil ? entry.loadedAt.map { (candidate, $0) } : nil
           }).min(by: { $0.1 < $1.1 })?.0 {
            entries.removeValue(forKey: oldest)
        }
        entries[key] = Entry(catalog: previous.map(RuntimeModelCatalog.refreshing) ?? .loading, request: request, target: target)
        changed()
        let announcedBefore = announced
        enqueue { [weak self] in
            let result = Result { try read(runtimeID, target) }
            DispatchQueue.main.async {
                guard let self, self.entries[key]?.request == request else { return }
                switch result {
                case .success(let snapshot):
                    let catalog = RuntimeModelCatalog(snapshot)
                    self.entries[key] = Entry(catalog: catalog, loadedAt: self.sharedCohub ? .now : nil, target: target)
                    if snapshot.refreshing, self.announced != announcedBefore { self.readInPlace(key) }
                case .failure(let error):
                    let detail = AppProblem.failure(error, source: L10n.text("模型目录")).localizedDetail
                    let failure = previous.map { RuntimeModelCatalog.refreshFailed(detail, $0) } ?? .failed(detail)
                    self.entries[key] = Entry(catalog: failure,
                                              loadedAt: self.sharedCohub ? .now : nil, target: target)
                }
                self.settleManualFeedback(key)
                changed()
            }
        }
    }

    /// The host says a refresh ended: read every list that was answered "still refreshing"
    /// again, and swap the new one in where the old one is.
    func hostAnnounced(read: @escaping Read, enqueue: @escaping (@escaping @Sendable () -> Void) -> Void,
                       changed: @escaping @MainActor () -> Void) {
        announced += 1
        reading = Reading(read: read, enqueue: enqueue, changed: changed)
        for (key, entry) in entries where entry.request == nil {
            if case .refreshing = entry.catalog { readInPlace(key) }
        }
    }

    private func readInPlace(_ key: Key) {
        guard let reading, let entry = entries[key], entry.request == nil else { return }
        let request = UUID()
        entries[key]?.request = request
        let target = entry.target
        let runtimeID = key.runtimeID
        let read = reading.read
        let announcedBefore = announced
        reading.enqueue { [weak self] in
            let result = Result { try read(runtimeID, target) }
            DispatchQueue.main.async {
                guard let self, self.entries[key]?.request == request else { return }
                let shown = self.entries[key]?.catalog.models ?? []
                switch result {
                case .success(let snapshot):
                    self.entries[key] = Entry(catalog: RuntimeModelCatalog(snapshot),
                                              loadedAt: self.sharedCohub ? .now : nil, target: target)
                    if snapshot.refreshing, self.announced != announcedBefore { self.readInPlace(key) }
                case .failure(let error):
                    let detail = AppProblem.failure(error, source: L10n.text("模型目录")).localizedDetail
                    self.entries[key] = Entry(catalog: .refreshFailed(detail, shown),
                                              loadedAt: self.sharedCohub ? .now : nil, target: target)
                }
                self.settleManualFeedback(key)
                self.reading?.changed()
            }
        }
    }

#if VELUNE_DEV_CHECKS
    var statesForCheck: [String: RuntimeModelCatalog] {
        Dictionary(entries.map { ($0.key.runtimeID, $0.value.catalog) }, uniquingKeysWith: { first, _ in first })
    }
    var hasPendingReadsForCheck: Bool { entries.values.contains { $0.request != nil } }

    func seedForCheck(_ catalog: RuntimeModelCatalog?, runtimeID: String, target: Target?) {
        entries[key(for: runtimeID, target: target)] = catalog.map { Entry(catalog: $0) }
    }
#endif
}
