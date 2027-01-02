import Combine
import Foundation
import VeluneBindings

struct MergedProblem: Identifiable {
    let store: DeviceStore
    let device: String
    let problem: AppProblem
    var id: String { problem.id }

    var diagnosticText: String {
        let text = problem.diagnosticText
        return device.isEmpty ? text : L10n.text("设备：{0}\n{1}", device, text)
    }
}

@MainActor final class MergedProblemsModel: ObservableObject {
    struct Device: Identifiable, Sendable {
        let id: String
        let name: String
        let transport: Transport
    }

    @Published private(set) var entries: [MergedProblem] = []
    @Published private(set) var storageFailures: [MergedProblem] = []
    @Published private(set) var notices: [MergedProblem] = []
    @Published private(set) var devices: [Device] = []

    struct RecoveryStatus {
        var entries: [DetachedRecoveryProblem] = []
        var failure: String?
        var refreshing = false

        var unresolvedCount: Int { entries.count + (failure == nil ? 0 : 1) }

        mutating func finish(_ result: Result<[DetachedRecoveryProblem], Error>) {
            refreshing = false
            switch result {
            case .success(let list): entries = list; failure = nil
            case .failure(let error): failure = L10n.diagnostic(error.localizedDescription)
            }
        }
    }

    @Published private var recoveryByDevice: [String: RecoveryStatus] = [:]
    var refreshing: Bool { recoveryByDevice.values.contains { $0.refreshing } }

    func recoveryStatus(for device: Device) -> RecoveryStatus {
        recoveryByDevice[device.id] ?? RecoveryStatus()
    }

    @Published private(set) var attachmentProblems: [String: [ComposerAttachmentProblem]] = [:]
    var unresolvedCount: Int {
        entries.lazy.filter { $0.problem.isOpen }.count
            + storageFailures.count
            + attachmentProblems.values.reduce(0) { $0 + $1.count }
            + recoveryByDevice.values.reduce(0) { $0 + $1.unresolvedCount }
    }
    @Published private(set) var discarding = false
    private let local: DeviceStore
    private let hub: DeviceHub?
    private var watches: Set<AnyCancellable> = []
    private var storeWatches: Set<AnyCancellable> = []
    private var recoveryTask: Task<Void, Never>?

    init(local: DeviceStore, hub: DeviceHub?) {
        self.local = local
        self.hub = hub
        hub?.$state.receive(on: RunLoop.main).sink { [weak self] _ in self?.rebuild() }.store(in: &watches)
        rebuild()
    }

    deinit { recoveryTask?.cancel() }

    private var stores: [DeviceStore] {
        let peers = (hub?.state?.contacts ?? []).filter { $0.hostsSessions && !$0.paused }
        return [local] + peers.compactMap { hub?.store(for: $0.peerId) }
    }

    private func rebuild() {
        let stores = self.stores
        storeWatches.removeAll()
        let multiple = stores.count > 1
        let nextDevices = stores.compactMap { store -> Device? in
            guard let transport = store.transport else { return nil }
            return Device(id: store.peerID ?? "", name: store.peerID.map { hub?.name(of: $0) ?? $0 } ?? L10n.text("这台 Mac"), transport: transport)
        }
        let deviceIDsChanged = nextDevices.map(\.id) != devices.map(\.id)
        devices = nextDevices
        var merged: [MergedProblem] = []
        var attachmentProblems: [String: [ComposerAttachmentProblem]] = [:]
        for store in stores {
            let label = store.peerID.map { hub?.name(of: $0) ?? $0 } ?? (multiple ? L10n.text("这台 Mac") : "")
            store.problemLog.$problems.receive(on: RunLoop.main).sink { [weak self] _ in
                self?.merge(store: store, label: label)
            }.store(in: &storeWatches)
            store.problemLog.$storageFailure.receive(on: RunLoop.main).sink { [weak self] _ in self?.refreshStorageFailures() }.store(in: &storeWatches)
            store.problemLog.$operationNotice.receive(on: RunLoop.main).sink { [weak self] _ in self?.refreshNotices() }.store(in: &storeWatches)
            merged += store.problems.map { MergedProblem(store: store, device: label, problem: $0) }
            let id = store.peerID ?? ""
            attachmentProblems[id] = store.composerInputs.attachmentProblems
            store.composerInputs.changes.sink { [weak self, weak store] in
                guard let self, let store else { return }
                let problems = store.composerInputs.attachmentProblems
                if self.attachmentProblems[id] != problems { self.attachmentProblems[id] = problems }
            }.store(in: &storeWatches)
        }
        refreshStorageFailures()
        refreshNotices()
        entries = merged.sorted(by: Self.ordered)
        self.attachmentProblems = attachmentProblems
        if deviceIDsChanged { refreshRecoveries() }
    }

    private func refreshNotices() {
        notices = stores.compactMap { store in
            store.problemLog.operationNotice.map { MergedProblem(store: store, device: "", problem: $0) }
        }
    }

    private func refreshStorageFailures() {
        var seen: Set<String> = []
        storageFailures = stores.compactMap { store in
            guard let scope = store.transport?.stateDirectory.path, seen.insert(scope).inserted,
                  let failure = store.problemLog.storageFailure else { return nil }
            return MergedProblem(store: store, device: "", problem: failure)
        }
    }

    private static func ordered(_ left: MergedProblem, _ right: MergedProblem) -> Bool {
        let lhs = left.problem.lastOccurredAt ?? left.problem.occurredAt
        let rhs = right.problem.lastOccurredAt ?? right.problem.occurredAt
        return lhs == rhs ? left.id < right.id : lhs < rhs
    }

    private func merge(store: DeviceStore, label: String) {
        let next = (entries.filter { $0.store !== store } + store.problems.map { MergedProblem(store: store, device: label, problem: $0) })
            .sorted(by: Self.ordered)
        if next.map(\.problem) != entries.map(\.problem) { entries = next }
    }

    let recoveriesFeedback = ReloadFeedback()

    func refreshRecoveries(manual: Bool = false) {
        guard !manual || (!refreshing && !discarding && recoveriesFeedback.phase != .reading) else { return }
        recoveryTask?.cancel()
        let currentDevices = devices
        recoveryByDevice = Dictionary(uniqueKeysWithValues: currentDevices.map { device in
            var status = recoveryStatus(for: device)
            status.refreshing = true
            return (device.id, status)
        })
        guard !currentDevices.isEmpty else { recoveriesFeedback.reset(); return }
        if manual { recoveriesFeedback.begin() }
        recoveryTask = Task { [weak self] in
            await withTaskGroup(of: (String, Result<[DetachedRecoveryProblem], Error>).self) { group in
                for device in currentDevices {
                    group.addTask { (device.id, Result { try device.transport.detachedRecoveryProblems() }) }
                }
                for await (id, result) in group {
                    guard !Task.isCancelled, let self else { return }
                    self.recoveryByDevice[id]?.finish(result)
                }
            }
            guard let self, !Task.isCancelled else { return }
            recoveriesFeedback.finish(succeeded: recoveryByDevice.values.allSatisfy { $0.failure == nil })
        }
    }

    func discardRecovery(device: Device, entry: DetachedRecoveryProblem) {
        let status = recoveryStatus(for: device)
        guard !discarding, !status.refreshing, status.entries.contains(entry) else { return }
        discarding = true
        let transport = device.transport
        let id = entry.recoveryId
        Task { [weak self] in
            let result = await Task.detached { Result { try transport.discardDetachedRecovery(id) } }.value
            guard let self else { return }
            self.discarding = false
            guard var status = self.recoveryByDevice[device.id] else { return }
            switch result {
            case .success:
                status.entries.removeAll { $0.recoveryId == id }
                status.failure = nil
            case .failure(let error):
                status.failure = L10n.diagnostic(error.localizedDescription)
            }
            self.recoveryByDevice[device.id] = status
            if case .success = result, status.refreshing { self.refreshRecoveries() }
        }
    }

    func clearAll() {
        for store in stores { store.problemLog.clearProblems() }
    }
}
