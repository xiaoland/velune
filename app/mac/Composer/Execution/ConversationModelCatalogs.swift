import Combine
import Foundation
import VeluneBindings

/// A view's copy of the host observation, keyed by the request address.
@MainActor
final class ConversationModelCatalogs: ObservableObject {
    struct Target: Hashable, Sendable {
        var conversationID: String? = nil
        var project: String? = nil
        var modelID: String? = nil
    }

    typealias Read = @Sendable (String, Target?, RuntimeModelReadMode) throws -> VeluneBindings.RuntimeModelCatalog

    private struct Key: Hashable {
        let runtimeID: String
        let target: Target?
    }

    private struct Entry {
        var catalog: RuntimeModelCatalog
        var request: UUID?
        var announced = false
    }

    @Published private var entries: [Key: Entry] = [:]

    func catalog(for runtimeID: String, target: Target?) -> RuntimeModelCatalog? {
        entries[Key(runtimeID: runtimeID, target: target)]?.catalog
    }

    func invalidateAll() { entries.removeAll() }

    func acceptPreview(_ models: [RuntimeModel], runtimeID: String, target: Target?) {
        entries[Key(runtimeID: runtimeID, target: target)] = Entry(catalog: .preview(models))
    }

    func manualPhase(for runtimeID: String, target: Target?) -> ReloadFeedback.Phase {
        catalog(for: runtimeID, target: target)?.isLoading == true ? .reading : .idle
    }

    func load(runtimeID: String, target: Target?, manual: Bool = false,
              mode: RuntimeModelReadMode = .automatic, read: @escaping Read,
              enqueue: @escaping (@escaping @Sendable () -> Void) -> Void,
              changed: @escaping @MainActor () -> Void) {
        let key = Key(runtimeID: runtimeID, target: target)
        if entries[key]?.request != nil {
            if mode == .observe { entries[key]?.announced = true }
            return
        }
        let request = UUID()
        entries[key] = Entry(catalog: entries[key]?.catalog ?? .unread, request: request)
        let mode = manual ? RuntimeModelReadMode.refresh : mode
        enqueue { [weak self] in
            let result = Result { try read(runtimeID, target, mode) }
            DispatchQueue.main.async {
                guard let self, let entry = self.entries[key], entry.request == request else { return }
                var catalog = entry.catalog
                switch result {
                case .success(let snapshot): catalog = RuntimeModelCatalog(snapshot)
                case .failure(let error):
                    catalog.transportFailure = AppProblem.failure(error, source: L10n.text("模型目录")).localizedDetail
                }
                self.entries[key] = Entry(catalog: catalog)
                changed()
                if entry.announced {
                    self.load(runtimeID: runtimeID, target: target, mode: .observe, read: read, enqueue: enqueue, changed: changed)
                }
            }
        }
    }

    /// Every host announcement can replace a displayed observation, including a previously settled one.
    func hostAnnounced(read: @escaping Read, enqueue: @escaping (@escaping @Sendable () -> Void) -> Void,
                       changed: @escaping @MainActor () -> Void) {
        for key in Array(entries.keys) {
            load(runtimeID: key.runtimeID, target: key.target, mode: .observe, read: read, enqueue: enqueue, changed: changed)
        }
    }

#if VELUNE_DEV_CHECKS
    var statesForCheck: [String: RuntimeModelCatalog] {
        Dictionary(entries.map { ($0.key.runtimeID, $0.value.catalog) }, uniquingKeysWith: { first, _ in first })
    }
    var hasPendingReadsForCheck: Bool { entries.values.contains { $0.request != nil } }

    func seedForCheck(_ catalog: RuntimeModelCatalog?, runtimeID: String, target: Target?) {
        entries[Key(runtimeID: runtimeID, target: target)] = catalog.map { Entry(catalog: $0) }
    }
#endif
}
