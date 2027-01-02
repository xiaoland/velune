import Combine
import Foundation

struct AppProblem: Identifiable, Equatable {
    enum Origin: Equatable {
        case device(String)
        case conversation(peer: String, id: String, key: String)

        static func conversation(_ target: ConversationTarget) -> Self {
            let key = target.conversation.map { "native:\(target.runtime.utf8.count):\(target.runtime):\($0)" }
                ?? "draft:" + target.draftID.uuidString
            return .conversation(peer: target.peer, id: target.conversation ?? "", key: key)
        }

        var peer: String {
            switch self {
            case .device(let peer), .conversation(let peer, _, _): peer
            }
        }
        var conversationID: String? {
            if case .conversation(_, let id, _) = self, !id.isEmpty { return id }
            return nil
        }
        var identity: String {
            switch self {
            case .device(let peer): "device:" + peer
            case .conversation(let peer, _, let key): "conversation:\(peer.utf8.count):\(peer):\(key)"
            }
        }
    }

    let record: ProblemRecord
    var id: String { record.id }
    var source: String { record.activity.operation.template }
    var context: String { record.activity.subject }
    var count: UInt64 { record.occurrences }
    var occurredAt: Date { Date(timeIntervalSince1970: Double(record.lastOccurredAtUnixMs) / 1000) }
    var firstOccurredAt: Date { Date(timeIntervalSince1970: Double(record.firstOccurredAtUnixMs) / 1000) }
    var recoveredAt: Date? { record.endedAtUnixMs.map { Date(timeIntervalSince1970: Double($0) / 1000) } }
    var isOpen: Bool { record.status == .open }
    var stateText: String {
        switch record.status {
        case .open: L10n.text("待处理")
        case .recovered: L10n.text("已恢复")
        case .superseded, .dismissed: L10n.text("已结束")
        }
    }
    var origin: Origin? {
        guard let peer = record.activity.peerId else { return nil }
        if let id = record.activity.conversationId { return .conversation(peer: peer, id: id, key: id) }
        return .device(peer)
    }
    var listRead: Bool {
        ["configuration-list:", "history:", "executable:"].contains { record.activity.id.hasPrefix($0) }
    }
    var userFacing: UserFacing { record.userFacing }
    var title: String {
        record.userFacing.title.template == "操作" ? L10n.text(record.activity.operation) : L10n.text(record.userFacing.title)
    }
    var explanation: String { L10n.text(record.userFacing.explanation) }
    var subtitle: String {
        let label = L10n.text(record.activity.operation)
        return [title.contains(label) ? "" : label, context].filter { !$0.isEmpty }.joined(separator: L10n.text("，"))
    }
    var detail: String {
        let failure = record.failure
        return [
            L10n.diagnostic(failure.message),
            L10n.text("类别：{value}", classifyFailure(failure: failure)),
            L10n.text("代码：{value}", failure.code),
            L10n.text("阶段：{value}", failure.phase),
            record.operationId.map { L10n.text("操作编号：{value}", $0) }
        ].compactMap { $0 }.joined(separator: "\n")
    }
    var diagnostic: String {
        L10n.text("时间：{0}\n操作：{1}\n位置：{2}\n{3}", firstOccurredAt.formatted(), title, context,
                  [explanation, detail, occurredAt.formatted(), stateText].joined(separator: "\n"))
    }
}

/// The operation owner allocates once before the request and carries this watermark to its result.
struct ProblemWork: Sendable {
    let attempt: UInt64
    @TaskLocal static var current: ProblemWork?
    static var now: Int64 { Int64(Date().timeIntervalSince1970 * 1000) }

    func activityID(_ key: String?, origin: AppProblem.Origin?) -> String {
        let identity = origin?.identity ?? "ios-local"
        let value = "\(identity.utf8.count):\(identity):\(key ?? "attempt:\(attempt)")"
        return key == "configuration-list" ? "configuration-list:" + value : value
    }

    func activity(_ key: String?, source: String, context: String, origin: AppProblem.Origin?) -> ProblemActivity {
        let subject = [context, origin?.peer ?? ""].first {
            !$0.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty
        } ?? "iPad"
        return ProblemActivity(id: activityID(key, origin: origin), operation: LocalizedText(template: source, args: []),
                               subject: subject, conversationId: origin?.conversationID, peerId: origin?.peer)
    }
}

/// All windows consume the same committed snapshot. I/O is performed by the worker.
@MainActor
final class ProblemStore: ObservableObject {
    static let shared: ProblemStore = {
        #if DEBUG
        if ProcessInfo.processInfo.arguments.contains(where: { $0.hasPrefix("--preview") }) {
            let home = FileManager.default.temporaryDirectory.appendingPathComponent("preview-problems-" + UUID().uuidString)
            return ProblemStore(owner: {
                try VeluneTelemetry.open(options: BindingTelemetryOptions(homeDirectory: home.path, platform: "ios",
                    version: "preview", developmentProfile: nil, runId: nil, localLogs: true))
            })
        }
        #endif
        return ProblemStore()
    }()
    private let owner: @Sendable () throws -> VeluneTelemetry
    private let queue = DispatchQueue(label: "app.velune.ios.problems", qos: .utility)
    private let scope: String
    private var revision: UInt64?
    @Published private(set) var items: [AppProblem] = []
    @Published private(set) var storageFailure: String?
    var pendingCount: Int { items.count { $0.isOpen } }

    init(scope: String = "ios", owner: @escaping @Sendable () throws -> VeluneTelemetry = {
        try RemoteService.shared.resources.prepareTelemetry().binding
    }) {
        self.scope = scope
        self.owner = owner
    }

    func install(_ snapshot: ProblemSnapshot) {
        guard revision.map({ $0 < snapshot.revision }) ?? true else { return }
        revision = snapshot.revision
        let next = snapshot.records.map(AppProblem.init(record:))
        if next != items { items = next }
    }

    private func enqueue<T>(_ body: @escaping (VeluneTelemetry, String) throws -> T,
                            completion: @escaping (T?) -> Void) {
        let owner = owner, scope = scope
        queue.async {
            let result = Result { try body(owner(), scope) }
            DispatchQueue.main.async {
                switch result {
                case .success(let value):
                    if self.storageFailure != nil { self.storageFailure = nil }
                    completion(value)
                case .failure(let error):
                    let detail = mobileError(error)
                    if self.storageFailure != detail { self.storageFailure = detail }
                    completion(nil)
                }
            }
        }
    }

    private func perform<T>(_ body: @escaping (VeluneTelemetry, String) throws -> T) async -> T? {
        await withCheckedContinuation { continuation in
            enqueue(body) { continuation.resume(returning: $0) }
        }
    }

    func begin() async -> ProblemWork? {
        await perform { ProblemWork(attempt: try $0.beginProblemAttempt(scope: $1)) }
    }

    /// Main-actor operations which have already finished enqueue allocation and settlement together.
    func finishSynchronous(key: String, source: String, context: String = "", error: Error? = nil) {
        if let error, error is CancellationError { return }
        let now = ProblemWork.now
        enqueue({ owner, scope in
            let work = ProblemWork(attempt: try owner.beginProblemAttempt(scope: scope))
            let event = error.map {
                Self.failureEvent($0, activity: work.activity(key, source: source, context: context, origin: nil),
                                  work: work, at: now)
            } ?? .recovered(activityId: work.activityID(key, origin: nil), throughAttempt: work.attempt,
                            occurredAtUnixMs: now)
            return try owner.applyProblemEvent(scope: scope, event: event)
        }) { snapshot in
            if let snapshot { self.install(snapshot) }
        }
    }

    func readSnapshot() async -> ProblemSnapshot? {
        await perform { try $0.problemRecords(scope: $1) }
    }

    func reload() async {
        if let snapshot = await readSnapshot() { install(snapshot) }
    }

    func apply(_ event: ProblemEvent) async {
        if let snapshot = await perform({ try $0.applyProblemEvent(scope: $1, event: event) }) { install(snapshot) }
    }

    private func submit(_ event: ProblemEvent) {
        enqueue({ try $0.applyProblemEvent(scope: $1, event: event) }) { snapshot in
            if let snapshot { self.install(snapshot) }
        }
    }

    func record(_ error: Error, source: String, context: String = "", origin: AppProblem.Origin? = nil,
                work: ProblemWork?, key: String? = nil) {
        guard let work else { return }
        recordError(error, activity: work.activity(key, source: source, context: context, origin: origin), work: work)
    }

    private func recordError(_ error: Error, activity: ProblemActivity, work: ProblemWork) {
        guard !(error is CancellationError) else { return }
        submit(Self.failureEvent(error, activity: activity, work: work, at: ProblemWork.now))
    }

    private nonisolated static func failureEvent(_ error: Error, activity: ProblemActivity, work: ProblemWork, at: Int64) -> ProblemEvent {
        let failure: Failure
        let copy: UserFacing?
        let operationID: String?
        if case .Diagnostic(let detail, let code, let phase, let operation, _, let failureClass, let userFacing)? = error as? BindingError {
            failure = Failure(message: detail, code: code, phase: phase, currentRevision: nil, failureClass: failureClass)
            operationID = operation.isEmpty ? nil : operation
            copy = userFacing
        } else {
            failure = Failure(message: error.localizedDescription, code: "application_failed", phase: "ios", currentRevision: nil, failureClass: .defect)
            operationID = nil
            copy = nil
        }
        return .failed(activity: activity, attempt: work.attempt, failure: failure, occurredAtUnixMs: at,
                       operationId: operationID, userFacing: copy)
    }

    func retryFailed(_ problem: AppProblem, error: Error, work: ProblemWork?) {
        guard let work else { return }
        recordError(error, activity: problem.record.activity, work: work)
    }

    func record(_ detail: String, source: String, context: String = "", origin: AppProblem.Origin? = nil,
                work: ProblemWork?, key: String? = nil) {
        record(Failure(message: detail, code: "application_failed", phase: "ios", currentRevision: nil, failureClass: .defect),
               source: source, context: context, origin: origin, work: work, key: key)
    }

    func record(_ failure: Failure, userFacing: UserFacing? = nil, source: String, context: String = "",
                origin: AppProblem.Origin? = nil, work: ProblemWork?, key: String? = nil, operationID: String? = nil) {
        guard let work else { return }
        submit(.failed(activity: work.activity(key, source: source, context: context, origin: origin),
                       attempt: work.attempt, failure: failure, occurredAtUnixMs: ProblemWork.now,
                       operationId: operationID, userFacing: userFacing))
    }

    func recover(key: String, origin: AppProblem.Origin? = nil, work: ProblemWork?) {
        guard let work else { return }
        submit(.recovered(activityId: work.activityID(key, origin: origin), throughAttempt: work.attempt,
                          occurredAtUnixMs: ProblemWork.now))
    }

    func recover(_ problem: AppProblem, work: ProblemWork?) {
        guard let work else { return }
        submit(.recovered(activityId: problem.record.activity.id, throughAttempt: work.attempt, occurredAtUnixMs: ProblemWork.now))
    }

    func observe(_ observation: ConversationObservation, source: String, context: String,
                 origin: AppProblem.Origin, work: ProblemWork?) {
        guard let work else { return }
        submit(.observed(activity: work.activity("conversation-observation", source: source, context: context, origin: origin),
                         attempt: work.attempt, observationId: String(describing: observation.cursor),
                         failure: observation.failure, occurredAtUnixMs: ProblemWork.now))
    }

    func reconcile(_ snapshot: ConfigurationSnapshot, peer: String, name: String, work: ProblemWork?) async {
        guard let work else { return }
        if let next = await perform({ try $0.reconcileConfigurationProblems(scope: $1, peerId: peer, deviceName: name,
                                                                            attempt: work.attempt, snapshot: snapshot,
                                                                            occurredAtUnixMs: ProblemWork.now) }) {
            install(next)
        }
    }

    func dismiss(_ problem: AppProblem) async {
        await apply(.dismissed(recordId: problem.id, throughAttempt: problem.record.attempt, occurredAtUnixMs: ProblemWork.now))
    }

    func clear(_ problem: AppProblem) {
        Task { await dismiss(problem) }
    }

    func clearAll(_ seen: [AppProblem]? = nil) {
        for problem in seen ?? items { clear(problem) }
    }
}
