import Combine
import Foundation
import VeluneBindings

enum RuntimeWorkspaceCatalogState: Sendable {
    case loading(previous: RuntimeWorkspaceCatalog?)
    case available(RuntimeWorkspaceCatalog)
    case failed(String, previous: RuntimeWorkspaceCatalog?)

    var catalog: RuntimeWorkspaceCatalog? {
        switch self {
        case .available(let catalog): return catalog
        case .loading(let previous), .failed(_, let previous): return previous
        }
    }

    var isLoading: Bool {
        if case .loading = self { return true }
        return false
    }
}

@MainActor
final class RuntimeWorkspaceStore: ObservableObject {
    @Published private(set) var catalogs: [String: RuntimeWorkspaceCatalogState] = [:]
    @Published private(set) var mutatingRuntimeIDs: Set<String> = []
    private var manualReads: [String: ReloadFeedback] = [:]

    func feedback(for runtimeID: String) -> ReloadFeedback {
        if let feedback = manualReads[runtimeID] { return feedback }
        let feedback = ReloadFeedback()
        manualReads[runtimeID] = feedback
        return feedback
    }

    private var reads: [String: UUID] = [:]
    private weak var device: DeviceStore?
    private let inventoryChanged: () -> Void

    init(device: DeviceStore, inventoryChanged: @escaping () -> Void) {
        self.device = device
        self.inventoryChanged = inventoryChanged
    }

    func invalidateCatalogs() {
        for feedback in manualReads.values { feedback.reset() }
        manualReads.removeAll()
        reads.removeAll()
        catalogs.removeAll()
    }

    func retainCatalogs(for runtimeIDs: Set<String>) {
        guard !Set(catalogs.keys).isSubset(of: runtimeIDs) else { return }
        for (id, feedback) in manualReads where !runtimeIDs.contains(id) { feedback.reset() }
        manualReads = manualReads.filter { runtimeIDs.contains($0.key) }
        reads = reads.filter { runtimeIDs.contains($0.key) }
        catalogs = catalogs.filter { runtimeIDs.contains($0.key) }
    }

    func list(runtimeId: String, force: Bool = false, manual: Bool = false) {
        read(runtimeId: runtimeId, force: force, manual: manual)
    }

    func reloadAfterMutation(runtimeId: String) {
        read(runtimeId: runtimeId, force: true, afterMutation: true)
    }

    private func read(runtimeId: String, force: Bool, afterMutation: Bool = false, manual: Bool = false,
                      request: @escaping @Sendable (Transport, String) throws -> RuntimeWorkspaceCatalog = {
                          try $0.listRuntimeWorkspaces(runtimeId: $1)
                      }) {
        guard let device, let transport = device.transport, !device.isShuttingDown else { return }
        let previous = catalogs[runtimeId]
        guard afterMutation || (force ? previous?.isLoading != true : previous == nil) else { return }
        if manual {
            let feedback = feedback(for: runtimeId)
            guard feedback.phase != .reading else { return }
            feedback.begin()
        }
        let token = UUID()
        reads[runtimeId] = token
        catalogs[runtimeId] = .loading(previous: previous?.catalog)
        device.performOnQueue { [weak self] in
            let result = Result { try request(transport, runtimeId) }
            DispatchQueue.main.async {
                guard let self, self.reads[runtimeId] == token else { return }
                self.reads[runtimeId] = nil
                let active = self.device?.isShuttingDown == false
                self.manualReads[runtimeId]?.finish(succeeded: active && (try? result.get()) != nil)
                guard active else { return }
                switch result {
                case .success(let catalog):
                    self.catalogs[runtimeId] = .available(catalog)
                    self.inventoryChanged()
                case .failure(let error):
                    self.catalogs[runtimeId] = .failed(ResourceFailure(error).message, previous: previous?.catalog)
                    if afterMutation { self.inventoryChanged() }
                }
            }
        }
    }

    func provision(runtimeId: String, request: WorkspaceProvisionRequest,
                   completion: @escaping (Result<WorkspaceProvisionOutcome, Error>) -> Void) {
        mutate(runtimeId: runtimeId, source: L10n.text("保存工作区"), operation: {
            try $0.provisionRuntimeWorkspace(runtimeId: runtimeId, request: request)
        }, refreshAfter: { outcome in
            if case .provisioned = outcome { return true }
            return false
        }, completion: completion)
    }

    func remove(runtimeId: String, workspaceId: String, completion: @escaping (Result<Void, Error>) -> Void) {
        mutate(runtimeId: runtimeId, source: L10n.text("移除工作区"), operation: {
            try $0.removeRuntimeWorkspace(runtimeId: runtimeId, workspaceId: workspaceId)
        }, completion: completion)
    }

    func refresh(runtimeId: String, workspaceId: String, completion: @escaping (Result<Void, Error>) -> Void) {
        mutate(runtimeId: runtimeId, source: L10n.text("刷新工作区"), operation: {
            try $0.refreshRuntimeWorkspace(runtimeId: runtimeId, workspaceId: workspaceId)
        }, completion: completion)
    }

    private func mutate<T: Sendable>(runtimeId: String, source: String,
                                    operation: @escaping @Sendable (Transport) throws -> T,
                                    refreshAfter: @escaping (T) -> Bool = { _ in true },
                                    completion: @escaping (Result<T, Error>) -> Void) {
        guard let device, let transport = device.transport, !device.isShuttingDown else { completion(.failure(TransportError.unavailable)); return }
        guard mutatingRuntimeIDs.insert(runtimeId).inserted else {
            completion(.failure(TransportError.rejected(L10n.text("请等待当前工作区操作完成。"))))
            return
        }
        device.performOnQueue { [weak self] in
            let result = Result { try operation(transport) }
            DispatchQueue.main.async {
                guard let self, let device = self.device else { return }
                self.mutatingRuntimeIDs.remove(runtimeId)
                switch result {
                case .success(let value):
                    if refreshAfter(value) { self.reloadAfterMutation(runtimeId: runtimeId) }
                case .failure(let error):
                    device.recordProblem(error, source: source)
                }
                completion(result)
            }
        }
    }

    #if VELUNE_DEV_CHECKS
    func listFailureForCheck(runtimeId: String, failure: BindingError) {
        read(runtimeId: runtimeId, force: true) { _, _ in
            throw TransportError.operation("listRuntimeWorkspaces", Transport.transportError(for: failure))
        }
    }
    #endif
}
