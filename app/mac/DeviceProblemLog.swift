import Combine
import Foundation
import OSLog
import VeluneBindings

/// The watermark is allocated on the worker before work starts, then carried to its receipt.
struct ProblemWork: Sendable {
    let attempt: UInt64
    let scope: String
    @TaskLocal static var current: ProblemWork?

    static func run<T>(transport: Transport?, _ work: () throws -> T) rethrows -> T {
        let attempt = begin(transport: transport)
        return try $current.withValue(attempt, operation: work)
    }

    static func begin(transport: Transport?) -> ProblemWork? {
        guard let transport else { return nil }
        do {
            let attempt = try transport.telemetryResult.get().binding.beginProblemAttempt(scope: transport.stateDirectory.path)
            return ProblemWork(attempt: attempt, scope: transport.stateDirectory.path)
        } catch {
            Logger(subsystem: "local.velune", category: "problems").error("\(error.localizedDescription, privacy: .public)")
            let scope = transport.stateDirectory.path
            DispatchQueue.main.async { MacProblemJournal.allocationFailed(scope: scope, error: error) }
            return nil
        }
    }

    static func beginAsync(transport: Transport?) async -> ProblemWork? {
        await Task.detached { begin(transport: transport) }.value
    }

    static func complete(_ work: @escaping @MainActor () -> Void) {
        let attempt = current
        DispatchQueue.main.async { $current.withValue(attempt) { work() } }
    }

    static var now: Int64 { Int64(Date().timeIntervalSince1970 * 1000) }
}

/// All views of one scope install the same committed snapshot. The core owns its contents.
@MainActor final class MacProblemJournal {
    private final class Reference {
        weak var journal: MacProblemJournal?
        init(_ journal: MacProblemJournal) { self.journal = journal }
    }
    private static var journals: [String: Reference] = [:]
    static func shared(_ transport: Transport) -> MacProblemJournal {
        let scope = transport.stateDirectory.path
        if let journal = journals[scope]?.journal { return journal }
        let journal = MacProblemJournal(transport: transport)
        journals[scope] = Reference(journal)
        return journal
    }

    static func allocationFailed(scope: String, error: Error) {
        journals[scope]?.journal?.storageFailure = .failure(error, source: L10n.text("保存问题记录"))
    }

    private let transport: Transport
    var scope: String { transport.stateDirectory.path }
    private let queue = DispatchQueue(label: "local.velune.problems", qos: .utility)
    @Published private(set) var snapshot: ProblemSnapshot?
    @Published private(set) var storageFailure: AppProblem?

    init(transport: Transport) { self.transport = transport }

    func install(_ incoming: ProblemSnapshot) {
        guard snapshot.map({ $0.revision < incoming.revision }) ?? true else { return }
        snapshot = incoming
    }

    func update(source: String = L10n.text("保存问题记录"),
                _ operation: @escaping (VeluneTelemetry, String) throws -> ProblemSnapshot,
                completion: ((ProblemSnapshot, ProblemSnapshot?) -> Void)? = nil) {
        enqueue(source: source, { transport in
            (try operation(transport.telemetryResult.get().binding, transport.stateDirectory.path), ())
        }) { snapshot, previous, _ in
            completion?(snapshot, previous)
        }
    }

    /// Allocate and apply the completed result in one serial queue item.
    func finishSynchronous(_ event: @escaping (UInt64) -> ProblemEvent,
                           allocationFailed: @escaping () -> Void,
                           completion: @escaping (ProblemSnapshot, ProblemSnapshot?, UInt64) -> Void) {
        enqueue(source: L10n.text("保存问题记录"), { transport in
            let owner: VeluneTelemetry
            let attempt: UInt64
            let scope = transport.stateDirectory.path
            do {
                owner = try transport.telemetryResult.get().binding
                attempt = try owner.beginProblemAttempt(scope: scope)
            } catch {
                DispatchQueue.main.async { allocationFailed() }
                throw error
            }
            return (try owner.applyProblemEvent(scope: scope, event: event(attempt)), attempt)
        }, completion: completion)
    }

    private func enqueue<T>(source: String, _ operation: @escaping (Transport) throws -> (ProblemSnapshot, T),
                            completion: @escaping (ProblemSnapshot, ProblemSnapshot?, T) -> Void) {
        let transport = transport
        queue.async { [weak self] in
            let result = Result { try operation(transport) }
            DispatchQueue.main.async {
                guard let self else { return }
                switch result {
                case .success(let (snapshot, receipt)):
                    let previous = self.snapshot
                    self.install(snapshot)
                    if self.storageFailure != nil { self.storageFailure = nil }
                    completion(snapshot, previous, receipt)
                case .failure(let error):
                    self.storageFailure = .failure(error, source: source)
                }
            }
        }
    }

    func afterPendingWrites(_ completion: @escaping () -> Void) {
        queue.async { DispatchQueue.main.async { completion() } }
    }
}

@MainActor final class DeviceProblemLog: ObservableObject {
    private let peerID: String?
    private weak var store: DeviceStore?
    private let journal: MacProblemJournal?
    private var watches: Set<AnyCancellable> = []
    @Published private(set) var problems: [AppProblem] = []
    @Published private(set) var storageFailure: AppProblem?
    @Published private(set) var operationNotice: AppProblem?

    func showNotice(_ notice: AppProblem) { operationNotice = notice }
    func clearNotice() { operationNotice = nil }

    init(transport: Transport?, peerID: String?, store: DeviceStore) {
        self.peerID = peerID
        self.store = store
        journal = transport.map(MacProblemJournal.shared)
        journal?.$snapshot.sink { [weak self] snapshot in self?.install(snapshot) }.store(in: &watches)
        journal?.$storageFailure.sink { [weak self] failure in self?.storageFailure = failure }.store(in: &watches)
    }

    private var problemPeer: String { peerID ?? "mac-local" }
    private var deviceName: String { peerID.map { DeviceHub.shared?.name(of: $0) ?? $0 } ?? L10n.text("这台 Mac") }

    private func install(_ snapshot: ProblemSnapshot?) {
        guard let snapshot else { return }
        let records = snapshot.records.filter { $0.activity.peerId == peerID || $0.activity.peerId == problemPeer }
        let next = records.map(AppProblem.init(record:))
        if next != problems { problems = next }
    }

    func afterPendingWrites(_ completion: @escaping () -> Void) {
        if let journal { journal.afterPendingWrites(completion) } else { completion() }
    }

    func load() { journal?.update(source: L10n.text("读取问题记录"), { try $0.problemRecords(scope: $1) }) }

    private func activityID(_ key: String) -> String {
        let id = "\(problemPeer.utf8.count):\(problemPeer):\(key)"
        return key == "configuration-list" ? "configuration-list:" + id : id
    }

    private func activity(_ key: String, source: String, conversationID: String? = nil) -> ProblemActivity {
        let id = activityID(key)
        let conversation = conversationID.map { id in
            if let title = store?.conversations.first(where: { $0.id == id })?.title { return "\(title) (\(id))" }
            return id
        }
        let subject = [deviceName, conversation].compactMap { $0 }.joined(separator: " / ")
        return ProblemActivity(id: id, operation: LocalizedText(template: source, args: []), subject: subject,
                               conversationId: conversationID, peerId: peerID)
    }

    @discardableResult
    func recordProblem(_ error: Error, source: String = AppProblem.defaultSource, activityKey: String? = nil,
                       presentWindow: Bool? = nil, conversationID: String? = nil, work: ProblemWork? = ProblemWork.current) -> AppProblem? {
        if case .operation(_, .quitting) = error as? TransportError { return nil }
        let value = AppProblem.failure(error, source: source)
        return record(value, activityKey: activityKey, presentWindow: presentWindow ?? (activityKey == nil), conversationID: conversationID, work: work)
    }

    /// Report a completed short synchronous operation. No allocation runs on its caller.
    func recordSynchronousProblem(_ error: Error, source: String = AppProblem.defaultSource,
                                  presentWindow: Bool = true, conversationID: String? = nil) {
        if case .operation(_, .quitting) = error as? TransportError { return }
        let value = AppProblem.failure(error, source: source)
        guard let journal else {
            if presentWindow { store?.presentProblem(value) }
            else { showNotice(value) }
            return
        }
        let template = activity("attempt:", source: value.source, conversationID: conversationID)
        let now = ProblemWork.now
        journal.finishSynchronous({ attempt in
            var activity = template
            activity.id += String(attempt)
            return .failed(activity: activity, attempt: attempt, failure: value.failure,
                           occurredAtUnixMs: now, operationId: value.operationID, userFacing: value.userFacing)
        }, allocationFailed: { [weak self] in
            if presentWindow { self?.store?.presentProblem(value) }
            else { self?.showNotice(value) }
        }) { [weak self] snapshot, previous, attempt in
            guard presentWindow else { return }
            self?.presentCommitted(snapshot, previous: previous, activityID: template.id + String(attempt), attempt: attempt)
        }
    }

    private func presentCommitted(_ snapshot: ProblemSnapshot, previous: ProblemSnapshot?, activityID: String, attempt: UInt64) {
        guard let record = snapshot.records.first(where: { $0.activity.id == activityID && $0.attempt == attempt }),
              let latest = problems.first(where: { $0.id == record.id }), latest.isOpen, latest.attempt == record.attempt,
              previous?.records.first(where: { $0.id == record.id })?.attempt != record.attempt else { return }
        store?.presentProblem(latest)
    }

    @discardableResult
    private func record(_ value: AppProblem, activityKey: String?, presentWindow: Bool, conversationID: String? = nil, work: ProblemWork? = ProblemWork.current) -> AppProblem {
        guard let work, let journal, work.scope == journal.scope else {
            if presentWindow { store?.presentProblem(value) }
            else { showNotice(value) }
            return value
        }
        let activity = activity(activityKey ?? "attempt:\(work.attempt)", source: value.source, conversationID: conversationID)
        let event = ProblemEvent.failed(activity: activity, attempt: work.attempt, failure: value.failure,
                                        occurredAtUnixMs: ProblemWork.now, operationId: value.operationID, userFacing: value.userFacing)
        journal.update({ try $0.applyProblemEvent(scope: $1, event: event) }) { [weak self] snapshot, previous in
            guard presentWindow else { return }
            self?.presentCommitted(snapshot, previous: previous, activityID: activity.id, attempt: work.attempt)
        }
        return value.referencing(activityID: activity.id, attempt: work.attempt)
    }

    func appendProblems(_ values: [AppProblem]) {
        for (index, value) in values.enumerated() {
            // Without an attempt there is nothing to journal, but the failure must still reach the user.
            let key = ProblemWork.current.map { "attempt:\($0.attempt):item:\(value.conversationID ?? ""):\(index)" }
            record(value, activityKey: key, presentWindow: false, conversationID: value.conversationID)
        }
    }

    func clearActivityProblem(_ key: String, work: ProblemWork? = ProblemWork.current) {
        guard let work, work.scope == journal?.scope else { return }
        submit(.recovered(activityId: activityID(key), throughAttempt: work.attempt, occurredAtUnixMs: ProblemWork.now))
    }

    func observe(_ observation: VeluneBindings.ConversationObservation, key: String, conversationID: String?) {
        guard let work = ProblemWork.current, work.scope == journal?.scope else { return }
        submit(.observed(activity: activity(key, source: L10n.text("观察会话"), conversationID: conversationID),
                         attempt: work.attempt, observationId: String(observation.cursor), failure: observation.failure,
                         occurredAtUnixMs: ProblemWork.now))
    }

    // 7c will report these work settlements at their host owner. Until then a real
    // transcript read can carry the host's opaque work identity through Observed.
    func observePreparation(_ snapshot: ConversationSnapshot) {
        guard let work = ProblemWork.current, work.scope == journal?.scope else { return }
        let key = "context-preparation:\(snapshot.conversation.id)"
        guard let preparation = snapshot.followUp.contextPreparation,
              let detail = preparation.failure else {
            clearActivityProblem(key)
            return
        }
        let failure = Failure(message: detail, code: "context_preparation_failed", phase: "context_preparation",
                              currentRevision: nil, failureClass: .defect)
        let activity = activity(key, source: L10n.text("压缩上下文"), conversationID: snapshot.conversation.id)
        let event = ProblemEvent.observed(activity: activity, attempt: work.attempt, observationId: preparation.workId,
                                          failure: failure, occurredAtUnixMs: ProblemWork.now)
        journal?.update({ try $0.applyProblemEvent(scope: $1, event: event) }) { [weak self] snapshot, previous in
            guard let self, let record = snapshot.records.first(where: { $0.activity.id == activity.id && $0.attempt == work.attempt }),
                  let latest = self.problems.first(where: { $0.id == record.id }), latest.isOpen, latest.attempt == record.attempt,
                  previous?.records.first(where: { $0.id == record.id })?.attempt != record.attempt else { return }
            self.store?.presentProblem(latest)
        }
    }

    func clearProblem(_ problem: AppProblem) {
        guard problem.coreFailure != nil, let attempt = problem.attempt else { return }
        submit(.dismissed(recordId: problem.id, throughAttempt: attempt, occurredAtUnixMs: ProblemWork.now))
    }

    func clearProblems() { for problem in problems { clearProblem(problem) } }

    private func submit(_ event: ProblemEvent) {
        journal?.update({ try $0.applyProblemEvent(scope: $1, event: event) })
    }

    func reconcileListProblems(_ snapshot: ConfigurationSnapshot) {
        guard let work = ProblemWork.current, work.scope == journal?.scope else { return }
        let peer = problemPeer, name = deviceName, now = ProblemWork.now
        journal?.update({ try $0.reconcileConfigurationProblems(scope: $1, peerId: peer, deviceName: name,
                                                               attempt: work.attempt, snapshot: snapshot, occurredAtUnixMs: now) })
    }
}

extension TransportError {
    static func observation(_ failure: Failure, userFacing: UserFacing? = nil) -> Self {
        .diagnostic(failureClass: classifyFailure(failure: failure), detail: failure.message, code: failure.code, phase: failure.phase, operationID: "",
                    userFacing: userFacing ?? failureUserFacing(failure: failure))
    }
}
