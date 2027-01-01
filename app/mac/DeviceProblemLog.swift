import Combine
import Foundation
import VeluneBindings

@MainActor
final class DeviceProblemLog: ObservableObject {
    private let transport: Transport?
    private let peerID: String?
    private weak var store: DeviceStore?

    init(transport: Transport?, peerID: String?, store: DeviceStore) {
        self.transport = transport
        self.peerID = peerID
        self.store = store
    }

    func afterPendingWrites(_ completion: @escaping () -> Void) {
        problemQueue.async { DispatchQueue.main.async { completion() } }
    }

    @Published private(set) var problems: [AppProblem] = []
    private let problemQueue = DispatchQueue(label: "local.velune.problems", qos: .utility)
    private var dismissedProblemIDs: Set<UUID> = []
    private var recoveredActivityKeys: Set<String> = []
    private var historyFailures: Set<String>?

    private func problemJournal(_ operation: @escaping (VeluneTelemetry, String) throws -> Void) {
        guard let transport else { return }
        let scope = transport.stateDirectory.path
        problemQueue.async {
            do { try operation(transport.telemetryResult.get().binding, scope) }
            catch {
                let problem = AppProblem.failure(error, source: L10n.text("保存问题记录"))
                DispatchQueue.main.async { [weak self] in self?.reportProblemStorageFailure(problem) }
            }
        }
    }
    func load() {
        guard let transport else { return }
        let scope = transport.stateDirectory.path
        let peerID = peerID
        problemQueue.async { [weak self] in
            do {
                let history = try transport.telemetryResult.get().binding.problems(scope: scope)
                    .filter { $0.peerId == peerID }.compactMap(AppProblem.restored)
                DispatchQueue.main.async {
                    guard let self else { return }
                    var loaded = Dictionary(history.map { ($0.id, $0) }, uniquingKeysWith: { _, latest in latest })
                    for value in self.problems { loaded[value.id] = value }
                    self.problems = loaded.values.filter { !self.dismissedProblemIDs.contains($0.id) }.sorted { $0.occurredAt < $1.occurredAt }
                    for key in self.recoveredActivityKeys { self.clearActivityProblem(key) }
                    self.resolveMissingHistoryProblems()
                }
            } catch {
                let problem = AppProblem.failure(error, source: L10n.text("读取问题记录"))
                DispatchQueue.main.async { self?.reportProblemStorageFailure(problem) }
            }
        }
    }

    private func reportProblemStorageFailure(_ problem: AppProblem) {
        if !problems.contains(where: { $0.source == problem.source && $0.detail == problem.detail }) { problems.append(problem) }
    }

    @discardableResult
    func recordProblem(_ error: Error, source: String = AppProblem.defaultSource, activityKey: String? = nil,
                       presentWindow: Bool? = nil) -> AppProblem? {
        if case .operation(_, .quitting) = error as? TransportError { return nil }
        let value = AppProblem.failure(error, source: source, activityKey: activityKey)
        if let activityKey {
            if let existing = problems.first(where: {
                $0.activityKey == activityKey && $0.resolvedAt == nil && $0.detail == value.detail &&
                    $0.code == value.code && $0.phase == value.phase
            }) {
                if presentWindow == true { store?.presentProblem(existing) }
                return existing
            }
            clearActivityProblem(activityKey)
            recoveredActivityKeys.remove(activityKey)
        }
        appendProblems([value])
        if presentWindow ?? (activityKey == nil) { store?.presentProblem(value) }
        return value
    }
    func appendProblems(_ values: [AppProblem]) {
        problems.append(contentsOf: values)
        let peerID = peerID
        problemJournal { journal, scope in
            for value in values { try journal.recordProblem(scope: scope, problem: value.record(peerID: peerID)) }
        }
    }
    func clearActivityProblem(_ key: String) {
        recoveredActivityKeys.insert(key)
        let ids = problems.filter { $0.activityKey == key && $0.resolvedAt == nil }.map(\.id)
        guard !ids.isEmpty else { return }
        let at = Date()
        for index in problems.indices where ids.contains(problems[index].id) { problems[index].resolvedAt = at }
        problemJournal { try $0.resolveProblems(scope: $1, ids: ids.map(\.uuidString)) }
    }
    func clearProblem(_ id: UUID) {
        dismissedProblemIDs.insert(id)
        problems.removeAll { $0.id == id }
        problemJournal { try $0.dismissProblems(scope: $1, ids: [id.uuidString]) }
    }
    func clearProblems() {
        let ids = problems.map(\.id)
        dismissedProblemIDs.formUnion(ids)
        problems.removeAll()
        problemJournal { try $0.dismissProblems(scope: $1, ids: ids.map(\.uuidString)) }
    }
    private func resolveMissingHistoryProblems() {
        guard let historyFailures else { return }
        for key in Set(problems.compactMap(\.activityKey)) where key.hasPrefix("history:") && !historyFailures.contains(key) {
            clearActivityProblem(key)
        }
    }

    func reconcileListProblems(_ failures: [HistoryFailure], executableHealth: [String: HarnessExecutableHealth],
                               runtimeInstances: [RuntimeInstance]) {
        historyFailures = Set(failures.map(\.problemKey))
        resolveMissingHistoryProblems()
        let names = Dictionary(uniqueKeysWithValues: runtimeInstances.map { ($0.id, $0.name) })
        for runtime in runtimeInstances {
            let key = "executable:\(runtime.id)"
            guard runtime.enabled else { clearActivityProblem(key); continue }
            guard let health = executableHealth[runtime.id] else { continue }
            guard case .unavailable(_, _, _, _, let copy) = health, let failure = executableHealthFailure(health: health) else {
                clearActivityProblem(key)
                continue
            }
            recordProblem(TransportError.observation(failure, userFacing: copy), source: runtime.name, activityKey: key)
        }
        for observation in failures {
            let id = observation.runtimeId
            let name = names[id] ?? id
            let source = observation.conversationId.map { L10n.text("{0}（{1}）", name, $0) } ?? name
            recordProblem(TransportError.observation(observation.failure, userFacing: observation.userFacing),
                          source: source, activityKey: observation.problemKey)
        }
    }
}

extension HistoryFailure {
    var problemKey: String {
        "history:\(stage):\(runtimeId.utf8.count):\(runtimeId):\(conversationId ?? "")"
    }
}

extension TransportError {
    static func observation(_ failure: Failure, userFacing: UserFacing? = nil) -> Self {
        .diagnostic(failureClass: classifyFailure(failure: failure), detail: failure.message, code: failure.code, phase: failure.phase, operationID: "",
                    userFacing: userFacing ?? failureUserFacing(failure: failure))
    }
}
